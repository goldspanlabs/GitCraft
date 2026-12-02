use crate::{
    git_cli,
    validation::{trim_optional_text, validate_optional_ref_arg},
    worktree, GitCraftError, RepoSession, WorktreeInfo,
};

impl RepoSession {
    pub fn list_worktrees(&self) -> Result<Vec<WorktreeInfo>, GitCraftError> {
        worktree::list(&self.path, None, Some(&self.review_worktrees_root()))
    }

    /// Like [`Self::list_worktrees`] without counting this checkout's changes, which its
    /// status already reports.
    pub fn list_worktrees_with_sibling_counts(&self) -> Result<Vec<WorktreeInfo>, GitCraftError> {
        worktree::list(
            &self.path,
            Some(&self.path),
            Some(&self.review_worktrees_root()),
        )
    }

    /// Lists user-visible worktree metadata without querying `git status` per checkout.
    /// Internal review worktrees under `<common-dir>/gitcraft/worktrees/` are omitted.
    pub fn list_worktree_entries(&self) -> Result<Vec<WorktreeInfo>, GitCraftError> {
        worktree::list_user_entries(&self.path, &self.review_worktrees_root())
    }

    /// Creates a linked worktree at `path`.
    ///
    /// - `detach == true`: checks out `start_point` (or `HEAD`) as a detached HEAD (`branch_name` must be `None`).
    /// - `branch_name == Some(name)`: creates a new branch `name` at `start_point` (or `HEAD`).
    /// - `branch_name == None` and `detach == false`: checks out the existing branch `start_point`.
    pub fn add_worktree(
        &self,
        path: String,
        branch_name: Option<String>,
        start_point: Option<String>,
        detach: bool,
    ) -> Result<(), GitCraftError> {
        let path = path.trim().to_owned();
        if path.is_empty() {
            return Err(GitCraftError::message("worktree path cannot be empty"));
        }
        let branch_name = validate_optional_ref_arg(branch_name.as_deref())?;
        let start_point = validate_optional_ref_arg(start_point.as_deref())?;

        if detach && branch_name.is_some() {
            return Err(GitCraftError::message(
                "cannot specify both a new branch name and detached HEAD",
            ));
        }
        if !detach && branch_name.is_none() && start_point.is_none() {
            return Err(GitCraftError::message(
                "specify a branch or start point for the new worktree",
            ));
        }

        self.with_mutation_lock(|| {
            let mut args = vec!["worktree", "add"];
            if detach {
                args.push("--detach");
            } else if let Some(ref branch) = branch_name {
                args.push("-b");
                args.push(branch.as_str());
            }
            args.push("--");
            args.push(path.as_str());
            if let Some(ref start) = start_point {
                args.push(start.as_str());
            }
            git_cli::mutate(&self.path, &args)?;
            self.sync_workspace_slots();
            Ok(())
        })
    }

    /// Moves/renames a linked worktree directory on disk using `git worktree move`, preserving
    /// its workspace slot, allocated ports, and custom label in `workspaces.json`.
    ///
    /// Returns the new canonical path of the moved worktree. Refuses to move the primary
    /// checkout, unlisted paths, locked worktrees, or onto an already-existing destination.
    pub fn move_worktree(&self, path: String, new_path: String) -> Result<String, GitCraftError> {
        let new_path_trimmed = new_path.trim().to_owned();
        if new_path_trimmed.is_empty() {
            return Err(GitCraftError::message("new worktree path cannot be empty"));
        }
        if std::path::Path::new(&new_path_trimmed).exists() {
            return Err(GitCraftError::message(format!(
                "destination already exists: {new_path_trimmed}"
            )));
        }
        self.with_mutation_lock(|| {
            let entries = worktree::list_user_entries(&self.path, &self.review_worktrees_root())?;
            let canonical_target =
                crate::validation::canonical_or_given(std::path::Path::new(&path));
            let target = entries
                .iter()
                .find(|w| {
                    w.path == path
                        || crate::validation::canonical_or_given(std::path::Path::new(&w.path))
                            == canonical_target
                })
                .ok_or_else(|| not_a_worktree(&path))?;
            if target.is_main {
                return Err(GitCraftError::message(
                    "cannot rename or move the primary checkout folder",
                ));
            }
            if target.is_locked {
                return Err(GitCraftError::message(
                    "worktree is locked; unlock it before renaming",
                ));
            }
            let common_dir = self.sync_repo.to_thread_local().common_dir().to_owned();
            // Hold the workspace lock across BOTH `git worktree move` and registry migration so a
            // concurrent `list_workspaces` cannot observe the moved folder before migration and
            // drop its slot, label, or persisted ports.
            let _ws_lock = crate::workspace::config::acquire_workspace_lock(&common_dir)?;
            git_cli::mutate(
                &common_dir,
                &[
                    "worktree",
                    "move",
                    "--",
                    target.path.as_str(),
                    new_path_trimmed.as_str(),
                ],
            )?;
            let new_canonical =
                crate::validation::canonical_or_given(std::path::Path::new(&new_path_trimmed))
                    .to_string_lossy()
                    .into_owned();
            let _ = crate::workspace::slots::migrate_path_unlocked(
                &common_dir,
                &target.path,
                &new_canonical,
            );
            let exclude_root = self.review_worktrees_root();
            let _ = crate::workspace::slots::reconcile_slots_unlocked(&common_dir, || {
                worktree::list_user_entries(&common_dir, &exclude_root)
            });
            Ok(new_canonical)
        })
    }

