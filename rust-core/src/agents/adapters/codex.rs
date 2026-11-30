//! Codex CLI, run as `codex exec` with its last message written to a file.
//!
//! Checked against codex-cli 0.171.0. The captured output is in `tests/fixtures/agents/`,
//! and what was found is in section 12 of `docs/agent-phase1-spec.md`. The answer is read
//! from the file given to `-o`. The JSON events are used only for token counts and for the
//! message when a run fails.
//!
//! By default `codex exec` can run shell commands (which a user's own rules may let out of the
//! sandbox), read any file, and use connected apps. A commit message needs none of that, and
//! the staged changes are untrusted text, so all of it is switched off.

use std::{ffi::OsString, path::Path};

use super::{review_environment, CommandSpec, Finished, LineEvent};
use crate::agents::{adapters::Adapter, tasks::output_schema, AgentTaskKind, RunRequest};

const SCHEMA_FILE: &str = "schema.json";
const RESULT_FILE: &str = "result.json";

/// Settings that leave the model with nothing but the text it is given. An unknown setting is
/// ignored with a warning, so a version without one of these still runs. `code_mode_host`
/// matters most: current models reach every tool through it, including MCP tools. The tool
/// `exec` is still listed, and every call to it fails.
///
/// Sub-agents need `agents.enabled=false`: on 0.171.0 neither multi-agent feature setting
/// takes them away from a model that uses the second version of them.
const NO_TOOLS: [&str; 23] = [
    "features.shell_tool=false",
    "features.unified_exec=false",
    "features.code_mode_host=false",
    "features.view_image=false",
    "features.apps=false",
    "features.plugins=false",
    "features.remote_plugin=false",
    "features.hooks=false",
    "features.multi_agent=false",
    "features.multi_agent_v2.enabled=false",
    "agents.enabled=false",
    "features.computer_use=false",
    "features.browser_use=false",
    "features.browser_use_external=false",
    "features.in_app_browser=false",
    "features.image_generation=false",
    "features.goals=false",
    "features.memories=false",
    "features.skill_search=false",
    "features.tool_suggest=false",
    "features.sleep_tool=false",
    // Otherwise the names and descriptions of the user's skills are sent with the prompt.
    "skills.include_instructions=false",
    "web_search=\"disabled\"",
];

/// The oldest Codex whose permission profiles were checked (section 15a of the phase 2 spec).
const REVIEW_MIN_VERSION: (u64, u64, u64) = (0, 171, 0);

/// A review reads files through the shell, so the shell stays on and this permission profile
/// limits it: the worktree and the system's own files can be read, nothing can be written, and
/// there is no network. `--sandbox` must not be passed, since it replaces the profile.
const REVIEW_SETTINGS: [&str; 25] = [
    "default_permissions=\"gitcraft_review\"",
    "permissions.gitcraft_review.filesystem={\":minimal\"=\"read\",\":workspace_roots\"={\".\"=\"read\"},\"/tmp\"=\"deny\",\"/private/tmp\"=\"deny\"}",
    "permissions.gitcraft_review.network.enabled=false",
    "approval_policy=\"never\"",
    "project_doc_max_bytes=0",
    "agents.enabled=false",
    "features.multi_agent_v2.enabled=false",
    "skills.include_instructions=false",
    "web_search=\"disabled\"",
    "features.apps=false",
    "features.plugins=false",
    "features.remote_plugin=false",
    "features.hooks=false",
    "features.multi_agent=false",
    "features.computer_use=false",
    "features.browser_use=false",
    "features.browser_use_external=false",
    "features.in_app_browser=false",
    "features.image_generation=false",
    "features.goals=false",
    "features.memories=false",
    "features.skill_search=false",
    "features.tool_suggest=false",
    "features.sleep_tool=false",
    "features.view_image=false",
];

pub struct CodexAdapter;

