//! Checks a [`RunRequest`] before it is queued, so a bad request fails at once with a clear
//! message instead of failing inside a worker thread.

use std::{fs, path::Path};

use super::{is_executable_file, validate_env_var, AgentError, RunRequest};

/// The most standard input a run may be given (a diff and its context).
pub const MAX_STDIN_BYTES: usize = 2 * 1024 * 1024;
/// The longest instruction a run may be given.
pub const MAX_PROMPT_BYTES: usize = 32 * 1024;
/// The longest a run may be allowed to take.
pub const MAX_TIMEOUT_SECS: u32 = 1800;

const MAX_OPTION_LEN: usize = 100;

/// Whether `value` is acceptable as a model name or effort level.
///
/// These are passed to the agent as separate arguments and never through a shell, so this is
/// defense in depth. Real model names (`claude-opus-5-5`, `opus[1m]`, `gpt-5:high`,
/// `org/model`) all fit.
pub fn is_valid_model_or_effort(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_OPTION_LEN
        && value.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '[' | ']' | '/' | '-')
        })
}

fn check_binary(path: &str) -> Result<(), AgentError> {
    let not_usable = |why: &str| AgentError::BinaryNotUsable(why.to_owned());
    if !Path::new(path).is_absolute() {
        return Err(not_usable("the path is not absolute."));
    }
    let metadata = fs::metadata(path).map_err(|_| not_usable("the file does not exist."))?;
    if !metadata.is_file() {
        return Err(not_usable("it is not a file."));
    }
    // Asks the system, so a file that only another user may execute is refused too.
    if !is_executable_file(Path::new(path)) {
        return Err(not_usable("it is not executable."));
    }
    Ok(())
}

