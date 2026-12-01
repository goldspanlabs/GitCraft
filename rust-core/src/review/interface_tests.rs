use std::{fs, os::unix::io::AsRawFd, path::PathBuf};

use super::*;
use crate::{
    agents::RunState,
    review::{
        lifecycle::new_run, test_support::*, Review, ReviewCommentOrigin, ReviewCommentPatch,
        ReviewCommentStatus, ReviewDecision, ReviewMessageState, ReviewPhase, ReviewRunKind,
        ReviewSeverity, ReviewState, ReviewViewedFile,
    },
};

/// A saved review with one comment, by the agent.
fn reviewed() -> (tempfile::TempDir, RepoSession, Review, String) {
    let (repo, session, review, run) = prepared();
    finish(&session, &review, &run, done(RunState::Succeeded, ANSWER));
    let id = read(&session, &review).comments[0].id.clone();
    (repo, session, review, id)
}

fn new_comment(body: &str) -> NewReviewComment {
    NewReviewComment {
        path: "b.txt".into(),
        line_start: 1,
        line_end: 1,
        body: body.into(),
    }
}

#[test]
fn a_new_comment_is_the_users_on_the_reviewed_commit() {
    let (repo, session, review, _) = reviewed();
    move_topic(repo.path());
    let body = format!("{}\nmore", "t".repeat(200));
    let c = session
        .add_review_comment(&review.id, new_comment(&body))
        .unwrap();
    assert_eq!(
        (c.origin, c.severity, c.category.as_str()),
        (ReviewCommentOrigin::Human, ReviewSeverity::Info, "note")
    );
    assert_eq!((c.title.chars().count(), c.rationale), (120, body));
    assert_eq!(c.commit_oid, review.head_oid);
    let short = session
        .add_review_comment(&review.id, new_comment("\n  First line  \nsecond"))
        .unwrap();
    assert_eq!(short.title, "First line");
    assert!(session
        .add_review_comment(&review.id, new_comment("  "))
        .is_err());
}

#[test]
fn a_message_waits_while_a_run_is_active() {
    let (_repo, session, review, comment) = reviewed();
    let now = session
        .add_review_message(&review.id, &comment, "now")
        .unwrap();
    assert_eq!(now.state, ReviewMessageState::Sent);
    let run = session.prepare_review_run(&review.id, options()).unwrap();
    let later = session
        .add_review_message(&review.id, &comment, "later")
        .unwrap();
    assert_eq!(later.state, ReviewMessageState::Queued);
    session.discard_review_run(&review.id, &run.run_id).unwrap();
}

#[test]
fn an_answered_message_is_not_answered_again() {
    let (_repo, session, review, comment) = reviewed();
    let message = session
        .add_review_message(&review.id, &comment, "why?")
        .unwrap();
    let run = session
        .prepare_follow_up_run(&review.id, &message.id, options())
        .unwrap();
    finish(
        &session,
        &review,
        &run,
        done(
            RunState::Succeeded,
            r#"{"answer":"Because.","proposals":[]}"#,
        ),
    );
    let again = session.prepare_follow_up_run(&review.id, &message.id, options());
    assert_eq!(
        again.unwrap_err().to_string(),
        "That message was already answered."
    );
    assert_eq!(read(&session, &review).runs.len(), 2);
}

#[test]
fn only_an_abandoned_worktree_can_be_removed() {
    let (_repo, session, review, run) = prepared();
    let folder = PathBuf::from(run.request.work_dir.clone().unwrap());
    assert!(session
        .remove_abandoned_review_worktree(&run.run_id)
        .is_err());
    assert!(folder.exists());
    // One no run knows about.
    session
        .create_review_worktree("left-over", &review.head_oid)
        .unwrap();
    session
        .remove_abandoned_review_worktree("left-over")
        .unwrap();
    assert!(session.abandoned_review_worktrees().unwrap().is_empty());
}

#[test]
fn the_preview_names_what_is_left_out() {
    let (_repo, session) = fixture();
    let preview = session
        .preview_review_context(topic(), main_ref(), settings())
        .unwrap();
    assert!(preview.included_files.contains(&"b.txt".to_owned()));
    let env = preview
        .excluded_files
        .iter()
        .find(|f| f.path == ".env")
        .unwrap();
    assert!(!env.reason.is_empty());
    assert_eq!(
        preview.total_bytes,
        preview.blocks.iter().map(|b| b.bytes).sum::<u64>()
    );
    assert!(session.review_store().list_reviews().unwrap().is_empty());
}

#[test]
fn exports_default_to_open_comments() {
    let (_repo, session, review, first) = reviewed();
    session
        .add_review_comment(&review.id, new_comment("Still open"))
        .unwrap();
    session
        .review_store()
        .set_comment_status(&review.id, &first, ReviewCommentStatus::Resolved)
        .unwrap();
    for export in [
        session.export_review_markdown(&review.id, None).unwrap(),
        session.export_review_prompt(&review.id, None).unwrap(),
    ] {
        assert!(export.contains("Still open") && !export.contains("Check this"));
    }
    let chosen = session
        .export_review_markdown(&review.id, Some(vec![first]))
        .unwrap();
    assert!(chosen.contains("Check this") && !chosen.contains("Still open"));
}