impl Adapter for CodexAdapter {
    fn build_command(&self, request: &RunRequest, work_dir: &Path) -> Result<CommandSpec, String> {
        let program = request
            .binary_path
            .clone()
            .ok_or("The program for Codex was not found.")?;
        if request.task.is_review() {
            return Ok(review_command(request, program, work_dir));
        }
        let mut args: Vec<OsString> = [
            "exec",
            "--sandbox",
            "read-only",
            "--json",
            "--output-schema",
            SCHEMA_FILE,
            "-o",
            RESULT_FILE,
            "--ephemeral",
            "--skip-git-repo-check",
            // The user's rules can let named commands run outside the sandbox.
            "--ignore-rules",
        ]
        .map(OsString::from)
        .to_vec();
        for setting in NO_TOOLS {
            args.extend(["-c".into(), setting.into()]);
        }
        push_model_and_effort(&mut args, request);
        // The instruction and the data go in together on standard input, so neither is limited
        // by the length of a command line.
        args.push("-".into());
        let stdin = format!("{}\n\n{}", request.prompt, request.stdin_text).into_bytes();
        Ok(CommandSpec {
            program: program.into(),
            args,
            stdin,
            files: vec![(
                SCHEMA_FILE.to_owned(),
                output_schema(request.task).as_bytes().to_vec(),
            )],
            env: Vec::new(),
        })
    }

    fn supports(&self, task: AgentTaskKind, version: Option<&str>) -> Result<(), String> {
        if !task.is_review() || version.and_then(version_numbers) >= Some(REVIEW_MIN_VERSION) {
            return Ok(());
        }
        Err("Codex cannot review safely with this version. Update it to 0.171.0 or later.".into())
    }

    fn review_tools_note(&self) -> &str {
        "May run commands that read the review's copy of the code and system files. It cannot \
         write or reach the network."
    }

    fn parse_line(&self, line: &str) -> Vec<LineEvent> {
        serde_json::from_str::<serde_json::Value>(line)
            .ok()
            .filter(|event| event.get("type").and_then(|t| t.as_str()) == Some("item.started"))
            .and_then(|event| {
                let command = event.pointer("/item/command")?.as_str()?;
                Some(LineEvent::Activity(format!(
                    "Running {}",
                    without_shell(command)
                )))
            })
            .into_iter()
            .collect()
    }

    fn finish(
        &self,
        exit_code: Option<i32>,
        stdout: &str,
        work_dir: &Path,
    ) -> Result<Finished, String> {
        if exit_code != Some(0) {
            return Err(error_from_events(stdout)
                .unwrap_or_else(|| "Codex stopped with an error.".to_owned()));
        }
        match super::read_result_file(&work_dir.join(RESULT_FILE))? {
            Some(text) if !text.trim().is_empty() => {
                let (input_tokens, output_tokens) = usage_from_events(stdout);
                Ok(Finished {
                    result_text: text.trim().to_owned(),
                    // The events do not name the model.
                    model_used: None,
                    input_tokens,
                    output_tokens,
                })
            }
            _ => {
                Err(error_from_events(stdout).unwrap_or_else(|| "Codex gave no answer.".to_owned()))
            }
        }
    }
}

fn review_command(request: &RunRequest, program: String, work_dir: &Path) -> CommandSpec {
    // The command runs in the worktree, so the run's own files are named in full. Writing
    // them into the worktree would count as changing it.
    let mut args: Vec<OsString> = vec![
        "exec".into(),
        "--json".into(),
        "--output-schema".into(),
        work_dir.join(SCHEMA_FILE).into(),
        "-o".into(),
        work_dir.join(RESULT_FILE).into(),
    ];
    args.extend(
        [
            "--ephemeral",
            // The user's MCP servers would run outside the sandbox.
            "--ignore-user-config",
            "--ignore-rules",
            // A setting this version does not know stops the run instead of being ignored.
            "--strict-config",
        ]
        .map(OsString::from),
    );
    for setting in REVIEW_SETTINGS {
        args.extend(["-c".into(), setting.into()]);
    }
    push_model_and_effort(&mut args, request);
    args.push("-".into());
    CommandSpec {
        program: program.into(),
        args,
        stdin: format!("{}\n\n{}", request.prompt, request.stdin_text).into_bytes(),
        files: vec![(
            SCHEMA_FILE.to_owned(),
            output_schema(request.task).as_bytes().to_vec(),
        )],
        env: review_environment(request),
    }
}

