//! Workspace configuration (`.gitcraft/workspace.toml` + local override at
//! `<git-common-dir>/gitcraft/workspace.toml`) and explicit user trust records.
//!
//! Repo-committed `.gitcraft/workspace.toml` files can define shell commands (`default_command`,
//! `[setup]`, `[teardown]`, `[services.<name>]`). Before executing any command from a repo
//! config, callers must check `WorkspaceConfig::requires_trust` / `is_trusted`, which is keyed
//! by both the canonical repository root path and the SHA-256 digest of the repo config file.

use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    os::unix::{fs::OpenOptionsExt, io::AsRawFd},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

use crate::{validation::canonical_or_given, GitCraftError};

/// Default port stride between adjacent workspace slots.
pub const DEFAULT_PORT_STRIDE: u16 = 10;

/// Maximum size for a `workspace.toml` file (1 MiB).
const MAX_CONFIG_BYTES: u64 = 1024 * 1024;

const TRUST_SCHEMA_VERSION: u32 = 1;
const TRUST_FILE_NAME: &str = "workspace-trust.json";
const LOCK_FILE_NAME: &str = "workspaces.lock";
const REPO_CONFIG_DIR: &str = ".gitcraft";
const REPO_CONFIG_REL_PATH: &str = ".gitcraft/workspace.toml";
const LOCAL_OVERRIDE_FILE_NAME: &str = "workspace.toml";

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// One configured service in `workspace.toml` (`[services.<name>]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceServiceConfig {
    pub name: String,
    pub cmd: String,
    pub base_port: Option<u16>,
    pub stride: Option<u16>,
    pub port_env: String,
    pub ready_path: Option<String>,
    pub open_url: Option<String>,
}

/// One command defined directly in the repository's `.gitcraft/workspace.toml` (before any
/// local override is applied), displayed in the trust confirmation sheet so local overrides
/// cannot hide unseen repo commands covered by `repo_config_hash`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceRepoCommand {
    pub label: String,
    pub command: String,
}

/// Merged workspace configuration for a worktree, together with trust metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceConfig {
    pub default_command: Option<String>,
    pub port_stride: u16,
    pub setup_cmd: Option<String>,
    pub teardown_cmd: Option<String>,
    pub services: Vec<WorkspaceServiceConfig>,
    pub has_repo_config: bool,
    pub has_local_override: bool,
    /// SHA-256 hex digest of `<worktree>/.gitcraft/workspace.toml`, if present.
    pub repo_config_hash: Option<String>,
    /// All executable commands defined in `<worktree>/.gitcraft/workspace.toml` (pre-override).
    pub repo_commands: Vec<WorkspaceRepoCommand>,
    /// True when the repo's `.gitcraft/workspace.toml` defines executable commands and has not
    /// been explicitly trusted for this repo path + SHA-256 hash.
    pub requires_trust: bool,
    /// True when no repo commands need trust, or the current repo path + SHA-256 hash is trusted.
    pub is_trusted: bool,
}

