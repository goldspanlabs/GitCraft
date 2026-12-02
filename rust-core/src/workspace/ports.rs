//! Collision-checked port allocation and standard workspace environment variables.
//!
//! For each configured service with a `base_port`, the preferred port for a workspace at `slot`
//! is `base_port + slot * stride`. Before assigning a port, we verify it is not already
//! reserved by another workspace/service in the same repository and that a live TCP bind probe
//! succeeds on loopback (`127.0.0.1`, plus `[::1]` when IPv6 loopback is enabled).

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::ErrorKind,
    net::{Ipv4Addr, Ipv6Addr, TcpListener},
    path::Path,
};

use crate::{
    workspace::config::{sha256_hex, WorkspaceConfig, WorkspaceServiceConfig},
    EnvVar, GitCraftError,
};

/// Maximum number of sequential fallback ports to probe if the preferred port is occupied.
const MAX_PORT_PROBE_ATTEMPTS: u16 = 256;

/// One port allocated for a service in a workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllocatedServicePort {
    pub service_name: String,
    pub port_env: String,
    pub port: u16,
    pub ready_path: Option<String>,
    pub open_url: Option<String>,
}

/// Live TCP availability probe.
///
/// Checks both loopback (`127.0.0.1`, `[::1]`) and wildcard (`0.0.0.0`, `[::]`) addresses.
/// Probing wildcard bindings is critical on macOS/BSD where `SO_REUSEADDR` (enabled by Rust's
/// `TcpListener::bind`) allows binding `127.0.0.1:port` even while another process is actively
/// listening on `0.0.0.0:port` or `[::]:port`.
pub fn is_loopback_port_available(port: u16) -> bool {
    if port == 0 {
        return false;
    }
    if TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_err() {
        return false;
    }
    if TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).is_err() {
        return false;
    }
    if !is_ipv6_addr_available(Ipv6Addr::LOCALHOST, port) {
        return false;
    }
    if !is_ipv6_addr_available(Ipv6Addr::UNSPECIFIED, port) {
        return false;
    }
    true
}

fn is_ipv6_addr_available(addr: Ipv6Addr, port: u16) -> bool {
    match TcpListener::bind((addr, port)) {
        Ok(_listener) => true,
        // On hosts/containers with IPv6 disabled, ignore AddrNotAvailable/Unsupported/EAFNOSUPPORT.
        Err(err)
            if matches!(
                err.kind(),
                ErrorKind::AddrNotAvailable | ErrorKind::Unsupported
            ) || err.raw_os_error() == Some(libc::EAFNOSUPPORT) =>
        {
            true
        }
        Err(_) => false,
    }
}

/// Allocates collision-checked ports for `config.services` at `slot`, retaining any previously
/// persisted port in `persisted` (so a workspace's own running listener does not trigger a
/// reallocation) and updating `reserved` so subsequent workspaces never collide.
pub fn allocate_ports(
    slot: u32,
    config: &WorkspaceConfig,
    persisted: &BTreeMap<String, u16>,
    reserved: &mut HashSet<u16>,
) -> Result<Vec<AllocatedServicePort>, GitCraftError> {
    allocate_ports_with_probe(
        slot,
        config,
        persisted,
        reserved,
        is_loopback_port_available,
    )
}

