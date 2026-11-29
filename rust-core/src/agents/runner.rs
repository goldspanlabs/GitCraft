//! Running one agent process: starting it in its own process group, feeding it, reading what
//! it prints, and ending it, and everything it started, on a timeout or a cancel.

use std::{
    ffi::OsString,
    io::Write,
    os::unix::process::CommandExt,
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use super::{
    adapters::{Adapter, Finished, LineEvent},
    build_child_env,
    discovery::path_with_program_dir,
    quick::{drop_unfinished_line, kill_group, read_pipe, signal_group, spawn_retrying, PipeEnd},
    RunEventKind, RunRequest,
};

/// The longest line passed to an adapter. A longer one is cut, since no adapter needs more.
const MAX_LINE_BYTES: usize = 64 * 1024;

/// How the supervisor and the runner are limited.
#[derive(Clone, Debug)]
pub struct SupervisorLimits {
    /// Finished runs kept for the UI to read. Older ones are dropped.
    pub max_retained_runs: usize,
    /// Events kept per run. State changes are always kept.
    pub max_events_per_run: usize,
    /// Most standard output kept. A run that prints more is stopped and fails.
    pub stdout_cap: usize,
    /// How much of the end of standard error is kept for error messages.
    pub stderr_tail: usize,
    /// How long a run is given to end after being asked to (SIGTERM), before it is killed.
    pub term_grace: Duration,
    /// How long to wait for the output pipes to close once the process is gone.
    pub reader_grace: Duration,
}

impl Default for SupervisorLimits {
    fn default() -> Self {
        Self {
            max_retained_runs: 200,
            max_events_per_run: 5_000,
            stdout_cap: 8 * 1024 * 1024,
            stderr_tail: 64 * 1024,
            term_grace: Duration::from_secs(2),
            reader_grace: Duration::from_millis(500),
        }
    }
}

/// What a running agent reports back to the supervisor. All text is redacted by the receiver.
pub(crate) trait RunSink: Send + Sync {
    fn event(&self, kind: RunEventKind, text: String);
    fn usage(&self, input_tokens: Option<u64>, output_tokens: Option<u64>);
    fn model(&self, name: String);
}

/// The app's environment and `PATH`, which agents' environments are built from.
#[derive(Clone)]
pub struct EnvSource {
    pub app_env: Vec<(OsString, OsString)>,
    pub path: OsString,
}

impl EnvSource {
    pub fn from_process() -> Self {
        Self {
            app_env: std::env::vars_os().collect(),
            path: crate::git_cli::augmented_path(),
        }
    }
}

// The app's environment can hold tokens, so `Debug` shows only the names in it.
impl std::fmt::Debug for EnvSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EnvSource")
            .field("path", &self.path)
            .field(
                "app_env",
                &self
                    .app_env
                    .iter()
                    .map(|(name, _)| name)
                    .collect::<Vec<_>>(),
            )
            .finish()
    }
}

pub(crate) enum Outcome {
    Succeeded(Finished),
    /// A message for the user.
    Failed(String),
    Cancelled,
    TimedOut,
}

pub(crate) struct Ended {
    pub outcome: Outcome,
    /// The end of what the agent wrote to standard error, not yet redacted.
    pub stderr_tail: String,
}

impl Ended {
    fn failed(message: impl Into<String>) -> Self {
        Self {
            outcome: Outcome::Failed(message.into()),
            stderr_tail: String::new(),
        }
    }
}

enum Stop {
    Cancelled,
    TimedOut,
    TooMuchOutput,
    WaitFailed(String),
}

/// Stops a signal from ending the whole app when this thread writes to a pipe that has been
/// closed. The write reports an error instead. Only this thread is affected.
fn block_sigpipe_in_this_thread() {
    // SAFETY: `set` is initialised by `sigemptyset` before it is used, and the calls only
    // change the signal mask of the calling thread.
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGPIPE);
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
    }
}

