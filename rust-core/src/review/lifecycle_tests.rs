use std::{fs, os::unix::io::AsRawFd, path::Path};

use super::*;
use crate::review::test_support::*;
use crate::{
    agents::{AgentAdapter, AgentTaskKind, RunState},
    review::{
        parse::parse_follow_up_result, worktree_run::ReviewTamperCheck, ReviewComment,
        ReviewCommentOrigin, ReviewCommentPatch, ReviewCommentStatus, ReviewCounts, ReviewMessage,
        ReviewMessageKind, ReviewMessageRole, ReviewMessageState, ReviewPointer,
        ReviewProposalState, ReviewRunKind, ReviewRunOutcome, ReviewSeverity,
    },
};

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
fn a_confirmed_review_is_saved_only_for_the_commits_that_were_shown() {
    let (repo, session) = fixture();
    let shown = session.plan_review(&topic(), &main_ref()).unwrap();
    let create = || {
        session.create_confirmed_review(
            topic(),
            main_ref(),
            settings(),
            &shown.head_oid,
            &shown.base_oid,
        )
    };

    git(repo.path(), &["switch", "-q", "topic"]);
    git(repo.path(), &["commit", "-qm", "more", "--allow-empty"]);
    git(repo.path(), &["switch", "-q", "main"]);
    let error = create().unwrap_err().to_string();
    assert!(error.contains("changed"), "{error}");
    assert!(session.list_reviews().unwrap().is_empty());

    git(repo.path(), &["branch", "-qf", "topic", &shown.head_oid]);
    git(
        repo.path(),
        &["commit", "-qm", "base moves", "--allow-empty"],
    );
    assert!(create().is_err());
    assert!(session.list_reviews().unwrap().is_empty());

    git(repo.path(), &["reset", "-q", "--soft", &shown.base_oid]);
    assert_eq!(create().unwrap().head_oid, shown.head_oid);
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
    assert_eq!(detail.runs[0].state, ReviewRunOutcome::Running);
    assert!(detail.runs[0].owner.is_some() && detail.runs[0].started_at_ms.is_some());
    assert_eq!(git(repo.path(), &["for-each-ref"]), before);
    assert_eq!(git(repo.path(), &["status", "--porcelain"]), "");
    assert!(!dir_text(&repo.path().join(".git/gitcraft")).contains("sk-test-secret"));
    // One run at a time, and the running one is left alone.
    assert!(session.prepare_review_run(&review.id, options()).is_err());
    assert!(work.exists());
    assert_eq!(
        session.open_review(&review.id).unwrap().runs[0].state,
        ReviewRunOutcome::Running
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
    assert_eq!(runs[0].state, ReviewRunOutcome::Failed);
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
        (ReviewRunKind::Review, ReviewRunOutcome::Cancelled)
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
                ReviewRunKind::Review,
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
        ReviewRunOutcome::Running
    );
    release(held);
    let left = session.abandoned_review_worktrees().unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].run_id, run.id);
    assert_eq!(left[0].review_id.as_deref(), Some(review.id.as_str()));
    assert_eq!(left[0].branch.as_deref(), Some("topic"));
    assert!(left[0]
        .path
        .ends_with(&format!("gitcraft/worktrees/{}", run.id)));
    assert!(left[0].modified_at_ms.is_some_and(|at| at > 0));
    assert_eq!(
        session.open_review(&review.id).unwrap().runs[0].state,
        ReviewRunOutcome::Failed
    );
}

// ----- finishing a run -----

