use std::{collections::HashSet, ffi::OsStr, io, os::unix::ffi::OsStrExt, path::Path};

use super::ignored_paths::IgnoredPaths;

/// Whether `folder`, or any folder under it, holds a `.git`. Symlinks aren't followed.
fn contains_repository(folder: &Path) -> io::Result<bool> {
    // Asking for `.git` lets the filesystem match it, in any case on a case-insensitive one.
    if std::fs::symlink_metadata(folder.join(".git")).is_ok() {
        return Ok(true);
    }
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() && contains_repository(&entry.path())? {
            return Ok(true);
        }
    }
    Ok(false)
}

use crate::{
    diff, git_cli,
    validation::{has_head, ignore_rule, is_tracked},
    DiffRow, GitCraftError, HeadMove, RepoSession,
};

impl RepoSession {
    pub fn diff(&self) -> Result<Vec<DiffRow>, GitCraftError> {
        diff::working_tree(&self.path)
    }

    pub fn stage(&self, path: String) -> Result<(), GitCraftError> {
        self.mutate(&["--literal-pathspecs", "add", "--", &path])
    }

    pub fn unstage(&self, path: String) -> Result<(), GitCraftError> {
        self.with_mutation_lock(|| {
            if has_head(&self.path) {
                git_cli::mutate(
                    &self.path,
                    &["--literal-pathspecs", "reset", "HEAD", "--", &path],
                )
            } else {
                // No commits yet: there is no HEAD to reset to, so drop the entry from the index.
                // `-r` lets `path` be a folder.
                git_cli::mutate(
                    &self.path,
                    &["--literal-pathspecs", "rm", "--cached", "-r", "--", &path],
                )
            }
        })
    }

    pub fn stage_all(&self) -> Result<(), GitCraftError> {
        self.mutate(&["add", "-A"])
    }

    pub fn unstage_all(&self) -> Result<(), GitCraftError> {
        self.with_mutation_lock(|| {
            if has_head(&self.path) {
                git_cli::mutate(&self.path, &["reset", "HEAD"])
            } else {
                git_cli::mutate(&self.path, &["rm", "--cached", "-r", "--", "."])
            }
        })
    }

    pub fn discard_file(&self, path: String) -> Result<(), GitCraftError> {
        self.with_mutation_lock(|| {
            // Tracked paths are restored with checkout and its error is reported. Only a path git
            // does not know is cleaned; falling back to `clean` on any checkout failure would
            // silently do nothing for a tracked file and still report success.
            if is_tracked(&self.path, &path) {
                git_cli::mutate(
                    &self.path,
                    &["--literal-pathspecs", "checkout", "--", &path],
                )
            } else {
                git_cli::mutate(
                    &self.path,
                    &["--literal-pathspecs", "clean", "-fd", "--", &path],
                )
            }
        })
    }

    /// Discards all staged, unstaged, and untracked local changes without altering
    /// single-file `discard_file` semantics. Ignored files and changes inside submodules are
    /// kept. Handles unborn HEAD explicitly.
    pub fn discard_all(&self) -> Result<(), GitCraftError> {
        self.with_mutation_lock(|| self.discard_all_locked())
    }

    /// `discard_all`, unless a merge, rebase, cherry-pick or revert is in progress, which a
    /// hard reset would disturb. Checked under the mutation lock, so no other session can
    /// start one in between. Returns whether the discard ran.
    pub fn discard_all_if_idle(&self) -> Result<bool, GitCraftError> {
        self.with_mutation_lock(|| {
            let status = self.status()?;
            if status.is_merging
                || status.is_rebasing
                || status.is_cherry_picking
                || status.is_reverting
            {
                return Ok(false);
            }
            self.discard_all_locked()?;
            Ok(true)
        })
    }

    /// The caller holds the mutation lock.
    fn discard_all_locked(&self) -> Result<(), GitCraftError> {
        let has_head = has_head(&self.path);
        if has_head {
            // A path staged for removal and now ignored survives the clean, but the reset
            // would write the committed file over it. Refuse before changing anything.
            IgnoredPaths::read(&self.path)?.check_tree(&self.path, "HEAD", "discard")?;
        }
        // The clean leaves nested repositories, which what follows would reach into.
        self.check_nested_repositories(has_head)?;
        // Clean first, while the working tree's ignore rules still apply: a reset can take
        // away an uncommitted `.gitignore` rule, and cleaning after it would delete the files
        // that rule protected.
        git_cli::mutate(&self.path, &["clean", "-fd"])?;
        if has_head {
            // Overrides `submodule.recurse`, which would reset submodules too.
            git_cli::mutate(
                &self.path,
                &["reset", "--hard", "--no-recurse-submodules", "HEAD"],
            )?;
        } else {
            // A forced `git rm` deletes a submodule's checkout with whatever is in it, so
            // take submodules out of the index only.
            self.unstage_submodules()?;
            git_cli::mutate(&self.path, &["rm", "-rf", "--ignore-unmatch", "--", "."])?;
        }
        Ok(())
    }

