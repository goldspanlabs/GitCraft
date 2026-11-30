//! Running one agent process: starting it in its own process group, feeding it, reading what
//! it prints, and ending it, and everything it started, on a timeout or a cancel.

use std::{
    ffi::{OsStr, OsString},
    io::{self, Write},
    os::{fd::AsRawFd, unix::process::CommandExt},
    panic::{catch_unwind, AssertUnwindSafe},
    path::Path,
    process::{Child, ChildStdin, Command, ExitStatus, Stdio},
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
    quick::{
        drop_leading_partial_line, drop_unfinished_line, kill_group, read_pipe, run_quick_unless,
        signal_group, spawn_retrying, PipeEnd,
    },
    RunEventKind, RunRequest,
};

/// The most standard output a review may print. Its output repeats every file the agent reads.
const REVIEW_STDOUT_CAP: usize = 32 * 1024 * 1024;

/// The most each command asked before a run may take (see `Adapter::prepare`). Listing MCP
/// servers can wait several seconds on a web server that does not answer.
const PREPARE_TIMEOUT: Duration = Duration::from_secs(15);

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
    /// A thread that reads or writes the agent's pipes failed, so the run cannot be trusted.
    Internal,
    WaitFailed(String),
}

const INTERNAL_ERROR: &str = "An internal error stopped the run.";

/// Stops a signal from ending the whole app when this thread writes to a pipe that has been
/// closed. The write reports an error instead. Only this thread is affected.
pub(super) fn block_sigpipe_in_this_thread() {
    // SAFETY: `set` is initialised by `sigemptyset` before it is used, and the calls only
    // change the signal mask of the calling thread.
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGPIPE);
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
    }
}

/// What the threads that read and write an agent's pipes tell the runner.
#[derive(Clone)]
struct IoFlags {
    /// Set to end the threads. They end within about a tenth of a second.
    stop: Arc<AtomicBool>,
    /// The agent printed more than the limit.
    too_much: Arc<AtomicBool>,
    /// A thread failed, for example because the adapter panicked while reading a line.
    failed: Arc<AtomicBool>,
}

