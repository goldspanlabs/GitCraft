//! Looks at one agent: is it installed, what version, can it be used without signing in.

use std::path::Path;

use super::{
    discovery::{find_binary, read_version, DiscoveryEnv, FindOutcome},
    models::list_codex_models,
    quick::run_quick,
    status::{configured_markers, maybe_markers, parse_status, set_among, status_args},
    AgentAdapter, AgentAuthState, AgentListedModel, AgentProbe, ChildEnv, EnvVar, Redactor,
};

/// Probes `adapter` on this machine.
///
/// `secret_names` are the names of secrets saved for the selected profile. Only the names are
/// needed, to tell that a key is configured. Their values stay in the Keychain.
///
/// This never fails. A problem is reported in the result, so the Agents pane can show it.
/// "Not installed" is a result with no path and no problem.
pub fn probe_agent(
    adapter: AgentAdapter,
    custom_path: Option<&str>,
    profile_env: &[EnvVar],
    secret_names: &[String],
    env: &DiscoveryEnv,
) -> AgentProbe {
    let mut probe = AgentProbe {
        adapter,
        binary_path: None,
        found_via: None,
        version: None,
        auth: None,
        auth_detail: None,
        problem: None,
        models: Vec::new(),
    };

    let found = match find_binary(adapter, custom_path, env) {
        FindOutcome::Found(found) => found,
        FindOutcome::NotFound => return probe,
        FindOutcome::BadCustomPath(message) => {
            probe.problem = Some(message);
            return probe;
        }
    };
    probe.binary_path = Some(found.path.to_string_lossy().into_owned());
    probe.found_via = Some(found.via);

    // What the agent prints is shown in the Agents pane, so credential-looking profile values
    // are removed from it. Secret values are not given to a probe and never reach the agent.
    let redactor = Redactor::new(profile_env, &[]);
    let child_env = match env.child_env_for(adapter, profile_env, &found.path) {
        Ok(child_env) => child_env,
        Err(err) => {
            probe.problem = Some(redactor.redact(&err.to_string()));
            return probe;
        }
    };
    // The checks run in an empty folder, so nothing in a repository can affect them.
    let cwd = match tempfile::tempdir() {
        Ok(cwd) => cwd,
        Err(err) => {
            probe.problem = Some(format!("Could not make a temporary folder: {err}"));
            return probe;
        }
    };

    match read_version(
        &found.path,
        &child_env,
        cwd.path(),
        env.version_timeout,
        &redactor,
    ) {
        Ok(version) => probe.version = Some(version),
        Err(message) => {
            probe.problem = Some(redactor.redact(&message));
            return probe;
        }
    }

    let markers = configured_markers(adapter, profile_env, secret_names);
    if !markers.is_empty() {
        probe.auth = Some(AgentAuthState::ConfiguredByProfile);
        probe.auth_detail = Some(markers.join(", "));
        probe.models = models_of(adapter, &found.path, &child_env, cwd.path(), env);
        return probe;
    }

    match run_quick(
        &found.path,
        status_args(adapter),
        &child_env,
        cwd.path(),
        env.status_timeout,
    ) {
        Ok(output) if output.truncated => {
            probe.auth = Some(AgentAuthState::CannotTell);
            probe.problem = Some("The sign-in status output was too long to read.".to_owned());
        }
        Ok(output) => {
            // Some agents print their answer to standard error, so it is read when there is
            // nothing on standard output. Removed before parsing, so a shortened detail cannot
            // keep the start of a secret.
            let text = if output.stdout.trim().is_empty() {
                &output.stderr
            } else {
                &output.stdout
            };
            let text = redactor.redact(text);
            let mut reading = parse_status(adapter, output.code(), &text);
            let maybe = set_among(maybe_markers(adapter), profile_env, secret_names);
            if reading.state == AgentAuthState::SignedOut && !maybe.is_empty() {
                reading.state = AgentAuthState::CannotTell;
                reading.detail = Some(maybe.join(", "));
            }
            probe.auth = Some(reading.state);
            // Removed again from the decoded text: JSON can write a character in several ways
            // (`\"` or `\u0022`), so a secret can reappear once the output is decoded.
            probe.auth_detail = reading.detail.map(|detail| redactor.redact(&detail));
        }
        Err(err) => {
            probe.auth = Some(AgentAuthState::CannotTell);
            probe.problem = Some(redactor.redact(&format!("Checking the sign-in status {err}.")));
        }
    }
    if probe.auth != Some(AgentAuthState::SignedOut) {
        probe.models = models_of(adapter, &found.path, &child_env, cwd.path(), env);
    }
    probe
}