    /// Refuses if writing out HEAD's files, or removing staged ones, would reach into a
    /// nested repository: one that now stands where a file belongs, somewhere under it, or
    /// in place of a parent folder.
    fn check_nested_repositories(&self, has_head: bool) -> Result<(), GitCraftError> {
        let mut listing = git_cli::run_bytes(&self.path, &["ls-files", "--stage", "-z"])?;
        if has_head {
            listing.extend(git_cli::run_bytes(
                &self.path,
                &["ls-tree", "--full-tree", "-r", "-z", "HEAD"],
            )?);
        }
        let mut plain_folders = HashSet::new();
        // Entries of both listings start with the mode and end with "\t<path>". Submodules
        // (mode 160000) are left alone.
        for entry in listing.split(|byte| *byte == 0) {
            let Some(tab) = entry.iter().position(|byte| *byte == b'\t') else {
                continue;
            };
            if entry.starts_with(b"160000 ") {
                continue;
            }
            let path = Path::new(OsStr::from_bytes(&entry[tab + 1..]));
            let mut prefixes: Vec<_> = path
                .ancestors()
                .filter(|p| !p.as_os_str().is_empty())
                .collect();
            prefixes.reverse();
            for prefix in prefixes {
                // The cache only covers a parent's own `.git`; a listed path that is now a
                // folder still has to be searched all the way down.
                if prefix != path && plain_folders.contains(prefix) {
                    continue;
                }
                let full = self.path.join(prefix);
                // Symlinks aren't followed: the reset replaces the link, not its target.
                if !std::fs::symlink_metadata(&full).is_ok_and(|meta| meta.is_dir()) {
                    break;
                }
                let nested = if prefix == path {
                    contains_repository(&full)?
                } else {
                    std::fs::symlink_metadata(full.join(".git")).is_ok()
                };
                if nested {
                    return Err(GitCraftError::warning(format!(
                        "A nested Git repository at '{}' could be overwritten by this discard. Move it outside this repository before continuing.",
                        prefix.display()
                    )));
                }
                plain_folders.insert(prefix.to_owned());
            }
        }
        Ok(())
    }

    /// Removes every submodule entry from the index, leaving its folder alone.
    fn unstage_submodules(&self) -> Result<(), GitCraftError> {
        // Paths stay as bytes: decoding one that isn't UTF-8 would name a different file.
        let index = git_cli::run_bytes(&self.path, &["ls-files", "--stage", "-z"])?;
        // Each entry is "<mode> <oid> <stage>\t<path>"; mode 160000 is a submodule.
        let mut submodules = Vec::new();
        for entry in index.split(|byte| *byte == 0) {
            if !entry.starts_with(b"160000 ") {
                continue;
            }
            if let Some(tab) = entry.iter().position(|byte| *byte == b'\t') {
                submodules.extend_from_slice(&entry[tab + 1..]);
                submodules.push(0);
            }
        }
        if submodules.is_empty() {
            return Ok(());
        }
        git_cli::mutate_with(
            &self.path,
            &["update-index", "--force-remove", "-z", "--stdin"],
            &[],
            submodules,
        )?;
        Ok(())
    }

    /// Adds `path` to `.gitignore` (shared) or `.git/info/exclude` (local only).
    /// The rule is anchored to the repo root; duplicates are not re-added.
    pub fn ignore_path(&self, path: String, local_only: bool) -> Result<(), GitCraftError> {
        self.with_mutation_lock(|| {
            let target = if local_only {
                self.git_path("info/exclude")?
            } else {
                self.path.join(".gitignore")
            };
            let rule = ignore_rule(&path);
            let existing = match std::fs::read_to_string(&target) {
                Ok(text) => text,
                Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
                Err(e) => return Err(e.into()),
            };
            if existing.lines().any(|l| l.trim_end() == rule) {
                return Ok(());
            }
            if let Some(dir) = target.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let mut updated = existing;
            if !updated.is_empty() && !updated.ends_with('\n') {
                updated.push('\n');
            }
            updated.push_str(&rule);
            updated.push('\n');
            std::fs::write(&target, updated)?;
            Ok(())
        })
    }

    pub fn commit(&self, message: String) -> Result<Option<HeadMove>, GitCraftError> {
        self.commit_with_options(message, false, false)
    }

    /// Commits with the Skip Hooks (`--no-verify`) and Amend (`--amend`) options.
    pub fn commit_with_options(
        &self,
        message: String,
        skip_hooks: bool,
        amend: bool,
    ) -> Result<Option<HeadMove>, GitCraftError> {
        let mut args = vec!["commit", "-m", &message];
        if skip_hooks {
            args.push("--no-verify");
        }
        if amend {
            args.push("--amend");
        }
        self.mutate_tracking_head(&args)
    }

    /// True when HEAD is contained in a remote-tracking branch. Amending such a commit
    /// rewrites history that has already been published.
    pub fn head_is_pushed(&self) -> Result<bool, GitCraftError> {
        let output = git_cli::run(&self.path, &["branch", "-r", "--contains", "HEAD"])?;
        Ok(!output.trim().is_empty())
    }

    /// The full message of HEAD, used to fill the composer when amending.
    pub fn head_commit_message(&self) -> Result<String, GitCraftError> {
        let output = git_cli::run(&self.path, &["log", "-1", "--format=%B"])?;
        Ok(output.trim_end().to_owned())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt, path::Path, process::Command};

    use crate::RepoSession;

    fn run(dir: &Path, command: &mut Command) -> Vec<u8> {
        let output = command.current_dir(dir).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        output.stdout
    }

    /// The path goes into the index only, since APFS rejects non-UTF-8 file names.
    #[test]
    fn unstage_submodules_removes_a_non_utf8_path() {
        let dir = tempfile::tempdir().unwrap();
        run(dir.path(), Command::new("git").args(["init", "-q"]));
        let mut entry = format!("160000,{},", "1".repeat(40)).into_bytes();
        entry.extend_from_slice(b"lib-\xff");
        run(
            dir.path(),
            Command::new("git")
                .args(["update-index", "--add", "--cacheinfo"])
                .arg(OsStr::from_bytes(&entry)),
        );
        let session = RepoSession::new(dir.path().to_str().unwrap().into()).unwrap();

        session.unstage_submodules().unwrap();

        let index = run(
            dir.path(),
            Command::new("git").args(["ls-files", "--stage"]),
        );
        assert!(index.is_empty(), "{}", String::from_utf8_lossy(&index));
    }
}
