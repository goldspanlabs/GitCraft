use std::fs;

use super::*;
use crate::{
    agents::RunState,
    review::{
        lifecycle::new_run,
        parse::{parse_review_result, ReviewedFiles},
        snapshot::{SnapshotFile, SnapshotHeader},
        test_support::*,
        Review, ReviewComment, ReviewCommentOrigin, ReviewRunKind, ReviewRunOutcome,
        ReviewViewedFile,
    },
};
use std::path::Path;

/// A saved review whose one comment is on `line` of `path`.
fn reviewed_with_comment(path: &str, line: u32) -> (tempfile::TempDir, RepoSession, Review) {
    let (repo, session, review, run) = prepared();
    let answer = ANSWER.replace("b.txt", path).replace(
        "\"line_start\":1,\"line_end\":1",
        &format!("\"line_start\":{line},\"line_end\":{line}"),
    );
    finish(&session, &review, &run, done(RunState::Succeeded, &answer));
    (repo, session, review)
}

fn review_again(session: &RepoSession, review: &Review) {
    let run = session.prepare_review_run(&review.id, options()).unwrap();
    let answer =
        r#"{"summary":"s","intent":null,"suggested_verdict":null,"findings":[],"prior":[]}"#;
    finish(session, review, &run, done(RunState::Succeeded, answer));
}

/// Commits `text` as `path` on `topic`, and returns to `main`.
fn commit_on_topic(root: &Path, path: &str, text: &str) {
    git(root, &["switch", "-q", "topic"]);
    fs::write(root.join(path), text).unwrap();
    git(root, &["add", "-f", path]);
    git(root, &["commit", "-qm", "change"]);
    git(root, &["switch", "-q", "main"]);
}

fn file<'a>(view: &'a ReviewView, path: &str) -> &'a ReviewViewFile {
    view.files.iter().find(|f| f.path == path).unwrap()
}

fn mark(session: &RepoSession, review: &Review, path: &str) {
    let view = session.review_view(&review.id).unwrap();
    let mark = ReviewViewedFile {
        path: path.into(),
        diff_hash: file(&view, path).diff_hash.clone(),
    };
    session
        .review_store()
        .set_viewed(&review.id, mark, true)
        .unwrap();
}

fn viewed(session: &RepoSession, review: &Review, path: &str) -> bool {
    file(&session.review_view(&review.id).unwrap(), path).viewed
}

#[test]
fn the_view_groups_the_saved_diff_by_file_and_places_comments() {
    let (_repo, session, review) = reviewed_with_comment("b.txt", 1);
    let view = session.review_view(&review.id).unwrap();
    assert_eq!(view.head_oid, review.head_oid);
    assert_eq!(view.branch, ReviewBranchState::Current);
    let b = file(&view, "b.txt");
    assert!(b.stored && !b.viewed && b.rows.iter().any(|r| r.text == "+bravo"));
    assert_eq!((b.open_comments, b.total_comments), (1, 1));
    let placed = &view.comments[0];
    assert_eq!(b.rows[placed.row_index.unwrap() as usize].text, "+bravo");
    assert!(!placed.outdated);
    let secret = file(&view, ".env");
    assert!(!secret.stored && secret.rows.is_empty());
}

#[test]
fn files_follow_the_reading_order_and_keep_their_reasons() {
    let listed = |path: &str, stored: bool| SnapshotFile {
        path: path.into(),
        not_stored_reason: (!stored).then(|| "lockfile".to_owned()),
        additions: 1,
        deletions: 0,
        stored,
        patch_bytes: 0,
    };
    let header = SnapshotHeader {
        schema_version: 1,
        head_oid: "head".into(),
        base_oid: "base".into(),
        merge_base_oid: "base".into(),
        files: vec![
            listed("a.txt", true),
            listed("auth/login.rs", true),
            listed("z.lock", false),
        ],
    };
    let patch: String = ["a.txt", "auth/login.rs"]
        .map(|path| {
            format!("diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -0,0 +1 @@\n+x\n")
        })
        .concat();
    let files = files_of(&header, &patch).unwrap();
    let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths[0], "auth/login.rs");
    assert!(!files[0].focus_reasons.is_empty());
    let mut each = paths.clone();
    each.sort_unstable();
    assert_eq!(each, ["a.txt", "auth/login.rs", "z.lock"]);
    assert_eq!(
        file_in(&files, "z.lock").not_stored_reason.as_deref(),
        Some("lockfile")
    );
}

fn file_in<'a>(files: &'a [ReviewViewFile], path: &str) -> &'a ReviewViewFile {
    files.iter().find(|f| f.path == path).unwrap()
}

#[test]
fn a_review_that_has_not_run_shows_its_first_diff() {
    let (_repo, session, review) = reviewed_fixture();
    let view = session.review_view(&review.id).unwrap();
    assert_eq!(view.head_oid, review.head_oid);
    assert!(file(&view, "b.txt").stored && view.comments.is_empty());
}

