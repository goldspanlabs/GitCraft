//! Runs a short command (a version or status check) with a time limit and bounded output.
//!
//! The command gets its own process group, so on a timeout it and anything it started are
//! stopped together. This matters for the login-shell lookup, where a slow shell profile may
//! have started helpers. Long-running agent runs use the supervisor instead.

use std::{
    ffi::OsStr,
    io::{self, Read, Write},
    os::{fd::AsRawFd, unix::process::CommandExt},
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use super::{runner::block_sigpipe_in_this_thread, ChildEnv};

/// How much of each output stream is kept. Anything past this is read and dropped, so a chatty
/// command cannot block on a full pipe.
const OUTPUT_CAP: usize = 64 * 1024;

pub struct QuickOutput {
    pub status: ExitStatus,
    pub stdout: String,
    pub stderr: String,
    /// Whether either stream had more output than was kept. A secret can be cut in two at the
    /// limit, and the part that is left cannot be recognised and removed, so anything that
    /// parses or shows this output must not trust it when this is set.
    pub truncated: bool,
}

// Output can contain whatever the agent printed, including credentials, so `Debug` shows only
// its size.
impl std::fmt::Debug for QuickOutput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QuickOutput")
            .field("status", &self.status)
            .field("stdout_bytes", &self.stdout.len())
            .field("stderr_bytes", &self.stderr.len())
            .field("truncated", &self.truncated)
            .finish()
    }
}

impl QuickOutput {
    /// The exit code, or `None` if the command was ended by a signal.
    pub fn code(&self) -> Option<i32> {
        self.status.code()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum QuickError {
    /// The program could not be started. Carries the system's message.
    Spawn(String),
    TimedOut,
    /// Stopped from outside, because the app is quitting.
    Stopped,
}

impl std::fmt::Display for QuickError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            QuickError::Spawn(message) => write!(f, "could not be started ({message})"),
            QuickError::TimedOut => write!(f, "did not finish in time"),
            QuickError::Stopped => write!(f, "was stopped"),
        }
    }
}

/// What a reader thread kept from one stream.
#[derive(Default)]
struct Captured {
    bytes: Vec<u8>,
    /// Some output was read and dropped because of `OUTPUT_CAP`.
    truncated: bool,
}

/// How often a reader thread looks up from waiting for output to see whether it was told to
/// stop. A stopped reader ends within about this long.
const READ_POLL_MS: i32 = 50;

/// Why [`read_pipe`] returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PipeEnd {
    /// The other end closed, so everything that was written has been read.
    Closed,
    /// The reader was told to stop first. Something may still be written to the pipe, and a
    /// line that was being written may be cut in two.
    Stopped,
}

/// Reads `pipe` until it closes or `stop` is set, passing each chunk to `on_chunk`.
///
/// A helper that escapes the command's process group can keep the pipe open after the command
/// is gone, so a plain blocking read could wait forever and leave a thread (and a file
/// descriptor) behind. This waits for output with a short timeout instead, so a reader can
/// always be stopped.
pub(crate) fn read_pipe<R: Read + AsRawFd>(
    pipe: &mut R,
    stop: &AtomicBool,
    mut on_chunk: impl FnMut(&[u8]),
) -> PipeEnd {
    let fd = pipe.as_raw_fd();
    let mut chunk = [0u8; 8192];
    while !stop.load(Ordering::Acquire) {
        let mut poll_fd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `poll_fd` is a valid `pollfd` that lives for the whole call, and the count
        // of 1 matches it.
        let ready = unsafe { libc::poll(&mut poll_fd, 1, READ_POLL_MS) };
        if ready < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return PipeEnd::Closed;
        }
        if ready == 0 {
            continue;
        }
        // Something is readable, or the other end closed, which reads as zero bytes.
        match pipe.read(&mut chunk) {
            // A close seen after the stop flag was set may only be the agent being ended in
            // the middle of a line, so it is reported as a stop and the line is not trusted.
            Ok(0) | Err(_) if stop.load(Ordering::Acquire) => return PipeEnd::Stopped,
            Ok(0) | Err(_) => return PipeEnd::Closed,
            Ok(n) => on_chunk(&chunk[..n]),
        }
    }
    PipeEnd::Stopped
}