fn push_model_and_effort(args: &mut Vec<OsString>, request: &RunRequest) {
    if let Some(model) = &request.model {
        args.extend(["-m".into(), model.into()]);
    }
    if let Some(effort) = &request.effort {
        args.extend([
            "-c".into(),
            format!("model_reasoning_effort=\"{effort}\"").into(),
        ]);
    }
}

/// The three numbers of a version line such as `codex-cli 0.171.0`.
fn version_numbers(line: &str) -> Option<(u64, u64, u64)> {
    line.split_whitespace().find_map(|word| {
        let mut parts = word.split('.').map(|part| {
            let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
            digits.parse().ok()
        });
        Some((parts.next()??, parts.next()??, parts.next()??))
    })
}

/// The command Codex ran, without the shell it was handed to.
fn without_shell(command: &str) -> &str {
    let script = command
        .split_once(" -lc ")
        .or_else(|| command.split_once(" -c "))
        .filter(|(shell, _)| shell.ends_with("sh"))
        .map_or(command, |(_, script)| script);
    ['\'', '"']
        .iter()
        .find_map(|&quote| script.strip_prefix(quote)?.strip_suffix(quote))
        .unwrap_or(script)
}

/// The JSON objects among Codex's lines, last first.
fn events_from_last(stdout: &str) -> impl Iterator<Item = serde_json::Value> + '_ {
    stdout
        .lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line.trim()).ok())
}

/// The input and output token counts of the last finished turn. Cached input is already part
/// of `input_tokens`.
fn usage_from_events(stdout: &str) -> (Option<u64>, Option<u64>) {
    let usage = events_from_last(stdout)
        .find(|event| event.get("type").and_then(|t| t.as_str()) == Some("turn.completed"))
        .and_then(|event| event.get("usage").cloned());
    let count = |key| usage.as_ref()?.get(key)?.as_u64();
    (count("input_tokens"), count("output_tokens"))
}

/// The message of the last error event, if there is one. A warning arrives as an
/// `item.completed` event whose item is an error, and is not one of these.
fn error_from_events(stdout: &str) -> Option<String> {
    events_from_last(stdout).find_map(|event| {
        let kind = event.get("type")?.as_str()?;
        if !(kind == "error" || kind.ends_with(".failed")) {
            return None;
        }
        let message = event
            .get("message")
            .or_else(|| event.get("error").and_then(|e| e.get("message")))?
            .as_str()?
            .trim();
        (!message.is_empty()).then(|| readable_error(message))
    })
}

