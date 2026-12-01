use std::path::PathBuf;

use super::*;
use crate::{
    agents::RunState,
    review::{
        test_support::*, Review, ReviewCommentOrigin, ReviewCommentPatch, ReviewCommentStatus,
        ReviewDecision, ReviewMessageState, ReviewSeverity, ReviewState, ReviewViewedFile,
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