/// Checks everything about `request` that can be checked without running it.
pub fn validate_run_request(request: &RunRequest) -> Result<(), AgentError> {
    if let Some(model) = &request.model {
        if !is_valid_model_or_effort(model) {
            return Err(AgentError::InvalidOption("model"));
        }
    }
    if let Some(effort) = &request.effort {
        if !is_valid_model_or_effort(effort) {
            return Err(AgentError::InvalidOption("effort level"));
        }
    }
    if let Some(path) = &request.binary_path {
        check_binary(path)?;
    }
    if request.prompt.trim().is_empty() {
        return Err(AgentError::EmptyPrompt);
    }
    if request.prompt.len() > MAX_PROMPT_BYTES {
        return Err(AgentError::InputTooLarge {
            field: "prompt",
            max: MAX_PROMPT_BYTES,
        });
    }
    if request.stdin_text.len() > MAX_STDIN_BYTES {
        return Err(AgentError::InputTooLarge {
            field: "input",
            max: MAX_STDIN_BYTES,
        });
    }
    if request.timeout_secs == 0 || request.timeout_secs > MAX_TIMEOUT_SECS {
        return Err(AgentError::InvalidTimeout {
            max: MAX_TIMEOUT_SECS,
        });
    }
    match &request.work_dir {
        // Only a review may name a folder. Another run's files and settings are those of
        // the empty folder made for it.
        Some(dir)
            if !request.task.is_review()
                || !Path::new(dir).is_absolute()
                || !Path::new(dir).is_dir() =>
        {
            return Err(AgentError::InvalidWorkDir);
        }
        // A review reads code. Without a folder it would review nothing.
        None if request.task.is_review() => return Err(AgentError::InvalidWorkDir),
        _ => {}
    }
    for var in request.profile_env.iter().chain(&request.secret_env) {
        validate_env_var(var)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::{AgentAdapter, AgentTaskKind, EnvVar};
    use std::os::unix::fs::PermissionsExt;

    fn request() -> RunRequest {
        RunRequest {
            adapter: AgentAdapter::ClaudeCode,
            task: AgentTaskKind::CommitMessage,
            binary_path: None,
            model: None,
            effort: None,
            prompt: "Write a commit message.".into(),
            stdin_text: "diff --git a/x b/x".into(),
            profile_env: vec![],
            secret_env: vec![],
            timeout_secs: 90,
            work_dir: None,
        }
    }

    fn executable(dir: &tempfile::TempDir, name: &str, mode: u32) -> String {
        let path = dir.path().join(name);
        fs::write(&path, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn a_plain_request_is_valid() {
        assert_eq!(validate_run_request(&request()), Ok(()));
    }

    #[test]
    fn a_review_needs_an_existing_folder_to_read() {
        let dir = tempfile::tempdir().unwrap();
        for task in [AgentTaskKind::Review, AgentTaskKind::ReviewFollowUp] {
            let mut review = request();
            review.task = task;
            for bad in [None, Some("relative/folder"), Some("/nonexistent/folder")] {
                review.work_dir = bad.map(str::to_owned);
                assert_eq!(
                    validate_run_request(&review),
                    Err(AgentError::InvalidWorkDir),
                    "{bad:?}"
                );
            }
            review.work_dir = Some(dir.path().to_string_lossy().into_owned());
            assert_eq!(validate_run_request(&review), Ok(()));
        }
    }

    #[test]
    fn only_a_review_may_name_a_folder_to_run_in() {
        // A commit message run keeps its files in a folder of its own, and a project's own
        // agent settings in another folder could add tools to it.
        let dir = tempfile::tempdir().unwrap();
        let mut commit = request();
        commit.work_dir = Some(dir.path().to_string_lossy().into_owned());
        assert_eq!(
            validate_run_request(&commit),
            Err(AgentError::InvalidWorkDir)
        );
    }

    #[test]
    fn model_and_effort_accept_real_names() {
        for value in [
            "sonnet",
            "claude-opus-5-5",
            "opus[1m]",
            "gpt-5.1:high",
            "org/model_v2",
            "xhigh",
            &"a".repeat(100),
        ] {
            assert!(is_valid_model_or_effort(value), "{value}");
        }
    }

    #[test]
    fn model_and_effort_refuse_anything_odd() {
        for value in [
            "",
            " ",
            "a b",
            "a;b",
            "$(x)",
            "a`b`",
            "a\nb",
            "--flag value",
            "über",
            &"a".repeat(101),
        ] {
            assert!(!is_valid_model_or_effort(value), "{value:?}");
        }
        let mut bad_model = request();
        bad_model.model = Some("opus; rm -rf /".into());
        assert_eq!(
            validate_run_request(&bad_model),
            Err(AgentError::InvalidOption("model"))
        );
        let mut bad_effort = request();
        bad_effort.effort = Some(String::new());
        assert_eq!(
            validate_run_request(&bad_effort),
            Err(AgentError::InvalidOption("effort level"))
        );
        let mut good = request();
        good.model = Some("sonnet".into());
        good.effort = Some("high".into());
        assert_eq!(validate_run_request(&good), Ok(()));
    }

    #[test]
    fn the_program_must_be_an_absolute_path_to_an_executable_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut ok = request();
        ok.binary_path = Some(executable(&dir, "agent", 0o755));
        assert_eq!(validate_run_request(&ok), Ok(()));

        let mut not_executable = request();
        not_executable.binary_path = Some(executable(&dir, "plain", 0o644));
        assert!(matches!(
            validate_run_request(&not_executable),
            Err(AgentError::BinaryNotUsable(_))
        ));

        let mut relative = request();
        relative.binary_path = Some("claude".into());
        assert!(matches!(
            validate_run_request(&relative),
            Err(AgentError::BinaryNotUsable(_))
        ));

        let mut missing = request();
        missing.binary_path = Some(dir.path().join("nope").to_string_lossy().into_owned());
        assert!(matches!(
            validate_run_request(&missing),
            Err(AgentError::BinaryNotUsable(_))
        ));

        let mut directory = request();
        directory.binary_path = Some(dir.path().to_string_lossy().into_owned());
        assert!(matches!(
            validate_run_request(&directory),
            Err(AgentError::BinaryNotUsable(_))
        ));
    }

    #[test]
    fn a_file_only_another_user_may_execute_is_refused() {
        // Root may run any file that has an execute bit, so the check cannot tell here.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let mut other_only = request();
        other_only.binary_path = Some(executable(&dir, "others-only", 0o001));
        assert!(matches!(
            validate_run_request(&other_only),
            Err(AgentError::BinaryNotUsable(_))
        ));
        let mut owner_only = request();
        owner_only.binary_path = Some(executable(&dir, "owner-only", 0o700));
        assert_eq!(validate_run_request(&owner_only), Ok(()));
    }

    #[test]
    fn prompt_and_input_sizes_are_limited() {
        let mut empty = request();
        empty.prompt = "  \n".into();
        assert_eq!(validate_run_request(&empty), Err(AgentError::EmptyPrompt));

        let mut long_prompt = request();
        long_prompt.prompt = "x".repeat(MAX_PROMPT_BYTES + 1);
        assert_eq!(
            validate_run_request(&long_prompt),
            Err(AgentError::InputTooLarge {
                field: "prompt",
                max: MAX_PROMPT_BYTES
            })
        );

        let mut at_limit = request();
        at_limit.prompt = "x".repeat(MAX_PROMPT_BYTES);
        at_limit.stdin_text = "y".repeat(MAX_STDIN_BYTES);
        assert_eq!(validate_run_request(&at_limit), Ok(()));

        let mut long_input = request();
        long_input.stdin_text = "y".repeat(MAX_STDIN_BYTES + 1);
        assert_eq!(
            validate_run_request(&long_input),
            Err(AgentError::InputTooLarge {
                field: "input",
                max: MAX_STDIN_BYTES
            })
        );
    }

    #[test]
    fn the_timeout_must_be_positive_and_bounded() {
        for secs in [0, MAX_TIMEOUT_SECS + 1, u32::MAX] {
            let mut r = request();
            r.timeout_secs = secs;
            assert_eq!(
                validate_run_request(&r),
                Err(AgentError::InvalidTimeout {
                    max: MAX_TIMEOUT_SECS
                })
            );
        }
        for secs in [1, 90, MAX_TIMEOUT_SECS] {
            let mut r = request();
            r.timeout_secs = secs;
            assert_eq!(validate_run_request(&r), Ok(()));
        }
    }

    #[test]
    fn environment_variables_are_checked_and_errors_never_show_values() {
        let mut bad_secret = request();
        bad_secret.secret_env = vec![EnvVar {
            name: "GITHUB_TOKEN".into(),
            value: "ghp_supersecret".into(),
        }];
        let err = validate_run_request(&bad_secret).unwrap_err();
        assert_eq!(err, AgentError::EnvVarNotAllowed("GITHUB_TOKEN".into()));
        assert!(!err.to_string().contains("ghp_supersecret"));

        let mut bad_name = request();
        bad_name.profile_env = vec![EnvVar {
            name: "NOT VALID".into(),
            value: "v".into(),
        }];
        assert!(matches!(
            validate_run_request(&bad_name),
            Err(AgentError::InvalidEnvName(_))
        ));
    }

    #[test]
    fn validation_errors_become_user_facing_git_craft_errors() {
        let error: crate::GitCraftError = AgentError::EmptyPrompt.into();
        assert_eq!(error.to_string(), "The prompt is empty.");
    }
}
