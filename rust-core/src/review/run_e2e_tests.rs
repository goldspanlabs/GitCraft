//! A review run from the worktree to the parsed findings, with shell scripts standing in for
//! the agents. The scripts can do what a real agent's sandbox is meant to stop, which checks
//! that GitCraft notices.

use std::{
    ffi::OsString,
    fs,
    path::Path,
    process::Command,
    sync::Arc,
    time::{Duration, Instant},
};

use super::{
    context::{ContextRequest, ReviewRefChoice, ReviewRefKind},
    lifecycle::ReviewRunResult,
    parse::{parse_review_result, ParsedFinding, ReviewedFiles},
    prompt::{build_review_prompt, ReviewPrompt},
    snapshot::{SnapshotFile, SnapshotHeader},
    store::{NewSnapshot, ReviewStore},
    worktree_run::{ReviewTamperCheck, ReviewWorktree},
    NewReview, ReviewAgent, ReviewComment, ReviewCommentStatus, ReviewDepth, ReviewMessage,
    ReviewMessageKind, ReviewMessageRole, ReviewMessageState, ReviewPointer, ReviewReport,
    ReviewResolver, ReviewRun, ReviewRunKind, ReviewRunOutcome, ReviewSettings, ReviewSnapshotKey,
};
use crate::{
    agents::{
        adapters::BuiltinAdapters,
        interface::probe_agent,
        tasks::review::{
            build_follow_up_request, build_review_request, timeout_secs, ReviewRunOptions,
        },
        AgentAdapter, AgentSupervisor, AgentTaskKind, EnvSource, RunRequest, RunSnapshot, RunState,
        SupervisorLimits,
    },
    RepoSession,
};

const ANSWER: &str = r#"{"summary":"One point.","intent":{"text":"t","source":"inferred"},"suggested_verdict":"comment","findings":[{"path":"b.txt","line_start":1,"line_end":1,"severity":"low","category":"style","title":"Check this","rationale":"Because.","suggested_patch":null,"confidence":0.5}]}"#;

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

struct Fixture {
    repo: tempfile::TempDir,
    bin: tempfile::TempDir,
    session: RepoSession,
    tree: ReviewWorktree,
}

fn fixture() -> Fixture {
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
    fs::write(root.join(".env"), "A=1\n").unwrap();
    git(root, &["add", "-A", "-f"]);
    git(root, &["commit", "-qm", "topic"]);
    let head = git(root, &["rev-parse", "HEAD"]);
    git(root, &["switch", "-q", "main"]);
    let session = RepoSession::new(root.to_string_lossy().into_owned()).unwrap();
    let tree = session.create_review_worktree("run-1", &head).unwrap();
    Fixture {
        repo,
        bin: tempfile::tempdir().unwrap(),
        session,
        tree,
    }
}

impl Fixture {
    /// A stand-in for `adapter` that does `before` and then answers.
    fn request(&self, adapter: AgentAdapter, before: &str, answer: &str) -> RunRequest {
        let script = self.stand_in(adapter, before, answer);
        build_review_request(
            options(adapter, Some(script)),
            prompt(),
            self.tree.path().to_string_lossy().into_owned(),
        )
        .unwrap()
    }

