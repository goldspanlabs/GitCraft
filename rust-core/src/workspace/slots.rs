//! Persistent per-worktree slot registry (`<git-common-dir>/gitcraft/workspaces.json`).
//!
//! - `slot 0` is always assigned to the repository's primary checkout (`is_main == true`).
//! - Linked worktrees receive the lowest free integer `>= 1`, keyed by their canonical worktree
//!   path (not branch name) so switching branches inside a worktree preserves its slot.
//! - Removed or pruned worktrees disappear on reconciliation and their slots are recycled.
//! - All updates run under an advisory exclusive `flock` and are written via atomic rename.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{
    validation::canonical_or_given,
    workspace::config::{acquire_workspace_lock, now_ms, write_atomic},
    GitCraftError, WorktreeInfo,
};

pub const WORKSPACES_SCHEMA_VERSION: u32 = 1;
const WORKSPACES_FILE_NAME: &str = "workspaces.json";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SlotAssignment {
    pub path: String,
    pub slot: u32,
    pub created_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub ports: BTreeMap<String, u16>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct WorkspacesFile {
    schema_version: u32,
    #[serde(default)]
    workspaces: Vec<SlotAssignment>,
}

fn workspaces_file_path(common_dir: &Path) -> PathBuf {
    common_dir.join("gitcraft").join(WORKSPACES_FILE_NAME)
}

fn canonical_path_string(path: &str) -> String {
    canonical_or_given(Path::new(path))
        .to_string_lossy()
        .into_owned()
}

/// Runs a full read-reconcile-allocate-save transaction under the advisory workspace lock so
/// concurrent sessions can never read stale port maps or overwrite each other's allocations.
pub fn with_locked_workspaces<T, FList, FAlloc>(
    common_dir: &Path,
    list_worktrees: FList,
    allocate_and_build: FAlloc,
) -> Result<T, GitCraftError>
where
    FList: FnOnce() -> Result<Vec<WorktreeInfo>, GitCraftError>,
    FAlloc: FnOnce(
        Vec<WorktreeInfo>,
        &HashMap<String, SlotAssignment>,
    ) -> Result<(T, HashMap<String, BTreeMap<String, u16>>), GitCraftError>,
{
    let _lock = acquire_workspace_lock(common_dir)?;
    let worktrees = list_worktrees()?;
    let path = workspaces_file_path(common_dir);
    let (existing_opt, file_existed) = read_existing_file(&path)?;
    let existing = existing_opt.unwrap_or(WorkspacesFile {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        workspaces: Vec::new(),
    });

    let mut reconciled_file = compute_reconciled(&existing, &worktrees);
    let slot_map: HashMap<String, SlotAssignment> = reconciled_file
        .workspaces
        .iter()
        .map(|entry| (entry.path.clone(), entry.clone()))
        .collect();

    let (result, updated_ports_by_path) = allocate_and_build(worktrees, &slot_map)?;

    for entry in &mut reconciled_file.workspaces {
        if let Some(next_ports) = updated_ports_by_path.get(&entry.path) {
            entry.ports = next_ports.clone();
        }
    }

    if !file_existed || reconciled_file != existing {
        let bytes =
            serde_json::to_vec_pretty(&reconciled_file).map_err(GitCraftError::from_display)?;
        write_atomic(&path, &bytes)?;
    }

    Ok(result)
}

/// Sets or clears the user-defined label for `worktree_path` in `workspaces.json` under the
/// advisory workspace lock, reconciling against `list_worktrees` first so new worktrees are present.
pub fn set_label_locked<F>(
    common_dir: &Path,
    worktree_path: &str,
    label: Option<String>,
    list_worktrees: F,
) -> Result<(), GitCraftError>
where
    F: FnOnce() -> Result<Vec<WorktreeInfo>, GitCraftError>,
{
    let _lock = acquire_workspace_lock(common_dir)?;
    let worktrees = list_worktrees()?;
    let path = workspaces_file_path(common_dir);
    let (existing_opt, file_existed) = read_existing_file(&path)?;
    let existing = existing_opt.unwrap_or(WorkspacesFile {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        workspaces: Vec::new(),
    });
    let mut updated = compute_reconciled(&existing, &worktrees);
    let target_key = canonical_path_string(worktree_path);
    let entry = updated
        .workspaces
        .iter_mut()
        .find(|e| canonical_path_string(&e.path) == target_key)
        .ok_or_else(|| {
            GitCraftError::message(format!(
                "{worktree_path} is not a workspace of this repository"
            ))
        })?;
    entry.label = label;
    if !file_existed || updated != existing {
        let bytes = serde_json::to_vec_pretty(&updated).map_err(GitCraftError::from_display)?;
        write_atomic(&path, &bytes)?;
    }
    Ok(())
}

/// Updates a moved linked worktree's path key in `workspaces.json` so its slot, allocated ports,
/// and custom label survive `git worktree move`. Caller MUST already hold the workspace lock.
pub fn migrate_path_unlocked(
    common_dir: &Path,
    old_path: &str,
    new_path: &str,
) -> Result<(), GitCraftError> {
    let path = workspaces_file_path(common_dir);
    let (existing_opt, file_existed) = read_existing_file(&path)?;
    let Some(existing) = existing_opt else {
        return Ok(());
    };
    let old_key = canonical_path_string(old_path);
    let new_key = canonical_path_string(new_path);
    if old_key == new_key {
        return Ok(());
    }
    let mut updated = existing.clone();
    let mut migrated = false;
    for entry in &mut updated.workspaces {
        if canonical_path_string(&entry.path) == old_key {
            entry.path = new_key.clone();
            migrated = true;
            break;
        }
    }
    if migrated && (!file_existed || updated != existing) {
        let bytes = serde_json::to_vec_pretty(&updated).map_err(GitCraftError::from_display)?;
        write_atomic(&path, &bytes)?;
    }
    Ok(())
}

/// Reconciles `<common_dir>/gitcraft/workspaces.json` when the caller ALREADY holds the workspace lock.
pub fn reconcile_slots_unlocked<F>(
    common_dir: &Path,
    list_worktrees: F,
) -> Result<(), GitCraftError>
where
    F: FnOnce() -> Result<Vec<WorktreeInfo>, GitCraftError>,
{
    let worktrees = list_worktrees()?;
    let _ = reconcile_slots_inner(common_dir, &worktrees)?;
    Ok(())
}

/// Reconciles `<common_dir>/gitcraft/workspaces.json` against a worktree list produced while
/// holding the workspace lock, preventing TOCTOU races between concurrent sessions.
pub fn reconcile_slots_locked<F>(
    common_dir: &Path,
    list_worktrees: F,
) -> Result<(Vec<WorktreeInfo>, HashMap<String, SlotAssignment>), GitCraftError>
where
    F: FnOnce() -> Result<Vec<WorktreeInfo>, GitCraftError>,
{
    let _lock = acquire_workspace_lock(common_dir)?;
    let worktrees = list_worktrees()?;
    let map = reconcile_slots_inner(common_dir, &worktrees)?;
    Ok((worktrees, map))
}

#[cfg(test)]
pub fn reconcile_slots(
    common_dir: &Path,
    worktrees: &[WorktreeInfo],
) -> Result<HashMap<String, u32>, GitCraftError> {
    let _lock = acquire_workspace_lock(common_dir)?;
    Ok(reconcile_slots_inner(common_dir, worktrees)?
        .into_iter()
        .map(|(k, v)| (k, v.slot))
        .collect())
}

fn reconcile_slots_inner(
    common_dir: &Path,
    worktrees: &[WorktreeInfo],
) -> Result<HashMap<String, SlotAssignment>, GitCraftError> {
    let path = workspaces_file_path(common_dir);

    let (existing_opt, file_existed) = read_existing_file(&path)?;
    let existing = existing_opt.unwrap_or(WorkspacesFile {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        workspaces: Vec::new(),
    });

    let updated = compute_reconciled(&existing, worktrees);

    if !file_existed || updated != existing {
        let bytes = serde_json::to_vec_pretty(&updated).map_err(GitCraftError::from_display)?;
        write_atomic(&path, &bytes)?;
    }

    Ok(updated
        .workspaces
        .into_iter()
        .map(|entry| (entry.path.clone(), entry))
        .collect())
}

fn compute_reconciled(existing: &WorkspacesFile, worktrees: &[WorktreeInfo]) -> WorkspacesFile {
    let mut previous_by_path: HashMap<String, SlotAssignment> = HashMap::new();
    for entry in &existing.workspaces {
        let key = canonical_path_string(&entry.path);
        previous_by_path.entry(key).or_insert_with(|| entry.clone());
    }

    let now = now_ms();
    let mut used_slots: HashSet<u32> = HashSet::new();
    let mut reconciled: Vec<SlotAssignment> = Vec::with_capacity(worktrees.len());

    // First pass: assign main checkout to slot 0 and keep valid existing linked worktree slots.
    let mut pending_linked: Vec<String> = Vec::new();
    for wt in worktrees {
        let key = canonical_path_string(&wt.path);
        if wt.is_main {
            let prev = previous_by_path.get(&key);
            used_slots.insert(0);
            reconciled.push(SlotAssignment {
                path: key,
                slot: 0,
                created_at_ms: prev.map(|e| e.created_at_ms).unwrap_or(now),
                label: prev.and_then(|e| e.label.clone()),
                ports: prev.map(|e| e.ports.clone()).unwrap_or_default(),
            });
            continue;
        }
        if let Some(prev) = previous_by_path.get(&key) {
            if prev.slot >= 1 && !used_slots.contains(&prev.slot) {
                used_slots.insert(prev.slot);
                reconciled.push(SlotAssignment {
                    path: key,
                    slot: prev.slot,
                    created_at_ms: prev.created_at_ms,
                    label: prev.label.clone(),
                    ports: prev.ports.clone(),
                });
                continue;
            }
        }
        pending_linked.push(key);
    }

    // Second pass: assign lowest free slot >= 1 to newly discovered linked worktrees.
    for key in pending_linked {
        let slot = next_free_linked_slot(&used_slots);
        used_slots.insert(slot);
        reconciled.push(SlotAssignment {
            path: key,
            slot,
            created_at_ms: now,
            label: None,
            ports: BTreeMap::new(),
        });
    }

    reconciled.sort_by_key(|a| a.slot);

    WorkspacesFile {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        workspaces: reconciled,
    }
}

fn next_free_linked_slot(used: &HashSet<u32>) -> u32 {
    (1u32..)
        .find(|candidate| !used.contains(candidate))
        .unwrap()
}

fn read_existing_file(path: &Path) -> Result<(Option<WorkspacesFile>, bool), GitCraftError> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok((None, false)),
        Err(err) => {
            return Err(GitCraftError::message(format!(
                "could not read {}: {err}",
                path.display()
            )));
        }
    };

    let value: serde_json::Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(_) => {
            set_aside_corrupt(path);
            return Ok((None, false));
        }
    };

    let version = value
        .get("schema_version")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(u64::from(WORKSPACES_SCHEMA_VERSION));
    if version > u64::from(WORKSPACES_SCHEMA_VERSION) {
        return Err(GitCraftError::message(format!(
            "workspaces.json uses schema version {version}, which is newer than this version of GitCraft supports"
        )));
    }

    match serde_json::from_value::<WorkspacesFile>(value) {
        Ok(parsed) => Ok((Some(parsed), true)),
        Err(_) => {
            set_aside_corrupt(path);
            Ok((None, false))
        }
    }
}