/// Cuts `bytes` back to the end of its last complete line. Used when a reader was stopped
/// before the pipe closed: the unfinished line at the end may hold the start of a secret, and
/// the part that was read could not be recognised and removed.
pub(crate) fn drop_unfinished_line(bytes: &mut Vec<u8>) {
    let keep = bytes.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    bytes.truncate(keep);
}

/// Cuts `bytes` forward to the start of its first complete line, dropping everything before it
/// (all of it, if there is no line break). Used when the start of the output was cut off: the
/// first line is then only a tail, and a secret that began in the cut part cannot be
/// recognised in what is left.
pub(crate) fn drop_leading_partial_line(bytes: &mut Vec<u8>) {
    let start = bytes
        .iter()
        .position(|&b| b == b'\n')
        .map_or(bytes.len(), |i| i + 1);
    bytes.drain(..start);
}

/// Reads `pipe` on its own thread, keeping at most `OUTPUT_CAP` bytes and dropping the rest.
fn spawn_reader<R: Read + AsRawFd + Send + 'static>(
    pipe: R,
    stop: Arc<AtomicBool>,
) -> JoinHandle<Captured> {
    spawn_watching_reader(pipe, stop, |_| {})
}

/// [`spawn_reader`], also showing `watch` everything kept so far after each piece of output.
fn spawn_watching_reader<R: Read + AsRawFd + Send + 'static>(
    mut pipe: R,
    stop: Arc<AtomicBool>,
    mut watch: impl FnMut(&[u8]) + Send + 'static,
) -> JoinHandle<Captured> {
    thread::spawn(move || {
        let mut kept = Captured::default();
        let end = read_pipe(&mut pipe, &stop, |chunk| {
            let room = OUTPUT_CAP.saturating_sub(kept.bytes.len());
            kept.bytes
                .extend_from_slice(&chunk[..chunk.len().min(room)]);
            kept.truncated |= chunk.len() > room;
            watch(&kept.bytes);
        });
        if end == PipeEnd::Stopped {
            drop_unfinished_line(&mut kept.bytes);
        }
        kept
    })
}

/// Waits up to `grace` for the readers to reach the end of their pipes, then tells any that
/// are still waiting to stop, and joins them all. Every thread started by `run_quick` ends
/// here, whatever way the command ended.
fn finish_readers(
    stop: &AtomicBool,
    readers: [Option<JoinHandle<Captured>>; 2],
    grace: Duration,
) -> [Captured; 2] {
    let deadline = Instant::now() + grace;
    while Instant::now() < deadline && readers.iter().flatten().any(|reader| !reader.is_finished())
    {
        thread::sleep(Duration::from_millis(5));
    }
    stop.store(true, Ordering::Release);
    readers.map(|reader| {
        reader
            .map(|reader| reader.join().unwrap_or_default())
            .unwrap_or_default()
    })
}

/// How many times to try again when the program is busy, and how long to wait between tries.
const BUSY_RETRIES: u32 = 10;
const BUSY_WAIT: Duration = Duration::from_millis(25);

/// Starts `command`, trying again a few times if the system says the program file is busy.
///
/// "Text file busy" (`ETXTBSY`) means some process has the file open for writing. That happens
/// for real when an agent updates itself while it is being started, and it also happens when
/// another thread forks while the file is being written, because the child holds a copy of the
/// open file until it starts its own program. Either way it passes within a moment, so a short
/// wait and another try is the right answer, not an error shown to the user.
pub(crate) fn spawn_retrying(command: &mut Command) -> io::Result<Child> {
    let mut retries = 0;
    loop {
        match command.spawn() {
            Err(err) if err.raw_os_error() == Some(libc::ETXTBSY) && retries < BUSY_RETRIES => {
                retries += 1;
                thread::sleep(BUSY_WAIT);
            }
            result => return result,
        }
    }
}

