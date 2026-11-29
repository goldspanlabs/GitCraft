//! Finding an agent's program on this machine and reading its version.
//!
//! A Mac app launched from the Dock does not get the `PATH` a terminal has, so looking only at
//! `PATH` misses tools installed under the user's profile. The search goes through: the path
//! the user chose, `PATH`, the usual install folders, and last the user's login shell, which
//! is slow and sometimes noisy. Nothing is executed while searching folders. Only the login
//! shell and the version check start a process.

use std::{
    ffi::{OsStr, OsString},
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use super::{
    build_child_env, quick::run_quick, AgentAdapter, AgentFoundVia, ChildEnv, EnvVar, Redactor,
};

/// What the search needs to know about this machine. Passed in, not read from the process,
/// so tests can point it at temporary folders.
#[derive(Clone)]
pub struct DiscoveryEnv {
    /// The app's own `PATH`, searched first. It does not have the folders added to `path`:
    /// those come later, after the user's own install folders (see `known_locations`).
    pub search_path: OsString,
    /// The `PATH` an agent is run with.
    pub path: OsString,
    pub home: Option<PathBuf>,
    /// The user's login shell (`$SHELL`). `None` skips the login-shell lookup.
    pub shell: Option<PathBuf>,
    /// System folders searched after `PATH`.
    pub system_dirs: Vec<PathBuf>,
    /// The app's own environment, from which the base of a child environment is copied.
    pub app_env: Vec<(OsString, OsString)>,
    pub shell_timeout: Duration,
    pub version_timeout: Duration,
    pub status_timeout: Duration,
}

// `app_env` is the app's whole environment, which can hold tokens, so `Debug` shows only the
// names in it.
impl std::fmt::Debug for DiscoveryEnv {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DiscoveryEnv")
            .field("path", &self.path)
            .field("home", &self.home)
            .field("shell", &self.shell)
            .field("system_dirs", &self.system_dirs)
            .field(
                "app_env",
                &self
                    .app_env
                    .iter()
                    .map(|(name, _)| name)
                    .collect::<Vec<_>>(),
            )
            .field("shell_timeout", &self.shell_timeout)
            .field("version_timeout", &self.version_timeout)
            .field("status_timeout", &self.status_timeout)
            .finish()
    }
}

impl DiscoveryEnv {
    pub fn from_process() -> Self {
        let app_env: Vec<(OsString, OsString)> = std::env::vars_os().collect();
        let lookup = |name: &str| {
            app_env
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| PathBuf::from(value))
        };
        Self {
            search_path: std::env::var_os("PATH").unwrap_or_default(),
            path: crate::git_cli::augmented_path(),
            home: lookup("HOME"),
            shell: lookup("SHELL"),
            system_dirs: vec!["/opt/homebrew/bin".into(), "/usr/local/bin".into()],
            app_env,
            shell_timeout: Duration::from_secs(5),
            version_timeout: Duration::from_secs(5),
            status_timeout: Duration::from_secs(10),
        }
    }

    /// The environment for the version and status commands: the base and the profile's
    /// non-secret variables, and no secrets.
    pub fn child_env(
        &self,
        adapter: AgentAdapter,
        profile_env: &[EnvVar],
    ) -> Result<ChildEnv, super::AgentError> {
        build_child_env(&self.app_env, &self.path, adapter, profile_env, &[])
    }

    /// Like [`Self::child_env`] for running the agent program at `program`: the folder that
    /// holds it is put first on `PATH`. A tool installed through npm and a version manager
    /// (nvm, Volta, asdf) is a script that starts `node` through `/usr/bin/env`, and `node`
    /// sits beside it, in a folder a Dock-launched app does not have on its `PATH`. A `PATH`
    /// set in the profile still replaces this, since the user chose it.
    pub fn child_env_for(
        &self,
        adapter: AgentAdapter,
        profile_env: &[EnvVar],
        program: &Path,
    ) -> Result<ChildEnv, super::AgentError> {
        let path = path_with_program_dir(&self.path, program);
        build_child_env(&self.app_env, &path, adapter, profile_env, &[])
    }
}