    /// Removes a linked worktree from disk and unregisters it from git.
    ///
    /// Refuses to remove the primary checkout, unlisted paths, or locked worktrees.
    /// When `force` is false, git refuses if the worktree has modified, staged, or
    /// untracked files. Runs from the primary checkout so removing the session's own
    /// linked worktree never deletes its working directory out from under `git`.
    pub fn remove_worktree(&self, path: String, force: bool) -> Result<(), GitCraftError> {
        self.with_mutation_lock(|| {
            let entries = worktree::list_user_entries(&self.path, &self.review_worktrees_root())?;
            let canonical_target =
                crate::validation::canonical_or_given(std::path::Path::new(&path));
            let target = entries
                .iter()
                .find(|w| {
                    w.path == path
                        || crate::validation::canonical_or_given(std::path::Path::new(&w.path))
                            == canonical_target
                })
                .ok_or_else(|| not_a_worktree(&path))?;
            if target.is_main {
                return Err(GitCraftError::message("cannot remove the primary checkout"));
            }
            if target.is_locked {
                return Err(GitCraftError::message(
                    "worktree is locked; unlock it before removing",
                ));
            }
            let common_dir = self.sync_repo.to_thread_local().common_dir().to_owned();
            let mut args = vec!["worktree", "remove"];
            if force {
                args.push("--force");
            }
            args.push("--");
            args.push(path.as_str());
            git_cli::mutate(&common_dir, &args)?;
            self.sync_workspace_slots();
            Ok(())
        })
    }

    /// Locks a linked worktree so git will not prune it, with an optional reason.
    pub fn lock_worktree(&self, path: String, reason: Option<String>) -> Result<(), GitCraftError> {
        let reason = trim_optional_text(reason.as_deref());
        self.with_mutation_lock(|| {
            self.require_listed_worktree(&path)?;
            let mut args = vec!["worktree", "lock"];
            if let Some(ref r) = reason {
                args.push("--reason");
                args.push(r.as_str());
            }
            args.push(path.as_str());
            git_cli::mutate(&self.path, &args)
        })
    }

    pub fn unlock_worktree(&self, path: String) -> Result<(), GitCraftError> {
        self.with_mutation_lock(|| {
            self.require_listed_worktree(&path)?;
            git_cli::mutate(&self.path, &["worktree", "unlock", path.as_str()])
        })
    }

    /// Forgets worktrees whose folders no longer exist. Existing folders are never touched.
    pub fn prune_worktrees(&self) -> Result<(), GitCraftError> {
        self.with_mutation_lock(|| {
            git_cli::mutate(&self.path, &["worktree", "prune"])?;
            self.sync_workspace_slots();
            Ok(())
        })
    }

    /// Rejects paths git does not list as a user-visible worktree of this repository.
    fn require_listed_worktree(&self, path: &str) -> Result<(), GitCraftError> {
        if worktree::contains_path(&self.path, path, Some(&self.review_worktrees_root()))? {
            Ok(())
        } else {
            Err(not_a_worktree(path))
        }
    }
}

fn not_a_worktree(path: &str) -> GitCraftError {
    GitCraftError::message(format!("{path} is not a worktree of this repository"))
}