#[test]
fn a_good_answer_is_saved_and_the_worktree_removed() {
    let (_repo, session, review, run) = prepared();
    let result = finish(&session, &review, &run, done(RunState::Succeeded, ANSWER));
    let ReviewRunResult::Saved { run: saved } = result.clone() else {
        panic!("{result:?}")
    };
    assert_eq!(
        saved.counts,
        Some(ReviewCounts {
            fixed: 0,
            still_open: 0,
            new: 1
        })
    );
    assert_eq!(saved.input_tokens, Some(10));
    assert_eq!(saved.model_used.as_deref(), Some("claude-test"));
    assert_eq!(saved.supervisor_run_id.as_deref(), Some("supervisor-1"));
    assert!(!work_dir(&run).exists());
    assert!(session.leftover_review_worktrees(&[]).unwrap().is_empty());
    // Again: the same result, and nothing added.
    let again = finish(&session, &review, &run, done(RunState::Succeeded, ANSWER));
    assert_eq!(again, result);
    assert_eq!(read(&session, &review).comments.len(), 1);
}

#[test]
fn a_second_review_reports_on_the_comments_it_was_sent() {
    let (_repo, session, review, run) = prepared();
    finish(&session, &review, &run, done(RunState::Succeeded, ANSWER));
    let id = read(&session, &review).comments[0].id.clone();
    let second = session.prepare_review_run(&review.id, options()).unwrap();
    assert!(second.request.stdin_text.contains(&id));
    let answer = format!(
        r#"{{"summary":"Fixed.","intent":null,"suggested_verdict":null,"findings":[],"prior":[{{"id":"{id}","report":"fixed","path":null,"line_start":null,"line_end":null,"reason":"Done."}}]}}"#
    );
    finish(
        &session,
        &review,
        &second,
        done(RunState::Succeeded, &answer),
    );
    assert_eq!(
        read(&session, &review).comments[0].status,
        ReviewCommentStatus::Resolved
    );
}

#[test]
fn an_unreadable_answer_fails_the_run_and_keeps_open_comments_in_place() {
    let (_repo, session, review, run) = prepared();
    finish(&session, &review, &run, done(RunState::Succeeded, ANSWER));
    let second = session.prepare_review_run(&review.id, options()).unwrap();
    let result = finish(
        &session,
        &review,
        &second,
        done(RunState::Succeeded, "sorry, no"),
    );
    let ReviewRunResult::Failed { run: failed } = result else {
        panic!("{result:?}")
    };
    assert_eq!(failed.state, ReviewRunOutcome::Failed);
    assert_eq!(failed.raw_output.as_deref(), Some("sorry, no"));
    assert_eq!(
        failed.error.as_deref(),
        Some("The agent's answer could not be read.")
    );
    let comment = &read(&session, &review).comments[0];
    assert!(comment.checks.is_empty());
    assert_eq!(comment.status, ReviewCommentStatus::Open);
    assert!(!work_dir(&second).exists());
}

#[test]
fn a_changed_worktree_stores_nothing() {
    let (_repo, session, review, run) = prepared();
    fs::write(work_dir(&run).join("new.txt"), "x").unwrap();
    let result = finish(&session, &review, &run, done(RunState::Succeeded, ANSWER));
    let ReviewRunResult::Tampered {
        run: tampered,
        failures,
    } = result
    else {
        panic!("{result:?}")
    };
    assert!(failures.iter().any(|f| f.check == ReviewTamperCheck::Files));
    assert_eq!(tampered.state, ReviewRunOutcome::Tampered);
    assert!(tampered.error.is_some());
    assert!(read(&session, &review).comments.is_empty());
    assert!(!work_dir(&run).exists());
}

#[test]
fn an_active_snapshot_is_refused_and_the_run_kept() {
    let (_repo, session, review, run) = prepared();
    assert!(session
        .finish_review_run(&review.id, &run.run_id, done(RunState::Running, ""))
        .is_err());
    assert!(work_dir(&run).exists());
    let result = finish(&session, &review, &run, done(RunState::Succeeded, ANSWER));
    assert!(matches!(result, ReviewRunResult::Saved { .. }));
}