/// The models to offer, asked of the programs that have to be asked.
fn models_of(
    adapter: AgentAdapter,
    program: &Path,
    child_env: &ChildEnv,
    cwd: &Path,
    env: &DiscoveryEnv,
) -> Vec<AgentListedModel> {
    match adapter {
        AgentAdapter::ClaudeCode => Vec::new(),
        AgentAdapter::Codex => list_codex_models(program, child_env, cwd, env.status_timeout),
    }
}

#[cfg(test)]
mod tests {
    use super::super::quick::test_support::write_script;
    use super::*;
    use crate::agents::AgentFoundVia;
    use std::{ffi::OsString, fs, time::Duration};

    fn var(name: &str, value: &str) -> EnvVar {
        EnvVar {
            name: name.into(),
            value: value.into(),
        }
    }

    fn machine(root: &Path) -> DiscoveryEnv {
        let home = root.join("home");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(root.join("bin")).unwrap();
        DiscoveryEnv {
            search_path: std::env::join_paths([root.join("bin"), "/usr/bin".into(), "/bin".into()])
                .unwrap(),
            path: std::env::join_paths([root.join("bin"), "/usr/bin".into(), "/bin".into()])
                .unwrap(),
            home: Some(home.clone()),
            shell: None,
            system_dirs: vec![],
            app_env: vec![
                (OsString::from("HOME"), home.into_os_string()),
                (
                    OsString::from("GITHUB_TOKEN"),
                    OsString::from("ghp_from_the_app"),
                ),
            ],
            shell_timeout: Duration::from_secs(2),
            version_timeout: Duration::from_secs(5),
            status_timeout: Duration::from_secs(5),
        }
    }

    /// A fake `claude` that answers `--version` and `auth status`.
    fn fake_claude(root: &Path, status_json: &str, status_exit: i32) -> std::path::PathBuf {
        write_script(
            &root.join("bin"),
            "claude",
            &format!(
                "case \"$1\" in\n  --version) echo '2.1.332 (Claude Code)' ;;\n  auth) touch \"{}\"; echo '{}'; exit {} ;;\nesac",
                root.join("status-ran").display(),
                status_json,
                status_exit
            ),
        )
    }

    #[test]
    fn a_signed_in_agent_is_ready_with_its_path_and_version() {
        let root = tempfile::tempdir().unwrap();
        let program = fake_claude(
            root.path(),
            r#"{"loggedIn": true, "authMethod": "claude.ai"}"#,
            0,
        );
        let probe = probe_agent(
            AgentAdapter::ClaudeCode,
            None,
            &[],
            &[],
            &machine(root.path()),
        );
        assert_eq!(
            probe,
            AgentProbe {
                adapter: AgentAdapter::ClaudeCode,
                binary_path: Some(program.to_string_lossy().into_owned()),
                found_via: Some(AgentFoundVia::Path),
                version: Some("2.1.332 (Claude Code)".into()),
                auth: Some(AgentAuthState::Ready),
                auth_detail: Some("claude.ai".into()),
                problem: None,
                models: vec![],
            }
        );
    }

