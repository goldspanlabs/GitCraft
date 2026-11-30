//! Tests for the supervisor, using a fake adapter and small shell scripts as agents.

use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use super::{
    adapters::{Adapter, AdapterRegistry, BuiltinAdapters, CommandSpec, Finished, LineEvent},
    quick::test_support::{wait_until_gone, write_script},
    AgentAdapter, AgentError, AgentSupervisor, AgentTaskKind, EnvSource, EnvVar, RunEventKind,
    RunRequest, RunSnapshot, RunState, SupervisorLimits,
};

/// An agent whose command is the script named in the request, and whose output follows a
/// simple format: `ACTIVITY: text`, `MODEL: name`, `TOKENS: in out`, and `RESULT: text`.
struct FakeAdapter;

impl Adapter for FakeAdapter {
    fn build_command(&self, request: &RunRequest, _work_dir: &Path) -> Result<CommandSpec, String> {
        if request.prompt == "PANIC" {
            panic!("a bug in the adapter");
        }
        if request.prompt == "BUILD-ERROR" {
            return Err("The command could not be built.".to_owned());
        }
        if request.prompt == "SLOW-BUILD" {
            thread::sleep(Duration::from_millis(500));
        }
        Ok(CommandSpec {
            program: PathBuf::from(request.binary_path.clone().unwrap()),
            args: vec![OsString::from(&request.prompt)],
            stdin: request.stdin_text.clone().into_bytes(),
            files: vec![],
            env: Vec::new(),
        })
    }

    fn parse_line(&self, line: &str) -> Vec<LineEvent> {
        if line.starts_with("PANIC-LINE") {
            panic!("a bug in the adapter while reading a line");
        }
        if let Some(text) = line.strip_prefix("ACTIVITY: ") {
            return vec![LineEvent::Activity(text.to_owned())];
        }
        if let Some(name) = line.strip_prefix("MODEL: ") {
            return vec![LineEvent::Model(name.to_owned())];
        }
        if let Some(numbers) = line.strip_prefix("TOKENS: ") {
            let mut parts = numbers.split(' ').filter_map(|n| n.parse::<u64>().ok());
            return vec![LineEvent::Usage {
                input_tokens: parts.next(),
                output_tokens: parts.next(),
            }];
        }
        Vec::new()
    }

    fn finish(
        &self,
        _exit_code: Option<i32>,
        stdout: &str,
        _work_dir: &Path,
    ) -> Result<Finished, String> {
        if stdout.contains("SLOW-FINISH") {
            thread::sleep(Duration::from_millis(600));
        }
        let result: Vec<&str> = stdout
            .lines()
            .filter_map(|line| line.strip_prefix("RESULT: "))
            .collect();
        if result.is_empty() {
            let said = stdout.lines().next().unwrap_or("nothing");
            return Err(format!("The fake agent said: {said}"));
        }
        Ok(Finished {
            result_text: result.join("\n"),
            ..Finished::default()
        })
    }
}

/// A registry with no adapters at all.
struct NoAdapters;

impl AdapterRegistry for NoAdapters {
    fn get(&self, _adapter: AgentAdapter) -> Option<Arc<dyn Adapter>> {
        None
    }
}

struct FakeRegistry;

impl AdapterRegistry for FakeRegistry {
    fn get(&self, _adapter: AgentAdapter) -> Option<Arc<dyn Adapter>> {
        Some(Arc::new(FakeAdapter))
    }
}

fn env_source() -> EnvSource {
    EnvSource {
        app_env: vec![
            (OsString::from("HOME"), OsString::from("/home/test")),
            (
                OsString::from("GITHUB_TOKEN"),
                OsString::from("ghp_from_the_app"),
            ),
        ],
        path: OsString::from("/usr/bin:/bin"),
    }
}

fn fast_limits() -> SupervisorLimits {
    SupervisorLimits {
        term_grace: Duration::from_millis(300),
        ..SupervisorLimits::default()
    }
}

fn supervisor(max: u32) -> AgentSupervisor {
    supervisor_with(max, fast_limits())
}

fn supervisor_with(max: u32, limits: SupervisorLimits) -> AgentSupervisor {
    AgentSupervisor::with_parts(max, Arc::new(FakeRegistry), env_source(), limits)
}

fn request(script: &Path, prompt: &str) -> RunRequest {
    RunRequest {
        adapter: AgentAdapter::ClaudeCode,
        task: AgentTaskKind::CommitMessage,
        binary_path: Some(script.to_string_lossy().into_owned()),
        model: None,
        effort: None,
        prompt: prompt.to_owned(),
        stdin_text: String::new(),
        profile_env: vec![],
        secret_env: vec![],
        timeout_secs: 30,
        work_dir: None,
    }
}

fn var(name: &str, value: &str) -> EnvVar {
    EnvVar {
        name: name.into(),
        value: value.into(),
    }
}

