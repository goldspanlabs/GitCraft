use std::{process::Command, sync::Arc};

use super::*;
use crate::review::snapshot::SnapshotFile;

const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
const BASE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const MERGE_BASE: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const NEW_HEAD: &str = "cccccccccccccccccccccccccccccccccccccccc";

fn settings() -> ReviewSettings {
    ReviewSettings {
        agent: ReviewAgent {
            adapter: "claude_code".into(),
            profile_id: None,
            model: None,
            effort: None,
            depth: ReviewDepth::Standard,
        },
        focus: ReviewFocusToggles::default(),
        context_text: "Ticket: make login faster".into(),
    }
}

fn new_review() -> NewReview {
    NewReview {
        branch: "feature-x".into(),
        branch_kind: ReviewBranchKind::Local,
        base_ref: "main".into(),
        base_oid: BASE.into(),
        merge_base_oid: MERGE_BASE.into(),
        head_oid: HEAD.into(),
        repo_path_hint: "/Users/me/repo".into(),
        settings: settings(),
    }
}

fn snapshot_for(head: &str) -> NewSnapshot {
    NewSnapshot {
        header: SnapshotHeader {
            schema_version: SCHEMA_VERSION,
            head_oid: head.into(),
            base_oid: BASE.into(),
            merge_base_oid: MERGE_BASE.into(),
            files: vec![SnapshotFile {
                not_stored_reason: None,
                path: "a.rs".into(),
                additions: 1,
                deletions: 0,
                stored: true,
                patch_bytes: 10,
            }],
        },
        patch: "diff --git a/a.rs b/a.rs\n+x\n".into(),
    }
}

fn store() -> (tempfile::TempDir, ReviewStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = ReviewStore::open(dir.path());
    (dir, store)
}

fn make(store: &ReviewStore) -> Review {
    store
        .create_review(new_review(), snapshot_for(HEAD))
        .unwrap()
}

fn run(kind: ReviewRunKind, state: ReviewRunOutcome, head: &str) -> ReviewRun {
    ReviewRun {
        id: String::new(),
        review_id: String::new(),
        kind,
        supervisor_run_id: None,
        head_oid: head.into(),
        base_oid: BASE.into(),
        merge_base_oid: MERGE_BASE.into(),
        state,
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
    }
}

fn comment(origin: ReviewCommentOrigin, run_id: Option<&str>) -> ReviewComment {
    ReviewComment {
        id: String::new(),
        review_id: String::new(),
        run_id: run_id.map(str::to_owned),
        origin,
        commit_oid: HEAD.into(),
        path: "src/auth.rs".into(),
        line_start: 10,
        line_end: 12,
        severity: ReviewSeverity::High,
        category: "security".into(),
        title: "Token compared with ==".into(),
        rationale: "Use a constant-time comparison.".into(),
        suggested_patch: None,
        confidence: Some(0.8),
        status: ReviewCommentStatus::Open,
        resolved_by: None,
        reopened_at_ms: None,
        checks: vec![],
        created_at_ms: 0,
        updated_at_ms: 0,
    }
}

fn message(text: &str) -> ReviewMessage {
    ReviewMessage {
        id: String::new(),
        review_id: String::new(),
        role: ReviewMessageRole::User,
        kind: ReviewMessageKind::Text,
        text: text.into(),
        pointer: None,
        state: ReviewMessageState::Sent,
        run_id: None,
        created_at_ms: 0,
    }
}

fn review_dir(dir: &tempfile::TempDir, id: &str) -> PathBuf {
    dir.path().join("gitcraft").join("reviews").join(id)
}

// ----- ids and paths -----

#[test]
fn ids_are_random_hex_and_not_made_from_names() {
    let (_dir, store) = store();
    let a = make(&store);
    let b = make(&store);
    assert!(is_valid_id(&a.id) && is_valid_id(&b.id));
    assert_ne!(a.id, b.id);
    assert!(!a.id.contains("feature"));
}

#[test]
fn an_id_that_could_leave_the_folder_is_refused_everywhere() {
    let (_dir, store) = store();
    for bad in [
        "../x",
        "..",
        "",
        "a/b",
        &"A".repeat(32),
        &"a".repeat(31),
        "/etc",
    ] {
        assert!(store.read_review(bad).is_err(), "{bad}");
        assert!(store.delete_review(bad).is_err(), "{bad}");
        assert!(
            store.set_review_state(bad, ReviewState::Active).is_err(),
            "{bad}"
        );
    }
}

#[test]
fn a_comment_path_must_stay_inside_the_repository() {
    for bad in ["../x", "/etc/passwd", "a/../../b", "", "a\0b"] {
        assert!(!is_plain_relative_path(bad), "{bad:?}");
    }
    assert!(is_plain_relative_path("src/a.rs"));
}

// ----- create, read, list -----

#[test]
fn a_review_can_be_created_read_and_listed() {
    let (_dir, store) = store();
    let review = make(&store);
    assert_eq!(review.state, ReviewState::Active);
    assert_eq!(
        review.snapshots,
        vec![ReviewSnapshotKey {
            merge_base_oid: MERGE_BASE.to_owned(),
            head_oid: HEAD.to_owned()
        }]
    );
    assert!(review.size_bytes > 0);

    let detail = store.read_review(&review.id).unwrap();
    assert_eq!(detail.review.branch, "feature-x");
    assert_eq!(detail.phase, ReviewPhase::NeedsReview);
    assert!(detail.runs.is_empty() && detail.comments.is_empty());

    let list = store.list_reviews().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, review.id);
    assert_eq!(list[0].problem, None);
}

#[test]
fn creating_a_review_with_bad_input_leaves_nothing_behind() {
    let (dir, store) = store();
    let mut bad = new_review();
    bad.head_oid = "not-an-oid".into();
    assert!(store.create_review(bad, snapshot_for(HEAD)).is_err());
    assert!(store
        .create_review(new_review(), snapshot_for(NEW_HEAD))
        .is_err());
    let mut empty = new_review();
    empty.branch = "  ".into();
    assert!(store.create_review(empty, snapshot_for(HEAD)).is_err());
    assert!(store.list_reviews().unwrap().is_empty());
    let reviews = dir.path().join("gitcraft").join("reviews");
    let leftovers = fs::read_dir(reviews)
        .map(|d| d.flatten().filter(|e| e.file_name() != "LOCK").count())
        .unwrap_or(0);
    assert_eq!(leftovers, 0);
}

#[test]
fn a_hidden_work_folder_from_a_crashed_create_is_not_listed() {
    let (dir, store) = store();
    make(&store);
    let ghost = dir
        .path()
        .join("gitcraft/reviews")
        .join(format!(".new-{}", "d".repeat(32)));
    fs::create_dir_all(ghost.join("snapshots")).unwrap();
    assert_eq!(store.list_reviews().unwrap().len(), 1);
}

#[test]
fn the_list_is_newest_first() {
    let (_dir, store) = store();
    let first = make(&store);
    std::thread::sleep(std::time::Duration::from_millis(5));
    let second = make(&store);
    std::thread::sleep(std::time::Duration::from_millis(5));
    store
        .set_review_state(&first.id, ReviewState::Active)
        .unwrap();
    let ids: Vec<_> = store
        .list_reviews()
        .unwrap()
        .into_iter()
        .map(|s| s.id)
        .collect();
    assert_eq!(ids, vec![first.id, second.id]);
}

// ----- the branch and base are fixed (D16) -----

#[test]
fn settings_changes_never_touch_the_branch_or_base() {
    let (_dir, store) = store();
    let review = make(&store);
    let mut changed = settings();
    changed.agent.adapter = "codex".into();
    changed.context_text = "new notes".into();
    store.update_review_settings(&review.id, changed).unwrap();
    store
        .set_review_state(&review.id, ReviewState::Archived)
        .unwrap();
    store
        .set_review_state(&review.id, ReviewState::Active)
        .unwrap();

    let after = store.read_review(&review.id).unwrap().review;
    assert_eq!(after.settings.agent.adapter, "codex");
    assert_eq!(after.branch, "feature-x");
    assert_eq!(after.branch_kind, ReviewBranchKind::Local);
    assert_eq!(after.base_ref, "main");
}

#[test]
fn a_later_run_records_the_moved_base_and_keeps_the_base_ref() {
    let (_dir, store) = store();
    let review = make(&store);
    let first = store
        .record_run(
            &review.id,
            run(ReviewRunKind::Review, ReviewRunOutcome::Succeeded, HEAD),
        )
        .unwrap();
    let mut second = run(ReviewRunKind::Review, ReviewRunOutcome::Running, NEW_HEAD);
    second.base_oid = NEW_HEAD.into();
    let second = store.record_run(&review.id, second).unwrap();

    let detail = store.read_review(&review.id).unwrap();
    assert_eq!(detail.review.base_ref, "main");
    assert_eq!(detail.review.base_oid, NEW_HEAD);
    assert_eq!(detail.runs[0].id, first.id);
    assert_eq!(
        detail.runs[0].base_oid, BASE,
        "the earlier run keeps its own base"
    );
    assert_eq!(detail.runs[1].id, second.id);
}

#[test]
fn two_reviews_of_one_branch_against_different_bases_are_independent() {
    let (_dir, store) = store();
    let a = make(&store);
    let mut other = new_review();
    other.base_ref = "release".into();
    let b = store.create_review(other, snapshot_for(HEAD)).unwrap();
    store
        .set_review_state(&a.id, ReviewState::Archived)
        .unwrap();
    assert_eq!(
        store.read_review(&b.id).unwrap().review.state,
        ReviewState::Active
    );
    assert_eq!(store.read_review(&b.id).unwrap().review.base_ref, "release");
}

