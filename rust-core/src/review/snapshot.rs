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

use super::{
    model::SCHEMA_VERSION,
    store::{set_aside, write_atomic},
};
use crate::GitCraftError;

/// The most a snapshot may expand to when read. A file that claims more is not read whole.
const MAX_SNAPSHOT_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotFile {
    pub path: String,
    /// Why its patch was not kept, to tell the user. Absent when it was, and in a snapshot
    /// saved before reasons were recorded.
    #[serde(default)]
    pub not_stored_reason: Option<String>,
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

/// The most of a snapshot's header line that is read. A header lists the files of the diff, so
/// it grows with the diff, but nowhere near this.
const MAX_HEADER_BYTES: u64 = 8 * 1024 * 1024;

/// What is already stored at a snapshot's path.
enum Existing {
    Nothing,
    /// A snapshot whose header declares this version.
    Version(u32),
    /// A file that is not a snapshot: not a gzip file, or a header that is cut off, over the
    /// limit, or not JSON. It was damaged, not written by another version.
    Damaged,
    /// The file is there but could not be opened or read. Nothing is known about it.
    Unreadable,
}

/// Works out what is stored at `path` without assuming it is one this version wrote. A header
/// that cannot be read is never taken to mean "not newer".
fn existing_snapshot(path: &Path) -> Existing {
    // Reading the file and decoding it are kept apart. A failure to read the bytes says
    // nothing about what they hold, so that file is left alone. Once the bytes are in hand,
    // anything that goes wrong in decoding means they are not a snapshot.
    //
    // Only the start of the file is read. The header is the first line, and a compressed
    // header is no longer than the header, so a file whose first `MAX_HEADER_BYTES` do not
    // hold one is not a snapshot, however large the rest of it is. A snapshot can be tens of
    // megabytes, and a damaged file can be any size, so the whole file is never read here.
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Existing::Nothing,
        Err(_) => return Existing::Unreadable,
    };
    let mut bytes = Vec::new();
    if file.take(MAX_HEADER_BYTES).read_to_end(&mut bytes).is_err() {
        return Existing::Unreadable;
    }
    let mut line = String::new();
    let mut reader = BufReader::new(GzDecoder::new(bytes.as_slice()).take(MAX_HEADER_BYTES));
    // A header line ends with a line break. One that does not was cut off by the limit or by
    // the end of the data.
    if reader.read_line(&mut line).is_err() || !line.ends_with('\n') {
        return Existing::Damaged;
    }
    match declared_version(line.trim_end()) {
        Some(version) => Existing::Version(version),
        None => Existing::Damaged,
    }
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
    // Never replace a snapshot that a newer GitCraft wrote, or one that cannot be told apart
    // from it. A damaged file is kept under another name first, and a file that cannot be read
    // at all is left where it is.
    match existing_snapshot(&path) {
        Existing::Nothing => {}
        Existing::Version(version) if version <= SCHEMA_VERSION => {}
        Existing::Version(_) => return Err(newer_version_error()),
        Existing::Damaged => set_aside(&path),
        Existing::Unreadable => {
            return Err(GitCraftError::message(
                "The saved diff could not be read, so it was left unchanged.",
            ))
        }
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
                    not_stored_reason: None,
                    path: "src/a.rs".into(),
                    additions: 3,
                    deletions: 1,
                    stored: true,
                    patch_bytes: 120,
                },
                SnapshotFile {
                    not_stored_reason: None,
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

    #[test]
    fn a_newer_snapshot_with_a_very_long_header_is_still_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        // A header whose file list alone is over 64 KiB, which used to be read as cut off.
        let files: Vec<String> = (0..2000)
            .map(|n| format!(r#"{{"path":"src/some/deeply/nested/folder/file_{n:05}.rs","additions":1,"deletions":0,"stored":true,"patch_bytes":10}}"#))
            .collect();
        let newer = format!(
            r#"{{"schema_version":{},"head_oid":"{HEAD}","files":[{}]}}"#,
            SCHEMA_VERSION + 1,
            files.join(",")
        );
        assert!(newer.len() > 128 * 1024);
        write_raw_snapshot(dir.path(), &newer, "the newer diff");
        let path = dir.path().join(format!("{MB}_{HEAD}.patch.gz"));
        let before = std::fs::read(&path).unwrap();
        assert!(write_snapshot(dir.path(), &header(), "older").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(read_snapshot(dir.path(), MB, HEAD).is_err());
    }

    #[test]
    fn a_damaged_snapshot_is_kept_under_another_name_and_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(format!("{MB}_{HEAD}.patch.gz"));
        for damaged in [
            b"this is not gzip".to_vec(),
            Vec::new(),
            {
                // A real gzip stream whose first line is not JSON.
                let mut e = GzEncoder::new(Vec::new(), Compression::default());
                e.write_all(b"not a header\nbody").unwrap();
                e.finish().unwrap()
            },
            {
                // A gzip stream with no line break at all.
                let mut e = GzEncoder::new(Vec::new(), Compression::default());
                e.write_all(b"{\"schema_version\":1,\"head_oid\":").unwrap();
                e.finish().unwrap()
            },
        ] {
            std::fs::write(&path, &damaged).unwrap();
            write_snapshot(dir.path(), &header(), "fresh").unwrap();
            assert_eq!(read_snapshot(dir.path(), MB, HEAD).unwrap().1, "fresh");
            let kept: Vec<Vec<u8>> = std::fs::read_dir(dir.path())
                .unwrap()
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().contains(".corrupt-"))
                .map(|e| std::fs::read(e.path()).unwrap())
                .collect();
            assert!(kept.contains(&damaged), "the damaged file was not kept");
        }
    }

    #[test]
    fn a_huge_damaged_file_is_judged_from_its_start_without_being_read_whole() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(format!("{MB}_{HEAD}.patch.gz"));
        // A 2 GiB file that takes no disk space. Read whole, it would need 2 GiB of memory.
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(2 * 1024 * 1024 * 1024).unwrap();
        drop(file);
        assert!(matches!(existing_snapshot(&path), Existing::Damaged));

        let started = std::time::Instant::now();
        write_snapshot(dir.path(), &header(), "fresh").unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        assert_eq!(read_snapshot(dir.path(), MB, HEAD).unwrap().1, "fresh");
        // The huge file was kept, under another name, and not changed.
        let kept: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".corrupt-"))
            .collect();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].metadata().unwrap().len(), 2 * 1024 * 1024 * 1024);
    }

    #[test]
    fn a_large_newer_snapshot_is_still_recognised_from_its_start_and_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        // About 20 MiB of text that does not compress well, so the file is larger than the
        // part that is read for the header.
        let mut state = 0x2545_F491_4F6C_DD1D_u64;
        let mut patch = String::with_capacity(20 * 1024 * 1024);
        while patch.len() < 20 * 1024 * 1024 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            patch.push_str(&format!("{state:016x}"));
        }
        let newer = format!(
            r#"{{"schema_version":{},"head_oid":"{HEAD}"}}"#,
            SCHEMA_VERSION + 1
        );
        write_raw_snapshot(dir.path(), &newer, &patch);
        let path = dir.path().join(format!("{MB}_{HEAD}.patch.gz"));
        assert!(std::fs::metadata(&path).unwrap().len() > MAX_HEADER_BYTES);
        let before = std::fs::read(&path).unwrap();
        assert!(
            matches!(existing_snapshot(&path), Existing::Version(v) if v == SCHEMA_VERSION + 1)
        );
        assert!(write_snapshot(dir.path(), &header(), "older").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }
}