fn wait_for_state(
    supervisor: &AgentSupervisor,
    id: &str,
    done: impl Fn(&RunSnapshot) -> bool,
) -> RunSnapshot {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let snapshot = supervisor.snapshot(id).expect("the run is known");
        if done(&snapshot) {
            return snapshot;
        }
        assert!(
            Instant::now() < deadline,
            "run {id} was still {:?}",
            snapshot.state
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn wait_finished(supervisor: &AgentSupervisor, id: &str) -> RunSnapshot {
    wait_for_state(supervisor, id, |s| s.state.is_finished())
}

fn wait_running(supervisor: &AgentSupervisor, id: &str) -> RunSnapshot {
    wait_for_state(supervisor, id, |s| s.state != RunState::Queued)
}

fn read_pid(path: &Path) -> u32 {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(text) = fs::read_to_string(path) {
            if let Ok(pid) = text.trim().parse() {
                return pid;
            }
        }
        assert!(Instant::now() < deadline, "no process id in {path:?}");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_successful_run_reports_its_result_activity_and_usage() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(
        dir.path(),
        "agent",
        "echo 'ACTIVITY: Reading a.txt'\necho 'MODEL: fake-1'\necho 'TOKENS: 12 34'\necho 'RESULT: done'",
    );
    let supervisor = supervisor(2);
    let id = supervisor.start_run(request(&script, "go")).unwrap();
    let snapshot = wait_finished(&supervisor, &id);

    assert_eq!(snapshot.state, RunState::Succeeded);
    assert_eq!(snapshot.result_text.as_deref(), Some("done"));
    assert_eq!(snapshot.model_used.as_deref(), Some("fake-1"));
    assert_eq!(snapshot.input_tokens, Some(12));
    assert_eq!(snapshot.output_tokens, Some(34));
    assert_eq!(snapshot.error, None);
    assert!(snapshot.started_at_ms.is_some() && snapshot.finished_at_ms.is_some());
    assert_eq!(snapshot.queue_position, None);

    let events = supervisor.poll_events(&id, 0);
    let numbers: Vec<u64> = events.iter().map(|e| e.seq).collect();
    assert_eq!(numbers, (1..=events.len() as u64).collect::<Vec<_>>());
    let texts: Vec<(RunEventKind, &str)> =
        events.iter().map(|e| (e.kind, e.text.as_str())).collect();
    assert_eq!(texts[0], (RunEventKind::State, "Queued"));
    assert_eq!(texts[1], (RunEventKind::State, "Running"));
    assert!(texts.contains(&(RunEventKind::Activity, "Reading a.txt")));
    assert!(texts.iter().any(|(kind, _)| *kind == RunEventKind::Usage));
    assert_eq!(*texts.last().unwrap(), (RunEventKind::State, "Succeeded"));
}

#[test]
fn polling_returns_only_events_after_the_number_given() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(dir.path(), "agent", "echo 'RESULT: ok'");
    let supervisor = supervisor(1);
    let id = supervisor.start_run(request(&script, "go")).unwrap();
    wait_finished(&supervisor, &id);

    let all = supervisor.poll_events(&id, 0);
    assert!(all.len() >= 3);
    let after_two = supervisor.poll_events(&id, 2);
    assert_eq!(after_two, all[2..]);
    assert!(supervisor.poll_events(&id, all.len() as u64).is_empty());
    assert!(supervisor.poll_events(&id, u64::MAX).is_empty());
    assert!(supervisor.poll_events("no-such-run", 0).is_empty());
    assert!(supervisor.snapshot("no-such-run").is_none());
}

#[test]
fn the_prompt_and_a_large_input_reach_the_agent() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(
        dir.path(),
        "agent",
        "echo \"RESULT: $1 $(wc -c | tr -d ' ')\"",
    );
    let supervisor = supervisor(1);
    let mut r = request(&script, "hello");
    // Larger than a pipe holds, so the input must be written while the output is read.
    r.stdin_text = "x".repeat(1_500_000);
    let id = supervisor.start_run(r).unwrap();
    let snapshot = wait_finished(&supervisor, &id);
    assert_eq!(snapshot.result_text.as_deref(), Some("hello 1500000"));
}

#[test]
fn an_agent_that_exits_early_without_reading_its_input_does_not_hang_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(dir.path(), "agent", "echo 'RESULT: early'");
    let supervisor = supervisor(1);
    let mut r = request(&script, "go");
    r.stdin_text = "x".repeat(1_900_000);
    let id = supervisor.start_run(r).unwrap();
    let started = Instant::now();
    let snapshot = wait_finished(&supervisor, &id);
    assert_eq!(snapshot.state, RunState::Succeeded);
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn a_failing_agent_fails_the_run_and_its_error_output_is_redacted() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(
        dir.path(),
        "agent",
        "echo 'sk-secret-123 rejected' >&2\necho 'bad request'\nexit 3",
    );
    let supervisor = supervisor(1);
    let mut r = request(&script, "go");
    r.secret_env = vec![var("ANTHROPIC_API_KEY", "sk-secret-123")];
    let id = supervisor.start_run(r).unwrap();
    let snapshot = wait_finished(&supervisor, &id);

    assert_eq!(snapshot.state, RunState::Failed);
    assert_eq!(
        snapshot.error.as_deref(),
        Some("The fake agent said: bad request")
    );
    assert_eq!(snapshot.stderr_tail.as_deref(), Some("*** rejected"));
    assert_eq!(snapshot.result_text, None);
    let last = supervisor.poll_events(&id, 0).pop().unwrap();
    assert_eq!(last.kind, RunEventKind::State);
    assert!(last.text.starts_with("Failed"));
}

#[test]
fn a_zero_exit_is_not_enough_when_the_adapter_finds_no_result() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(dir.path(), "agent", "echo 'nothing useful'");
    let supervisor = supervisor(1);
    let id = supervisor.start_run(request(&script, "go")).unwrap();
    let snapshot = wait_finished(&supervisor, &id);
    assert_eq!(snapshot.state, RunState::Failed);
    assert!(snapshot.error.unwrap().contains("nothing useful"));
}

