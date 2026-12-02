//! The queue of agent runs: how many run at once, what each run's state and events are, and
//! stopping them.
//!
//! The UI starts a run and then polls it. This follows how the rest of the app learns about
//! changes (it polls the core for flags such as `take_dirty`), so no callback into Swift is
//! needed. Each run keeps a numbered event log, and a caller asks for the events after the last
//! number it saw.

use std::{
    collections::{HashMap, VecDeque},
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, MutexGuard,
    },
    thread::{self, JoinHandle},
    time::{SystemTime, UNIX_EPOCH},
};

use crate::GitCraftError;

use super::{
    adapters::{AdapterRegistry, BuiltinAdapters},
    runner::{run_agent, EnvSource, Outcome, RunSink, SupervisorLimits},
    validate_run_request, AgentError, Redactor, RunEvent, RunEventKind, RunRequest, RunSnapshot,
    RunState,
};

/// The most concurrent runs allowed, whatever is asked for.
const MAX_CONCURRENT_RUNS: u32 = 8;
/// Event text is cut to this many characters.
const MAX_EVENT_CHARS: usize = 500;
/// The result and error text kept in a snapshot are cut to this many bytes.
const MAX_RESULT_BYTES: usize = 256 * 1024;
/// A review's answer holds many findings, and a cut one cannot be read at all.
const MAX_REVIEW_RESULT_BYTES: usize = 1024 * 1024;
const MAX_STDERR_SNAPSHOT_BYTES: usize = 8 * 1024;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn truncate_chars(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

fn truncate_bytes(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

/// The last `max` bytes of `text`, starting on a character.
fn tail_bytes(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut start = text.len() - max;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    format!("…{}", &text[start..])
}

struct Run {
    snapshot: RunSnapshot,
    events: Vec<RunEvent>,
    cancel: Arc<AtomicBool>,
    /// Held until the run starts, then handed to the runner. Secrets are not kept after that.
    pending: Option<RunRequest>,
    redactor: Arc<Redactor>,
    events_full: bool,
}

struct State {
    runs: HashMap<String, Run>,
    /// Run ids, oldest first.
    order: Vec<String>,
    queue: VecDeque<String>,
    finished: VecDeque<String>,
    running: usize,
    max_concurrent: usize,
    next_id: u64,
    shutting_down: bool,
    threads: Vec<JoinHandle<()>>,
}

struct Shared {
    state: Mutex<State>,
    /// Held for the whole of a shutdown, so a second caller waits for the first to finish.
    /// It is separate from `state`, which the runs need while they end.
    shutdown_lock: Mutex<()>,
    adapters: Arc<dyn AdapterRegistry>,
    env: EnvSource,
    limits: SupervisorLimits,
}

impl Shared {
    /// A panic while the lock was held leaves the data in a state that is still usable, so a
    /// poisoned lock is taken as it is rather than taking the app down.
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn push_event(run: &mut Run, kind: RunEventKind, text: &str, limits: &SupervisorLimits) {
    let is_state = kind == RunEventKind::State;
    if !is_state && run.events_full {
        return;
    }
    if !is_state && run.events.len() >= limits.max_events_per_run {
        run.events_full = true;
        let seq = run.events.len() as u64 + 1;
        run.events.push(RunEvent {
            seq,
            kind: RunEventKind::Warning,
            text: "Further activity was not recorded.".to_owned(),
        });
        return;
    }
    let text = truncate_chars(&run.redactor.redact(text), MAX_EVENT_CHARS);
    let seq = run.events.len() as u64 + 1;
    run.events.push(RunEvent { seq, kind, text });
}

/// Starts queued runs while there is room.
fn dispatch(shared: &Arc<Shared>, state: &mut State) {
    while !state.shutting_down && state.running < state.max_concurrent {
        let Some(id) = state.queue.pop_front() else {
            break;
        };
        state.running += 1;
        let worker_shared = Arc::clone(shared);
        state.threads.retain(|handle| !handle.is_finished());
        state
            .threads
            .push(thread::spawn(move || run_thread(worker_shared, id)));
    }
}

struct RunHandle {
    shared: Arc<Shared>,
    id: String,
}

impl RunSink for RunHandle {
    fn event(&self, kind: RunEventKind, text: String) {
        let mut state = self.shared.lock();
        if let Some(run) = state.runs.get_mut(&self.id) {
            push_event(run, kind, &text, &self.shared.limits);
        }
    }

    fn usage(&self, input_tokens: Option<u64>, output_tokens: Option<u64>) {
        let mut state = self.shared.lock();
        if let Some(run) = state.runs.get_mut(&self.id) {
            run.snapshot.input_tokens = input_tokens.or(run.snapshot.input_tokens);
            run.snapshot.output_tokens = output_tokens.or(run.snapshot.output_tokens);
            push_event(
                run,
                RunEventKind::Usage,
                &format!(
                    "Tokens in {}, out {}",
                    run.snapshot
                        .input_tokens
                        .map_or("?".into(), |n| n.to_string()),
                    run.snapshot
                        .output_tokens
                        .map_or("?".into(), |n| n.to_string()),
                ),
                &self.shared.limits,
            );
        }
    }

    fn model(&self, name: String) {
        let mut state = self.shared.lock();
        if let Some(run) = state.runs.get_mut(&self.id) {
            let name = truncate_chars(&run.redactor.redact(&name), 100);
            run.snapshot.model_used = Some(name);
        }
    }
}

fn run_thread(shared: Arc<Shared>, id: String) {
    // Take the request and mark the run as running.
    let prepared = {
        let mut state = shared.lock();
        let Some(run) = state.runs.get_mut(&id) else {
            state.running = state.running.saturating_sub(1);
            return;
        };
        match run.pending.take() {
            Some(request) => {
                run.snapshot.state = RunState::Running;
                run.snapshot.queue_position = None;
                run.snapshot.started_at_ms = Some(now_ms());
                push_event(run, RunEventKind::State, "Running", &shared.limits);
                Some((request, Arc::clone(&run.cancel), Arc::clone(&run.redactor)))
            }
            None => None,
        }
    };
    let Some((request, cancel, redactor)) = prepared else {
        let mut state = shared.lock();
        state.running = state.running.saturating_sub(1);
        dispatch(&shared, &mut state);
        return;
    };

    if cancel.load(Ordering::Acquire) {
        finish(
            &shared,
            &id,
            &redactor,
            &cancel,
            Outcome::Cancelled,
            String::new(),
        );
        return;
    }
    let sink: Arc<dyn RunSink> = Arc::new(RunHandle {
        shared: Arc::clone(&shared),
        id: id.clone(),
    });
    let ended = match shared.adapters.get(request.adapter) {
        None => Outcome::Failed(format!(
            "{} is not supported yet.",
            request.adapter.display_name()
        )),
        Some(adapter) => {
            // A bug in an adapter fails this run and no other.
            match catch_unwind(AssertUnwindSafe(|| {
                run_agent(
                    &request,
                    adapter,
                    &shared.env,
                    &cancel,
                    sink,
                    &shared.limits,
                )
            })) {
                Ok(ended) => {
                    let mut ended = ended;
                    let stderr = std::mem::take(&mut ended.stderr_tail);
                    finish(&shared, &id, &redactor, &cancel, ended.outcome, stderr);
                    return;
                }
                Err(_) => Outcome::Failed("An internal error stopped the run.".to_owned()),
            }
        }
    };
    finish(&shared, &id, &redactor, &cancel, ended, String::new());
}

/// Records how a run ended, and starts the next queued run.
///
/// A cancel that came in while the run was ending is honoured: the user asked for no result,
/// so none is reported. The flag is read while the state lock is held. A cancel sets it under
/// the same lock, so it either arrives before this point and is seen here, or after the run
/// has been recorded as finished and then does nothing.
fn finish(
    shared: &Arc<Shared>,
    id: &str,
    redactor: &Redactor,
    cancel: &AtomicBool,
    outcome: Outcome,
    stderr: String,
) {
    let mut state = shared.lock();
    let outcome = match outcome {
        Outcome::Succeeded(_) if cancel.load(Ordering::Acquire) => Outcome::Cancelled,
        other => other,
    };
    let limits = &shared.limits;
    if let Some(run) = state.runs.get_mut(id) {
        run.snapshot.finished_at_ms = Some(now_ms());
        run.snapshot.queue_position = None;
        let stderr = tail_bytes(&redactor.redact(&stderr), MAX_STDERR_SNAPSHOT_BYTES);
        if !stderr.is_empty() {
            run.snapshot.stderr_tail = Some(stderr);
        }
        let (new_state, summary) = match outcome {
            Outcome::Succeeded(finished) => {
                let max_result = if run.snapshot.task.is_review() {
                    MAX_REVIEW_RESULT_BYTES
                } else {
                    MAX_RESULT_BYTES
                };
                run.snapshot.result_text = Some(truncate_bytes(
                    &redactor.redact(&finished.result_text),
                    max_result,
                ));
                run.snapshot.model_used = finished
                    .model_used
                    .map(|model| truncate_chars(&redactor.redact(&model), 100))
                    .or(run.snapshot.model_used.take());
                run.snapshot.input_tokens = finished.input_tokens.or(run.snapshot.input_tokens);
                run.snapshot.output_tokens = finished.output_tokens.or(run.snapshot.output_tokens);
                (RunState::Succeeded, "Succeeded".to_owned())
            }
            Outcome::Failed(message) => {
                let message = truncate_chars(&redactor.redact(&message), 1000);
                run.snapshot.error = Some(message.clone());
                (RunState::Failed, format!("Failed: {message}"))
            }
            Outcome::Cancelled => (RunState::Cancelled, "Cancelled".to_owned()),
            Outcome::TimedOut => {
                run.snapshot.error = Some("The agent did not finish in time.".to_owned());
                (RunState::TimedOut, "Timed out".to_owned())
            }
        };
        run.snapshot.state = new_state;
        push_event(run, RunEventKind::State, &summary, limits);
        run.pending = None;
        state.finished.push_back(id.to_owned());
    }
    state.running = state.running.saturating_sub(1);
    prune_finished(&mut state, limits);
    dispatch(shared, &mut state);
}

/// Drops the oldest finished runs beyond the limit on how many are kept.
fn prune_finished(state: &mut State, limits: &SupervisorLimits) {
    while state.finished.len() > limits.max_retained_runs {
        if let Some(old) = state.finished.pop_front() {
            state.runs.remove(&old);
            state.order.retain(|known| *known != old);
        }
    }
}

/// Runs agents for the app: a queue with a limit on how many run at once, a log of events for
/// each run, and a way to stop them.
pub struct AgentSupervisor {
    shared: Arc<Shared>,
}

impl AgentSupervisor {
    /// A supervisor that runs the built-in adapters, with the app's own environment as the
    /// source of what agents are given.
    pub fn new(max_concurrent: u32) -> Self {
        Self::with_parts(
            max_concurrent,
            Arc::new(BuiltinAdapters),
            EnvSource::from_process(),
            SupervisorLimits::default(),
        )
    }

    pub(crate) fn with_parts(
        max_concurrent: u32,
        adapters: Arc<dyn AdapterRegistry>,
        env: EnvSource,
        limits: SupervisorLimits,
    ) -> Self {
        Self {
            shared: Arc::new(Shared {
                shutdown_lock: Mutex::new(()),
                state: Mutex::new(State {
                    runs: HashMap::new(),
                    order: Vec::new(),
                    queue: VecDeque::new(),
                    finished: VecDeque::new(),
                    running: 0,
                    max_concurrent: max_concurrent.clamp(1, MAX_CONCURRENT_RUNS) as usize,
                    next_id: 1,
                    shutting_down: false,
                    threads: Vec::new(),
                }),
                adapters,
                env,
                limits,
            }),
        }
    }

    /// Changes how many runs may be going at once. Runs that are going are not stopped.
    pub fn set_max_concurrent(&self, value: u32) {
        let mut state = self.shared.lock();
        state.max_concurrent = value.clamp(1, MAX_CONCURRENT_RUNS) as usize;
        dispatch(&self.shared, &mut state);
    }

    /// Checks `request` and puts it in the queue. Returns the run's id at once. A request that
    /// is refused is reported with the app's error type, with a message for the user.
    pub fn start_run(&self, request: RunRequest) -> Result<String, GitCraftError> {
        self.start_checked(request).map_err(GitCraftError::from)
    }

    /// Like [`Self::start_run`], with the reason for a refusal as an [`AgentError`].
    pub(crate) fn start_checked(&self, request: RunRequest) -> Result<String, AgentError> {
        validate_run_request(&request)?;
        let redactor = Arc::new(Redactor::new(&request.profile_env, &request.secret_env));
        let mut state = self.shared.lock();
        if state.shutting_down {
            return Err(AgentError::ShuttingDown);
        }
        let id = format!("run-{}", state.next_id);
        state.next_id += 1;
        let mut run = Run {
            snapshot: RunSnapshot {
                run_id: id.clone(),
                adapter: request.adapter,
                task: request.task,
                state: RunState::Queued,
                queue_position: None,
                started_at_ms: None,
                finished_at_ms: None,
                model_used: None,
                input_tokens: None,
                output_tokens: None,
                result_text: None,
                error: None,
                stderr_tail: None,
            },
            events: Vec::new(),
            cancel: Arc::new(AtomicBool::new(false)),
            pending: Some(request),
            redactor,
            events_full: false,
        };
        push_event(&mut run, RunEventKind::State, "Queued", &self.shared.limits);
        state.runs.insert(id.clone(), run);
        state.order.push(id.clone());
        state.queue.push_back(id.clone());
        dispatch(&self.shared, &mut state);
        Ok(id)
    }

    /// The events of a run after number `after_seq`, oldest first. A new caller passes 0.
    pub fn poll_events(&self, run_id: &str, after_seq: u64) -> Vec<RunEvent> {
        let state = self.shared.lock();
        state.runs.get(run_id).map_or_else(Vec::new, |run| {
            run.events
                .iter()
                .filter(|event| event.seq > after_seq)
                .cloned()
                .collect()
        })
    }

    pub fn snapshot(&self, run_id: &str) -> Option<RunSnapshot> {
        let state = self.shared.lock();
        state.runs.get(run_id).map(|run| snapshot_of(&state, run))
    }

    /// Every run the supervisor still holds, oldest first.
    pub fn list_runs(&self) -> Vec<RunSnapshot> {
        let state = self.shared.lock();
        state
            .order
            .iter()
            .filter_map(|id| state.runs.get(id))
            .map(|run| snapshot_of(&state, run))
            .collect()
    }

    /// Stops a run. A queued run is removed from the queue. A running one is asked to end and,
    /// if it does not, killed along with everything it started. Does nothing for a run that
    /// has ended.
    pub fn cancel(&self, run_id: &str) {
        let mut state = self.shared.lock();
        cancel_in(&self.shared, &mut state, run_id);
    }

    /// Stops every run and waits for them to end. Starting a run afterwards fails.
    pub fn shutdown(&self) {
        // Only one shutdown runs at a time. Another caller waits here until it is done, so
        // every caller returns only once the runs have ended.
        let _only_one = self
            .shared
            .shutdown_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let threads = {
            let mut state = self.shared.lock();
            state.shutting_down = true;
            let ids: Vec<String> = state.order.clone();
            for id in ids {
                cancel_in(&self.shared, &mut state, &id);
            }
            std::mem::take(&mut state.threads)
        };
        for handle in threads {
            let _ = handle.join();
        }
    }
}

fn snapshot_of(state: &State, run: &Run) -> RunSnapshot {
    let mut snapshot = run.snapshot.clone();
    if snapshot.state == RunState::Queued {
        snapshot.queue_position = state
            .queue
            .iter()
            .position(|id| *id == snapshot.run_id)
            .map(|index| index as u32 + 1);
    }
    snapshot
}

fn cancel_in(shared: &Arc<Shared>, state: &mut State, run_id: &str) {
    let queued = state.queue.iter().position(|id| id == run_id);
    if let Some(index) = queued {
        state.queue.remove(index);
        if let Some(run) = state.runs.get_mut(run_id) {
            run.pending = None;
            run.snapshot.state = RunState::Cancelled;
            run.snapshot.finished_at_ms = Some(now_ms());
            push_event(run, RunEventKind::State, "Cancelled", &shared.limits);
        }
        state.finished.push_back(run_id.to_owned());
        // Cancelled runs count toward the limit at once, whatever else is running.
        prune_finished(state, &shared.limits);
        return;
    }
    // A run that has left the queue but not yet been marked as running is also asked to stop.
    // The runner looks at the flag before it starts anything.
    if let Some(run) = state.runs.get(run_id) {
        if !run.snapshot.state.is_finished() {
            run.cancel.store(true, Ordering::Release);
        }
    }
}

impl Drop for AgentSupervisor {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl std::fmt::Debug for AgentSupervisor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.shared.lock();
        f.debug_struct("AgentSupervisor")
            .field("runs", &state.runs.len())
            .field("running", &state.running)
            .field("queued", &state.queue.len())
            .finish()
    }
}
