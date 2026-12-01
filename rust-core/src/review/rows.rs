//! Diff rows that know which file they belong to, for placing review comments (section 12 of
//! `docs/agent-phase2-spec.md`, "Diff view: stage 1").
//!
//! The existing diff table only has file names on header rows. A comment needs a path and a
//! new-side line for every row, so the core works that out once and Swift does not scan back.

#[cfg(test)]
use std::collections::{BTreeSet, HashMap};

use crate::{diff, DiffRow, GitCraftError, StyleSpan};

#[derive(Clone, Debug, PartialEq)]
pub struct ReviewDiffRow {
    pub kind: String,
    pub text: String,
    /// The file the row belongs to, from the nearest `diff --git` line above it.
    pub path: Option<String>,
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
    pub spans: Vec<StyleSpan>,
}

/// The rows of a unified diff, each with its file path.
pub fn review_rows(patch: &str) -> Result<Vec<ReviewDiffRow>, GitCraftError> {
    let rows = diff::parse_patch(patch).map_err(GitCraftError::from_display)?;
    let mut path: Option<String> = None;
    Ok(rows
        .into_iter()
        .map(|row: DiffRow| {
            if row.kind == "header" {
                if let Some(found) = path_from_diff_line(&row.text) {
                    path = Some(found);
                }
            }
            ReviewDiffRow {
                kind: row.kind,
                text: row.text,
                path: path.clone(),
                old_line: row.old_line,
                new_line: row.new_line,
                spans: row.spans,
            }
        })
        .collect())
}

/// Only the rows of one file.
#[cfg(test)]
pub fn rows_for_path(rows: &[ReviewDiffRow], path: &str) -> Vec<ReviewDiffRow> {
    rows.iter()
        .filter(|row| row.path.as_deref() == Some(path))
        .cloned()
        .collect()
}

/// The new-side lines each file shows in the diff (added and unchanged lines in its hunks).
#[cfg(test)]
pub fn lines_in_diff(rows: &[ReviewDiffRow]) -> HashMap<String, BTreeSet<u32>> {
    let mut map: HashMap<String, BTreeSet<u32>> = HashMap::new();
    for row in rows {
        if let (Some(path), Some(line)) = (&row.path, row.new_line) {
            map.entry(path.clone()).or_default().insert(line);
        }
    }
    map
}

/// The files a diff touches, in order, without repeats.
#[cfg(test)]
pub fn files_in_diff(rows: &[ReviewDiffRow]) -> Vec<String> {
    let mut seen = Vec::new();
    for row in rows {
        if row.kind == "header" && row.text.starts_with("diff --git ") {
            if let Some(path) = &row.path {
                if !seen.contains(path) {
                    seen.push(path.clone());
                }
            }
        }
    }
    seen
}

/// The path in a `diff --git a/X b/X` line. Renames are turned off when the diff is read,
/// so both sides name the same file. Returns `None` for any other line, or a name that is not
/// valid text.
pub(super) fn path_from_diff_line(line: &str) -> Option<String> {
    let rest = line.strip_prefix("diff --git ")?;
    if rest.starts_with('"') {
        let (left, after) = take_quoted(rest)?;
        let after = after.strip_prefix(' ')?;
        let (right, tail) = if after.starts_with('"') {
            take_quoted(after)?
        } else {
            (after.to_owned(), "")
        };
        if !tail.is_empty() {
            return None;
        }
        let left = left.strip_prefix("a/")?;
        return (right.strip_prefix("b/")? == left).then(|| left.to_owned());
    }
    // Unquoted: `a/X b/X`, so the two halves have the same length.
    let length = rest.len().checked_sub(5)?;
    if length % 2 != 0 {
        return None;
    }
    let name = rest.get(2..2 + length / 2)?;
    (rest == format!("a/{name} b/{name}")).then(|| name.to_owned())
}