#[test]
fn a_nonzero_exit_fails_the_run_even_if_a_result_was_printed() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(dir.path(), "agent", "echo 'RESULT: partial'\nexit 1");
    let supervisor = supervisor(1);
    let id = supervisor.start_run(request(&script, "go")).unwrap();
    let snapshot = wait_finished(&supervisor, &id);
    assert_eq!(snapshot.state, RunState::Failed);
    assert_eq!(snapshot.result_text, None);
    assert!(snapshot.error.unwrap().contains("stopped with an error"));
}

#[test]
fn a_run_that_takes_too_long_is_timed_out_with_everything_it_started() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("helper.pid");
    let script = write_script(
        dir.path(),
        "agent",
        &format!("sleep 60 &\necho $! > {}\nsleep 60", pid_file.display()),
    );
    let supervisor = supervisor(1);
    let mut r = request(&script, "go");
    r.timeout_secs = 1;
    let started = Instant::now();
    let id = supervisor.start_run(r).unwrap();
    let snapshot = wait_finished(&supervisor, &id);

    assert_eq!(snapshot.state, RunState::TimedOut);
    assert!(snapshot.error.is_some());
    assert!(
        started.elapsed() < Duration::from_secs(8),
        "{:?}",
        started.elapsed()
    );
    assert!(
        wait_until_gone(read_pid(&pid_file), 3),
        "the helper was left running"
    );
}

#[test]
fn a_run_that_ignores_the_request_to_end_is_killed_after_the_grace_period() {
    let dir = tempfile::tempdir().unwrap();
    // Ignoring the signal is inherited by the program it starts, so only killing stops it.
    let script = write_script(dir.path(), "agent", "trap '' TERM\nsleep 30");
    let supervisor = supervisor(1);
    let mut r = request(&script, "go");
    r.timeout_secs = 1;
    let started = Instant::now();
    let id = supervisor.start_run(r).unwrap();
    let snapshot = wait_finished(&supervisor, &id);
    assert_eq!(snapshot.state, RunState::TimedOut);
    assert!(
        started.elapsed() < Duration::from_secs(8),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn a_run_that_leaves_its_process_group_is_still_stopped() {
    if std::process::Command::new("perl")
        .arg("-e")
        .arg("1")
        .status()
        .is_err()
    {
        return; // needs perl to move the program to another process group
    }
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(
        dir.path(),
        "agent",
        "exec perl -e 'setpgrp(0, getpgrp(getppid())); exec \"sleep\", \"20\"'",
    );
    let supervisor = supervisor(1);
    let mut r = request(&script, "go");
    r.timeout_secs = 1;
    let started = Instant::now();
    let id = supervisor.start_run(r).unwrap();
    let snapshot = wait_finished(&supervisor, &id);
    assert_eq!(snapshot.state, RunState::TimedOut);
    assert!(
        started.elapsed() < Duration::from_secs(8),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn cancelling_a_running_run_stops_it_and_what_it_started() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("helper.pid");
    let script = write_script(
        dir.path(),
        "agent",
        &format!("sleep 60 &\necho $! > {}\nsleep 60", pid_file.display()),
    );
    let supervisor = supervisor(1);
    let id = supervisor.start_run(request(&script, "go")).unwrap();
    let helper = read_pid(&pid_file);
    assert_eq!(supervisor.snapshot(&id).unwrap().state, RunState::Running);

    let started = Instant::now();
    supervisor.cancel(&id);
    let snapshot = wait_finished(&supervisor, &id);
    assert_eq!(snapshot.state, RunState::Cancelled);
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(wait_until_gone(helper, 3), "the helper was left running");

    // Cancelling again, or something unknown, does nothing.
    supervisor.cancel(&id);
    supervisor.cancel("no-such-run");
    assert_eq!(supervisor.snapshot(&id).unwrap().state, RunState::Cancelled);
}

#[test]
fn cancelling_a_queued_run_removes_it_without_starting_it() {
    let dir = tempfile::tempdir().unwrap();
    let long = write_script(dir.path(), "long", "sleep 60");
    let marker = dir.path().join("second-started");
    let second = write_script(dir.path(), "second", &format!("touch {}", marker.display()));
    let supervisor = supervisor(1);
    let first_id = supervisor.start_run(request(&long, "go")).unwrap();
    let second_id = supervisor.start_run(request(&second, "go")).unwrap();

    let queued = supervisor.snapshot(&second_id).unwrap();
    assert_eq!(queued.state, RunState::Queued);
    assert_eq!(queued.queue_position, Some(1));

    supervisor.cancel(&second_id);
    let cancelled = supervisor.snapshot(&second_id).unwrap();
    assert_eq!(cancelled.state, RunState::Cancelled);
    assert_eq!(cancelled.queue_position, None);
    assert_eq!(
        supervisor.poll_events(&second_id, 0).last().unwrap().text,
        "Cancelled"
    );

    supervisor.cancel(&first_id);
    wait_finished(&supervisor, &first_id);
    thread::sleep(Duration::from_millis(200));
    assert!(!marker.exists(), "a cancelled run was started");
}

#[test]
fn only_as_many_runs_as_the_limit_go_at_once_and_the_rest_wait_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("log");
    let script = write_script(
        dir.path(),
        "agent",
        &format!(
            "echo \"start $1\" >> {0}\nsleep 0.4\necho \"end $1\" >> {0}\necho \"RESULT: $1\"",
            log.display()
        ),
    );
    let supervisor = supervisor(2);
    let ids: Vec<String> = (1..=5)
        .map(|n| {
            supervisor
                .start_run(request(&script, &n.to_string()))
                .unwrap()
        })
        .collect();

    // Right after starting them, the third to fifth wait, in the order they were given.
    for (index, expected) in [(2, 1), (3, 2), (4, 3)] {
        let snapshot = supervisor.snapshot(&ids[index]).unwrap();
        assert_eq!(snapshot.state, RunState::Queued, "run {index}");
        assert_eq!(snapshot.queue_position, Some(expected));
    }
    for id in &ids {
        assert_eq!(wait_finished(&supervisor, id).state, RunState::Succeeded);
    }

    let log = fs::read_to_string(&log).unwrap();
    let (mut going, mut most) = (0i32, 0i32);
    let mut start_order = Vec::new();
    for line in log.lines() {
        if let Some(n) = line.strip_prefix("start ") {
            going += 1;
            most = most.max(going);
            start_order.push(n.to_owned());
        } else {
            going -= 1;
        }
    }
    assert_eq!(most, 2, "{log}");
    assert_eq!(start_order.len(), 5);
    // The two that started first were the first two given. Runs that start together may log
    // in either order, so the order of the rest is checked with a limit of one, below.
    let mut first_two = start_order[..2].to_vec();
    first_two.sort();
    assert_eq!(first_two, ["1", "2"]);
}

#[test]
fn with_a_limit_of_one_runs_go_one_after_another_in_the_order_they_were_given() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("log");
    let script = write_script(
        dir.path(),
        "agent",
        &format!(
            "echo \"start $1\" >> {0}\nsleep 0.1\necho \"end $1\" >> {0}\necho \"RESULT: $1\"",
            log.display()
        ),
    );
    let supervisor = supervisor(1);
    let ids: Vec<String> = (1..=5)
        .map(|n| {
            supervisor
                .start_run(request(&script, &n.to_string()))
                .unwrap()
        })
        .collect();
    for id in &ids {
        assert_eq!(wait_finished(&supervisor, id).state, RunState::Succeeded);
    }
    let lines: Vec<String> = fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    let expected: Vec<String> = (1..=5)
        .flat_map(|n| [format!("start {n}"), format!("end {n}")])
        .collect();
    assert_eq!(lines, expected);
}

#[test]
fn a_run_cancelled_just_as_it_leaves_the_queue_is_still_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("started");
    let script = write_script(
        dir.path(),
        "agent",
        &format!("touch {}\nsleep 60", marker.display()),
    );
    // Cancelling straight after starting meets the run at every point between the queue and
    // the process, which no single check can be sure to hit. None may leave it running.
    for _ in 0..30 {
        let supervisor = supervisor(1);
        let id = supervisor.start_run(request(&script, "go")).unwrap();
        supervisor.cancel(&id);
        let snapshot = wait_finished(&supervisor, &id);
        assert_eq!(snapshot.state, RunState::Cancelled);
    }
}