#[test]
fn a_run_that_did_not_succeed_is_recorded() {
    for (state, outcome) in [
        (RunState::Cancelled, ReviewRunOutcome::Cancelled),
        (RunState::TimedOut, ReviewRunOutcome::TimedOut),
        (RunState::Failed, ReviewRunOutcome::Failed),
    ] {
        let (_repo, session, review, run) = prepared();
        let result = finish(&session, &review, &run, done(state, ""));
        let ReviewRunResult::Failed { run: ended } = result else {
            panic!("{result:?}")
        };
        assert_eq!(ended.state, outcome);
        assert_eq!(ended.error.as_deref(), Some("It stopped."));
        assert!(!work_dir(&run).exists());
    }
}

#[test]
fn finishing_a_run_of_a_deleted_review_removes_its_worktree() {
    let (_repo, session, review, run) = prepared();
    session.review_store().delete_review(&review.id).unwrap();
    assert!(session
        .finish_review_run(&review.id, &run.run_id, done(RunState::Succeeded, ANSWER))
        .is_err());
    assert!(!work_dir(&run).exists());
}

#[test]
fn another_session_can_finish_the_run() {
    let (repo, session, review, run) = prepared();
    let elsewhere = tempfile::tempdir().unwrap();
    let linked = elsewhere.path().join("linked");
    git(
        repo.path(),
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            linked.to_str().unwrap(),
        ],
    );
    drop(session);
    let other = RepoSession::new(linked.to_string_lossy().into_owned()).unwrap();
    let result = finish(&other, &review, &run, done(RunState::Succeeded, ANSWER));
    assert!(
        matches!(result, ReviewRunResult::Saved { .. }),
        "{result:?}"
    );
}

// ----- follow-ups -----

/// A saved review with one comment, and a message from the user on it.
fn with_question() -> (tempfile::TempDir, RepoSession, Review, String, String) {
    let (repo, session, review, run) = prepared();
    finish(&session, &review, &run, done(RunState::Succeeded, ANSWER));
    let comment = read(&session, &review).comments[0].id.clone();
    let message = session
        .review_store()
        .append_message(
            &review.id,
            ReviewMessage {
                id: String::new(),
                review_id: String::new(),
                role: ReviewMessageRole::User,
                kind: ReviewMessageKind::Text,
                text: "Why does this matter?".into(),
                pointer: Some(ReviewPointer {
                    comment_id: Some(comment.clone()),
                    path: None,
                    line_start: None,
                    line_end: None,
                }),
                state: ReviewMessageState::Queued,
                run_id: None,
                created_at_ms: 0,
            },
        )
        .unwrap();
    (repo, session, review, comment, message.id)
}

fn reply(comment: &str) -> String {
    format!(
        r#"{{"answer":"Because.","proposals":[{{"kind":"withdraw","target_comment_id":"{comment}","new_title":null,"new_rationale":null,"new_severity":null}}]}}"#
    )
}

#[test]
fn a_follow_up_replies_in_the_thread_and_changes_no_comment() {
    let (_repo, session, review, comment, message) = with_question();
    let before = read(&session, &review);
    let run = session
        .prepare_follow_up_run(&review.id, &message, options())
        .unwrap();
    assert_eq!(run.request.task, AgentTaskKind::ReviewFollowUp);
    assert!(run.request.stdin_text.contains("Why does this matter?"));
    let result = finish(
        &session,
        &review,
        &run,
        done(RunState::Succeeded, &reply(&comment)),
    );
    assert!(
        matches!(result, ReviewRunResult::Saved { .. }),
        "{result:?}"
    );
    let after = read(&session, &review);
    let thread: Vec<_> = after
        .conversation
        .messages
        .iter()
        .map(|m| (m.role, m.text.as_str(), m.state))
        .collect();
    assert_eq!(
        thread,
        [
            (
                ReviewMessageRole::User,
                "Why does this matter?",
                ReviewMessageState::Delivered
            ),
            (
                ReviewMessageRole::Agent,
                "Because.",
                ReviewMessageState::Sent
            ),
        ]
    );
    let answer = &after.conversation.messages[1];
    assert_eq!(answer.run_id.as_deref(), Some(run.run_id.as_str()));
    assert_eq!(
        answer.pointer.as_ref().unwrap().comment_id.as_deref(),
        Some(comment.as_str())
    );
    assert_eq!(after.conversation.proposals.len(), 1);
    assert_eq!(
        after.conversation.proposals[0].state,
        ReviewProposalState::Pending
    );
    assert_eq!(after.comments, before.comments);
    assert_eq!(after.review.head_oid, before.review.head_oid);
    assert!(!work_dir(&run).exists());
}

