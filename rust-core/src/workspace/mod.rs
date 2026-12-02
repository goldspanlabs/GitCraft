//! Per-worktree workspaces: configuration, persistent slot allocation, collision-checked ports,
//! and standard environment variables.

pub mod config;
pub mod ports;
pub mod slots;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
};

pub use config::{WorkspaceConfig, WorkspaceRepoCommand, WorkspaceServiceConfig};
pub use ports::AllocatedServicePort;

use crate::{
    validation::canonical_or_given,
    workspace::ports::{allocate_ports, build_workspace_env, workspace_name_for_path},
    worktree, EnvVar, GitCraftError, RepoSession,
};

/// One user-visible workspace (a Git worktree paired with its persistent slot, allocated
/// service ports, and standard environment variables).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceInfo {
    pub path: String,
    pub slot: u32,
    pub name: String,
    pub label: Option<String>,
    pub branch: Option<String>,
    pub head_oid_hex: String,
    pub is_main: bool,
    pub is_detached: bool,
    pub is_locked: bool,
    pub lock_reason: Option<String>,
    pub is_prunable: bool,
    pub dirty_count: u32,
    pub ports: Vec<AllocatedServicePort>,
    pub env: Vec<EnvVar>,
}

impl RepoSession {
    /// Lists all user-visible workspaces in slot order (`slot 0` first) with persistent slots,
    /// persisted collision-checked ports, and standard workspace env vars.
    ///
    /// Internal review worktrees are excluded automatically. Untrusted repo configs never
    /// inject service `port_env` or `open_url` values, and a broken config in one worktree
    /// degrades gracefully for sidebar listing without breaking the other workspaces.
    pub fn list_workspaces(
        &self,
        include_dirty_counts: bool,
    ) -> Result<Vec<WorkspaceInfo>, GitCraftError> {
        self.build_workspaces(include_dirty_counts, None)
    }

    /// Returns workspace metadata for `worktree_path`, or for this session's checkout when
    /// `worktree_path` is `None`. Propagates config and port allocation errors for the target
    /// workspace so runtime callers (services, terminals) never start with silently missing ports.
    pub fn get_workspace(
        &self,
        worktree_path: Option<String>,
    ) -> Result<WorkspaceInfo, GitCraftError> {
        let target = self.resolve_workspace_target(worktree_path.as_deref());
        let target_str = target.to_string_lossy().into_owned();
        self.build_workspaces(false, Some(&target_str))?
            .into_iter()
            .find(|ws| ws.path == target_str)
            .ok_or_else(|| {
                GitCraftError::message(format!(
                    "{target_str} is not a workspace of this repository"
                ))
            })
    }

