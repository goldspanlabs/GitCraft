//! The environment an agent runs in, and removing secrets from text that came back from it.
//!
//! An agent never inherits the app's environment. It starts from an empty one and gets a
//! small base, the selected profile's variables, and any secrets for this run only.

use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    process::Command,
};

use super::{AgentAdapter, AgentError, EnvVar};

/// Variables copied from the app's own environment. `LC_*` is copied too (see `is_base_name`).
const BASE_NAMES: [&str; 6] = ["HOME", "USER", "LOGNAME", "SHELL", "TMPDIR", "LANG"];

/// Service credentials that must never reach an agent, even if a profile lists them. GitCraft
/// posts to services itself, so an agent has no need for them, and an agent reading untrusted
/// code should not be able to use them. Compared without regard to case.
///
/// Cloud-provider credentials (such as AWS keys) are deliberately not here: someone using a
/// model through Bedrock sets them in the agent's own profile on purpose.
const DENIED_NAMES: [&str; 7] = [
    "GITHUB_TOKEN",
    "GH_TOKEN",
    "GH_ENTERPRISE_TOKEN",
    "GITHUB_ENTERPRISE_TOKEN",
    "GITLAB_TOKEN",
    "BITBUCKET_TOKEN",
    "NPM_TOKEN",
];

/// Variables that load code into the agent's process. No profile needs them.
const INJECTION_NAMES: [&str; 3] = ["LD_PRELOAD", "LD_LIBRARY_PATH", "LD_AUDIT"];
const INJECTION_PREFIX: &str = "DYLD_";

const MAX_NAME_LEN: usize = 128;
const MAX_VALUE_LEN: usize = 32 * 1024;

/// Values shorter than this are not removed from text, because replacing a one-character
/// "secret" would garble everything else.
const MIN_REDACTED_LEN: usize = 4;

/// Whether `name` is a valid environment variable name: letters, digits and underscores,
/// not starting with a digit.
pub fn is_valid_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    name.len() <= MAX_NAME_LEN
        && (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Checks one variable from a profile or a secret. Errors name the variable, never its value.
pub fn validate_env_var(var: &EnvVar) -> Result<(), AgentError> {
    if !is_valid_env_name(&var.name) {
        return Err(AgentError::InvalidEnvName(var.name.clone()));
    }
    let upper = var.name.to_ascii_uppercase();
    if DENIED_NAMES.contains(&upper.as_str())
        || INJECTION_NAMES.contains(&upper.as_str())
        || upper.starts_with(INJECTION_PREFIX)
    {
        return Err(AgentError::EnvVarNotAllowed(var.name.clone()));
    }
    if var.value.contains('\0') || var.value.len() > MAX_VALUE_LEN {
        return Err(AgentError::InvalidEnvValue(var.name.clone()));
    }
    Ok(())
}

fn is_base_name(name: &str) -> bool {
    BASE_NAMES.contains(&name) || name.starts_with("LC_")
}

/// The environment a child process is started with.
#[derive(Clone, PartialEq, Eq)]
pub struct ChildEnv {
    vars: BTreeMap<String, OsString>,
}

// A derived `Debug` would print every value, including secrets. Names are enough to see what
// an agent was given.
impl std::fmt::Debug for ChildEnv {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChildEnv")
            .field("names", &self.vars.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl ChildEnv {
    #[cfg(test)]
    pub fn get(&self, name: &str) -> Option<&OsStr> {
        self.vars.get(name).map(OsString::as_os_str)
    }

    #[cfg(test)]
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.vars.keys().map(String::as_str)
    }

    /// Replaces `command`'s environment with this one, dropping everything inherited.
    pub fn apply(&self, command: &mut Command) {
        command.env_clear();
        command.envs(&self.vars);
    }
}

/// Builds the environment for one run.
///
/// Later sources win over earlier ones: the base (copied from `app_env`), then fixed settings
/// (`PATH`, no colors, a dumb terminal), then anything the adapter adds, then the profile,
/// then secrets. `app_env` is passed in, not read from the process, so tests can control it.
///
/// Returns an error, naming the variable, if a profile or secret entry is invalid or not
/// allowed. Nothing is silently dropped.
pub fn build_child_env(
    app_env: &[(OsString, OsString)],
    path: &OsStr,
    adapter: AgentAdapter,
    profile_env: &[EnvVar],
    secret_env: &[EnvVar],
) -> Result<ChildEnv, AgentError> {
    let mut vars: BTreeMap<String, OsString> = BTreeMap::new();

    for (name, value) in app_env {
        let Some(name) = name.to_str() else { continue };
        if is_base_name(name) {
            vars.insert(name.to_owned(), value.clone());
        }
    }

    vars.insert("PATH".into(), path.to_owned());
    vars.insert("TERM".into(), "dumb".into());
    vars.insert("NO_COLOR".into(), "1".into());

    if adapter == AgentAdapter::Codex {
        // Codex keeps its login under CODEX_HOME when the user has moved it.
        if let Some((_, value)) = app_env.iter().find(|(name, _)| name == "CODEX_HOME") {
            vars.insert("CODEX_HOME".into(), value.clone());
        }
    }

    for var in profile_env.iter().chain(secret_env) {
        validate_env_var(var)?;
        vars.insert(var.name.clone(), OsString::from(&var.value));
    }

    Ok(ChildEnv { vars })
}

/// Whether a variable's name suggests its value is a credential, so its value should be
/// removed from anything shown to the user.
pub fn is_credential_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    const SUFFIXES: [&str; 6] = [
        "_KEY",
        "_TOKEN",
        "_SECRET",
        "_PASSWORD",
        "_PASSPHRASE",
        "_PASS",
    ];
    const PARTS: [&str; 3] = ["CREDENTIAL", "AUTHORIZATION", "HEADER"];
    SUFFIXES.iter().any(|suffix| upper.ends_with(suffix))
        || PARTS.iter().any(|part| upper.contains(part))
}

/// Removes secret values from text that came back from an agent, such as its error output.
#[derive(Clone, Default)]
pub struct Redactor {
    /// Longest first, so a value that contains another is removed whole.
    values: Vec<String>,
}

// The values are the secrets themselves, so `Debug` shows only how many there are.
impl std::fmt::Debug for Redactor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Redactor")
            .field("values", &self.values.len())
            .finish()
    }
}