#[test]
fn raising_the_limit_starts_runs_that_were_waiting() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(dir.path(), "agent", "sleep 60");
    let supervisor = supervisor(1);
    let ids: Vec<String> = (0..3)
        .map(|_| supervisor.start_run(request(&script, "go")).unwrap())
        .collect();
    assert_eq!(
        supervisor.snapshot(&ids[1]).unwrap().state,
        RunState::Queued
    );

    supervisor.set_max_concurrent(3);
    for id in &ids {
        assert_eq!(wait_running(&supervisor, id).state, RunState::Running);
    }
    // Lowering it does not stop runs that are going.
    supervisor.set_max_concurrent(1);
    assert!(ids
        .iter()
        .all(|id| supervisor.snapshot(id).unwrap().state == RunState::Running));
    for id in &ids {
        supervisor.cancel(id);
    }
}

#[test]
fn the_limit_is_kept_between_one_and_eight() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(dir.path(), "agent", "sleep 60");
    let supervisor = supervisor(0);
    let ids: Vec<String> = (0..2)
        .map(|_| supervisor.start_run(request(&script, "go")).unwrap())
        .collect();
    assert_eq!(wait_running(&supervisor, &ids[0]).state, RunState::Running);
    assert_eq!(
        supervisor.snapshot(&ids[1]).unwrap().state,
        RunState::Queued
    );
    supervisor.set_max_concurrent(1000);
    for id in &ids {
        assert_eq!(wait_running(&supervisor, id).state, RunState::Running);
    }
}

#[test]
fn output_over_the_limit_fails_the_run_and_stops_the_agent() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("agent.pid");
    let script = write_script(
        dir.path(),
        "agent",
        &format!(
            "echo $$ > {}\nhead -c 400000 /dev/zero | tr '\\0' x\nsleep 60",
            pid_file.display()
        ),
    );
    let supervisor = supervisor_with(
        1,
        SupervisorLimits {
            stdout_cap: 100_000,
            ..fast_limits()
        },
    );
    let started = Instant::now();
    let id = supervisor.start_run(request(&script, "go")).unwrap();
    let snapshot = wait_finished(&supervisor, &id);
    assert_eq!(snapshot.state, RunState::Failed);
    assert!(snapshot.error.unwrap().contains("too much output"));
    assert!(started.elapsed() < Duration::from_secs(8));
    assert!(wait_until_gone(read_pid(&pid_file), 3));
}