impl Default for WorkspaceConfig {
    fn default() -> Self {
        Self {
            default_command: None,
            port_stride: DEFAULT_PORT_STRIDE,
            setup_cmd: None,
            teardown_cmd: None,
            services: Vec::new(),
            has_repo_config: false,
            has_local_override: false,
            repo_config_hash: None,
            repo_commands: Vec::new(),
            requires_trust: false,
            is_trusted: true,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawWorkspaceConfig {
    default_command: Option<String>,
    port_stride: Option<u16>,
    setup: Option<RawCommandSection>,
    teardown: Option<RawCommandSection>,
    #[serde(default)]
    services: BTreeMap<String, RawServiceConfig>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCommandSection {
    cmd: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawServiceConfig {
    cmd: String,
    base_port: Option<u16>,
    stride: Option<u16>,
    port_env: Option<String>,
    ready_path: Option<String>,
    open_url: Option<String>,
}

impl RawWorkspaceConfig {
    fn collect_commands(&self) -> Vec<WorkspaceRepoCommand> {
        let mut out = Vec::new();
        if let Some(cmd) = self
            .default_command
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.push(WorkspaceRepoCommand {
                label: "Default terminal".to_owned(),
                command: cmd.to_owned(),
            });
        }
        if let Some(cmd) = self
            .setup
            .as_ref()
            .map(|s| s.cmd.trim())
            .filter(|s| !s.is_empty())
        {
            out.push(WorkspaceRepoCommand {
                label: "Setup".to_owned(),
                command: cmd.to_owned(),
            });
        }
        for (name, svc) in &self.services {
            let cmd = svc.cmd.trim();
            if !cmd.is_empty() {
                out.push(WorkspaceRepoCommand {
                    label: format!("Service: {name}"),
                    command: cmd.to_owned(),
                });
            }
        }
        if let Some(cmd) = self
            .teardown
            .as_ref()
            .map(|s| s.cmd.trim())
            .filter(|s| !s.is_empty())
        {
            out.push(WorkspaceRepoCommand {
                label: "Teardown".to_owned(),
                command: cmd.to_owned(),
            });
        }
        out
    }
}

/// Loads and merges `<worktree>/.gitcraft/workspace.toml` with the optional local override at
/// `<common_dir>/gitcraft/workspace.toml`, and evaluates trust against `repo_root`.
pub fn load_config(
    worktree_path: &Path,
    common_dir: &Path,
    repo_root: &Path,
) -> Result<WorkspaceConfig, GitCraftError> {
    let repo_dir = worktree_path.join(REPO_CONFIG_DIR);
    let repo_path = worktree_path.join(REPO_CONFIG_REL_PATH);
    let local_path = common_dir.join("gitcraft").join(LOCAL_OVERRIDE_FILE_NAME);

    // Reject a symlinked `.gitcraft` directory before touching `.gitcraft/workspace.toml`.
    if let Ok(meta) = fs::symlink_metadata(&repo_dir) {
        if meta.file_type().is_symlink() {
            return Err(GitCraftError::message(format!(
                "refusing to read {REPO_CONFIG_REL_PATH}: {REPO_CONFIG_DIR} must not be a symlink"
            )));
        }
    }

    let (repo_raw, repo_hash) = match read_safe_regular_file(&repo_path, REPO_CONFIG_REL_PATH)? {
        Some(bytes) => {
            let hash = sha256_hex(&bytes);
            let text = std::str::from_utf8(&bytes).map_err(|err| {
                GitCraftError::message(format!("{REPO_CONFIG_REL_PATH} is not valid UTF-8: {err}"))
            })?;
            let parsed = parse_raw_config(text, REPO_CONFIG_REL_PATH)?;
            (Some(parsed), Some(hash))
        }
        None => (None, None),
    };

    let local_raw = match read_safe_regular_file(&local_path, "local workspace.toml")? {
        Some(bytes) => {
            let text = std::str::from_utf8(&bytes).map_err(|err| {
                GitCraftError::message(format!(
                    "local workspace.toml override is not valid UTF-8: {err}"
                ))
            })?;
            let parsed = parse_raw_config(text, "local workspace.toml")?;
            Some(parsed)
        }
        None => None,
    };

    let has_repo_config = repo_raw.is_some();
    let has_local_override = local_raw.is_some();
    let repo_commands = repo_raw
        .as_ref()
        .map(RawWorkspaceConfig::collect_commands)
        .unwrap_or_default();
    let has_repo_commands = !repo_commands.is_empty();

    let mut default_command: Option<String> = None;
    let mut port_stride: u16 = DEFAULT_PORT_STRIDE;
    let mut setup_cmd: Option<String> = None;
    let mut teardown_cmd: Option<String> = None;
    let mut services: BTreeMap<String, WorkspaceServiceConfig> = BTreeMap::new();

    for raw in [repo_raw, local_raw].into_iter().flatten() {
        if let Some(cmd) = trim_non_empty(raw.default_command) {
            default_command = Some(cmd);
        }
        if let Some(stride) = raw.port_stride {
            port_stride = stride;
        }
        if let Some(setup) = raw.setup {
            if let Some(cmd) = trim_non_empty(Some(setup.cmd)) {
                setup_cmd = Some(cmd);
            }
        }
        if let Some(teardown) = raw.teardown {
            if let Some(cmd) = trim_non_empty(Some(teardown.cmd)) {
                teardown_cmd = Some(cmd);
            }
        }
        for (name, svc) in raw.services {
            let built = build_service_config(&name, svc)?;
            services.insert(name, built);
        }
    }

    // Verify no two merged services share the same `port_env`.
    let mut seen_port_envs: HashSet<&str> = HashSet::new();
    for svc in services.values() {
        if !seen_port_envs.insert(svc.port_env.as_str()) {
            return Err(GitCraftError::message(format!(
                "duplicate port_env '{}' across workspace services",
                svc.port_env
            )));
        }
    }

    let is_trusted = if !has_repo_commands {
        true
    } else if let Some(ref hash) = repo_hash {
        is_config_trusted(common_dir, repo_root, hash)?
    } else {
        true
    };
    let requires_trust = has_repo_commands && !is_trusted;

    Ok(WorkspaceConfig {
        default_command,
        port_stride,
        setup_cmd,
        teardown_cmd,
        services: services.into_values().collect(),
        has_repo_config,
        has_local_override,
        repo_config_hash: repo_hash,
        repo_commands,
        requires_trust,
        is_trusted,
    })
}

/// Opens `path` non-blockingly without following symlinks (`O_NOFOLLOW | O_NONBLOCK`), verifies
/// it is a regular file (so FIFOs/sockets/devices never block on open), and reads at most
/// `MAX_CONFIG_BYTES`. Returns `Ok(None)` when the file does not exist.
fn read_safe_regular_file(path: &Path, label: &str) -> Result<Option<Vec<u8>>, GitCraftError> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) if err.raw_os_error() == Some(libc::ELOOP) => {
            return Err(GitCraftError::message(format!(
                "refusing to read {label}: file must not be a symlink"
            )));
        }
        Err(err) => {
            return Err(GitCraftError::message(format!(
                "could not read {label}: {err}"
            )));
        }
    };

    let meta = file
        .metadata()
        .map_err(|err| GitCraftError::message(format!("could not inspect {label}: {err}")))?;
    if !meta.is_file() {
        return Err(GitCraftError::message(format!(
            "refusing to read {label}: must be a regular file"
        )));
    }

    let mut bytes = Vec::new();
    file.take(MAX_CONFIG_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|err| GitCraftError::message(format!("could not read {label}: {err}")))?;
    if bytes.len() as u64 > MAX_CONFIG_BYTES {
        return Err(GitCraftError::message(format!(
            "{label} exceeds maximum size of {MAX_CONFIG_BYTES} bytes"
        )));
    }
    Ok(Some(bytes))
}

fn parse_raw_config(text: &str, label: &str) -> Result<RawWorkspaceConfig, GitCraftError> {
    let raw: RawWorkspaceConfig = toml::from_str(text)
        .map_err(|err| GitCraftError::message(format!("invalid {label}: {err}")))?;
    if raw.port_stride == Some(0) {
        return Err(GitCraftError::message(format!(
            "invalid {label}: port_stride must be at least 1"
        )));
    }
    for (name, svc) in &raw.services {
        if name.trim().is_empty() {
            return Err(GitCraftError::message(format!(
                "invalid {label}: service name cannot be empty"
            )));
        }
        if svc.cmd.trim().is_empty() {
            return Err(GitCraftError::message(format!(
                "invalid {label}: service '{name}' cmd cannot be empty"
            )));
        }
        if svc.base_port == Some(0) {
            return Err(GitCraftError::message(format!(
                "invalid {label}: service '{name}' base_port must be non-zero"
            )));
        }
        if svc.stride == Some(0) {
            return Err(GitCraftError::message(format!(
                "invalid {label}: service '{name}' stride must be at least 1"
            )));
        }
        if let Some(ref env_name) = svc.port_env {
            let trimmed = env_name.trim();
            if !is_valid_env_name(trimmed) {
                return Err(GitCraftError::message(format!(
                    "invalid {label}: service '{name}' port_env '{env_name}' is not a valid environment variable name"
                )));
            }
            if is_reserved_env_name(trimmed) {
                return Err(GitCraftError::message(format!(
                    "invalid {label}: service '{name}' port_env '{trimmed}' is reserved"
                )));
            }
        }
        if let Some(ref url) = svc.open_url {
            let trimmed = url.trim();
            if !trimmed.is_empty() && !is_allowed_open_url(trimmed) {
                return Err(GitCraftError::message(format!(
                    "invalid {label}: service '{name}' open_url must use http:// or https://"
                )));
            }
        }
    }
    Ok(raw)
}

fn build_service_config(
    name: &str,
    svc: RawServiceConfig,
) -> Result<WorkspaceServiceConfig, GitCraftError> {
    let port_env = match trim_non_empty(svc.port_env) {
        Some(custom) => custom,
        None => default_port_env(name),
    };
    Ok(WorkspaceServiceConfig {
        name: name.to_owned(),
        cmd: svc.cmd.trim().to_owned(),
        base_port: svc.base_port,
        stride: svc.stride,
        port_env,
        ready_path: trim_non_empty(svc.ready_path),
        open_url: trim_non_empty(svc.open_url),
    })
}

fn trim_non_empty(value: Option<String>) -> Option<String> {
    value.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

/// Derives `<SERVICE>_PORT` from a service name, uppercasing ASCII letters/digits and mapping
/// separators to `_`.
pub fn default_port_env(service_name: &str) -> String {
    let mut out = String::with_capacity(service_name.len() + 5);
    let mut prev_underscore = false;
    for ch in service_name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_uppercase());
            prev_underscore = false;
        } else if !prev_underscore && !out.is_empty() {
            out.push('_');
            prev_underscore = true;
        }
    }
    while out.ends_with('_') {
        out.pop();
    }
    if out.is_empty() || out.as_bytes()[0].is_ascii_digit() {
        out.insert_str(0, "SERVICE_");
    }
    out.push_str("_PORT");
    out
}