// ----- archive, delete -----

#[test]
fn archive_reopen_and_delete() {
    let (dir, store) = store();
    let review = make(&store);
    store
        .set_review_state(&review.id, ReviewState::Archived)
        .unwrap();
    assert_eq!(
        store.list_reviews().unwrap()[0].state,
        ReviewState::Archived
    );
    store
        .set_review_state(&review.id, ReviewState::Active)
        .unwrap();
    assert_eq!(store.list_reviews().unwrap()[0].state, ReviewState::Active);

    store.delete_review(&review.id).unwrap();
    assert!(store.list_reviews().unwrap().is_empty());
    assert!(!review_dir(&dir, &review.id).exists());
    assert!(store.delete_review(&review.id).is_err());
    assert!(store.read_review(&review.id).is_err());
}

// ----- atomic writes, versions, damage -----

#[test]
fn an_atomic_write_replaces_the_whole_file_and_leaves_no_temporary_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("f.json");
    write_atomic(&path, b"first").unwrap();
    write_atomic(&path, b"second, longer").unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"second, longer");
    let names: Vec<_> = fs::read_dir(dir.path()).unwrap().flatten().collect();
    assert_eq!(names.len(), 1);
}

#[test]
fn a_failed_atomic_write_changes_nothing_and_leaves_no_temporary_file() {
    let dir = tempfile::tempdir().unwrap();
    // The target is a folder, so the final rename cannot succeed.
    let target = dir.path().join("target");
    fs::create_dir(&target).unwrap();
    fs::write(target.join("keep"), b"x").unwrap();
    assert!(write_atomic(&target, b"data").is_err());
    assert!(target.join("keep").exists());
    let leftovers: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(".tmp-"))
        .collect();
    assert!(leftovers.is_empty());
}

#[test]
fn a_review_from_a_newer_version_is_listed_left_alone_and_cannot_be_changed() {
    let (dir, store) = store();
    let review = make(&store);
    let path = review_dir(&dir, &review.id).join("review.json");
    let mut value: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    value["schema_version"] = serde_json::json!(SCHEMA_VERSION + 1);
    value["something_new"] = serde_json::json!(true);
    let newer = serde_json::to_vec(&value).unwrap();
    fs::write(&path, &newer).unwrap();

    let list = store.list_reviews().unwrap();
    assert_eq!(
        list[0].problem,
        Some(ReviewProblem::NewerVersion {
            found: SCHEMA_VERSION + 1
        })
    );
    assert!(store.read_review(&review.id).is_err());
    assert!(store
        .set_review_state(&review.id, ReviewState::Active)
        .is_err());
    assert!(
        store.delete_review(&review.id).is_ok(),
        "deleting is still the user's choice"
    );

    // Rebuild to check the bytes were untouched by the refused calls.
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, &newer).unwrap();
    let _ = store.set_review_state(&review.id, ReviewState::Active);
    let _ = store.list_reviews();
    assert_eq!(fs::read(&path).unwrap(), newer);
}

#[test]
fn a_damaged_review_is_set_aside_not_deleted_and_the_others_still_load() {
    let (dir, store) = store();
    let bad = make(&store);
    let good = make(&store);
    let path = review_dir(&dir, &bad.id).join("review.json");
    fs::write(&path, b"{ this is not json").unwrap();

    let list = store.list_reviews().unwrap();
    assert_eq!(list.len(), 2);
    let bad_row = list.iter().find(|s| s.id == bad.id).unwrap();
    assert!(matches!(
        bad_row.problem,
        Some(ReviewProblem::Damaged { .. })
    ));
    assert!(list
        .iter()
        .find(|s| s.id == good.id)
        .unwrap()
        .problem
        .is_none());

    let kept: Vec<_> = fs::read_dir(path.parent().unwrap())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".corrupt-"))
        .collect();
    assert_eq!(kept.len(), 1, "the damaged file is kept");
    assert!(store.read_review(&good.id).is_ok());
}

#[test]
fn a_damaged_comments_file_is_set_aside_and_reported() {
    let (dir, store) = store();
    let review = make(&store);
    fs::write(review_dir(&dir, &review.id).join("comments.json"), b"nope").unwrap();
    assert!(store.read_review(&review.id).is_err());
    let kept = fs::read_dir(review_dir(&dir, &review.id))
        .unwrap()
        .flatten()
        .any(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("comments.json.corrupt-")
        });
    assert!(kept);
}

// ----- locking -----

#[test]
fn writers_in_the_same_repository_do_not_lose_each_others_comments() {
    let (_dir, store) = store();
    let review = make(&store);
    let run = store
        .record_run(
            &review.id,
            run(ReviewRunKind::Review, ReviewRunOutcome::Succeeded, HEAD),
        )
        .unwrap();
    let store = Arc::new(store);
    let handles: Vec<_> = (0..4)
        .map(|_| {
            let store = Arc::clone(&store);
            let (id, run_id) = (review.id.clone(), run.id.clone());
            std::thread::spawn(move || {
                for _ in 0..10 {
                    store
                        .add_comment(&id, comment(ReviewCommentOrigin::Agent, Some(&run_id)))
                        .unwrap();
                }
            })
        })
        .collect();
    for handle in handles {
        handle.join().unwrap();
    }
    let detail = store.read_review(&review.id).unwrap();
    assert_eq!(detail.comments.len(), 40);
    let mut ids: Vec<_> = detail.comments.iter().map(|c| c.id.clone()).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 40);
}

// ----- runs -----

#[test]
fn only_one_run_per_review_may_be_active() {
    let (_dir, store) = store();
    let review = make(&store);
    let first = store
        .record_run(
            &review.id,
            run(ReviewRunKind::Review, ReviewRunOutcome::Running, HEAD),
        )
        .unwrap();
    assert_eq!(
        store.read_review(&review.id).unwrap().phase,
        ReviewPhase::Reviewing
    );
    assert!(store
        .record_run(
            &review.id,
            run(ReviewRunKind::FollowUp, ReviewRunOutcome::Queued, HEAD)
        )
        .is_err());

    let mut done = first.clone();
    done.state = ReviewRunOutcome::Succeeded;
    done.finished_at_ms = Some(42);
    let done = store
        .apply_review_result(&review.id, done, parsed(vec![], 0), &[])
        .unwrap();
    assert_eq!(
        store
            .read_review(&review.id)
            .unwrap()
            .review
            .last_reviewed_at_ms,
        Some(42)
    );
    assert!(store
        .record_run(
            &review.id,
            run(ReviewRunKind::FollowUp, ReviewRunOutcome::Queued, HEAD)
        )
        .is_ok());

    // A finished run cannot be brought back to life.
    let mut revived = done;
    revived.state = ReviewRunOutcome::Running;
    assert!(store.update_run(&review.id, revived).is_err());
}

#[test]
fn a_run_with_a_bad_commit_id_is_refused() {
    let (_dir, store) = store();
    let review = make(&store);
    assert!(store
        .record_run(
            &review.id,
            run(ReviewRunKind::Review, ReviewRunOutcome::Running, "HEAD")
        )
        .is_err());
}

#[test]
fn a_new_snapshot_for_a_later_head_is_kept_next_to_the_first() {
    let (_dir, store) = store();
    let review = make(&store);
    store
        .add_snapshot(&review.id, snapshot_for(NEW_HEAD))
        .unwrap();
    store
        .add_snapshot(&review.id, snapshot_for(NEW_HEAD))
        .unwrap();
    let after = store.read_review(&review.id).unwrap().review;
    let key = |head: &str| ReviewSnapshotKey {
        merge_base_oid: MERGE_BASE.to_owned(),
        head_oid: head.to_owned(),
    };
    assert_eq!(after.snapshots, vec![key(HEAD), key(NEW_HEAD)]);
    let (header, patch) = store.read_snapshot(&review.id, MERGE_BASE, HEAD).unwrap();
    assert_eq!(header.head_oid, HEAD);
    assert!(patch.contains("+x"));
    assert!(store.read_snapshot(&review.id, MERGE_BASE, "../x").is_err());
    assert!(store.read_snapshot(&review.id, "../x", HEAD).is_err());
}

#[test]
fn the_same_head_against_a_moved_base_gets_its_own_snapshot_and_keeps_the_old_one() {
    let (_dir, store) = store();
    let review = make(&store);
    let moved_base = "dddddddddddddddddddddddddddddddddddddddd";
    let mut later = snapshot_for(HEAD);
    later.header.merge_base_oid = moved_base.into();
    later.patch = "diff --git a/a.rs b/a.rs\n+a different diff\n".into();
    store.add_snapshot(&review.id, later).unwrap();

    let (_, first) = store.read_snapshot(&review.id, MERGE_BASE, HEAD).unwrap();
    let (_, second) = store.read_snapshot(&review.id, moved_base, HEAD).unwrap();
    assert!(first.contains("+x") && !first.contains("different"));
    assert!(second.contains("+a different diff"));
    assert_eq!(
        store
            .read_review(&review.id)
            .unwrap()
            .review
            .snapshots
            .len(),
        2
    );
}

#[test]
fn a_review_cannot_be_made_with_a_snapshot_of_another_diff() {
    let (_dir, store) = store();
    let mut other_base = snapshot_for(HEAD);
    other_base.header.merge_base_oid = NEW_HEAD.into();
    assert!(store.create_review(new_review(), other_base).is_err());
    assert!(store.list_reviews().unwrap().is_empty());
}