#[test]
fn events_are_limited_but_state_changes_are_always_kept() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(
        dir.path(),
        "agent",
        "i=0\nwhile [ $i -lt 100 ]; do echo \"ACTIVITY: step $i\"; i=$((i+1)); done\necho 'RESULT: ok'",
    );
    let supervisor = supervisor_with(
        1,
        SupervisorLimits {
            max_events_per_run: 10,
            ..fast_limits()
        },
    );
    let id = supervisor.start_run(request(&script, "go")).unwrap();
    wait_finished(&supervisor, &id);
    let events = supervisor.poll_events(&id, 0);
    assert!(events.len() < 20, "{} events", events.len());
    assert!(events
        .iter()
        .any(|e| e.kind == RunEventKind::Warning && e.text.contains("not recorded")));
    let last = events.last().unwrap();
    assert_eq!(
        (last.kind, last.text.as_str()),
        (RunEventKind::State, "Succeeded")
    );
    let numbers: Vec<u64> = events.iter().map(|e| e.seq).collect();
    assert_eq!(numbers, (1..=events.len() as u64).collect::<Vec<_>>());
}

#[test]
fn only_the_newest_finished_runs_are_kept() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(dir.path(), "agent", "echo 'RESULT: ok'");
    let supervisor = supervisor_with(
        1,
        SupervisorLimits {
            max_retained_runs: 3,
            ..fast_limits()
        },
    );
    let mut ids = Vec::new();
    for _ in 0..6 {
        let id = supervisor.start_run(request(&script, "go")).unwrap();
        wait_finished(&supervisor, &id);
        ids.push(id);
    }
    let kept: Vec<String> = supervisor
        .list_runs()
        .into_iter()
        .map(|s| s.run_id)
        .collect();
    assert_eq!(kept, ids[3..]);
    assert!(supervisor.snapshot(&ids[0]).is_none());
}

#[test]
fn a_bug_in_an_adapter_fails_only_that_run() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(dir.path(), "agent", "echo 'RESULT: fine'");
    let supervisor = supervisor(1);
    let broken = supervisor.start_run(request(&script, "PANIC")).unwrap();
    let snapshot = wait_finished(&supervisor, &broken);
    assert_eq!(snapshot.state, RunState::Failed);
    assert!(snapshot.error.unwrap().contains("internal error"));

    // The limit is one, so this only runs if the broken run gave its place back.
    let next = supervisor.start_run(request(&script, "go")).unwrap();
    assert_eq!(wait_finished(&supervisor, &next).state, RunState::Succeeded);
}

#[test]
fn an_adapter_that_cannot_build_the_command_fails_the_run_with_its_message() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(dir.path(), "agent", "true");
    let supervisor = supervisor(1);
    let id = supervisor
        .start_run(request(&script, "BUILD-ERROR"))
        .unwrap();
    let snapshot = wait_finished(&supervisor, &id);
    assert_eq!(snapshot.state, RunState::Failed);
    assert_eq!(
        snapshot.error.as_deref(),
        Some("The command could not be built.")
    );
}

#[test]
fn an_agent_without_an_adapter_fails_clearly() {
    let supervisor =
        AgentSupervisor::with_parts(1, Arc::new(NoAdapters), env_source(), fast_limits());
    let mut r = request(Path::new("/bin/true"), "go");
    r.binary_path = None;
    let id = supervisor.start_run(r).unwrap();
    let snapshot = wait_finished(&supervisor, &id);
    assert_eq!(snapshot.state, RunState::Failed);
    assert!(snapshot
        .error
        .unwrap()
        .contains("Claude Code is not supported yet"));
}

#[test]
fn an_invalid_request_is_refused_at_once_and_leaves_nothing_behind() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(dir.path(), "agent", "true");
    let supervisor = supervisor(1);
    let mut empty = request(&script, "go");
    empty.prompt = " ".into();
    assert_eq!(
        supervisor.start_checked(empty).unwrap_err(),
        AgentError::EmptyPrompt
    );
    let mut bad_env = request(&script, "go");
    bad_env.profile_env = vec![var("GITHUB_TOKEN", "x")];
    assert!(matches!(
        supervisor.start_checked(bad_env).unwrap_err(),
        AgentError::EnvVarNotAllowed(_)
    ));
    assert!(supervisor.list_runs().is_empty());
}

#[test]
fn secrets_reach_the_agent_but_never_the_results_and_the_apps_tokens_never_do() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(
        dir.path(),
        "agent",
        "echo \"ACTIVITY: key is $ANTHROPIC_API_KEY\"\necho \"RESULT: $ANTHROPIC_API_KEY $ANTHROPIC_BASE_URL tokens=$(env | grep -c GITHUB_TOKEN)\"",
    );
    let supervisor = supervisor(1);
    let mut r = request(&script, "go");
    r.secret_env = vec![var("ANTHROPIC_API_KEY", "sk-secret-value-1")];
    r.profile_env = vec![var("ANTHROPIC_BASE_URL", "https://gateway.example")];
    let id = supervisor.start_run(r).unwrap();
    let snapshot = wait_finished(&supervisor, &id);

    assert_eq!(
        snapshot.result_text.as_deref(),
        Some("*** https://gateway.example tokens=0")
    );
    let everything = format!("{:?} {:?}", snapshot, supervisor.poll_events(&id, 0));
    assert!(!everything.contains("sk-secret-value-1"), "{everything}");
    assert!(!everything.contains("ghp_from_the_app"));
    assert!(supervisor
        .poll_events(&id, 0)
        .iter()
        .any(|e| e.kind == RunEventKind::Activity && e.text == "key is ***"));
}