#[test]
fn a_viewed_file_stays_viewed_until_its_diff_changes() {
    let (repo, session, review) = reviewed_with_comment("b.txt", 1);
    commit_on_topic(repo.path(), "c.txt", "charlie\n");
    review_again(&session, &review);
    mark(&session, &review, "b.txt");
    mark(&session, &review, "c.txt");
    assert!(viewed(&session, &review, "b.txt"));
    commit_on_topic(repo.path(), "c.txt", "charlie two\n");
    review_again(&session, &review);
    assert!(viewed(&session, &review, "b.txt"), "unchanged");
    assert!(!viewed(&session, &review, "c.txt"), "changed");
}

#[test]
fn a_file_without_a_patch_is_not_viewed_after_the_next_review() {
    let (repo, session, review) = reviewed_with_comment("b.txt", 1);
    mark(&session, &review, "big.txt");
    assert!(viewed(&session, &review, "big.txt"));
    commit_on_topic(repo.path(), "c.txt", "charlie\n");
    review_again(&session, &review);
    assert!(!viewed(&session, &review, "big.txt"));
}

#[test]
fn a_long_diff_keeps_every_files_rows() {
    let (repo, session) = fixture();
    commit_on_topic(repo.path(), "one.txt", &"x\n".repeat(15_000));
    commit_on_topic(
        repo.path(),
        "two.txt",
        &format!("{}last\n", "y\n".repeat(15_000)),
    );
    let review = session
        .create_review(topic(), main_ref(), settings())
        .unwrap();
    let run = session.prepare_review_run(&review.id, options()).unwrap();
    let answer = ANSWER.replace("b.txt", "two.txt").replace(
        "\"line_start\":1,\"line_end\":1",
        "\"line_start\":15001,\"line_end\":15001",
    );
    finish(&session, &review, &run, done(RunState::Succeeded, &answer));
    let view = session.review_view(&review.id).unwrap();
    assert_eq!(
        file(&view, "one.txt").rows.last().unwrap().new_line,
        Some(15_000)
    );
    let two = file(&view, "two.txt");
    let row = view.comments[0].row_index.unwrap() as usize;
    assert_eq!(two.rows[row].text, "+last");
}

#[test]
fn a_moved_and_a_deleted_branch_are_reported() {
    let (repo, session, review) = reviewed_with_comment("b.txt", 1);
    commit_on_topic(repo.path(), "c.txt", "charlie\n");
    let view = session.review_view(&review.id).unwrap();
    assert_eq!(view.branch, ReviewBranchState::Moved);
    assert_eq!(view.head_oid, review.head_oid, "still the reviewed diff");
    assert!(view.files.iter().all(|f| f.path != "c.txt"));
    git(repo.path(), &["branch", "-qD", "topic"]);
    assert_eq!(
        session.review_view(&review.id).unwrap().branch,
        ReviewBranchState::Missing
    );
}

#[test]
fn a_comment_with_no_place_is_outdated_and_one_off_the_diff_is_not() {
    let (_repo, session, review) = reviewed_with_comment("b.txt", 1);
    let store = session.review_store();
    let first = store.read_review(&review.id).unwrap().comments[0].clone();
    let mine = |commit: &str, line: u32| ReviewComment {
        run_id: None,
        origin: ReviewCommentOrigin::Human,
        commit_oid: commit.to_owned(),
        line_start: line,
        line_end: line,
        ..first.clone()
    };
    let old = store
        .add_comment(&review.id, mine(&"9".repeat(40), 1))
        .unwrap();
    let off = store
        .add_comment(&review.id, mine(&review.head_oid, 40))
        .unwrap();
    let view = session.review_view(&review.id).unwrap();
    let of = |id: &str| view.comments.iter().find(|c| c.comment_id == id).unwrap();
    assert!(of(&old.id).outdated && of(&old.id).row_index.is_none());
    assert!(!of(&off.id).outdated && of(&off.id).row_index.is_none());
    assert_eq!(of(&off.id).line_start, 40);
}

// ----- changes since the last review -----

fn unavailable(session: &RepoSession, review: &Review) -> String {
    match session.review_changes_since_last(&review.id).unwrap() {
        ReviewChanges::Unavailable { reason } => reason,
        other => panic!("{other:?}"),
    }
}

fn changed(session: &RepoSession, review: &Review) -> (String, String, Vec<ReviewViewFile>) {
    match session.review_changes_since_last(&review.id).unwrap() {
        ReviewChanges::Changed {
            from_oid,
            to_oid,
            files,
        } => (from_oid, to_oid, files),
        other => panic!("{other:?}"),
    }
}

#[test]
fn changes_since_the_last_review_show_only_the_new_commits() {
    let (repo, session, review) = reviewed_with_comment("b.txt", 1);
    assert!(
        changed(&session, &review).2.is_empty(),
        "no new commits yet"
    );
    commit_on_topic(repo.path(), "c.txt", "charlie\n");
    let (from, to, files) = changed(&session, &review);
    assert_eq!(from, review.head_oid);
    assert_eq!(to, git(repo.path(), &["rev-parse", "topic"]));
    let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["c.txt"]);
    assert!(files[0].rows.iter().any(|r| r.text == "+charlie"));
    assert_eq!((files[0].viewed, files[0].total_comments), (false, 0));
}

