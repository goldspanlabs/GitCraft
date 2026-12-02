//! Which files of a diff the user has marked as viewed. A mark holds a hash of the file's
//! changed lines, so it stops counting when they change.

use super::rows::path_from_diff_line;

/// FNV-1a, 64 bits. The value is saved, so it must not change between builds, which the
/// standard library's hasher does not promise. It only has to notice a change.
fn fnv1a(bytes: impl IntoIterator<Item = u8>) -> u64 {
    bytes.into_iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// A hash of what the diff changes in `path`: its added, deleted, and surrounding lines, its
/// file modes, and for a binary file the ids of its contents. Hunk headers, and the ids of a
/// text file, are left out, so lines that only moved do not count as a change.
///
/// It reads the diff's own text, not the rows of the diff view, which stop at a length limit.
pub fn file_diff_hash(patch: &str, path: &str) -> String {
    let mut hashed: Vec<&str> = Vec::new();
    let mut ids = None;
    let (mut in_file, mut in_hunk, mut binary) = (false, false, false);
    for line in patch.split('\n') {
        if line.starts_with("diff --git ") {
            in_file = path_from_diff_line(line).as_deref() == Some(path);
            in_hunk = false;
        } else if !in_file {
            continue;
        } else if line.starts_with("@@") {
            in_hunk = true;
        } else if in_hunk {
            if line.starts_with(['+', '-', ' ', '\\']) {
                hashed.push(line);
            }
        } else if line.starts_with("index ") {
            ids = Some(line);
        } else if line.starts_with("Binary files ") {
            binary = true;
            hashed.push(line);
        } else if [
            "old mode ",
            "new mode ",
            "new file mode ",
            "deleted file mode ",
        ]
        .iter()
        .any(|prefix| line.starts_with(prefix))
        {
            hashed.push(line);
        }
    }
    if binary {
        hashed.extend(ids);
    }
    // A line break after each line keeps two lines apart from one longer line.
    let bytes = hashed
        .into_iter()
        .flat_map(|line| line.bytes().chain(*b"\n"));
    format!("{:016x}", fnv1a(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_patch(index: &str, hunk: &str, added: &str) -> String {
        format!(
            "diff --git a/a.rs b/a.rs\nindex {index} 100644\n--- a/a.rs\n+++ b/a.rs\n{hunk}\n one\n+{added}\n"
        )
    }

    #[test]
    fn only_a_change_to_the_lines_changes_the_hash() {
        let hash = |patch: String| file_diff_hash(&patch, "a.rs");
        let first = hash(text_patch("111..222", "@@ -1 +1,2 @@", "two"));
        // Lines that only moved, against a base that changed elsewhere in the file.
        assert_eq!(first, hash(text_patch("333..444", "@@ -9 +9,2 @@", "two")));
        assert_ne!(
            first,
            hash(text_patch("111..555", "@@ -1 +1,2 @@", "three"))
        );
        // A line that looks like a header is still a line of the file.
        assert_ne!(
            hash(text_patch("1..2", "@@ -1 +1,2 @@", "++ x")),
            hash(text_patch("1..2", "@@ -1 +1,2 @@", "++ y"))
        );
        assert_eq!(first.len(), 16);
    }

    #[test]
    fn only_the_named_file_counts() {
        let other = |added: &str| {
            format!(
                "{}diff --git a/b.rs b/b.rs\n--- a/b.rs\n+++ b/b.rs\n@@ -0,0 +1 @@\n+{added}\n",
                text_patch("1..2", "@@ -1 +1,2 @@", "two")
            )
        };
        assert_eq!(
            file_diff_hash(&other("x"), "a.rs"),
            file_diff_hash(&other("y"), "a.rs")
        );
        assert_ne!(
            file_diff_hash(&other("x"), "b.rs"),
            file_diff_hash(&other("y"), "b.rs")
        );
    }

    #[test]
    fn a_change_far_past_what_the_diff_view_shows_still_counts() {
        let long = |last: &str| {
            let mut patch = String::from(
                "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -0,0 +1,25001 @@\n",
            );
            for n in 0..25_000 {
                patch.push_str(&format!("+line {n}\n"));
            }
            patch.push_str(&format!("+{last}\n"));
            file_diff_hash(&patch, "a.rs")
        };
        assert_ne!(long("before"), long("after"));
    }

    #[test]
    fn a_change_of_mode_counts() {
        let plain = "diff --git a/run.sh b/run.sh\nnew file mode 100644\nindex 000..111\n--- /dev/null\n+++ b/run.sh\n@@ -0,0 +1 @@\n+echo\n";
        let executable = plain.replace("100644", "100755");
        assert_ne!(
            file_diff_hash(plain, "run.sh"),
            file_diff_hash(&executable, "run.sh")
        );
        let changed = "diff --git a/run.sh b/run.sh\nold mode 100644\nnew mode 100755\n";
        assert_ne!(
            file_diff_hash("diff --git a/run.sh b/run.sh\n", "run.sh"),
            file_diff_hash(changed, "run.sh")
        );
    }

    #[test]
    fn a_binary_file_that_changes_again_counts() {
        let binary = |index: &str| {
            let patch = format!(
                "diff --git a/p.png b/p.png\nindex {index} 100644\nBinary files a/p.png and b/p.png differ\n"
            );
            file_diff_hash(&patch, "p.png")
        };
        assert_ne!(binary("111..222"), binary("111..333"));
    }
}