/// Sends `signal` to every process in the group led by `leader`.
pub(crate) fn signal_group(leader: u32, signal: libc::c_int) {
    // SAFETY: killpg only sends a signal. The group was created by this module, and a stale
    // id at worst reports an error that is ignored.
    unsafe {
        libc::killpg(leader as libc::pid_t, signal);
    }
}

/// Ends every process in the group led by `leader`, without giving them time to clean up.
pub(crate) fn kill_group(leader: u32) {
    signal_group(leader, libc::SIGKILL);
}

/// Ends a command that is still running, and everything it started, and collects it.
///
/// The group is signalled for the helpers it started. The command itself is killed directly as
/// well, because a program can move out of the group it was started in, and then signalling the
/// group misses it and waiting for it would never end.
fn stop_command(child: &mut Child, leader: u32) {
    kill_group(leader);
    let _ = child.kill();
    let _ = child.wait();
}

/// The short commands running now, and whether new ones are refused. The app stops these when it
/// quits, so a check that is still running does not outlive it.
///
/// A command is started and listed while this is locked, and a stop is made while it is locked,
/// so a command is never started after the stop looked, and never missed between starting and
/// being listed.
struct Registry {
    /// Set by a stop for good: no command starts after it.
    refusing: bool,
    /// The leader of each command's process group, and a flag that asks that command to stop.
    active: Vec<(u32, Arc<AtomicBool>)>,
}

static REGISTRY: Mutex<Registry> = Mutex::new(Registry {
    refusing: false,
    active: Vec::new(),
});

fn lock(registry: &Mutex<Registry>) -> std::sync::MutexGuard<'_, Registry> {
    registry
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Takes a command off the list when it ends, however it ends.
struct Listed<'a> {
    registry: &'a Mutex<Registry>,
    leader: u32,
}

impl Drop for Listed<'_> {
    fn drop(&mut self) {
        lock(self.registry)
            .active
            .retain(|(leader, _)| *leader != self.leader);
    }
}

/// Stops the listed commands whose group leader `which` accepts, and everything they started.
/// Each returns `QuickError::Stopped` to its caller. With `refuse`, no command starts after this.
fn stop_in(registry: &Mutex<Registry>, which: impl Fn(u32) -> bool, refuse: bool) {
    let mut state = lock(registry);
    if refuse {
        state.refusing = true;
    }
    for (leader, cancel) in state.active.iter().filter(|(leader, _)| which(*leader)) {
        cancel.store(true, Ordering::Release);
        kill_group(*leader);
    }
}

/// Waits until no command is listed, or `limit` has passed. A listed command is removed only
/// once its own cleanup is done (the command and its group ended, its readers joined).
fn wait_until_idle(registry: &Mutex<Registry>, limit: Duration) {
    let until = Instant::now() + limit;
    while Instant::now() < until && !lock(registry).active.is_empty() {
        thread::sleep(Duration::from_millis(10));
    }
}

fn stop_all_in(registry: &Mutex<Registry>, limit: Duration) {
    stop_in(registry, |_| true, true);
    wait_until_idle(registry, limit);
}

/// Stops every short command running now (the agent checks), refuses new ones, and waits for
/// them to be cleaned up. Used when the app quits.
pub fn stop_active_commands() {
    stop_all_in(&REGISTRY, Duration::from_secs(3));
}

/// Runs `program` with `args` in `cwd`, with exactly the environment `env` and no standard
/// input, and waits at most `timeout`.
///
/// When this returns, the command and everything in its process group are stopped and the
/// reader threads have ended.
pub fn run_quick(
    program: &Path,
    args: &[&str],
    env: &ChildEnv,
    cwd: &Path,
    timeout: Duration,
) -> Result<QuickOutput, QuickError> {
    run_quick_in(&REGISTRY, program, args, env, cwd, timeout, None, None)
}

/// For a program that answers requests and keeps running: writes `input` to its standard input,
/// leaves that open, and stops the program as soon as `answered` accepts what it has printed.
/// Everything else is as for [`run_quick`]. `input` must be small enough to fit in a pipe.
pub fn run_quick_until(
    program: &Path,
    args: &[&str],
    env: &ChildEnv,
    cwd: &Path,
    timeout: Duration,
    input: &[u8],
    answered: fn(&[u8]) -> bool,
) -> Result<QuickOutput, QuickError> {
    let exchange = Some(Exchange { input, answered });
    run_quick_in(&REGISTRY, program, args, env, cwd, timeout, exchange, None)
}

