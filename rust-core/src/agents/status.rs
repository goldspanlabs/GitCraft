//! Reading an agent's sign-in status from the output of its own status command, and checking
//! for a configured key or endpoint. GitCraft only asks the agent. It never looks inside the
//! agent's credential files or the Keychain.

use super::{AgentAdapter, AgentAuthState, EnvVar};

/// What a status command said.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusReading {
    pub state: AgentAuthState,
    /// For example "oauth_token via firstParty", as the agent reports it.
    pub detail: Option<String>,
}

impl StatusReading {
    fn cannot_tell() -> Self {
        Self {
            state: AgentAuthState::CannotTell,
            detail: None,
        }
    }
}

/// The arguments of the agent's own sign-in status command.
pub fn status_args(adapter: AgentAdapter) -> &'static [&'static str] {
    match adapter {
        AgentAdapter::ClaudeCode => &["auth", "status"],
        AgentAdapter::Codex => &["login", "status"],
    }
}

/// Variables that point an agent at a key or a custom endpoint. If the selected profile sets
/// one, the agent does not need a sign-in, so its status command says nothing useful. Only
/// names documented by the vendors are listed.
pub fn profile_markers(adapter: AgentAdapter) -> &'static [&'static str] {
    match adapter {
        AgentAdapter::ClaudeCode => &[
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_AUTH_TOKEN",
            "ANTHROPIC_BASE_URL",
        ],
        // `codex exec` reads CODEX_API_KEY. It does not read OPENAI_API_KEY unless the user's
        // own configuration names it for a provider (see `maybe_markers`).
        AgentAdapter::Codex => &["CODEX_API_KEY"],
    }
}

/// Variables that may or may not give the agent a key, depending on its own configuration.
/// They do not replace the sign-in check, but "signed out" is not certain when one is set.
pub fn maybe_markers(adapter: AgentAdapter) -> &'static [&'static str] {
    match adapter {
        AgentAdapter::ClaudeCode => &[],
        AgentAdapter::Codex => &["OPENAI_API_KEY"],
    }
}

/// The names of the profile's variables among `names` that are set to something.
///
/// This follows how the child environment is built: a later entry replaces an earlier one with
/// the same name, and secrets replace profile entries. So a variable counts when a secret has
/// its name, or when the **last** profile entry with its name has a value. Secrets are passed
/// by name only, since their values live in the Keychain and are not needed here.
pub fn configured_markers(
    adapter: AgentAdapter,
    profile_env: &[EnvVar],
    secret_names: &[String],
) -> Vec<String> {
    set_among(profile_markers(adapter), profile_env, secret_names)
}

