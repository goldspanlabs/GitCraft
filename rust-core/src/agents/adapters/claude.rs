//! Claude Code, run as `claude -p` with a JSON answer.
//!
//! Checked against Claude Code 2.1.330. The captured output is in `tests/fixtures/agents/`,
//! and what was found is in section 12 of `docs/agent-phase1-spec.md`. The JSON is still read
//! leniently, since a later version may change it.

use std::{ffi::OsString, path::Path};

use super::{review_environment, CommandSpec, Finished, LineEvent};
use crate::agents::{
    adapters::Adapter, status::parse_json_object, tasks::output_schema, RunRequest,
};

pub struct ClaudeCodeAdapter;

impl Adapter for ClaudeCodeAdapter {
    fn build_command(&self, request: &RunRequest, _work_dir: &Path) -> Result<CommandSpec, String> {
        let program = request
            .binary_path
            .clone()
            .ok_or("The program for Claude Code was not found.")?;
        // A prompt that started with a dash would be read as an option.
        let prompt = if request.prompt.trim_start().starts_with('-') {
            format!("Task: {}", request.prompt)
        } else {
            request.prompt.clone()
        };
        let review = request.task.is_review();
        let mut args: Vec<OsString> = vec!["-p".into(), prompt.into(), "--output-format".into()];
        if review {
            // A line for each step, so the app can say what is being read.
            args.extend(["stream-json".into(), "--verbose".into()]);
        } else {
            args.push("json".into());
        }
        args.extend(["--json-schema".into(), output_schema(request.task).into()]);
        let mut env = Vec::new();
        if review {
            args.extend(
                [
                    "--tools",
                    "Read,Grep,Glob",
                    // Keeps the file tools inside the folder whatever the user's own
                    // permission settings allow.
                    "--restricted",
                    "--permission-prompts",
                    "none",
                ]
                .map(OsString::from),
            );
            env = review_environment(request);
            env.push((
                "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC".into(),
                "1".into(),
            ));
        } else {
            // No tools: the answer comes from the text it is given, and it can read nothing
            // else.
            args.extend(["--tools".into(), "".into()]);
        }
        args.extend(
            [
                // `--tools` covers only the built-in ones, so MCP servers from the user's own
                // configuration (which may reach mail, files, or other services) are shut out.
                "--strict-mcp-config",
                // The user's hooks, plugins, skills, and instructions stay out of the run, so
                // nothing but the request shapes the answer. Sign-in still applies.
                "--safe-mode",
                "--no-session-persistence",
            ]
            .map(OsString::from),
        );
        if let Some(model) = &request.model {
            args.extend(["--model".into(), model.into()]);
        }
        if let Some(effort) = &request.effort {
            args.extend(["--effort".into(), effort.into()]);
        }
        Ok(CommandSpec {
            program: program.into(),
            args,
            stdin: request.stdin_text.clone().into_bytes(),
            files: Vec::new(),
            env,
        })
    }

    fn review_tools_note(&self) -> &str {
        "May read, list, and search files in the review's copy of the code. Nothing else."
    }