/// Like [`run_quick`], but also stops the command, as [`QuickError::Stopped`], once `cancel`
/// is set.
pub(crate) fn run_quick_unless(
    program: &Path,
    args: &[&OsStr],
    env: &ChildEnv,
    cwd: &Path,
    timeout: Duration,
    cancel: &AtomicBool,
) -> Result<QuickOutput, QuickError> {
    run_quick_in(
        &REGISTRY,
        program,
        args,
        env,
        cwd,
        timeout,
        None,
        Some(cancel),
    )
}

/// What to say to a program, and how to tell that it has answered.
struct Exchange<'a> {
    input: &'a [u8],
    answered: fn(&[u8]) -> bool,
}

#[allow(clippy::too_many_arguments)]
fn run_quick_in(
    registry: &Mutex<Registry>,
    program: &Path,
    args: &[impl AsRef<OsStr>],
    env: &ChildEnv,
    cwd: &Path,
    timeout: Duration,
    exchange: Option<Exchange<'_>>,
    stop_when: Option<&AtomicBool>,
) -> Result<QuickOutput, QuickError> {
    let mut command = Command::new(program);
    command
        .args(args.iter().map(AsRef::as_ref))
        .current_dir(cwd)
        .stdin(if exchange.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    env.apply(&mut command);

    let cancel = Arc::new(AtomicBool::new(false));
    let (mut child, leader) = {
        // Started and listed under one lock hold, so a stop sees it or refuses it.
        let mut state = lock(registry);
        if state.refusing {
            return Err(QuickError::Stopped);
        }
        let child =
            spawn_retrying(&mut command).map_err(|err| QuickError::Spawn(err.to_string()))?;
        let leader = child.id();
        state.active.push((leader, Arc::clone(&cancel)));
        (child, leader)
    };
    let _listed = Listed { registry, leader };
    let stop = Arc::new(AtomicBool::new(false));
    let answered = Arc::new(AtomicBool::new(false));
    let accepts = exchange.as_ref().map(|exchange| exchange.answered);
    let seen = Arc::clone(&answered);
    let readers = [
        child.stdout.take().map(|pipe| {
            spawn_watching_reader(pipe, Arc::clone(&stop), move |kept| {
                if accepts.is_some_and(|accepts| accepts(kept)) {
                    seen.store(true, Ordering::Release);
                }
            })
        }),
        child
            .stderr
            .take()
            .map(|pipe| spawn_reader(pipe, Arc::clone(&stop))),
    ];

    // Held until the command is over: some programs stop answering once their input closes.
    let _input = match (child.stdin.take(), exchange) {
        (Some(mut stdin), Some(exchange)) => {
            let input = exchange.input.to_vec();
            // On its own thread, which can block the signal a closed pipe would send.
            thread::spawn(move || {
                block_sigpipe_in_this_thread();
                // A program that closed its input early has nothing more to be told.
                let _ = stdin.write_all(&input);
                stdin
            })
            .join()
            .ok()
        }
        _ => None,
    };

    let started = Instant::now();
    let deadline = started + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(err) => {
                stop_command(&mut child, leader);
                finish_readers(&stop, readers, Duration::from_millis(250));
                return Err(QuickError::Spawn(err.to_string()));
            }
        }
        if cancel.load(Ordering::Acquire)
            || stop_when.is_some_and(|stop| stop.load(Ordering::Acquire))
        {
            stop_command(&mut child, leader);
            finish_readers(&stop, readers, Duration::from_millis(250));
            return Err(QuickError::Stopped);
        }
        if answered.load(Ordering::Acquire) {
            kill_group(leader);
            let _ = child.kill();
            match child.wait() {
                Ok(status) => break status,
                Err(err) => return Err(QuickError::Spawn(err.to_string())),
            }
        }
        if Instant::now() >= deadline {
            stop_command(&mut child, leader);
            finish_readers(&stop, readers, Duration::from_millis(250));
            return Err(QuickError::TimedOut);
        }
        thread::sleep(
            (started.elapsed() / 8).clamp(Duration::from_micros(500), Duration::from_millis(15)),
        );
    };
    // Being stopped from outside kills the command, which also makes it look finished. It is
    // reported as stopped, not as having produced an answer.
    if cancel.load(Ordering::Acquire) {
        kill_group(leader);
        finish_readers(&stop, readers, Duration::from_millis(250));
        return Err(QuickError::Stopped);
    }
    // Stop anything the command left running in its group. That closes the pipes, so the
    // readers normally reach the end at once. If something escaped the group and still holds
    // a pipe, they are stopped after a short wait and the rest of its output is dropped.
    kill_group(leader);
    let grace = deadline
        .saturating_duration_since(Instant::now())
        .clamp(Duration::from_millis(250), Duration::from_secs(2));
    let [stdout, stderr] = finish_readers(&stop, readers, grace);
    Ok(QuickOutput {
        status,
        stdout: String::from_utf8_lossy(&stdout.bytes).into_owned(),
        stderr: String::from_utf8_lossy(&stderr.bytes).into_owned(),
        truncated: stdout.truncated || stderr.truncated,
    })
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::{
        fs,
        os::unix::fs::PermissionsExt,
        path::{Path, PathBuf},
    };

    /// Writes an executable shell script `name` into `dir` and returns its path.
    pub fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
        fs::create_dir_all(dir).unwrap();
        let path = dir.join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    /// Whether the process `pid` has ended. A zombie that nobody has collected yet counts as
    /// ended, since it is no longer running.
    pub fn process_is_gone(pid: u32) -> bool {
        let output = std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output()
            .unwrap();
        let stat = String::from_utf8_lossy(&output.stdout);
        let stat = stat.trim();
        stat.is_empty() || stat.starts_with('Z')
    }

    /// Waits up to `seconds` for the process to end.
    pub fn wait_until_gone(pid: u32, seconds: u64) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(seconds);
        while std::time::Instant::now() < deadline {
            if process_is_gone(pid) {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        process_is_gone(pid)
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;
    use crate::agents::{build_child_env, AgentAdapter, EnvVar};
    use std::{ffi::OsString, fs};

    fn env_with(extra: &[(&str, &str)]) -> ChildEnv {
        let profile: Vec<EnvVar> = extra
            .iter()
            .map(|(name, value)| EnvVar {
                name: (*name).into(),
                value: (*value).into(),
            })
            .collect();
        build_child_env(
            &[(OsString::from("HOME"), OsString::from("/home/test"))],
            std::ffi::OsStr::new("/usr/bin:/bin"),
            AgentAdapter::ClaudeCode,
            &profile,
            &[],
        )
        .unwrap()
    }

    #[test]
    fn captures_output_and_the_exit_code() {
        let dir = tempfile::tempdir().unwrap();
        let script = write_script(dir.path(), "ok", "echo out; echo err >&2; exit 3");
        let output = run_quick(
            &script,
            &[],
            &env_with(&[]),
            dir.path(),
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(output.stdout, "out\n");
        assert_eq!(output.stderr, "err\n");
        assert_eq!(output.code(), Some(3));
    }

    #[test]
    fn passes_arguments_and_only_the_given_environment() {
        let dir = tempfile::tempdir().unwrap();
        let script = write_script(dir.path(), "show", "echo \"$1 $2\"; env | sort");
        let output = run_quick(
            &script,
            &["a b", "c"],
            &env_with(&[("MY_SETTING", "yes")]),
            dir.path(),
            Duration::from_secs(5),
        )
        .unwrap();
        assert!(output.stdout.starts_with("a b c\n"));
        assert!(output.stdout.contains("MY_SETTING=yes"));
        assert!(output.stdout.contains("HOME=/home/test"));
        assert!(output.stdout.contains("TERM=dumb"));
        assert!(
            !output.stdout.contains("CARGO"),
            "the test runner's variables leaked"
        );
    }

    #[test]
    fn runs_in_the_given_directory_with_no_standard_input() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let script = write_script(dir.path(), "where", "pwd -P; cat; echo done");
        let output = run_quick(
            &script,
            &[],
            &env_with(&[]),
            cwd.path(),
            Duration::from_secs(5),
        )
        .unwrap();
        let expected = fs::canonicalize(cwd.path()).unwrap();
        assert_eq!(output.stdout, format!("{}\ndone\n", expected.display()));
    }

    #[test]
    fn a_command_that_runs_too_long_is_stopped_with_everything_it_started() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("child.pid");
        let script = write_script(
            dir.path(),
            "hang",
            &format!("sleep 60 &\necho $! > {}\nsleep 60", pid_file.display()),
        );
        let started = Instant::now();
        let result = run_quick(
            &script,
            &[],
            &env_with(&[]),
            dir.path(),
            Duration::from_millis(400),
        );
        assert_eq!(result.unwrap_err(), QuickError::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(5));
        let pid: u32 = fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(
            wait_until_gone(pid, 3),
            "the helper process was left running"
        );
    }

    #[test]
    fn helpers_left_running_after_a_normal_exit_are_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("child.pid");
        let script = write_script(
            dir.path(),
            "leaves-a-helper",
            &format!(
                "sleep 60 > /dev/null 2>&1 &\necho $! > {}\necho finished",
                pid_file.display()
            ),
        );
        let output = run_quick(
            &script,
            &[],
            &env_with(&[]),
            dir.path(),
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(output.stdout, "finished\n");
        let pid: u32 = fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(
            wait_until_gone(pid, 3),
            "the helper process was left running"
        );
    }

    #[test]
    fn output_is_capped_without_blocking_the_command() {
        let dir = tempfile::tempdir().unwrap();
        let script = write_script(
            dir.path(),
            "chatty",
            "head -c 300000 /dev/zero | tr '\\0' x; echo; echo end >&2",
        );
        let output = run_quick(
            &script,
            &[],
            &env_with(&[]),
            dir.path(),
            Duration::from_secs(10),
        )
        .unwrap();
        assert_eq!(output.stdout.len(), OUTPUT_CAP);
        assert_eq!(output.stderr, "end\n");
        assert!(output.status.success());
        assert!(output.truncated);
    }

    #[test]
    fn a_reader_stops_when_asked_even_though_the_pipe_stays_open() {
        let (reader, _writer) = std::io::pipe().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let handle = spawn_reader(reader, Arc::clone(&stop));
        thread::sleep(Duration::from_millis(120));
        assert!(
            !handle.is_finished(),
            "the reader gave up while the pipe was still open"
        );
        stop.store(true, Ordering::Release);
        let started = Instant::now();
        let kept = handle.join().unwrap();
        assert!(kept.bytes.is_empty());
        assert!(!kept.truncated);
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn a_reader_keeps_what_arrived_before_it_was_stopped() {
        use std::io::Write;
        let (reader, mut writer) = std::io::pipe().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let handle = spawn_reader(reader, Arc::clone(&stop));
        writer.write_all(b"partial output\n").unwrap();
        thread::sleep(Duration::from_millis(200));
        stop.store(true, Ordering::Release);
        assert_eq!(handle.join().unwrap().bytes, b"partial output\n");
    }

    #[test]
    fn a_helper_that_escapes_the_group_and_holds_the_pipe_cannot_hold_the_command() {
        if Command::new("perl").arg("-e").arg("1").status().is_err() {
            return; // needs perl to start a helper in a new session
        }
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("escaped.pid");
        let script = write_script(
            dir.path(),
            "escapes",
            &format!(
                "perl -MPOSIX -e 'POSIX::setsid(); exec \"sleep\", \"30\"' &\necho $! > {}\necho visible",
                pid_file.display()
            ),
        );
        let started = Instant::now();
        let output = run_quick(
            &script,
            &[],
            &env_with(&[]),
            dir.path(),
            Duration::from_secs(10),
        )
        .unwrap();
        let elapsed = started.elapsed();
        // The helper outlives the command and keeps its output pipe open for 30 seconds, but
        // the call returns after a short wait with what was printed, and its readers have ended.
        assert_eq!(output.stdout, "visible\n");
        assert!(elapsed < Duration::from_secs(5), "waited {elapsed:?}");
        // Clean up the helper this test deliberately left running.
        let pid: i32 = fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        unsafe {
            libc::kill(pid, libc::SIGKILL);
        }
    }

    #[test]
    fn a_program_that_is_briefly_open_for_writing_is_started_once_it_is_free() {
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("being-written");
        let mut file = fs::File::create(&path).unwrap();
        file.write_all(b"#!/bin/sh\necho started\n").unwrap();
        file.set_permissions(fs::Permissions::from_mode(0o755))
            .unwrap();
        // The file stays open for writing for a moment, as when an update is installing.
        let release = thread::spawn(move || {
            thread::sleep(Duration::from_millis(120));
            drop(file);
        });
        let output = run_quick(
            &path,
            &[],
            &env_with(&[]),
            dir.path(),
            Duration::from_secs(5),
        )
        .unwrap();
        release.join().unwrap();
        assert_eq!(output.stdout, "started\n");
    }

    #[test]
    fn a_program_that_stays_busy_is_reported_as_an_error_after_a_few_tries() {
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("always-busy");
        let mut file = fs::File::create(&path).unwrap();
        file.write_all(b"#!/bin/sh\necho started\n").unwrap();
        file.set_permissions(fs::Permissions::from_mode(0o755))
            .unwrap();
        let started = Instant::now();
        let result = run_quick(
            &path,
            &[],
            &env_with(&[]),
            dir.path(),
            Duration::from_secs(5),
        );
        drop(file);
        // Where the system lets a file that is open for writing run, there is nothing to retry.
        if let Err(err) = result {
            assert!(matches!(err, QuickError::Spawn(_)), "{err:?}");
            assert!(started.elapsed() < Duration::from_secs(3));
        }
    }

    #[test]
    fn output_that_fits_is_not_marked_as_truncated() {
        let dir = tempfile::tempdir().unwrap();
        let script = write_script(
            dir.path(),
            "exactly-the-limit",
            &format!("head -c {OUTPUT_CAP} /dev/zero | tr '\\0' x"),
        );
        let output = run_quick(
            &script,
            &[],
            &env_with(&[]),
            dir.path(),
            Duration::from_secs(10),
        )
        .unwrap();
        assert_eq!(output.stdout.len(), OUTPUT_CAP);
        assert!(!output.truncated);
    }

    #[test]
    fn debug_output_shows_the_size_of_the_output_and_not_the_output() {
        let dir = tempfile::tempdir().unwrap();
        let script = write_script(dir.path(), "prints-a-secret", "echo sk-secret-value");
        let output = run_quick(
            &script,
            &[],
            &env_with(&[]),
            dir.path(),
            Duration::from_secs(5),
        )
        .unwrap();
        let printed = format!("{output:?}");
        assert!(!printed.contains("sk-secret-value"), "{printed}");
        assert!(printed.contains("stdout_bytes"));
    }

    #[test]
    fn a_command_that_leaves_its_process_group_is_still_stopped_at_the_timeout() {
        if Command::new("perl").arg("-e").arg("1").status().is_err() {
            return; // needs perl to move the command to another process group
        }
        let dir = tempfile::tempdir().unwrap();
        // The command joins the test runner's process group, as a wrapper might leave its own,
        // so signalling the group it was started in reaches nothing.
        let script = write_script(
            dir.path(),
            "leaves-its-group",
            "exec perl -e 'setpgrp(0, getpgrp(getppid())); exec \"sleep\", \"20\"'",
        );
        let started = Instant::now();
        let result = run_quick(
            &script,
            &[],
            &env_with(&[]),
            dir.path(),
            Duration::from_millis(400),
        );
        assert_eq!(result.unwrap_err(), QuickError::TimedOut);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "waited {:?} for a command that had left its group",
            started.elapsed()
        );
    }

    fn new_registry() -> Mutex<Registry> {
        Mutex::new(Registry {
            refusing: false,
            active: Vec::new(),
        })
    }

    #[test]
    fn a_running_command_is_stopped_with_its_helpers_and_nothing_starts_after() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("pid");
        let helper_file = dir.path().join("helper");
        // A helper in the command's group as well, which must go too.
        let script = write_script(
            dir.path(),
            "slow",
            &format!(
                "sleep 60 &\necho $! > {}\necho $$ > {}\nwait",
                helper_file.display(),
                pid_file.display()
            ),
        );
        // A registry of its own, so this does not touch other tests' commands.
        let registry = Arc::new(new_registry());
        let env = env_with(&[]);
        let (script_for_run, cwd, registry_for_run) = (
            script.clone(),
            dir.path().to_path_buf(),
            Arc::clone(&registry),
        );
        let runner = std::thread::spawn(move || {
            let started = Instant::now();
            let result = run_quick_in(
                &registry_for_run,
                &script_for_run,
                &[] as &[&str],
                &env,
                &cwd,
                Duration::from_secs(60),
                None,
                None,
            );
            (result, started.elapsed())
        });
        let read = |path: &std::path::Path| -> u32 {
            for _ in 0..200 {
                if let Ok(text) = fs::read_to_string(path) {
                    if let Ok(pid) = text.trim().parse() {
                        return pid;
                    }
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            panic!("no pid in {}", path.display());
        };
        let leader = read(&pid_file);
        let helper = read(&helper_file);

        stop_all_in(&registry, Duration::from_secs(5));
        // When the stop returns, the command's own cleanup is done: it is off the list.
        assert!(
            lock(&registry).active.is_empty(),
            "still listed after the stop"
        );
        let (result, took) = runner.join().unwrap();
        assert_eq!(result.unwrap_err(), QuickError::Stopped);
        assert!(took < Duration::from_secs(10), "took {took:?}");
        assert!(wait_until_gone(leader, 5), "the command is still running");
        assert!(wait_until_gone(helper, 5), "its helper is still running");

        // Nothing starts after a stop, such as a retry by a lookup that was stopped.
        let marker = dir.path().join("started");
        let again = write_script(dir.path(), "again", &format!("touch {}", marker.display()));
        let result = run_quick_in(
            &registry,
            &again,
            &[] as &[&str],
            &env_with(&[]),
            dir.path(),
            Duration::from_secs(5),
            None,
            None,
        );
        assert_eq!(result.unwrap_err(), QuickError::Stopped);
        assert!(!marker.exists(), "a command started after the stop");
    }

    #[test]
    fn the_unfinished_line_is_dropped_when_a_reader_is_stopped_before_the_pipe_closes() {
        use std::io::Write;
        let (reader, mut writer) = std::io::pipe().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let handle = spawn_reader(reader, Arc::clone(&stop));
        // A whole line, then the start of a secret that is still being written.
        writer.write_all(b"complete line\nsecr").unwrap();
        thread::sleep(Duration::from_millis(200));
        stop.store(true, Ordering::Release);
        assert_eq!(handle.join().unwrap().bytes, b"complete line\n");
    }

    #[test]
    fn dropping_the_unfinished_line_keeps_whole_lines_only() {
        for (input, kept) in [
            ("a\nb\nc", "a\nb\n"),
            ("a\nb\n", "a\nb\n"),
            ("no newline at all", ""),
            ("", ""),
            ("\n", "\n"),
        ] {
            let mut bytes = input.as_bytes().to_vec();
            drop_unfinished_line(&mut bytes);
            assert_eq!(bytes, kept.as_bytes(), "{input:?}");
        }
    }

    #[test]
    fn a_missing_program_reports_a_start_error() {
        let dir = tempfile::tempdir().unwrap();
        let err = run_quick(
            &dir.path().join("missing"),
            &[],
            &env_with(&[]),
            dir.path(),
            Duration::from_secs(1),
        )
        .unwrap_err();
        assert!(matches!(err, QuickError::Spawn(_)));
    }
}