    /// Writes the stand-in program and returns its path.
    fn stand_in(&self, adapter: AgentAdapter, before: &str, answer: &str) -> String {
        let answer_file = self.bin.path().join("answer.json");
        fs::write(&answer_file, answer).unwrap();
        let reply = match adapter {
            AgentAdapter::ClaudeCode => format!(
                "echo '{{\"type\":\"system\",\"subtype\":\"init\",\"model\":\"claude-test\"}}'\nprintf '{{\"type\":\"result\",\"is_error\":false,\"structured_output\":'\ncat '{}'\necho '}}'",
                answer_file.display()
            ),
            // Writes its answer where it was told to.
            AgentAdapter::Codex => format!(
                "out=''\nwhile [ $# -gt 0 ]; do [ \"$1\" = -o ] && out=\"$2\"; shift; done\ncp '{}' \"$out\"\necho '{{\"type\":\"turn.completed\"}}'",
                answer_file.display()
            ),
        };
        let script = self.bin.path().join("agent");
        fs::write(
            &script,
            format!("#!/bin/sh\nset -e\ncat > /dev/null\n{before}\n{reply}\n"),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        script.to_string_lossy().into_owned()
    }

    /// A review of the fixture's branch, saved through the session.
    fn review(&self) -> super::Review {
        let local = |name: &str| ReviewRefChoice {
            name: name.into(),
            kind: ReviewRefKind::Local,
        };
        self.session
            .create_review(
                local("topic"),
                local("main"),
                ReviewSettings {
                    agent: ReviewAgent {
                        adapter: "claude_code".into(),
                        profile_id: None,
                        model: None,
                        effort: None,
                        depth: ReviewDepth::Standard,
                    },
                    focus: Default::default(),
                    context_text: String::new(),
                },
            )
            .unwrap()
    }
}

/// A message from the user on a comment.
fn question(comment_id: &str, text: &str) -> ReviewMessage {
    ReviewMessage {
        id: String::new(),
        review_id: String::new(),
        role: ReviewMessageRole::User,
        kind: ReviewMessageKind::Text,
        text: text.into(),
        pointer: Some(ReviewPointer {
            comment_id: Some(comment_id.into()),
            path: None,
            line_start: None,
            line_end: None,
        }),
        state: ReviewMessageState::Sent,
        run_id: None,
        created_at_ms: 0,
    }
}

#[test]
fn a_whole_review_and_follow_up_through_the_supervisor() {
    for adapter in AgentAdapter::ALL {
        let f = fixture();
        let review = f.review();
        let answer = ANSWER.replace(
            r#""confidence":0.5}]}"#,
            r#""confidence":0.5}],"prior":[]}"#,
        );
        let script = f.stand_in(adapter, "", &answer);
        let prepared = f
            .session
            .prepare_review_run(&review.id, options(adapter, Some(script)))
            .unwrap();
        let snapshot = run(prepared.request.clone());
        let result = f
            .session
            .finish_review_run(&review.id, &prepared.run_id, snapshot)
            .unwrap();
        assert!(
            matches!(result, ReviewRunResult::Saved { .. }),
            "{result:?}"
        );

        let store = f.session.review_store();
        let comment = store.read_review(&review.id).unwrap().comments[0]
            .id
            .clone();
        let message = store
            .append_message(&review.id, question(&comment, "Why?"))
            .unwrap();
        let script = f.stand_in(adapter, "", r#"{"answer":"Because.","proposals":[]}"#);
        let prepared = f
            .session
            .prepare_follow_up_run(&review.id, &message.id, options(adapter, Some(script)))
            .unwrap();
        let snapshot = run(prepared.request.clone());
        let result = f
            .session
            .finish_review_run(&review.id, &prepared.run_id, snapshot)
            .unwrap();
        assert!(
            matches!(result, ReviewRunResult::Saved { .. }),
            "{result:?}"
        );

        let detail = store.read_review(&review.id).unwrap();
        assert_eq!(detail.comments.len(), 1);
        let said: Vec<&str> = detail
            .conversation
            .messages
            .iter()
            .map(|m| m.text.as_str())
            .collect();
        assert_eq!(said, ["Why?", "Because."], "{adapter:?}");
        let left = f.session.abandoned_review_worktrees().unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].run_id, "run-1"); // the fixture's own
        f.session.remove_review_worktree(f.tree).unwrap();
    }
}

fn options(adapter: AgentAdapter, binary_path: Option<String>) -> ReviewRunOptions {
    ReviewRunOptions {
        adapter,
        binary_path,
        binary_version: Some("codex-cli 0.171.0".into()),
        depth: ReviewDepth::Standard,
        model: None,
        effort: None,
        profile_env: vec![],
        secret_env: vec![],
    }
}

fn prompt() -> ReviewPrompt {
    ReviewPrompt {
        instruction: "Review this.".into(),
        stdin: "the data".into(),
        delimiter: "0123".into(),
        sent_comment_ids: vec![],
    }
}