#[test]
fn a_follow_up_runs_at_the_reviewed_commit_after_the_branch_moves() {
    let (repo, session, review, _comment, message) = with_question();
    let reviewed = git(repo.path(), &["rev-parse", "topic"]);
    move_topic(repo.path());
    let run = session
        .prepare_follow_up_run(&review.id, &message, options())
        .unwrap();
    assert_eq!(git(&work_dir(&run), &["rev-parse", "HEAD"]), reviewed);
    assert!(!run.request.stdin_text.contains("+charlie"));
}

#[test]
fn applying_a_follow_up_twice_adds_one_reply() {
    let (_repo, session, review, comment, message) = with_question();
    let run = session
        .prepare_follow_up_run(&review.id, &message, options())
        .unwrap();
    let store = session.review_store();
    let mut record = read(&session, &review).runs[1].clone();
    assert_eq!(record.id, run.run_id);
    record.state = ReviewRunOutcome::Succeeded;
    let asked = read(&session, &review).comments[0].clone();
    let parsed = parse_follow_up_result(&reply(&comment), &asked);
    let first = store
        .apply_follow_up(&review.id, record.clone(), parsed.clone(), &message)
        .unwrap();
    let again = store
        .apply_follow_up(&review.id, record, parsed, &message)
        .unwrap();
    assert_eq!(first, again);
    let conversation = read(&session, &review).conversation;
    assert_eq!(conversation.messages.len(), 2);
    assert_eq!(conversation.proposals.len(), 1);
    session.discard_review_run(&review.id, &run.run_id).unwrap();
}

#[test]
fn a_saved_reply_is_not_lost_when_gitcraft_quits_before_recording_the_run() {
    let (repo, session, review, comment, message) = with_question();
    let run = session
        .prepare_follow_up_run(&review.id, &message, options())
        .unwrap();
    let path = repo
        .path()
        .join(".git/gitcraft/reviews")
        .join(&review.id)
        .join("runs.json");
    let before = fs::read(&path).unwrap();
    finish(
        &session,
        &review,
        &run,
        done(RunState::Succeeded, &reply(&comment)),
    );
    fs::write(&path, before).unwrap(); // the run's record was never saved
    let store = session.review_store();
    assert_eq!(
        store.fail_abandoned_runs(&review.id, &|_| false).unwrap(),
        0
    );
    assert_eq!(
        read(&session, &review).runs[1].state,
        ReviewRunOutcome::Succeeded
    );
}

#[test]
fn an_empty_reply_fails_the_run() {
    let (_repo, session, review, _comment, message) = with_question();
    let run = session
        .prepare_follow_up_run(&review.id, &message, options())
        .unwrap();
    let result = finish(&session, &review, &run, done(RunState::Succeeded, "  "));
    assert!(
        matches!(result, ReviewRunResult::Failed { .. }),
        "{result:?}"
    );
    let conversation = read(&session, &review).conversation;
    assert_eq!(conversation.messages.len(), 1);
    assert_eq!(conversation.messages[0].state, ReviewMessageState::Queued);
}