/// `base` with the folders that hold `program` put first. That is the folder it was found in,
/// and the folder of the file a symbolic link points to when that differs. Only the program's
/// own folders are added, nothing else from the user's shell.
pub fn path_with_program_dir(base: &OsStr, program: &Path) -> OsString {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut add = |dir: Option<&Path>| {
        if let Some(dir) = dir.filter(|dir| dir.is_absolute()) {
            if !dirs.iter().any(|known| known == dir) {
                dirs.push(dir.to_path_buf());
            }
        }
    };
    add(program.parent());
    if let Ok(resolved) = fs::canonicalize(program) {
        add(resolved.parent());
    }
    dirs.extend(std::env::split_paths(base));
    std::env::join_paths(dirs).unwrap_or_else(|_| base.to_owned())
}

/// Where an agent's program was found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub path: PathBuf,
    pub via: AgentFoundVia,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FindOutcome {
    Found(Found),
    NotFound,
    /// The user set a path, and it cannot be used. Carries a message for the Agents pane. The
    /// search does not fall back to other places, so the problem stays visible.
    BadCustomPath(String),
}

/// Whether `path` is a file (after following symlinks) that the user running GitCraft may
/// execute. The system is asked, because the mode bits alone do not say: an execute bit for
/// another user, or a file only its owner can run, would pass a mode check and still fail to
/// start, and the search would stop at a program that cannot be used.
pub fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_file()) && crate::git_cli::is_executable(path)
}

fn check_custom_path(path: &str) -> Result<PathBuf, String> {
    let candidate = PathBuf::from(path);
    if !candidate.is_absolute() {
        return Err(format!("The path {path} is not an absolute path."));
    }
    match fs::metadata(&candidate) {
        Err(_) => Err(format!("Nothing exists at {path}.")),
        Ok(meta) if !meta.is_file() => Err(format!("{path} is not a file.")),
        Ok(_) if !is_executable_file(&candidate) => Err(format!("{path} is not executable.")),
        Ok(_) => Ok(candidate),
    }
}

/// The first of `dirs` that holds an executable called `name`.
fn find_in_dirs<'a>(name: &str, dirs: impl IntoIterator<Item = &'a PathBuf>) -> Option<PathBuf> {
    dirs.into_iter()
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|candidate| is_executable_file(candidate))
}

/// The newest-first order of Node versions installed by nvm: `v22.10.0` before `v22.9.0`.
fn version_key(dir_name: &str) -> (u64, u64, u64) {
    let mut parts = dir_name
        .trim_start_matches('v')
        .split('.')
        .map(|part| part.parse::<u64>().unwrap_or(0));
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}

/// The folders where these tools are usually installed, most likely first.
pub fn known_locations(home: Option<&Path>, system_dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = home {
        dirs.push(home.join(".local/bin"));
        dirs.push(home.join(".claude/local"));
    }
    dirs.extend(system_dirs.iter().cloned());
    if let Some(home) = home {
        dirs.push(home.join(".npm-global/bin"));
        dirs.push(home.join(".volta/bin"));
        let mut node_versions: Vec<((u64, u64, u64), PathBuf)> =
            fs::read_dir(home.join(".nvm/versions/node"))
                .into_iter()
                .flatten()
                .flatten()
                .filter(|entry| entry.path().is_dir())
                .map(|entry| {
                    (
                        version_key(&entry.file_name().to_string_lossy()),
                        entry.path().join("bin"),
                    )
                })
                .collect();
        node_versions.sort_by_key(|(version, _)| std::cmp::Reverse(*version));
        dirs.extend(node_versions.into_iter().map(|(_, dir)| dir));
        dirs.push(home.join(".asdf/shims"));
        dirs.push(home.join(".local/share/mise/shims"));
    }
    dirs
}

const SHELL_BEGIN: &str = "__GITCRAFT_BEGIN__";
const SHELL_END: &str = "__GITCRAFT_END__";

