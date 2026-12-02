//! What differs between agents: how to start one for a task and how to read what it prints.
//!
//! The supervisor and runner know nothing about any particular agent. They ask an [`Adapter`]
//! for the command to run and give it the output to read. The adapters for Claude Code and
//! Codex are in `claude` and `codex`, checked against the real programs (see section 12 of
//! `docs/agent-phase1-spec.md`).

pub mod claude;
pub mod codex;

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    sync::Arc,
};

use super::{AgentAdapter, AgentTaskKind, RunRequest};

/// The most an adapter reads from a result file the agent wrote.
pub(crate) const RESULT_FILE_MAX_BYTES: u64 = 1024 * 1024;

/// Reads a result file the agent left in its working folder. `Ok(None)` when there is none.
///
/// The agent controls that folder, so the file is opened without following a symbolic link and
/// without waiting for a writer (a named pipe would otherwise block the run for good), it must
/// be a regular file, and a file over `RESULT_FILE_MAX_BYTES` is an error, not read whole.
pub(crate) fn read_result_file(path: &Path) -> Result<Option<String>, String> {
    use std::{io::Read, os::unix::fs::OpenOptionsExt};
    let file = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(_) => return Ok(None),
    };
    match file.metadata() {
        Ok(meta) if meta.is_file() => {}
        _ => return Err("The agent's result file was not an ordinary file.".to_owned()),
    }
    let mut bytes = Vec::new();
    if file
        .take(RESULT_FILE_MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return Ok(None);
    }
    if bytes.len() as u64 > RESULT_FILE_MAX_BYTES {
        return Err("The agent's result file was too large.".to_owned());
    }
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

/// A command to run, and what to give it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandSpec {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    /// Written to the command's standard input.
    pub stdin: Vec<u8>,
    /// Files to put in the working folder before starting, as (plain file name, contents).
    /// For example a schema the agent should follow, or a file it should write its answer to.
    pub files: Vec<(String, Vec<u8>)>,
    /// Variables this command needs set, over anything a profile says.
    pub env: Vec<(String, String)>,
}

/// Something worth telling the user, found on one line of the agent's output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LineEvent {
    /// What the agent is doing now, for example "Reading auth.swift".
    Activity(String),
    /// Streaming token usage reported mid-run (currently exercised by runner tests).
    #[cfg_attr(not(test), allow(dead_code))]
    Usage {
        input_tokens: Option<u64>,
        output_tokens: Option<u64>,
    },
    /// The model that is answering, when the agent says so.
    Model(String),
}

/// What a successful run produced.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Finished {
    /// The answer, for the task to read.
    pub result_text: String,
    pub model_used: Option<String>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
}

/// The variables a review command runs with: the ones that let GitCraft recognise anything
/// the run did to a ref. The run is named after the folder it reads.
fn review_environment(request: &RunRequest) -> Vec<(String, String)> {
    request
        .work_dir
        .as_deref()
        .and_then(|dir| Path::new(dir).file_name())
        .map(|name| crate::review::worktree_run::run_environment(&name.to_string_lossy()))
        .unwrap_or_default()
}

/// A short command asked of the agent's program before a run (see [`Adapter::prepare`]).
pub type Ask<'a> = dyn Fn(&[OsString]) -> Option<String> + 'a;

/// One agent's way of being started and read.
pub trait Adapter: Send + Sync {
    /// Whether this agent can do `task`, given what its program printed for `--version`. An
    /// error says why not, for the user.
    fn supports(&self, _task: AgentTaskKind, _version: Option<&str>) -> Result<(), String> {
        Ok(())
    }

    /// The command for `request`. `work_dir` is a new, empty folder for the run's own files.
    /// The command runs there, unless the request names a folder of its own.
    fn build_command(&self, request: &RunRequest, work_dir: &Path) -> Result<CommandSpec, String>;

    /// Changes `spec` to fit the user's own setup, just before it is run. `ask` runs the same
    /// program with other arguments, in the run's folder and environment, and gives what it
    /// printed, or `None` if it did not succeed. An error stops the run. The default changes
    /// nothing.
    fn prepare(&self, _spec: &mut CommandSpec, _ask: &Ask<'_>) -> Result<(), String> {
        Ok(())
    }

