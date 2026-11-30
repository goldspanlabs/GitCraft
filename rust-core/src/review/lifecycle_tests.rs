use std::{
    fs,
    os::unix::io::AsRawFd,
    path::{Path, PathBuf},
    process::Command,
};

use super::*;
use crate::{
    agents::{AgentAdapter, EnvVar},
    review::{context::RefKind, FocusToggles, ReviewAgent, ReviewDepth, RunKind, RunOutcome},
};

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

// ----- preparing a run -----

fn options() -> ReviewRunOptions {
    ReviewRunOptions {
        adapter: AgentAdapter::ClaudeCode,
        binary_path: Some("/bin/sh".into()),
        binary_version: None,
        depth: ReviewDepth::Standard,
        model: None,
        effort: None,
        profile_env: vec![],
        secret_env: vec![EnvVar {
            name: "TOKEN".into(),
            value: "sk-test-secret".into(),
        }],
    }
}

/// The text of every file under `dir` that is not compressed.
fn dir_text(dir: &Path) -> String {
    let mut out = String::new();
    for entry in fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.push_str(&dir_text(&path));
        } else if path.extension().is_none_or(|e| e != "gz") {
            out.push_str(&String::from_utf8_lossy(&fs::read(&path).unwrap()));
        }
    }
    out
}

fn reviewed_fixture() -> (tempfile::TempDir, RepoSession, Review) {
    let (repo, session) = fixture();
    let review = session
        .create_review(topic(), main_ref(), settings())
        .unwrap();
    (repo, session, review)
}

fn work_dir(prepared: &PreparedReviewRun) -> PathBuf {
    PathBuf::from(prepared.request.work_dir.clone().unwrap())
}

/// Adds a commit to `topic` and returns to `main`.
fn move_topic(root: &Path) {
    git(root, &["switch", "-q", "topic"]);
    fs::write(root.join("c.txt"), "charlie\n").unwrap();
    git(root, &["add", "c.txt"]);
    git(root, &["commit", "-qm", "more"]);
    git(root, &["switch", "-q", "main"]);
}

#[test]
fn preparing_records_the_run_and_points_the_request_at_a_worktree() {
    let (repo, session, review) = reviewed_fixture();
    let before = git(repo.path(), &["for-each-ref"]);
    let prepared = session.prepare_review_run(&review.id, options()).unwrap();
    let work = work_dir(&prepared);
    assert!(work.join("b.txt").exists() && !work.join(".env").exists());
    assert!(prepared.request.stdin_text.contains("+bravo"));
    assert!(!prepared.request.stdin_text.contains("TOKEN=abc"));
    let detail = session.review_store().read_review(&review.id).unwrap();
    assert_eq!(detail.runs[0].id, prepared.run_id);
    assert_eq!(detail.runs[0].state, RunOutcome::Running);
    assert!(detail.runs[0].owner.is_some() && detail.runs[0].started_at_ms.is_some());
    assert_eq!(git(repo.path(), &["for-each-ref"]), before);
    assert_eq!(git(repo.path(), &["status", "--porcelain"]), "");
    assert!(!dir_text(&repo.path().join(".git/gitcraft")).contains("sk-test-secret"));
    // One run at a time, and the running one is left alone.
    assert!(session.prepare_review_run(&review.id, options()).is_err());
    assert!(work.exists());
    assert_eq!(
        session.open_review(&review.id).unwrap().runs[0].state,
        RunOutcome::Running
    );
    assert!(session.abandoned_review_worktrees().unwrap().is_empty());
}

#[test]
fn the_head_is_the_one_resolved_at_the_start() {
    let (repo, session, review) = reviewed_fixture();
    move_topic(repo.path());
    let first = git(repo.path(), &["rev-parse", "topic"]);
    let prepared = session.prepare_review_run(&review.id, options()).unwrap();
    move_topic_again(repo.path());
    let store = session.review_store();
    let run = &store.read_review(&review.id).unwrap().runs[0];
    assert_eq!(run.head_oid, first);
    assert!(store
        .read_snapshot(&review.id, &run.merge_base_oid, &first)
        .is_ok());
    assert_eq!(git(&work_dir(&prepared), &["rev-parse", "HEAD"]), first);
    assert!(prepared.request.stdin_text.contains("+charlie"));
    assert!(!prepared.request.stdin_text.contains("+delta"));
}