/// Which of `names` the profile or its secrets set to something.
pub fn set_among(names: &[&str], profile_env: &[EnvVar], secret_names: &[String]) -> Vec<String> {
    names
        .iter()
        .filter(|marker| {
            secret_names.iter().any(|name| name == *marker)
                || profile_env
                    .iter()
                    .rev()
                    .find(|var| var.name == **marker)
                    .is_some_and(|var| !var.value.trim().is_empty())
        })
        .map(|marker| (*marker).to_owned())
        .collect()
}
/// Reads `claude auth status`. Its output is JSON with a `loggedIn` flag, and it exits 0 when
/// signed in and 1 when not. The flag decides. Output that is not JSON, or has no flag, is
/// not guessed at, whatever the exit code.
pub fn parse_claude_status(stdout: &str) -> StatusReading {
    let Some(value) = parse_json_object(stdout) else {
        return StatusReading::cannot_tell();
    };
    let Some(logged_in) = value.get("loggedIn").and_then(serde_json::Value::as_bool) else {
        return StatusReading::cannot_tell();
    };
    if !logged_in {
        return StatusReading {
            state: AgentAuthState::SignedOut,
            detail: None,
        };
    }
    let text = |key: &str| {
        value
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    let detail = match (text("authMethod"), text("apiProvider")) {
        (Some(method), Some(provider)) => Some(format!("{method} via {provider}")),
        (Some(only), None) | (None, Some(only)) => Some(only),
        (None, None) => None,
    };
    StatusReading {
        state: AgentAuthState::Ready,
        detail,
    }
}

/// Parses a JSON object that may have other lines (such as warnings) around it.
pub(crate) fn parse_json_object(text: &str) -> Option<serde_json::Value> {
    let trimmed = text.trim();
    let candidate = match (trimmed.find('{'), trimmed.rfind('}')) {
        (Some(start), Some(end)) if start < end => &trimmed[start..=end],
        _ => return None,
    };
    serde_json::from_str::<serde_json::Value>(candidate)
        .ok()
        .filter(serde_json::Value::is_object)
}

/// Reads `codex login status`. It exits 0 and says how it is signed in, or exits 1 and says
/// "Not logged in". Both are printed to standard error. Any other failure (such as a
/// configuration it cannot load) is not a sign-out.
pub fn parse_codex_status(exit_code: Option<i32>, output: &str) -> StatusReading {
    let lines = || {
        output
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
    };
    let shortened = |line: &str| line.chars().take(100).collect::<String>();
    match exit_code {
        Some(0) => StatusReading {
            state: AgentAuthState::Ready,
            // Warnings may be printed first.
            detail: lines()
                .find(|line| line.starts_with("Logged in"))
                .or_else(|| lines().next())
                .map(shortened),
        },
        Some(_) if lines().any(|line| line.contains("Not logged in")) => StatusReading {
            state: AgentAuthState::SignedOut,
            detail: None,
        },
        Some(_) => StatusReading {
            state: AgentAuthState::CannotTell,
            detail: lines().next_back().map(shortened),
        },
        None => StatusReading::cannot_tell(),
    }
}

/// Reads the output of the adapter's status command.
pub fn parse_status(adapter: AgentAdapter, exit_code: Option<i32>, stdout: &str) -> StatusReading {
    match adapter {
        AgentAdapter::ClaudeCode => parse_claude_status(stdout),
        AgentAdapter::Codex => parse_codex_status(exit_code, stdout),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn var(name: &str, value: &str) -> EnvVar {
        EnvVar {
            name: name.into(),
            value: value.into(),
        }
    }

    // The shape `claude auth status` printed when checked on a signed-in machine (2.1.332).
    const CLAUDE_SIGNED_IN: &str = r#"{
  "loggedIn": true,
  "authMethod": "oauth_token",
  "apiProvider": "firstParty",
  "analyticsDisabled": false,
  "projectsDirectory": "/home/someone/.claude/projects",
  "configDirectory": "/home/someone/.claude",
  "loginExpiresAt": null,
  "consoleProfileSignInOffered": true
}"#;

    #[test]
    fn claude_signed_in_reports_the_method_and_provider() {
        assert_eq!(
            parse_claude_status(CLAUDE_SIGNED_IN),
            StatusReading {
                state: AgentAuthState::Ready,
                detail: Some("oauth_token via firstParty".into()),
            }
        );
    }

    #[test]
    fn claude_detail_uses_whatever_the_agent_reports() {
        let only_method = r#"{"loggedIn": true, "authMethod": "claude.ai"}"#;
        assert_eq!(
            parse_claude_status(only_method).detail.as_deref(),
            Some("claude.ai")
        );
        let only_provider = r#"{"loggedIn": true, "apiProvider": "bedrock"}"#;
        assert_eq!(
            parse_claude_status(only_provider).detail.as_deref(),
            Some("bedrock")
        );
        let neither = r#"{"loggedIn": true, "authMethod": " "}"#;
        assert_eq!(parse_claude_status(neither).detail, None);
    }

    #[test]
    fn claude_signed_out_is_signed_out() {
        for output in [
            r#"{"loggedIn": false}"#,
            r#"{"loggedIn": false, "authMethod": "none", "apiProvider": "firstParty"}"#,
        ] {
            let reading = parse_claude_status(output);
            assert_eq!(reading.state, AgentAuthState::SignedOut, "{output}");
            assert_eq!(reading.detail, None);
        }
    }

    #[test]
    fn claude_output_with_lines_around_the_json_is_still_read() {
        let noisy = format!("Update available: 2.2.0\n{CLAUDE_SIGNED_IN}\n");
        assert_eq!(parse_claude_status(&noisy).state, AgentAuthState::Ready);
    }

    #[test]
    fn claude_output_that_cannot_be_read_is_not_guessed_at() {
        for output in [
            "",
            "Not logged in. Run claude auth login.",
            "{ not json }",
            "[1, 2, 3]",
            r#"{"authMethod": "oauth_token"}"#,
            r#"{"loggedIn": "yes"}"#,
            "}{",
        ] {
            assert_eq!(
                parse_claude_status(output),
                StatusReading::cannot_tell(),
                "{output:?}"
            );
        }
    }

    #[test]
    fn codex_status_follows_the_exit_code() {
        let ready = parse_codex_status(Some(0), "\nLogged in using ChatGPT\nmore\n");
        assert_eq!(ready.state, AgentAuthState::Ready);
        assert_eq!(ready.detail.as_deref(), Some("Logged in using ChatGPT"));
        assert_eq!(parse_codex_status(Some(0), "").detail, None);
        for code in [1, 2, 127] {
            assert_eq!(
                parse_codex_status(Some(code), "Not logged in").state,
                AgentAuthState::SignedOut
            );
        }
        assert_eq!(
            parse_codex_status(None, "").state,
            AgentAuthState::CannotTell
        );
        let long = "x".repeat(300);
        assert_eq!(
            parse_codex_status(Some(0), &long).detail.unwrap().len(),
            100
        );
    }

    #[test]
    fn captured_status_outputs_are_read() {
        let claude = |text| parse_claude_status(text);
        let signed_in = claude(include_str!(
            "../../tests/fixtures/agents/claude-status-signed-in.json"
        ));
        assert_eq!(signed_in.state, AgentAuthState::Ready);
        assert_eq!(
            signed_in.detail.as_deref(),
            Some("claude.ai via firstParty")
        );
        let signed_out = claude(include_str!(
            "../../tests/fixtures/agents/claude-status-signed-out.json"
        ));
        assert_eq!(signed_out.state, AgentAuthState::SignedOut);
        let key = claude(include_str!(
            "../../tests/fixtures/agents/claude-status-api-key.json"
        ));
        assert_eq!(key.detail.as_deref(), Some("api_key via firstParty"));

        let codex_in = parse_codex_status(
            Some(0),
            include_str!("../../tests/fixtures/agents/codex-status-signed-in.stderr"),
        );
        assert_eq!(codex_in.state, AgentAuthState::Ready);
        assert_eq!(codex_in.detail.as_deref(), Some("Logged in using ChatGPT"));
        let codex_out = parse_codex_status(
            Some(1),
            include_str!("../../tests/fixtures/agents/codex-status-signed-out.stderr"),
        );
        assert_eq!(codex_out.state, AgentAuthState::SignedOut);
    }

    #[test]
    fn a_codex_warning_does_not_hide_the_sign_in_line_and_other_errors_are_not_signed_out() {
        let warned = "WARNING: proceeding, even though we could not create PATH aliases\nLogged in using ChatGPT\n";
        assert_eq!(
            parse_codex_status(Some(0), warned).detail.as_deref(),
            Some("Logged in using ChatGPT")
        );
        let broken =
            "Error loading configuration: CODEX_HOME points to a folder that does not exist";
        let reading = parse_codex_status(Some(1), broken);
        assert_eq!(reading.state, AgentAuthState::CannotTell);
        assert_eq!(reading.detail.as_deref(), Some(broken));
    }

    #[test]
    fn each_adapter_has_its_own_status_command() {
        assert_eq!(status_args(AgentAdapter::ClaudeCode), ["auth", "status"]);
        assert_eq!(status_args(AgentAdapter::Codex), ["login", "status"]);
        assert_eq!(
            parse_status(AgentAdapter::ClaudeCode, Some(1), CLAUDE_SIGNED_IN).state,
            AgentAuthState::Ready,
            "Claude's answer is the JSON flag, not the exit code"
        );
        assert_eq!(
            parse_status(AgentAdapter::Codex, Some(0), "ok").state,
            AgentAuthState::Ready
        );
    }

    #[test]
    fn the_last_entry_for_a_name_decides_as_it_does_in_the_environment() {
        let cleared = [
            var("ANTHROPIC_API_KEY", "old-key"),
            var("ANTHROPIC_API_KEY", ""),
        ];
        assert!(configured_markers(AgentAdapter::ClaudeCode, &cleared, &[]).is_empty());

        let set_later = [
            var("ANTHROPIC_API_KEY", ""),
            var("ANTHROPIC_API_KEY", "new-key"),
        ];
        assert_eq!(
            configured_markers(AgentAdapter::ClaudeCode, &set_later, &[]),
            ["ANTHROPIC_API_KEY"]
        );

        // A secret replaces a profile entry of the same name, even an empty one.
        let secret = ["ANTHROPIC_API_KEY".to_owned()];
        assert_eq!(
            configured_markers(AgentAdapter::ClaudeCode, &cleared, &secret),
            ["ANTHROPIC_API_KEY"]
        );
    }

    #[test]
    fn a_key_or_endpoint_in_the_profile_counts_only_when_it_is_set() {
        let profile = [
            var("ANTHROPIC_BASE_URL", "https://gateway.example"),
            var("ANTHROPIC_AUTH_TOKEN", "  "),
            var("AWS_REGION", "us-east-1"),
        ];
        let secrets = vec!["ANTHROPIC_API_KEY".to_owned(), "SOMETHING_ELSE".to_owned()];
        assert_eq!(
            configured_markers(AgentAdapter::ClaudeCode, &profile, &secrets),
            ["ANTHROPIC_API_KEY", "ANTHROPIC_BASE_URL"]
        );
        assert!(configured_markers(AgentAdapter::ClaudeCode, &[], &[]).is_empty());
        // Another agent's variables do not count for this one.
        assert!(configured_markers(AgentAdapter::Codex, &profile, &secrets).is_empty());
        assert_eq!(
            configured_markers(AgentAdapter::Codex, &[var("CODEX_API_KEY", "x")], &[]),
            ["CODEX_API_KEY"]
        );
        // `codex exec` does not read OPENAI_API_KEY by itself.
        assert!(
            configured_markers(AgentAdapter::Codex, &[var("OPENAI_API_KEY", "x")], &[]).is_empty()
        );
    }
}