// ----- damaged files are only moved aside under the lock, and only if still damaged -----

#[test]
fn a_file_that_was_replaced_before_the_lock_was_taken_is_not_moved_aside() {
    let (dir, store) = store();
    let review = make(&store);
    let path = review_dir(&dir, &review.id).join("comments.json");

    // The reader saw a damaged file, but by the time it quarantines, a writer has put a good
    // one there. The good one must stay.
    fs::write(&path, b"{ valid json now, replaced }").unwrap_or_default();
    fs::write(&path, br#"{"schema_version":1,"items":[]}"#).unwrap();
    store.quarantine::<ListFile<ReviewComment>>(&path, false);
    assert!(path.exists(), "a good file was moved aside");

    // A file that is still damaged is moved, and kept.
    fs::write(&path, b"{ not json").unwrap();
    store.quarantine::<ListFile<ReviewComment>>(&path, false);
    assert!(!path.exists());
    let kept = fs::read_dir(path.parent().unwrap())
        .unwrap()
        .flatten()
        .any(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("comments.json.corrupt-")
        });
    assert!(kept);
}

#[test]
fn quarantining_without_the_lock_waits_for_a_writer_and_does_not_deadlock_one_that_holds_it() {
    let (dir, store) = store();
    let review = make(&store);
    let store = Arc::new(store);
    let path = review_dir(&dir, &review.id).join("comments.json");
    fs::write(&path, b"{ not json").unwrap();
    // `mutate` holds the lock and reads the damaged file with `locked: true`. It must report
    // the damage without trying to take the lock again.
    let id = review.id.clone();
    let writer = {
        let store = Arc::clone(&store);
        std::thread::spawn(move || store.set_review_state(&id, ReviewState::Active))
    };
    writer.join().unwrap().unwrap();
    let reader = {
        let store = Arc::clone(&store);
        let id = review.id.clone();
        std::thread::spawn(move || store.read_review(&id))
    };
    assert!(reader.join().unwrap().is_err());
    assert!(!path.exists(), "the damaged file was set aside");
    assert!(
        store.read_review(&review.id).is_ok(),
        "and the review reads again"
    );
}

// ----- a run that has ended cannot be rewritten -----

#[test]
fn a_finished_run_cannot_be_changed_even_to_the_same_outcome() {
    let (_dir, store) = store();
    let review = make(&store);
    let mut done = run(ReviewRunKind::Review, ReviewRunOutcome::Succeeded, HEAD);
    done.finished_at_ms = Some(10);
    done.summary = Some("original".into());
    let done = store.record_run(&review.id, done).unwrap();

    // The very same record again is harmless.
    store.update_run(&review.id, done.clone()).unwrap();

    // Anything else is refused, whether or not the outcome is the same.
    for change in [
        |r: &mut ReviewRun| r.summary = Some("rewritten".into()),
        |r: &mut ReviewRun| r.head_oid = NEW_HEAD.into(),
        |r: &mut ReviewRun| r.kind = ReviewRunKind::FollowUp,
        |r: &mut ReviewRun| r.finished_at_ms = Some(99),
        |r: &mut ReviewRun| r.state = ReviewRunOutcome::Failed,
    ] {
        let mut changed = done.clone();
        change(&mut changed);
        assert!(store.update_run(&review.id, changed).is_err());
    }
    let after = store.read_review(&review.id).unwrap();
    assert_eq!(after.runs[0], done);
    assert_eq!(after.review.head_oid, HEAD);
}

// ----- accepting a proposal can be retried after a crash -----

fn proposal(
    run_id: &str,
    kind: ReviewProposalKind,
    target: Option<&str>,
    title: &str,
) -> ReviewProposal {
    ReviewProposal {
        id: String::new(),
        review_id: String::new(),
        run_id: run_id.into(),
        kind,
        target_comment_id: target.map(str::to_owned),
        new_title: (kind == ReviewProposalKind::Revise).then(|| title.to_owned()),
        new_rationale: None,
        new_severity: None,
        state: ReviewProposalState::Pending,
    }
}

/// Throws away the last line of the conversation, as if the app had stopped just before it
/// was saved.
fn lose_last_conversation_line(dir: &tempfile::TempDir, review_id: &str) {
    let path = review_dir(dir, review_id).join("conversation.jsonl");
    let text = fs::read_to_string(&path).unwrap();
    let mut lines: Vec<&str> = text.lines().collect();
    lines.pop();
    fs::write(&path, lines.join("\n") + "\n").unwrap();
}

#[test]
fn a_revision_is_not_applied_again_over_a_later_change() {
    let (dir, store) = store();
    let (review, run, comment) = review_with_agent_comment(&store);
    let revise = store
        .append_proposal(
            &review.id,
            proposal(
                &run.id,
                ReviewProposalKind::Revise,
                Some(&comment.id),
                "Reviewer's title",
            ),
        )
        .unwrap();
    store
        .resolve_proposal(&review.id, &revise.id, true)
        .unwrap();
    lose_last_conversation_line(&dir, &review.id);
    // The user then accepts a later revision, and only after that accepts the first again
    // to clear the pending proposal.
    let later = store
        .append_proposal(
            &review.id,
            proposal(
                &run.id,
                ReviewProposalKind::Revise,
                Some(&comment.id),
                "Later title",
            ),
        )
        .unwrap();
    store.resolve_proposal(&review.id, &later.id, true).unwrap();
    store
        .resolve_proposal(&review.id, &revise.id, true)
        .unwrap();
    let detail = store.read_review(&review.id).unwrap();
    assert_eq!(detail.comments[0].title, "Later title");
    assert_eq!(
        detail.conversation.proposals[0].state,
        ReviewProposalState::Accepted
    );
}

#[test]
fn the_record_of_applied_proposals_survives_other_comment_changes() {
    let (dir, store) = store();
    let (review, run, comment) = review_with_agent_comment(&store);
    let withdraw = store
        .append_proposal(
            &review.id,
            proposal(&run.id, ReviewProposalKind::Withdraw, Some(&comment.id), ""),
        )
        .unwrap();
    store
        .resolve_proposal(&review.id, &withdraw.id, true)
        .unwrap();
    // Ordinary writes to the same file must keep the record.
    store.add_comment(&review.id, comment_for(&run.id)).unwrap();
    store
        .set_comment_status(&review.id, &comment.id, ReviewCommentStatus::Open)
        .unwrap();
    lose_last_conversation_line(&dir, &review.id);
    // Still marked as applied: rejecting is refused, and accepting does not withdraw it again.
    assert!(store
        .resolve_proposal(&review.id, &withdraw.id, false)
        .is_err());
    store
        .resolve_proposal(&review.id, &withdraw.id, true)
        .unwrap();
    let detail = store.read_review(&review.id).unwrap();
    let kept = detail.comments.iter().find(|c| c.id == comment.id).unwrap();
    assert_eq!(
        kept.status,
        ReviewCommentStatus::Open,
        "not withdrawn a second time"
    );
}

fn comment_for(run_id: &str) -> ReviewComment {
    comment(ReviewCommentOrigin::Agent, Some(run_id))
}

// ----- comments and triage -----

fn review_with_agent_comment(store: &ReviewStore) -> (Review, ReviewRun, ReviewComment) {
    let review = make(store);
    let run = store
        .record_run(
            &review.id,
            run(ReviewRunKind::Review, ReviewRunOutcome::Succeeded, HEAD),
        )
        .unwrap();
    let comment = store
        .add_comment(
            &review.id,
            comment(ReviewCommentOrigin::Agent, Some(&run.id)),
        )
        .unwrap();
    (review, run, comment)
}

#[test]
fn the_store_assigns_ids_and_times_to_comments() {
    let (_dir, store) = store();
    let (review, _run, comment) = review_with_agent_comment(&store);
    assert!(is_valid_id(&comment.id));
    assert_eq!(comment.review_id, review.id);
    assert!(comment.created_at_ms > 0);
    assert_eq!(
        store.read_review(&review.id).unwrap().phase,
        ReviewPhase::ToTriage
    );
}

#[test]
fn comments_that_point_outside_the_repository_or_make_no_sense_are_refused() {
    let (_dir, store) = store();
    let (review, run, _) = review_with_agent_comment(&store);
    type Change = Box<dyn Fn(&mut ReviewComment)>;
    let cases: Vec<Change> = vec![
        Box::new(|c| c.path = "../x".into()),
        Box::new(|c| c.path = "/etc/passwd".into()),
        Box::new(|c| c.commit_oid = "HEAD".into()),
        Box::new(|c| {
            c.line_start = 9;
            c.line_end = 3
        }),
        Box::new(|c| {
            c.line_start = 0;
            c.line_end = 4
        }),
        Box::new(|c| c.confidence = Some(1.5)),
        Box::new(|c| c.title = "t".repeat(MAX_TITLE_BYTES + 1)),
        Box::new(|c| c.run_id = None),
        Box::new(|c| c.run_id = Some("e".repeat(32))),
    ];
    for (i, change) in cases.iter().enumerate() {
        let mut c = comment(ReviewCommentOrigin::Agent, Some(&run.id));
        change(&mut c);
        assert!(store.add_comment(&review.id, c).is_err(), "case {i}");
    }
    // A comment you wrote must not claim a run, and a whole-file comment is fine.
    assert!(store
        .add_comment(
            &review.id,
            comment(ReviewCommentOrigin::Human, Some(&run.id))
        )
        .is_err());
    let mut file_level = comment(ReviewCommentOrigin::Human, None);
    file_level.line_start = 0;
    file_level.line_end = 0;
    assert!(store.add_comment(&review.id, file_level).is_ok());
}

