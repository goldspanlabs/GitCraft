use std::{fs, path::Path, process::Command};

use super::*;
use crate::review::{context::RefKind, FocusToggles, ReviewAgent, ReviewDepth};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "Tester")
        .env("GIT_AUTHOR_EMAIL", "tester@gitcraft.local")
        .env("GIT_COMMITTER_NAME", "Tester")
        .env("GIT_COMMITTER_EMAIL", "tester@gitcraft.local")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// `main`, and a `topic` branch that adds a small file, a secret, and a very large file.
fn fixture() -> (tempfile::TempDir, RepoSession) {
    let repo = tempfile::tempdir().unwrap();
    let root = repo.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.name", "Tester"]);
    git(root, &["config", "user.email", "tester@gitcraft.local"]);
    fs::write(root.join("a.txt"), "alpha\n").unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "initial"]);
    git(root, &["switch", "-qc", "topic"]);
    fs::write(root.join("b.txt"), "bravo\n").unwrap();
    fs::write(root.join(".env"), "TOKEN=abc\n").unwrap();
    fs::write(root.join("big.txt"), "a line of text\n".repeat(14_000)).unwrap();
    git(root, &["add", "-A", "-f"]);
    git(root, &["commit", "-qm", "topic"]);
    git(root, &["switch", "-q", "main"]);
    let session = RepoSession::new(root.to_string_lossy().into_owned()).unwrap();
    (repo, session)
}

fn local(name: &str) -> RefChoice {
    RefChoice {
        name: name.into(),
        kind: RefKind::Local,
    }
}

fn topic() -> RefChoice {
    local("topic")
}

fn main_ref() -> RefChoice {
    local("main")
}

fn settings() -> ReviewSettings {
    ReviewSettings {
        agent: ReviewAgent {
            adapter: "claude_code".into(),
            profile_id: None,
            model: None,
            effort: None,
            depth: ReviewDepth::Standard,
        },
        focus: FocusToggles::default(),
        context_text: String::new(),
    }
}

// ----- creating a review -----

#[test]
fn a_new_review_saves_the_diff_without_secrets_or_oversize_files() {
    let (repo, session) = fixture();
    let review = session
        .create_review(topic(), main_ref(), settings())
        .unwrap();
    assert_eq!(review.branch, "topic");
    assert_eq!(review.base_ref, "refs/heads/main");
    assert_eq!(review.head_oid, git(repo.path(), &["rev-parse", "topic"]));
    let (header, patch) = session
        .review_store()
        .read_snapshot(&review.id, &review.merge_base_oid, &review.head_oid)
        .unwrap();
    assert!(patch.contains("+bravo"));
    assert!(!patch.contains("TOKEN=abc") && !patch.contains("a line of text"));
    let stored: Vec<_> = header
        .files
        .iter()
        .map(|f| (f.path.as_str(), f.stored))
        .collect();
    assert_eq!(
        stored,
        [(".env", false), ("b.txt", true), ("big.txt", false)]
    );
    assert!(header.files[1].patch_bytes > 0);
    assert_eq!(git(repo.path(), &["status", "--porcelain"]), "");
}

#[test]
fn a_branch_with_nothing_to_review_creates_nothing() {
    let (_repo, session) = fixture();
    assert!(session
        .create_review(main_ref(), main_ref(), settings())
        .is_err());
    assert!(session.review_store().list_reviews().unwrap().is_empty());
}
