//! The diff a review was made against, stored so the review can be read after the branch is
//! merged, deleted, or its commits are removed by garbage collection (decision D4).
//!
//! A snapshot is one gzip file: a header line of JSON, a newline, then the unified diff.

use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
};

use flate2::{read::GzDecoder, write::GzEncoder, Compression};
use serde::{Deserialize, Serialize};

use super::store::write_atomic;
use crate::GitCraftError;

/// The most a snapshot may expand to when read. A file that claims more is not read whole.
const MAX_SNAPSHOT_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotFile {
    pub path: String,
    pub additions: u32,
    pub deletions: u32,
    /// `false` when the file's patch was too large to keep. Its size is still listed.
    pub stored: bool,
    pub patch_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotHeader {
    pub head_oid: String,
    pub base_oid: String,
    pub merge_base_oid: String,
    pub files: Vec<SnapshotFile>,
}

/// An object id is lowercase hex of the length Git uses (SHA-1 or SHA-256).
pub(crate) fn is_oid(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn path_for(dir: &Path, merge_base_oid: &str, head_oid: &str) -> Result<PathBuf, GitCraftError> {
    if !is_oid(head_oid) || !is_oid(merge_base_oid) {
        return Err(GitCraftError::message("The commit id is not valid."));
    }
    Ok(dir.join(format!("{merge_base_oid}_{head_oid}.patch.gz")))
}

/// Writes the snapshot of the diff from `header.merge_base_oid` to `header.head_oid` into
/// `dir` (the review's `snapshots` folder).
pub(crate) fn write_snapshot(
    dir: &Path,
    header: &SnapshotHeader,
    patch: &str,
) -> Result<(), GitCraftError> {
    let path = path_for(dir, &header.merge_base_oid, &header.head_oid)?;
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    let header_line = serde_json::to_string(header).map_err(GitCraftError::from_display)?;
    encoder
        .write_all(header_line.as_bytes())
        .and_then(|()| encoder.write_all(b"\n"))
        .and_then(|()| encoder.write_all(patch.as_bytes()))
        .map_err(GitCraftError::from_display)?;
    let bytes = encoder.finish().map_err(GitCraftError::from_display)?;
    write_atomic(&path, &bytes)
}

/// Reads a snapshot back: its header and the diff text.
pub(crate) fn read_snapshot(
    dir: &Path,
    merge_base_oid: &str,
    head_oid: &str,
) -> Result<(SnapshotHeader, String), GitCraftError> {
    let path = path_for(dir, merge_base_oid, head_oid)?;
    let file = std::fs::File::open(&path)
        .map_err(|_| GitCraftError::message("This review has no saved diff for that commit."))?;
    let mut text = String::new();
    GzDecoder::new(file)
        .take(MAX_SNAPSHOT_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|_| GitCraftError::message("The saved diff could not be read."))?;
    if text.len() as u64 > MAX_SNAPSHOT_BYTES {
        return Err(GitCraftError::message(
            "The saved diff is too large to read.",
        ));
    }
    let (header_line, patch) = text
        .split_once('\n')
        .ok_or_else(|| GitCraftError::message("The saved diff is damaged."))?;
    let header: SnapshotHeader = serde_json::from_str(header_line)
        .map_err(|_| GitCraftError::message("The saved diff is damaged."))?;
    Ok((header, patch.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
    const MB: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn header() -> SnapshotHeader {
        SnapshotHeader {
            head_oid: HEAD.to_owned(),
            base_oid: "a".repeat(40),
            merge_base_oid: MB.to_owned(),
            files: vec![
                SnapshotFile {
                    path: "src/a.rs".into(),
                    additions: 3,
                    deletions: 1,
                    stored: true,
                    patch_bytes: 120,
                },
                SnapshotFile {
                    path: "big.sql".into(),
                    additions: 9000,
                    deletions: 0,
                    stored: false,
                    patch_bytes: 900_000,
                },
            ],
        }
    }

    #[test]
    fn a_snapshot_round_trips_with_unicode_and_a_file_that_was_not_stored() {
        let dir = tempfile::tempdir().unwrap();
        let patch = "diff --git a/src/a.rs b/src/a.rs\n+let s = \"héllo ✓\";\n";
        write_snapshot(dir.path(), &header(), patch).unwrap();
        let (read_header, read_patch) = read_snapshot(dir.path(), MB, HEAD).unwrap();
        assert_eq!(read_header, header());
        assert_eq!(read_patch, patch);
        assert!(!read_header.files[1].stored);
    }

    #[test]
    fn a_head_that_is_not_an_object_id_never_becomes_a_path() {
        let dir = tempfile::tempdir().unwrap();
        for bad in ["../x", "HEAD", "ABCDEF", "", "/etc/passwd", &"g".repeat(40)] {
            assert!(path_for(dir.path(), MB, bad).is_err(), "{bad}");
            assert!(path_for(dir.path(), bad, HEAD).is_err(), "{bad}");
            assert!(read_snapshot(dir.path(), MB, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_missing_or_damaged_snapshot_is_an_error_and_not_a_panic() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read_snapshot(dir.path(), MB, HEAD).is_err());
        std::fs::write(
            dir.path().join(format!("{MB}_{HEAD}.patch.gz")),
            b"not gzip",
        )
        .unwrap();
        assert!(read_snapshot(dir.path(), MB, HEAD).is_err());
    }

    #[test]
    fn a_snapshot_that_expands_past_the_limit_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let big = "x".repeat(MAX_SNAPSHOT_BYTES as usize + 10);
        write_snapshot(dir.path(), &header(), &big).unwrap();
        // The compressed file is tiny, but it must not be read whole.
        let compressed = std::fs::metadata(dir.path().join(format!("{MB}_{HEAD}.patch.gz")))
            .unwrap()
            .len();
        assert!(compressed < 1024 * 1024);
        assert!(read_snapshot(dir.path(), MB, HEAD).is_err());
    }
}