fn spawn_stdout_reader(
    mut pipe: std::process::ChildStdout,
    stop: Arc<AtomicBool>,
    too_much: Arc<AtomicBool>,
    cap: usize,
    adapter: Arc<dyn Adapter>,
    sink: Arc<dyn RunSink>,
) -> JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut all: Vec<u8> = Vec::new();
        let mut line: Vec<u8> = Vec::new();
        let handle_line = |bytes: &[u8]| {
            let text = String::from_utf8_lossy(bytes);
            for event in adapter.parse_line(text.trim_end_matches('\r')) {
                match event {
                    LineEvent::Activity(text) => sink.event(RunEventKind::Activity, text),
                    LineEvent::Usage {
                        input_tokens,
                        output_tokens,
                    } => sink.usage(input_tokens, output_tokens),
                    LineEvent::Model(name) => sink.model(name),
                }
            }
        };
        let end = read_pipe(&mut pipe, &stop, |chunk| {
            if all.len() + chunk.len() > cap {
                too_much.store(true, Ordering::Release);
                return;
            }
            all.extend_from_slice(chunk);
            for &byte in chunk {
                if byte == b'\n' {
                    handle_line(&line);
                    line.clear();
                } else if line.len() < MAX_LINE_BYTES {
                    line.push(byte);
                }
            }
        });
        match end {
            PipeEnd::Closed => {
                if !line.is_empty() {
                    handle_line(&line);
                }
            }
            // The pipe may still have been open for something the agent left running. The line
            // that was being written when reading stopped is not used, since it could hold the
            // start of a secret that can no longer be recognised.
            PipeEnd::Stopped => drop_unfinished_line(&mut all),
        }
        all
    })
}

fn spawn_stderr_reader(
    mut pipe: std::process::ChildStderr,
    stop: Arc<AtomicBool>,
    keep: usize,
) -> JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut tail: Vec<u8> = Vec::new();
        let end = read_pipe(&mut pipe, &stop, |chunk| {
            tail.extend_from_slice(chunk);
            if tail.len() > keep {
                let excess = tail.len() - keep;
                tail.drain(..excess);
            }
        });
        if end == PipeEnd::Stopped {
            drop_unfinished_line(&mut tail);
        }
        tail
    })
}

/// Waits up to `grace` for the readers to see their pipes close, then stops any still waiting
/// and joins them all.
fn finish_readers(
    stop: &AtomicBool,
    readers: [JoinHandle<Vec<u8>>; 2],
    grace: Duration,
) -> [Vec<u8>; 2] {
    let deadline = Instant::now() + grace;
    while Instant::now() < deadline && readers.iter().any(|reader| !reader.is_finished()) {
        thread::sleep(Duration::from_millis(5));
    }
    stop.store(true, Ordering::Release);
    readers.map(|reader| reader.join().unwrap_or_default())
}