#[test]
fn store_calls_reach_the_review() {
    let (_repo, session) = fixture();
    let review = session
        .create_review(topic(), main_ref(), settings())
        .unwrap();
    let id = review.id.as_str();
    let detail = || session.read_review(id).unwrap();
    assert_eq!(session.list_reviews().unwrap().len(), 1);
    assert_eq!(
        session.search_reviews("topic".into()).unwrap(),
        std::slice::from_ref(&review.id)
    );

    let comment = session.add_review_comment(id, new_comment("Mine")).unwrap();
    let patch = ReviewCommentPatch {
        title: Some("Edited".into()),
        ..Default::default()
    };
    session.edit_review_comment(id, &comment.id, patch).unwrap();
    session
        .set_review_comment_status(id, &comment.id, ReviewCommentStatus::Resolved)
        .unwrap();
    assert_eq!(detail().comments[0].title, "Edited");
    assert_eq!(detail().comments[0].status, ReviewCommentStatus::Resolved);

    let mark = ReviewViewedFile {
        path: "b.txt".into(),
        diff_hash: "00".into(),
    };
    session
        .set_review_file_viewed(id, mark.clone(), true)
        .unwrap();
    assert_eq!(detail().viewed, [mark]);

    let instruction = session
        .add_review_instruction(id, "No nits".into())
        .unwrap();
    assert_eq!(detail().instructions.len(), 1);
    session
        .remove_review_instruction(id, &instruction.id)
        .unwrap();
    assert!(detail().instructions.is_empty());

    let mut changed = settings();
    changed.context_text = "Notes".into();
    session.update_review_settings(id, changed).unwrap();
    session.set_review_state(id, ReviewState::Archived).unwrap();
    assert_eq!(detail().review.settings.context_text, "Notes");
    assert_eq!(detail().review.state, ReviewState::Archived);

    // Finishing needs a finished run.
    assert!(session
        .finish_review(id, ReviewDecision::Approve, String::new())
        .is_err());
    session.delete_review_comment(id, &comment.id).unwrap();
    assert!(detail().comments.is_empty());
    session.delete_review(id).unwrap();
    assert!(session.list_reviews().unwrap().is_empty());
}

#[test]
fn a_new_comment_is_on_the_diff_shown_after_a_first_review_fails() {
    let (repo, session, review) = reviewed_fixture();
    move_topic(repo.path());
    let run = session.prepare_review_run(&review.id, options()).unwrap();
    finish(&session, &review, &run, done(RunState::Failed, ""));
    let comment = session
        .add_review_comment(&review.id, new_comment("Mine"))
        .unwrap();
    let view = session.review_view(&review.id).unwrap();
    assert_eq!(comment.commit_oid, view.head_oid);
    assert!(!view.comments[0].outdated);
    assert!(view.comments[0].row_index.is_some());
}

#[test]
fn a_left_over_worktree_no_run_knows_has_no_review() {
    let (_repo, session, review) = reviewed_fixture();
    session
        .create_review_worktree("left-over", &review.head_oid)
        .unwrap();
    let left = session.abandoned_review_worktrees().unwrap();
    assert_eq!(left[0].run_id, "left-over");
    assert_eq!((&left[0].review_id, &left[0].branch), (&None, &None));
}

#[test]
fn a_review_with_a_run_in_progress_cannot_be_deleted() {
    let (repo, session, review) = reviewed_fixture();
    // Another GitCraft's run.
    let other = "f".repeat(32);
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
                other,
            ),
        )
        .unwrap();
    session
        .create_review_worktree(&run.id, &review.head_oid)
        .unwrap();
    assert!(session.delete_review(&review.id).is_err());
    assert_eq!(session.list_reviews().unwrap().len(), 1);
    // A newer GitCraft's records may differ, but its running run still counts.
    let folder = repo.path().join(".git/gitcraft/reviews").join(&review.id);
    let runs = fs::read_to_string(folder.join("runs.json")).unwrap();
    let newer = runs.replacen("\"schema_version\": 1", "\"schema_version\": 99", 1);
    let newer = newer.replacen("\"schema_version\":1", "\"schema_version\":99", 1);
    assert_ne!(newer, runs);
    fs::write(folder.join("runs.json"), newer).unwrap();
    assert!(session.delete_review(&review.id).is_err());
    release(held);
    session.delete_review(&review.id).unwrap();
}

#[test]
fn a_review_whose_records_are_damaged_can_still_be_deleted() {
    let (repo, session, review) = reviewed_fixture();
    let folder = repo.path().join(".git/gitcraft/reviews").join(&review.id);
    fs::write(folder.join("runs.json"), "not json").unwrap();
    session.delete_review(&review.id).unwrap();
}

#[test]
fn exports_name_the_diff_shown_after_a_first_review_fails() {
    let (repo, session, review) = reviewed_fixture();
    move_topic(repo.path());
    let run = session.prepare_review_run(&review.id, options()).unwrap();
    finish(&session, &review, &run, done(RunState::Cancelled, ""));
    session
        .add_review_comment(&review.id, new_comment("Mine"))
        .unwrap();
    let shown = &review.head_oid[..7];
    for export in [
        session.export_review_markdown(&review.id, None).unwrap(),
        session.export_review_prompt(&review.id, None).unwrap(),
    ] {
        assert!(export.contains(shown), "{export}");
        assert!(!export.contains("outdated"), "{export}");
    }
}

#[test]
fn a_branch_with_new_commits_needs_review_again() {
    let (repo, session, review, _) = reviewed();
    session
        .finish_review(&review.id, ReviewDecision::Approve, String::new())
        .unwrap();
    let phase = || session.read_review(&review.id).unwrap().phase;
    assert_eq!(phase(), ReviewPhase::Ready);
    move_topic(repo.path());
    assert_eq!(phase(), ReviewPhase::NeedsReview);
    let view = session.review_view(&review.id).unwrap();
    assert_eq!(view.detail.phase, ReviewPhase::NeedsReview);
    // With the branch gone there is nothing newer to review.
    git(repo.path(), &["branch", "-qD", "topic"]);
    assert_eq!(phase(), ReviewPhase::Ready);
}