#[test]
fn the_programs_folder_is_first_on_path_and_the_agent_runs_in_its_own_folder() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("tools/bin");
    let script = write_script(&bin, "agent", "echo \"RESULT: $PATH|$(pwd -P)\"");
    let supervisor = supervisor(1);
    let id = supervisor.start_run(request(&script, "go")).unwrap();
    let snapshot = wait_finished(&supervisor, &id);
    let result = snapshot.result_text.unwrap();
    let (path, work) = result.split_once('|').unwrap();
    assert!(path.starts_with(&format!("{}:", bin.display())), "{path}");
    assert!(path.ends_with("/usr/bin:/bin"));
    assert!(
        !Path::new(work).starts_with(dir.path()),
        "ran inside {work}"
    );
    // The folder was only for this run.
    assert!(!Path::new(work).exists());
}

#[test]
fn shutdown_stops_every_run_and_refuses_new_ones() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("helper.pid");
    let script = write_script(
        dir.path(),
        "agent",
        &format!("sleep 60 &\necho $! > {}\nsleep 60", pid_file.display()),
    );
    let supervisor = supervisor(1);
    let running = supervisor.start_run(request(&script, "go")).unwrap();
    let waiting = supervisor.start_run(request(&script, "go")).unwrap();
    let helper = read_pid(&pid_file);

    let started = Instant::now();
    supervisor.shutdown();
    assert!(started.elapsed() < Duration::from_secs(8));
    assert_eq!(
        supervisor.snapshot(&running).unwrap().state,
        RunState::Cancelled
    );
    assert_eq!(
        supervisor.snapshot(&waiting).unwrap().state,
        RunState::Cancelled
    );
    assert!(wait_until_gone(helper, 3), "the helper was left running");
    assert_eq!(
        supervisor
            .start_checked(request(&script, "go"))
            .unwrap_err(),
        AgentError::ShuttingDown
    );
    // A second shutdown is harmless.
    supervisor.shutdown();
}

#[test]
fn dropping_the_supervisor_stops_its_runs() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("helper.pid");
    let script = write_script(
        dir.path(),
        "agent",
        &format!("sleep 60 &\necho $! > {}\nsleep 60", pid_file.display()),
    );
    let helper = {
        let supervisor = supervisor(1);
        supervisor.start_run(request(&script, "go")).unwrap();
        read_pid(&pid_file)
    };
    assert!(
        wait_until_gone(helper, 5),
        "the helper outlived the supervisor"
    );
}

#[test]
fn debug_output_shows_counts_and_never_the_runs() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(dir.path(), "agent", "echo 'RESULT: sk-secret-value-2'");
    let supervisor = supervisor(1);
    let mut r = request(&script, "go");
    r.stdin_text = "private diff".into();
    let id = supervisor.start_run(r).unwrap();
    wait_finished(&supervisor, &id);
    let printed = format!("{supervisor:?} {:?}", env_source());
    assert!(printed.contains("runs"));
    assert!(!printed.contains("sk-secret-value-2"));
    assert!(!printed.contains("private diff"));
    assert!(!printed.contains("ghp_from_the_app"), "{printed}");
}

#[test]
fn output_over_the_limit_never_passes_a_cut_line_to_the_adapter() {
    let dir = tempfile::tempdir().unwrap();
    // One whole line and the start of another, then a burst that goes over the limit. The
    // start of the second line must not be treated as a line when the output is cut off.
    let script = write_script(
        dir.path(),
        "agent",
        "printf 'ACTIVITY: ok\\nACTIVITY: sk-secret-va'\nsleep 0.3\nhead -c 5000 /dev/zero | tr '\\0' x\necho\nsleep 30",
    );
    let supervisor = supervisor_with(
        1,
        SupervisorLimits {
            stdout_cap: 200,
            ..fast_limits()
        },
    );
    let mut r = request(&script, "go");
    r.secret_env = vec![var("ANTHROPIC_API_KEY", "sk-secret-value-1")];
    let id = supervisor.start_run(r).unwrap();
    let snapshot = wait_finished(&supervisor, &id);
    assert_eq!(snapshot.state, RunState::Failed);
    assert!(snapshot.error.unwrap().contains("too much output"));
    let events = supervisor.poll_events(&id, 0);
    assert!(events
        .iter()
        .any(|e| e.kind == RunEventKind::Activity && e.text == "ok"));
    assert!(
        events.iter().all(|e| !e.text.contains("sk-secret-va")),
        "{events:?}"
    );
}

#[test]
fn the_start_of_a_secret_cut_off_from_standard_error_is_not_returned() {
    let dir = tempfile::tempdir().unwrap();
    let secret = "sk-0123456789abcdefghijklmnopqrst";
    assert_eq!(secret.len(), 33);
    // Followed by enough spaces that the end of standard error keeps only part of the secret,
    // and trimming the spaces afterwards would leave that part looking like ordinary text.
    let script = write_script(
        dir.path(),
        "agent",
        &format!("printf '%s' '{secret}' >&2\nhead -c 65510 /dev/zero | tr '\\0' ' ' >&2\nexit 1"),
    );
    let supervisor = supervisor(1);
    let mut r = request(&script, "go");
    r.secret_env = vec![var("ANTHROPIC_API_KEY", secret)];
    let id = supervisor.start_run(r).unwrap();
    let snapshot = wait_finished(&supervisor, &id);
    assert_eq!(snapshot.state, RunState::Failed);
    let shown = snapshot.stderr_tail.unwrap_or_default();
    assert!(!shown.contains(&secret[15..]), "{shown:?}");
    assert!(!shown.contains("0123456789"), "{shown:?}");
}

