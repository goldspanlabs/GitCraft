//! Runs a short command (a version or status check) with a time limit and bounded output.
//!
//! The command gets its own process group, so on a timeout it and anything it started are
//! stopped together. This matters for the login-shell lookup, where a slow shell profile may
//! have started helpers. Long-running agent runs use the supervisor instead.

use std::{
    io::Read,
    os::unix::process::CommandExt,
    path::Path,
    process::{Command, ExitStatus, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use super::ChildEnv;

/// How much of each output stream is kept. Anything past this is read and dropped, so a chatty
/// command cannot block on a full pipe.
const OUTPUT_CAP: usize = 64 * 1024;

#[derive(Debug)]
pub struct QuickOutput {
    pub status: ExitStatus,
    pub stdout: String,
    pub stderr: String,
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
}

impl std::fmt::Display for QuickError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            QuickError::Spawn(message) => write!(f, "could not be started ({message})"),
            QuickError::TimedOut => write!(f, "did not finish in time"),
        }
    }
}

fn spawn_reader<R: Read + Send + 'static>(mut pipe: R) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let mut kept = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            match pipe.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let room = OUTPUT_CAP.saturating_sub(kept.len());
                    kept.extend_from_slice(&chunk[..n.min(room)]);
                }
            }
        }
        let _ = tx.send(kept);
    });
    rx
}

/// Signals every process in the group led by `leader`.
fn kill_group(leader: u32) {
    // SAFETY: killpg only sends a signal. The group was created by this module, and a stale
    // id at worst reports an error that is ignored.
    unsafe {
        libc::killpg(leader as libc::pid_t, libc::SIGKILL);
    }
}

/// Runs `program` with `args` in `cwd`, with exactly the environment `env` and no standard
/// input, and waits at most `timeout`.
pub fn run_quick(
    program: &Path,
    args: &[&str],
    env: &ChildEnv,
    cwd: &Path,
    timeout: Duration,
) -> Result<QuickOutput, QuickError> {
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    env.apply(&mut command);

    let mut child = command
        .spawn()
        .map_err(|err| QuickError::Spawn(err.to_string()))?;
    let leader = child.id();
    let stdout_rx = child.stdout.take().map(spawn_reader);
    let stderr_rx = child.stderr.take().map(spawn_reader);

    let started = Instant::now();
    let deadline = started + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(err) => {
                kill_group(leader);
                let _ = child.wait();
                return Err(QuickError::Spawn(err.to_string()));
            }
        }
        if Instant::now() >= deadline {
            kill_group(leader);
            let _ = child.wait();
            return Err(QuickError::TimedOut);
        }
        thread::sleep(
            (started.elapsed() / 8).clamp(Duration::from_micros(500), Duration::from_millis(15)),
        );
    };
    // Stop anything the command left running in its group.
    kill_group(leader);

    let collect = |rx: Option<mpsc::Receiver<Vec<u8>>>| -> Vec<u8> {
        let Some(rx) = rx else { return Vec::new() };
        // The pipe closes once the group is gone, so this is normally instant. If something
        // escaped the group and holds it open, give up on the rest of the output.
        let wait = deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(250));
        rx.recv_timeout(wait).unwrap_or_default()
    };
    let stdout = collect(stdout_rx);
    let stderr = collect(stderr_rx);
    Ok(QuickOutput {
        status,
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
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