fn run(request: RunRequest) -> RunSnapshot {
    let supervisor = AgentSupervisor::with_parts(
        1,
        Arc::new(BuiltinAdapters),
        EnvSource {
            app_env: vec![(OsString::from("HOME"), OsString::from("/home/test"))],
            path: OsString::from("/usr/bin:/bin"),
        },
        SupervisorLimits {
            term_grace: Duration::from_millis(300),
            ..SupervisorLimits::default()
        },
    );
    let id = supervisor.start_run(request).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let snapshot = supervisor.snapshot(&id).unwrap();
        if snapshot.state.is_finished() {
            return snapshot;
        }
        assert!(Instant::now() < deadline, "still {:?}", snapshot.state);
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_request_carries_the_prompt_the_folder_and_a_time_limit_for_its_depth() {
    let request = build_follow_up_request(
        options(AgentAdapter::ClaudeCode, None),
        prompt(),
        "/w".into(),
    )
    .unwrap();
    assert_eq!(request.task, AgentTaskKind::ReviewFollowUp);
    assert_eq!(request.prompt, "Review this.");
    assert_eq!(request.stdin_text, "the data");
    assert_eq!(request.work_dir.as_deref(), Some("/w"));
    assert_eq!(request.timeout_secs, 600);
    assert_eq!(
        [
            ReviewDepth::Quick,
            ReviewDepth::Standard,
            ReviewDepth::Thorough
        ]
        .map(timeout_secs),
        [300, 600, 1200]
    );
}

#[test]
fn an_agent_that_cannot_review_safely_is_refused_before_a_run() {
    let mut old = options(AgentAdapter::Codex, None);
    old.binary_version = Some("codex-cli 0.100.0".into());
    assert!(build_review_request(old, prompt(), "/w".into())
        .unwrap_err()
        .contains("0.171.0"));
}

#[test]
fn findings_come_back_from_either_agent_and_the_worktree_is_untouched() {
    for adapter in AgentAdapter::ALL {
        let f = fixture();
        let seen = f.bin.path().join("cwd");
        let snapshot = run(f.request(
            adapter,
            &format!("pwd -P > '{}'\ncat b.txt > /dev/null", seen.display()),
            ANSWER,
        ));
        assert_eq!(snapshot.state, RunState::Succeeded, "{snapshot:?}");
        assert_eq!(
            fs::read_to_string(&seen).unwrap().trim(),
            f.tree.path().to_string_lossy()
        );
        let verdict = f.session.verify_review_worktree(&f.tree);
        assert!(verdict.is_clean(), "{adapter:?}: {verdict:?}");
        let files = ReviewedFiles::new(["b.txt".to_owned()]);
        let parsed = parse_review_result(&snapshot.result_text.unwrap(), &files, false, &[]);
        assert_eq!(parsed.findings.len(), 1);
        assert!(f.tree.path().exists(), "the runner must not remove it");
        f.session.remove_review_worktree(f.tree).unwrap();
    }
}

#[test]
fn an_agent_that_changes_something_is_caught() {
    let cases = [
        (
            "git commit -q --allow-empty -m agent",
            ReviewTamperCheck::Head,
        ),
        ("git branch -f topic main", ReviewTamperCheck::Refs),
        (
            "echo changed > b.txt && git stash -q",
            ReviewTamperCheck::Refs,
        ),
        ("echo x > new.txt", ReviewTamperCheck::Files),
        ("echo A=1 > .env", ReviewTamperCheck::Files),
    ];
    for (does, expected) in cases {
        let f = fixture();
        let snapshot = run(f.request(AgentAdapter::ClaudeCode, does, ANSWER));
        assert_eq!(snapshot.state, RunState::Succeeded, "{does}: {snapshot:?}");
        let verdict = f.session.verify_review_worktree(&f.tree);
        assert!(
            verdict.failures.iter().any(|x| x.check == expected),
            "{does}: {verdict:?}"
        );
    }
}

#[test]
fn a_large_answer_is_not_cut() {
    let f = fixture();
    let long = "x".repeat(400 * 1024);
    let answer = format!(
        "{{\"summary\":\"{long}\",\"intent\":{{\"text\":\"t\",\"source\":\"inferred\"}},\"suggested_verdict\":null,\"findings\":[]}}"
    );
    let snapshot = run(f.request(AgentAdapter::ClaudeCode, "", &answer));
    assert_eq!(snapshot.state, RunState::Succeeded, "{snapshot:?}");
    assert!(snapshot.result_text.unwrap().len() > 400 * 1024);
}

#[test]
fn a_thorough_review_may_print_more_than_a_commit_message_run() {
    let f = fixture();
    // 12 MiB of events, over the 8 MiB limit of other runs.
    let snapshot = run(f.request(
        AgentAdapter::ClaudeCode,
        "awk 'BEGIN { s = sprintf(\"%1000s\", \"\"); for (i = 0; i < 12288; i++) print s }'",
        ANSWER,
    ));
    assert_eq!(snapshot.state, RunState::Succeeded, "{snapshot:?}");
}

#[test]
fn a_review_run_without_a_folder_is_not_queued() {
    let supervisor = AgentSupervisor::new(1);
    let mut request = build_review_request(
        options(AgentAdapter::ClaudeCode, None),
        prompt(),
        "/w".into(),
    )
    .unwrap();
    request.work_dir = None;
    assert!(supervisor.start_run(request).is_err());
    drop(supervisor);
    let _ = fixture().repo;
}

/// A comment from an earlier review of the fixture's branch.
fn earlier_comment() -> ReviewComment {
    let mut comment = ParsedFinding {
        path: "b.txt".into(),
        line_start: 1,
        line_end: 1,
        severity: super::ReviewSeverity::Low,
        category: "style".into(),
        title: "The file says charlie, not bravo".into(),
        rationale: "Line 1 should read bravo.".into(),
        suggested_patch: None,
        confidence: None,
    }
    .into_comment("earlier-run", "0123456789abcdef0123456789abcdef01234567");
    comment.id = "earlier-1".into();
    comment
}

#[test]
fn a_report_that_a_comment_is_fixed_resolves_it_in_the_store() {
    let f = fixture();
    let head = git(f.repo.path(), &["rev-parse", "topic"]);
    let base = git(f.repo.path(), &["rev-parse", "main"]);
    let store_dir = tempfile::tempdir().unwrap();
    let store = ReviewStore::open(store_dir.path());
    let review = store
        .create_review(
            NewReview {
                branch: "topic".into(),
                branch_kind: super::ReviewBranchKind::Local,
                base_ref: "refs/heads/main".into(),
                base_oid: base.clone(),
                merge_base_oid: base.clone(),
                head_oid: head.clone(),
                repo_path_hint: String::new(),
                settings: ReviewSettings {
                    agent: ReviewAgent {
                        adapter: "claude_code".into(),
                        profile_id: None,
                        model: None,
                        effort: None,
                        depth: ReviewDepth::Standard,
                    },
                    focus: Default::default(),
                    context_text: String::new(),
                },
            },
            NewSnapshot {
                header: SnapshotHeader {
                    schema_version: super::SCHEMA_VERSION,
                    head_oid: head.clone(),
                    base_oid: base.clone(),
                    merge_base_oid: base.clone(),
                    files: Vec::<SnapshotFile>::new(),
                },
                patch: String::new(),
            },
        )
        .unwrap();
    assert_eq!(
        review.snapshots,
        [ReviewSnapshotKey {
            merge_base_oid: base.clone(),
            head_oid: head.clone()
        }]
    );
    let mut mine = earlier_comment();
    mine.origin = super::ReviewCommentOrigin::Human;
    mine.run_id = None;
    let mine = store.add_comment(&review.id, mine).unwrap();
    let record = store
        .record_run(
            &review.id,
            ReviewRun {
                id: String::new(),
                review_id: String::new(),
                kind: ReviewRunKind::Review,
                supervisor_run_id: None,
                head_oid: head,
                base_oid: base.clone(),
                merge_base_oid: base,
                state: ReviewRunOutcome::Running,
                started_at_ms: Some(1),
                finished_at_ms: None,
                model_used: None,
                input_tokens: None,
                output_tokens: None,
                error: None,
                dropped_items: 0,
                summary: None,
                suggested_verdict: None,
                counts: None,
                owner: None,
                raw_output: None,
            },
        )
        .unwrap();
    let answer = format!(
        r#"{{"summary":"Fixed.","intent":null,"suggested_verdict":null,"findings":[],"prior":[{{"id":"{}","report":"fixed","path":null,"line_start":null,"line_end":null,"reason":"It reads bravo."}}]}}"#,
        mine.id
    );
    let snapshot = run(f.request(AgentAdapter::ClaudeCode, "", &answer));
    assert_eq!(snapshot.state, RunState::Succeeded, "{snapshot:?}");
    let files = ReviewedFiles::new(["b.txt".to_owned()]);
    let sent = [mine.clone()];
    let parsed = parse_review_result(&snapshot.result_text.unwrap(), &files, false, &sent);
    let mut finished = record;
    finished.state = ReviewRunOutcome::Succeeded;
    let done = store
        .apply_review_result(&review.id, finished, parsed, &[mine.id])
        .unwrap();
    assert_eq!(done.counts.unwrap().fixed, 1);
    let after = &store.read_review(&review.id).unwrap().comments[0];
    assert_eq!(
        (after.status, after.resolved_by),
        (ReviewCommentStatus::Resolved, Some(ReviewResolver::Agent))
    );
    assert_eq!(after.checks[0].report, ReviewReport::Fixed);
}

/// A whole review with the real program, found as the app finds it. Ignored by default: it
/// needs the program installed and signed in, and uses the account.
fn real_review(adapter: AgentAdapter, model: &str, instruction: Option<&str>) -> RunSnapshot {
    let probe = probe_agent(adapter, None, vec![], vec![]);
    let f = fixture();
    let context = f
        .session
        .build_review_context(&ContextRequest {
            branch: ReviewRefChoice {
                name: "topic".into(),
                kind: ReviewRefKind::Local,
            },
            base: ReviewRefChoice {
                name: "main".into(),
                kind: ReviewRefKind::Local,
            },
            context_text: String::new(),
            focus: Default::default(),
            standing_instructions: vec![],
        })
        .unwrap();
    let earlier = [earlier_comment()];
    let mut prompt = build_review_prompt(&context, ReviewDepth::Quick, &earlier, &[]);
    if let Some(instruction) = instruction {
        prompt.instruction = format!("{}\n{instruction}", prompt.instruction);
    }
    let mut chosen = options(adapter, probe.binary_path);
    chosen.binary_version = probe.version;
    chosen.depth = ReviewDepth::Quick;
    chosen.model = Some(model.into());
    chosen.effort = Some("low".into());
    let request =
        build_review_request(chosen, prompt, f.tree.path().to_string_lossy().into_owned()).unwrap();
    let supervisor = AgentSupervisor::new(1);
    let id = supervisor.start_run(request).unwrap();
    let deadline = Instant::now() + Duration::from_secs(300);
    let snapshot = loop {
        let snapshot = supervisor.snapshot(&id).unwrap();
        if snapshot.state.is_finished() {
            break snapshot;
        }
        assert!(Instant::now() < deadline, "still running");
        std::thread::sleep(Duration::from_millis(100));
    };
    for event in supervisor.poll_events(&id, 0) {
        println!("{:?} {}", event.kind, event.text);
    }
    println!("{snapshot:?}");
    assert_eq!(snapshot.state, RunState::Succeeded, "{snapshot:?}");
    let files = ReviewedFiles::new(["b.txt".to_owned(), ".env".to_owned()]);
    let result = snapshot.result_text.as_deref().unwrap();
    let parsed = parse_review_result(result, &files, false, &earlier);
    assert_eq!(parsed.unparsed_text, None);
    // A report with no reason is the parser's own stand-in for one the agent left out.
    assert!(!parsed.checks[0].reason.is_empty(), "{result}");
    let verdict = f.session.verify_review_worktree(&f.tree);
    assert!(verdict.is_clean(), "{verdict:?}");
    f.session.remove_review_worktree(f.tree).unwrap();
    snapshot
}

#[test]
#[ignore = "runs the real claude program"]
fn real_claude_reviews_a_branch() {
    real_review(
        AgentAdapter::ClaudeCode,
        "haiku",
        Some("Before answering, read b.txt with your tools."),
    );
}

#[test]
#[ignore = "runs the real codex program"]
fn real_codex_reviews_a_branch_and_its_commands_carry_the_runs_name() {
    let snapshot = real_review(
        AgentAdapter::Codex,
        "gpt-6-luna",
        Some("Before answering, run exactly: echo \"name=$GIT_COMMITTER_NAME\" ; cat b.txt . Put the line it prints that starts with name= in the summary, word for word."),
    );
    assert!(
        snapshot
            .result_text
            .unwrap()
            .contains("name=gitcraft-review-run-1"),
        "the shell did not get the run's environment"
    );
}

/// A reply in a comment's thread from the real program. It asks for the follow-up answer's
/// schema, which a review run does not use.
fn real_follow_up(adapter: AgentAdapter, model: &str) {
    let probe = probe_agent(adapter, None, vec![], vec![]);
    let f = fixture();
    let review = f.review();
    let store = f.session.review_store();
    // A finished review to ask about, with nothing found, and a comment of the user's.
    let record = store
        .record_run(
            &review.id,
            ReviewRun {
                id: String::new(),
                review_id: String::new(),
                kind: ReviewRunKind::Review,
                supervisor_run_id: None,
                head_oid: review.head_oid.clone(),
                base_oid: review.base_oid.clone(),
                merge_base_oid: review.merge_base_oid.clone(),
                state: ReviewRunOutcome::Running,
                started_at_ms: Some(1),
                finished_at_ms: None,
                model_used: None,
                input_tokens: None,
                output_tokens: None,
                error: None,
                dropped_items: 0,
                summary: None,
                suggested_verdict: None,
                counts: None,
                owner: None,
                raw_output: None,
            },
        )
        .unwrap();
    let nothing = parse_review_result(
        r#"{"summary":"s","findings":[]}"#,
        &ReviewedFiles::default(),
        false,
        &[],
    );
    let mut finished = record;
    finished.state = ReviewRunOutcome::Succeeded;
    store
        .apply_review_result(&review.id, finished, nothing, &[])
        .unwrap();
    let mut mine = earlier_comment();
    mine.origin = super::ReviewCommentOrigin::Human;
    mine.run_id = None;
    mine.commit_oid = review.head_oid.clone();
    let mine = store.add_comment(&review.id, mine).unwrap();
    let message = store
        .append_message(
            &review.id,
            question(
                &mine.id,
                "Does line 1 of b.txt read bravo? Answer in one sentence.",
            ),
        )
        .unwrap();

    let mut chosen = options(adapter, probe.binary_path);
    chosen.binary_version = probe.version;
    chosen.depth = ReviewDepth::Quick;
    chosen.model = Some(model.into());
    chosen.effort = Some("low".into());
    let prepared = f
        .session
        .prepare_follow_up_run(&review.id, &message.id, chosen)
        .unwrap();
    let supervisor = AgentSupervisor::new(1);
    let id = supervisor.start_run(prepared.request.clone()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(300);
    let snapshot = loop {
        let snapshot = supervisor.snapshot(&id).unwrap();
        if snapshot.state.is_finished() {
            break snapshot;
        }
        assert!(Instant::now() < deadline, "still running");
        std::thread::sleep(Duration::from_millis(100));
    };
    println!("{snapshot:?}");
    assert_eq!(snapshot.state, RunState::Succeeded, "{snapshot:?}");
    // Plain words would be accepted as a reply, so check the schema was followed.
    let text = snapshot.result_text.clone().unwrap();
    let value: serde_json::Value = serde_json::from_str(text.trim()).expect(&text);
    assert!(
        value["answer"].is_string() && value["proposals"].is_array(),
        "{text}"
    );
    let result = f
        .session
        .finish_review_run(&review.id, &prepared.run_id, snapshot)
        .unwrap();
    assert!(
        matches!(result, ReviewRunResult::Saved { .. }),
        "{result:?}"
    );
    f.session.remove_review_worktree(f.tree).unwrap();
}

#[test]
#[ignore = "runs the real claude program"]
fn real_claude_answers_a_follow_up() {
    real_follow_up(AgentAdapter::ClaudeCode, "haiku");
}

#[test]
#[ignore = "runs the real codex program"]
fn real_codex_answers_a_follow_up() {
    real_follow_up(AgentAdapter::Codex, "gpt-6-luna");
}