#[test]
fn a_follow_up_needs_a_finished_review() {
    let (_repo, session, review) = reviewed_fixture();
    let store = session.review_store();
    let comment = store
        .add_comment(
            &review.id,
            ReviewComment {
                id: String::new(),
                review_id: String::new(),
                run_id: None,
                origin: ReviewCommentOrigin::Human,
                commit_oid: review.head_oid.clone(),
                path: "b.txt".into(),
                line_start: 1,
                line_end: 1,
                severity: ReviewSeverity::Info,
                category: "note".into(),
                title: "Mine".into(),
                rationale: String::new(),
                suggested_patch: None,
                confidence: None,
                status: ReviewCommentStatus::Open,
                resolved_by: None,
                reopened_at_ms: None,
                checks: vec![],
                created_at_ms: 0,
                updated_at_ms: 0,
            },
        )
        .unwrap();
    let message = store
        .append_message(
            &review.id,
            ReviewMessage {
                id: String::new(),
                review_id: String::new(),
                role: ReviewMessageRole::User,
                kind: ReviewMessageKind::Text,
                text: "?".into(),
                pointer: Some(ReviewPointer {
                    comment_id: Some(comment.id),
                    path: None,
                    line_start: None,
                    line_end: None,
                }),
                state: ReviewMessageState::Sent,
                run_id: None,
                created_at_ms: 0,
            },
        )
        .unwrap();
    assert!(session
        .prepare_follow_up_run(&review.id, &message.id, options())
        .is_err());
    assert!(read(&session, &review).runs.is_empty());
}

// ----- cancelling only what is ours to cancel -----

#[test]
fn another_gitcrafts_run_cannot_be_discarded_while_it_runs() {
    let (repo, session, review) = reviewed_fixture();
    let other = "c".repeat(32);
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
                ReviewRunKind::Review,
                (&review.head_oid, &review.base_oid, &review.merge_base_oid),
                other.clone(),
            ),
        )
        .unwrap();
    let tree = session
        .create_review_worktree(&run.id, &review.head_oid)
        .unwrap();
    assert!(session.discard_review_run(&review.id, &run.id).is_err());
    assert!(tree.path().exists());
    assert_eq!(
        read(&session, &review).runs[0].state,
        ReviewRunOutcome::Running
    );
    // Once that GitCraft is gone, the run can be cleared away.
    release(held);
    session.discard_review_run(&review.id, &run.id).unwrap();
    assert!(!tree.path().exists());
    assert_eq!(
        read(&session, &review).runs[0].state,
        ReviewRunOutcome::Cancelled
    );
}

#[test]
fn a_run_being_finished_cannot_be_discarded() {
    let (_repo, session, review, run) = prepared();
    // What `finish_review_run` does while it works.
    let taken = pending_runs()
        .remove(&(session.common_dir(), run.run_id.clone()))
        .unwrap();
    assert!(session.discard_review_run(&review.id, &run.run_id).is_err());
    assert!(work_dir(&run).exists());
    assert_eq!(
        read(&session, &review).runs[0].state,
        ReviewRunOutcome::Running
    );
    pending_runs().insert((session.common_dir(), run.run_id.clone()), taken);
    session.discard_review_run(&review.id, &run.run_id).unwrap();
}

#[test]
fn a_run_is_cancelled_even_if_its_worktree_cannot_be_removed() {
    use std::os::unix::fs::PermissionsExt;
    let (repo, session, review, run) = prepared();
    let worktrees = repo.path().join(".git/gitcraft/worktrees");
    let mode = |bits| fs::set_permissions(&worktrees, fs::Permissions::from_mode(bits)).unwrap();
    mode(0o500);
    let result = session.discard_review_run(&review.id, &run.run_id);
    mode(0o700);
    result.unwrap();
    assert_eq!(
        read(&session, &review).runs[0].state,
        ReviewRunOutcome::Cancelled
    );
    session.prepare_review_run(&review.id, options()).unwrap();
}

// ----- findings on files the prompt had no room for -----

#[test]
fn a_finding_on_a_saved_file_left_out_of_the_prompt_is_kept() {
    let (repo, session) = fixture();
    git(repo.path(), &["switch", "-q", "topic"]);
    for n in 1..=6 {
        let text = format!("file {n} has a line of text\n").repeat(3_300);
        fs::write(repo.path().join(format!("f{n}.txt")), text).unwrap();
    }
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-qm", "large"]);
    git(repo.path(), &["switch", "-q", "main"]);
    let review = session
        .create_review(topic(), main_ref(), settings())
        .unwrap();
    let run = session.prepare_review_run(&review.id, options()).unwrap();
    assert!(
        !run.request.stdin_text.contains("+file 6 has"),
        "the prompt had room for it, so this test proves nothing"
    );
    let answer = ANSWER.replace("b.txt", "f6.txt");
    finish(&session, &review, &run, done(RunState::Succeeded, &answer));
    let comments = read(&session, &review).comments;
    assert_eq!(comments.len(), 1);
    assert_eq!(comments[0].path, "f6.txt");
}