fn is_valid_env_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return false;
    }
    bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn is_reserved_env_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    if upper.starts_with("GITCRAFT_")
        || upper.starts_with("DYLD_")
        || upper.starts_with("LD_")
        || upper.starts_with("GIT_")
        || upper.starts_with("SSH_")
    {
        return true;
    }
    matches!(
        upper.as_str(),
        "COMPOSE_PROJECT_NAME"
            | "PATH"
            | "HOME"
            | "SHELL"
            | "USER"
            | "LOGNAME"
            | "TMPDIR"
            | "PWD"
            | "OLDPWD"
            | "IFS"
            | "ENV"
            | "BASH_ENV"
            | "ZDOTDIR"
            | "GH_TOKEN"
            | "GITHUB_TOKEN"
    )
}

fn is_allowed_open_url(url: &str) -> bool {
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let lower = url.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

// ---------------------------------------------------------------------------------------
// Persistent trust records (`<common-dir>/gitcraft/workspace-trust.json`)

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TrustFile {
    schema_version: u32,
    #[serde(default)]
    entries: Vec<TrustedConfigEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TrustedConfigEntry {
    repo_path: String,
    sha256: String,
    trusted_at_ms: u64,
}

fn trust_file_path(common_dir: &Path) -> PathBuf {
    common_dir.join("gitcraft").join(TRUST_FILE_NAME)
}

fn is_valid_sha256_hex(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Returns true if `(canonical(repo_root), sha256)` has been explicitly trusted.
pub fn is_config_trusted(
    common_dir: &Path,
    repo_root: &Path,
    sha256: &str,
) -> Result<bool, GitCraftError> {
    let path = trust_file_path(common_dir);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(false),
        Err(err) => {
            return Err(GitCraftError::message(format!(
                "could not read workspace trust store: {err}"
            )));
        }
    };
    let value: serde_json::Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        // A corrupt trust file must fail closed (untrusted).
        Err(_) => return Ok(false),
    };
    if let Some(version) = value
        .get("schema_version")
        .and_then(serde_json::Value::as_u64)
    {
        if version > u64::from(TRUST_SCHEMA_VERSION) {
            return Ok(false);
        }
    }
    let parsed: TrustFile = match serde_json::from_value(value) {
        Ok(file) => file,
        Err(_) => return Ok(false),
    };
    let key = canonical_or_given(repo_root).to_string_lossy().into_owned();
    Ok(parsed
        .entries
        .iter()
        .any(|entry| entry.repo_path == key && entry.sha256 == sha256))
}

/// Records explicit user trust for `repo_root` + `sha256` (replacing any previously trusted
/// hash for the same `repo_root`).
pub fn trust_config(
    common_dir: &Path,
    repo_root: &Path,
    sha256: &str,
) -> Result<(), GitCraftError> {
    let normalized = sha256.trim().to_ascii_lowercase();
    if !is_valid_sha256_hex(&normalized) {
        return Err(GitCraftError::message(
            "workspace config hash must be a 64-character SHA-256 hex digest",
        ));
    }

    let _lock = acquire_workspace_lock(common_dir)?;
    let path = trust_file_path(common_dir);
    let mut file = read_trust_file_for_update(&path)?;
    let key = canonical_or_given(repo_root).to_string_lossy().into_owned();
    file.entries.retain(|entry| entry.repo_path != key);
    file.entries.push(TrustedConfigEntry {
        repo_path: key,
        sha256: normalized,
        trusted_at_ms: now_ms(),
    });
    let bytes = serde_json::to_vec_pretty(&file).map_err(GitCraftError::from_display)?;
    write_atomic(&path, &bytes)
}

/// Revokes any stored trust entry for `repo_root`.
pub fn revoke_trust(common_dir: &Path, repo_root: &Path) -> Result<(), GitCraftError> {
    let _lock = acquire_workspace_lock(common_dir)?;
    let path = trust_file_path(common_dir);
    if !path.exists() {
        return Ok(());
    }
    let mut file = read_trust_file_for_update(&path)?;
    let key = canonical_or_given(repo_root).to_string_lossy().into_owned();
    let before = file.entries.len();
    file.entries.retain(|entry| entry.repo_path != key);
    if file.entries.len() != before {
        let bytes = serde_json::to_vec_pretty(&file).map_err(GitCraftError::from_display)?;
        write_atomic(&path, &bytes)?;
    }
    Ok(())
}

fn read_trust_file_for_update(path: &Path) -> Result<TrustFile, GitCraftError> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == ErrorKind::NotFound => {
            return Ok(TrustFile {
                schema_version: TRUST_SCHEMA_VERSION,
                entries: Vec::new(),
            });
        }
        Err(err) => {
            return Err(GitCraftError::message(format!(
                "could not read workspace trust store: {err}"
            )));
        }
    };
    let value: serde_json::Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(_) => {
            return Ok(TrustFile {
                schema_version: TRUST_SCHEMA_VERSION,
                entries: Vec::new(),
            });
        }
    };
    let version = value
        .get("schema_version")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(u64::from(TRUST_SCHEMA_VERSION));
    if version > u64::from(TRUST_SCHEMA_VERSION) {
        return Err(GitCraftError::message(
            "workspace-trust.json was created by a newer version of GitCraft and was left unchanged",
        ));
    }
    match serde_json::from_value(value) {
        Ok(file) => Ok(file),
        Err(_) => Ok(TrustFile {
            schema_version: TRUST_SCHEMA_VERSION,
            entries: Vec::new(),
        }),
    }
}

