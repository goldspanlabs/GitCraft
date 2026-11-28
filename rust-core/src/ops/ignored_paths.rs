use crate::{git_cli, GitCraftError};
use std::{
    collections::{HashMap, HashSet},
    ffi::OsStr,
    fs, io,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
};

type FileId = (u64, u64);

/// A single ignored-leaf scan shared across a complete integration/replay plan.
/// Identity lookups delegate case and Unicode equivalence to the actual checkout filesystem,
/// rather than trusting core.ignoreCase or approximating a volume with lowercase strings.
pub(super) struct IgnoredPaths {
    leaves: HashSet<FileId>,
    ancestors: HashSet<FileId>,
    identities: HashMap<PathBuf, Option<FileId>>,
}

impl IgnoredPaths {
    pub(super) fn read(repo: &Path) -> Result<Self, GitCraftError> {
        // No --directory: leaf paths allow cache/local.txt and incoming cache/tracked.txt
        // to coexist. Raw NUL-delimited bytes retain arbitrary Unix filenames.
        let output = git_cli::run_bytes(
            repo,
            &[
                "ls-files",
                "--others",
                "--ignored",
                "--exclude-standard",
                "-z",
            ],
        )?;
        let mut snapshot = Self {
            leaves: HashSet::new(),
            ancestors: HashSet::new(),
            identities: HashMap::new(),
        };
        for bytes in output.split(|b| *b == 0).filter(|p| !p.is_empty()) {
            let relative = Path::new(OsStr::from_bytes(bytes));
            if let Some(id) = snapshot.identity(repo, relative)? {
                snapshot.leaves.insert(id);
            }
            for parent in relative
                .ancestors()
                .skip(1)
                .filter(|p| !p.as_os_str().is_empty())
            {
                if let Some(id) = snapshot.identity(repo, parent)? {
                    snapshot.ancestors.insert(id);
                }
            }
        }
        Ok(snapshot)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.leaves.is_empty()
    }

    fn identity(&mut self, repo: &Path, relative: &Path) -> Result<Option<FileId>, GitCraftError> {
        if let Some(id) = self.identities.get(relative) {
            return Ok(*id);
        }
        // Keep the final symlink's identity; following it could hide a file/directory clash.
        let id = match fs::symlink_metadata(repo.join(relative)) {
            Ok(meta) => Some((meta.dev(), meta.ino())),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                None
            }
            Err(error) => return Err(error.into()),
        };
        self.identities.insert(relative.to_owned(), id);
        Ok(id)
    }

    pub(super) fn check_tree(
        &mut self,
        repo: &Path,
        commit: &str,
        operation: &str,
    ) -> Result<(), GitCraftError> {
        if self.is_empty() {
            return Ok(());
        }
        let output = git_cli::run_bytes(
            repo,
            &["ls-tree", "--full-tree", "-r", "--name-only", "-z", commit],
        )?;
        for bytes in output.split(|b| *b == 0).filter(|p| !p.is_empty()) {
            let path = Path::new(OsStr::from_bytes(bytes));
            let exact = self
                .identity(repo, path)?
                .is_some_and(|id| self.leaves.contains(&id) || self.ancestors.contains(&id));
            let mut blocked_parent = false;
            for parent in path
                .ancestors()
                .skip(1)
                .filter(|p| !p.as_os_str().is_empty())
            {
                if self
                    .identity(repo, parent)?
                    .is_some_and(|id| self.leaves.contains(&id))
                {
                    blocked_parent = true;
                    break;
                }
            }
            if exact || blocked_parent {
                return Err(GitCraftError::warning(format!(
                    "Ignored local files could be overwritten by this {operation}. Move them outside the repository before continuing."
                )));
            }
        }
        Ok(())
    }
}
