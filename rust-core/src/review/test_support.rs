//! What the tests of the run lifecycle, the view, and the app's calls share: a repository to
//! review, and the steps of a run.

use std::{
    fs,
    os::unix::io::AsRawFd,
    path::{Path, PathBuf},
    process::Command,
};

use super::{
    context::{ReviewRefChoice, ReviewRefKind},
    lifecycle::{PreparedReviewRun, ReviewRunResult},
    Review, ReviewAgent, ReviewDepth, ReviewDetail, ReviewFocusToggles, ReviewSettings,
};
use crate::{
    agents::{
        tasks::review::ReviewRunOptions, AgentAdapter, AgentTaskKind, EnvVar, RunSnapshot, RunState,
    },
    RepoSession,
};

pub(super) fn git(dir: &Path, args: &[&str]) -> String {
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
pub(super) fn fixture() -> (tempfile::TempDir, RepoSession) {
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

/// Ends another GitCraft's hold on its owner file. The lock is released by name, since tests
/// running alongside start programs, which hold a copy of the file for a moment.
pub(super) fn release(held: fs::File) {
    // SAFETY: the descriptor is open for as long as `held` is.
    assert_eq!(unsafe { libc::flock(held.as_raw_fd(), libc::LOCK_UN) }, 0);
}

pub(super) fn local(name: &str) -> ReviewRefChoice {
    ReviewRefChoice {
        name: name.into(),
        kind: ReviewRefKind::Local,
    }
}

pub(super) fn topic() -> ReviewRefChoice {
    local("topic")
}

pub(super) fn main_ref() -> ReviewRefChoice {
    local("main")
}

pub(super) fn settings() -> ReviewSettings {
    ReviewSettings {
        agent: ReviewAgent {
            adapter: "claude_code".into(),
            profile_id: None,
            model: None,
            effort: None,
            depth: ReviewDepth::Standard,
        },
        focus: ReviewFocusToggles::default(),
        context_text: String::new(),
    }
}

pub(super) fn options() -> ReviewRunOptions {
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

pub(super) fn reviewed_fixture() -> (tempfile::TempDir, RepoSession, Review) {
    let (repo, session) = fixture();
    let review = session
        .create_review(topic(), main_ref(), settings())
        .unwrap();
    (repo, session, review)
}

/// Adds a commit to `topic` and returns to `main`.
pub(super) fn move_topic(root: &Path) {
    git(root, &["switch", "-q", "topic"]);
    fs::write(root.join("c.txt"), "charlie\n").unwrap();
    git(root, &["add", "c.txt"]);
    git(root, &["commit", "-qm", "more"]);
    git(root, &["switch", "-q", "main"]);
}

pub(super) const ANSWER: &str = r#"{"summary":"One point.","intent":{"text":"t","source":"inferred"},"suggested_verdict":"comment","findings":[{"path":"b.txt","line_start":1,"line_end":1,"severity":"low","category":"style","title":"Check this","rationale":"Because.","suggested_patch":null,"confidence":0.5}],"prior":[]}"#;

pub(super) fn done(state: RunState, text: &str) -> RunSnapshot {
    RunSnapshot {
        run_id: "supervisor-1".into(),
        adapter: AgentAdapter::ClaudeCode,
        task: AgentTaskKind::Review,
        state,
        queue_position: None,
        started_at_ms: Some(1),
        finished_at_ms: Some(2),
        model_used: Some("claude-test".into()),
        input_tokens: Some(10),
        output_tokens: Some(20),
        result_text: (state == RunState::Succeeded).then(|| text.to_owned()),
        error: (state != RunState::Succeeded).then(|| "It stopped.".to_owned()),
        stderr_tail: None,
    }
}

pub(super) fn prepared() -> (tempfile::TempDir, RepoSession, Review, PreparedReviewRun) {
    let (repo, session, review) = reviewed_fixture();
    let run = session.prepare_review_run(&review.id, options()).unwrap();
    (repo, session, review, run)
}

pub(super) fn finish(
    session: &RepoSession,
    review: &Review,
    run: &PreparedReviewRun,
    snapshot: RunSnapshot,
) -> ReviewRunResult {
    session
        .finish_review_run(&review.id, &run.run_id, snapshot)
        .unwrap()
}

pub(super) fn read(session: &RepoSession, review: &Review) -> ReviewDetail {
    session.review_store().read_review(&review.id).unwrap()
}

pub(super) fn work_dir(prepared: &PreparedReviewRun) -> PathBuf {
    PathBuf::from(prepared.request.work_dir.clone().unwrap())
}