#[test]
fn each_reason_changes_cannot_be_shown() {
    let (_repo, session, review) = reviewed_fixture();
    assert_eq!(
        unavailable(&session, &review),
        "There is no finished review yet."
    );

    let (repo, session, review) = reviewed_with_comment("b.txt", 1);
    git(repo.path(), &["switch", "-q", "topic"]);
    git(repo.path(), &["commit", "-q", "--amend", "-m", "rewritten"]);
    git(repo.path(), &["switch", "-q", "main"]);
    assert_eq!(
        unavailable(&session, &review),
        "The branch was rewritten since the last review."
    );
    git(repo.path(), &["branch", "-qD", "topic"]);
    assert_eq!(
        unavailable(&session, &review),
        "The branch no longer exists."
    );

    // A reviewed commit that is not in the repository.
    let (_repo, session, review) = reviewed_fixture();
    let store = session.review_store();
    let mut run = store
        .record_run(
            &review.id,
            new_run(
                ReviewRunKind::Review,
                (&"1".repeat(40), &review.base_oid, &review.merge_base_oid),
                "e".repeat(32),
            ),
        )
        .unwrap();
    run.state = ReviewRunOutcome::Succeeded;
    store
        .apply_review_result(
            &review.id,
            run,
            parse_review_result("{}", &ReviewedFiles::default(), false, &[]),
            &[],
        )
        .unwrap();
    assert_eq!(
        unavailable(&session, &review),
        "The last reviewed commit is no longer in the repository."
    );
}

#[test]
fn a_secret_added_since_is_not_shown() {
    let (repo, session, review) = reviewed_with_comment("b.txt", 1);
    commit_on_topic(repo.path(), "id_rsa", "PRIVATE-MATERIAL\n");
    let (_, _, files) = changed(&session, &review);
    let key = files.iter().find(|f| f.path == "id_rsa").unwrap();
    assert!(!key.stored && key.rows.is_empty());
    assert!(!format!("{files:?}").contains("PRIVATE-MATERIAL"));
}

// ----- why a file's changes are not shown -----

#[test]
fn each_file_without_its_changes_says_why() {
    let (repo, session) = fixture();
    commit_on_topic(repo.path(), "Cargo.lock", "locked\n");
    commit_on_topic(repo.path(), "logo.bin", "\0\0binary\0");
    commit_on_topic(
        repo.path(),
        ".gitattributes",
        "made.txt linguist-generated\n",
    );
    commit_on_topic(repo.path(), "made.txt", "by a tool\n");
    let review = session
        .create_review(topic(), main_ref(), settings())
        .unwrap();
    let view = session.review_view(&review.id).unwrap();
    let why = |path: &str| file(&view, path).not_stored_reason.as_deref();
    assert_eq!(why(".env"), Some("looks like a secret"));
    assert_eq!(why("Cargo.lock"), Some("lockfile"));
    assert_eq!(why("logo.bin"), Some("binary file"));
    assert_eq!(why("big.txt"), Some("over the size limit"));
    assert_eq!(why("b.txt"), None);
    // Reading attributes of a commit needs git 2.40, as in the agent's own context.
    assert!(matches!(
        why("made.txt"),
        Some("marked as generated") | None
    ));
}

#[test]
fn a_file_that_became_a_link_shows_both_halves_of_the_change() {
    let (repo, session) = fixture();
    commit_on_topic(repo.path(), "swap.txt", "was a file\n");
    git(repo.path(), &["branch", "-q", "old-base", "topic"]);
    git(repo.path(), &["switch", "-q", "topic"]);
    fs::remove_file(repo.path().join("swap.txt")).unwrap();
    std::os::unix::fs::symlink("a.txt", repo.path().join("swap.txt")).unwrap();
    git(repo.path(), &["add", "-A", "swap.txt"]);
    git(repo.path(), &["commit", "-qm", "link"]);
    git(repo.path(), &["switch", "-q", "main"]);
    let review = session
        .create_review(topic(), local("old-base"), settings())
        .unwrap();
    let view = session.review_view(&review.id).unwrap();
    let swap = file(&view, "swap.txt");
    let texts: Vec<&str> = swap.rows.iter().map(|r| r.text.as_str()).collect();
    assert!(
        texts.contains(&"-was a file") && texts.contains(&"+a.txt"),
        "{texts:?}"
    );
    let (header, patch) = session
        .review_store()
        .read_snapshot(&review.id, &view.merge_base_oid, &view.head_oid)
        .unwrap();
    assert_eq!(header.files[0].patch_bytes, patch.len() as u64);
    // The mark covers the deleted half too.
    let changed = patch.replace("-was a file", "-was another");
    let again = files_of(&header, &changed).unwrap();
    assert_ne!(again[0].diff_hash, swap.diff_hash);
}