/// Reads one double-quoted name written the way Git does (C escapes, octal bytes). Returns the
/// text and what follows the closing quote.
fn take_quoted(text: &str) -> Option<(String, &str)> {
    let bytes = text.as_bytes();
    if bytes.first() != Some(&b'"') {
        return None;
    }
    let mut out = Vec::new();
    let mut i = 1;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                return String::from_utf8(out).ok().map(|s| (s, &text[i + 1..]));
            }
            b'\\' => {
                i += 1;
                let escaped = *bytes.get(i)?;
                match escaped {
                    b'a' => out.push(7),
                    b'b' => out.push(8),
                    b't' => out.push(b'\t'),
                    b'n' => out.push(b'\n'),
                    b'v' => out.push(11),
                    b'f' => out.push(12),
                    b'r' => out.push(b'\r'),
                    b'"' | b'\\' => out.push(escaped),
                    b'0'..=b'3' => {
                        let digits = bytes.get(i..i + 3)?;
                        if !digits.iter().all(|d| (b'0'..=b'7').contains(d)) {
                            return None;
                        }
                        let value = digits.iter().fold(0u32, |n, d| n * 8 + u32::from(d - b'0'));
                        out.push(u8::try_from(value).ok()?);
                        i += 2;
                    }
                    _ => return None,
                }
            }
            byte => out.push(byte),
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATCH: &str = concat!(
        "diff --git a/src/a.rs b/src/a.rs\n",
        "index 111..222 100644\n",
        "--- a/src/a.rs\n",
        "+++ b/src/a.rs\n",
        "@@ -1,3 +1,4 @@\n",
        " fn main() {\n",
        "+    println!(\"hi\");\n",
        " }\n",
        "-// old\n",
        "diff --git a/docs/b.md b/docs/b.md\n",
        "new file mode 100644\n",
        "--- /dev/null\n",
        "+++ b/docs/b.md\n",
        "@@ -0,0 +1,2 @@\n",
        "+# Title\n",
        "+text\n",
    );

    #[test]
    fn every_row_knows_its_file_and_new_side_line() {
        let rows = review_rows(PATCH).unwrap();
        let added = rows.iter().find(|r| r.text.contains("println")).unwrap();
        assert_eq!(added.path.as_deref(), Some("src/a.rs"));
        assert_eq!(added.new_line, Some(2));
        let title = rows.iter().find(|r| r.text == "+# Title").unwrap();
        assert_eq!(title.path.as_deref(), Some("docs/b.md"));
        assert_eq!(title.new_line, Some(1));
        let deletion = rows.iter().find(|r| r.text == "-// old").unwrap();
        assert_eq!(deletion.new_line, None);
        assert_eq!(deletion.path.as_deref(), Some("src/a.rs"));
        assert_eq!(files_in_diff(&rows), vec!["src/a.rs", "docs/b.md"]);
    }

    #[test]
    fn lines_in_the_diff_are_the_added_and_unchanged_lines_only() {
        let rows = review_rows(PATCH).unwrap();
        let lines = lines_in_diff(&rows);
        assert_eq!(
            lines["src/a.rs"].iter().copied().collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
        assert_eq!(
            lines["docs/b.md"].iter().copied().collect::<Vec<_>>(),
            vec![1, 2]
        );
        assert_eq!(rows_for_path(&rows, "docs/b.md").len(), 7);
    }

    #[test]
    fn names_with_spaces_unicode_and_quotes_are_read_back() {
        assert_eq!(
            path_from_diff_line("diff --git a/my file.txt b/my file.txt").as_deref(),
            Some("my file.txt")
        );
        assert_eq!(
            path_from_diff_line("diff --git a/héllo.rs b/héllo.rs").as_deref(),
            Some("héllo.rs")
        );
        assert_eq!(
            path_from_diff_line("diff --git \"a/tab\\there.rs\" \"b/tab\\there.rs\"").as_deref(),
            Some("tab\there.rs")
        );
        assert_eq!(
            path_from_diff_line("diff --git \"a/caf\\303\\251.rs\" \"b/caf\\303\\251.rs\"")
                .as_deref(),
            Some("café.rs")
        );
    }

    #[test]
    fn a_header_that_is_not_a_plain_same_file_header_gives_no_path() {
        for line in [
            "diff --git a/x b/y",
            "diff --git a/x",
            "index 1..2",
            "diff --git \"a/x\" b/y",
            "diff --git \"a/bad\\q\" \"b/bad\\q\"",
        ] {
            assert_eq!(path_from_diff_line(line), None, "{line}");
        }
    }

    #[test]
    fn an_empty_diff_has_no_rows() {
        assert!(review_rows("").unwrap().is_empty());
    }

    #[test]
    fn a_file_with_a_quoted_name_after_another_file_keeps_its_own_lines_and_path() {
        let patch = concat!(
            "diff --git a/a.rs b/a.rs\n",
            "--- a/a.rs\n",
            "+++ b/a.rs\n",
            "@@ -1 +1,2 @@\n",
            " one\n",
            "+two\n",
            "diff --git \"a/caf\\303\\251.rs\" \"b/caf\\303\\251.rs\"\n",
            "--- \"a/caf\\303\\251.rs\"\n",
            "+++ \"b/caf\\303\\251.rs\"\n",
            "@@ -1 +1,2 @@\n",
            " first\n",
            "+second\n",
        );
        let rows = review_rows(patch).unwrap();
        let header = rows
            .iter()
            .find(|r| r.text.starts_with("+++ \"b/"))
            .unwrap();
        assert_eq!((header.kind.as_str(), header.new_line), ("header", None));
        let second = rows.iter().find(|r| r.text == "+second").unwrap();
        assert_eq!(second.path.as_deref(), Some("café.rs"));
        assert_eq!(second.new_line, Some(2));
        // The quoted file's lines do not collide with the first file's.
        let lines = lines_in_diff(&rows);
        assert_eq!(
            lines["a.rs"].iter().copied().collect::<Vec<_>>(),
            vec![1, 2]
        );
        assert_eq!(
            lines["café.rs"].iter().copied().collect::<Vec<_>>(),
            vec![1, 2]
        );
        assert_eq!(files_in_diff(&rows), vec!["a.rs", "café.rs"]);
    }
}