    fn parse_line(&self, line: &str) -> Vec<LineEvent> {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            return Vec::new();
        };
        let text =
            |value: &serde_json::Value, key: &str| value.get(key)?.as_str().map(str::to_owned);
        match text(&value, "type").as_deref() {
            Some("system") if text(&value, "subtype").as_deref() == Some("init") => {
                text(&value, "model")
                    .map(LineEvent::Model)
                    .into_iter()
                    .collect()
            }
            Some("assistant") => value
                .pointer("/message/content")
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|block| {
                    let input = block.get("input")?;
                    let doing = match block.get("name")?.as_str()? {
                        "Read" => {
                            format!("Reading {}", within_worktree(&text(input, "file_path")?))
                        }
                        "Grep" => format!("Searching for {}", text(input, "pattern")?),
                        "Glob" => format!("Listing {}", within_worktree(&text(input, "pattern")?)),
                        _ => return None,
                    };
                    Some(LineEvent::Activity(doing))
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    fn finish(
        &self,
        exit_code: Option<i32>,
        stdout: &str,
        _work_dir: &Path,
    ) -> Result<Finished, String> {
        let Some(value) = result_object(stdout) else {
            return Err(if exit_code == Some(0) {
                "Claude Code's answer could not be read.".to_owned()
            } else {
                "Claude Code stopped with an error. If it is an old version, run `claude update`."
                    .to_owned()
            });
        };
        let said = value
            .get("result")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|said| !said.is_empty());
        let is_error = value
            .get("is_error")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        if is_error || exit_code != Some(0) {
            // Claude's own message points at `/login`, which exists only in its interactive mode.
            if said.is_some_and(|said| said.starts_with("Not logged in") && said.contains("/login"))
            {
                let mut message =
                    "Claude Code is not signed in. Run `claude auth login` in a terminal."
                        .to_owned();
                if is_stream(stdout) {
                    message.push_str(
                        " Reviews do not read sign-in settings from Claude's settings files, so \
                         put a key or endpoint in an agent profile.",
                    );
                }
                return Err(message);
            }
            return Err(said.map_or_else(
                || "Claude Code stopped with an error.".to_owned(),
                str::to_owned,
            ));
        }
        let result_text = match value.get("structured_output") {
            Some(serde_json::Value::Null) | None => said.map(str::to_owned),
            Some(serde_json::Value::String(text)) => Some(text.clone()),
            Some(other) => Some(other.to_string()),
        }
        .ok_or("Claude Code gave no answer.")?;
        let number = |path: &[&str]| {
            path.iter()
                .try_fold(&value, |value, key| value.get(*key))
                .and_then(serde_json::Value::as_u64)
        };
        // `input_tokens` counts only what was neither read from nor written to the cache,
        // which is often almost nothing.
        let input_tokens = number(&["usage", "input_tokens"]).map(|fresh| {
            ["cache_creation_input_tokens", "cache_read_input_tokens"]
                .iter()
                .filter_map(|key| number(&["usage", key]))
                .fold(fresh, u64::saturating_add)
        });
        // A run may also use a small model on the side. The one that wrote the most is named.
        let model_used = value
            .get("modelUsage")
            .and_then(serde_json::Value::as_object)
            .and_then(|models| {
                models
                    .iter()
                    .max_by_key(|(_, used)| {
                        used.get("outputTokens").and_then(serde_json::Value::as_u64)
                    })
                    .map(|(name, _)| name.clone())
            });
        Ok(Finished {
            result_text,
            model_used,
            input_tokens,
            output_tokens: number(&["usage", "output_tokens"]),
        })
    }
}

/// Whether the output is a review's stream of events, not a single answer.
fn is_stream(stdout: &str) -> bool {
    stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .any(|event| event.get("type").and_then(|t| t.as_str()) == Some("system"))
}

/// The object that holds the answer: the stream's `result` line, or the whole of a single
/// JSON answer. A stream with no result line was cut off, and none of its other lines is one.
fn result_object(stdout: &str) -> Option<serde_json::Value> {
    stdout
        .lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line.trim()).ok())
        .find(|event| event.get("type").and_then(|t| t.as_str()) == Some("result"))
        .or_else(|| {
            if is_stream(stdout) {
                None
            } else {
                parse_json_object(stdout)
            }
        })
}