    fn build_workspaces(
        &self,
        include_dirty_counts: bool,
        strict_target_path: Option<&str>,
    ) -> Result<Vec<WorkspaceInfo>, GitCraftError> {
        let exclude_root = self.review_worktrees_root();
        let common_dir = Path::new(&self.common_dir);

        // Hold the workspace lock across listing worktrees, allocating ports, and persisting
        // `workspaces.json` so concurrent sessions cannot overwrite each other's allocations.
        slots::with_locked_workspaces(
            common_dir,
            || {
                if include_dirty_counts {
                    worktree::list(&self.path, None, Some(&exclude_root))
                } else {
                    worktree::list_user_entries(&self.path, &exclude_root)
                }
            },
            |worktrees, slot_map| {
                let repo_root = repo_root_from_worktrees(&worktrees, &self.path);

                struct PairedWorktree {
                    slot: u32,
                    canonical_path: PathBuf,
                    label: Option<String>,
                    persisted_ports: BTreeMap<String, u16>,
                    worktree: crate::WorktreeInfo,
                }

                let mut paired: Vec<PairedWorktree> = worktrees
                    .into_iter()
                    .filter_map(|wt| {
                        let wt_canonical = canonical_or_given(Path::new(&wt.path));
                        let key = wt_canonical.to_string_lossy().into_owned();
                        let entry = slot_map.get(&key)?;
                        Some(PairedWorktree {
                            slot: entry.slot,
                            canonical_path: wt_canonical,
                            label: entry.label.clone(),
                            persisted_ports: entry.ports.clone(),
                            worktree: wt,
                        })
                    })
                    .collect();
                paired.sort_by_key(|p| p.slot);

                // Pre-reserve ALL valid persisted ports across every workspace before allocating
                // any new ports so an earlier workspace/service can never steal a later one's port.
                let mut reserved_ports: HashSet<u16> = HashSet::new();
                let mut valid_persisted_by_path: HashMap<String, BTreeMap<String, u16>> =
                    HashMap::new();
                for item in &paired {
                    let key = item.canonical_path.to_string_lossy().into_owned();
                    let mut claimed = BTreeMap::new();
                    for (svc, &port) in &item.persisted_ports {
                        if port > 0 && reserved_ports.insert(port) {
                            claimed.insert(svc.clone(), port);
                        }
                    }
                    valid_persisted_by_path.insert(key, claimed);
                }

                let mut updated_ports_by_path: HashMap<String, BTreeMap<String, u16>> =
                    HashMap::new();
                let mut workspaces = Vec::with_capacity(paired.len());

                for PairedWorktree {
                    slot,
                    canonical_path: wt_canonical,
                    label,
                    persisted_ports,
                    worktree: wt,
                } in paired
                {
                    let wt_path_str = wt_canonical.to_string_lossy().into_owned();
                    let is_strict = strict_target_path == Some(wt_path_str.as_str());
                    let name = workspace_name_for_path(&wt_canonical, slot);
                    let (cfg, config_failed) = if wt_canonical.is_dir() {
                        match config::load_config(&wt_canonical, common_dir, &repo_root) {
                            Ok(loaded) => (loaded, false),
                            Err(err) if is_strict => return Err(err),
                            Err(_) => (WorkspaceConfig::default(), true),
                        }
                    } else {
                        (WorkspaceConfig::default(), true)
                    };

                    let own_persisted = valid_persisted_by_path
                        .get(&wt_path_str)
                        .cloned()
                        .unwrap_or_default();

                    // Never emit service ports or env vars from an untrusted repo config.
                    let (allocated, alloc_failed) = if cfg.requires_trust || config_failed {
                        (Vec::new(), false)
                    } else if is_strict {
                        (
                            allocate_ports(slot, &cfg, &own_persisted, &mut reserved_ports)?,
                            false,
                        )
                    } else {
                        match allocate_ports(slot, &cfg, &own_persisted, &mut reserved_ports) {
                            Ok(ports) => (ports, false),
                            Err(_) => (Vec::new(), true),
                        }
                    };

                    // Preserve persisted allocations if config failed to load, is untrusted, or
                    // port allocation failed so repairing config never orphans running services.
                    if config_failed || cfg.requires_trust || alloc_failed {
                        updated_ports_by_path.insert(wt_path_str.clone(), persisted_ports);
                    } else {
                        let next_map: BTreeMap<String, u16> = allocated
                            .iter()
                            .map(|p| (p.service_name.clone(), p.port))
                            .collect();
                        updated_ports_by_path.insert(wt_path_str.clone(), next_map);
                    }

                    let env =
                        build_workspace_env(slot, &name, &wt_canonical, &repo_root, &allocated);

                    workspaces.push(WorkspaceInfo {
                        path: wt_path_str,
                        slot,
                        name,
                        label,
                        branch: wt.branch,
                        head_oid_hex: wt.head_oid_hex,
                        is_main: wt.is_main,
                        is_detached: wt.is_detached,
                        is_locked: wt.is_locked,
                        lock_reason: wt.lock_reason,
                        is_prunable: wt.is_prunable,
                        dirty_count: wt.dirty_count,
                        ports: allocated,
                        env,
                    });
                }

                Ok((workspaces, updated_ports_by_path))
            },
        )
    }