/// Testable port allocator accepting a custom availability probe.
pub(crate) fn allocate_ports_with_probe(
    slot: u32,
    config: &WorkspaceConfig,
    persisted: &BTreeMap<String, u16>,
    reserved: &mut HashSet<u16>,
    mut is_free: impl FnMut(u16) -> bool,
) -> Result<Vec<AllocatedServicePort>, GitCraftError> {
    // First pass: reserve all valid persisted ports owned by this workspace's services so an
    // alphabetically earlier newly added service cannot steal a later service's persisted port.
    let mut owned_by_service: HashMap<&str, u16> = HashMap::new();
    for service in &config.services {
        if service.base_port.is_none() {
            continue;
        }
        if let Some(&existing) = persisted.get(&service.name) {
            if existing > 0 {
                owned_by_service.insert(service.name.as_str(), existing);
                reserved.insert(existing);
            }
        }
    }

    let mut allocated = Vec::new();
    for service in &config.services {
        let Some(base_port) = service.base_port else {
            continue;
        };
        let stride = service.stride.unwrap_or(config.port_stride).max(1);
        // Validate `preferred_port` even if a persisted port exists, so overflow configs surface.
        let preferred = preferred_port(base_port, slot, stride)?;
        let port = if let Some(&existing) = owned_by_service.get(service.name.as_str()) {
            existing
        } else {
            find_available_port(preferred, reserved, &mut is_free).ok_or_else(|| {
                GitCraftError::message(format!(
                    "could not allocate a free TCP port for service '{}' starting at {}",
                    service.name, preferred
                ))
            })?
        };
        reserved.insert(port);
        allocated.push(AllocatedServicePort {
            service_name: service.name.clone(),
            port_env: service.port_env.clone(),
            port,
            ready_path: service.ready_path.clone(),
            open_url: resolve_open_url(service, port),
        });
    }
    Ok(allocated)
}

fn preferred_port(base_port: u16, slot: u32, stride: u16) -> Result<u16, GitCraftError> {
    let offset = slot
        .checked_mul(u32::from(stride))
        .and_then(|v| u32::from(base_port).checked_add(v))
        .ok_or_else(|| {
            GitCraftError::message(format!(
                "port calculation overflow for base_port {base_port}, slot {slot}, stride {stride}"
            ))
        })?;
    u16::try_from(offset).map_err(|_| {
        GitCraftError::message(format!(
            "calculated port {offset} exceeds maximum TCP port 65535"
        ))
    })
}

fn find_available_port(
    preferred: u16,
    reserved: &HashSet<u16>,
    is_free: &mut impl FnMut(u16) -> bool,
) -> Option<u16> {
    for delta in 0..MAX_PORT_PROBE_ATTEMPTS {
        let Some(candidate) = preferred.checked_add(delta) else {
            break;
        };
        if candidate == 0 || reserved.contains(&candidate) {
            continue;
        }
        if is_free(candidate) {
            return Some(candidate);
        }
    }
    None
}

fn resolve_open_url(service: &WorkspaceServiceConfig, port: u16) -> Option<String> {
    match &service.open_url {
        Some(template) => Some(template.replace("{port}", &port.to_string())),
        None => Some(format!("http://localhost:{port}")),
    }
}

/// Derives a stable human-readable workspace name from its worktree path.
pub fn workspace_name_for_path(worktree_path: &Path, slot: u32) -> String {
    worktree_path
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("workspace-{slot}"))
}

/// Builds a Docker Compose-compatible `COMPOSE_PROJECT_NAME` (`[a-z0-9][a-z0-9_-]*`) unique
/// per canonical repository root + workspace slot (includes an 8-char SHA-256 path digest so
/// different repos with the same folder basename never collide).
pub fn compose_project_name(repo_root: &Path, slot: u32) -> String {
    let raw = repo_root
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("gitcraft");
    let mut slug = String::with_capacity(raw.len());
    let mut prev_sep = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_sep = false;
        } else if !prev_sep && !slug.is_empty() {
            slug.push('-');
            prev_sep = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() || !slug.as_bytes()[0].is_ascii_alphanumeric() {
        slug = "gitcraft".to_owned();
    }
    let path_digest = sha256_hex(repo_root.to_string_lossy().as_bytes());
    let short_hash = &path_digest[..8];
    format!("{slug}-{short_hash}-ws-{slot}")
}

