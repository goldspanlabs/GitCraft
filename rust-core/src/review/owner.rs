//! Which running GitCraft started a run. Each process holds a locked file for as long as it
//! lives, and the system drops the lock when it ends, however it ends. A process id would not
//! do: it can be given to another program after a restart.

use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::Read,
    os::unix::io::AsRawFd,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock, PoisonError},
};

use crate::GitCraftError;

/// This process's id and locked file, for each repository it has run something in.
type Held = Mutex<HashMap<PathBuf, (String, File)>>;

fn held() -> &'static Held {
    static HELD: OnceLock<Held> = OnceLock::new();
    HELD.get_or_init(Held::default)
}

fn is_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

/// This process's owner id in the repository whose `gitcraft` folder is `root`.
pub fn current(root: &Path) -> Result<String, GitCraftError> {
    let mut held = held().lock().unwrap_or_else(PoisonError::into_inner);
    let folder = root.join("owners");
    if let Some((id, _)) = held.get(root) {
        // A file that was removed from outside no longer says anything, so a new one is made.
        if folder.join(id).exists() {
            return Ok(id.clone());
        }
    }
    let mut bytes = [0u8; 16];
    File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(GitCraftError::from_display)?;
    let id: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    fs::create_dir_all(&folder).map_err(GitCraftError::from_display)?;
    // Rust opens files so that child processes, the agents among them, do not inherit them.
    let file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(folder.join(&id))
        .map_err(GitCraftError::from_display)?;
    // SAFETY: the descriptor is open for as long as `file` is.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(GitCraftError::message(
            "Could not mark this review as running.",
        ));
    }
    held.insert(root.to_path_buf(), (id.clone(), file));
    Ok(id)
}

/// Whether the process that took `id` is still running. When that cannot be told, it is
/// taken to be.
pub fn is_alive(root: &Path, id: &str) -> bool {
    if !is_id(id) {
        return false;
    }
    match File::open(root.join("owners").join(id)) {
        Ok(file) => {
            // SAFETY: the descriptor is open for as long as `file` is.
            if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
                return true;
            }
            // Released at once. Closing the file is not enough: a program being started at
            // this moment holds a copy of it, and the lock would stay until it was running.
            // SAFETY: as above.
            unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) };
            false
        }
        Err(err) => err.kind() != std::io::ErrorKind::NotFound,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_owner_is_alive_while_its_lock_is_held() {
        let root = tempfile::tempdir().unwrap();
        let mine = current(root.path()).unwrap();
        assert_eq!(current(root.path()).unwrap(), mine);
        assert!(is_alive(root.path(), &mine));
        let gone = "0".repeat(32);
        assert!(!is_alive(root.path(), &gone));
        // A file left by a process that ended: nothing holds its lock.
        std::fs::write(root.path().join("owners").join(&gone), "").unwrap();
        assert!(!is_alive(root.path(), &gone));
        std::fs::write(root.path().join("LOCK"), "").unwrap();
        assert!(!is_alive(root.path(), "../LOCK"));
    }

    /// A program being started holds a copy of every open file until it replaces itself, so
    /// closing a file does not always drop its lock at once.
    #[test]
    fn a_probe_leaves_no_lock_behind_while_programs_are_starting() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let root = tempfile::tempdir().unwrap();
        let gone = "0".repeat(32);
        std::fs::create_dir_all(root.path().join("owners")).unwrap();
        std::fs::write(root.path().join("owners").join(&gone), "").unwrap();
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let starters: Vec<_> = (0..4)
            .map(|_| {
                let stop = stop.clone();
                std::thread::spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        let _ = std::process::Command::new("/usr/bin/true").status();
                    }
                })
            })
            .collect();
        let fooled = (0..20_000).filter(|_| is_alive(root.path(), &gone)).count();
        stop.store(true, Ordering::Relaxed);
        for starter in starters {
            starter.join().unwrap();
        }
        assert_eq!(fooled, 0);
    }
}