fn spawn_stdout_reader(
    mut pipe: std::process::ChildStdout,
    flags: IoFlags,
    cap: usize,
    adapter: Arc<dyn Adapter>,
    sink: Arc<dyn RunSink>,
) -> JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut all: Vec<u8> = Vec::new();
        let mut line: Vec<u8> = Vec::new();
        // Once the limit is passed, output is read and thrown away. The line that was being
        // collected is dropped, since its end is missing and what is left could hold the start
        // of a secret, and nothing after the gap is joined onto it.
        let mut overflowed = false;
        // A line longer than `MAX_LINE_BYTES` is skipped whole. Cutting it would give the
        // adapter a prefix that ends in the middle of whatever was being written, which could
        // be a secret that can no longer be recognised.
        let mut skip_line = false;
        let handle_line = |bytes: &[u8]| {
            let text = String::from_utf8_lossy(bytes);
            let read = catch_unwind(AssertUnwindSafe(|| {
                adapter.parse_line(text.trim_end_matches('\r'))
            }));
            // A bug in the adapter ends the run. It is not shown as an empty answer.
            let Ok(events) = read else {
                flags.failed.store(true, Ordering::Release);
                return;
            };
            for event in events {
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
        let end = read_pipe(&mut pipe, &flags.stop, |chunk| {
            if overflowed {
                return;
            }
            if all.len() + chunk.len() > cap {
                overflowed = true;
                flags.too_much.store(true, Ordering::Release);
                line.clear();
                drop_unfinished_line(&mut all);
                return;
            }
            all.extend_from_slice(chunk);
            for &byte in chunk {
                if byte == b'\n' {
                    if !skip_line {
                        handle_line(&line);
                    }
                    line.clear();
                    skip_line = false;
                } else if skip_line {
                    // The rest of a line that was too long.
                } else if line.len() < MAX_LINE_BYTES {
                    line.push(byte);
                } else {
                    skip_line = true;
                    line.clear();
                }
            }
        });
        match end {
            PipeEnd::Closed => {
                if !line.is_empty() && !overflowed && !skip_line {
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
        let mut cut = false;
        let end = read_pipe(&mut pipe, &stop, |chunk| {
            tail.extend_from_slice(chunk);
            if tail.len() > keep {
                let excess = tail.len() - keep;
                tail.drain(..excess);
                cut = true;
            }
        });
        if end == PipeEnd::Stopped {
            drop_unfinished_line(&mut tail);
        }
        // The start was cut off, so the first line is only a tail. A secret that began in the
        // cut part could not be recognised in it, and trimming spaces later would not help.
        if cut {
            drop_leading_partial_line(&mut tail);
        }
        tail
    })
}

/// Writes `data` to the agent's standard input, until it is all written, the agent closes its
/// input, or `stop` is set.
///
/// Writing waits with a short timeout instead of blocking. A helper that left the agent's
/// process group can keep the read end of the pipe open and never read from it, and a plain
/// blocking write would then never return, even after the agent was killed.
fn write_input(mut stdin: ChildStdin, data: Vec<u8>, stop: Arc<AtomicBool>) {
    block_sigpipe_in_this_thread();
    let fd = stdin.as_raw_fd();
    // SAFETY: `fd` is the open write end of the pipe, owned by `stdin` for this whole function.
    // Making it non-blocking changes only this end of the pipe.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags >= 0 {
            libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
    }
    let mut written = 0;
    while written < data.len() && !stop.load(Ordering::Acquire) {
        match stdin.write(&data[written..]) {
            Ok(0) => break,
            Ok(n) => written += n,
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                let mut poll_fd = libc::pollfd {
                    fd,
                    events: libc::POLLOUT,
                    revents: 0,
                };
                // SAFETY: `poll_fd` is a valid `pollfd` that lives for the whole call, and the
                // count of 1 matches it.
                unsafe {
                    libc::poll(&mut poll_fd, 1, 50);
                }
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            // The agent closed its input early, which is its choice.
            Err(_) => break,
        }
    }
}

/// Waits up to `grace` for the readers to see their pipes close, then stops any still waiting
/// and joins them all.
fn finish_readers(
    stop: &AtomicBool,
    readers: [JoinHandle<Vec<u8>>; 2],
    grace: Duration,
) -> ([Vec<u8>; 2], bool) {
    let deadline = Instant::now() + grace;
    while Instant::now() < deadline && readers.iter().any(|reader| !reader.is_finished()) {
        thread::sleep(Duration::from_millis(5));
    }
    stop.store(true, Ordering::Release);
    // A reader that panicked has no output to give. That is not the same as no output.
    let mut failed = false;
    let outputs = readers.map(|reader| {
        reader.join().unwrap_or_else(|_| {
            failed = true;
            Vec::new()
        })
    });
    (outputs, failed)
}

/// Whether any process is left in the group led by `leader`.
fn group_has_members(leader: u32) -> bool {
    // SAFETY: signal 0 only checks that the group exists. Nothing is sent.
    let found = unsafe { libc::killpg(leader as libc::pid_t, 0) };
    found == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Asks the process group to end, gives it `grace` to do so, then kills it and everything in
/// it. The wait lasts until the program **and** everything it started have ended, or `grace`
/// is up, so a helper that is cleaning up after the request is not killed because the program
/// itself ended first. The direct child is killed as well, because a program can leave the
/// group it started in, and waiting for it would otherwise never end.
fn terminate(child: &mut Child, leader: u32, grace: Duration) {
    signal_group(leader, libc::SIGTERM);
    let until = Instant::now() + grace;
    while Instant::now() < until {
        let child_ended = matches!(child.try_wait(), Ok(Some(_)));
        if child_ended && !group_has_members(leader) {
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
    let mut spec = match adapter.build_command(request, work.path()) {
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

    // The run's time limit covers what is asked before it as well as the run itself.
    let deadline = Instant::now() + Duration::from_secs(u64::from(request.timeout_secs));
    let program = spec.program.clone();
    let prepared = adapter.prepare(&mut spec, &|args| {
        let args: Vec<&OsStr> = args.iter().map(OsString::as_os_str).collect();
        let limit = PREPARE_TIMEOUT.min(deadline.saturating_duration_since(Instant::now()));
        if limit.is_zero() {
            return None;
        }
        let answer =
            run_quick_unless(&program, &args, &child_env, work.path(), limit, cancel).ok()?;
        (answer.status.success() && !answer.truncated).then_some(answer.stdout)
    });

    // A cancel that arrived while the command was being prepared must not start the agent.
    if cancel.load(Ordering::Acquire) {
        return Ended {
            outcome: Outcome::Cancelled,
            stderr_tail: String::new(),
        };
    }
    // Time that ran out is reported as that, whatever the unfinished question looked like.
    if Instant::now() >= deadline {
        return Ended {
            outcome: Outcome::TimedOut,
            stderr_tail: String::new(),
        };
    }
    if let Err(message) = prepared {
        return Ended::failed(message);
    }
    let mut command = Command::new(&spec.program);
    command
        .args(&spec.args)
        // The caller's folder, if it gave one. The run's own files stay in `work`.
        .current_dir(request.work_dir.as_deref().map_or(work.path(), Path::new))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    child_env.apply(&mut command);
    command.envs(spec.env.iter().map(|(name, value)| (name, value)));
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

    let flags = IoFlags {
        stop: Arc::new(AtomicBool::new(false)),
        too_much: Arc::new(AtomicBool::new(false)),
        failed: Arc::new(AtomicBool::new(false)),
    };
    let stdin_writer = child.stdin.take().map(|stdin| {
        let input = spec.stdin.clone();
        let stop = Arc::clone(&flags.stop);
        thread::spawn(move || write_input(stdin, input, stop))
    });
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        terminate(&mut child, leader, limits.term_grace);
        flags.stop.store(true, Ordering::Release);
        if let Some(writer) = stdin_writer {
            let _ = writer.join();
        }
        return Ended::failed("The agent's output could not be read.");
    };
    let stdout_cap = if request.task.is_review() {
        limits.stdout_cap.max(REVIEW_STDOUT_CAP)
    } else {
        limits.stdout_cap
    };
    let readers = [
        spawn_stdout_reader(
            stdout,
            flags.clone(),
            stdout_cap,
            Arc::clone(&adapter),
            Arc::clone(&sink),
        ),
        spawn_stderr_reader(stderr, Arc::clone(&flags.stop), limits.stderr_tail),
    ];

    let started = Instant::now();
    let result: Result<ExitStatus, Stop> = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => {}
            Err(err) => break Err(Stop::WaitFailed(err.to_string())),
        }
        if cancel.load(Ordering::Acquire) {
            break Err(Stop::Cancelled);
        }
        if flags.failed.load(Ordering::Acquire) {
            break Err(Stop::Internal);
        }
        if flags.too_much.load(Ordering::Acquire) {
            break Err(Stop::TooMuchOutput);
        }
        if Instant::now() >= deadline {
            break Err(Stop::TimedOut);
        }
        thread::sleep(poll_delay(started.elapsed()));
    };
    match &result {
        Ok(_) => kill_group(leader), // whatever the agent left running
        Err(_) => {
            // Readers are told first. Ending the agent can close its pipes, and a reader that
            // then sees the end of the pipe must not take a line cut off by the kill for a
            // finished one.
            flags.stop.store(true, Ordering::Release);
            terminate(&mut child, leader, limits.term_grace);
        }
    }
    let ([stdout_bytes, stderr_bytes], reader_failed) =
        finish_readers(&flags.stop, readers, limits.reader_grace);
    // `stop` is set by now, so the writer ends within a moment even if something still holds
    // the other end of the pipe.
    if let Some(writer) = stdin_writer {
        let _ = writer.join();
    }
    let stderr_tail = String::from_utf8_lossy(&stderr_bytes).trim().to_owned();

    let outcome = match result {
        Err(Stop::Cancelled) => Outcome::Cancelled,
        Err(Stop::TimedOut) => Outcome::TimedOut,
        Err(Stop::TooMuchOutput) => Outcome::Failed("The agent printed too much output.".into()),
        Err(Stop::Internal) => Outcome::Failed(INTERNAL_ERROR.into()),
        Err(Stop::WaitFailed(err)) => {
            Outcome::Failed(format!("The agent could not be waited for ({err})."))
        }
        // The agent ended on its own, but a reader may have failed, or the output may have gone
        // over the limit while the readers were still collecting what it left in the pipe.
        Ok(_) if reader_failed || flags.failed.load(Ordering::Acquire) => {
            Outcome::Failed(INTERNAL_ERROR.into())
        }
        Ok(_) if flags.too_much.load(Ordering::Acquire) => {
            Outcome::Failed("The agent printed too much output.".into())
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
