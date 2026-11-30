//! The reviewer focus map: which files a person should look at first (design, *Findings*).
//!
//! It is worked out from the diff alone, with no agent. The signals are simple and the reasons
//! are shown beside each file, so the order can be explained and argued with.

/// What the map needs to know about one changed file.
#[derive(Clone, Debug)]
pub struct FocusInput<'a> {
    pub path: &'a str,
    /// `A` added, `M` modified, `D` deleted.
    pub status: char,
    pub added: u32,
    pub deleted: u32,
    /// The file's patch, if it was read. Used to spot new public API.
    pub patch: Option<&'a str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FocusEntry {
    pub path: String,
    /// Higher means look sooner.
    pub score: u32,
    pub reasons: Vec<String>,
}

const SECURITY_WORDS: [&str; 14] = [
    "auth",
    "login",
    "logout",
    "session",
    "token",
    "password",
    "passwd",
    "crypt",
    "permission",
    "oauth",
    "jwt",
    "keychain",
    "credential",
    "sandbox",
];
const MANIFESTS: [&str; 14] = [
    "cargo.toml",
    "package.json",
    "package.swift",
    "go.mod",
    "gemfile",
    "requirements.txt",
    "pyproject.toml",
    "podfile",
    "build.gradle",
    "pom.xml",
    "composer.json",
    "mix.exs",
    "pubspec.yaml",
    "project.yml",
];
const BUILD_NAMES: [&str; 6] = [
    "dockerfile",
    "makefile",
    "info.plist",
    "entitlements",
    ".gitlab-ci.yml",
    "build.rs",
];

pub fn is_test_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let mut parts: Vec<&str> = lower.split('/').collect();
    let name = parts.pop().unwrap_or("");
    parts.iter().any(|dir| {
        matches!(
            *dir,
            "test" | "tests" | "spec" | "specs" | "__tests__" | "uitests" | "testing"
        )
    }) || name.starts_with("test_")
        || name.contains("_test.")
        || name.contains(".test.")
        || name.contains(".spec.")
        || name.contains("_tests.")
        || name
            .rsplit_once('.')
            .is_some_and(|(stem, _)| stem.ends_with("tests") || stem.ends_with("spec"))
}

fn is_docs(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".md")
        || lower.ends_with(".txt")
        || lower.ends_with(".rst")
        || lower.starts_with("docs/")
}

/// Whether the patch adds a line that declares public API, in the languages this repository
/// is likely to hold. A heuristic: it can miss, and it can match inside a comment.
fn adds_public_api(patch: &str) -> bool {
    patch.lines().any(|line| {
        let Some(code) = line.strip_prefix('+') else {
            return false;
        };
        if code.starts_with("++") {
            return false;
        }
        let code = code.trim_start();
        ["pub ", "pub(crate) ", "public ", "open ", "export "]
            .iter()
            .any(|prefix| code.starts_with(prefix))
            && !code.starts_with("pub(crate)") // crate-internal is not public API
    })
}

fn score_one(file: &FocusInput<'_>) -> FocusEntry {
    let lower = file.path.to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    let test = is_test_path(file.path);
    let mut score = 0;
    let mut reasons = Vec::new();
    let mut add = |points: u32, reason: &str| {
        score += points;
        reasons.push(reason.to_owned());
    };

    if !test && SECURITY_WORDS.iter().any(|word| lower.contains(word)) {
        add(50, "Touches authentication or security code");
    }
    if lower.contains("migrat") || name.ends_with(".sql") || name.starts_with("schema.") {
        add(45, "Database migration or schema");
    }
    if test && file.status == 'D' {
        add(40, "Deletes a test");
    }
    if !test && file.patch.is_some_and(adds_public_api) {
        add(40, "Adds or changes public API");
    }
    if MANIFESTS.contains(&name) {
        add(35, "Changes dependencies or project settings");
    }
    if BUILD_NAMES.contains(&name)
        || lower.starts_with(".github/")
        || lower.contains("/workflows/")
        || name.ends_with(".entitlements")
    {
        add(25, "Build, CI, or deployment configuration");
    }
    let changed = file.added + file.deleted;
    if changed >= 300 {
        add(20, &format!("Large change ({changed} lines)"));
    } else if changed >= 100 {
        add(10, &format!("Sizeable change ({changed} lines)"));
    }
    if file.status == 'A' && !test && !is_docs(file.path) {
        add(10, "New file");
    }
    if reasons.is_empty() {
        if test {
            reasons.push("Test".to_owned());
        } else if is_docs(file.path) {
            reasons.push("Documentation".to_owned());
        }
    }
    FocusEntry {
        path: file.path.to_owned(),
        score,
        reasons,
    }
}