fn set_aside_corrupt(path: &Path) {
    let stamp = now_ms();
    for attempt in 0u32.. {
        let mut name = path.as_os_str().to_owned();
        if attempt == 0 {
            name.push(format!(".corrupt-{stamp}"));
        } else {
            name.push(format!(".corrupt-{stamp}-{attempt}"));
        }
        let target = PathBuf::from(name);
        if fs::symlink_metadata(&target).is_err() {
            let _ = fs::rename(path, &target);
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_wt(path: &Path, is_main: bool, branch: &str) -> WorktreeInfo {
        WorktreeInfo {
            path: path.to_string_lossy().into_owned(),
            branch: Some(branch.to_owned()),
            head_oid_hex: "0000000000000000000000000000000000000000".to_owned(),
            is_main,
            is_detached: false,
            is_locked: false,
            lock_reason: None,
            is_prunable: false,
            dirty_count: 0,
        }
    }

    #[test]
    fn assigns_slot_zero_to_main_and_recycles_linked_slots() {
        let dir = tempfile::tempdir().unwrap();
        let common = dir.path().join(".git");
        fs::create_dir_all(&common).unwrap();

        let main = dir.path().join("main");
        let wt1 = dir.path().join("wt1");
        let wt2 = dir.path().join("wt2");
        let wt3 = dir.path().join("wt3");
        for p in [&main, &wt1, &wt2, &wt3] {
            fs::create_dir_all(p).unwrap();
        }

        let map = reconcile_slots(
            &common,
            &[
                fake_wt(&main, true, "main"),
                fake_wt(&wt1, false, "feat/a"),
                fake_wt(&wt2, false, "feat/b"),
            ],
        )
        .unwrap();
        let main_k = canonical_path_string(&main.to_string_lossy());
        let wt1_k = canonical_path_string(&wt1.to_string_lossy());
        let wt2_k = canonical_path_string(&wt2.to_string_lossy());
        let wt3_k = canonical_path_string(&wt3.to_string_lossy());

        assert_eq!(map[&main_k], 0);
        assert_eq!(map[&wt1_k], 1);
        assert_eq!(map[&wt2_k], 2);

        // Switching branches inside wt2 preserves its slot (keyed by path).
        let map_switched = reconcile_slots(
            &common,
            &[
                fake_wt(&main, true, "develop"),
                fake_wt(&wt1, false, "feat/a"),
                fake_wt(&wt2, false, "hotfix/other"),
            ],
        )
        .unwrap();
        assert_eq!(map_switched[&main_k], 0);
        assert_eq!(map_switched[&wt1_k], 1);
        assert_eq!(map_switched[&wt2_k], 2);

        // Removing wt1 frees slot 1; adding wt3 recycles slot 1 while wt2 keeps slot 2.
        let map_recycled = reconcile_slots(
            &common,
            &[
                fake_wt(&main, true, "develop"),
                fake_wt(&wt2, false, "hotfix/other"),
                fake_wt(&wt3, false, "feat/c"),
            ],
        )
        .unwrap();
        assert_eq!(map_recycled[&main_k], 0);
        assert_eq!(map_recycled[&wt2_k], 2);
        assert_eq!(map_recycled[&wt3_k], 1);
        assert!(!map_recycled.contains_key(&wt1_k));
    }

    #[test]
    fn refuses_newer_schema_version_without_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        let common = dir.path().join(".git");
        let gc = common.join("gitcraft");
        fs::create_dir_all(&gc).unwrap();
        let file_path = gc.join(WORKSPACES_FILE_NAME);
        let future = r#"{"schema_version":99,"workspaces":[]}"#;
        fs::write(&file_path, future).unwrap();

        let err = reconcile_slots(&common, &[fake_wt(dir.path(), true, "main")]).unwrap_err();
        assert!(err.to_string().contains("schema version 99"));
        assert_eq!(fs::read_to_string(&file_path).unwrap(), future);
    }

    #[test]
    fn recovers_from_corrupt_file_by_setting_it_aside() {
        let dir = tempfile::tempdir().unwrap();
        let common = dir.path().join(".git");
        let gc = common.join("gitcraft");
        fs::create_dir_all(&gc).unwrap();
        let file_path = gc.join(WORKSPACES_FILE_NAME);
        fs::write(&file_path, "{not valid json").unwrap();

        let map = reconcile_slots(&common, &[fake_wt(dir.path(), true, "main")]).unwrap();
        assert_eq!(map.len(), 1);
        assert_eq!(
            map[&canonical_path_string(&dir.path().to_string_lossy())],
            0
        );

        let corrupt_backups: Vec<_> = fs::read_dir(&gc)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains(".corrupt-"))
            .collect();
        assert_eq!(corrupt_backups.len(), 1);
    }
}