    /// Reads one line of standard output as it arrives. The default finds nothing.
    fn parse_line(&self, _line: &str) -> Vec<LineEvent> {
        Vec::new()
    }

    /// Reads the whole run once the command has ended. `exit_code` is `None` if it was ended
    /// by a signal. An error is a message for the user, and may come from output that explains
    /// why the agent failed even when it exited with an error code.
    fn finish(
        &self,
        exit_code: Option<i32>,
        stdout: &str,
        work_dir: &Path,
    ) -> Result<Finished, String>;
}

/// Where the supervisor finds the adapter for an agent.
pub trait AdapterRegistry: Send + Sync {
    fn get(&self, adapter: AgentAdapter) -> Option<Arc<dyn Adapter>>;
}

/// The adapters built into GitCraft.
pub struct BuiltinAdapters;

impl AdapterRegistry for BuiltinAdapters {
    fn get(&self, adapter: AgentAdapter) -> Option<Arc<dyn Adapter>> {
        match adapter {
            AgentAdapter::ClaudeCode => Some(Arc::new(claude::ClaudeCodeAdapter)),
            AgentAdapter::Codex => Some(Arc::new(codex::CodexAdapter)),
        }
    }
}

/// The built-in adapters, run through the supervisor with small shell scripts standing in for
/// the real programs. These check that the pieces fit together (what is passed to the program
/// and how its answer comes back). They cannot check what the real programs print.
#[cfg(test)]
mod end_to_end_tests {
    use std::{ffi::OsString, fs, path::Path, time::Duration};

    use super::BuiltinAdapters;
    use crate::agents::{
        interface::probe_agent,
        quick::test_support::write_script,
        tasks::commit_message::{
            build_commit_message_request, parse_commit_message_result, preset, CommitMessageInput,
        },
        AgentAdapter, AgentSupervisor, EnvSource, EnvVar, RunSnapshot, RunState, SupervisorLimits,
    };

    fn input() -> CommitMessageInput {
        CommitMessageInput {
            patch: "diff --git a/a.txt b/a.txt\n+hello\n".into(),
            files_changed: 1,
            insertions: 1,
            deletions: 0,
            truncated: false,
            excluded_paths: vec![".env (looks like a secret)".into()],
            branch: "main".into(),
            recent_subjects: vec!["Fix the thing".into()],
            guidance: None,
        }
    }

    fn supervisor() -> AgentSupervisor {
        AgentSupervisor::with_parts(
            1,
            std::sync::Arc::new(BuiltinAdapters),
            EnvSource {
                app_env: vec![(OsString::from("HOME"), OsString::from("/home/test"))],
                path: OsString::from("/usr/bin:/bin"),
            },
            SupervisorLimits {
                term_grace: Duration::from_millis(300),
                ..SupervisorLimits::default()
            },
        )
    }

