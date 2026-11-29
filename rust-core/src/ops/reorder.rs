use super::ignored_paths::IgnoredPaths;

use std::ffi::OsString;

use crate::{
    git_cli, graph::extract_commit_metadata, GitCraftError, HeadMove, HeadPosition, ReorderPreview,
    RepoSession, SquashCommit,
};

const LIMIT: usize = 128;

impl RepoSession {
    /// Returns the replay order (oldest first). `after_oid=None` means before the root.
    pub fn reorder_preview(
        &self,
        commit: String,
        after_oid: Option<String>,
    ) -> Result<ReorderPreview, GitCraftError> {
        self.reorder_plan(&commit, after_oid.as_deref())
            .map(|(preview, _)| preview)
    }

    fn reorder_plan(
        &self,
        commit: &str,
        after_oid: Option<&str>,
    ) -> Result<(ReorderPreview, Option<String>), GitCraftError> {
        gix::ObjectId::from_hex(commit.as_bytes()).map_err(GitCraftError::from_display)?;
        if let Some(after) = after_oid {
            gix::ObjectId::from_hex(after.as_bytes()).map_err(GitCraftError::from_display)?;
        }
        let refuse = |reason| GitCraftError::warning(reason);
        let head = self
            .head_position()
            .filter(|h| h.branch.is_some())
            .ok_or_else(|| refuse("Check out a branch to reorder commits"))?;
        let status = self.status()?;
        if status.is_merging
            || status.is_rebasing
            || status.is_cherry_picking
            || status.is_reverting
            || status.has_conflicts
        {
            return Err(refuse("Finish the current operation first"));
        }
        if !git_cli::run(
            &self.path,
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
                "--ignore-submodules=none",
            ],
        )?
        .is_empty()
        {
            return Err(refuse("Commit or stash your changes before reordering"));
        }
        if git_cli::run(&self.path, &["rev-parse", "--is-shallow-repository"])?.trim() == "true" {
            return Err(refuse("Reordering is unavailable in shallow repositories"));
        }
        let history = git_cli::run(
            &self.path,
            &[
                "rev-list",
                "--first-parent",
                "--parents",
                "--max-count=129",
                &head.oid,
            ],
        )?;
        let mut rows: Vec<Vec<&str>> = history
            .lines()
            .map(|line| line.split_whitespace().collect())
            .collect();
        rows.reverse();
        let before: Vec<String> = rows.iter().map(|row| row[0].to_owned()).collect();
        let source = before.iter().position(|oid| oid == commit).ok_or_else(|| {
            refuse("Reorder only commits in the latest 128 commits of HEAD history")
        })?;
        if after_oid == Some(commit) {
            return Err(refuse("This drop would not change commit order"));
        }
        let mut after = before.clone();
        let moved = after.remove(source);
        let insertion = match after_oid {
            Some(anchor) => after
                .iter()
                .position(|oid| oid == anchor)
                .map(|i| i + 1)
                .ok_or_else(|| refuse("The destination must be in HEAD history"))?,
            None => {
                if rows.first().is_some_and(|row| row.len() != 1) {
                    return Err(refuse(
                        "Load the root commit before moving a commit to the beginning",
                    ));
                }
                0
            }
        };
        after.insert(insertion, moved);
        let first = before
            .iter()
            .zip(&after)
            .position(|(a, b)| a != b)
            .ok_or_else(|| refuse("This drop would not change commit order"))?;
        let affected = &rows[first..];
        if affected.len() > LIMIT {
            return Err(refuse("Reorder at most the latest 128 commits"));
        }
        if affected.iter().any(|row| row.len() > 2) {
            return Err(refuse("Reorder only linear history without merge commits"));
        }
        let oldest = &before[first];
        if !git_cli::run(
            &self.path,
            &[
                "for-each-ref",
                "--count=1",
                "--contains",
                oldest,
                "refs/remotes",
            ],
        )?
        .trim()
        .is_empty()
        {
            return Err(refuse("Reorder only unpublished commits; the affected history is on a remote-tracking branch"));
        }
        // One worktree scan per plan, reused for the base and every replay tree.
        let mut ignored = IgnoredPaths::read(&self.path)?;
        if !ignored.is_empty() {
            let base = match rows[first].get(1) {
                Some(base) => (*base).to_owned(),
                None => git_cli::mutate_with(&self.path, &["mktree"], &[], Vec::new())?
                    .trim()
                    .to_owned(),
            };
            ignored.check_replay(&self.path, &base, &after[first..], "reorder")?;
        }
        let repo = self.sync_repo.to_thread_local();
        let metadata = |oid: &String| -> Result<SquashCommit, GitCraftError> {
            let id =
                gix::ObjectId::from_hex(oid.as_bytes()).map_err(GitCraftError::from_display)?;
            let object = repo.find_commit(id).map_err(GitCraftError::from_display)?;
            let meta = extract_commit_metadata(&object, true);
            Ok(SquashCommit {
                oid_hex: oid.clone(),
                short_oid: oid[..7].to_owned(),
                summary: meta.summary,
                body: meta.body,
                author_name: meta.author_name,
                author_email: meta.author_email,
            })
        };
        let preview = ReorderPreview {
            head,
            moved_oid: commit.to_owned(),
            after_oid: after_oid.map(str::to_owned),
            before: before[first..]
                .iter()
                .map(metadata)
                .collect::<Result<_, _>>()?,
            after: after[first..]
                .iter()
                .map(metadata)
                .collect::<Result<_, _>>()?,
        };
        let base = rows[first].get(1).map(|s| (*s).to_owned());
        Ok((preview, base))
    }

    pub fn reorder_commit(
        &self,
        commit: String,
        after_oid: Option<String>,
        expected: HeadPosition,
    ) -> Result<HeadMove, GitCraftError> {
        self.with_mutation_lock(|| {
            if self.head_position().as_ref() != Some(&expected) {
                return Err(GitCraftError::warning(
                    "The branch changed. Start the drag again.",
                ));
            }
            let (preview, base) = self.reorder_plan(&commit, after_oid.as_deref())?;
            if preview.head != expected {
                return Err(GitCraftError::warning(
                    "The branch changed. Start the drag again.",
                ));
            }
            let todo = preview
                .after
                .iter()
                .map(|c| format!("pick {}\n", c.oid_hex))
                .collect::<String>();
            // Fixed shell code copies data from an environment variable. No paths, messages,
            // refs or other user input are interpolated as executable shell text.
            let editor = "sh -c 'printf \"%s\" \"$GITCRAFT_REORDER_TODO\" > \"$1\"' --";
            let env = [
                ("GIT_SEQUENCE_EDITOR", OsString::from(editor)),
                ("GITCRAFT_REORDER_TODO", OsString::from(todo)),
            ];
            let mut args = vec![
                "-c",
                "core.editor=true",
                "rebase",
                "--interactive",
                "--strategy=ort",
                "--force-rebase",
                "--no-update-refs",
                "--no-autosquash",
                "--no-autostash",
                "--no-rebase-merges",
                "--keep-empty",
                "--empty=keep",
                "--reapply-cherry-picks",
            ];
            args.push(base.as_deref().unwrap_or("--root"));
            git_cli::mutate_with(&self.path, &args, &env, Vec::new())?;
            let after = self
                .head_position()
                .ok_or_else(|| GitCraftError::message("Could not read HEAD after reorder"))?;
            if after == expected {
                return Err(GitCraftError::warning(
                    "This reorder did not change history",
                ));
            }
            Ok(HeadMove {
                before: expected,
                after,
            })
        })
    }

    /// Read Git's persisted original position before continuing. This also works after an
    /// app restart and across multiple conflicts; only a completed rebase records Undo.
    pub fn continue_rebase_with_move(&self) -> Result<Option<HeadMove>, GitCraftError> {
        self.with_mutation_lock(|| {
            let before = ["rebase-merge", "rebase-apply"].iter().find_map(|dir| {
                let oid = std::fs::read_to_string(self.git_path(&format!("{dir}/orig-head")).ok()?)
                    .ok()?;
                let branch =
                    std::fs::read_to_string(self.git_path(&format!("{dir}/head-name")).ok()?)
                        .ok()?;
                Some(HeadPosition {
                    oid: oid.trim().to_owned(),
                    branch: branch
                        .trim()
                        .starts_with("refs/heads/")
                        .then(|| branch.trim().to_owned()),
                })
            });
            if let Some(original) = &before {
                if let Some(branch) = &original.branch {
                    if self.ref_oid(branch.clone()).as_deref() != Some(original.oid.as_str()) {
                        return Err(GitCraftError::warning(
                            "The original branch moved during rebase; finish recovery in Git.",
                        ));
                    }
                }
            }
            let mut ignored = IgnoredPaths::read(&self.path)?;
            if !ignored.is_empty() {
                self.preflight_rebase_continue(&mut ignored)?;
            }
            let todo = std::fs::read_to_string(self.git_path("rebase-merge/git-rebase-todo")?)
                .unwrap_or_default();
            let todo_updates_refs = todo
                .lines()
                .filter_map(|line| line.split_whitespace().next())
                .any(|command| matches!(command, "update-ref" | "u"));
            // Git's update-refs plan can move other branches. A HEAD-only undo cannot
            // restore those refs, so do not advertise that undo for such a rebase.
            let updates_other_refs = std::fs::metadata(self.git_path("rebase-merge/update-refs")?)
                .map(|meta| meta.len() > 0)
                .unwrap_or(false);
            git_cli::mutate(
                &self.path,
                &["-c", "core.editor=true", "rebase", "--continue"],
            )?;
            if self.git_path("rebase-merge")?.exists() || self.git_path("rebase-apply")?.exists() {
                return Ok(None);
            }
            if updates_other_refs || todo_updates_refs {
                return Ok(None);
            }
            match (before, self.head_position()) {
                (Some(before), Some(after)) if before == after => Err(GitCraftError::warning(
                    "Rebase left the branch unchanged; there is nothing to rebase.",
                )),
                (Some(before), Some(after)) if before.branch == after.branch => {
                    Ok(Some(HeadMove { before, after }))
                }
                _ => Ok(None),
            }
        })
    }
    /// A first invocation stops at conflicts; protect every later Continue separately using
    /// the resolved index as its starting tree and Git's persisted remaining todo list.
    fn preflight_rebase_continue(&self, ignored: &mut IgnoredPaths) -> Result<(), GitCraftError> {
        let refuse = || {
            GitCraftError::warning("This custom rebase step cannot be safely previewed while ignored files are present. Move those files outside the repository before continuing.")
        };
        let directory = self.git_path("rebase-merge")?;
        if !directory.exists() {
            return Err(refuse());
        }
        let strategy = std::fs::read_to_string(directory.join("strategy")).unwrap_or_default();
        let options = std::fs::read_to_string(directory.join("strategy_opts")).unwrap_or_default();
        if (!strategy.trim().is_empty() && strategy.trim() != "ort") || !options.trim().is_empty() {
            return Err(refuse());
        }
        let todo = std::fs::read_to_string(directory.join("git-rebase-todo"))
            .map_err(GitCraftError::from)?;
        let mut commits = Vec::new();
        for line in todo.lines() {
            let mut words = line.split_whitespace();
            let Some(command) = words.next() else {
                continue;
            };
            if command.starts_with('#') {
                continue;
            }
            match command {
                "break" | "b" => break,
                "noop" | "update-ref" | "u" => continue,
                "pick" | "p" | "reword" | "r" | "edit" | "e" | "squash" | "s" | "fixup" | "f" => {
                    let revision = words
                        .find(|word| !matches!(*word, "-C" | "-c"))
                        .ok_or_else(refuse)?;
                    if revision.is_empty() || !revision.bytes().all(|b| b.is_ascii_hexdigit()) {
                        return Err(refuse());
                    }
                    let oid = git_cli::run(
                        &self.path,
                        &["rev-parse", "--verify", &format!("{revision}^{{commit}}")],
                    )?;
                    commits.push(oid.trim().to_owned());
                    if matches!(command, "edit" | "e") {
                        break;
                    }
                }
                _ => return Err(refuse()),
            }
        }
        let index = git_cli::run(&self.path, &["write-tree"])?;
        ignored.check_replay(&self.path, index.trim(), &commits, "rebase")
    }
}