/// Asks the user's login shell where it finds `name`. Profile scripts may print anything, so
/// the answer is read between two markers, and only an absolute path to an executable counts
/// (a shell may answer with an alias or a function name).
fn login_shell_lookup(name: &str, env: &DiscoveryEnv) -> Option<PathBuf> {
    let shell = env.shell.as_deref()?;
    if !shell.is_absolute() || !is_executable_file(shell) {
        return None;
    }
    let child_env = env.child_env(AgentAdapter::ClaudeCode, &[]).ok()?;
    let cwd = tempfile::tempdir().ok()?;
    let script = format!("printf '{SHELL_BEGIN}\\n'; command -v {name}; printf '{SHELL_END}\\n'");

    // Many people export `PATH` in `.zshrc`, which a login shell that is not interactive does
    // not read, so try again as an interactive login shell.
    for flags in [&["-l", "-c"][..], &["-i", "-l", "-c"][..]] {
        let mut args: Vec<&str> = flags.to_vec();
        args.push(&script);
        let Ok(output) = run_quick(shell, &args, &child_env, cwd.path(), env.shell_timeout) else {
            continue;
        };
        let mut between = output
            .stdout
            .lines()
            .skip_while(|line| line.trim() != SHELL_BEGIN)
            .skip(1)
            .take_while(|line| line.trim() != SHELL_END);
        let found = between
            .find(|line| line.starts_with('/'))
            .map(|line| PathBuf::from(line.trim()));
        if let Some(path) = found.filter(|path| is_executable_file(path)) {
            return Some(path);
        }
    }
    None
}

/// Looks for the adapter's program: the user's chosen path, `PATH`, the usual install
/// folders, then the login shell.
pub fn find_binary(
    adapter: AgentAdapter,
    custom_path: Option<&str>,
    env: &DiscoveryEnv,
) -> FindOutcome {
    let name = adapter.binary_name();

    if let Some(custom) = custom_path.map(str::trim).filter(|path| !path.is_empty()) {
        return match check_custom_path(custom) {
            Ok(path) => FindOutcome::Found(Found {
                path,
                via: AgentFoundVia::CustomPath,
            }),
            Err(message) => FindOutcome::BadCustomPath(message),
        };
    }

    let path_dirs: Vec<PathBuf> = std::env::split_paths(&env.search_path).collect();
    if let Some(path) = find_in_dirs(name, &path_dirs) {
        return FindOutcome::Found(Found {
            path,
            via: AgentFoundVia::Path,
        });
    }

    let known = known_locations(env.home.as_deref(), &env.system_dirs);
    if let Some(path) = find_in_dirs(name, &known) {
        return FindOutcome::Found(Found {
            path,
            via: AgentFoundVia::KnownLocation,
        });
    }

    match login_shell_lookup(name, env) {
        Some(path) => FindOutcome::Found(Found {
            path,
            via: AgentFoundVia::LoginShell,
        }),
        None => FindOutcome::NotFound,
    }
}