#[test]
fn an_unreadable_reply_is_kept_cleaned_and_cut() {
    let (_repo, session, review, _comment, message) = with_question();
    let run = session
        .prepare_follow_up_run(&review.id, &message, options())
        .unwrap();
    // Valid JSON with no answer in it, a control character JSON allows, and far too long.
    let text = format!("{{\"other\":\"\u{9b}31m{}\"}}", "x".repeat(50_000));
    let result = finish(&session, &review, &run, done(RunState::Succeeded, &text));
    let ReviewRunResult::Failed { run: failed } = result else {
        panic!("{result:?}")
    };
    let raw = failed.raw_output.unwrap();
    assert_eq!(raw.chars().count(), 20_000);
    assert!(!raw.contains('\u{9b}'));
    assert!(raw.starts_with("{\"other\""));
}

#[test]
fn discarding_a_run_of_a_deleted_review_removes_its_worktree() {
    let (_repo, session, review, run) = prepared();
    session.review_store().delete_review(&review.id).unwrap();
    session.discard_review_run(&review.id, &run.run_id).unwrap();
    assert!(!work_dir(&run).exists());
    assert!(!pending_runs().contains_key(&(session.common_dir(), run.run_id.clone())));
}

#[test]
fn a_repeat_is_matched_against_the_comment_as_it_was_sent() {
    let (_repo, session, review, run) = prepared();
    finish(&session, &review, &run, done(RunState::Succeeded, ANSWER));
    let store = session.review_store();
    let first = read(&session, &review).comments[0].clone();
    let mine = store
        .add_comment(
            &review.id,
            ReviewComment {
                run_id: None,
                origin: ReviewCommentOrigin::Human,
                title: "Old title".into(),
                ..first
            },
        )
        .unwrap();
    let second = session.prepare_review_run(&review.id, options()).unwrap();
    // Renamed while the agent is working.
    store
        .update_comment(
            &review.id,
            &mine.id,
            ReviewCommentPatch {
                title: Some("New title".into()),
                ..Default::default()
            },
        )
        .unwrap();
    let answer = ANSWER.replace("Check this", "Old title");
    finish(
        &session,
        &review,
        &second,
        done(RunState::Succeeded, &answer),
    );
    assert_eq!(read(&session, &review).comments.len(), 2);
}

#[test]
fn discarding_a_follow_up_whose_reply_was_saved_keeps_it() {
    let (repo, session, review, comment, message) = with_question();
    let run = session
        .prepare_follow_up_run(&review.id, &message, options())
        .unwrap();
    let path = repo
        .path()
        .join(".git/gitcraft/reviews")
        .join(&review.id)
        .join("runs.json");
    let before = fs::read(&path).unwrap();
    let store = session.review_store();
    let mut record = read(&session, &review).runs[1].clone();
    record.state = ReviewRunOutcome::Succeeded;
    let asked = read(&session, &review).comments[0].clone();
    store
        .apply_follow_up(
            &review.id,
            record,
            parse_follow_up_result(&reply(&comment), &asked),
            &message,
        )
        .unwrap();
    fs::write(&path, before).unwrap(); // the run's record was never saved
    session.discard_review_run(&review.id, &run.run_id).unwrap();
    assert_eq!(
        read(&session, &review).runs[1].state,
        ReviewRunOutcome::Succeeded
    );
    assert!(!work_dir(&run).exists());
}