fn move_topic_again(root: &Path) {
    git(root, &["switch", "-q", "topic"]);
    fs::write(root.join("d.txt"), "delta\n").unwrap();
    git(root, &["add", "d.txt"]);
    git(root, &["commit", "-qm", "even more"]);
    git(root, &["switch", "-q", "main"]);
}

#[test]
fn a_failed_preparation_leaves_nothing_running() {
    let (_repo, session, review) = reviewed_fixture();
    let mut bad = options();
    bad.adapter = AgentAdapter::Codex;
    bad.binary_version = Some("codex-cli 0.100.0".into()); // refused by the request builder
    assert!(session.prepare_review_run(&review.id, bad).is_err());
    let runs = session.review_store().read_review(&review.id).unwrap().runs;
    assert_eq!(runs[0].state, RunOutcome::Failed);
    assert!(runs[0].error.as_deref().unwrap().contains("0.171.0"));
    assert!(session.leftover_review_worktrees(&[]).unwrap().is_empty());
    session.prepare_review_run(&review.id, options()).unwrap();
}

#[test]
fn discarding_a_run_removes_its_worktree() {
    let (_repo, session, review) = reviewed_fixture();
    let prepared = session.prepare_review_run(&review.id, options()).unwrap();
    session
        .discard_review_run(&review.id, &prepared.run_id)
        .unwrap();
    assert!(!work_dir(&prepared).exists());
    let run = session.review_store().read_review(&review.id).unwrap().runs[0].clone();
    assert_eq!(
        (run.kind, run.state),
        (RunKind::Review, RunOutcome::Cancelled)
    );
    // Again changes nothing.
    session
        .discard_review_run(&review.id, &prepared.run_id)
        .unwrap();
    assert!(session
        .discard_review_run(&review.id, &"0".repeat(32))
        .is_err());
    session.prepare_review_run(&review.id, options()).unwrap();
}

#[test]
fn a_deleted_branch_cannot_be_reviewed() {
    let (repo, session, review) = reviewed_fixture();
    git(repo.path(), &["branch", "-qD", "topic"]);
    assert!(session.prepare_review_run(&review.id, options()).is_err());
    assert!(session
        .review_store()
        .read_review(&review.id)
        .unwrap()
        .runs
        .is_empty());
}

#[test]
fn a_worktree_of_a_live_owner_is_not_left_over() {
    let (repo, session, review) = reviewed_fixture();
    // Another GitCraft: an owner file whose lock this test holds.
    let other = "b".repeat(32);
    let owners = repo.path().join(".git/gitcraft/owners");
    fs::create_dir_all(&owners).unwrap();
    let held = fs::File::create(owners.join(&other)).unwrap();
    // SAFETY: the descriptor is open for as long as `held` is.
    assert_eq!(unsafe { libc::flock(held.as_raw_fd(), libc::LOCK_EX) }, 0);
    let run = session
        .review_store()
        .record_run(
            &review.id,
            new_run(
                RunKind::Review,
                (&review.head_oid, &review.base_oid, &review.merge_base_oid),
                other.clone(),
            ),
        )
        .unwrap();
    session
        .create_review_worktree(&run.id, &review.head_oid)
        .unwrap();
    assert!(session.abandoned_review_worktrees().unwrap().is_empty());
    assert_eq!(
        session.open_review(&review.id).unwrap().runs[0].state,
        RunOutcome::Running
    );
    drop(held);
    assert_eq!(session.abandoned_review_worktrees().unwrap(), [run.id]);
    assert_eq!(
        session.open_review(&review.id).unwrap().runs[0].state,
        RunOutcome::Failed
    );
}