/// Makes an error message fit to show. The API's error often arrives as JSON text inside the
/// message, and a refused key arrives with request ids and web addresses.
fn readable_error(message: &str) -> String {
    if message.contains("401 Unauthorized") {
        return "Codex is not signed in, or its key was refused. Run `codex login` in a terminal, or check the profile's key.".to_owned();
    }
    serde_json::from_str::<serde_json::Value>(message)
        .ok()
        .and_then(|inner| {
            let text = inner.get("error")?.get("message")?.as_str()?.trim();
            (!text.is_empty()).then(|| text.to_owned())
        })
        .unwrap_or_else(|| message.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::{adapters::LineEvent, AgentAdapter, AgentTaskKind};

    fn request() -> RunRequest {
        RunRequest {
            adapter: AgentAdapter::Codex,
            task: AgentTaskKind::CommitMessage,
            binary_path: Some("/usr/local/bin/codex".into()),
            model: None,
            effort: None,
            prompt: "Write a commit message.".into(),
            stdin_text: "the staged patch".into(),
            profile_env: vec![],
            secret_env: vec![],
            timeout_secs: 90,
            work_dir: None,
        }
    }

    fn args(spec: &CommandSpec) -> Vec<String> {
        spec.args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn the_command_is_read_only_ephemeral_and_reads_its_prompt_from_input() {
        let spec = CodexAdapter
            .build_command(&request(), Path::new("/work"))
            .unwrap();
        assert_eq!(spec.program, Path::new("/usr/local/bin/codex"));
        let args = args(&spec);
        assert_eq!(
            args[..11],
            [
                "exec",
                "--sandbox",
                "read-only",
                "--json",
                "--output-schema",
                "schema.json",
                "-o",
                "result.json",
                "--ephemeral",
                "--skip-git-repo-check",
                "--ignore-rules"
            ]
        );
        assert_eq!(args.last().unwrap(), "-");
        // The agent is given no way to run commands, read files, or reach connected apps.
        for setting in [
            "features.shell_tool=false",
            "features.unified_exec=false",
            "features.code_mode_host=false",
            "features.view_image=false",
            "features.apps=false",
            "features.plugins=false",
            "features.hooks=false",
            "features.multi_agent=false",
            "features.multi_agent_v2.enabled=false",
            "agents.enabled=false",
            "skills.include_instructions=false",
            "web_search=\"disabled\"",
        ] {
            assert!(
                args.windows(2)
                    .any(|pair| pair[0] == "-c" && pair[1] == setting),
                "{setting} is missing from {args:?}"
            );
        }
        assert_eq!(
            String::from_utf8(spec.stdin).unwrap(),
            "Write a commit message.\n\nthe staged patch"
        );
        assert_eq!(spec.files.len(), 1);
        assert_eq!(spec.files[0].0, "schema.json");
        assert!(String::from_utf8_lossy(&spec.files[0].1).contains("\"summary\""));
    }

    #[test]
    fn model_and_effort_go_before_the_prompt_marker() {
        let mut chosen = request();
        chosen.model = Some("gpt-5.1".into());
        chosen.effort = Some("high".into());
        let args = args(
            &CodexAdapter
                .build_command(&chosen, Path::new("/w"))
                .unwrap(),
        );
        assert_eq!(
            args[args.len() - 5..],
            [
                "-m",
                "gpt-5.1",
                "-c",
                "model_reasoning_effort=\"high\"",
                "-"
            ]
        );
    }

    #[test]
    fn a_missing_program_is_an_error_with_a_message() {
        let mut none = request();
        none.binary_path = None;
        assert!(CodexAdapter
            .build_command(&none, Path::new("/w"))
            .unwrap_err()
            .contains("not found"));
    }

    #[test]
    fn the_answer_is_read_from_the_result_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("result.json"),
            "{\"summary\":\"Add a thing\",\"description\":\"\"}\n",
        )
        .unwrap();
        let finished = CodexAdapter
            .finish(Some(0), "{\"type\":\"turn.completed\"}\n", dir.path())
            .unwrap();
        assert_eq!(
            finished.result_text,
            "{\"summary\":\"Add a thing\",\"description\":\"\"}"
        );
    }

    #[test]
    fn a_missing_or_empty_result_file_is_an_error_with_the_agents_message() {
        let dir = tempfile::tempdir().unwrap();
        let events = "{\"type\":\"turn.started\"}\n{\"type\":\"error\",\"message\":\"Rate limit reached\"}\n";
        assert_eq!(
            CodexAdapter
                .finish(Some(0), events, dir.path())
                .unwrap_err(),
            "Rate limit reached"
        );
        assert!(CodexAdapter
            .finish(Some(0), "", dir.path())
            .unwrap_err()
            .contains("no answer"));
        std::fs::write(dir.path().join("result.json"), "  \n").unwrap();
        assert!(CodexAdapter
            .finish(Some(0), "", dir.path())
            .unwrap_err()
            .contains("no answer"));
    }

    #[test]
    fn a_result_file_that_is_a_pipe_a_link_or_too_large_fails_the_run_without_hanging() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("result.json");
        // A named pipe with no writer would block a plain read for ever.
        assert!(std::process::Command::new("mkfifo")
            .arg(&path)
            .status()
            .unwrap()
            .success());
        let started = std::time::Instant::now();
        let err = CodexAdapter.finish(Some(0), "", dir.path()).unwrap_err();
        assert!(err.contains("ordinary file"), "{err}");
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        std::fs::remove_file(&path).unwrap();

        // A link to another file is not followed.
        std::fs::write(dir.path().join("other"), "{\"summary\":\"x\"}").unwrap();
        std::os::unix::fs::symlink(dir.path().join("other"), &path).unwrap();
        assert!(CodexAdapter.finish(Some(0), "", dir.path()).is_err());
        std::fs::remove_file(&path).unwrap();

        // A file over the limit is refused rather than read.
        std::fs::write(
            &path,
            vec![b'x'; super::super::RESULT_FILE_MAX_BYTES as usize + 1],
        )
        .unwrap();
        let err = CodexAdapter.finish(Some(0), "", dir.path()).unwrap_err();
        assert!(err.contains("too large"), "{err}");
    }

    #[test]
    fn a_failure_gives_the_last_error_message_found() {
        let dir = tempfile::tempdir().unwrap();
        let events =
            "not json\n{\"type\":\"turn.failed\",\"error\":{\"message\":\"Not signed in\"}}\n";
        assert_eq!(
            CodexAdapter
                .finish(Some(1), events, dir.path())
                .unwrap_err(),
            "Not signed in"
        );
        assert!(CodexAdapter
            .finish(None, "", dir.path())
            .unwrap_err()
            .contains("stopped with an error"));
        // A result file left by something else does not turn a failure into a success.
        std::fs::write(dir.path().join("result.json"), "{\"summary\":\"x\"}").unwrap();
        assert!(CodexAdapter.finish(Some(1), "", dir.path()).is_err());
    }

    // Captured from codex-cli 0.171.0, with ids replaced.
    #[test]
    fn a_captured_run_gives_the_answer_and_the_token_counts() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("result.json"),
            include_str!("../../../tests/fixtures/agents/codex-run-ok-result.json"),
        )
        .unwrap();
        let finished = CodexAdapter
            .finish(
                Some(0),
                include_str!("../../../tests/fixtures/agents/codex-run-ok.jsonl"),
                dir.path(),
            )
            .unwrap();
        assert!(finished.result_text.contains("Add greeting file"));
        assert_eq!(finished.input_tokens, Some(21347));
        assert_eq!(finished.output_tokens, Some(28));
    }

    #[test]
    fn captured_failures_give_a_readable_message() {
        let dir = tempfile::tempdir().unwrap();
        // Codex leaves the result file empty when a run fails.
        std::fs::write(dir.path().join("result.json"), "").unwrap();
        let fail = |events| {
            CodexAdapter
                .finish(Some(1), events, dir.path())
                .unwrap_err()
        };
        assert_eq!(
            fail(include_str!(
                "../../../tests/fixtures/agents/codex-run-bad-model.jsonl"
            )),
            "The 'gpt-5.5' model is not supported when using Codex with a ChatGPT account."
        );
        // The API's own error arrives as JSON text inside the message.
        assert!(fail(include_str!(
            "../../../tests/fixtures/agents/codex-run-bad-schema.jsonl"
        ))
        .starts_with("Invalid schema for response_format"));
        assert_eq!(
            fail(include_str!("../../../tests/fixtures/agents/codex-run-signed-out.jsonl")),
            "Codex is not signed in, or its key was refused. Run `codex login` in a terminal, or check the profile's key."
        );
    }

    #[test]
    fn the_adapter_is_found_for_codex_through_the_registry() {
        use crate::agents::adapters::{AdapterRegistry, BuiltinAdapters};
        assert!(BuiltinAdapters.get(AgentAdapter::Codex).is_some());
    }

    fn review_request() -> RunRequest {
        let mut review = request();
        review.task = AgentTaskKind::Review;
        review.prompt = "Review this.".into();
        review.work_dir = Some("/repo/.git/gitcraft/worktrees/run-1".into());
        review
    }

    const CAPTURED_REVIEW: &str =
        include_str!("../../../tests/fixtures/agents/review/codex-review.jsonl");

    #[test]
    fn a_review_reads_only_its_folder_through_a_permission_profile() {
        let mut review = review_request();
        review.model = Some("gpt-9-sol".into());
        review.effort = Some("medium".into());
        let spec = CodexAdapter
            .build_command(&review, Path::new("/scratch"))
            .unwrap();
        let args = args(&spec);
        assert_eq!(
            args[..10],
            [
                "exec",
                "--json",
                "--output-schema",
                "/scratch/schema.json",
                "-o",
                "/scratch/result.json",
                "--ephemeral",
                "--ignore-user-config",
                "--ignore-rules",
                "--strict-config",
            ]
        );
        // The older sandbox flag would replace the profile and let the run read any file.
        assert!(!args.iter().any(|a| a == "--sandbox" || a == "read-only"));
        assert!(!args.contains(&"--skip-git-repo-check".to_owned()));
        let set: Vec<&str> = args
            .windows(2)
            .filter(|pair| pair[0] == "-c")
            .map(|pair| pair[1].as_str())
            .collect();
        for setting in [
            "default_permissions=\"gitcraft_review\"",
            "permissions.gitcraft_review.filesystem={\":minimal\"=\"read\",\":workspace_roots\"={\".\"=\"read\"},\"/tmp\"=\"deny\",\"/private/tmp\"=\"deny\"}",
            "permissions.gitcraft_review.network.enabled=false",
            "approval_policy=\"never\"",
            "project_doc_max_bytes=0",
            "agents.enabled=false",
            "features.multi_agent_v2.enabled=false",
            "skills.include_instructions=false",
            "web_search=\"disabled\"",
            "features.apps=false",
            "features.plugins=false",
            "features.hooks=false",
            "features.view_image=false",
            "model_reasoning_effort=\"medium\"",
        ] {
            assert!(set.contains(&setting), "{setting} is missing from {set:?}");
        }
        // The shell is how Codex reads files.
        for kept in ["shell_tool", "unified_exec", "code_mode_host"] {
            assert!(!set.iter().any(|s| s.contains(kept)), "{kept}");
        }
        assert_eq!(args[args.len() - 1], "-");
        assert!(args.windows(2).any(|p| p == ["-m", "gpt-9-sol"]));
        assert_eq!(spec.files[0].0, "schema.json");
        assert!(String::from_utf8_lossy(&spec.files[0].1).contains("\"findings\""));
        assert!(spec
            .env
            .iter()
            .any(|(n, v)| n == "GIT_COMMITTER_NAME" && v == "gitcraft-review-run-1"));
    }

    #[test]
    fn a_review_needs_a_codex_that_has_permission_profiles() {
        let supports = |task, version| CodexAdapter.supports(task, version);
        for ok in [
            "codex-cli 0.171.0",
            "codex-cli 0.172.0-alpha.1",
            "codex-cli 1.0.0",
        ] {
            assert_eq!(supports(AgentTaskKind::Review, Some(ok)), Ok(()), "{ok}");
        }
        for old in [Some("codex-cli 0.170.9"), Some("codex"), None] {
            let message = supports(AgentTaskKind::ReviewFollowUp, old).unwrap_err();
            assert!(message.contains("0.171.0"), "{message}");
        }
        assert_eq!(supports(AgentTaskKind::CommitMessage, None), Ok(()));
    }

    #[test]
    fn a_captured_review_gives_the_findings_and_the_tokens() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("result.json"),
            include_str!("../../../tests/fixtures/agents/review/codex-review-result.json"),
        )
        .unwrap();
        let finished = CodexAdapter
            .finish(Some(0), CAPTURED_REVIEW, dir.path())
            .unwrap();
        assert!(finished.result_text.contains("\"findings\""));
        assert_eq!(finished.input_tokens, Some(278_188));
        assert_eq!(finished.output_tokens, Some(2517));
    }

    #[test]
    fn the_commands_codex_runs_are_reported_as_activity() {
        let events: Vec<LineEvent> = CAPTURED_REVIEW
            .lines()
            .flat_map(|line| CodexAdapter.parse_line(line))
            .collect();
        assert_eq!(
            events.len(),
            11,
            "one for each command that started: {events:?}"
        );
        assert_eq!(
            events[0],
            LineEvent::Activity(
                "Running sed -n '1,145p;420,515p' rust-core/src/agents/quick.rs".into()
            )
        );
        assert!(CodexAdapter.parse_line("not json").is_empty());
    }
}