/// A path as it is within the review worktree, which is how the user knows it.
fn within_worktree(path: &str) -> &str {
    path.split_once("/gitcraft/worktrees/")
        .and_then(|(_, rest)| rest.split_once('/'))
        .map_or(path, |(_, inside)| inside)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::{adapters::LineEvent, AgentAdapter, AgentTaskKind};

    fn request() -> RunRequest {
        RunRequest {
            adapter: AgentAdapter::ClaudeCode,
            task: AgentTaskKind::CommitMessage,
            binary_path: Some("/usr/local/bin/claude".into()),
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

    fn finish(code: i32, stdout: &str) -> Result<Finished, String> {
        ClaudeCodeAdapter.finish(Some(code), stdout, Path::new("/nonexistent"))
    }

    #[test]
    fn the_command_has_no_tools_no_saved_session_and_the_schema() {
        let spec = ClaudeCodeAdapter
            .build_command(&request(), Path::new("/work"))
            .unwrap();
        assert_eq!(spec.program, Path::new("/usr/local/bin/claude"));
        let args = args(&spec);
        assert_eq!(
            args[..5],
            [
                "-p",
                "Write a commit message.",
                "--output-format",
                "json",
                "--json-schema"
            ]
        );
        assert!(args[5].contains("\"required\":[\"summary\",\"description\"]"));
        assert_eq!(
            args[6..],
            [
                "--tools",
                "",
                "--strict-mcp-config",
                "--safe-mode",
                "--no-session-persistence"
            ]
        );
        assert_eq!(spec.stdin, b"the staged patch");
        assert!(spec.files.is_empty());
    }

    #[test]
    fn model_and_effort_are_passed_only_when_chosen() {
        let mut chosen = request();
        chosen.model = Some("opus".into());
        chosen.effort = Some("high".into());
        let args = args(
            &ClaudeCodeAdapter
                .build_command(&chosen, Path::new("/w"))
                .unwrap(),
        );
        assert_eq!(
            args[args.len() - 4..],
            ["--model", "opus", "--effort", "high"]
        );
        let plain = self::args(
            &ClaudeCodeAdapter
                .build_command(&request(), Path::new("/w"))
                .unwrap(),
        );
        assert!(!plain.contains(&"--model".to_owned()));
        assert!(!plain.contains(&"--effort".to_owned()));
    }

    #[test]
    fn a_prompt_that_starts_with_a_dash_is_not_read_as_an_option() {
        let mut dash = request();
        dash.prompt = "--help me write a message".into();
        let args = args(
            &ClaudeCodeAdapter
                .build_command(&dash, Path::new("/w"))
                .unwrap(),
        );
        assert_eq!(args[1], "Task: --help me write a message");
    }

    #[test]
    fn a_missing_program_is_an_error_with_a_message() {
        let mut none = request();
        none.binary_path = None;
        assert!(ClaudeCodeAdapter
            .build_command(&none, Path::new("/w"))
            .unwrap_err()
            .contains("not found"));
    }

    // Captured from Claude Code 2.1.330, with ids, paths, and account details replaced.
    #[test]
    fn a_captured_run_gives_the_structured_answer_the_model_and_all_input_tokens() {
        let finished = finish(
            0,
            include_str!("../../../tests/fixtures/agents/claude-run-ok.json"),
        )
        .unwrap();
        let answer: serde_json::Value = serde_json::from_str(&finished.result_text).unwrap();
        assert_eq!(answer["summary"], "Add greeting.txt with hello");
        assert_eq!(finished.model_used.as_deref(), Some("claude-haiku-5-5"));
        // `input_tokens` alone was 2. Most of the input was written to the cache.
        assert_eq!(finished.input_tokens, Some(2 + 48926));
        assert_eq!(finished.output_tokens, Some(250));
    }

    #[test]
    fn captured_failures_give_a_message_that_says_what_to_do() {
        let signed_out = finish(
            1,
            include_str!("../../../tests/fixtures/agents/claude-run-signed-out.json"),
        )
        .unwrap_err();
        assert_eq!(
            signed_out,
            "Claude Code is not signed in. Run `claude auth login` in a terminal."
        );
        for (fixture, expected) in [
            (
                include_str!("../../../tests/fixtures/agents/claude-run-bad-key.json"),
                "Invalid API key",
            ),
            (
                include_str!("../../../tests/fixtures/agents/claude-run-bad-model.json"),
                "no-such-model-xyz",
            ),
            (
                include_str!("../../../tests/fixtures/agents/claude-run-unreachable.json"),
                "Connection refused",
            ),
        ] {
            let message = finish(1, fixture).unwrap_err();
            assert!(message.contains(expected), "{message}");
        }
    }

    #[test]
    fn a_failure_that_printed_no_answer_suggests_updating_an_old_version() {
        // An older version refuses a flag it does not know, and prints only to standard error.
        assert_eq!(
            finish(1, "").unwrap_err(),
            "Claude Code stopped with an error. If it is an old version, run `claude update`."
        );
    }

    #[test]
    fn the_model_that_wrote_the_most_is_the_one_reported() {
        let out = r#"{"result":"x","modelUsage":{"a-helper":{"outputTokens":3},"b-writer":{"outputTokens":90}}}"#;
        assert_eq!(
            finish(0, out).unwrap().model_used.as_deref(),
            Some("b-writer")
        );
    }

    // Smaller shapes, for the lenient reading.
    #[test]
    fn a_structured_answer_is_returned_as_json_text_with_the_model_and_tokens() {
        let out = r#"{"type":"result","is_error":false,"result":"","structured_output":{"summary":"Add a thing","description":""},"modelUsage":{"claude-sonnet-5-5":{"inputTokens":1}},"usage":{"input_tokens":120,"output_tokens":15}}"#;
        let finished = finish(0, out).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&finished.result_text).unwrap(),
            serde_json::json!({"summary": "Add a thing", "description": ""})
        );
        assert_eq!(finished.model_used.as_deref(), Some("claude-sonnet-5-5"));
        assert_eq!(finished.input_tokens, Some(120));
        assert_eq!(finished.output_tokens, Some(15));
    }

    #[test]
    fn a_text_result_is_used_when_there_is_no_structured_answer() {
        for out in [
            r#"{"is_error":false,"result":"{\"summary\":\"Add a thing\",\"description\":\"\"}"}"#,
            r#"{"is_error":false,"result":"{\"summary\":\"Add a thing\",\"description\":\"\"}","structured_output":null}"#,
        ] {
            let finished = finish(0, out).unwrap();
            assert!(finished.result_text.contains("Add a thing"), "{out}");
            assert_eq!(finished.model_used, None);
            assert_eq!(finished.input_tokens, None);
        }
        let as_text = r#"{"structured_output":"Add a thing"}"#;
        assert_eq!(finish(0, as_text).unwrap().result_text, "Add a thing");
    }

    #[test]
    fn an_error_result_gives_the_agents_own_message() {
        let out = r#"{"is_error":true,"result":"Not logged in. Run claude auth login."}"#;
        assert_eq!(
            finish(1, out).unwrap_err(),
            "Not logged in. Run claude auth login."
        );
        // Even with an exit code of zero, an error flag means an error.
        assert_eq!(
            finish(0, out).unwrap_err(),
            "Not logged in. Run claude auth login."
        );
        // An error code without a message still says something.
        assert!(finish(2, r#"{"is_error":false}"#)
            .unwrap_err()
            .contains("stopped with an error"));
    }

    #[test]
    fn output_that_is_not_json_is_an_error_and_not_a_guess() {
        assert!(finish(0, "hello")
            .unwrap_err()
            .contains("could not be read"));
        assert!(finish(0, "").unwrap_err().contains("could not be read"));
        assert!(finish(1, "boom")
            .unwrap_err()
            .contains("stopped with an error"));
        assert!(finish(0, "{}").unwrap_err().contains("no answer"));
        assert!(finish(0, r#"{"result":"  "}"#)
            .unwrap_err()
            .contains("no answer"));
    }

    #[test]
    fn the_adapter_is_found_for_claude_code_only_through_the_registry() {
        use crate::agents::adapters::{AdapterRegistry, BuiltinAdapters};
        assert!(BuiltinAdapters.get(AgentAdapter::ClaudeCode).is_some());
    }

    fn review_request() -> RunRequest {
        let mut review = request();
        review.task = AgentTaskKind::Review;
        review.prompt = "Review this.".into();
        review.work_dir = Some("/repo/.git/gitcraft/worktrees/run-1".into());
        review
    }

    const CAPTURED_REVIEW: &str =
        include_str!("../../../tests/fixtures/agents/review/claude-review.jsonl");

    #[test]
    fn a_review_may_only_read_and_only_inside_its_folder() {
        let mut review = review_request();
        review.model = Some("sonnet".into());
        let spec = ClaudeCodeAdapter
            .build_command(&review, Path::new("/scratch"))
            .unwrap();
        let args = args(&spec);
        assert_eq!(
            args[..6],
            [
                "-p",
                "Review this.",
                "--output-format",
                "stream-json",
                "--verbose",
                "--json-schema"
            ]
        );
        assert!(args[6].contains("\"findings\""));
        assert_eq!(
            args[7..],
            [
                "--tools",
                "Read,Grep,Glob",
                "--restricted",
                "--permission-prompts",
                "none",
                "--strict-mcp-config",
                "--safe-mode",
                "--no-session-persistence",
                "--model",
                "sonnet",
            ]
        );
        assert!(spec.files.is_empty());
        let env = |name: &str| {
            spec.env
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC"), Some("1"));
        assert_eq!(env("GIT_COMMITTER_NAME"), Some("gitcraft-review-run-1"));
    }

    #[test]
    fn a_follow_up_uses_its_own_schema_and_a_commit_message_gets_no_extra_environment() {
        let mut follow = review_request();
        follow.task = AgentTaskKind::ReviewFollowUp;
        let spec = ClaudeCodeAdapter
            .build_command(&follow, Path::new("/scratch"))
            .unwrap();
        assert!(args(&spec)[6].contains("\"proposals\""));
        assert!(ClaudeCodeAdapter
            .build_command(&request(), Path::new("/scratch"))
            .unwrap()
            .env
            .is_empty());
    }

    #[test]
    fn a_captured_review_gives_the_findings_the_model_and_the_tokens() {
        let finished = finish(0, CAPTURED_REVIEW).unwrap();
        let answer: serde_json::Value = serde_json::from_str(&finished.result_text).unwrap();
        assert_eq!(answer["findings"].as_array().unwrap().len(), 2);
        assert_eq!(finished.model_used.as_deref(), Some("claude-sonnet-5-5"));
        assert_eq!(finished.input_tokens, Some(289_940));
        assert_eq!(finished.output_tokens, Some(6908));
    }

    #[test]
    fn a_stream_that_ends_without_a_result_is_an_error() {
        let cut: String = CAPTURED_REVIEW
            .lines()
            .filter(|line| !line.contains("\"type\": \"result\""))
            .map(|line| format!("{line}\n"))
            .collect();
        assert!(finish(0, &cut).unwrap_err().contains("could not be read"));
        assert!(finish(1, &cut)
            .unwrap_err()
            .contains("stopped with an error"));
    }

    #[test]
    fn a_review_that_is_not_signed_in_points_at_profiles() {
        let out = "{\"type\":\"system\",\"subtype\":\"init\"}\n{\"type\":\"result\",\"is_error\":true,\"result\":\"Not logged in · Please run /login\"}\n";
        let message = finish(1, out).unwrap_err();
        assert!(message.contains("claude auth login"), "{message}");
        assert!(message.contains("agent profile"), "{message}");
    }

    #[test]
    fn what_the_agent_reads_is_reported_as_activity() {
        let events: Vec<LineEvent> = CAPTURED_REVIEW
            .lines()
            .flat_map(|line| ClaudeCodeAdapter.parse_line(line))
            .collect();
        assert_eq!(events[0], LineEvent::Model("claude-sonnet-5-5".into()));
        assert_eq!(
            events[1],
            LineEvent::Activity("Reading rust-core/src/agents/quick.rs".into())
        );
        assert!(events
            .iter()
            .any(|e| matches!(e, LineEvent::Activity(t) if t.starts_with("Searching for "))));
        assert!(!events
            .iter()
            .any(|e| matches!(e, LineEvent::Activity(t) if t.contains("StructuredOutput") || t.contains("/repo/"))));
        assert!(ClaudeCodeAdapter.parse_line("not json").is_empty());
    }
}