#[test]
fn a_run_that_cannot_be_recorded_as_cancelled_keeps_its_worktree() {
    use std::os::unix::fs::PermissionsExt;
    let (repo, session, review, run) = prepared();
    let folder = repo.path().join(".git/gitcraft/reviews").join(&review.id);
    let mode = |bits| fs::set_permissions(&folder, fs::Permissions::from_mode(bits)).unwrap();
    mode(0o500);
    let result = session.discard_review_run(&review.id, &run.run_id);
    mode(0o700);
    assert!(result.is_err());
    assert!(work_dir(&run).exists());
    // Nothing was lost: the run can still be finished.
    let result = finish(&session, &review, &run, done(RunState::Succeeded, ANSWER));
    assert!(
        matches!(result, ReviewRunResult::Saved { .. }),
        "{result:?}"
    );
}

#[test]
fn a_review_that_cannot_be_opened_does_not_expose_a_live_worktree() {
    let (repo, session, review) = reviewed_fixture();
    let other = "d".repeat(32);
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
                ReviewRunKind::Review,
                (&review.head_oid, &review.base_oid, &review.merge_base_oid),
                other.clone(),
            ),
        )
        .unwrap();
    session
        .create_review_worktree(&run.id, &review.head_oid)
        .unwrap();
    let folder = repo.path().join(".git/gitcraft/reviews").join(&review.id);
    // Made by a newer GitCraft, which may be the one running it.
    fs::write(folder.join("review.json"), r#"{"schema_version":99}"#).unwrap();
    assert!(session.abandoned_review_worktrees().unwrap().is_empty());
    // If its runs cannot be read either, nothing can be said to be left over.
    fs::write(
        folder.join("runs.json"),
        r#"{"schema_version":99,"items":[]}"#,
    )
    .unwrap();
    assert!(session.abandoned_review_worktrees().is_err());
}

#[test]
fn retrying_a_finish_never_overwrites_a_saved_reply() {
    let (repo, session, review, comment, message) = with_question();
    let run = session
        .prepare_follow_up_run(&review.id, &message, options())
        .unwrap();
    // A first attempt saved the reply and failed before the run's record.
    let path = repo
        .path()
        .join(".git/gitcraft/reviews")
        .join(&review.id)
        .join("runs.json");
    let before = fs::read(&path).unwrap();
    let store = session.review_store();
    let mut record = read(&session, &review).runs[1].clone();
    record.state = ReviewRunOutcome::Succeeded;
    let asked = read(&session, &review).comments[0].clone();
    store
        .apply_follow_up(
            &review.id,
            record,
            parse_follow_up_result(&reply(&comment), &asked),
            &message,
        )
        .unwrap();
    fs::write(&path, before).unwrap();
    // The retry would otherwise end the run another way.
    fs::write(work_dir(&run).join("new.txt"), "x").unwrap();
    let result = finish(&session, &review, &run, done(RunState::Cancelled, ""));
    assert!(
        matches!(result, ReviewRunResult::Saved { .. }),
        "{result:?}"
    );
    assert_eq!(
        read(&session, &review).runs[1].state,
        ReviewRunOutcome::Succeeded
    );
    assert!(!work_dir(&run).exists());
}

// ----- quitting -----

/// What the next start sees once the process that quit has ended: its lock is gone.
fn the_quitting_process_ends(session: &RepoSession) {
    fs::remove_dir_all(session.review_root().join("owners")).unwrap();
}

/// A run recorded as under way, with its worktree, as one still being prepared is.
fn preparing(session: &RepoSession, review: &Review, owner: String) -> ReviewRun {
    let run = session
        .review_store()
        .record_run(
            &review.id,
            new_run(
                ReviewRunKind::Review,
                (&review.head_oid, &review.base_oid, &review.merge_base_oid),
                owner,
            ),
        )
        .unwrap();
    session
        .create_review_worktree(&run.id, &review.head_oid)
        .unwrap();
    run
}

fn copy_of(session: &RepoSession, run_id: &str) -> std::path::PathBuf {
    Path::new(&session.common_dir())
        .join("gitcraft/worktrees")
        .join(run_id)
}