#[test]
fn a_comment_that_does_not_exist_cannot_be_resolved() {
    let (_dir, store) = store();
    let review = make(&store);
    assert!(store
        .set_comment_status(&review.id, &"f".repeat(32), ReviewCommentStatus::Resolved)
        .is_err());
}

#[test]
fn only_a_comment_you_wrote_can_be_removed() {
    let (_dir, store) = store();
    let (review, _run, agent) = review_with_agent_comment(&store);
    let mine = store
        .add_comment(&review.id, comment(ReviewCommentOrigin::Human, None))
        .unwrap();
    assert!(store.delete_human_comment(&review.id, &agent.id).is_err());
    store.delete_human_comment(&review.id, &mine.id).unwrap();
    let ids: Vec<_> = store
        .read_review(&review.id)
        .unwrap()
        .comments
        .into_iter()
        .map(|c| c.id)
        .collect();
    assert_eq!(ids, vec![agent.id]);
}

#[test]
fn a_moved_head_sends_the_review_back_to_needs_review() {
    let (_dir, store) = store();
    let (review, _run, _) = review_with_agent_comment(&store);
    let detail = store.read_review(&review.id).unwrap();
    assert_eq!(
        derive_phase(&detail.review, &detail.runs, &detail.comments, Some(HEAD)),
        ReviewPhase::ToTriage
    );
    assert_eq!(
        derive_phase(
            &detail.review,
            &detail.runs,
            &detail.comments,
            Some(NEW_HEAD)
        ),
        ReviewPhase::NeedsReview
    );
}

// ----- standing instructions -----

#[test]
fn standing_instructions_can_be_added_and_removed() {
    let (_dir, store) = store();
    let review = make(&store);
    assert!(store.add_standing_instruction(&review.id, "  ").is_err());
    let a = store
        .add_standing_instruction(&review.id, "Do not flag formatting")
        .unwrap();
    store
        .add_standing_instruction(&review.id, "This repo targets Swift 6")
        .unwrap();
    store
        .remove_standing_instruction(&review.id, &a.id)
        .unwrap();
    assert!(store
        .remove_standing_instruction(&review.id, &a.id)
        .is_err());
    let left = store.read_review(&review.id).unwrap().instructions;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].text, "This repo targets Swift 6");
}

// ----- conversation -----

#[test]
fn messages_are_kept_in_order_and_a_queued_one_can_be_delivered() {
    let (_dir, store) = store();
    let review = make(&store);
    let on = thread(&store, &review.id);
    let mut queued = message_on(&on, "Check the migration");
    queued.state = ReviewMessageState::Queued;
    let queued = store.append_message(&review.id, queued).unwrap();
    store
        .append_message(&review.id, message_on(&on, "And the cache"))
        .unwrap();
    assert!(store
        .append_message(&review.id, message_on(&on, "   "))
        .is_err());
    store
        .mark_message_delivered(&review.id, &queued.id)
        .unwrap();
    assert!(store
        .mark_message_delivered(&review.id, &"9".repeat(32))
        .is_err());

    let conversation = store.read_review(&review.id).unwrap().conversation;
    let texts: Vec<_> = conversation
        .messages
        .iter()
        .map(|m| m.text.as_str())
        .collect();
    assert_eq!(texts, vec!["Check the migration", "And the cache"]);
    assert_eq!(
        conversation.messages[0].state,
        ReviewMessageState::Delivered
    );
    assert_eq!(conversation.messages[1].state, ReviewMessageState::Sent);
    assert_eq!(conversation.dropped_lines, 0);
}

#[test]
fn a_line_cut_short_by_a_crash_is_dropped_and_counted_and_the_next_entry_survives() {
    let (dir, store) = store();
    let review = make(&store);
    let on = thread(&store, &review.id);
    store
        .append_message(&review.id, message_on(&on, "first"))
        .unwrap();
    let path = review_dir(&dir, &review.id).join("conversation.jsonl");
    let mut file = OpenOptions::new().append(true).open(&path).unwrap();
    file.write_all(br#"{"entry":"message","id":"ab"#).unwrap(); // no newline: torn
    drop(file);

    let torn = store.read_review(&review.id).unwrap().conversation;
    assert_eq!(torn.messages.len(), 1);
    assert_eq!(torn.dropped_lines, 1);

    store
        .append_message(&review.id, message_on(&on, "after the crash"))
        .unwrap();
    let after = store.read_review(&review.id).unwrap().conversation;
    let texts: Vec<_> = after.messages.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(texts, vec!["first", "after the crash"]);
    assert_eq!(after.dropped_lines, 1);
}

// ----- proposals -----

#[test]
fn a_proposal_changes_a_comment_only_when_the_user_accepts_it() {
    let (_dir, store) = store();
    let (review, run, comment) = review_with_agent_comment(&store);
    let proposal = store
        .append_proposal(
            &review.id,
            ReviewProposal {
                id: String::new(),
                review_id: String::new(),
                run_id: run.id.clone(),
                kind: ReviewProposalKind::Revise,
                target_comment_id: Some(comment.id.clone()),
                new_title: Some("Revised title".into()),
                new_rationale: None,
                new_severity: Some(ReviewSeverity::Low),
                state: ReviewProposalState::Accepted, // ignored: the store always starts it pending
            },
        )
        .unwrap();
    assert_eq!(proposal.state, ReviewProposalState::Pending);
    let before = store.read_review(&review.id).unwrap();
    assert_eq!(
        before.comments[0].title, comment.title,
        "nothing changed yet"
    );
    assert_eq!(before.conversation.proposals.len(), 1);

    store
        .resolve_proposal(&review.id, &proposal.id, true)
        .unwrap();
    let after = store.read_review(&review.id).unwrap();
    assert_eq!(after.comments[0].title, "Revised title");
    assert_eq!(after.comments[0].severity, ReviewSeverity::Low);
    assert_eq!(after.comments[0].rationale, comment.rationale);
    assert_eq!(
        after.conversation.proposals[0].state,
        ReviewProposalState::Accepted
    );
    assert!(store
        .resolve_proposal(&review.id, &proposal.id, true)
        .is_err());
}

#[test]
fn a_rejected_proposal_changes_nothing() {
    let (_dir, store) = store();
    let (review, run, comment) = review_with_agent_comment(&store);
    let proposal = store
        .append_proposal(
            &review.id,
            ReviewProposal {
                id: String::new(),
                review_id: String::new(),
                run_id: run.id,
                kind: ReviewProposalKind::Withdraw,
                target_comment_id: Some(comment.id.clone()),
                new_title: None,
                new_rationale: None,
                new_severity: None,
                state: ReviewProposalState::Pending,
            },
        )
        .unwrap();
    store
        .resolve_proposal(&review.id, &proposal.id, false)
        .unwrap();
    let after = store.read_review(&review.id).unwrap();
    assert_eq!(after.comments[0].status, ReviewCommentStatus::Open);
    assert_eq!(
        after.conversation.proposals[0].state,
        ReviewProposalState::Rejected
    );
}

#[test]
fn accepting_a_withdrawal_resolves_the_comment_for_the_reviewer() {
    let (_dir, store) = store();
    let (review, run, comment) = review_with_agent_comment(&store);
    let withdraw = store
        .append_proposal(
            &review.id,
            proposal(&run.id, ReviewProposalKind::Withdraw, Some(&comment.id), ""),
        )
        .unwrap();
    store
        .resolve_proposal(&review.id, &withdraw.id, true)
        .unwrap();
    let old = &store.read_review(&review.id).unwrap().comments[0];
    assert_eq!(
        (old.status, old.resolved_by),
        (ReviewCommentStatus::Resolved, Some(ReviewResolver::Agent))
    );
}

#[test]
fn the_reviewer_cannot_change_a_comment_the_user_wrote() {
    let (_dir, store) = store();
    let (review, run, _) = review_with_agent_comment(&store);
    let mine = store
        .add_comment(&review.id, comment(ReviewCommentOrigin::Human, None))
        .unwrap();
    let result = store.append_proposal(
        &review.id,
        ReviewProposal {
            id: String::new(),
            review_id: String::new(),
            run_id: run.id,
            kind: ReviewProposalKind::Revise,
            target_comment_id: Some(mine.id),
            new_title: Some("x".into()),
            new_rationale: None,
            new_severity: None,
            state: ReviewProposalState::Pending,
        },
    );
    assert!(result.is_err());
    assert!(store
        .read_review(&review.id)
        .unwrap()
        .conversation
        .proposals
        .is_empty());
}

#[test]
fn a_proposal_that_names_no_target_or_no_content_is_refused() {
    let (_dir, store) = store();
    let (review, run, _) = review_with_agent_comment(&store);
    for kind in [ReviewProposalKind::Revise, ReviewProposalKind::Withdraw] {
        let result = store.append_proposal(
            &review.id,
            ReviewProposal {
                id: String::new(),
                review_id: String::new(),
                run_id: run.id.clone(),
                kind,
                target_comment_id: None,
                new_title: None,
                new_rationale: None,
                new_severity: None,
                state: ReviewProposalState::Pending,
            },
        );
        assert!(result.is_err(), "{kind:?}");
    }
}

// ----- nothing leaks into the repository or the working tree -----

#[test]
fn making_a_review_leaves_git_status_clean_and_stores_no_environment() {
    let repo = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(repo.path())
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    git(&["init", "-q"]);
    git(&["config", "user.email", "t@example.com"]);
    git(&["config", "user.name", "T"]);
    fs::write(repo.path().join("a.txt"), "a").unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "one"]);

    let store = ReviewStore::open(&repo.path().join(".git"));
    let review = make(&store);
    let on = thread(&store, &review.id);
    store
        .append_message(&review.id, message_on(&on, "a note with no secrets"))
        .unwrap();
    assert_eq!(git(&["status", "--porcelain", "--untracked-files=all"]), "");

    // Nothing in what was written looks like an environment dump or a token.
    let mut all = String::new();
    fn collect(dir: &Path, out: &mut String) {
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect(&path, out);
            } else if path.extension().is_none_or(|e| e != "gz") {
                out.push_str(&fs::read_to_string(&path).unwrap_or_default());
            }
        }
    }
    collect(&repo.path().join(".git/gitcraft"), &mut all);
    assert!(!all.contains("PATH=") && !all.contains("secret_env") && !all.contains("api_key"));
}