/// Words that come before a credential in an authorization header (`Bearer abc123`). An agent
/// may print the credential alone, so the part after the word is covered too.
const AUTH_SCHEMES: [&str; 9] = [
    "bearer", "basic", "token", "apikey", "api-key", "key", "bot", "digest", "ssws",
];

/// How `value` looks inside a JSON string: quotes, backslashes and control characters escaped.
fn json_escaped(value: &str) -> String {
    let quoted = serde_json::to_string(value).unwrap_or_default();
    quoted
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or_default()
        .to_owned()
}

impl Redactor {
    /// Covers every secret value, and the value of every profile variable whose name looks
    /// like a credential. Each value is covered as written and as it looks inside JSON text
    /// (some agents print their status as JSON). A value that starts with an authorization
    /// scheme (`Bearer abc123`) is also covered without the scheme, and the value of a header
    /// variable (such as custom request headers, one or several lines) is also covered line by
    /// line and by the part after each colon, since an agent may print only part of it.
    pub fn new(profile_env: &[EnvVar], secret_env: &[EnvVar]) -> Self {
        let mut values: Vec<String> = Vec::new();
        let mut add = |value: &str| {
            let value = value.trim();
            let mut forms = vec![value.to_owned(), json_escaped(value)];
            if let Some((scheme, rest)) = value.split_once(char::is_whitespace) {
                if AUTH_SCHEMES.contains(&scheme.to_ascii_lowercase().as_str()) {
                    forms.push(rest.trim().to_owned());
                    forms.push(json_escaped(rest.trim()));
                }
            }
            for form in forms {
                if form.len() >= MIN_REDACTED_LEN && !values.contains(&form) {
                    values.push(form);
                }
            }
        };
        let sensitive = secret_env.iter().chain(
            profile_env
                .iter()
                .filter(|var| is_credential_name(&var.name)),
        );
        for var in sensitive {
            add(&var.value);
            let is_header = var.name.to_ascii_uppercase().contains("HEADER");
            if is_header || var.value.contains('\n') {
                for line in var.value.lines() {
                    add(line);
                    if let Some((_, rest)) = line.split_once(':') {
                        add(rest);
                    }
                }
            }
        }
        values.sort_by_key(|value| std::cmp::Reverse(value.len()));
        Self { values }
    }

