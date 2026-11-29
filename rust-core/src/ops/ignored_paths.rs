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