    fn wait(supervisor: &AgentSupervisor, id: &str) -> RunSnapshot {
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            let snapshot = supervisor.snapshot(id).unwrap();
            if snapshot.state.is_finished() {
                return snapshot;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "still {:?}",
                snapshot.state
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn nul_separated(path: &Path) -> Vec<String> {
        fs::read(path)
            .unwrap()
            .split(|&b| b == 0)
            .filter(|part| !part.is_empty())
            .map(|part| String::from_utf8_lossy(part).into_owned())
            .collect()
    }

    #[test]
    fn a_commit_message_comes_back_from_claude_code_with_the_right_command() {
        let dir = tempfile::tempdir().unwrap();
        let (argv, stdin) = (dir.path().join("argv"), dir.path().join("stdin"));
        let script = write_script(
            dir.path(),
            "claude",
            &format!(
                "printf '%s\\0' \"$@\" > {}\ncat > {}\nprintf '%s' '{{\"is_error\":false,\"structured_output\":{{\"summary\":\"Add a greeting.\",\"description\":\"So it says hello.\"}},\"modelUsage\":{{\"claude-test\":{{}}}},\"usage\":{{\"input_tokens\":7,\"output_tokens\":3}}}}'",
                argv.display(),
                stdin.display()
            ),
        );
        let request = build_commit_message_request(
            AgentAdapter::ClaudeCode,
            Some(script.to_string_lossy().into_owned()),
            &input(),
            &preset("imperative").unwrap().instruction,
            Some("sonnet".into()),
            Some("low".into()),
            vec![],
            vec![],
            30,
        );
        let supervisor = supervisor();
        let id = supervisor.start_run(request).unwrap();
        let snapshot = wait(&supervisor, &id);
        assert_eq!(snapshot.state, RunState::Succeeded, "{snapshot:?}");

        let draft = parse_commit_message_result(&snapshot.result_text.unwrap()).unwrap();
        assert_eq!(draft.summary, "Add a greeting");
        assert_eq!(draft.description, "So it says hello.");
        assert_eq!(snapshot.model_used.as_deref(), Some("claude-test"));
        assert_eq!(
            (snapshot.input_tokens, snapshot.output_tokens),
            (Some(7), Some(3))
        );

        let args = nul_separated(&argv);
        assert_eq!(args[0], "-p");
        assert!(args[1].starts_with("Write a Git commit message"));
        assert_eq!(args[2..4], ["--output-format", "json"]);
        assert_eq!(
            args[args.len() - 4..],
            ["--model", "sonnet", "--effort", "low"]
        );
        assert!(args.contains(&"--no-session-persistence".to_owned()));
        let sent = fs::read_to_string(&stdin).unwrap();
        assert!(sent.contains("STAGED PATCH\ndiff --git a/a.txt b/a.txt\n+hello"));
        assert!(sent.contains(".env (looks like a secret)"));
        assert!(
            !args.iter().any(|a| a.contains("+hello")),
            "the patch must not be an argument"
        );
    }

    #[test]
    fn a_commit_message_comes_back_from_codex_with_the_schema_file_and_prompt_on_input() {
        let dir = tempfile::tempdir().unwrap();
        let (argv, stdin, schema) = (
            dir.path().join("argv"),
            dir.path().join("stdin"),
            dir.path().join("schema-seen"),
        );
        let script = write_script(
            dir.path(),
            "codex",
            &format!(
                "if [ \"$1\" = mcp ]; then\n  case \"$*\" in *enabled=false\\}}*) echo '[{{\"name\":\"tool\",\"enabled\":false}}]' ;; *) echo '[{{\"name\":\"tool\",\"enabled\":true}}]' ;; esac\n  exit\nfi\nprintf '%s\\0' \"$@\" > {}\ncat > {}\ncp schema.json {}\nprintf '%s' '{{\"summary\":\"Add a greeting\",\"description\":\"\"}}' > result.json\necho '{{\"type\":\"turn.completed\"}}'",
                argv.display(),
                stdin.display(),
                schema.display()
            ),
        );
        let request = build_commit_message_request(
            AgentAdapter::Codex,
            Some(script.to_string_lossy().into_owned()),
            &input(),
            &preset("conventional").unwrap().instruction,
            None,
            None,
            vec![],
            vec![],
            30,
        );
        let supervisor = supervisor();
        let id = supervisor.start_run(request).unwrap();
        let snapshot = wait(&supervisor, &id);
        assert_eq!(snapshot.state, RunState::Succeeded, "{snapshot:?}");
        assert_eq!(
            parse_commit_message_result(&snapshot.result_text.unwrap())
                .unwrap()
                .summary,
            "Add a greeting"
        );
        let args = nul_separated(&argv);
        assert_eq!(args[0], "exec");
        assert_eq!(args.last().unwrap(), "-");
        assert!(args.contains(&"read-only".to_owned()));
        assert!(args.contains(&"mcp_servers={\"tool\"={enabled=false}}".to_owned()));
        assert!(fs::read_to_string(&schema)
            .unwrap()
            .contains("\"required\""));
        let sent = fs::read_to_string(&stdin).unwrap();
        assert!(sent.starts_with("Write a Git commit message"));
        assert!(sent.contains("Conventional Commits"));
        assert!(sent.contains("STAGED PATCH\ndiff --git a/a.txt b/a.txt"));
    }

    #[test]
    fn codex_is_not_started_when_its_mcp_servers_cannot_be_listed() {
        let dir = tempfile::tempdir().unwrap();
        let started = dir.path().join("started");
        let script = write_script(
            dir.path(),
            "codex",
            &format!(
                "if [ \"$1\" = mcp ]; then echo 'bad config' >&2; exit 1; fi\ntouch {}",
                started.display()
            ),
        );
        let request = build_commit_message_request(
            AgentAdapter::Codex,
            Some(script.to_string_lossy().into_owned()),
            &input(),
            "Write a message.",
            None,
            None,
            vec![],
            vec![],
            30,
        );
        let supervisor = supervisor();
        let id = supervisor.start_run(request).unwrap();
        let snapshot = wait(&supervisor, &id);
        assert_eq!(snapshot.state, RunState::Failed);
        assert!(snapshot.error.unwrap().contains("codex mcp list"));
        assert!(!started.exists());
    }

    #[test]
    fn listing_mcp_servers_counts_against_the_runs_time_limit() {
        let dir = tempfile::tempdir().unwrap();
        let started = dir.path().join("started");
        // (what a listing does, what the run does, whether the run is reached)
        let cases = [
            ("sleep 30", "", false),
            // Two listings of a second each leave one second of three for the run.
            (
                "sleep 1; case \"$*\" in *enabled=false\\}*) echo '[]' ;; *) echo '[{\"name\":\"x\",\"enabled\":true}]' ;; esac",
                "sleep 30",
                true,
            ),
        ];
        for (listing, run, reached) in cases {
            let _ = std::fs::remove_file(&started);
            let script = write_script(
                dir.path(),
                "codex",
                &format!(
                    "if [ \"$1\" = mcp ]; then\n  {listing}\n  exit\nfi\ntouch {}\n{run}",
                    started.display()
                ),
            );
            let request = build_commit_message_request(
                AgentAdapter::Codex,
                Some(script.to_string_lossy().into_owned()),
                &input(),
                "Write a message.",
                None,
                None,
                vec![],
                vec![],
                3,
            );
            let supervisor = supervisor();
            let began = std::time::Instant::now();
            let id = supervisor.start_run(request).unwrap();
            let snapshot = wait(&supervisor, &id);
            let took = began.elapsed();
            assert_eq!(snapshot.state, RunState::TimedOut, "{snapshot:?}");
            assert!(took < Duration::from_millis(4500), "{listing}: {took:?}");
            assert_eq!(started.exists(), reached, "{listing}");
        }
    }

    #[test]
    fn a_run_can_be_cancelled_while_codex_lists_its_mcp_servers() {
        let dir = tempfile::tempdir().unwrap();
        let listing = dir.path().join("listing");
        let script = write_script(
            dir.path(),
            "codex",
            &format!("touch {}\nsleep 30", listing.display()),
        );
        let request = build_commit_message_request(
            AgentAdapter::Codex,
            Some(script.to_string_lossy().into_owned()),
            &input(),
            "Write a message.",
            None,
            None,
            vec![],
            vec![],
            30,
        );
        let supervisor = supervisor();
        let id = supervisor.start_run(request).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !listing.exists() {
            assert!(std::time::Instant::now() < deadline, "never listed");
            std::thread::sleep(Duration::from_millis(10));
        }
        let asked = std::time::Instant::now();
        supervisor.cancel(&id);
        assert_eq!(wait(&supervisor, &id).state, RunState::Cancelled);
        assert!(asked.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn an_agent_that_reports_an_error_gives_its_message_to_the_run() {
        let dir = tempfile::tempdir().unwrap();
        let claude = write_script(
            dir.path(),
            "claude",
            "echo '{\"is_error\":true,\"result\":\"Not logged in. Run claude auth login.\"}'\nexit 1",
        );
        let supervisor = supervisor();
        let request = build_commit_message_request(
            AgentAdapter::ClaudeCode,
            Some(claude.to_string_lossy().into_owned()),
            &input(),
            "Write a message.",
            None,
            None,
            vec![],
            vec![],
            30,
        );
        let id = supervisor.start_run(request).unwrap();
        let snapshot = wait(&supervisor, &id);
        assert_eq!(snapshot.state, RunState::Failed);
        assert_eq!(
            snapshot.error.as_deref(),
            Some("Not logged in. Run claude auth login.")
        );
    }

    #[test]
    fn a_run_without_a_program_path_fails_with_a_clear_message() {
        let supervisor = supervisor();
        let request = build_commit_message_request(
            AgentAdapter::Codex,
            None,
            &input(),
            "Write a message.",
            None,
            None,
            vec![],
            vec![],
            30,
        );
        let id = supervisor.start_run(request).unwrap();
        let snapshot = wait(&supervisor, &id);
        assert_eq!(snapshot.state, RunState::Failed);
        assert!(snapshot.error.unwrap().contains("not found"));
    }

    /// Runs the real program, found as the app finds it, through the supervisor. Ignored by
    /// default: it needs the program installed and signed in, and uses the account.
    fn real_run(adapter: AgentAdapter, effort: &str, profile_env: Vec<EnvVar>) -> RunSnapshot {
        let probe = probe_agent(adapter, None, profile_env.clone(), vec![]);
        let request = build_commit_message_request(
            adapter,
            probe.binary_path,
            &input(),
            &preset("imperative").unwrap().instruction,
            (adapter == AgentAdapter::ClaudeCode).then(|| "haiku".into()),
            Some(effort.into()),
            profile_env,
            vec![],
            90,
        );
        let supervisor = AgentSupervisor::new(1);
        let id = supervisor.start_run(request).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(100);
        loop {
            let snapshot = supervisor.snapshot(&id).unwrap();
            if snapshot.state.is_finished() {
                return snapshot;
            }
            assert!(std::time::Instant::now() < deadline, "still running");
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn assert_a_draft(snapshot: &RunSnapshot) {
        assert_eq!(snapshot.state, RunState::Succeeded, "{snapshot:?}");
        let draft = parse_commit_message_result(snapshot.result_text.as_deref().unwrap()).unwrap();
        assert!(!draft.summary.is_empty());
        assert!(snapshot.input_tokens.unwrap() > 100, "{snapshot:?}");
        assert!(snapshot.output_tokens.unwrap() > 0, "{snapshot:?}");
    }

    #[test]
    #[ignore = "runs the real claude program"]
    fn real_claude_writes_a_commit_message() {
        let snapshot = real_run(AgentAdapter::ClaudeCode, "low", vec![]);
        assert_a_draft(&snapshot);
        assert!(snapshot.model_used.unwrap().contains("haiku"));
    }

    #[test]
    #[ignore = "runs the real codex program"]
    fn real_codex_writes_a_commit_message() {
        assert_a_draft(&real_run(AgentAdapter::Codex, "low", vec![]));
    }

    /// `GITCRAFT_TEST_GATEWAY` is the address of a stand-in for the Anthropic API that answers
    /// with the summary "From the fake gateway".
    #[test]
    #[ignore = "runs the real claude program against GITCRAFT_TEST_GATEWAY"]
    fn real_claude_uses_the_base_url_and_key_of_a_profile() {
        let url = std::env::var("GITCRAFT_TEST_GATEWAY").expect("GITCRAFT_TEST_GATEWAY");
        let var = |name: &str, value: &str| EnvVar {
            name: name.into(),
            value: value.into(),
        };
        let snapshot = real_run(
            AgentAdapter::ClaudeCode,
            "low",
            vec![
                var("ANTHROPIC_BASE_URL", &url),
                var("ANTHROPIC_API_KEY", "sk-fake-gateway-key"), // gitcraft-allow-secret
            ],
        );
        assert_eq!(snapshot.state, RunState::Succeeded, "{snapshot:?}");
        assert!(snapshot
            .result_text
            .unwrap()
            .contains("From the fake gateway"));
    }
}
