//! Codex CLI, run as `codex exec` with its last message written to a file.
//!
//! Written from OpenAI's documentation only, and **not** checked against the real program.
//! These are unverified: whether `codex exec` runs outside a Git repository only with
//! `--skip-git-repo-check`, whether `-` reads the prompt from standard input, whether
//! `-c model_reasoning_effort=...` works on `exec`, and the shape of the JSON events. The
//! answer is read from the file given to `-o`, which does not depend on the event format.

use std::{ffi::OsString, path::Path};

use super::{CommandSpec, Finished};
use crate::agents::{adapters::Adapter, tasks::output_schema, RunRequest};

const SCHEMA_FILE: &str = "schema.json";
const RESULT_FILE: &str = "result.json";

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
        ]
        .map(OsString::from)
        .to_vec();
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
            Some(text) if !text.trim().is_empty() => Ok(Finished {
                result_text: text.trim().to_owned(),
                ..Finished::default()
            }),
            _ => {
                Err(error_from_events(stdout).unwrap_or_else(|| "Codex gave no answer.".to_owned()))
            }
        }
    }
}

/// The message of the last error event in Codex's JSON lines, if there is one. The event
/// format is not checked, so this looks for any object with an error type and a message.
fn error_from_events(stdout: &str) -> Option<String> {
    stdout
        .lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line.trim()).ok())
        .find_map(|event| {
            let kind = event.get("type")?.as_str()?;
            if !(kind == "error" || kind.ends_with(".failed")) {
                return None;
            }
            let message = event
                .get("message")
                .or_else(|| event.get("error").and_then(|e| e.get("message")))?
                .as_str()?
                .trim();
            (!message.is_empty()).then(|| message.to_owned())
        })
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
        assert_eq!(
            args(&spec),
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
                "-"
            ]
        );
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

    #[test]
    fn the_adapter_is_found_for_codex_through_the_registry() {
        use crate::agents::adapters::{AdapterRegistry, BuiltinAdapters};
        assert!(BuiltinAdapters.get(AgentAdapter::Codex).is_some());
    }
}
