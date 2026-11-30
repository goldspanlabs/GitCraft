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
//!
//! The MCP servers in the user's configuration have no setting that switches them off together,
//! and Codex runs a call to one of their tools even when the model was never offered it. So
//! `codex mcp list` names them first, and each is switched off by name.

use std::{ffi::OsString, path::Path};

use super::{Ask, CommandSpec, Finished};
use crate::agents::{adapters::Adapter, tasks::output_schema, RunRequest};

const SCHEMA_FILE: &str = "schema.json";
const RESULT_FILE: &str = "result.json";

/// Settings that leave the model with nothing but the text it is given. An unknown setting is
/// ignored with a warning, so a version without one of these still runs. `code_mode_host`
/// matters most: current models reach every tool through it. The tool `exec` is still listed,
/// and every call to it fails.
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

pub struct CodexAdapter;

impl Adapter for CodexAdapter {
    fn build_command(&self, request: &RunRequest, _work_dir: &Path) -> Result<CommandSpec, String> {
        let program = request
            .binary_path
            .clone()
            .ok_or("The program for Codex was not found.")?;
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
        if let Some(model) = &request.model {
            args.extend(["-m".into(), model.into()]);
        }
        if let Some(effort) = &request.effort {
            args.extend([
                "-c".into(),
                format!("model_reasoning_effort=\"{effort}\"").into(),
            ]);
        }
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
        })
    }

    fn prepare(&self, spec: &mut CommandSpec, ask: &Ask<'_>) -> Result<(), String> {
        let enabled = enabled_mcp_servers(ask, &[])?;
        if enabled.is_empty() {
            return Ok(());
        }
        let off: Vec<OsString> = vec!["-c".into(), servers_off(&enabled).into()];
        // Asked again, so a server that the setting did not reach stops the run.
        if !enabled_mcp_servers(ask, &off)?.is_empty() {
            return Err(MCP_STILL_ON.to_owned());
        }
        // Before the prompt marker, which stays last.
        let end = spec.args.len() - 1;
        spec.args.splice(end..end, off);
        Ok(())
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

const MCP_NOT_LISTED: &str = "Codex was not started, because its MCP servers could not be listed. Run `codex mcp list` in a terminal to see why.";
const MCP_STILL_ON: &str =
    "Codex was not started, because one of its MCP servers could not be switched off for this run.";

/// The names of the MCP servers a run would start, as `codex mcp list` gives them with the
/// run's own settings and then `more`. Anything unexpected is an error, never an empty list.
fn enabled_mcp_servers(ask: &Ask<'_>, more: &[OsString]) -> Result<Vec<String>, String> {
    #[derive(serde::Deserialize)]
    struct Server {
        name: String,
        enabled: bool,
    }
    let mut args: Vec<OsString> = ["mcp", "list", "--json"].map(OsString::from).to_vec();
    for setting in NO_TOOLS {
        args.extend(["-c".into(), setting.into()]);
    }
    args.extend_from_slice(more);
    let servers: Vec<Server> = ask(&args)
        .and_then(|listed| serde_json::from_str(&listed).ok())
        .ok_or(MCP_NOT_LISTED)?;
    Ok(servers
        .into_iter()
        .filter(|server| server.enabled)
        .map(|server| server.name)
        .collect())
}

/// One setting that switches off every server in `names`. A table is used because a dotted
/// path cannot name a server with a dot in its name. Codex merges it with the user's own table.
fn servers_off(names: &[String]) -> String {
    let entries: Vec<String> = names
        .iter()
        .map(|name| {
            // A JSON string is a TOML string, except that TOML also wants DEL escaped.
            let quoted = serde_json::Value::from(name.as_str())
                .to_string()
                .replace('\u{7f}', "\\u007f");
            format!("{quoted}={{enabled=false}}")
        })
        .collect();
    format!("mcp_servers={{{}}}", entries.join(","))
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
    use crate::agents::{AgentAdapter, AgentTaskKind};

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

    /// Runs `prepare` with `lists` as the answers to the listing commands, in order, and gives
    /// the result, the final arguments and the arguments of each listing.
    fn prepared(lists: &[Option<&str>]) -> (Result<(), String>, Vec<String>, Vec<Vec<String>>) {
        let mut spec = CodexAdapter
            .build_command(&request(), Path::new("/w"))
            .unwrap();
        let asked = std::cell::RefCell::new(Vec::new());
        let result = CodexAdapter.prepare(&mut spec, &|list_args| {
            let mut asked = asked.borrow_mut();
            asked.push(
                list_args
                    .iter()
                    .map(|a| a.to_string_lossy().into_owned())
                    .collect(),
            );
            lists[asked.len() - 1].map(str::to_owned)
        });
        (result, args(&spec), asked.into_inner())
    }

    #[test]
    fn every_enabled_mcp_server_is_switched_off_by_name() {
        let (result, args, asked) = prepared(&[
            Some(
                r#"[{"name":"node_repl","enabled":true},{"name":"off","enabled":false},{"name":"a.b \"c\"\u007f","enabled":true}]"#,
            ),
            Some(r#"[{"name":"node_repl","enabled":false},{"name":"off","enabled":false}]"#),
        ]);
        result.unwrap();
        let setting =
            r#"mcp_servers={"node_repl"={enabled=false},"a.b \"c\"\u007f"={enabled=false}}"#;
        assert_eq!(args[args.len() - 3..], ["-c", setting, "-"]);
        // The list is asked for with the run's own settings, so it names the same servers,
        // and asked for again with the servers switched off.
        assert_eq!(asked.len(), 2);
        assert_eq!(asked[0][..3], ["mcp", "list", "--json"]);
        for no_tool in NO_TOOLS {
            assert!(asked[0].iter().any(|a| a == no_tool), "{no_tool}");
        }
        assert_eq!(asked[1][..asked[0].len()], asked[0][..]);
        assert_eq!(asked[1][asked[0].len()..], ["-c", setting]);
    }

    #[test]
    fn nothing_is_added_when_no_mcp_server_is_enabled() {
        let plain = args(
            &CodexAdapter
                .build_command(&request(), Path::new("/w"))
                .unwrap(),
        );
        for list in ["[]", r#"[{"name":"off","enabled":false}]"#] {
            let (result, args, asked) = prepared(&[Some(list)]);
            result.unwrap();
            assert_eq!(args, plain);
            assert_eq!(asked.len(), 1);
        }
    }

    #[test]
    fn a_run_is_refused_unless_every_mcp_server_is_known_to_be_off() {
        let on = r#"[{"name":"x","enabled":true}]"#;
        for lists in [
            vec![None],
            vec![Some("not a list")],
            vec![Some(r#"[{"enabled":true}]"#)],
            vec![Some(r#"[{"name":"x"}]"#)],
            vec![Some(on), None],
            vec![Some(on), Some(on)],
        ] {
            let (result, _, _) = prepared(&lists);
            assert!(result.unwrap_err().contains("MCP"), "{lists:?}");
        }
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
}