// ----- separate processes (this is what the macOS CI job is for) -----

const CHILD_ENV: &str = "GITCRAFT_REVIEW_TEST_CHILD";

/// The body of the child processes started by the test below. On its own, it does nothing.
#[test]
fn child_process_writer() {
    let Ok(spec) = std::env::var(CHILD_ENV) else {
        return;
    };
    let mut parts = spec.split('|');
    let (git_dir, id, run_id) = (
        parts.next().unwrap(),
        parts.next().unwrap(),
        parts.next().unwrap(),
    );
    let store = ReviewStore::open(Path::new(git_dir));
    for _ in 0..15 {
        store
            .add_comment(id, comment(ReviewCommentOrigin::Agent, Some(run_id)))
            .unwrap();
    }
}

#[test]
fn separate_processes_do_not_lose_each_others_comments() {
    let (dir, store) = store();
    let review = make(&store);
    let run = store
        .record_run(
            &review.id,
            run(ReviewRunKind::Review, ReviewRunOutcome::Succeeded, HEAD),
        )
        .unwrap();
    let spec = format!("{}|{}|{}", dir.path().display(), review.id, run.id);
    let exe = std::env::current_exe().unwrap();
    let children: Vec<_> = (0..3)
        .map(|_| {
            Command::new(&exe)
                .args([
                    "--exact",
                    "review::store::tests::child_process_writer",
                    "--test-threads=1",
                ])
                .env(CHILD_ENV, &spec)
                .spawn()
                .unwrap()
        })
        .collect();
    for mut child in children {
        assert!(child.wait().unwrap().success());
    }
    // Three processes, fifteen comments each. If the lock did not hold across processes, or a
    // rename lost a write, some would be missing. If a child never ran its test, none would be.
    let detail = store.read_review(&review.id).unwrap();
    assert_eq!(detail.comments.len(), 45);
    let mut ids: Vec<_> = detail.comments.iter().map(|c| c.id.clone()).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 45);
}

// ----- a file that is valid JSON but the wrong shape is damaged too -----

