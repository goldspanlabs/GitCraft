//! Integration tests for M4 Zero-MCP review loop:
//! `prepare_review_terminal_payload` (inline vs `open-comments.md`), `add_working_tree_comment`,
//! and Git-native `touched_review_comment_ids`.

use std::{fs, path::Path, process::Command};

use gitcraft_core::{
    NewReviewComment, RepoSession, ReviewAgent, ReviewDepth, ReviewFocusToggles, ReviewRefChoice,
    ReviewRefKind, ReviewSettings,
};

fn run_git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "GitCraft Tester")
        .env("GIT_AUTHOR_EMAIL", "tester@gitcraft.local")
        .env("GIT_COMMITTER_NAME", "GitCraft Tester")
        .env("GIT_COMMITTER_EMAIL", "tester@gitcraft.local")
        .output()
        .expect("failed to invoke git");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn default_settings() -> ReviewSettings {
    ReviewSettings {
        agent: ReviewAgent {
            adapter: "claude-code".into(),
            profile_id: None,
            model: None,
            effort: None,
            depth: ReviewDepth::Standard,
        },
        focus: ReviewFocusToggles {
            security: false,
            tests: false,
            api: false,
            scope: false,
        },
        context_text: String::new(),
    }
}

#[test]
fn terminal_payload_switches_inline_to_file_and_detects_modified_since_comment() {
    let dir = tempfile::tempdir().unwrap();
    run_git(dir.path(), &["init", "-b", "main"]);
    run_git(dir.path(), &["config", "user.name", "GitCraft Tester"]);
    run_git(
        dir.path(),
        &["config", "user.email", "tester@gitcraft.local"],
    );
    fs::write(dir.path().join("app.rs"), "fn main() {}\n").unwrap();
    fs::write(dir.path().join("util.rs"), "pub fn ok() {}\n").unwrap();
    run_git(dir.path(), &["add", "."]);
    run_git(dir.path(), &["commit", "-m", "initial"]);

    run_git(dir.path(), &["checkout", "-b", "feat/review-loop"]);
    fs::write(
        dir.path().join("app.rs"),
        "fn main() {\n    println!(\"v1\");\n}\n",
    )
    .unwrap();
    run_git(dir.path(), &["add", "app.rs"]);
    run_git(dir.path(), &["commit", "-m", "feat change"]);

    let session = RepoSession::open(dir.path()).unwrap();
    let review = session
        .create_review(
            ReviewRefChoice {
                name: "feat/review-loop".into(),
                kind: ReviewRefKind::Local,
            },
            ReviewRefChoice {
                name: "main".into(),
                kind: ReviewRefKind::Local,
            },
            default_settings(),
        )
        .unwrap();

    // No open comments yet -> prepare_review_terminal_payload returns an error.
    assert!(session
        .prepare_review_terminal_payload(&review.id, None)
        .is_err());

    // Add 1 short working-tree comment -> pasted inline (written_file_path == None).
    let c1 = session
        .add_working_tree_comment(
            &review.id,
            NewReviewComment {
                path: "app.rs".into(),
                line_start: 2,
                line_end: 2,
                body: "Avoid println in production.".into(),
            },
        )
        .unwrap();
    let inline = session
        .prepare_review_terminal_payload(&review.id, None)
        .unwrap();
    assert_eq!(inline.comment_count, 1);
    assert!(inline.written_file_path.is_none());
    assert!(inline.paste_text.contains("Avoid println in production."));
    assert!(!inline.paste_text.ends_with('\n'));

    // Before editing app.rs, touched_review_comment_ids is empty.
    assert!(session
        .touched_review_comment_ids(&review.id)
        .unwrap()
        .is_empty());

    // Edit app.rs in the working tree -> Git-native touch detection flags c1!
    fs::write(
        dir.path().join("app.rs"),
        "fn main() {\n    log_info(\"v2\");\n}\n",
    )
    .unwrap();
    assert_eq!(
        session.touched_review_comment_ids(&review.id).unwrap(),
        vec![c1.id.clone()]
    );

    // Add 2 more comments (total 3 > inline threshold of 2) -> writes open-comments.md.
    session
        .add_working_tree_comment(
            &review.id,
            NewReviewComment {
                path: "util.rs".into(),
                line_start: 1,
                line_end: 1,
                body: "Add doc comment.".into(),
            },
        )
        .unwrap();
    session
        .add_working_tree_comment(
            &review.id,
            NewReviewComment {
                path: "app.rs".into(),
                line_start: 1,
                line_end: 1,
                body: "Handle errors explicitly.".into(),
            },
        )
        .unwrap();

    let file_payload = session
        .prepare_review_terminal_payload(&review.id, None)
        .unwrap();
    assert_eq!(file_payload.comment_count, 3);
    let written = file_payload.written_file_path.unwrap();
    assert!(written.ends_with(&format!("reviews/{}/open-comments.md", review.id)));
    assert!(file_payload.paste_text.contains(&written));
    assert!(!file_payload.paste_text.contains('\n'));
    let contents = fs::read_to_string(&written).unwrap();
    assert!(contents.contains("Avoid println in production."));
    assert!(contents.contains("Add doc comment."));

    // Working-tree comment on an already-dirty tracked file and on an untracked file:
    // must NOT immediately false-positive, and MUST trigger after subsequent edit.
    fs::write(dir.path().join("untracked.rs"), "pub fn draft() {}\n").unwrap();
    let c_untracked = session
        .add_working_tree_comment(
            &review.id,
            NewReviewComment {
                path: "untracked.rs".into(),
                line_start: 1,
                line_end: 1,
                body: "Rename draft.".into(),
            },
        )
        .unwrap();
    let touched_before = session.touched_review_comment_ids(&review.id).unwrap();
    assert!(!touched_before.contains(&c_untracked.id));

    fs::write(dir.path().join("untracked.rs"), "pub fn renamed() {}\n").unwrap();
    let touched_after = session.touched_review_comment_ids(&review.id).unwrap();
    assert!(touched_after.contains(&c_untracked.id));

    // Rejects traversal paths and invalid line ranges.
    assert!(session
        .add_working_tree_comment(
            &review.id,
            NewReviewComment {
                path: "../outside.rs".into(),
                line_start: 1,
                line_end: 1,
                body: "Bad path".into(),
            },
        )
        .is_err());
    assert!(session
        .add_working_tree_comment(
            &review.id,
            NewReviewComment {
                path: "app.rs".into(),
                line_start: 5,
                line_end: 2,
                body: "Bad range".into(),
            },
        )
        .is_err());
}