    pub fn redact(&self, text: &str) -> String {
        let mut out = text.to_owned();
        for value in &self.values {
            if out.contains(value.as_str()) {
                out = out.replace(value.as_str(), "***");
            }
        }
        out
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

    fn app_env() -> Vec<(OsString, OsString)> {
        [
            ("HOME", "/Users/test"),
            ("USER", "test"),
            ("LANG", "en_US.UTF-8"),
            ("LC_ALL", "en_US.UTF-8"),
            ("PATH", "/usr/bin"),
            ("GITHUB_TOKEN", "ghp_app_token"),
            ("GH_TOKEN", "ghp_other"),
            ("ANTHROPIC_API_KEY", "sk-from-the-app"),
            ("SSH_AUTH_SOCK", "/tmp/agent.sock"),
            ("DYLD_INSERT_LIBRARIES", "/evil.dylib"),
            ("CODEX_HOME", "/Users/test/.codex-alt"),
        ]
        .into_iter()
        .map(|(k, v)| (OsString::from(k), OsString::from(v)))
        .collect()
    }

    fn build(adapter: AgentAdapter, profile: &[EnvVar], secrets: &[EnvVar]) -> ChildEnv {
        build_child_env(
            &app_env(),
            OsStr::new("/opt/bin:/usr/bin"),
            adapter,
            profile,
            secrets,
        )
        .unwrap()
    }

    #[test]
    fn starts_empty_and_copies_only_the_base() {
        let env = build(AgentAdapter::ClaudeCode, &[], &[]);
        let mut names: Vec<&str> = env.names().collect();
        names.sort_unstable();
        assert_eq!(
            names,
            ["HOME", "LANG", "LC_ALL", "NO_COLOR", "PATH", "TERM", "USER"]
        );
        assert_eq!(env.get("HOME"), Some(OsStr::new("/Users/test")));
        assert_eq!(env.get("PATH"), Some(OsStr::new("/opt/bin:/usr/bin")));
        assert_eq!(env.get("TERM"), Some(OsStr::new("dumb")));
        assert_eq!(env.get("NO_COLOR"), Some(OsStr::new("1")));
    }

    #[test]
    fn app_tokens_and_keys_never_reach_the_agent() {
        let env = build(AgentAdapter::ClaudeCode, &[], &[]);
        for name in [
            "GITHUB_TOKEN",
            "GH_TOKEN",
            "ANTHROPIC_API_KEY",
            "SSH_AUTH_SOCK",
            "DYLD_INSERT_LIBRARIES",
        ] {
            assert_eq!(env.get(name), None, "{name} leaked");
        }
    }

    #[test]
    fn codex_gets_its_home_and_claude_does_not() {
        let codex = build(AgentAdapter::Codex, &[], &[]);
        assert_eq!(
            codex.get("CODEX_HOME"),
            Some(OsStr::new("/Users/test/.codex-alt"))
        );
        let claude = build(AgentAdapter::ClaudeCode, &[], &[]);
        assert_eq!(claude.get("CODEX_HOME"), None);
    }

    #[test]
    fn profile_then_secrets_override_earlier_sources() {
        let env = build(
            AgentAdapter::ClaudeCode,
            &[
                var("ANTHROPIC_BASE_URL", "https://gateway.example"),
                var("PATH", "/custom/bin"),
                var("ANTHROPIC_AUTH_TOKEN", "from-profile"),
            ],
            &[var("ANTHROPIC_AUTH_TOKEN", "from-keychain")],
        );
        assert_eq!(
            env.get("ANTHROPIC_BASE_URL"),
            Some(OsStr::new("https://gateway.example"))
        );
        assert_eq!(env.get("PATH"), Some(OsStr::new("/custom/bin")));
        assert_eq!(
            env.get("ANTHROPIC_AUTH_TOKEN"),
            Some(OsStr::new("from-keychain"))
        );
    }

    #[test]
    fn service_tokens_are_refused_even_in_a_profile() {
        for name in [
            "GITHUB_TOKEN",
            "github_token",
            "GH_TOKEN",
            "NPM_TOKEN",
            "GITLAB_TOKEN",
        ] {
            let err = build_child_env(
                &app_env(),
                OsStr::new("/usr/bin"),
                AgentAdapter::ClaudeCode,
                &[var(name, "x")],
                &[],
            )
            .unwrap_err();
            assert_eq!(err, AgentError::EnvVarNotAllowed(name.into()));
        }
        // A refused secret is refused too.
        let err = build_child_env(
            &app_env(),
            OsStr::new("/usr/bin"),
            AgentAdapter::Codex,
            &[],
            &[var("GH_TOKEN", "x")],
        )
        .unwrap_err();
        assert_eq!(err, AgentError::EnvVarNotAllowed("GH_TOKEN".into()));
    }

    #[test]
    fn cloud_provider_credentials_are_allowed_when_a_profile_sets_them() {
        let env = build(
            AgentAdapter::ClaudeCode,
            &[var("AWS_REGION", "us-east-1")],
            &[
                var("AWS_SECRET_ACCESS_KEY", "abc"),
                var("AWS_SESSION_TOKEN", "def"),
            ],
        );
        assert_eq!(env.get("AWS_SECRET_ACCESS_KEY"), Some(OsStr::new("abc")));
        assert_eq!(env.get("AWS_SESSION_TOKEN"), Some(OsStr::new("def")));
    }

    #[test]
    fn library_injection_variables_are_refused() {
        for name in [
            "LD_PRELOAD",
            "LD_LIBRARY_PATH",
            "DYLD_INSERT_LIBRARIES",
            "dyld_library_path",
        ] {
            assert!(
                matches!(
                    validate_env_var(&var(name, "/x")),
                    Err(AgentError::EnvVarNotAllowed(_))
                ),
                "{name} was accepted"
            );
        }
    }

    #[test]
    fn invalid_names_and_values_are_refused_without_echoing_the_value() {
        for name in ["", "1ABC", "A-B", "A B", "A=B", "ÄPFEL", &"A".repeat(129)] {
            assert!(
                matches!(
                    validate_env_var(&var(name, "v")),
                    Err(AgentError::InvalidEnvName(_))
                ),
                "name {name:?} was accepted"
            );
        }
        let err = validate_env_var(&var("KEY", "has\0nul")).unwrap_err();
        assert_eq!(err, AgentError::InvalidEnvValue("KEY".into()));
        assert!(!err.to_string().contains("nul"));
        assert!(validate_env_var(&var("KEY", &"v".repeat(MAX_VALUE_LEN + 1))).is_err());
        assert!(validate_env_var(&var("_OK_1", "")).is_ok());
    }

    #[test]
    fn non_utf8_app_variables_are_skipped() {
        use std::os::unix::ffi::OsStringExt;
        let app_env = vec![(
            OsString::from_vec(vec![0x66, 0xff, 0x6f]),
            OsString::from("x"),
        )];
        let env = build_child_env(
            &app_env,
            OsStr::new("/usr/bin"),
            AgentAdapter::ClaudeCode,
            &[],
            &[],
        )
        .unwrap();
        assert_eq!(env.get("PATH"), Some(OsStr::new("/usr/bin")));
    }

    #[test]
    fn apply_replaces_the_inherited_environment() {
        let env = build(
            AgentAdapter::ClaudeCode,
            &[var("ANTHROPIC_BASE_URL", "u")],
            &[],
        );
        let mut command = Command::new("env");
        command.env("SHOULD_NOT_SURVIVE", "1");
        env.apply(&mut command);
        let output = command.output().unwrap();
        let printed = String::from_utf8_lossy(&output.stdout);
        assert!(printed.contains("ANTHROPIC_BASE_URL=u"));
        assert!(printed.contains("TERM=dumb"));
        assert!(!printed.contains("SHOULD_NOT_SURVIVE"));
    }

    #[test]
    fn credential_names_are_recognised() {
        for name in [
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_AUTH_TOKEN",
            "client_secret",
            "DB_PASSWORD",
            "AWS_SESSION_TOKEN",
            "GOOGLE_APPLICATION_CREDENTIALS",
            "ANTHROPIC_CUSTOM_HEADERS",
            "Authorization",
        ] {
            assert!(is_credential_name(name), "{name}");
        }
        for name in ["ANTHROPIC_BASE_URL", "AWS_REGION", "HOME", "TERM", "MODEL"] {
            assert!(!is_credential_name(name), "{name}");
        }
    }

    #[test]
    fn redaction_removes_secrets_and_credential_looking_profile_values() {
        let redactor = Redactor::new(
            &[
                var("ANTHROPIC_BASE_URL", "https://gateway.example"),
                var("ANTHROPIC_AUTH_TOKEN", "profile-token-123"),
            ],
            &[var("ANTHROPIC_API_KEY", "sk-secret-value")],
        );
        let text =
            "failed: sk-secret-value rejected by https://gateway.example (profile-token-123)";
        assert_eq!(
            redactor.redact(text),
            "failed: *** rejected by https://gateway.example (***)"
        );
    }

    #[test]
    fn redaction_handles_overlapping_values_and_repeats() {
        let redactor = Redactor::new(
            &[],
            &[var("A_KEY", "abcd1234"), var("B_KEY", "abcd1234efgh")],
        );
        assert_eq!(
            redactor.redact("x abcd1234efgh y abcd1234 z abcd1234"),
            "x *** y *** z ***"
        );
    }

    #[test]
    fn redaction_ignores_values_too_short_to_remove_safely() {
        let redactor = Redactor::new(&[], &[var("A_KEY", "abc"), var("B_KEY", "")]);
        assert_eq!(redactor.redact("abc abc"), "abc abc");
    }

    #[test]
    fn redaction_covers_parts_of_multi_line_headers() {
        let redactor = Redactor::new(
            &[var(
                "ANTHROPIC_CUSTOM_HEADERS",
                "x-api-key: header-secret-1\nx-team: blue-team-77",
            )],
            &[],
        );
        let out = redactor.redact("sent header-secret-1 and blue-team-77 and x-api-key");
        assert_eq!(out, "sent *** and *** and x-api-key");
    }

    #[test]
    fn redaction_covers_the_value_of_a_single_line_header() {
        let redactor = Redactor::new(
            &[var(
                "ANTHROPIC_CUSTOM_HEADERS",
                "x-api-key: header-secret-1",
            )],
            &[],
        );
        assert_eq!(
            redactor.redact("sent header-secret-1 as x-api-key: header-secret-1"),
            "sent *** as ***"
        );
        // A secret that merely contains a colon is covered whole, and its parts only when it
        // is a header, so ordinary words are not removed from output.
        let plain = Redactor::new(&[], &[var("DB_PASSWORD", "user:passw0rd-long")]);
        assert_eq!(
            plain.redact("user:passw0rd-long and passw0rd-long"),
            "*** and passw0rd-long"
        );
    }

    #[test]
    fn redaction_covers_the_credential_after_an_authorization_scheme() {
        let redactor = Redactor::new(
            &[var(
                "ANTHROPIC_CUSTOM_HEADERS",
                "Authorization: Bearer gateway-secret-123",
            )],
            &[var("PROXY_AUTH_TOKEN", "basic dXNlcjpwYXNzd29yZA==")],
        );
        // The credential alone, as an agent may print it.
        assert_eq!(
            redactor.redact("rejected gateway-secret-123 and dXNlcjpwYXNzd29yZA=="),
            "rejected *** and ***"
        );
        // The scheme word itself is ordinary text and stays.
        assert_eq!(
            redactor.redact("Bearer authentication is required"),
            "Bearer authentication is required"
        );
    }

    #[test]
    fn redaction_covers_a_value_as_it_is_written_inside_json() {
        let redactor = Redactor::new(&[], &[var("PROXY_AUTH_TOKEN", r#"ab"cd\ef-12345"#)]);
        let json = r#"{"authMethod": "ab\"cd\\ef-12345"}"#;
        assert_eq!(redactor.redact(json), r#"{"authMethod": "***"}"#);
        assert_eq!(
            redactor.redact(r#"plain ab"cd\ef-12345 text"#),
            "plain *** text"
        );
    }

    #[test]
    fn debug_output_of_the_environment_and_redactor_never_shows_values() {
        let env = build_child_env(
            &app_env(),
            OsStr::new("/usr/bin"),
            AgentAdapter::ClaudeCode,
            &[var("ANTHROPIC_AUTH_TOKEN", "profile-token-value")],
            &[var("ANTHROPIC_API_KEY", "sk-per-run-secret")],
        )
        .unwrap();
        let printed = format!("{env:?}");
        assert!(printed.contains("ANTHROPIC_AUTH_TOKEN"));
        assert!(printed.contains("ANTHROPIC_API_KEY"));
        for hidden in [
            "profile-token-value",
            "sk-per-run-secret",
            "/Users/test",
            "ghp_app_token",
        ] {
            assert!(!printed.contains(hidden), "{hidden} was printed: {printed}");
        }

        let redactor = Redactor::new(
            &[var("ANTHROPIC_AUTH_TOKEN", "profile-token-value")],
            &[var("ANTHROPIC_API_KEY", "sk-per-run-secret")],
        );
        let printed = format!("{redactor:?}");
        assert!(!printed.contains("profile-token-value"));
        assert!(!printed.contains("sk-per-run-secret"));
    }

    #[test]
    fn debug_output_never_shows_values() {
        let printed = format!("{:?}", var("ANTHROPIC_API_KEY", "sk-secret-value"));
        assert!(printed.contains("ANTHROPIC_API_KEY"));
        assert!(!printed.contains("sk-secret-value"));
    }
}