#[test]
fn a_file_of_the_wrong_shape_is_set_aside_so_the_review_can_be_used_again() {
    let (dir, store) = store();
    let review = make(&store);
    let folder = review_dir(&dir, &review.id);
    // Each of these parses as JSON, but not as what the file should hold.
    for (file, text) in [
        ("comments.json", r#"{"schema_version":1,"items":[{}]}"#),
        ("runs.json", r#"{"schema_version":1,"items":"not a list"}"#),
        ("instructions.json", r#"{"schema_version":1,"items":[7]}"#),
    ] {
        fs::write(folder.join(file), text).unwrap();
        assert!(store.read_review(&review.id).is_err(), "{file}");
        assert!(!folder.join(file).exists(), "{file} was not set aside");
        assert!(
            fs::read_dir(&folder).unwrap().flatten().any(|e| e
                .file_name()
                .to_string_lossy()
                .starts_with(&format!("{file}.corrupt-"))),
            "{file} was not kept"
        );
        // The next read, and a write, work.
        assert!(store.read_review(&review.id).is_ok(), "{file}");
    }
    store
        .add_comment(&review.id, comment(ReviewCommentOrigin::Human, None))
        .unwrap();
}

#[test]
fn a_review_file_of_the_wrong_shape_is_set_aside_by_the_list_and_by_a_read() {
    let (dir, store) = store();
    let review = make(&store);
    let path = review_dir(&dir, &review.id).join("review.json");
    fs::write(&path, r#"{"schema_version":1,"id":42}"#).unwrap();
    let list = store.list_reviews().unwrap();
    assert!(matches!(
        list[0].problem,
        Some(ReviewProblem::Damaged { .. })
    ));
    assert!(!path.exists(), "the list left a damaged file in place");

    let second = make(&store);
    let path = review_dir(&dir, &second.id).join("review.json");
    fs::write(&path, r#"{"schema_version":1,"id":"x"}"#).unwrap();
    assert!(store.read_review(&second.id).is_err());
    assert!(!path.exists(), "a read left a damaged file in place");
}

#[test]
fn appending_to_a_long_conversation_does_not_misplace_the_line_break() {
    let (dir, store) = store();
    let review = make(&store);
    let on = thread(&store, &review.id);
    for n in 0..200 {
        store
            .append_message(&review.id, message_on(&on, &format!("message {n}")))
            .unwrap();
    }
    let text = fs::read_to_string(review_dir(&dir, &review.id).join("conversation.jsonl")).unwrap();
    // A header line with the version, then one line for each message.
    assert_eq!(text.lines().count(), 201);
    assert_eq!(
        text.lines().next().unwrap(),
        format!("{{\"conversation_schema_version\":{SCHEMA_VERSION}}}")
    );
    assert!(text.ends_with('\n') && !text.contains("\n\n"));
    let conversation = store.read_review(&review.id).unwrap().conversation;
    assert_eq!(
        (conversation.messages.len(), conversation.dropped_lines),
        (200, 0)
    );
}

// ----- backups of damaged files never replace each other -----

#[test]
fn damaged_copies_set_aside_in_quick_succession_all_survive() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("comments.json");
    for n in 0..25 {
        fs::write(&path, format!("damaged copy {n}")).unwrap();
        set_aside(&path);
        assert!(!path.exists());
    }
    let mut kept: Vec<String> = fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("comments.json.corrupt-")
        })
        .map(|e| fs::read_to_string(e.path()).unwrap())
        .collect();
    kept.sort();
    let mut expected: Vec<String> = (0..25).map(|n| format!("damaged copy {n}")).collect();
    expected.sort();
    assert_eq!(kept, expected, "a backup was overwritten");
}

// ----- the review follows the newest run that is on disk -----

#[test]
fn a_run_saved_before_the_review_file_still_moves_the_review_to_its_head() {
    let (dir, store) = store();
    let review = make(&store);
    let first = store
        .record_run(
            &review.id,
            run(ReviewRunKind::Review, ReviewRunOutcome::Succeeded, HEAD),
        )
        .unwrap();
    assert_eq!(
        store.read_review(&review.id).unwrap().phase,
        ReviewPhase::ToTriage
    );

    // Record a run at a new head, then put the review file back as it was before, which is
    // what the folder holds if the app stops between the two writes.
    let review_file = review_dir(&dir, &review.id).join("review.json");
    let before = fs::read(&review_file).unwrap();
    let second = store
        .record_run(
            &review.id,
            run(ReviewRunKind::Review, ReviewRunOutcome::Failed, NEW_HEAD),
        )
        .unwrap();
    fs::write(&review_file, before).unwrap();

    let detail = store.read_review(&review.id).unwrap();
    assert_eq!(
        detail.review.head_oid, NEW_HEAD,
        "the review still names the old head"
    );
    assert_eq!(
        detail.phase,
        ReviewPhase::NeedsReview,
        "the old success was taken for a review of the new head"
    );
    assert_eq!(detail.runs.len(), 2);
    assert_eq!(
        (first.head_oid.as_str(), second.head_oid.as_str()),
        (HEAD, NEW_HEAD)
    );
}

#[test]
fn a_follow_up_run_does_not_move_the_review() {
    let (_dir, store) = store();
    let review = make(&store);
    store
        .record_run(
            &review.id,
            run(ReviewRunKind::Review, ReviewRunOutcome::Succeeded, HEAD),
        )
        .unwrap();
    store
        .record_run(
            &review.id,
            run(
                ReviewRunKind::FollowUp,
                ReviewRunOutcome::Succeeded,
                NEW_HEAD,
            ),
        )
        .unwrap();
    assert_eq!(store.read_review(&review.id).unwrap().review.head_oid, HEAD);
}

// ----- the conversation file is versioned -----

fn conversation_path(dir: &tempfile::TempDir, id: &str) -> PathBuf {
    review_dir(dir, id).join("conversation.jsonl")
}

#[test]
fn a_new_conversation_starts_with_its_version_and_reads_back_without_it_as_an_entry() {
    let (dir, store) = store();
    let review = make(&store);
    let on = thread(&store, &review.id);
    store
        .append_message(&review.id, message_on(&on, "hello"))
        .unwrap();
    let text = fs::read_to_string(conversation_path(&dir, &review.id)).unwrap();
    let first = text.lines().next().unwrap();
    assert_eq!(
        first,
        format!("{{\"conversation_schema_version\":{SCHEMA_VERSION}}}")
    );
    let conversation = store.read_review(&review.id).unwrap().conversation;
    assert_eq!(conversation.messages.len(), 1);
    assert_eq!(
        conversation.dropped_lines, 0,
        "the header was counted as a dropped line"
    );
}

#[test]
fn a_conversation_from_a_newer_version_is_not_read_and_not_added_to() {
    let (dir, store) = store();
    let review = make(&store);
    let on = thread(&store, &review.id);
    store
        .append_message(&review.id, message_on(&on, "before"))
        .unwrap();
    let path = conversation_path(&dir, &review.id);
    let newer = format!(
        "{{\"conversation_schema_version\":{}}}\n{{\"entry\":\"a_kind_of_entry_this_version_does_not_know\"}}\n",
        SCHEMA_VERSION + 1
    );
    fs::write(&path, &newer).unwrap();

    assert!(store.read_review(&review.id).is_err());
    assert!(store
        .append_message(&review.id, message_on(&on, "after"))
        .is_err());
    assert!(store
        .mark_message_delivered(&review.id, &"a".repeat(32))
        .is_err());
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        newer,
        "the file was changed"
    );
}

#[test]
fn a_conversation_from_before_there_was_a_header_still_reads_and_can_be_added_to() {
    let (dir, store) = store();
    let review = make(&store);
    let on = thread(&store, &review.id);
    // The file an earlier build wrote: entries only, no header line.
    let entry = ConversationEntry::Message(ReviewMessage {
        id: "d".repeat(32),
        review_id: review.id.clone(),
        ..message("an old message")
    });
    let path = conversation_path(&dir, &review.id);
    fs::write(
        &path,
        format!("{}\n", serde_json::to_string(&entry).unwrap()),
    )
    .unwrap();

    assert_eq!(
        store
            .read_review(&review.id)
            .unwrap()
            .conversation
            .messages
            .len(),
        1
    );
    store
        .append_message(&review.id, message_on(&on, "a new one"))
        .unwrap();
    let conversation = store.read_review(&review.id).unwrap().conversation;
    assert_eq!(conversation.messages.len(), 2);
    assert_eq!(conversation.dropped_lines, 0);
}

#[test]
fn a_first_message_that_mentions_the_header_key_is_an_ordinary_message() {
    let (dir, store) = store();
    let review = make(&store);
    let on = thread(&store, &review.id);
    // A conversation from before there was a header, whose first message is about the key.
    let first = ConversationEntry::Message(ReviewMessage {
        id: "e".repeat(32),
        review_id: review.id.clone(),
        ..message("Why does the file say conversation_schema_version at the top?")
    });
    let path = conversation_path(&dir, &review.id);
    fs::write(
        &path,
        format!("{}\n", serde_json::to_string(&first).unwrap()),
    )
    .unwrap();

    let conversation = store.read_review(&review.id).unwrap().conversation;
    assert_eq!(
        conversation.messages.len(),
        1,
        "the first message was taken for the header"
    );
    assert_eq!(conversation.dropped_lines, 0);
    store
        .append_message(&review.id, message_on(&on, "and a second"))
        .unwrap();
    assert_eq!(
        store
            .read_review(&review.id)
            .unwrap()
            .conversation
            .messages
            .len(),
        2
    );

    // Nor is a message that mentions the key with a number after it.
    let tricky = ConversationEntry::Message(ReviewMessage {
        id: "f".repeat(32),
        review_id: review.id.clone(),
        ..message(&format!(
            "{{\"conversation_schema_version\":{}}}",
            SCHEMA_VERSION + 5
        ))
    });
    fs::write(
        &path,
        format!("{}\n", serde_json::to_string(&tricky).unwrap()),
    )
    .unwrap();
    assert_eq!(
        store
            .read_review(&review.id)
            .unwrap()
            .conversation
            .messages
            .len(),
        1
    );
    store
        .append_message(&review.id, message_on(&on, "still allowed"))
        .unwrap();
}

// ----- open and resolved, in threads -----

#[test]
fn resolving_and_reopening_records_who_and_when() {
    let (_d, store) = store();
    let review = make(&store);
    let c = store
        .add_comment(&review.id, comment(ReviewCommentOrigin::Human, None))
        .unwrap();
    let done = store
        .set_comment_status(&review.id, &c.id, ReviewCommentStatus::Resolved)
        .unwrap();
    assert_eq!(
        (done.status, done.resolved_by),
        (ReviewCommentStatus::Resolved, Some(ReviewResolver::User))
    );
    assert_eq!(done.reopened_at_ms, None);
    let open = store
        .set_comment_status(&review.id, &c.id, ReviewCommentStatus::Open)
        .unwrap();
    assert_eq!(
        (open.status, open.resolved_by),
        (ReviewCommentStatus::Open, None)
    );
    assert!(open.reopened_at_ms.is_some());
}

#[test]
fn only_your_own_comment_can_be_edited() {
    let (_d, store) = store();
    let (review, _run, theirs) = review_with_agent_comment(&store);
    let patch = ReviewCommentPatch {
        title: Some("New".into()),
        ..Default::default()
    };
    assert!(store
        .update_comment(&review.id, &theirs.id, patch.clone())
        .is_err());
    let mine = store
        .add_comment(&review.id, comment(ReviewCommentOrigin::Human, None))
        .unwrap();
    assert_eq!(
        store
            .update_comment(&review.id, &mine.id, patch)
            .unwrap()
            .title,
        "New"
    );
}

#[test]
fn a_message_belongs_to_a_comment_thread() {
    let (_d, store) = store();
    let review = make(&store);
    assert!(store.append_message(&review.id, message("hello")).is_err());
    let c = store
        .add_comment(&review.id, comment(ReviewCommentOrigin::Human, None))
        .unwrap();
    assert!(store
        .append_message(&review.id, message_on(&"0".repeat(32), "hello"))
        .is_err());
    store
        .append_message(&review.id, message_on(&c.id, "hello"))
        .unwrap();
}

/// A comment of the user's to hang messages on.
fn thread(store: &ReviewStore, review_id: &str) -> String {
    store
        .add_comment(review_id, comment(ReviewCommentOrigin::Human, None))
        .unwrap()
        .id
}

fn message_on(comment_id: &str, text: &str) -> ReviewMessage {
    let mut message = message(text);
    message.pointer = Some(ReviewPointer {
        comment_id: Some(comment_id.to_owned()),
        path: None,
        line_start: None,
        line_end: None,
    });
    message
}

// ----- applying a finished run -----

use crate::review::parse::{ParsedCheck, ParsedFinding, ParsedFollowUp, ParsedReview};

fn started(store: &ReviewStore, review: &Review) -> ReviewRun {
    store
        .record_run(
            &review.id,
            run(ReviewRunKind::Review, ReviewRunOutcome::Running, NEW_HEAD),
        )
        .unwrap()
}

fn finished(mut run: ReviewRun) -> ReviewRun {
    run.state = ReviewRunOutcome::Succeeded;
    run.finished_at_ms = Some(2);
    run
}

fn parsed(checks: Vec<ParsedCheck>, findings: u32) -> ParsedReview {
    ParsedReview {
        checks,
        summary: "One sentence.".into(),
        intent: None,
        suggested_verdict: Some("comment".into()),
        findings: (0..findings)
            .map(|n| ParsedFinding {
                path: "a.rs".into(),
                line_start: n + 1,
                line_end: n + 1,
                severity: ReviewSeverity::Low,
                category: "c".into(),
                title: format!("Finding {n}"),
                rationale: String::new(),
                suggested_patch: None,
                confidence: None,
            })
            .collect(),
        dropped_items: 1,
        dropped_for_cap: 2,
        unparsed_text: None,
    }
}

fn check(id: &str, report: ReviewReport) -> ParsedCheck {
    ParsedCheck {
        comment_id: id.into(),
        report,
        anchor: None,
        reason: "why".into(),
    }
}

fn mine(store: &ReviewStore, review: &Review) -> ReviewComment {
    store
        .add_comment(&review.id, comment(ReviewCommentOrigin::Human, None))
        .unwrap()
}

#[test]
fn fixed_resolves_and_the_counts_match() {
    let (_d, store) = store();
    let review = make(&store);
    let a = mine(&store, &review);
    let b = mine(&store, &review);
    let run = started(&store, &review);
    let late = mine(&store, &review);
    let result = parsed(
        vec![
            check(&a.id, ReviewReport::Fixed),
            check(&b.id, ReviewReport::Unknown),
        ],
        2,
    );
    let ids = [a.id.clone(), b.id.clone()];
    let done = store
        .apply_review_result(&review.id, finished(run.clone()), result.clone(), &ids)
        .unwrap();
    assert_eq!(
        done.counts,
        Some(ReviewCounts {
            fixed: 1,
            still_open: 1,
            new: 2
        })
    );
    assert_eq!(done.summary.as_deref(), Some("One sentence."));
    assert_eq!(done.dropped_items, 3);
    let detail = store.read_review(&review.id).unwrap();
    let get = |id: &str| detail.comments.iter().find(|c| c.id == id).unwrap();
    assert_eq!(get(&a.id).resolved_by, Some(ReviewResolver::Agent));
    assert_eq!(get(&a.id).checks[0].reason, "why");
    assert_eq!(get(&a.id).checks[0].head_oid, NEW_HEAD);
    assert_eq!(get(&b.id).status, ReviewCommentStatus::Open);
    assert!(get(&late.id).checks.is_empty() && get(&late.id).status == ReviewCommentStatus::Open);
    assert_eq!(detail.review.last_reviewed_at_ms, Some(2));
    // Applying again changes nothing.
    let again = store
        .apply_review_result(&review.id, finished(run), result, &ids)
        .unwrap();
    assert_eq!(again, done);
    assert_eq!(
        store.read_review(&review.id).unwrap().comments.len(),
        detail.comments.len()
    );
}

#[test]
fn a_comment_reopened_during_the_run_stays_open() {
    let (_d, store) = store();
    let review = make(&store);
    let c = mine(&store, &review);
    let run = started(&store, &review); // started_at_ms: Some(1)
    for status in [ReviewCommentStatus::Resolved, ReviewCommentStatus::Open] {
        store.set_comment_status(&review.id, &c.id, status).unwrap();
    }
    let done = store
        .apply_review_result(
            &review.id,
            finished(run),
            parsed(vec![check(&c.id, ReviewReport::Fixed)], 0),
            std::slice::from_ref(&c.id),
        )
        .unwrap();
    assert_eq!(
        done.counts,
        Some(ReviewCounts {
            fixed: 0,
            still_open: 1,
            new: 0
        })
    );
}

#[test]
fn a_comment_the_user_resolved_during_the_run_keeps_the_user_as_resolver() {
    let (_d, store) = store();
    let review = make(&store);
    let c = mine(&store, &review);
    let run = started(&store, &review);
    store
        .set_comment_status(&review.id, &c.id, ReviewCommentStatus::Resolved)
        .unwrap();
    let done = store
        .apply_review_result(
            &review.id,
            finished(run),
            parsed(vec![check(&c.id, ReviewReport::Fixed)], 0),
            std::slice::from_ref(&c.id),
        )
        .unwrap();
    assert_eq!(
        done.counts,
        Some(ReviewCounts {
            fixed: 0,
            still_open: 0,
            new: 0
        })
    );
    assert_eq!(
        store.read_review(&review.id).unwrap().comments[0].resolved_by,
        Some(ReviewResolver::User)
    );
}

/// Saves what `apply_review_result` writes first, and stops there, as if the app had quit.
fn apply_and_stop(
    store: &ReviewStore,
    review: &Review,
    run: &ReviewRun,
    result: &ParsedReview,
    sent: &[String],
) {
    store
        .mutate(&review.id, |store, dir, _| {
            store.apply_to_comments(dir, &finished(run.clone()), result, sent)
        })
        .unwrap();
}

fn with_intent(mut result: ParsedReview) -> ParsedReview {
    result.intent = Some(ReviewIntent {
        text: "Cache tokens".into(),
        source: ReviewIntentSource::Inferred,
    });
    result
}

#[test]
fn an_interrupted_apply_is_whole_when_it_is_next_read() {
    let (_d, store) = store();
    let review = make(&store);
    let c = mine(&store, &review);
    let run = started(&store, &review);
    let result = with_intent(parsed(vec![check(&c.id, ReviewReport::Fixed)], 2));
    let ids = [c.id.clone()];
    apply_and_stop(&store, &review, &run, &result, &ids);

    let detail = store.read_review(&review.id).unwrap();
    assert_eq!(detail.runs[0].state, ReviewRunOutcome::Succeeded);
    let counts = Some(ReviewCounts {
        fixed: 1,
        still_open: 0,
        new: 2,
    });
    assert_eq!(detail.runs[0].counts, counts);
    assert_eq!(detail.runs[0].summary.as_deref(), Some("One sentence."));
    assert_eq!(detail.review.intent, result.intent);
    assert_eq!(detail.review.last_reviewed_at_ms, Some(2));

    // The user changes a comment before the result is applied again. The counts are the ones
    // of the review, not of the comments as they are now.
    store
        .set_comment_status(&review.id, &c.id, ReviewCommentStatus::Open)
        .unwrap();
    let done = store
        .apply_review_result(&review.id, finished(run), result.clone(), &ids)
        .unwrap();
    assert_eq!(done.counts, counts);
    let detail = store.read_review(&review.id).unwrap();
    assert_eq!(detail.comments.len(), 3);
    assert_eq!(detail.comments[0].checks.len(), 1);
    assert_eq!(detail.comments[0].status, ReviewCommentStatus::Open);
    assert_eq!(detail.review.intent, result.intent);
    assert_eq!(
        store.list_reviews().unwrap()[0].last_reviewed_at_ms,
        Some(2)
    );
}

#[test]
fn an_interrupted_apply_lets_the_next_run_start() {
    let (_d, store) = store();
    let review = make(&store);
    let run = started(&store, &review);
    apply_and_stop(&store, &review, &run, &parsed(vec![], 1), &[]);
    started(&store, &review);
    let detail = store.read_review(&review.id).unwrap();
    assert_eq!(detail.runs[0].state, ReviewRunOutcome::Succeeded);
}

#[test]
fn a_stop_before_the_review_file_is_saved_keeps_the_intent_and_time() {
    let (dir, store) = store();
    let review = make(&store);
    let run = started(&store, &review);
    let path = review_dir(&dir, &review.id).join("review.json");
    let before = fs::read(&path).unwrap();
    let result = with_intent(parsed(vec![], 0));
    store
        .apply_review_result(&review.id, finished(run.clone()), result.clone(), &[])
        .unwrap();
    fs::write(&path, before).unwrap(); // the last of the three writes never happened

    let read = store.read_review(&review.id).unwrap().review;
    assert_eq!(read.intent, result.intent);
    assert_eq!(read.last_reviewed_at_ms, Some(2));
    store
        .apply_review_result(&review.id, finished(run), result.clone(), &[])
        .unwrap();
    assert_eq!(
        store.list_reviews().unwrap()[0].last_reviewed_at_ms,
        Some(2)
    );
}

#[test]
fn recovering_a_run_never_replaces_a_later_intent() {
    let (_d, store) = store();
    let review = make(&store);
    let run = started(&store, &review);
    store
        .apply_review_result(
            &review.id,
            finished(run),
            with_intent(parsed(vec![], 0)),
            &[],
        )
        .unwrap();
    let later = Some(ReviewIntent {
        text: "Set afterwards".into(),
        source: ReviewIntentSource::User,
    });
    store.set_intent(&review.id, later.clone()).unwrap();
    assert_eq!(store.read_review(&review.id).unwrap().review.intent, later);
}

#[test]
fn only_an_active_review_run_that_succeeded_can_be_applied() {
    let (_d, store) = store();
    let review = make(&store);
    let run = started(&store, &review);
    assert!(store
        .apply_review_result(&review.id, run.clone(), parsed(vec![], 0), &[])
        .is_err());
    let mut failed = run.clone();
    failed.state = ReviewRunOutcome::Failed;
    store.update_run(&review.id, failed).unwrap();
    assert!(store
        .apply_review_result(&review.id, finished(run), parsed(vec![], 1), &[])
        .is_err());
    assert!(store.read_review(&review.id).unwrap().comments.is_empty());
}

#[test]
fn a_follow_up_run_cannot_be_applied_as_a_review() {
    let (_d, store) = store();
    let review = make(&store);
    let mut run = store
        .record_run(
            &review.id,
            run(ReviewRunKind::FollowUp, ReviewRunOutcome::Running, HEAD),
        )
        .unwrap();
    run.kind = ReviewRunKind::Review;
    assert!(store
        .apply_review_result(&review.id, finished(run), parsed(vec![], 1), &[])
        .is_err());
    assert!(store.read_review(&review.id).unwrap().comments.is_empty());
}

// ----- finishing a review -----

#[test]
fn the_decision_sets_the_phase_until_the_next_review() {
    let (_d, store) = store();
    let review = make(&store);
    assert!(store
        .finish_review(&review.id, ReviewDecision::Approve, "")
        .is_err());
    store
        .record_run(
            &review.id,
            run(ReviewRunKind::Review, ReviewRunOutcome::Succeeded, HEAD),
        )
        .unwrap();
    mine(&store, &review);
    let phase = || store.read_review(&review.id).unwrap().phase;
    let finish =
        |decision, summary: &str| store.finish_review(&review.id, decision, summary).unwrap();
    assert_eq!(phase(), ReviewPhase::ToTriage);
    finish(ReviewDecision::Approve, "ok"); // open comments are allowed
    assert_eq!(phase(), ReviewPhase::Ready);
    finish(ReviewDecision::RequestChanges, "");
    assert_eq!(phase(), ReviewPhase::ChangesRequested);
    finish(ReviewDecision::Comment, "");
    assert_eq!(phase(), ReviewPhase::ToTriage);
    finish(ReviewDecision::Approve, "");
    store
        .record_run(
            &review.id,
            run(ReviewRunKind::Review, ReviewRunOutcome::Succeeded, NEW_HEAD),
        )
        .unwrap();
    assert_eq!(phase(), ReviewPhase::ToTriage);
    assert_eq!(
        store.read_review(&review.id).unwrap().review.finished.len(),
        4
    );
}

// ----- viewed files, counts and search -----

#[test]
fn viewed_is_saved_and_removed() {
    let (_d, store) = store();
    let review = make(&store);
    let file = ReviewViewedFile {
        path: "a.rs".into(),
        diff_hash: "00ff".into(),
    };
    let viewed = || store.read_review(&review.id).unwrap().viewed;
    store.set_viewed(&review.id, file.clone(), true).unwrap();
    assert_eq!(viewed(), std::slice::from_ref(&file));
    // Marking it again after it changed replaces the old mark.
    let changed = ReviewViewedFile {
        diff_hash: "11aa".into(),
        ..file.clone()
    };
    store.set_viewed(&review.id, changed.clone(), true).unwrap();
    assert_eq!(viewed(), [changed]);
    store.set_viewed(&review.id, file, false).unwrap();
    assert!(viewed().is_empty());
    let outside = ReviewViewedFile {
        path: "../a".into(),
        diff_hash: "00".into(),
    };
    assert!(store.set_viewed(&review.id, outside, true).is_err());
}

#[test]
fn the_list_counts_comments_and_search_finds_them() {
    let (_d, store) = store();
    let review = make(&store);
    let c = mine(&store, &review);
    mine(&store, &review);
    store
        .set_comment_status(&review.id, &c.id, ReviewCommentStatus::Resolved)
        .unwrap();
    store
        .append_message(&review.id, message_on(&c.id, "About the pagination"))
        .unwrap();
    let row = &store.list_reviews().unwrap()[0];
    assert_eq!((row.open_comments, row.resolved_comments), (1, 1));
    for query in [
        "CONSTANT-TIME",
        "feature",
        "pagination",
        "",
        "token compared",
    ] {
        assert_eq!(
            store.search_reviews(query).unwrap(),
            std::slice::from_ref(&review.id),
            "{query}"
        );
    }
    assert!(store
        .search_reviews("nothing like this")
        .unwrap()
        .is_empty());
}

#[test]
fn only_applying_a_result_can_mark_a_review_run_succeeded() {
    let (_d, store) = store();
    let review = make(&store);
    let run = started(&store, &review);
    assert!(store.update_run(&review.id, finished(run.clone())).is_err());
    assert_eq!(
        store.read_review(&review.id).unwrap().runs[0].state,
        ReviewRunOutcome::Running
    );
    store
        .apply_review_result(&review.id, finished(run), parsed(vec![], 0), &[])
        .unwrap();
}

// ----- runs nobody owns -----

const QUIT: &str = "GitCraft quit while this review was running.";

#[test]
fn only_a_run_whose_owner_is_gone_is_failed() {
    let (_d, store) = store();
    let review = make(&store);
    let mut running = run(ReviewRunKind::Review, ReviewRunOutcome::Running, HEAD);
    running.owner = Some("a".repeat(32));
    store.record_run(&review.id, running).unwrap();
    assert_eq!(store.fail_abandoned_runs(&review.id, &|_| true).unwrap(), 0);
    assert_eq!(
        store.fail_abandoned_runs(&review.id, &|_| false).unwrap(),
        1
    );
    let run = &store.read_review(&review.id).unwrap().runs[0];
    assert_eq!(run.state, ReviewRunOutcome::Failed);
    assert_eq!(run.error.as_deref(), Some(QUIT));
    assert!(run.finished_at_ms.is_some());
    assert_eq!(
        store.fail_abandoned_runs(&review.id, &|_| false).unwrap(),
        0
    );
}

#[test]
fn a_run_with_no_owner_is_abandoned() {
    let (_d, store) = store();
    let review = make(&store);
    started(&store, &review);
    assert_eq!(store.fail_abandoned_runs(&review.id, &|_| true).unwrap(), 1);
}

#[test]
fn a_saved_result_is_recovered_not_failed() {
    let (_d, store) = store();
    let review = make(&store);
    let run = started(&store, &review);
    apply_and_stop(&store, &review, &run, &parsed(vec![], 1), &[]);
    assert_eq!(
        store.fail_abandoned_runs(&review.id, &|_| false).unwrap(),
        0
    );
    assert_eq!(
        store.read_review(&review.id).unwrap().runs[0].state,
        ReviewRunOutcome::Succeeded
    );
}

#[test]
fn an_abandoned_follow_up_is_not_failed_while_its_thread_cannot_be_read() {
    let (dir, store) = store();
    let review = make(&store);
    store
        .record_run(
            &review.id,
            run(ReviewRunKind::FollowUp, ReviewRunOutcome::Running, HEAD),
        )
        .unwrap();
    // A folder where the file should be: reading it fails, though nothing is damaged.
    let path = review_dir(&dir, &review.id).join("conversation.jsonl");
    fs::create_dir(&path).unwrap();
    assert!(store.fail_abandoned_runs(&review.id, &|_| false).is_err());
    fs::remove_dir(&path).unwrap();
    assert_eq!(
        store.read_review(&review.id).unwrap().runs[0].state,
        ReviewRunOutcome::Running
    );
    assert_eq!(
        store.fail_abandoned_runs(&review.id, &|_| false).unwrap(),
        1
    );
}

#[test]
fn a_saved_result_that_cannot_be_read_does_not_fail_its_run() {
    let (dir, store) = store();
    let review = make(&store);
    let run = started(&store, &review);
    apply_and_stop(&store, &review, &run, &parsed(vec![], 1), &[]);
    let path = review_dir(&dir, &review.id).join("comments.json");
    let aside = path.with_extension("aside");
    fs::rename(&path, &aside).unwrap();
    fs::create_dir(&path).unwrap(); // reading it fails
    assert!(store.fail_abandoned_runs(&review.id, &|_| false).is_err());
    assert!(store.cancel_run(&review.id, &run.id).is_err());
    fs::remove_dir(&path).unwrap();
    fs::rename(&aside, &path).unwrap();
    assert_eq!(
        store.fail_abandoned_runs(&review.id, &|_| false).unwrap(),
        0
    );
    assert_eq!(
        store.read_review(&review.id).unwrap().runs[0].state,
        ReviewRunOutcome::Succeeded
    );
}

#[test]
fn a_reply_to_a_comment_that_was_removed_is_not_saved() {
    let (_d, store) = store();
    let review = make(&store);
    let c = mine(&store, &review);
    let question = store
        .append_message(&review.id, message_on(&c.id, "Why?"))
        .unwrap();
    let mut run = store
        .record_run(
            &review.id,
            run(ReviewRunKind::FollowUp, ReviewRunOutcome::Running, HEAD),
        )
        .unwrap();
    store.delete_human_comment(&review.id, &c.id).unwrap();
    run.state = ReviewRunOutcome::Succeeded;
    let reply = ParsedFollowUp {
        answer: "Because.".into(),
        proposals: vec![],
        dropped_items: 0,
    };
    let ended = store
        .apply_follow_up(&review.id, run, reply, &question.id)
        .unwrap();
    assert_eq!(ended.state, ReviewRunOutcome::Failed);
    assert_eq!(
        ended.error.as_deref(),
        Some("The comment this reply was about no longer exists.")
    );
    let detail = store.read_review(&review.id).unwrap();
    assert_eq!(detail.conversation.messages.len(), 1);
    assert_eq!(detail.runs[0], ended);
}

#[test]
fn a_file_that_cannot_be_opened_for_now_is_not_set_aside() {
    use std::os::unix::fs::PermissionsExt;
    let (dir, store) = store();
    let review = make(&store);
    let run = started(&store, &review);
    apply_and_stop(&store, &review, &run, &parsed(vec![], 1), &[]);
    let folder = review_dir(&dir, &review.id);
    for name in ["comments.json", "runs.json", "review.json"] {
        let path = folder.join(name);
        let mode = |bits| fs::set_permissions(&path, fs::Permissions::from_mode(bits)).unwrap();
        mode(0o000);
        assert!(store.read_review(&review.id).is_err(), "{name}");
        store.list_reviews().unwrap();
        mode(0o600);
        assert!(path.exists(), "{name} was moved away");
    }
    let detail = store.read_review(&review.id).unwrap();
    assert_eq!(detail.comments.len(), 1);
    assert_eq!(detail.runs[0].state, ReviewRunOutcome::Succeeded);
}

#[test]
fn saved_names_do_not_follow_type_names() {
    let (dir, store) = store();
    let review = make(&store);
    let c = store
        .add_comment(&review.id, comment(ReviewCommentOrigin::Human, None))
        .unwrap();
    store
        .append_message(&review.id, message_on(&c.id, "q"))
        .unwrap();
    store
        .set_comment_status(&review.id, &c.id, ReviewCommentStatus::Resolved)
        .unwrap();
    let folder = review_dir(&dir, &review.id);
    let comments = fs::read_to_string(folder.join("comments.json")).unwrap();
    for saved in [r#""human""#, r#""high""#, r#""resolved""#, r#""user""#] {
        assert!(comments.contains(saved), "{saved}: {comments}");
    }
    let conversation = fs::read_to_string(folder.join("conversation.jsonl")).unwrap();
    assert!(
        conversation.contains(r#""entry":"message""#),
        "{conversation}"
    );
    assert!(conversation.contains(r#""kind":"text""#), "{conversation}");
}

#[test]
fn the_list_says_whether_a_review_is_of_a_local_or_remote_branch() {
    let (_dir, store) = store();
    let local = store
        .create_review(new_review(), snapshot_for(HEAD))
        .unwrap();
    let remote = store
        .create_review(
            NewReview {
                branch: "origin/feature-x".into(),
                branch_kind: ReviewBranchKind::Remote,
                ..new_review()
            },
            snapshot_for(HEAD),
        )
        .unwrap();
    let list = store.list_reviews().unwrap();
    let kind = |id: &str| list.iter().find(|r| r.id == id).unwrap().branch_kind;
    assert_eq!(kind(&local.id), ReviewBranchKind::Local);
    assert_eq!(kind(&remote.id), ReviewBranchKind::Remote);
}