#[test]
fn a_line_cut_off_by_a_timeout_or_cancel_is_never_shown() {
    let dir = tempfile::tempdir().unwrap();
    // The start of a secret, unfinished, then nothing more. Ending the agent must not make the
    // unfinished line look like a finished one.
    let script = write_script(
        dir.path(),
        "agent",
        "printf 'ACTIVITY: ok\\nACTIVITY: sk-secret-va'\nprintf 'sk-secret-va' >&2\nsleep 60",
    );
    for cancel in [false, true] {
        for _ in 0..5 {
            let supervisor = supervisor(1);
            let mut r = request(&script, "go");
            r.secret_env = vec![var("ANTHROPIC_API_KEY", "sk-secret-value-1")];
            r.timeout_secs = if cancel { 30 } else { 1 };
            let id = supervisor.start_run(r).unwrap();
            if cancel {
                let until = Instant::now() + Duration::from_secs(5);
                while Instant::now() < until
                    && !supervisor
                        .poll_events(&id, 0)
                        .iter()
                        .any(|e| e.text == "ok")
                {
                    thread::sleep(Duration::from_millis(20));
                }
                supervisor.cancel(&id);
            }
            let snapshot = wait_finished(&supervisor, &id);
            assert_eq!(
                snapshot.state,
                if cancel {
                    RunState::Cancelled
                } else {
                    RunState::TimedOut
                }
            );
            let events = supervisor.poll_events(&id, 0);
            assert!(
                events.iter().all(|e| !e.text.contains("sk-secret-va")),
                "{events:?}"
            );
            let shown = snapshot.stderr_tail.unwrap_or_default();
            assert!(!shown.contains("sk-secret-va"), "{shown:?}");
        }
    }
}

#[test]
fn a_bug_in_the_adapter_while_reading_output_fails_the_run_and_stops_the_agent() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("agent.pid");
    let script = write_script(
        dir.path(),
        "agent",
        &format!(
            "echo $$ > {}\necho 'PANIC-LINE'\nsleep 30",
            pid_file.display()
        ),
    );
    let supervisor = supervisor(1);
    let started = Instant::now();
    let id = supervisor.start_run(request(&script, "go")).unwrap();
    let snapshot = wait_finished(&supervisor, &id);
    assert_eq!(snapshot.state, RunState::Failed);
    assert!(snapshot.error.unwrap().contains("internal error"));
    assert!(started.elapsed() < Duration::from_secs(8));
    assert!(wait_until_gone(read_pid(&pid_file), 3));

    // An agent that finishes at once with an answer must not be reported as a success either.
    let quick = write_script(dir.path(), "quick", "echo 'PANIC-LINE'\necho 'RESULT: ok'");
    let id = supervisor.start_run(request(&quick, "go")).unwrap();
    let snapshot = wait_finished(&supervisor, &id);
    assert_eq!(snapshot.state, RunState::Failed);
    assert_eq!(snapshot.result_text, None);

    // And the supervisor still works.
    let fine = write_script(dir.path(), "fine", "echo 'RESULT: fine'");
    let id = supervisor.start_run(request(&fine, "go")).unwrap();
    assert_eq!(wait_finished(&supervisor, &id).state, RunState::Succeeded);
}

#[test]
fn something_left_holding_the_agents_input_cannot_hang_the_run() {
    if std::process::Command::new("perl")
        .arg("-e")
        .arg("1")
        .status()
        .is_err()
    {
        return; // needs perl to leave a helper in another process group
    }
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("helper.pid");
    // The agent hands its input to a helper that leaves the agent's process group and never
    // reads it, waits long enough for the helper to have left, then finishes without reading
    // the input either. The input is larger than a pipe
    // holds, so writing it can only finish if the writer can be stopped.
    let script = write_script(
        dir.path(),
        "agent",
        &format!(
            "exec 3<&0\nperl -MPOSIX -e 'POSIX::setsid(); exec \"sleep\", \"30\"' <&3 >/dev/null 2>&1 &\necho $! > {}\nsleep 0.5\necho 'RESULT: done'",
            pid_file.display()
        ),
    );
    let supervisor = supervisor(1);
    let mut r = request(&script, "go");
    r.stdin_text = "x".repeat(1_900_000);
    let started = Instant::now();
    let id = supervisor.start_run(r).unwrap();
    let snapshot = wait_finished(&supervisor, &id);
    let elapsed = started.elapsed();
    // Clean up the helper this test deliberately left running.
    let helper = read_pid(&pid_file);
    unsafe {
        libc::kill(helper as libc::pid_t, libc::SIGKILL);
    }
    assert_eq!(snapshot.state, RunState::Succeeded);
    assert!(elapsed < Duration::from_secs(10), "took {elapsed:?}");

    // Shutting down does not hang on it either.
    let started = Instant::now();
    supervisor.shutdown();
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn output_over_the_limit_fails_the_run_even_when_the_agent_exits_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(
        dir.path(),
        "agent",
        "head -c 300000 /dev/zero | tr '\\0' x\necho\necho 'RESULT: ok'",
    );
    let supervisor = supervisor_with(
        2,
        SupervisorLimits {
            stdout_cap: 100_000,
            ..fast_limits()
        },
    );
    for _ in 0..10 {
        let id = supervisor.start_run(request(&script, "go")).unwrap();
        let snapshot = wait_finished(&supervisor, &id);
        assert_eq!(snapshot.state, RunState::Failed, "{snapshot:?}");
        assert!(snapshot.error.unwrap().contains("too much output"));
        assert_eq!(snapshot.result_text, None);
    }
}