/// Asks the process group to end, gives it `grace` to do so, then kills it and everything in
/// it. The direct child is killed as well, because a program can leave the group it started
/// in, and waiting for it would otherwise never end.
fn terminate(child: &mut Child, leader: u32, grace: Duration) {
    signal_group(leader, libc::SIGTERM);
    let until = Instant::now() + grace;
    while Instant::now() < until {
        if matches!(child.try_wait(), Ok(Some(_))) {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    kill_group(leader);
    let _ = child.kill();
    let _ = child.wait();
}

fn plain_file_name(name: &str) -> bool {
    !name.is_empty() && Path::new(name).file_name().is_some_and(|f| f == name)
}

fn poll_delay(elapsed: Duration) -> Duration {
    (elapsed / 8).clamp(Duration::from_micros(500), Duration::from_millis(20))
}

/// Runs the agent for `request` to the end and says how it went.
pub(crate) fn run_agent(
    request: &RunRequest,
    adapter: Arc<dyn Adapter>,
    env: &EnvSource,
    cancel: &AtomicBool,
    sink: Arc<dyn RunSink>,
    limits: &SupervisorLimits,
) -> Ended {
    if cancel.load(Ordering::Acquire) {
        return Ended {
            outcome: Outcome::Cancelled,
            stderr_tail: String::new(),
        };
    }
    let work = match tempfile::tempdir() {
        Ok(work) => work,
        Err(err) => return Ended::failed(format!("Could not make a working folder: {err}")),
    };
    let spec = match adapter.build_command(request, work.path()) {
        Ok(spec) => spec,
        Err(message) => return Ended::failed(message),
    };
    for (name, contents) in &spec.files {
        if !plain_file_name(name) {
            return Ended::failed("An agent asked for a file outside its working folder.");
        }
        if let Err(err) = std::fs::write(work.path().join(name), contents) {
            return Ended::failed(format!("Could not prepare the working folder: {err}"));
        }
    }

    // The folder that holds the program goes first on PATH, so a script installed with a
    // version manager finds the runtime that sits beside it.
    let path = path_with_program_dir(&env.path, &spec.program);
    let child_env = match build_child_env(
        &env.app_env,
        &path,
        request.adapter,
        &request.profile_env,
        &request.secret_env,
    ) {
        Ok(child_env) => child_env,
        Err(err) => return Ended::failed(err.to_string()),
    };

    let mut command = Command::new(&spec.program);
    command
        .args(&spec.args)
        .current_dir(work.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    child_env.apply(&mut command);
    let spawned = spawn_retrying(&mut command);
    // The secrets are in the child now. Nothing here needs them again.
    drop(child_env);
    drop(command);
    let mut child = match spawned {
        Ok(child) => child,
        Err(err) => return Ended::failed(format!("The agent could not be started ({err}).")),
    };
    let leader = child.id();
    sink.event(RunEventKind::State, "Started the agent".to_owned());

    let stdin_writer = child.stdin.take().map(|mut stdin| {
        let input = spec.stdin.clone();
        thread::spawn(move || {
            block_sigpipe_in_this_thread();
            // An error means the agent closed its input early, which is its choice.
            let _ = stdin.write_all(&input);
        })
    });
    let stop = Arc::new(AtomicBool::new(false));
    let too_much = Arc::new(AtomicBool::new(false));
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        terminate(&mut child, leader, limits.term_grace);
        return Ended::failed("The agent's output could not be read.");
    };
    let readers = [
        spawn_stdout_reader(
            stdout,
            Arc::clone(&stop),
            Arc::clone(&too_much),
            limits.stdout_cap,
            Arc::clone(&adapter),
            Arc::clone(&sink),
        ),
        spawn_stderr_reader(stderr, Arc::clone(&stop), limits.stderr_tail),
    ];

    let started = Instant::now();
    let deadline = started + Duration::from_secs(u64::from(request.timeout_secs));
    let result: Result<ExitStatus, Stop> = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => {}
            Err(err) => break Err(Stop::WaitFailed(err.to_string())),
        }
        if cancel.load(Ordering::Acquire) {
            break Err(Stop::Cancelled);
        }
        if too_much.load(Ordering::Acquire) {
            break Err(Stop::TooMuchOutput);
        }
        if Instant::now() >= deadline {
            break Err(Stop::TimedOut);
        }
        thread::sleep(poll_delay(started.elapsed()));
    };
    match &result {
        Ok(_) => kill_group(leader), // whatever the agent left running
        Err(_) => terminate(&mut child, leader, limits.term_grace),
    }
    let [stdout_bytes, stderr_bytes] = finish_readers(&stop, readers, limits.reader_grace);
    if let Some(writer) = stdin_writer {
        let _ = writer.join();
    }
    let stderr_tail = String::from_utf8_lossy(&stderr_bytes).trim().to_owned();

    let outcome = match result {
        Err(Stop::Cancelled) => Outcome::Cancelled,
        Err(Stop::TimedOut) => Outcome::TimedOut,
        Err(Stop::TooMuchOutput) => Outcome::Failed("The agent printed too much output.".into()),
        Err(Stop::WaitFailed(err)) => {
            Outcome::Failed(format!("The agent could not be waited for ({err})."))
        }
        Ok(status) => {
            let stdout = String::from_utf8_lossy(&stdout_bytes);
            match adapter.finish(status.code(), &stdout, work.path()) {
                Ok(finished) if status.success() => Outcome::Succeeded(finished),
                Ok(_) => Outcome::Failed(format!("The agent stopped with an error ({status}).")),
                Err(message) => Outcome::Failed(message),
            }
        }
    };
    Ended {
        outcome,
        stderr_tail,
    }
}