/// Builds the standard environment variables injected into every terminal, setup, service, and
/// teardown process for a workspace. Never includes credentials or service tokens.
pub fn build_workspace_env(
    slot: u32,
    workspace_name: &str,
    worktree_path: &Path,
    repo_root: &Path,
    ports: &[AllocatedServicePort],
) -> Vec<EnvVar> {
    let mut env = Vec::with_capacity(5 + ports.len());
    env.push(EnvVar {
        name: "GITCRAFT_WORKSPACE_INDEX".to_owned(),
        value: slot.to_string(),
    });
    env.push(EnvVar {
        name: "GITCRAFT_WORKSPACE_NAME".to_owned(),
        value: workspace_name.to_owned(),
    });
    env.push(EnvVar {
        name: "GITCRAFT_WORKTREE_PATH".to_owned(),
        value: worktree_path.to_string_lossy().into_owned(),
    });
    env.push(EnvVar {
        name: "GITCRAFT_ROOT_PATH".to_owned(),
        value: repo_root.to_string_lossy().into_owned(),
    });
    env.push(EnvVar {
        name: "COMPOSE_PROJECT_NAME".to_owned(),
        value: compose_project_name(repo_root, slot),
    });
    for port in ports {
        env.push(EnvVar {
            name: port.port_env.clone(),
            value: port.port.to_string(),
        });
    }
    env
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::config::DEFAULT_PORT_STRIDE;

    fn sample_config() -> WorkspaceConfig {
        WorkspaceConfig {
            default_command: None,
            port_stride: DEFAULT_PORT_STRIDE,
            setup_cmd: None,
            teardown_cmd: None,
            services: vec![
                WorkspaceServiceConfig {
                    name: "api".to_owned(),
                    cmd: "cargo run".to_owned(),
                    base_port: Some(8000),
                    stride: None,
                    port_env: "API_PORT".to_owned(),
                    ready_path: Some("/health".to_owned()),
                    open_url: None,
                },
                WorkspaceServiceConfig {
                    name: "web".to_owned(),
                    cmd: "npm run dev".to_owned(),
                    base_port: Some(3000),
                    stride: Some(20),
                    port_env: "PORT".to_owned(),
                    ready_path: None,
                    open_url: Some("http://localhost:{port}/app".to_owned()),
                },
                WorkspaceServiceConfig {
                    name: "worker".to_owned(),
                    cmd: "cargo run --bin worker".to_owned(),
                    base_port: None,
                    stride: None,
                    port_env: "WORKER_PORT".to_owned(),
                    ready_path: None,
                    open_url: None,
                },
            ],
            has_repo_config: true,
            has_local_override: false,
            repo_config_hash: None,
            repo_commands: Vec::new(),
            requires_trust: false,
            is_trusted: true,
        }
    }

    #[test]
    fn allocates_base_plus_slot_times_stride_and_avoids_collisions() {
        let cfg = sample_config();
        let empty = BTreeMap::new();
        let mut reserved = HashSet::new();

        // Simulate port 3000 and 8010 already bound by external processes.
        let occupied: HashSet<u16> = [3000, 8010].into_iter().collect();
        let p0 =
            allocate_ports_with_probe(0, &cfg, &empty, &mut reserved, |p| !occupied.contains(&p))
                .unwrap();
        assert_eq!(p0.len(), 2);
        assert_eq!(p0[0].service_name, "api");
        assert_eq!(p0[0].port, 8000);
        assert_eq!(p0[0].open_url.as_deref(), Some("http://localhost:8000"));
        assert_eq!(p0[1].service_name, "web");
        // 3000 was occupied, so it stepped to 3001.
        assert_eq!(p0[1].port, 3001);
        assert_eq!(p0[1].open_url.as_deref(), Some("http://localhost:3001/app"));

        let p1 =
            allocate_ports_with_probe(1, &cfg, &empty, &mut reserved, |p| !occupied.contains(&p))
                .unwrap();
        // api: 8000 + 1*10 = 8010 (occupied -> 8011); web: 3000 + 1*20 = 3020.
        assert_eq!(p1[0].port, 8011);
        assert_eq!(p1[1].port, 3020);
    }

    #[test]
    fn avoids_ports_reserved_by_previous_workspace() {
        let mut cfg = sample_config();
        let empty = BTreeMap::new();
        // Force stride=1 and two services with adjacent base ports so slot 1's preferred port
        // collides with slot 0's reserved port.
        cfg.port_stride = 1;
        cfg.services = vec![
            WorkspaceServiceConfig {
                name: "a".to_owned(),
                cmd: "a".to_owned(),
                base_port: Some(4000),
                stride: None,
                port_env: "A_PORT".to_owned(),
                ready_path: None,
                open_url: None,
            },
            WorkspaceServiceConfig {
                name: "b".to_owned(),
                cmd: "b".to_owned(),
                base_port: Some(4001),
                stride: None,
                port_env: "B_PORT".to_owned(),
                ready_path: None,
                open_url: None,
            },
        ];

        let mut reserved = HashSet::new();
        let p0 = allocate_ports_with_probe(0, &cfg, &empty, &mut reserved, |_| true).unwrap();
        assert_eq!(p0[0].port, 4000);
        assert_eq!(p0[1].port, 4001);

        let p1 = allocate_ports_with_probe(1, &cfg, &empty, &mut reserved, |_| true).unwrap();
        // Preferred for slot 1: a=4001 (reserved -> 4002), b=4002 (now reserved -> 4003).
        assert_eq!(p1[0].port, 4002);
        assert_eq!(p1[1].port, 4003);
    }

    #[test]
    fn live_tcp_probe_detects_bound_listener() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let bound_port = listener.local_addr().unwrap().port();
        assert!(!is_loopback_port_available(bound_port));

        let wildcard = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
        let wildcard_port = wildcard.local_addr().unwrap().port();
        assert!(!is_loopback_port_available(wildcard_port));

        let cfg = WorkspaceConfig {
            services: vec![WorkspaceServiceConfig {
                name: "web".to_owned(),
                cmd: "npm run dev".to_owned(),
                base_port: Some(bound_port),
                stride: Some(1),
                port_env: "WEB_PORT".to_owned(),
                ready_path: None,
                open_url: None,
            }],
            ..WorkspaceConfig::default()
        };
        let empty = BTreeMap::new();
        let mut reserved = HashSet::new();
        let allocated = allocate_ports(0, &cfg, &empty, &mut reserved).unwrap();
        assert_ne!(allocated[0].port, bound_port);

        // Once a port is persisted for this workspace, it is retained even while bound.
        let mut persisted = BTreeMap::new();
        persisted.insert("web".to_owned(), bound_port);
        let mut reserved2 = HashSet::new();
        let retained = allocate_ports(0, &cfg, &persisted, &mut reserved2).unwrap();
        assert_eq!(retained[0].port, bound_port);

        drop(wildcard);
        drop(listener);
    }

    #[test]
    fn builds_standard_workspace_env_vars() {
        let ports = vec![AllocatedServicePort {
            service_name: "web".to_owned(),
            port_env: "WEB_PORT".to_owned(),
            port: 3010,
            ready_path: None,
            open_url: Some("http://localhost:3010".to_owned()),
        }];
        let env = build_workspace_env(
            1,
            "GitCraft-feature",
            Path::new("/tmp/GitCraft-feature"),
            Path::new("/tmp/My Repo.app"),
            &ports,
        );
        let map: std::collections::HashMap<_, _> =
            env.into_iter().map(|e| (e.name, e.value)).collect();
        assert_eq!(map["GITCRAFT_WORKSPACE_INDEX"], "1");
        assert_eq!(map["GITCRAFT_WORKSPACE_NAME"], "GitCraft-feature");
        assert_eq!(map["GITCRAFT_WORKTREE_PATH"], "/tmp/GitCraft-feature");
        assert_eq!(map["GITCRAFT_ROOT_PATH"], "/tmp/My Repo.app");
        assert!(map["COMPOSE_PROJECT_NAME"].starts_with("my-repo-app-"));
        assert!(map["COMPOSE_PROJECT_NAME"].ends_with("-ws-1"));
        assert_eq!(map["WEB_PORT"], "3010");

        // Two repos with the same folder basename must produce distinct COMPOSE_PROJECT_NAMEs.
        assert_ne!(
            compose_project_name(Path::new("/work/client/app"), 0),
            compose_project_name(Path::new("/work/server/app"), 0)
        );
    }
}