    /// Loads and merges `.gitcraft/workspace.toml` and `<common-dir>/gitcraft/workspace.toml`
    /// for `worktree_path` (or this session's checkout when `None`), including trust state.
    pub fn get_workspace_config(
        &self,
        worktree_path: Option<String>,
    ) -> Result<WorkspaceConfig, GitCraftError> {
        let target = self.resolve_workspace_target(worktree_path.as_deref());
        let target_str = target.to_string_lossy().into_owned();
        let worktrees = worktree::list_user_entries(&self.path, &self.review_worktrees_root())?;
        let belongs = worktrees
            .iter()
            .any(|wt| canonical_or_given(Path::new(&wt.path)) == target);
        if !belongs {
            return Err(GitCraftError::message(format!(
                "{target_str} is not a workspace of this repository"
            )));
        }
        let repo_root = repo_root_from_worktrees(&worktrees, &self.path);
        config::load_config(&target, Path::new(&self.common_dir), &repo_root)
    }

    /// Records explicit user trust for this repository's `.gitcraft/workspace.toml` content
    /// hash (keyed by canonical repo root path + SHA-256 hash).
    pub fn trust_workspace_config(&self, config_hash: String) -> Result<(), GitCraftError> {
        let repo_root = self.primary_repo_root()?;
        config::trust_config(Path::new(&self.common_dir), &repo_root, &config_hash)
    }

    /// Revokes stored trust for this repository's `.gitcraft/workspace.toml`.
    pub fn revoke_workspace_config_trust(&self) -> Result<(), GitCraftError> {
        let repo_root = self.primary_repo_root()?;
        config::revoke_trust(Path::new(&self.common_dir), &repo_root)
    }

    /// Sets or clears a user-defined display label for `worktree_path` in `workspaces.json`.
    /// Passing `None` or an empty/whitespace-only string clears the label back to default.
    pub fn set_workspace_label(
        &self,
        worktree_path: String,
        label: Option<String>,
    ) -> Result<(), GitCraftError> {
        let trimmed = label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let exclude_root = self.review_worktrees_root();
        slots::set_label_locked(Path::new(&self.common_dir), &worktree_path, trimmed, || {
            worktree::list_user_entries(&self.path, &exclude_root)
        })
    }

    /// Computes standard workspace environment variables (including persisted collision-checked
    /// service ports) for `worktree_path`, or this session's checkout when `None`.
    pub fn workspace_env(
        &self,
        worktree_path: Option<String>,
    ) -> Result<Vec<EnvVar>, GitCraftError> {
        Ok(self.get_workspace(worktree_path)?.env)
    }

    /// Reconciles `workspaces.json` against live user-visible worktrees. Called after mutating
    /// worktree operations so slots are assigned or recycled immediately.
    pub(crate) fn sync_workspace_slots(&self) {
        let exclude_root = self.review_worktrees_root();
        let _ = slots::reconcile_slots_locked(Path::new(&self.common_dir), || {
            worktree::list_user_entries(&self.path, &exclude_root)
        });
    }

    fn resolve_workspace_target(&self, worktree_path: Option<&str>) -> PathBuf {
        match worktree_path.map(str::trim).filter(|s| !s.is_empty()) {
            Some(path) => canonical_or_given(Path::new(path)),
            None => canonical_or_given(&self.path),
        }
    }

    fn primary_repo_root(&self) -> Result<PathBuf, GitCraftError> {
        let worktrees = worktree::list_user_entries(&self.path, &self.review_worktrees_root())?;
        Ok(repo_root_from_worktrees(&worktrees, &self.path))
    }
}

fn repo_root_from_worktrees(worktrees: &[crate::WorktreeInfo], fallback: &Path) -> PathBuf {
    worktrees
        .iter()
        .find(|wt| wt.is_main)
        .map(|wt| canonical_or_given(Path::new(&wt.path)))
        .unwrap_or_else(|| canonical_or_given(fallback))
}