/// The files in the order a person should read them: highest score first, then by path.
pub fn focus_map(files: &[FocusInput<'_>]) -> Vec<FocusEntry> {
    let mut entries: Vec<FocusEntry> = files.iter().map(score_one).collect();
    entries.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.path.cmp(&b.path)));
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input<'a>(path: &'a str, status: char, added: u32, deleted: u32) -> FocusInput<'a> {
        FocusInput {
            path,
            status,
            added,
            deleted,
            patch: None,
        }
    }

    fn first_reasons(entries: &[FocusEntry], path: &str) -> Vec<String> {
        entries
            .iter()
            .find(|e| e.path == path)
            .unwrap()
            .reasons
            .clone()
    }

    #[test]
    fn risky_files_come_before_plain_edits() {
        let files = [
            input("src/readme_tweak.rs", 'M', 2, 1),
            input("src/auth/token.rs", 'M', 5, 5),
            input("db/migrations/0042_add_users.sql", 'A', 30, 0),
            input("tests/login_test.rs", 'D', 0, 80),
            input("Cargo.toml", 'M', 1, 0),
            input("docs/notes.md", 'M', 3, 0),
        ];
        let order: Vec<_> = focus_map(&files).into_iter().map(|e| e.path).collect();
        assert_eq!(
            order,
            vec![
                "db/migrations/0042_add_users.sql",
                "src/auth/token.rs",
                "tests/login_test.rs",
                "Cargo.toml",
                "docs/notes.md",
                "src/readme_tweak.rs",
            ]
        );
    }

    #[test]
    fn the_reasons_say_why() {
        let files = [
            input("src/auth/token.rs", 'M', 5, 5),
            input("tests/a_test.rs", 'D', 0, 9),
            input("db/migrate/1.sql", 'A', 1, 0),
        ];
        let map = focus_map(&files);
        assert_eq!(
            first_reasons(&map, "src/auth/token.rs"),
            vec!["Touches authentication or security code"]
        );
        assert_eq!(
            first_reasons(&map, "tests/a_test.rs"),
            vec!["Deletes a test"]
        );
        assert!(first_reasons(&map, "db/migrate/1.sql")
            .contains(&"Database migration or schema".to_owned()));
    }

    #[test]
    fn a_deleted_non_test_file_is_not_called_a_deleted_test() {
        let map = focus_map(&[input("src/old.rs", 'D', 0, 40)]);
        assert!(map[0].reasons.is_empty());
    }

    #[test]
    fn a_test_about_auth_is_not_treated_as_security_code() {
        let map = focus_map(&[input("tests/auth_flow_test.rs", 'M', 3, 1)]);
        assert_eq!(map[0].score, 0);
        assert_eq!(map[0].reasons, vec!["Test"]);
    }

    #[test]
    fn new_public_api_is_spotted_but_internal_and_removed_lines_are_not() {
        let public = "diff --git a/x b/x\n+++ b/x\n@@ -1 +1,2 @@\n+    pub fn run() {}\n";
        let internal = "+pub(crate) fn helper() {}\n+fn private() {}\n-pub fn gone() {}\n";
        let file = |patch| FocusInput {
            patch: Some(patch),
            ..input("src/lib.rs", 'M', 1, 0)
        };
        assert!(focus_map(&[file(public)])[0]
            .reasons
            .contains(&"Adds or changes public API".to_owned()));
        assert!(focus_map(&[file(internal)])[0].reasons.is_empty());
        let swift = "+public struct Thing {}\n";
        assert_eq!(focus_map(&[file(swift)])[0].score, 40);
        // A file header line starting with `+++` is not a declaration.
        assert_eq!(focus_map(&[file("+++ b/pub x\n")])[0].score, 0);
    }

    #[test]
    fn size_and_new_files_add_a_little() {
        let map = focus_map(&[
            input("src/big.rs", 'M', 250, 100),
            input("src/mid.rs", 'M', 90, 20),
            input("src/new.rs", 'A', 10, 0),
            input("docs/new.md", 'A', 10, 0),
        ]);
        assert_eq!(map[0].path, "src/big.rs");
        assert_eq!(
            first_reasons(&map, "src/big.rs"),
            vec!["Large change (350 lines)"]
        );
        assert_eq!(
            first_reasons(&map, "src/mid.rs"),
            vec!["Sizeable change (110 lines)"]
        );
        assert_eq!(first_reasons(&map, "src/new.rs"), vec!["New file"]);
        assert_eq!(first_reasons(&map, "docs/new.md"), vec!["Documentation"]);
    }

    #[test]
    fn the_order_is_stable_and_ties_are_by_path() {
        let files = [
            input("b.rs", 'M', 1, 1),
            input("a.rs", 'M', 1, 1),
            input("c.rs", 'M', 1, 1),
        ];
        let first: Vec<_> = focus_map(&files).into_iter().map(|e| e.path).collect();
        let reversed: Vec<_> = focus_map(&[files[2].clone(), files[1].clone(), files[0].clone()])
            .into_iter()
            .map(|e| e.path)
            .collect();
        assert_eq!(first, vec!["a.rs", "b.rs", "c.rs"]);
        assert_eq!(first, reversed);
    }

    #[test]
    fn test_path_detection_covers_common_conventions() {
        for path in [
            "tests/x.rs",
            "src/foo_test.go",
            "test_foo.py",
            "app/Foo.test.ts",
            "app/Foo.spec.ts",
            "Tests/AppTests/ThingTests.swift",
            "UITests/LoginUITests.swift",
            "src/store_tests.rs",
        ] {
            assert!(is_test_path(path), "{path}");
        }
        for path in [
            "src/contest.rs",
            "src/latest.rs",
            "src/attestation.rs",
            "src/main.rs",
        ] {
            assert!(!is_test_path(path), "{path}");
        }
    }
}
