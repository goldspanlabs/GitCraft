//! The diff a review was made against, stored so the review can be read after the branch is
//! merged, deleted, or its commits are removed by garbage collection (decision D4).
//!
//! A snapshot is one gzip file: a header line of JSON, a newline, then the unified diff.

use std::{
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
};

use flate2::{read::GzDecoder, write::GzEncoder, Compression};
use serde::{Deserialize, Serialize};

use super::{model::SCHEMA_VERSION, store::write_atomic};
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
    /// A snapshot from a newer GitCraft is neither read as current nor replaced.
    #[serde(default = "current_version")]
    pub schema_version: u32,
    pub head_oid: String,
    pub base_oid: String,
    pub merge_base_oid: String,
    pub files: Vec<SnapshotFile>,
}

fn current_version() -> u32 {
    SCHEMA_VERSION
}

fn newer_version_error() -> GitCraftError {
    GitCraftError::message(
        "This saved diff was made by a newer version of GitCraft, so it was left unchanged.",
    )
}

/// The version a header line declares, read without assuming the rest of its shape.
fn declared_version(header_line: &str) -> Option<u32> {
    let value: serde_json::Value = serde_json::from_str(header_line).ok()?;
    Some(
        value
            .get("schema_version")
            .and_then(serde_json::Value::as_u64)
            .map_or(SCHEMA_VERSION, |v| u32::try_from(v).unwrap_or(u32::MAX)),
    )
}

/// The first line of an existing snapshot, if there is one that can be read.
fn existing_header_line(path: &Path) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    let mut line = String::new();
    BufReader::new(GzDecoder::new(file).take(64 * 1024))
        .read_line(&mut line)
        .ok()?;
    Some(line)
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
    // Never replace a snapshot that a newer GitCraft wrote.
    if existing_header_line(&path)
        .and_then(|line| declared_version(&line))
        .is_some_and(|version| version > SCHEMA_VERSION)
    {
        return Err(newer_version_error());
    }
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
    if declared_version(header_line).is_some_and(|version| version > SCHEMA_VERSION) {
        return Err(newer_version_error());
    }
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
            schema_version: SCHEMA_VERSION,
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

    fn write_raw_snapshot(dir: &Path, header: &str, patch: &str) {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(header.as_bytes()).unwrap();
        encoder.write_all(b"\n").unwrap();
        encoder.write_all(patch.as_bytes()).unwrap();
        std::fs::write(
            dir.join(format!("{MB}_{HEAD}.patch.gz")),
            encoder.finish().unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn a_snapshot_carries_its_version() {
        let dir = tempfile::tempdir().unwrap();
        write_snapshot(dir.path(), &header(), "patch").unwrap();
        let (read, _) = read_snapshot(dir.path(), MB, HEAD).unwrap();
        assert_eq!(read.schema_version, SCHEMA_VERSION);
        // A header from before there was a version is the current one.
        let old = r#"{"head_oid":"0123456789abcdef0123456789abcdef01234567","base_oid":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","merge_base_oid":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","files":[]}"#;
        write_raw_snapshot(dir.path(), old, "patch");
        assert_eq!(
            read_snapshot(dir.path(), MB, HEAD)
                .unwrap()
                .0
                .schema_version,
            SCHEMA_VERSION
        );
    }

    #[test]
    fn a_snapshot_from_a_newer_version_is_neither_read_nor_replaced() {
        let dir = tempfile::tempdir().unwrap();
        // A newer header may hold things this version cannot parse at all.
        let newer = format!(
            r#"{{"schema_version":{},"something":"new","head_oid":"{HEAD}"}}"#,
            SCHEMA_VERSION + 1
        );
        write_raw_snapshot(dir.path(), &newer, "the newer diff");
        let path = dir.path().join(format!("{MB}_{HEAD}.patch.gz"));
        let before = std::fs::read(&path).unwrap();

        let err = read_snapshot(dir.path(), MB, HEAD).unwrap_err();
        assert!(err.to_string().contains("newer version"), "{err}");
        let err = write_snapshot(dir.path(), &header(), "an older writer's diff").unwrap_err();
        assert!(err.to_string().contains("newer version"), "{err}");
        assert_eq!(
            std::fs::read(&path).unwrap(),
            before,
            "the newer snapshot was replaced"
        );
    }

    #[test]
    fn a_snapshot_of_the_current_or_an_older_version_can_be_replaced_with_the_same_diff() {
        let dir = tempfile::tempdir().unwrap();
        write_snapshot(dir.path(), &header(), "first").unwrap();
        write_snapshot(dir.path(), &header(), "second").unwrap();
        assert_eq!(read_snapshot(dir.path(), MB, HEAD).unwrap().1, "second");
    }
}