#[test]
fn quitting_records_a_run_as_cancelled_and_leaves_its_copy_for_later() {
    let (_repo, session, review, run) = prepared();

    session.abandon_review_runs_for_quit(&review.id).unwrap();

    let detail = session.review_store().read_review(&review.id).unwrap();
    assert_eq!(detail.runs[0].state, ReviewRunOutcome::Cancelled);
    assert!(copy_of(&session, &run.run_id).exists(), "not removed yet");
    assert!(
        session.abandoned_review_worktrees().unwrap().is_empty(),
        "nothing to ask about"
    );

    the_quitting_process_ends(&session);
    assert_eq!(session.remove_discarded_review_worktrees().unwrap(), 1);

    assert!(!copy_of(&session, &run.run_id).exists());
    assert_eq!(
        crate::worktree::list_entries(&session.path).unwrap().len(),
        1
    );
    assert_eq!(session.remove_discarded_review_worktrees().unwrap(), 0);
}

#[test]
fn quitting_marks_a_run_that_is_still_being_prepared() {
    let (_repo, session, review) = reviewed_fixture();
    let me = owner::current(&session.review_root()).unwrap();
    let run = preparing(&session, &review, me);

    session.abandon_review_runs_for_quit(&review.id).unwrap();
    the_quitting_process_ends(&session);

    assert_eq!(session.remove_discarded_review_worktrees().unwrap(), 1);
    assert!(!copy_of(&session, &run.id).exists());
}

/// A copy a crash left may have been opened by the user, so it is still asked about.
#[test]
fn only_a_copy_marked_at_quit_is_removed_without_asking() {
    let (_repo, session, review) = reviewed_fixture();
    let crashed = preparing(&session, &review, "gone".repeat(8));

    assert_eq!(session.remove_discarded_review_worktrees().unwrap(), 0);

    assert!(copy_of(&session, &crashed.id).exists());
    let left = session.abandoned_review_worktrees().unwrap();
    assert_eq!(left[0].run_id, crashed.id);
}

#[test]
fn quitting_leaves_the_runs_of_another_gitcraft_alone() {
    let (_repo, session, review) = reviewed_fixture();
    let other = preparing(&session, &review, "else".repeat(8));

    session.abandon_review_runs_for_quit(&review.id).unwrap();

    let detail = session.review_store().read_review(&review.id).unwrap();
    assert_eq!(detail.runs[0].id, other.id);
    assert!(detail.runs[0].state.is_active());
    assert_eq!(session.remove_discarded_review_worktrees().unwrap(), 0);
}

/// Preparing runs off the thread that quits. One that has not recorded its run by then must
/// not do so afterwards, when nothing would mark its copy.
#[test]
fn once_quitting_begins_no_run_is_recorded() {
    let (_repo, session, review) = reviewed_fixture();

    session.abandon_review_runs_for_quit(&review.id).unwrap();
    let error = session
        .prepare_review_run(&review.id, options())
        .unwrap_err()
        .to_string();

    assert!(error.contains("quitting"), "{error}");
    let detail = session.review_store().read_review(&review.id).unwrap();
    assert!(detail.runs.is_empty());
    assert_eq!(
        crate::worktree::list_entries(&session.path).unwrap().len(),
        1
    );
}

/// Another GitCraft may open the repository while the first is still quitting, and its
/// preparation or save may still be using the copy.
#[test]
fn a_marked_copy_waits_until_the_process_that_ran_it_has_ended() {
    let (_repo, session, review, run) = prepared();
    session.abandon_review_runs_for_quit(&review.id).unwrap();

    assert_eq!(session.remove_discarded_review_worktrees().unwrap(), 0);

    assert!(copy_of(&session, &run.run_id).exists());
    assert!(session.abandoned_review_worktrees().unwrap().is_empty());
    the_quitting_process_ends(&session);
    assert_eq!(session.remove_discarded_review_worktrees().unwrap(), 1);
}