/// The first non-empty line of `<program> --version`, shortened if very long.
///
/// Credential-looking values from the profile are removed from the line **before** it is
/// shortened. Shortening first could cut a secret in half, and the leftover start of it would
/// no longer match anything that can be removed.
pub fn read_version(
    program: &Path,
    child_env: &ChildEnv,
    cwd: &Path,
    timeout: Duration,
    redactor: &Redactor,
) -> Result<String, String> {
    let output = run_quick(program, &["--version"], child_env, cwd, timeout)
        .map_err(|err| format!("Asking for the version {err}."))?;
    // A secret can be cut in two where the output was cut off, and the part that is left
    // cannot be recognised and removed, so cut-off output is not used.
    if output.truncated {
        return Err("The program printed too much output.".to_owned());
    }
    let line = output
        .stdout
        .lines()
        .chain(output.stderr.lines())
        .map(str::trim)
        .find(|line| !line.is_empty());
    match line {
        Some(line) if output.status.success() => {
            Ok(redactor.redact(line).chars().take(200).collect())
        }
        _ => Err("The program did not report a version.".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::super::quick::test_support::write_script;
    use super::*;
    use std::time::Instant;

    /// A machine layout inside a temporary folder: a home, a bin folder on `PATH`, and no
    /// login shell unless a test adds one.
    struct Machine {
        root: tempfile::TempDir,
        env: DiscoveryEnv,
    }

    impl Machine {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let home = root.path().join("home");
            fs::create_dir_all(&home).unwrap();
            let bin = root.path().join("bin");
            fs::create_dir_all(&bin).unwrap();
            let search_path =
                std::env::join_paths([bin.clone(), "/usr/bin".into(), "/bin".into()]).unwrap();
            let env = DiscoveryEnv {
                search_path,
                path: std::env::join_paths([bin, "/usr/bin".into(), "/bin".into()]).unwrap(),
                home: Some(home.clone()),
                shell: None,
                system_dirs: vec![],
                app_env: vec![
                    (OsString::from("HOME"), home.into_os_string()),
                    (OsString::from("USER"), OsString::from("tester")),
                ],
                shell_timeout: Duration::from_secs(5),
                version_timeout: Duration::from_secs(5),
                status_timeout: Duration::from_secs(5),
            };
            Self { root, env }
        }

        fn bin(&self) -> PathBuf {
            self.root.path().join("bin")
        }

        fn home(&self) -> PathBuf {
            self.root.path().join("home")
        }

        fn found(&self, adapter: AgentAdapter) -> FindOutcome {
            find_binary(adapter, None, &self.env)
        }
    }

    fn found(path: &Path, via: AgentFoundVia) -> FindOutcome {
        FindOutcome::Found(Found {
            path: path.to_path_buf(),
            via,
        })
    }

    #[test]
    fn a_folder_added_to_the_path_does_not_come_before_the_users_own_install() {
        // An app opened from the Dock has a bare `PATH`. Homebrew's folder is added to it, and
        // an old install left there must not win over the one under the user's home.
        let mut m = Machine::new();
        let local = m.home().join(".local/bin");
        let homebrew = m.root.path().join("homebrew");
        fs::create_dir_all(&local).unwrap();
        fs::create_dir_all(&homebrew).unwrap();
        let own = write_script(&local, "claude", "true");
        write_script(&homebrew, "claude", "true");
        m.env.system_dirs = vec![homebrew.clone()];
        m.env.path = std::env::join_paths([m.bin(), homebrew.clone()]).unwrap();
        m.env.search_path = std::env::join_paths([m.bin()]).unwrap();
        assert_eq!(
            m.found(AgentAdapter::ClaudeCode),
            found(&own, AgentFoundVia::KnownLocation)
        );
        // A folder the user really has on `PATH` still comes first.
        m.env.search_path = std::env::join_paths([homebrew.clone()]).unwrap();
        assert_eq!(
            m.found(AgentAdapter::ClaudeCode),
            found(&homebrew.join("claude"), AgentFoundVia::Path)
        );
    }

    #[test]
    fn finds_the_program_on_path() {
        let m = Machine::new();
        let claude = write_script(&m.bin(), "claude", "true");
        assert_eq!(
            m.found(AgentAdapter::ClaudeCode),
            found(&claude, AgentFoundVia::Path)
        );
        assert_eq!(m.found(AgentAdapter::Codex), FindOutcome::NotFound);
    }

    #[test]
    fn a_program_only_another_user_may_execute_is_not_found_and_the_search_goes_on() {
        // Root may run any file that has an execute bit, so the check cannot tell here.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let mut m = Machine::new();
        let unusable = m.root.path().join("first");
        let unusable_program = write_script(&unusable, "claude", "true");
        fs::set_permissions(
            &unusable_program,
            std::os::unix::fs::PermissionsExt::from_mode(0o001),
        )
        .unwrap();
        let usable = write_script(&m.root.path().join("second"), "claude", "true");
        m.env.search_path = std::env::join_paths([unusable, m.root.path().join("second")]).unwrap();
        assert_eq!(
            m.found(AgentAdapter::ClaudeCode),
            found(&usable, AgentFoundVia::Path)
        );
    }

    #[test]
    fn a_chosen_path_wins_over_path() {
        let m = Machine::new();
        write_script(&m.bin(), "claude", "true");
        let chosen = write_script(&m.root.path().join("elsewhere"), "my-claude", "true");
        let outcome = find_binary(
            AgentAdapter::ClaudeCode,
            Some(chosen.to_str().unwrap()),
            &m.env,
        );
        assert_eq!(outcome, found(&chosen, AgentFoundVia::CustomPath));
    }

    #[test]
    fn a_bad_chosen_path_is_reported_and_never_replaced_by_another_hit() {
        let m = Machine::new();
        write_script(&m.bin(), "claude", "true");
        let plain = m.root.path().join("plain");
        fs::write(&plain, "x").unwrap();
        for bad in [
            "relative/claude".to_owned(),
            m.root.path().join("missing").to_string_lossy().into_owned(),
            m.root.path().to_string_lossy().into_owned(),
            plain.to_string_lossy().into_owned(),
        ] {
            let outcome = find_binary(AgentAdapter::ClaudeCode, Some(&bad), &m.env);
            assert!(
                matches!(outcome, FindOutcome::BadCustomPath(_)),
                "{bad} gave {outcome:?}"
            );
        }
        // A blank setting means "not set".
        assert!(matches!(
            find_binary(AgentAdapter::ClaudeCode, Some("  "), &m.env),
            FindOutcome::Found(_)
        ));
    }

    #[test]
    fn files_that_cannot_be_the_program_are_skipped() {
        let mut m = Machine::new();
        // A file that is not executable, and a directory with the program's name.
        fs::write(m.bin().join("claude"), "x").unwrap();
        fs::create_dir_all(m.root.path().join("dir/claude")).unwrap();
        m.env.search_path = std::env::join_paths([m.bin(), m.root.path().join("dir")]).unwrap();
        assert_eq!(m.found(AgentAdapter::ClaudeCode), FindOutcome::NotFound);
    }

    #[test]
    fn path_is_searched_before_the_known_locations() {
        let m = Machine::new();
        let on_path = write_script(&m.bin(), "claude", "true");
        write_script(&m.home().join(".local/bin"), "claude", "true");
        assert_eq!(
            m.found(AgentAdapter::ClaudeCode),
            found(&on_path, AgentFoundVia::Path)
        );
    }

    #[test]
    fn finds_programs_in_the_known_locations() {
        let m = Machine::new();
        let local = write_script(&m.home().join(".claude/local"), "claude", "true");
        assert_eq!(
            m.found(AgentAdapter::ClaudeCode),
            found(&local, AgentFoundVia::KnownLocation)
        );
        for dir in [
            ".local/bin",
            ".npm-global/bin",
            ".volta/bin",
            ".asdf/shims",
            ".local/share/mise/shims",
        ] {
            let m = Machine::new();
            let script = write_script(&m.home().join(dir), "codex", "true");
            assert_eq!(
                m.found(AgentAdapter::Codex),
                found(&script, AgentFoundVia::KnownLocation),
                "{dir}"
            );
        }
        let mut m = Machine::new();
        let system = m.root.path().join("system-bin");
        let script = write_script(&system, "codex", "true");
        m.env.system_dirs = vec![system];
        assert_eq!(
            m.found(AgentAdapter::Codex),
            found(&script, AgentFoundVia::KnownLocation)
        );
    }

    #[test]
    fn nvm_versions_are_compared_by_number_newest_first() {
        let m = Machine::new();
        let node = m.home().join(".nvm/versions/node");
        write_script(&node.join("v18.20.4/bin"), "codex", "true");
        write_script(&node.join("v22.9.0/bin"), "codex", "true");
        let newest = write_script(&node.join("v22.10.1/bin"), "codex", "true");
        // Compared as text, "v22.9.0" would come after "v22.10.1".
        assert_eq!(
            m.found(AgentAdapter::Codex),
            found(&newest, AgentFoundVia::KnownLocation)
        );
        let dirs = known_locations(Some(&m.home()), &[]);
        let nvm: Vec<_> = dirs
            .iter()
            .filter(|dir| dir.starts_with(&node))
            .map(|dir| {
                dir.parent()
                    .unwrap()
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(nvm, ["v22.10.1", "v22.9.0", "v18.20.4"]);
    }

    /// A stand-in for the login shell. It prints noise, then runs the last argument (the
    /// lookup script) with `extra_path` added to `PATH`, but only when `only_when_flag` (if
    /// any) is among the arguments.
    fn stub_shell(m: &Machine, extra_path: &Path, only_when_flag: Option<&str>) -> PathBuf {
        let condition = match only_when_flag {
            Some(flag) => {
                format!("case \" $* \" in *\" {flag} \"*) ;; *) echo 'no luck'; exit 0 ;; esac")
            }
            None => String::new(),
        };
        write_script(
            m.root.path(),
            "stub-shell",
            &format!(
                "echo 'Welcome back! Last login: yesterday'\n{condition}\nfor last; do :; done\nPATH=\"{}:$PATH\"\neval \"$last\"",
                extra_path.display()
            ),
        )
    }

    #[test]
    fn the_login_shell_is_asked_last_and_noise_is_ignored() {
        let mut m = Machine::new();
        let hidden = m.root.path().join("hidden");
        let program = write_script(&hidden, "claude", "true");
        m.env.shell = Some(stub_shell(&m, &hidden, None));
        assert_eq!(
            m.found(AgentAdapter::ClaudeCode),
            found(&program, AgentFoundVia::LoginShell)
        );
    }

    #[test]
    fn the_login_shell_is_asked_again_as_an_interactive_shell() {
        let mut m = Machine::new();
        let hidden = m.root.path().join("hidden");
        let program = write_script(&hidden, "claude", "true");
        m.env.shell = Some(stub_shell(&m, &hidden, Some("-i")));
        assert_eq!(
            m.found(AgentAdapter::ClaudeCode),
            found(&program, AgentFoundVia::LoginShell)
        );
    }

    #[test]
    fn an_answer_that_is_not_an_executable_path_is_ignored() {
        let mut m = Machine::new();
        // An alias or function answer, and a path that does not exist.
        for answer in [
            "alias claude='/somewhere/claude'",
            "claude",
            "/does/not/exist/claude",
        ] {
            let shell = write_script(
                m.root.path(),
                "answering-shell",
                &format!("echo __GITCRAFT_BEGIN__\necho \"{answer}\"\necho __GITCRAFT_END__"),
            );
            m.env.shell = Some(shell);
            assert_eq!(
                m.found(AgentAdapter::ClaudeCode),
                FindOutcome::NotFound,
                "{answer}"
            );
        }
    }

    #[test]
    fn the_login_shell_is_not_started_when_an_earlier_step_finds_the_program() {
        let mut m = Machine::new();
        let on_path = write_script(&m.bin(), "claude", "true");
        let started = m.root.path().join("shell-started");
        m.env.shell = Some(write_script(
            m.root.path(),
            "tracking-shell",
            &format!("touch {}", started.display()),
        ));
        assert_eq!(
            m.found(AgentAdapter::ClaudeCode),
            found(&on_path, AgentFoundVia::Path)
        );
        assert!(!started.exists());
    }

    #[test]
    fn a_login_shell_that_hangs_is_stopped_and_the_search_ends() {
        let mut m = Machine::new();
        m.env.shell = Some(write_script(m.root.path(), "slow-shell", "sleep 30"));
        m.env.shell_timeout = Duration::from_millis(300);
        let started = Instant::now();
        assert_eq!(m.found(AgentAdapter::ClaudeCode), FindOutcome::NotFound);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn an_unusable_shell_setting_is_skipped() {
        let mut m = Machine::new();
        for shell in [
            PathBuf::from("zsh"),
            m.root.path().join("missing-shell"),
            m.root.path().to_path_buf(),
        ] {
            m.env.shell = Some(shell);
            assert_eq!(m.found(AgentAdapter::ClaudeCode), FindOutcome::NotFound);
        }
    }

    #[test]
    fn reads_the_first_line_of_the_version_output() {
        let m = Machine::new();
        let script = write_script(
            &m.bin(),
            "claude",
            "echo; echo '2.1.332 (Claude Code)'; echo more",
        );
        let env = m.env.child_env(AgentAdapter::ClaudeCode, &[]).unwrap();
        let version = read_version(
            &script,
            &env,
            m.root.path(),
            Duration::from_secs(5),
            &Redactor::default(),
        )
        .unwrap();
        assert_eq!(version, "2.1.332 (Claude Code)");
    }

    #[test]
    fn a_failing_or_silent_version_command_is_an_error() {
        let m = Machine::new();
        let env = m.env.child_env(AgentAdapter::ClaudeCode, &[]).unwrap();
        for body in ["exit 2", "true", "echo broken >&2; exit 1"] {
            let script = write_script(&m.bin(), "claude", body);
            assert!(
                read_version(
                    &script,
                    &env,
                    m.root.path(),
                    Duration::from_secs(5),
                    &Redactor::default()
                )
                .is_err(),
                "{body}"
            );
        }
    }

    #[test]
    fn a_version_command_that_hangs_is_stopped() {
        let m = Machine::new();
        let env = m.env.child_env(AgentAdapter::ClaudeCode, &[]).unwrap();
        let script = write_script(&m.bin(), "claude", "sleep 30");
        let started = Instant::now();
        let err = read_version(
            &script,
            &env,
            m.root.path(),
            Duration::from_millis(300),
            &Redactor::default(),
        )
        .unwrap_err();
        assert!(err.contains("did not finish in time"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn a_very_long_version_line_is_shortened() {
        let m = Machine::new();
        let env = m.env.child_env(AgentAdapter::ClaudeCode, &[]).unwrap();
        let script = write_script(&m.bin(), "claude", &format!("echo {}", "v".repeat(500)));
        let version = read_version(
            &script,
            &env,
            m.root.path(),
            Duration::from_secs(5),
            &Redactor::default(),
        )
        .unwrap();
        assert_eq!(version.chars().count(), 200);
    }

    /// The real zsh and bash with a home of their own. Ignored by default because Linux CI may
    /// not have zsh. Run it on a Mac.
    #[test]
    #[ignore = "runs the real /bin/zsh and /bin/bash"]
    fn real_shells_find_a_program_exported_by_their_profile() {
        for (shell, profile) in [
            ("/bin/zsh", ".zprofile"),
            ("/bin/zsh", ".zshrc"),
            ("/bin/bash", ".bash_profile"),
            ("/bin/bash", ".profile"),
        ] {
            for slow in [false, true] {
                let mut machine = Machine::new();
                let tools = machine.root.path().join("tools");
                fs::create_dir_all(&tools).unwrap();
                let program = write_script(&tools, "claude", "echo ok");
                let env = &mut machine.env;
                env.shell = Some(shell.into());
                env.shell_timeout = Duration::from_secs(5);
                // A slow profile that is still within the time limit, or one well over it.
                let wait = if slow { "sleep 30\n" } else { "sleep 1\n" };
                fs::write(
                    env.home.as_ref().unwrap().join(profile),
                    format!(
                        "echo 'Welcome back'\n{wait}export PATH=\"{}:$PATH\"\n",
                        tools.display()
                    ),
                )
                .unwrap();
                let started = std::time::Instant::now();
                let outcome = find_binary(AgentAdapter::ClaudeCode, None, env);
                let took = started.elapsed();
                println!("{shell} {profile} slow={slow}: {outcome:?} in {took:?}");
                if slow {
                    assert_eq!(outcome, FindOutcome::NotFound);
                    assert!(took < Duration::from_secs(14), "{took:?}");
                } else {
                    assert_eq!(
                        outcome,
                        found(&program, AgentFoundVia::LoginShell),
                        "{shell} {profile}"
                    );
                }
            }
        }
    }
}
