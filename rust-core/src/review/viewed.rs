//! Which files of a diff the user has marked as viewed. A mark holds a hash of the file's
//! changed lines, so it stops counting when they change.

use super::rows::ReviewDiffRow;

/// FNV-1a, 64 bits. The value is saved, so it must not change between builds, which the
/// standard library's hasher does not promise. It only has to notice a change.
fn fnv1a(bytes: impl IntoIterator<Item = u8>) -> u64 {
    bytes.into_iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// A hash of what changed in `path`: its added, deleted, and surrounding lines. Hunk and file
/// headers are left out, so lines that only moved do not count as a change.
pub fn file_diff_hash(rows: &[ReviewDiffRow], path: &str) -> String {
    let lines = rows.iter().filter(|row| {
        row.path.as_deref() == Some(path)
            && matches!(row.kind.as_str(), "addition" | "deletion" | "context")
    });
    // A line break after each row keeps two rows apart from one longer row.
    let bytes = lines.flat_map(|row| row.text.bytes().chain(*b"\n"));
    format!("{:016x}", fnv1a(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::rows::review_rows;

    #[test]
    fn only_a_change_to_the_lines_changes_the_hash() {
        let rows = |hunk: &str, added: &str| {
            review_rows(&format!(
                "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n{hunk}\n one\n+{added}\n"
            ))
            .unwrap()
        };
        let first = file_diff_hash(&rows("@@ -1 +1,2 @@", "two"), "a.rs");
        assert_eq!(first, file_diff_hash(&rows("@@ -9 +9,2 @@", "two"), "a.rs"));
        assert_ne!(
            first,
            file_diff_hash(&rows("@@ -1 +1,2 @@", "three"), "a.rs")
        );
        assert_eq!(first.len(), 16);
    }
}