    #[test]
    fn a_signed_out_agent_is_reported_as_signed_out() {
        let root = tempfile::tempdir().unwrap();
        fake_claude(root.path(), r#"{"loggedIn": false}"#, 1);
        let probe = probe_agent(
            AgentAdapter::ClaudeCode,
            None,
            &[],
            &[],
            &machine(root.path()),
        );
        assert_eq!(probe.auth, Some(AgentAuthState::SignedOut));
        assert_eq!(probe.problem, None);
        assert!(probe.version.is_some());
    }

    #[test]
    fn an_agent_that_is_not_installed_has_nothing_filled_in() {
        let root = tempfile::tempdir().unwrap();
        let probe = probe_agent(AgentAdapter::Codex, None, &[], &[], &machine(root.path()));
        assert_eq!(
            probe,
            AgentProbe {
                adapter: AgentAdapter::Codex,
                binary_path: None,
                found_via: None,
                version: None,
                auth: None,
                auth_detail: None,
                problem: None,
                models: vec![],
            }
        );
    }

    #[test]
    fn a_bad_chosen_path_is_a_problem_not_a_missing_agent() {
        let root = tempfile::tempdir().unwrap();
        fake_claude(root.path(), r#"{"loggedIn": true}"#, 0);
        let probe = probe_agent(
            AgentAdapter::ClaudeCode,
            Some("/no/such/claude"),
            &[],
            &[],
            &machine(root.path()),
        );
        assert_eq!(probe.binary_path, None);
        assert!(probe.problem.unwrap().contains("/no/such/claude"));
    }

    #[test]
    fn a_configured_endpoint_or_key_skips_the_sign_in_check() {
        let root = tempfile::tempdir().unwrap();
        fake_claude(root.path(), r#"{"loggedIn": false}"#, 1);
        let env = machine(root.path());

        let by_endpoint = probe_agent(
            AgentAdapter::ClaudeCode,
            None,
            &[var("ANTHROPIC_BASE_URL", "https://gateway.example")],
            &[],
            &env,
        );
        assert_eq!(by_endpoint.auth, Some(AgentAuthState::ConfiguredByProfile));
        assert_eq!(
            by_endpoint.auth_detail.as_deref(),
            Some("ANTHROPIC_BASE_URL")
        );

        let by_secret = probe_agent(
            AgentAdapter::ClaudeCode,
            None,
            &[],
            &["ANTHROPIC_API_KEY".to_owned()],
            &env,
        );
        assert_eq!(by_secret.auth, Some(AgentAuthState::ConfiguredByProfile));

        // The status command was never run for either.
        assert!(!root.path().join("status-ran").exists());

        // An empty value is not a configuration, so the real check runs.
        let empty = probe_agent(
            AgentAdapter::ClaudeCode,
            None,
            &[var("ANTHROPIC_BASE_URL", " ")],
            &[],
            &env,
        );
        assert_eq!(empty.auth, Some(AgentAuthState::SignedOut));
        assert!(root.path().join("status-ran").exists());
    }

    #[test]
    fn an_invalid_profile_is_reported_as_a_problem_naming_the_variable() {
        let root = tempfile::tempdir().unwrap();
        fake_claude(root.path(), r#"{"loggedIn": true}"#, 0);
        let probe = probe_agent(
            AgentAdapter::ClaudeCode,
            None,
            &[var("GITHUB_TOKEN", "ghp_secret_value")],
            &[],
            &machine(root.path()),
        );
        let problem = probe.problem.unwrap();
        assert!(problem.contains("GITHUB_TOKEN"));
        assert!(!problem.contains("ghp_secret_value"));
        assert_eq!(probe.auth, None);
        assert!(probe.binary_path.is_some());
    }

    #[test]
    fn a_program_that_will_not_report_a_version_is_a_problem() {
        let root = tempfile::tempdir().unwrap();
        write_script(&root.path().join("bin"), "claude", "exit 1");
        let probe = probe_agent(
            AgentAdapter::ClaudeCode,
            None,
            &[],
            &[],
            &machine(root.path()),
        );
        assert!(probe.binary_path.is_some());
        assert_eq!(probe.version, None);
        assert_eq!(probe.auth, None);
        assert!(probe.problem.is_some());
    }

    #[test]
    fn a_status_command_that_hangs_leaves_the_state_unknown() {
        let root = tempfile::tempdir().unwrap();
        write_script(
            &root.path().join("bin"),
            "claude",
            "case \"$1\" in --version) echo 1.0 ;; *) sleep 30 ;; esac",
        );
        let mut env = machine(root.path());
        env.status_timeout = Duration::from_millis(300);
        let probe = probe_agent(AgentAdapter::ClaudeCode, None, &[], &[], &env);
        assert_eq!(probe.version.as_deref(), Some("1.0"));
        assert_eq!(probe.auth, Some(AgentAuthState::CannotTell));
        assert!(probe.problem.unwrap().contains("did not finish in time"));
    }

    #[test]
    fn the_agent_is_asked_with_a_clean_environment_in_an_empty_folder() {
        let root = tempfile::tempdir().unwrap();
        let dump = root.path().join("dump");
        write_script(
            &root.path().join("bin"),
            "codex",
            &format!(
                "case \"$1\" in --version) echo 'codex 1.0' ;; *) env > \"{0}\"; pwd -P >> \"{0}\"; echo 'Logged in' ;; esac",
                dump.display()
            ),
        );
        let probe = probe_agent(AgentAdapter::Codex, None, &[], &[], &machine(root.path()));
        assert_eq!(probe.auth, Some(AgentAuthState::Ready));
        assert_eq!(probe.auth_detail.as_deref(), Some("Logged in"));
        let printed = fs::read_to_string(&dump).unwrap();
        assert!(printed.contains("HOME="));
        assert!(!printed.contains("GITHUB_TOKEN"), "the app's token leaked");
        let last = printed.lines().last().unwrap();
        assert!(
            !Path::new(last).starts_with(root.path()),
            "ran inside the machine folder instead of an empty one: {last}"
        );
    }

    #[test]
    fn a_tool_installed_with_a_version_manager_finds_its_runtime_beside_it() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let node_bin = home.join(".nvm/versions/node/v22.1.0/bin");
        // An npm-installed `claude` starts `node` by name, and `node` is only in the folder
        // beside it, which is not on the app's PATH. This fake `claude` only checks that a
        // runtime beside it can be found by name, the way `/usr/bin/env node` finds `node`. The
        // runtime has a name no real machine has, so a `node` installed on the system cannot
        // make the test pass by accident. It is never started, so nothing depends on a freshly written file being free to execute (that can
        // fail with "Text file busy" when other tests start processes at the same time).
        write_script(&node_bin, "gitcraft-test-runtime", "true");
        write_script(
            &node_bin,
            "claude",
            "command -v gitcraft-test-runtime > /dev/null && echo node-ran",
        );
        let probe = probe_agent(
            AgentAdapter::ClaudeCode,
            None,
            &[],
            &[],
            &machine(root.path()),
        );
        assert_eq!(probe.found_via, Some(AgentFoundVia::KnownLocation));
        assert_eq!(probe.version.as_deref(), Some("node-ran"), "{probe:?}");
        assert_eq!(probe.problem, None);
    }

    #[test]
    fn a_path_set_in_the_profile_still_replaces_the_programs_folder() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let node_bin = home.join(".nvm/versions/node/v22.1.0/bin");
        write_script(&node_bin, "gitcraft-test-runtime", "true");
        write_script(
            &node_bin,
            "claude",
            "command -v gitcraft-test-runtime > /dev/null && echo node-ran",
        );
        let probe = probe_agent(
            AgentAdapter::ClaudeCode,
            None,
            &[var("PATH", "/usr/bin:/bin")],
            &[],
            &machine(root.path()),
        );
        assert_eq!(probe.version, None);
        assert!(probe.problem.is_some());
    }

    #[test]
    fn credential_looking_profile_values_are_removed_from_what_the_agent_prints() {
        let root = tempfile::tempdir().unwrap();
        write_script(
            &root.path().join("bin"),
            "claude",
            "case \"$1\" in --version) echo 'claude 1.0 using tok-abcdef-123456' ;; *) echo '{\"loggedIn\": true, \"authMethod\": \"tok-abcdef-123456\"}' ;; esac",
        );
        // A name that is not a key or endpoint marker, so the status command runs too.
        let profile = [var("PROXY_AUTH_TOKEN", "tok-abcdef-123456")];
        let probe = probe_agent(
            AgentAdapter::ClaudeCode,
            None,
            &profile,
            &[],
            &machine(root.path()),
        );
        assert_eq!(probe.version.as_deref(), Some("claude 1.0 using ***"));
        assert_eq!(probe.auth, Some(AgentAuthState::Ready));
        assert_eq!(probe.auth_detail.as_deref(), Some("***"));
    }

    #[test]
    fn a_secret_is_removed_before_the_version_is_shortened() {
        let root = tempfile::tempdir().unwrap();
        let secret = "s3cr3t-value-that-is-long-enough";
        // The secret starts just before the 200-character limit, so cutting first would leave
        // its beginning behind.
        let line = format!("{}{secret}", "v".repeat(190));
        write_script(
            &root.path().join("bin"),
            "claude",
            &format!("case \"$1\" in --version) echo '{line}' ;; *) echo '{{}}' ;; esac"),
        );
        let profile = [var("PROXY_AUTH_TOKEN", secret)];
        let probe = probe_agent(
            AgentAdapter::ClaudeCode,
            None,
            &profile,
            &[],
            &machine(root.path()),
        );
        let version = probe.version.unwrap();
        assert_eq!(version, format!("{}***", "v".repeat(190)));
        assert!(!version.contains("s3cr3t"));
    }

    #[test]
    fn a_secret_that_appears_only_after_the_status_is_decoded_is_still_removed() {
        let root = tempfile::tempdir().unwrap();
        // The agent writes the quote in the secret as \u0022, which no literal match on the raw
        // text can see. Decoding the JSON turns it back into the secret.
        let status = r#"{"loggedIn": true, "authMethod": "ab\u0022cd-123456"}"#;
        write_script(
            &root.path().join("bin"),
            "claude",
            &format!("case \"$1\" in --version) echo 1.0 ;; *) printf '%s\\n' '{status}' ;; esac"),
        );
        let profile = [var("PROXY_AUTH_TOKEN", "ab\"cd-123456")];
        let probe = probe_agent(
            AgentAdapter::ClaudeCode,
            None,
            &profile,
            &[],
            &machine(root.path()),
        );
        assert_eq!(probe.auth, Some(AgentAuthState::Ready));
        assert_eq!(probe.auth_detail.as_deref(), Some("***"));
    }

    #[test]
    fn a_secret_written_with_json_escapes_is_removed_from_the_status() {
        let root = tempfile::tempdir().unwrap();
        let status = r#"{"loggedIn": true, "authMethod": "ab\"cd\\ef-12345"}"#;
        write_script(
            &root.path().join("bin"),
            "claude",
            &format!("case \"$1\" in --version) echo 1.0 ;; *) printf '%s\\n' '{status}' ;; esac"),
        );
        let profile = [var("PROXY_AUTH_TOKEN", r#"ab"cd\ef-12345"#)];
        let probe = probe_agent(
            AgentAdapter::ClaudeCode,
            None,
            &profile,
            &[],
            &machine(root.path()),
        );
        assert_eq!(probe.auth, Some(AgentAuthState::Ready));
        assert_eq!(probe.auth_detail.as_deref(), Some("***"));
    }

    #[test]
    fn output_cut_off_at_the_limit_is_not_used_so_half_a_secret_cannot_show() {
        let root = tempfile::tempdir().unwrap();
        // Just under the 64 KiB limit of blank lines, then the secret, which the limit splits.
        write_script(
            &root.path().join("bin"),
            "claude",
            "case \"$1\" in --version) head -c 65530 /dev/zero | tr '\\0' '\\n'; echo secretvalue ;; *) exit 0 ;; esac",
        );
        let profile = [var("PROXY_AUTH_TOKEN", "secretvalue")];
        let probe = probe_agent(
            AgentAdapter::ClaudeCode,
            None,
            &profile,
            &[],
            &machine(root.path()),
        );
        assert_eq!(probe.version, None);
        let problem = probe.problem.unwrap();
        assert!(problem.contains("too much output"), "{problem}");
        assert!(!problem.contains("secret"), "{problem}");
    }

    #[test]
    fn a_status_that_is_too_long_to_read_leaves_the_state_unknown() {
        let root = tempfile::tempdir().unwrap();
        write_script(
            &root.path().join("bin"),
            "claude",
            "case \"$1\" in --version) echo 1.0 ;; *) head -c 100000 /dev/zero | tr '\\0' x ;; esac",
        );
        let probe = probe_agent(
            AgentAdapter::ClaudeCode,
            None,
            &[],
            &[],
            &machine(root.path()),
        );
        assert_eq!(probe.version.as_deref(), Some("1.0"));
        assert_eq!(probe.auth, Some(AgentAuthState::CannotTell));
        assert!(probe.problem.unwrap().contains("too long"));
    }

    #[test]
    fn debug_output_of_the_machine_description_never_shows_the_apps_environment() {
        let root = tempfile::tempdir().unwrap();
        let printed = format!("{:?}", machine(root.path()));
        assert!(printed.contains("GITHUB_TOKEN"));
        assert!(!printed.contains("ghp_from_the_app"), "{printed}");
    }

    #[test]
    fn an_answer_printed_to_standard_error_is_read_when_standard_output_is_empty() {
        let root = tempfile::tempdir().unwrap();
        write_script(
            &root.path().join("bin"),
            "codex",
            "case \"$1\" in --version) echo 'codex-cli 0.1' ;; *) echo 'Logged in using ChatGPT' >&2 ;; esac",
        );
        let probe = probe_agent(AgentAdapter::Codex, None, &[], &[], &machine(root.path()));
        assert_eq!(probe.auth, Some(AgentAuthState::Ready));
        assert_eq!(
            probe.auth_detail.as_deref(),
            Some("Logged in using ChatGPT")
        );
    }

    #[test]
    fn codex_uses_its_own_status_command() {
        let root = tempfile::tempdir().unwrap();
        write_script(
            &root.path().join("bin"),
            "codex",
            "case \"$1 $2\" in\n  '--version ') echo 'codex-cli 0.1' ;;\n  'login status') echo 'Not logged in'; exit 1 ;;\n  *) exit 9 ;;\nesac",
        );
        let probe = probe_agent(AgentAdapter::Codex, None, &[], &[], &machine(root.path()));
        assert_eq!(probe.version.as_deref(), Some("codex-cli 0.1"));
        assert_eq!(probe.auth, Some(AgentAuthState::SignedOut));
    }

    #[test]
    fn a_signed_out_codex_with_only_an_openai_key_cannot_be_judged() {
        let root = tempfile::tempdir().unwrap();
        let env = machine(root.path());
        write_script(
            &root.path().join("bin"),
            "codex",
            "case \"$1\" in\n  --version) echo 'codex-cli 0.171.0' ;;\n  login) echo 'Not logged in' >&2; exit 1 ;;\nesac",
        );
        let plain = probe_agent(AgentAdapter::Codex, None, &[], &[], &env);
        assert_eq!(plain.auth, Some(AgentAuthState::SignedOut));
        // A custom provider in Codex's own configuration may read this key, so Test agent
        // decides.
        let secret = ["OPENAI_API_KEY".to_owned()];
        let keyed = probe_agent(AgentAdapter::Codex, None, &[], &secret, &env);
        assert_eq!(keyed.auth, Some(AgentAuthState::CannotTell));
        assert_eq!(keyed.auth_detail.as_deref(), Some("OPENAI_API_KEY"));
    }

    /// A fake `codex` that is signed in, and whose app server runs `app_server`.
    fn fake_codex(root: &Path, app_server: &str) {
        write_script(
            &root.join("bin"),
            "codex",
            &format!(
                "case \"$1\" in\n  --version) echo 'codex-cli 1.0.0' ;;\n  login) echo 'Logged in' ;;\n  app-server) {app_server} ;;\nesac"
            ),
        );
    }

    fn probe_codex(root: &Path) -> AgentProbe {
        probe_agent(AgentAdapter::Codex, None, &[], &[], &machine(root))
    }

    #[test]
    fn a_codex_probe_lists_models_from_a_server_that_keeps_running() {
        let root = tempfile::tempdir().unwrap();
        // Answers only while its input stays open, then waits, as the real server does.
        fake_codex(
            root.path(),
            r#"while read -r line; do case "$line" in *model/list*) break ;; esac; done
               echo '{"id":2,"result":{"data":[{"model":"gpt-6-luna"}]}}'; sleep 60"#,
        );
        let started = std::time::Instant::now();
        let probe = probe_codex(root.path());
        assert!(started.elapsed() < Duration::from_secs(4));
        assert_eq!(probe.auth, Some(AgentAuthState::Ready));
        assert_eq!(probe.problem, None);
        assert_eq!(
            probe.models,
            [AgentListedModel {
                family: "luna".into(),
                model: "gpt-6-luna".into()
            }]
        );
    }

    #[test]
    fn a_listing_that_fails_or_hangs_leaves_the_agent_ready_with_no_models() {
        for app_server in ["exit 1", "sleep 60"] {
            let root = tempfile::tempdir().unwrap();
            fake_codex(root.path(), app_server);
            let mut machine = machine(root.path());
            machine.status_timeout = Duration::from_secs(1);
            let probe = probe_agent(AgentAdapter::Codex, None, &[], &[], &machine);
            assert_eq!(probe.auth, Some(AgentAuthState::Ready), "{app_server}");
            assert_eq!(probe.problem, None, "{app_server}");
            assert!(probe.models.is_empty(), "{app_server}");
        }
    }
}