#[test]
fn a_cancel_while_the_command_is_being_prepared_does_not_start_the_agent() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("started");
    let script = write_script(
        dir.path(),
        "agent",
        &format!("touch {}\necho 'RESULT: ok'", marker.display()),
    );
    let supervisor = supervisor(1);
    let id = supervisor
        .start_run(request(&script, "SLOW-BUILD"))
        .unwrap();
    // The run is marked as running while its command is still being built.
    wait_running(&supervisor, &id);
    supervisor.cancel(&id);
    let snapshot = wait_finished(&supervisor, &id);
    assert_eq!(snapshot.state, RunState::Cancelled);
    // The agent was never started, not started and stopped at once.
    let events = supervisor.poll_events(&id, 0);
    assert!(
        events.iter().all(|e| e.text != "Started the agent"),
        "{events:?}"
    );
    thread::sleep(Duration::from_millis(300));
    assert!(!marker.exists(), "the agent was started after the cancel");
}

#[test]
fn runs_cancelled_while_queued_count_toward_the_retention_limit_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let long = write_script(dir.path(), "long", "sleep 60");
    let supervisor = supervisor_with(
        1,
        SupervisorLimits {
            max_retained_runs: 3,
            ..fast_limits()
        },
    );
    let running = supervisor.start_run(request(&long, "go")).unwrap();
    wait_running(&supervisor, &running);
    // With the only place taken, nothing finishes to trigger a clean-up by itself.
    for _ in 0..12 {
        let id = supervisor.start_run(request(&long, "go")).unwrap();
        supervisor.cancel(&id);
    }
    let kept = supervisor.list_runs();
    assert!(kept.len() <= 4, "{} runs kept", kept.len());
    assert!(kept.iter().any(|s| s.run_id == running));
    supervisor.cancel(&running);
}

#[test]
fn a_line_longer_than_the_limit_is_skipped_whole_and_never_cut() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(
        dir.path(),
        "agent",
        "printf 'ACTIVITY: '\nhead -c 70000 /dev/zero | tr '\\0' x\necho\necho 'ACTIVITY: after'\necho 'RESULT: ok'\nprintf 'ACTIVITY: '\nhead -c 70000 /dev/zero | tr '\\0' y",
    );
    let supervisor = supervisor(1);
    let id = supervisor.start_run(request(&script, "go")).unwrap();
    let snapshot = wait_finished(&supervisor, &id);
    assert_eq!(snapshot.state, RunState::Succeeded);
    let activity: Vec<String> = supervisor
        .poll_events(&id, 0)
        .into_iter()
        .filter(|e| e.kind == RunEventKind::Activity)
        .map(|e| e.text)
        .collect();
    // Neither long line gave the adapter a cut prefix, including the one at the very end that
    // never got a line break.
    assert_eq!(activity, ["after"]);
}

#[test]
fn a_cancel_that_arrives_while_a_run_is_ending_is_honoured() {
    let dir = tempfile::tempdir().unwrap();
    // The adapter takes a while to read the result, after the agent has already finished.
    let script = write_script(dir.path(), "agent", "echo SLOW-FINISH\necho 'RESULT: ok'");
    let supervisor = supervisor(1);
    let id = supervisor.start_run(request(&script, "go")).unwrap();
    wait_running(&supervisor, &id);
    thread::sleep(Duration::from_millis(250));
    assert_eq!(supervisor.snapshot(&id).unwrap().state, RunState::Running);
    supervisor.cancel(&id);
    let snapshot = wait_finished(&supervisor, &id);
    assert_eq!(snapshot.state, RunState::Cancelled);
    assert_eq!(snapshot.result_text, None);
}

#[test]
fn a_helper_cleaning_up_after_the_request_to_end_is_not_killed_when_the_program_ends_first() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("cleaned-up");
    // The helper takes a moment to clean up when asked to end. The program itself ends at
    // once, so the helper must be given the time, not killed because the program is gone.
    let script = write_script(
        dir.path(),
        "agent",
        &format!(
            "sh -c \"trap 'sleep 0.4; touch {}; exit 0' TERM; while true; do sleep 0.1; done\" &\nsleep 60",
            marker.display()
        ),
    );
    let supervisor = supervisor_with(
        1,
        SupervisorLimits {
            term_grace: Duration::from_secs(3),
            ..SupervisorLimits::default()
        },
    );
    let mut r = request(&script, "go");
    r.timeout_secs = 1;
    let started = Instant::now();
    let id = supervisor.start_run(r).unwrap();
    let snapshot = wait_finished(&supervisor, &id);
    assert_eq!(snapshot.state, RunState::TimedOut);
    assert!(
        marker.exists(),
        "the helper was killed before it had cleaned up"
    );
    assert!(
        started.elapsed() < Duration::from_secs(7),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn every_concurrent_shutdown_waits_until_the_runs_have_ended() {
    let dir = tempfile::tempdir().unwrap();
    // Ignores the request to end, so stopping it takes the whole grace period.
    let script = write_script(dir.path(), "agent", "trap '' TERM\nsleep 60");
    let supervisor = Arc::new(supervisor(1));
    let id = supervisor.start_run(request(&script, "go")).unwrap();
    wait_running(&supervisor, &id);
    let callers: Vec<_> = (0..4)
        .map(|_| {
            let supervisor = Arc::clone(&supervisor);
            let id = id.clone();
            thread::spawn(move || {
                supervisor.shutdown();
                supervisor.snapshot(&id).unwrap().state
            })
        })
        .collect();
    for caller in callers {
        assert_eq!(caller.join().unwrap(), RunState::Cancelled);
    }
}