// ---------------------------------------------------------------------------------------
// Shared workspace file-locking and atomic write helpers

pub(crate) struct WorkspaceLockGuard {
    file: File,
}

impl Drop for WorkspaceLockGuard {
    fn drop(&mut self) {
        // SAFETY: `self.file` owns a valid open file descriptor for the lifetime of the guard.
        unsafe { libc::flock(self.file.as_raw_fd(), libc::LOCK_UN) };
    }
}

pub(crate) fn acquire_workspace_lock(
    common_dir: &Path,
) -> Result<WorkspaceLockGuard, GitCraftError> {
    let dir = common_dir.join("gitcraft");
    fs::create_dir_all(&dir).map_err(GitCraftError::from_display)?;
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(LOCK_FILE_NAME))
        .map_err(GitCraftError::from_display)?;
    loop {
        // SAFETY: `file` is open and valid.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } == 0 {
            break;
        }
        let err = std::io::Error::last_os_error();
        if err.kind() == ErrorKind::Interrupted {
            continue;
        }
        return Err(GitCraftError::message(format!(
            "could not acquire workspace metadata lock: {err}"
        )));
    }
    Ok(WorkspaceLockGuard { file })
}

pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), GitCraftError> {
    let dir = path
        .parent()
        .ok_or_else(|| GitCraftError::message("target path has no parent directory"))?;
    fs::create_dir_all(dir).map_err(GitCraftError::from_display)?;
    let tmp = dir.join(format!(
        ".tmp-ws-{}-{}",
        std::process::id(),
        TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&tmp, path)?;
        if let Ok(dir_file) = File::open(dir) {
            let _ = dir_file.sync_all();
        }
        Ok(())
    })();
    if let Err(err) = result {
        let _ = fs::remove_file(&tmp);
        return Err(GitCraftError::message(format!(
            "could not write {}: {err}",
            path.display()
        )));
    }
    Ok(())
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------------------
// Self-contained SHA-256 (FIPS 180-4)

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// Computes the lowercase hex SHA-256 digest of `data`.
pub fn sha256_hex(data: &[u8]) -> String {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((data.len() + 9 + 63) & !63);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for block_start in (0..padded.len()).step_by(64) {
        let chunk = &padded[block_start..block_start + 64];
        let mut w = [0u32; 64];
        for (i, slot) in w.iter_mut().take(16).enumerate() {
            let off = i * 4;
            *slot =
                u32::from_be_bytes([chunk[off], chunk[off + 1], chunk[off + 2], chunk[off + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut hex = String::with_capacity(64);
    for word in h {
        use std::fmt::Write as _;
        let _ = write!(hex, "{word:08x}");
    }
    hex
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn sha256_matches_nist_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn default_port_env_sanitizes_service_names() {
        assert_eq!(default_port_env("web"), "WEB_PORT");
        assert_eq!(default_port_env("api-server"), "API_SERVER_PORT");
        assert_eq!(default_port_env("worker.1"), "WORKER_1_PORT");
        assert_eq!(default_port_env("123svc"), "SERVICE_123SVC_PORT");
    }

    #[test]
    fn loads_defaults_when_no_config_exists() {
        let dir = tempfile::tempdir().unwrap();
        let common = dir.path().join(".git");
        fs::create_dir_all(&common).unwrap();

        let cfg = load_config(dir.path(), &common, dir.path()).unwrap();
        assert!(!cfg.has_repo_config);
        assert!(!cfg.has_local_override);
        assert_eq!(cfg.port_stride, DEFAULT_PORT_STRIDE);
        assert!(cfg.services.is_empty());
        assert!(!cfg.requires_trust);
        assert!(cfg.is_trusted);
        assert!(cfg.repo_config_hash.is_none());
    }

    #[test]
    fn parses_repo_config_merges_local_override_and_enforces_trust() {
        let dir = tempfile::tempdir().unwrap();
        let common = dir.path().join(".git");
        fs::create_dir_all(dir.path().join(".gitcraft")).unwrap();
        fs::create_dir_all(common.join("gitcraft")).unwrap();

        let repo_toml = r#"
default_command = "opencode"
port_stride = 20

[setup]
cmd = "npm ci"

[teardown]
cmd = "docker compose down"

[services.web]
cmd = "npm run dev"
base_port = 3000
port_env = "PORT"
ready_path = "/health"
open_url = "http://localhost:{port}"

[services.api]
cmd = "cargo run"
base_port = 8000
"#;
        fs::write(dir.path().join(".gitcraft/workspace.toml"), repo_toml).unwrap();

        let local_toml = r#"
default_command = "claude"

[services.web]
cmd = "pnpm dev"
base_port = 3100
ready_path = "/ready"

[services.worker]
cmd = "cargo run --bin worker"
"#;
        fs::write(common.join("gitcraft/workspace.toml"), local_toml).unwrap();

        let cfg = load_config(dir.path(), &common, dir.path()).unwrap();
        assert!(cfg.has_repo_config);
        assert!(cfg.has_local_override);
        assert_eq!(cfg.default_command.as_deref(), Some("claude"));
        assert_eq!(cfg.port_stride, 20);
        assert_eq!(cfg.setup_cmd.as_deref(), Some("npm ci"));
        assert_eq!(cfg.teardown_cmd.as_deref(), Some("docker compose down"));
        assert!(cfg.requires_trust);
        assert!(!cfg.is_trusted);
        let hash = cfg.repo_config_hash.clone().unwrap();
        assert_eq!(hash.len(), 64);

        // Services sorted alphabetically by name: api, web, worker.
        assert_eq!(cfg.services.len(), 3);
        assert_eq!(cfg.services[0].name, "api");
        assert_eq!(cfg.services[0].port_env, "API_PORT");
        assert_eq!(cfg.services[0].base_port, Some(8000));
        assert_eq!(cfg.services[1].name, "web");
        assert_eq!(cfg.services[1].cmd, "pnpm dev");
        assert_eq!(cfg.services[1].base_port, Some(3100));
        assert_eq!(cfg.services[1].port_env, "WEB_PORT");
        assert_eq!(cfg.services[1].ready_path.as_deref(), Some("/ready"));
        assert_eq!(cfg.services[2].name, "worker");
        assert_eq!(cfg.services[2].base_port, None);

        // Trusting the repo config hash clears `requires_trust`.
        trust_config(&common, dir.path(), &hash).unwrap();
        let trusted = load_config(dir.path(), &common, dir.path()).unwrap();
        assert!(!trusted.requires_trust);
        assert!(trusted.is_trusted);

        // Modifying the repo config invalidates trust immediately.
        fs::write(
            dir.path().join(".gitcraft/workspace.toml"),
            format!("{repo_toml}\n# modified\n"),
        )
        .unwrap();
        let after_edit = load_config(dir.path(), &common, dir.path()).unwrap();
        assert!(after_edit.requires_trust);
        assert!(!after_edit.is_trusted);
        assert_ne!(after_edit.repo_config_hash.as_deref(), Some(hash.as_str()));

        // Moving/copying the repo to another path invalidates trust for the old hash too.
        let other_root = tempfile::tempdir().unwrap();
        assert!(!is_config_trusted(&common, other_root.path(), &hash).unwrap());

        // Revoking trust works cleanly.
        revoke_trust(&common, dir.path()).unwrap();
        assert!(!is_config_trusted(&common, dir.path(), &hash).unwrap());
    }

    #[test]
    fn local_override_alone_does_not_require_trust() {
        let dir = tempfile::tempdir().unwrap();
        let common = dir.path().join(".git");
        fs::create_dir_all(common.join("gitcraft")).unwrap();

        fs::write(
            common.join("gitcraft/workspace.toml"),
            "default_command = \"opencode\"\n",
        )
        .unwrap();

        let cfg = load_config(dir.path(), &common, dir.path()).unwrap();
        assert!(!cfg.has_repo_config);
        assert!(cfg.has_local_override);
        assert!(!cfg.requires_trust);
        assert!(cfg.is_trusted);
        assert_eq!(cfg.default_command.as_deref(), Some("opencode"));
    }

    #[test]
    fn rejects_symlinks_reserved_env_names_and_disallowed_url_schemes() {
        let dir = tempfile::tempdir().unwrap();
        let common = dir.path().join(".git");
        fs::create_dir_all(&common).unwrap();

        // Symlinked workspace.toml file.
        let external = tempfile::tempdir().unwrap();
        let secret_file = external.path().join("outside.toml");
        fs::write(&secret_file, "default_command = \"echo pwn\"\n").unwrap();
        fs::create_dir_all(dir.path().join(".gitcraft")).unwrap();
        symlink(&secret_file, dir.path().join(".gitcraft/workspace.toml")).unwrap();
        let err = load_config(dir.path(), &common, dir.path()).unwrap_err();
        assert!(err.to_string().contains("symlink"));

        // Symlinked .gitcraft directory.
        fs::remove_dir_all(dir.path().join(".gitcraft")).unwrap();
        symlink(external.path(), dir.path().join(".gitcraft")).unwrap();
        let err = load_config(dir.path(), &common, dir.path()).unwrap_err();
        assert!(err.to_string().contains("symlink"));

        // Reserved port_env (PATH / GITCRAFT_*).
        fs::remove_file(dir.path().join(".gitcraft")).unwrap();
        fs::create_dir_all(dir.path().join(".gitcraft")).unwrap();
        fs::write(
            dir.path().join(".gitcraft/workspace.toml"),
            "[services.web]\ncmd = \"npm dev\"\nport_env = \"PATH\"\n",
        )
        .unwrap();
        assert!(load_config(dir.path(), &common, dir.path()).is_err());

        // Duplicate port_env across services.
        fs::write(
            dir.path().join(".gitcraft/workspace.toml"),
            "[services.a]\ncmd = \"a\"\nport_env = \"APP_PORT\"\n[services.b]\ncmd = \"b\"\nport_env = \"APP_PORT\"\n",
        )
        .unwrap();
        assert!(load_config(dir.path(), &common, dir.path()).is_err());

        // Disallowed open_url scheme.
        fs::write(
            dir.path().join(".gitcraft/workspace.toml"),
            "[services.web]\ncmd = \"npm dev\"\nopen_url = \"file:///etc/passwd\"\n",
        )
        .unwrap();
        assert!(load_config(dir.path(), &common, dir.path()).is_err());
    }

    #[test]
    fn trust_store_handles_invalid_hash_and_large_schema_version() {
        let dir = tempfile::tempdir().unwrap();
        let common = dir.path().join(".git");
        let gc = common.join("gitcraft");
        fs::create_dir_all(&gc).unwrap();

        assert!(trust_config(&common, dir.path(), "not-a-sha256").is_err());

        // 2^32 would wrap to 0 if cast to u32; must be treated as newer schema version.
        fs::write(
            gc.join(TRUST_FILE_NAME),
            r#"{"schema_version":4294967296,"entries":[]}"#,
        )
        .unwrap();
        let hash = sha256_hex(b"test");
        assert!(!is_config_trusted(&common, dir.path(), &hash).unwrap());
        assert!(trust_config(&common, dir.path(), &hash).is_err());
    }
}
