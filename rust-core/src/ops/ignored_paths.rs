use crate::{git_cli, GitCraftError};
use std::{
    collections::{HashMap, HashSet},
    ffi::OsStr,
    fs, io,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
enum EntryId {
    Inode(u64, u64),
    #[cfg(target_os = "macos")]
    Link(u64, u64),
    #[cfg(not(target_os = "macos"))]
    Name(u64, u64, std::ffi::OsString),
}

/// A single ignored-leaf scan shared across a complete integration/replay plan.
/// Identity lookups delegate case and Unicode equivalence to the actual checkout filesystem.
/// Multiply linked files use a directory-entry identity, not their shared inode, so an
/// ignored backup hard link does not collide with an unrelated tracked name.
pub(super) struct IgnoredPaths {
    leaves: HashSet<EntryId>,
    ancestors: HashSet<EntryId>,
    identities: HashMap<PathBuf, Option<EntryId>>,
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

    fn identity(&mut self, repo: &Path, relative: &Path) -> Result<Option<EntryId>, GitCraftError> {
        if let Some(id) = self.identities.get(relative) {
            return Ok(id.clone());
        }
        // Keep the final symlink's identity; following it could hide a file/directory clash.
        let id = match fs::symlink_metadata(repo.join(relative)) {
            Ok(meta) if meta.is_dir() || meta.nlink() <= 1 => {
                Some(EntryId::Inode(meta.dev(), meta.ino()))
            }
            Ok(meta) => Some(hard_link_entry_id(&repo.join(relative), &meta)?),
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
        self.identities.insert(relative.to_owned(), id.clone());
        Ok(id)
    }

    /// Preview an ort merge without checking out files. The resulting tree includes
    /// directory-rename destinations and conflict paths absent from either input tree.
    pub(super) fn check_merge(
        &mut self,
        repo: &Path,
        ours: &str,
        theirs: &str,
        operation: &str,
    ) -> Result<(String, bool), GitCraftError> {
        let output =
            git_cli::run_status(repo, &["merge-tree", "--write-tree", "-z", ours, theirs])?;
        if !matches!(output.status.code(), Some(0 | 1)) {
            return Err(GitCraftError::message(output.stderr.trim()));
        }
        let tree = output.stdout.split(['\0', '\n']).next().unwrap_or_default();
        gix::ObjectId::from_hex(tree.as_bytes()).map_err(GitCraftError::from_display)?;
        self.check_tree(repo, tree, operation)?;
        if !output.status.success() && !has_stable_conflict_paths(&output.stdout) {
            // ort uses side labels to generate structural-conflict filenames. Synthetic
            // replay commits cannot reproduce cherry-pick/rebase labels (e.g. dir~HEAD).
            // Refuse before touching the checkout rather than checking the wrong paths.
            return Err(GitCraftError::warning(format!(
                "Structural conflicts cannot be safely previewed for {operation} while ignored files are present. Move those files outside the repository before continuing."
            )));
        }
        Ok((tree.to_owned(), !output.status.success()))
    }

    /// Replay individual changes with their original parent as the three-way base.
    /// Synthetic commits only write unreachable objects; refs/index/worktree stay intact.
    pub(super) fn check_replay(
        &mut self,
        repo: &Path,
        initial: &str,
        commits: &[String],
        operation: &str,
    ) -> Result<(), GitCraftError> {
        if self.is_empty() {
            return Ok(());
        }
        let mut current = git_cli::run(repo, &["rev-parse", &format!("{initial}^{{tree}}")])?
            .trim()
            .to_owned();
        self.check_tree(repo, &current, operation)?;
        for commit in commits {
            let parents = git_cli::run(repo, &["show", "-s", "--format=%P", commit])?;
            let parents: Vec<_> = parents.split_whitespace().collect();
            if parents.len() > 1 {
                return Err(GitCraftError::warning(
                    "Select a mainline parent before replaying a merge commit",
                ));
            }
            let base = match parents.first() {
                Some(parent) => (*parent).to_owned(),
                None => {
                    let empty = git_cli::mutate_with(repo, &["mktree"], &[], Vec::new())?;
                    preview_commit(repo, empty.trim(), None)?
                }
            };
            let ours = preview_commit(repo, &current, Some(&base))?;
            let theirs = if parents.is_empty() {
                let tree = git_cli::run(repo, &["rev-parse", &format!("{commit}^{{tree}}")])?;
                preview_commit(repo, tree.trim(), Some(&base))?
            } else {
                commit.clone()
            };
            let (tree, conflict) = self.check_merge(repo, &ours, &theirs, operation)?;
            current = tree;
            // Git stops at this conflict too; later steps require a new Continue action.
            if conflict {
                break;
            }
        }
        Ok(())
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

// On case-sensitive Unix filesystems, a parent directory and byte-exact basename identify
// a directory entry independently of its inode. Resolving only the parent preserves the
// final symlink rather than following it.
#[cfg(not(target_os = "macos"))]
fn hard_link_entry_id(path: &Path, _meta: &fs::Metadata) -> io::Result<EntryId> {
    let parent = fs::metadata(
        path.parent()
            .ok_or_else(|| io::Error::other("Missing parent directory"))?,
    )?;
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other("Missing filename"))?;
    Ok(EntryId::Name(parent.dev(), parent.ino(), name.to_owned()))
}

// APFS/HFS+ link IDs distinguish hard-link entries while preserving the volume's actual
// case/Unicode aliases. ATTR_CMN_NAME and realpath cannot reliably identify hard links.
#[cfg(target_os = "macos")]
fn hard_link_entry_id(path: &Path, meta: &fs::Metadata) -> io::Result<EntryId> {
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in path"))?;
    let mut attrs = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: libc::ATTR_CMN_RETURNED_ATTRS,
        volattr: 0,
        dirattr: 0,
        fileattr: 0,
        forkattr: libc::ATTR_CMNEXT_LINKID,
    };
    // Kernel layout: u32 length, five u32 returned-attribute bitmaps, then u64 link ID.
    // Reading bytes avoids Rust struct padding and unaligned field references.
    let mut buffer = [0u8; 32];
    // SAFETY: path is NUL terminated; attrs and buffer are valid writable allocations
    // for the call, with sizes matching the documented getattrlist packed layout.
    let result = unsafe {
        libc::getattrlist(
            path.as_ptr(),
            (&mut attrs as *mut libc::attrlist).cast(),
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            libc::FSOPT_ATTR_CMN_EXTENDED | libc::FSOPT_NOFOLLOW,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    let length = u32::from_ne_bytes(buffer[0..4].try_into().unwrap());
    let returned = u32::from_ne_bytes(buffer[20..24].try_into().unwrap());
    if length != 32 || returned & libc::ATTR_CMNEXT_LINKID == 0 {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "The filesystem cannot distinguish hard-link entries safely",
        ));
    }
    let link = u64::from_ne_bytes(buffer[24..32].try_into().unwrap());
    Ok(EntryId::Link(meta.dev(), link))
}

fn preview_commit(repo: &Path, tree: &str, parent: Option<&str>) -> Result<String, GitCraftError> {
    use std::ffi::OsString;
    let env = [
        ("GIT_AUTHOR_NAME", OsString::from("GitCraft Preview")),
        (
            "GIT_AUTHOR_EMAIL",
            OsString::from("preview@gitcraft.invalid"),
        ),
        ("GIT_COMMITTER_NAME", OsString::from("GitCraft Preview")),
        (
            "GIT_COMMITTER_EMAIL",
            OsString::from("preview@gitcraft.invalid"),
        ),
        ("GIT_AUTHOR_DATE", OsString::from("2000-01-01T00:00:00Z")),
        ("GIT_COMMITTER_DATE", OsString::from("2000-01-01T00:00:00Z")),
    ];
    let mut args = vec!["-c", "commit.gpgsign=false", "commit-tree", tree];
    if let Some(parent) = parent {
        args.extend(["-p", parent]);
    }
    Ok(
        git_cli::mutate_with(repo, &args, &env, b"GitCraft operation preview\n".to_vec())?
            .trim()
            .to_owned(),
    )
}

/// Read merge-tree's NUL-delimited conflict information, not human messages or paths.
/// Only ordinary content/add/delete conflicts have destinations independent of labels.
fn has_stable_conflict_paths(output: &str) -> bool {
    let mut fields = output.split('\0');
    // Tree ID, followed by zero or more conflicted index entries and an empty separator.
    if fields.next().is_none() || !fields.by_ref().any(str::is_empty) {
        return false;
    }
    while let Some(count) = fields.next() {
        if count.is_empty() {
            return fields.next().is_none();
        }
        let Ok(count) = count.parse::<usize>() else {
            return false;
        };
        for _ in 0..count {
            if fields.next().is_none() {
                return false;
            }
        }
        match fields.next() {
            Some(
                "Auto-merging"
                | "CONFLICT (contents)"
                | "CONFLICT (add/add)"
                | "CONFLICT (modify/delete)",
            ) => {}
            _ => return false,
        }
        if fields.next().is_none() {
            return false;
        }
    }
    true
}
