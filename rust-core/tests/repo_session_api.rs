//! Direct coverage of `RepoSession` methods that the existing integration
//! tests reach only indirectly (or not at all): unstaging, working-tree diffs,
//! syntax highlighting, and the error paths of mutating operations.

mod common;

use std::{fs, path::Path, process::Command};

use common::{init_repo, init_repo_with_commit, open, rev, run_git, write};
use gitcraft_core::{GitCraftError, MergeType, PullStrategy};

// ---------------------------------------------------------------- staging ---

#[test]
fn stage_and_unstage_single_file_roundtrip() {
    let dir = init_repo_with_commit();
    let session = open(dir.path());

    write(dir.path(), "a.txt", "alpha changed\n");
    session.stage("a.txt".into()).unwrap();

    let status = session.status().unwrap();
    assert!(status
        .staged_files
        .iter()
        .any(|f| f.path == "a.txt" && f.staged));
    assert!(status.unstaged_files.is_empty());

    session.unstage("a.txt".into()).unwrap();

    let status = session.status().unwrap();
    assert!(status.staged_files.is_empty());
    assert!(status
        .unstaged_files
        .iter()
        .any(|f| f.path == "a.txt" && !f.staged));
}

#[test]
fn stage_nonexistent_path_is_an_error() {
    let dir = init_repo_with_commit();
    let session = open(dir.path());
    assert!(session.stage("does-not-exist.txt".into()).is_err());
}

#[test]
fn stage_all_and_unstage_all() {
    let dir = init_repo_with_commit();
    let session = open(dir.path());

    write(dir.path(), "a.txt", "alpha changed\n");
    write(dir.path(), "b.txt", "bravo changed\n");
    write(dir.path(), "new.txt", "fresh\n");

    session.stage_all().unwrap();
    let status = session.status().unwrap();
    assert_eq!(status.staged_files.len(), 3);
    assert!(status.unstaged_files.is_empty());

    session.unstage_all().unwrap();
    let status = session.status().unwrap();
    assert!(status.staged_files.is_empty());
    // Modified tracked files are unstaged; the new file stays untracked.
    assert!(status.unstaged_files.iter().any(|f| f.path == "a.txt"));
    assert!(status
        .unstaged_files
        .iter()
        .any(|f| f.path == "new.txt" && f.status == "?"));
}

#[test]
fn unstage_works_in_repo_without_any_commits() {
    // `git reset HEAD` has no HEAD to reset to here, so unstage must fall back
    // to `git rm --cached`.
    let dir = init_repo();
    write(dir.path(), "first.txt", "hello\n");
    run_git(dir.path(), &["add", "first.txt"]);

    let session = open(dir.path());
    session.unstage("first.txt".into()).unwrap();

    let status = session.status().unwrap();
    assert!(status.staged_files.is_empty());
    assert!(
        dir.path().join("first.txt").exists(),
        "unstage must not delete the file"
    );
}

#[test]
fn unstage_all_works_in_repo_without_any_commits() {
    let dir = init_repo();
    write(dir.path(), "one.txt", "1\n");
    write(dir.path(), "two.txt", "2\n");
    run_git(dir.path(), &["add", "-A"]);

    let session = open(dir.path());
    session.unstage_all().unwrap();

    let status = session.status().unwrap();
    assert!(status.staged_files.is_empty());
    assert!(dir.path().join("one.txt").exists());
    assert!(dir.path().join("two.txt").exists());
}

// ------------------------------------------------------------------ diffs ---

#[test]
fn working_diff_reports_unstaged_then_staged_changes() {
    let dir = init_repo_with_commit();
    let session = open(dir.path());

    write(dir.path(), "a.txt", "alpha\nadded line\n");

    let unstaged = session
        .get_working_diff(Some("a.txt".into()), false)
        .unwrap();
    assert!(
        unstaged
            .iter()
            .any(|r| r.kind == "addition" && r.text == "+added line"),
        "unstaged diff missing addition: {unstaged:?}"
    );

    // The unstaged-only `diff()` should report the same change.
    let all_unstaged = session.diff().unwrap();
    assert!(all_unstaged
        .iter()
        .any(|r| r.kind == "addition" && r.text == "+added line"));

    session.stage("a.txt".into()).unwrap();

    assert!(session
        .get_working_diff(Some("a.txt".into()), false)
        .unwrap()
        .is_empty());
    let staged = session
        .get_working_diff(Some("a.txt".into()), true)
        .unwrap();
    assert!(staged
        .iter()
        .any(|r| r.kind == "addition" && r.text == "+added line"));
    assert!(session.diff().unwrap().is_empty());
}

#[test]
fn working_diff_for_untracked_file_is_synthetic_hunk() {
    let dir = init_repo_with_commit();
    let session = open(dir.path());

    write(dir.path(), "notes.txt", "one\ntwo\nthree\n");

    let rows = session
        .get_working_diff(Some("notes.txt".into()), false)
        .unwrap();
    assert_eq!(rows.first().map(|r| r.kind.as_str()), Some("hunk"));
    assert!(
        rows[0].text.contains("(untracked)"),
        "got: {}",
        rows[0].text
    );
    assert_eq!(rows.iter().filter(|r| r.kind == "addition").count(), 3);
}

#[test]
fn commit_diff_can_be_filtered_to_one_path() {
    let dir = init_repo_with_commit();
    write(dir.path(), "a.txt", "alpha\nmore\n");
    write(dir.path(), "b.txt", "bravo\nmore\n");
    run_git(dir.path(), &["add", "-A"]);
    run_git(dir.path(), &["commit", "-m", "touch both"]);
    let oid = run_git(dir.path(), &["rev-parse", "HEAD"])
        .trim()
        .to_owned();

    let session = open(dir.path());

    let all = session.get_commit_diff(oid.clone(), None).unwrap();
    assert_eq!(all.iter().filter(|r| r.text == "+more").count(), 2);

    let only_a = session.get_commit_diff(oid, Some("a.txt".into())).unwrap();
    assert_eq!(only_a.iter().filter(|r| r.text == "+more").count(), 1);
    assert!(only_a.iter().all(|r| !r.text.contains("bravo")));
}

// -------------------------------------------------------------- highlight ---

#[test]
fn highlight_colors_known_extension_and_covers_whole_text() {
    let dir = init_repo();
    let session = open(dir.path());

    let text = "fn main() {\n    println!(\"hi\");\n}\n";
    let spans = session.highlight(text, "rs");

    assert!(!spans.is_empty());
    assert!(spans.iter().all(|s| s.foreground <= 0xFF_FFFF));

    // Tokens should tile the entire input in UTF-16 code units.
    let covered: u32 = spans.iter().map(|s| s.len_utf16).sum();
    assert_eq!(covered, text.encode_utf16().count() as u32);
}

#[test]
fn highlight_unknown_extension_falls_back_to_plain_text() {
    let dir = init_repo();
    let session = open(dir.path());

    let text = "just some words\n";
    let spans = session.highlight(text, "no-such-ext");

    let covered: u32 = spans.iter().map(|s| s.len_utf16).sum();
    assert_eq!(covered, text.encode_utf16().count() as u32);
}

#[test]
fn highlight_offsets_account_for_surrogate_pairs_on_earlier_lines() {
    let dir = init_repo();
    let session = open(dir.path());

    // The emoji is two UTF-16 units and the newline is one, so the second
    // line must start at offset 3.
    let text = "\u{1F600}\nfn x() {}\n";
    let spans = session.highlight(text, "rs");

    let second_line_start = spans
        .iter()
        .map(|s| s.start_utf16)
        .filter(|&start| start >= 3)
        .min()
        .expect("expected spans on the second line");
    assert_eq!(second_line_start, 3);
}

// --------------------------------------------------------------- branches ---

#[test]
fn create_branch_without_checkout_keeps_head() {
    let dir = init_repo_with_commit();
    let session = open(dir.path());

    session
        .create_branch("feature".into(), None, false)
        .unwrap();

    let branches = session.list_branches().unwrap();
    let feature = branches
        .iter()
        .find(|b| b.name == "feature")
        .expect("feature branch");
    assert!(!feature.is_head);
    assert!(branches.iter().any(|b| b.name == "main" && b.is_head));
}

#[test]
fn create_branch_with_checkout_and_start_point() {
    let dir = init_repo_with_commit();
    write(dir.path(), "a.txt", "second\n");
    run_git(dir.path(), &["commit", "-am", "second"]);
    let first = run_git(dir.path(), &["rev-parse", "HEAD~1"])
        .trim()
        .to_owned();

    let session = open(dir.path());
    session
        .create_branch("hotfix".into(), Some(first.clone()), true)
        .unwrap();

    let branches = session.list_branches().unwrap();
    let hotfix = branches
        .iter()
        .find(|b| b.name == "hotfix")
        .expect("hotfix branch");
    assert!(hotfix.is_head);
    assert_eq!(hotfix.target_oid_hex, first);
}

#[test]
fn create_branch_rejects_invalid_name() {
    let dir = init_repo_with_commit();
    let session = open(dir.path());
    assert!(session
        .create_branch("bad..name".into(), None, false)
        .is_err());
}

#[test]
fn checkout_unknown_branch_is_an_error_and_leaves_head_alone() {
    let dir = init_repo_with_commit();
    let session = open(dir.path());

    assert!(session.checkout_branch("nope".into()).is_err());
    assert_eq!(session.status().unwrap().branch, "main");
}

#[test]
fn delete_branch_refuses_unmerged_work_unless_forced() {
    let dir = init_repo_with_commit();
    run_git(dir.path(), &["checkout", "-b", "wip"]);
    write(dir.path(), "wip.txt", "work in progress\n");
    run_git(dir.path(), &["add", "-A"]);
    run_git(dir.path(), &["commit", "-m", "wip"]);
    run_git(dir.path(), &["checkout", "main"]);

    let session = open(dir.path());

    assert!(session.delete_branch("wip".into(), false).is_err());
    assert!(session
        .list_branches()
        .unwrap()
        .iter()
        .any(|b| b.name == "wip"));

    session.delete_branch("wip".into(), true).unwrap();
    assert!(!session
        .list_branches()
        .unwrap()
        .iter()
        .any(|b| b.name == "wip"));
}

#[test]
fn delete_current_branch_is_an_error() {
    let dir = init_repo_with_commit();
    let session = open(dir.path());
    assert!(session.delete_branch("main".into(), true).is_err());
}

#[test]
fn list_branches_marks_default_remote_branches() {
    let dir = init_repo_with_commit();
    let head_oid = run_git(dir.path(), &["rev-parse", "HEAD"]);
    let head_oid = head_oid.trim();

    run_git(
        dir.path(),
        &["update-ref", "refs/remotes/origin/main", head_oid],
    );
    run_git(
        dir.path(),
        &["update-ref", "refs/remotes/origin/feature", head_oid],
    );
    run_git(
        dir.path(),
        &["update-ref", "refs/remotes/upstream/develop", head_oid],
    );
    run_git(
        dir.path(),
        &[
            "symbolic-ref",
            "refs/remotes/upstream/HEAD",
            "refs/remotes/upstream/develop",
        ],
    );

    let session = open(dir.path());
    let branches = session.list_branches().unwrap();

    let is_default = |name: &str| {
        branches
            .iter()
            .find(|b| b.is_remote && b.name == name)
            .unwrap_or_else(|| panic!("missing remote branch {name}"))
            .is_default
    };

    assert!(is_default("origin/main"));
    assert!(!is_default("origin/feature"));
    assert!(is_default("upstream/develop"));
}

// ---------------------------------------------------------------- commits ---

#[test]
fn commit_with_nothing_staged_is_an_error() {
    let dir = init_repo_with_commit();
    let session = open(dir.path());
    assert!(session.commit("empty".into()).is_err());
}

#[test]
fn commit_records_staged_changes_with_message() {
    let dir = init_repo_with_commit();
    let session = open(dir.path());

    write(dir.path(), "a.txt", "alpha v2\n");
    session.stage("a.txt".into()).unwrap();
    session.commit("update alpha".into()).unwrap();

    assert!(session.status().unwrap().is_clean);
    let rows = session.get_commit_graph(0, 10, None).unwrap();
    assert_eq!(rows[0].summary, "update alpha");
}

#[test]
fn commit_skip_hooks_bypasses_a_failing_pre_commit_hook() {
    use std::os::unix::fs::PermissionsExt;

    let dir = init_repo_with_commit();
    let session = open(dir.path());
    let hook = dir.path().join(".git/hooks/pre-commit");
    fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();

    write(dir.path(), "a.txt", "alpha v2\n");
    session.stage("a.txt".into()).unwrap();
    assert!(session
        .commit_with_options("blocked".into(), false, false)
        .is_err());
    session
        .commit_with_options("skipped".into(), true, false)
        .unwrap();

    let rows = session.get_commit_graph(0, 10, None).unwrap();
    assert_eq!(rows[0].summary, "skipped");
}

#[test]
fn commit_amend_rewrites_head_without_adding_a_commit() {
    let dir = init_repo_with_commit();
    let session = open(dir.path());
    write(dir.path(), "a.txt", "alpha v2\n");
    session.stage("a.txt".into()).unwrap();
    session.commit("update alpha".into()).unwrap();
    let before = session.get_commit_graph(0, 10, None).unwrap().len();

    assert_eq!(session.head_commit_message().unwrap(), "update alpha");
    session
        .commit_with_options("update alpha, reworded".into(), false, true)
        .unwrap();

    let rows = session.get_commit_graph(0, 10, None).unwrap();
    assert_eq!(rows.len(), before);
    assert_eq!(rows[0].summary, "update alpha, reworded");
}

#[test]
fn commit_detail_for_unknown_oid_is_an_error() {
    let dir = init_repo_with_commit();
    let session = open(dir.path());
    assert!(session
        .get_commit_detail("0000000000000000000000000000000000000001".into())
        .is_err());
}

#[test]
fn head_is_pushed_tracks_whether_head_reached_a_remote() {
    let (dir, _origin) = repo_with_bare_origin();
    let session = open(dir.path());
    // Nothing has been pushed yet.
    assert!(!session.head_is_pushed().unwrap());

    session.push().unwrap();
    assert!(session.head_is_pushed().unwrap());

    write(dir.path(), "c.txt", "charlie\n");
    run_git(dir.path(), &["add", "-A"]);
    run_git(dir.path(), &["commit", "-m", "local only"]);
    assert!(!session.head_is_pushed().unwrap());
}

// --------------------------------------------------------------- discard ---

#[test]
fn discard_file_restores_tracked_and_removes_untracked() {
    let dir = init_repo_with_commit();
    let session = open(dir.path());

    write(dir.path(), "a.txt", "scribbled over\n");
    write(dir.path(), "scratch.txt", "throwaway\n");

    session.discard_file("a.txt".into()).unwrap();
    session.discard_file("scratch.txt".into()).unwrap();

    assert_eq!(
        fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "alpha\n"
    );
    assert!(!dir.path().join("scratch.txt").exists());
    assert!(session.status().unwrap().is_clean);
}

// ------------------------------------------------------------------ tags ---

#[test]
fn create_tag_rejects_blank_name() {
    let dir = init_repo_with_commit();
    let session = open(dir.path());
    assert!(session.create_tag("   ".into(), None, None, false).is_err());
    assert!(session.list_tags().unwrap().is_empty());
}

#[test]
fn annotated_tag_with_target_and_message() {
    let dir = init_repo_with_commit();
    write(dir.path(), "a.txt", "alpha v2\n");
    run_git(dir.path(), &["commit", "-am", "second"]);
    let first = run_git(dir.path(), &["rev-parse", "HEAD~1"])
        .trim()
        .to_owned();

    let session = open(dir.path());
    session
        .create_tag(
            "v1.0".into(),
            Some(first.clone()),
            Some("  release  ".into()),
            false,
        )
        .unwrap();

    let tags = session.list_tags().unwrap();
    let v1 = tags.iter().find(|t| t.name == "v1.0").expect("tag v1.0");
    assert_eq!(v1.target_oid_hex, first);
}

#[test]
fn delete_unknown_tag_is_an_error() {
    let dir = init_repo_with_commit();
    let session = open(dir.path());
    assert!(session.delete_tag("ghost".into(), false).is_err());
}

#[test]
fn push_without_any_remote_is_an_error() {
    let dir = init_repo_with_commit();
    let session = open(dir.path());
    assert!(session.push().is_err());
    assert!(session.push_tag("v9".into()).is_err());
}

// ---------------------------------------------------------------- stashes ---

#[test]
fn stash_push_with_message_and_untracked_files() {
    let dir = init_repo_with_commit();
    let session = open(dir.path());

    write(dir.path(), "a.txt", "alpha stashed\n");
    write(dir.path(), "loose.txt", "untracked\n");

    session
        .stash_push(Some("  my work  ".into()), true)
        .unwrap();

    let stashes = session.list_stashes().unwrap();
    assert_eq!(stashes.len(), 1);
    assert_eq!(stashes[0].index, 0);
    assert!(
        stashes[0].message.contains("my work"),
        "message: {}",
        stashes[0].message
    );
    assert!(session.status().unwrap().is_clean);
    assert!(!dir.path().join("loose.txt").exists());
}

#[test]
fn stash_push_on_clean_tree_creates_no_stash() {
    let dir = init_repo_with_commit();
    let session = open(dir.path());

    // git exits successfully with "No local changes to save" here.
    session.stash_push(None, false).unwrap();
    assert!(session.list_stashes().unwrap().is_empty());
}

#[test]
fn stash_apply_and_drop_with_invalid_index_are_errors() {
    let dir = init_repo_with_commit();
    let session = open(dir.path());

    assert!(session.stash_apply(0).is_err());
    assert!(session.stash_pop(0).is_err());
    assert!(session.stash_drop(3).is_err());
}

#[test]
fn stash_apply_keeps_entry_until_it_is_dropped() {
    let dir = init_repo_with_commit();
    let session = open(dir.path());

    write(dir.path(), "a.txt", "alpha stashed\n");
    session.stash_push(None, false).unwrap();

    session.stash_apply(0).unwrap();
    assert_eq!(session.list_stashes().unwrap().len(), 1);
    assert_eq!(
        fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "alpha stashed\n"
    );

    session.stash_drop(0).unwrap();
    assert!(session.list_stashes().unwrap().is_empty());
}

// ----------------------------------------------------------------- status ---

#[test]
fn status_reports_branch_and_clean_tree() {
    let dir = init_repo_with_commit();
    let session = open(dir.path());

    let status = session.status().unwrap();
    assert_eq!(status.branch, "main");
    assert!(status.is_clean);
    assert!(status.files.is_empty());
    assert!(!status.is_merging);
    assert!(!status.has_conflicts);
}

#[test]
fn status_parses_renames_to_new_path() {
    let dir = init_repo_with_commit();
    run_git(dir.path(), &["mv", "a.txt", "renamed.txt"]);

    let session = open(dir.path());
    let status = session.status().unwrap();

    let rename = status
        .staged_files
        .iter()
        .find(|f| f.path == "renamed.txt")
        .expect("rename should use the destination path");
    assert_eq!(rename.status, "R");
    assert!(status.files.iter().all(|p| p != "a.txt"));
}

#[test]
fn status_lists_same_file_as_staged_and_unstaged() {
    let dir = init_repo_with_commit();
    write(dir.path(), "a.txt", "staged version\n");

    let session = open(dir.path());
    session.stage("a.txt".into()).unwrap();
    write(dir.path(), "a.txt", "staged version plus more\n");

    let status = session.status().unwrap();
    assert!(status.staged_files.iter().any(|f| f.path == "a.txt"));
    assert!(status.unstaged_files.iter().any(|f| f.path == "a.txt"));
    assert!(!status.is_clean);
}

#[test]
fn untracked_file_with_glob_characters_is_not_mistaken_for_tracked_file() {
    // `notes[1].txt` is a glob that matches the tracked `notes1.txt`. Paths
    // must be treated literally, or the untracked file loses its synthetic diff.
    let dir = init_repo();
    write(dir.path(), "notes1.txt", "tracked\n");
    run_git(dir.path(), &["add", "-A"]);
    run_git(dir.path(), &["commit", "-m", "initial"]);
    write(dir.path(), "notes[1].txt", "untracked\nsecond\n");

    let session = open(dir.path());
    let rows = session
        .get_working_diff(Some("notes[1].txt".into()), false)
        .unwrap();

    assert_eq!(rows.first().map(|r| r.kind.as_str()), Some("hunk"));
    assert!(
        rows[0].text.contains("(untracked)"),
        "got: {}",
        rows[0].text
    );
    assert_eq!(rows.iter().filter(|r| r.kind == "addition").count(), 2);
}

// ----------------------------------------------------------------- ignore ---

#[test]
fn ignore_path_writes_gitignore_and_hides_file() {
    let dir = init_repo_with_commit();
    let session = open(dir.path());
    write(dir.path(), "scratch.txt", "x\n");

    session.ignore_path("scratch.txt".into(), false).unwrap();
    // Idempotent: a second call must not duplicate the rule.
    session.ignore_path("scratch.txt".into(), false).unwrap();

    assert_eq!(
        fs::read_to_string(dir.path().join(".gitignore")).unwrap(),
        "/scratch.txt\n"
    );
    let status = session.status().unwrap();
    assert!(!status
        .unstaged_files
        .iter()
        .any(|f| f.path == "scratch.txt"));
}

#[test]
fn ignore_path_local_only_uses_info_exclude() {
    let dir = init_repo_with_commit();
    let session = open(dir.path());
    fs::create_dir(dir.path().join("gen")).unwrap();
    write(&dir.path().join("gen"), "out.swift", "x\n");

    session.ignore_path("gen/".into(), true).unwrap();

    assert!(!dir.path().join(".gitignore").exists());
    let exclude = fs::read_to_string(dir.path().join(".git/info/exclude")).unwrap();
    assert!(exclude.lines().any(|l| l == "/gen/"));
    assert!(session.status().unwrap().unstaged_files.is_empty());
}

#[test]
fn ignore_path_appends_after_missing_trailing_newline() {
    let dir = init_repo_with_commit();
    let session = open(dir.path());
    write(dir.path(), ".gitignore", "target");

    session.ignore_path("#weird*.txt".into(), false).unwrap();

    assert_eq!(
        fs::read_to_string(dir.path().join(".gitignore")).unwrap(),
        "target\n/\\#weird\\*.txt\n"
    );
}

// ------------------------------------------------------------------ fetch ---

#[test]
fn fetch_prunes_remote_branches_deleted_upstream() {
    let origin = init_repo_with_commit();
    run_git(origin.path(), &["branch", "feature"]);

    let clone_parent = tempfile::tempdir().unwrap();
    let clone_path = clone_parent.path().join("clone");
    run_git(
        clone_parent.path(),
        &[
            "clone",
            &origin.path().to_string_lossy(),
            &clone_path.to_string_lossy(),
        ],
    );
    let remote_refs = |dir: &Path| run_git(dir, &["branch", "-r"]);
    assert!(remote_refs(&clone_path).contains("origin/feature"));

    // Deleted on the "server" after the clone was made.
    run_git(origin.path(), &["branch", "-D", "feature"]);

    open(&clone_path).fetch(false).unwrap();

    assert!(!remote_refs(&clone_path).contains("origin/feature"));
}

// ---------------------------------------------------------------- remotes ---

#[test]
fn remote_management_roundtrip() {
    let dir = init_repo_with_commit();
    let session = open(dir.path());
    assert!(session.list_remotes().unwrap().is_empty());

    session
        .add_remote("origin".into(), "https://example.com/a.git".into())
        .unwrap();
    let remotes = session.list_remotes().unwrap();
    assert_eq!(remotes.len(), 1);
    assert_eq!(remotes[0].name, "origin");
    assert_eq!(remotes[0].fetch_url, "https://example.com/a.git");
    assert_eq!(remotes[0].push_url, "https://example.com/a.git");

    session
        .set_remote_url("origin".into(), "https://example.com/b.git".into())
        .unwrap();
    assert_eq!(
        session.list_remotes().unwrap()[0].fetch_url,
        "https://example.com/b.git"
    );

    session
        .rename_remote("origin".into(), "upstream".into())
        .unwrap();
    assert_eq!(session.list_remotes().unwrap()[0].name, "upstream");

    session.remove_remote("upstream".into()).unwrap();
    assert!(session.list_remotes().unwrap().is_empty());
}

#[test]
fn remote_management_rejects_bad_input() {
    let dir = init_repo_with_commit();
    let session = open(dir.path());
    assert!(session.add_remote("  ".into(), "x".into()).is_err());
    assert!(session.add_remote("--mirror".into(), "x".into()).is_err());
    assert!(session.add_remote("origin".into(), "-evil".into()).is_err());
    // Duplicate names are reported by git.
    session.add_remote("origin".into(), "u".into()).unwrap();
    assert!(session.add_remote("origin".into(), "u2".into()).is_err());
    assert!(session.remove_remote("nope".into()).is_err());
}

#[test]
fn test_remote_connection_succeeds_for_valid_repo_and_fails_for_missing_path() {
    let remote_dir = init_repo_with_commit();
    let local_dir = init_repo_with_commit();
    let session = open(local_dir.path());

    let valid_url = remote_dir.path().to_string_lossy().into_owned();
    assert!(session.test_remote_connection(valid_url).is_ok());

    let missing = local_dir.path().join("does-not-exist.git");
    assert!(session
        .test_remote_connection(missing.to_string_lossy().into_owned())
        .is_err());
    assert!(session
        .test_remote_connection("--upload-pack=evil".into())
        .is_err());
}

#[test]
fn fetch_remote_targets_only_the_named_remote() {
    let origin = init_repo_with_commit();
    let clone_parent = tempfile::tempdir().unwrap();
    let clone_path = clone_parent.path().join("clone");
    run_git(
        clone_parent.path(),
        &[
            "clone",
            &origin.path().to_string_lossy(),
            &clone_path.to_string_lossy(),
        ],
    );
    run_git(origin.path(), &["branch", "newbranch"]);
    open(&clone_path)
        .fetch_remote("origin".into(), false)
        .unwrap();
    assert!(run_git(&clone_path, &["branch", "-r"]).contains("origin/newbranch"));
}

#[test]
fn tags_are_listed_newest_created_first() {
    let dir = init_repo_with_commit();
    // A lightweight tag on the existing commit, then an annotated tag created later
    // whose name sorts *before* it alphabetically.
    run_git(dir.path(), &["tag", "zzz-light"]);
    let ok = Command::new("git")
        .args(["tag", "-a", "aaa-annotated", "-m", "later"])
        .current_dir(dir.path())
        .env("GIT_COMMITTER_NAME", "GitCraft Tester")
        .env("GIT_COMMITTER_EMAIL", "tester@gitcraft.local")
        .env("GIT_COMMITTER_DATE", "2099-01-01T00:00:00Z")
        .status()
        .unwrap()
        .success();
    assert!(ok);

    let tags = open(dir.path()).list_tags().unwrap();
    let names: Vec<_> = tags.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["aaa-annotated", "zzz-light"]);
    assert!(tags[0].created_timestamp > tags[1].created_timestamp);
}

#[test]
fn status_handles_non_ascii_and_special_filenames() {
    let dir = init_repo_with_commit();
    write(dir.path(), "café.txt", "x\n");
    write(dir.path(), "a b.txt", "x\n");
    write(dir.path(), "q\"uote.txt", "x\n");
    let session = open(dir.path());

    let status = session.status().unwrap();
    let mut paths: Vec<_> = status
        .unstaged_files
        .iter()
        .map(|f| f.path.as_str())
        .collect();
    paths.sort();
    assert_eq!(paths, ["a b.txt", "café.txt", "q\"uote.txt"]);

    // The reported path must round-trip through stage/unstage.
    session.stage("café.txt".into()).unwrap();
    let status = session.status().unwrap();
    assert_eq!(status.staged_files.len(), 1);
    assert_eq!(status.staged_files[0].path, "café.txt");
    session.unstage("café.txt".into()).unwrap();
    assert!(session.status().unwrap().staged_files.is_empty());
}

#[test]
fn status_reports_rename_with_new_path_only() {
    let dir = init_repo_with_commit();
    run_git(dir.path(), &["mv", "a.txt", "renamed é.txt"]);
    let status = open(dir.path()).status().unwrap();
    assert_eq!(status.staged_files.len(), 1);
    assert_eq!(status.staged_files[0].path, "renamed é.txt");
    assert_eq!(status.staged_files[0].status, "R");
    assert!(status.unstaged_files.is_empty());
}

#[test]
fn commit_detail_and_diff_handle_non_ascii_paths() {
    let dir = init_repo_with_commit();
    write(dir.path(), "café.txt", "hello\n");
    run_git(dir.path(), &["add", "-A"]);
    run_git(dir.path(), &["commit", "-m", "add cafe"]);
    let head = run_git(dir.path(), &["rev-parse", "HEAD"])
        .trim()
        .to_owned();

    let session = open(dir.path());
    let detail = session.get_commit_detail(head.clone()).unwrap();
    assert_eq!(detail.files.len(), 1);
    assert_eq!(detail.files[0].path, "café.txt");

    let diff = session
        .get_commit_diff(head, Some("café.txt".into()))
        .unwrap();
    assert!(diff.iter().any(|r| r.text.contains("hello")));
}

#[test]
fn option_like_names_are_rejected() {
    let dir = init_repo_with_commit();
    let session = open(dir.path());
    assert!(session
        .create_branch("--force".into(), None, false)
        .is_err());
    assert!(session
        .create_branch("ok".into(), Some("-x".into()), false)
        .is_err());
    assert!(session.create_tag("-d".into(), None, None, false).is_err());
    assert!(session.checkout_branch("--detach".into()).is_err());
    assert!(session.merge_branch("--abort".into()).is_err());
    assert!(session.delete_branch("-D".into(), true).is_err());
    assert!(session.delete_tag("-a".into(), false).is_err());
}

#[test]
fn checkout_prefers_the_branch_over_a_same_named_file() {
    let dir = init_repo_with_commit();
    run_git(dir.path(), &["branch", "a.txt"]);
    write(dir.path(), "a.txt", "dirty\n");
    let session = open(dir.path());
    session.checkout_branch("a.txt".into()).unwrap();
    // The branch was checked out; the file's local edit was carried over, not reverted.
    assert_eq!(
        run_git(dir.path(), &["branch", "--show-current"]).trim(),
        "a.txt"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "dirty\n"
    );
}

#[test]
fn unstage_does_not_stage_a_deletion_when_reset_fails() {
    let dir = init_repo_with_commit();
    write(dir.path(), "a.txt", "changed\n");
    run_git(dir.path(), &["add", "a.txt"]);
    let session = open(dir.path());
    // Make the index unwritable so `git reset` fails.
    fs::write(dir.path().join(".git/index.lock"), "").unwrap();
    assert!(session.unstage("a.txt".into()).is_err());
    fs::remove_file(dir.path().join(".git/index.lock")).unwrap();
    // The file must still be tracked and merely modified, not staged for deletion.
    let status = session.status().unwrap();
    assert!(status.staged_files.iter().all(|f| f.status != "D"));
    assert_eq!(status.staged_files.len(), 1);
}

/// A repo with one commit plus a bare "origin" it can push to.
fn repo_with_bare_origin() -> (tempfile::TempDir, tempfile::TempDir) {
    let dir = init_repo_with_commit();
    let origin = tempfile::tempdir().unwrap();
    run_git(origin.path(), &["init", "--bare", "-b", "main"]);
    run_git(
        dir.path(),
        &["remote", "add", "origin", origin.path().to_str().unwrap()],
    );
    (dir, origin)
}

#[test]
fn first_push_publishes_the_branch_and_sets_its_upstream() {
    let (dir, origin) = repo_with_bare_origin();
    let session = open(dir.path());
    session.push().unwrap();

    let upstream = run_git(
        dir.path(),
        &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"],
    );
    assert_eq!(upstream.trim(), "origin/main");
    assert!(!run_git(origin.path(), &["branch", "--list", "main"])
        .trim()
        .is_empty());

    // A second push (with an upstream now) still works.
    write(dir.path(), "a.txt", "more\n");
    run_git(dir.path(), &["commit", "-am", "more"]);
    session.push().unwrap();
}

#[test]
fn push_reports_what_it_sent_and_where() {
    let (dir, _origin) = repo_with_bare_origin();
    let session = open(dir.path());

    let first = session.push().unwrap();
    assert_eq!(first.branch, "main");
    assert_eq!(first.destination, "origin/main");
    assert!(first.published, "the first push creates the remote branch");

    write(dir.path(), "a.txt", "one\n");
    run_git(dir.path(), &["commit", "-qam", "one"]);
    write(dir.path(), "a.txt", "two\n");
    run_git(dir.path(), &["commit", "-qam", "two"]);
    let second = session.push().unwrap();
    assert_eq!((second.commits, second.published), (2, false));
    assert_eq!(second.destination, "origin/main");

    let nothing = session.push().unwrap();
    assert_eq!((nothing.commits, nothing.published), (0, false));
    assert!(nothing.up_to_date);
    assert!(!second.up_to_date);
}

#[test]
fn a_forced_rewind_is_reported_as_forced_not_up_to_date() {
    let (dir, _origin) = repo_with_bare_origin();
    let session = open(dir.path());
    session.push().unwrap();
    write(dir.path(), "a.txt", "extra\n");
    run_git(dir.path(), &["commit", "-qam", "extra"]);
    session.push().unwrap();

    // Rewind main by one and force it over the remote, as `push.default` allows here.
    run_git(dir.path(), &["reset", "-q", "--hard", "HEAD~1"]);
    run_git(
        dir.path(),
        &[
            "config",
            "remote.origin.push",
            "+refs/heads/main:refs/heads/main",
        ],
    );
    let result = session.push().unwrap();

    assert!(result.forced, "{result:?}");
    assert!(!result.up_to_date);
}

#[test]
fn push_says_when_its_settings_left_the_branch_out() {
    let (dir, _origin) = repo_with_bare_origin();
    let session = open(dir.path());
    session.push().unwrap();
    run_git(dir.path(), &["branch", "-q", "other"]);
    run_git(
        dir.path(),
        &[
            "config",
            "remote.origin.push",
            "refs/heads/other:refs/heads/other",
        ],
    );

    let result = session.push().unwrap();
    assert!(!result.included_branch, "{result:?}");
    assert!(!result.published && !result.up_to_date && !result.forced);
}

#[test]
fn push_reads_the_line_for_the_checked_out_branch_under_remapped_refspecs() {
    let (dir, origin) = repo_with_bare_origin();
    let session = open(dir.path());
    session.push().unwrap();
    run_git(dir.path(), &["branch", "-q", "other"]);
    // main goes to `deploy` and `other` to `main`.
    run_git(
        dir.path(),
        &[
            "config",
            "remote.origin.push",
            "refs/heads/main:refs/heads/deploy",
        ],
    );
    run_git(
        dir.path(),
        &[
            "config",
            "--add",
            "remote.origin.push",
            "refs/heads/other:refs/heads/main",
        ],
    );

    let result = session.push().unwrap();
    assert!(result.included_branch);
    assert_eq!(result.destination, "origin/deploy", "{result:?}");
    assert!(result.published, "deploy is new on the server");
    assert!(!run_git(origin.path(), &["branch", "--list", "deploy"])
        .trim()
        .is_empty());
}

#[test]
fn push_measures_against_a_separate_push_remote() {
    let (dir, _origin) = repo_with_bare_origin();
    let session = open(dir.path());
    session.push().unwrap();

    // Pull from origin, push to a fork that doesn't have the branch yet.
    let fork = tempfile::tempdir().unwrap();
    run_git(fork.path(), &["init", "-q", "--bare", "-b", "main"]);
    run_git(
        dir.path(),
        &["remote", "add", "fork", fork.path().to_str().unwrap()],
    );
    run_git(dir.path(), &["config", "branch.main.pushRemote", "fork"]);
    run_git(dir.path(), &["config", "push.default", "current"]);

    let to_fork = session.push().unwrap();
    assert_eq!(to_fork.destination, "fork/main");
    assert!(to_fork.published, "fork had no main, whatever origin has");

    write(dir.path(), "a.txt", "for the fork\n");
    run_git(dir.path(), &["commit", "-qam", "fork change"]);
    let again = session.push().unwrap();
    assert_eq!(again.destination, "fork/main");
    assert_eq!((again.commits, again.published), (1, false));
}

#[test]
fn push_republishes_a_branch_deleted_on_the_remote() {
    let (dir, origin) = repo_with_bare_origin();
    let session = open(dir.path());
    session.push().unwrap();
    // Deleted on the server; the local origin/main is now stale (no fetch since).
    run_git(origin.path(), &["branch", "-D", "main"]);
    run_git(
        origin.path(),
        &["symbolic-ref", "HEAD", "refs/heads/elsewhere"],
    );

    let result = session.push().unwrap();
    assert!(
        result.published,
        "the push recreated it, whatever the stale ref says"
    );
}

#[test]
fn push_of_a_branch_the_server_has_but_this_clone_doesnt_track_isnt_a_publish() {
    let (dir, origin) = repo_with_bare_origin();
    // The server already has `main` at this commit, but this clone has no origin/main.
    run_git(
        dir.path(),
        &["push", "-q", origin.path().to_str().unwrap(), "main"],
    );
    let result = open(dir.path()).push().unwrap();
    assert!(!result.published);
    assert_eq!(result.commits, 0);
    assert_eq!(result.destination, "origin/main");
}

#[test]
fn first_push_reports_the_remote_it_used() {
    let (dir, _origin) = repo_with_bare_origin();
    let fork = tempfile::tempdir().unwrap();
    run_git(fork.path(), &["init", "-q", "--bare", "-b", "main"]);
    run_git(
        dir.path(),
        &["remote", "add", "fork", fork.path().to_str().unwrap()],
    );
    run_git(dir.path(), &["config", "branch.main.pushRemote", "fork"]);

    // With no upstream yet, the first push publishes to the default remote.
    let result = open(dir.path()).push().unwrap();
    assert!(result.published);
    assert_eq!(result.destination, "origin/main");
}

#[test]
fn pull_of_diverged_branches_falls_back_to_a_merge() {
    let (dir, origin) = repo_with_bare_origin();
    let session = open(dir.path());
    session.push().unwrap();

    // Someone else pushes a commit touching a different file...
    let other = tempfile::tempdir().unwrap();
    run_git(
        other.path(),
        &["clone", "-q", origin.path().to_str().unwrap(), "."],
    );
    write(other.path(), "other.txt", "theirs\n");
    run_git(other.path(), &["add", "-A"]);
    run_git(other.path(), &["commit", "-m", "theirs"]);
    run_git(other.path(), &["push", "-q"]);

    // ...while we commit locally, so the branches diverge.
    write(dir.path(), "mine.txt", "mine\n");
    run_git(dir.path(), &["add", "-A"]);
    run_git(dir.path(), &["commit", "-m", "mine"]);

    session.pull(PullStrategy::GitConfig).unwrap();
    assert!(dir.path().join("other.txt").exists());
    assert!(dir.path().join("mine.txt").exists());
}

#[test]
fn checking_out_a_remote_branch_creates_a_tracking_branch() {
    let (dir, _origin) = repo_with_bare_origin();
    run_git(dir.path(), &["branch", "feature"]);
    run_git(dir.path(), &["push", "-q", "origin", "feature"]);
    run_git(dir.path(), &["branch", "-D", "feature"]);
    run_git(dir.path(), &["fetch", "-q", "origin"]);

    let session = open(dir.path());
    session.checkout_branch("origin/feature".into()).unwrap();
    assert_eq!(
        run_git(dir.path(), &["branch", "--show-current"]).trim(),
        "feature"
    );
}

#[test]
fn staging_treats_paths_as_literals_not_globs() {
    let dir = init_repo_with_commit();
    write(dir.path(), "a*.txt", "x\n");
    write(dir.path(), "ab.txt", "x\n");
    let session = open(dir.path());
    session.stage("a*.txt".into()).unwrap();
    let staged: Vec<_> = session
        .status()
        .unwrap()
        .staged_files
        .into_iter()
        .map(|f| f.path)
        .collect();
    assert_eq!(staged, ["a*.txt"]);
}

#[test]
fn status_branch_is_clean_for_empty_and_detached_repos() {
    let empty = init_repo();
    assert_eq!(open(empty.path()).status().unwrap().branch, "main");

    let dir = init_repo_with_commit();
    run_git(dir.path(), &["checkout", "-q", "--detach"]);
    assert_eq!(open(dir.path()).status().unwrap().branch, "HEAD (detached)");
}

#[test]
fn merge_state_is_detected_in_a_linked_worktree() {
    let dir = init_repo_with_commit();
    run_git(dir.path(), &["branch", "side"]);
    let wt_parent = tempfile::tempdir().unwrap();
    let wt = wt_parent.path().join("wt");
    run_git(
        dir.path(),
        &["worktree", "add", "-q", wt.to_str().unwrap(), "side"],
    );
    // Make main and side conflict.
    write(dir.path(), "a.txt", "main change\n");
    run_git(dir.path(), &["commit", "-qam", "main"]);
    write(&wt, "a.txt", "side change\n");
    run_git(&wt, &["commit", "-qam", "side"]);
    let merged = Command::new("git")
        .args(["merge", "main"])
        .current_dir(&wt)
        .output()
        .unwrap();
    assert!(!merged.status.success(), "expected a conflict");

    let status = open(&wt).status().unwrap();
    assert!(status.is_merging);
    assert!(status.has_conflicts);
}

/// Two clones of one origin whose `main` branches have diverged (each side has a
/// commit the other lacks, touching different files).
fn diverged_pair() -> (tempfile::TempDir, tempfile::TempDir, tempfile::TempDir) {
    let (dir, origin) = repo_with_bare_origin();
    open(dir.path()).push().unwrap();
    let other = tempfile::tempdir().unwrap();
    run_git(
        other.path(),
        &["clone", "-q", origin.path().to_str().unwrap(), "."],
    );
    write(other.path(), "theirs.txt", "theirs\n");
    run_git(other.path(), &["add", "-A"]);
    run_git(other.path(), &["commit", "-m", "theirs"]);
    run_git(other.path(), &["push", "-q"]);
    write(dir.path(), "mine.txt", "mine\n");
    run_git(dir.path(), &["add", "-A"]);
    run_git(dir.path(), &["commit", "-m", "mine"]);
    (dir, origin, other)
}

fn parent_count(dir: &Path) -> usize {
    run_git(dir, &["rev-list", "--parents", "-n", "1", "HEAD"])
        .split_whitespace()
        .count()
        - 1
}

#[test]
fn pull_with_rebase_keeps_history_linear() {
    let (dir, _o, _other) = diverged_pair();
    open(dir.path()).pull(PullStrategy::Rebase).unwrap();
    assert!(dir.path().join("theirs.txt").exists());
    assert_eq!(
        parent_count(dir.path()),
        1,
        "rebase must not create a merge commit"
    );
}

#[test]
fn pull_with_merge_creates_a_merge_commit() {
    let (dir, _o, _other) = diverged_pair();
    open(dir.path()).pull(PullStrategy::Merge).unwrap();
    assert_eq!(parent_count(dir.path()), 2);
}

#[test]
fn pull_fast_forward_only_refuses_diverged_branches() {
    let (dir, _o, _other) = diverged_pair();
    let before = run_git(dir.path(), &["rev-parse", "HEAD"]);
    assert!(open(dir.path())
        .pull(PullStrategy::FastForwardOnly)
        .is_err());
    assert_eq!(run_git(dir.path(), &["rev-parse", "HEAD"]), before);
}

#[test]
fn rebase_conflict_is_reported_and_can_be_aborted() {
    let (dir, origin) = repo_with_bare_origin();
    let session = open(dir.path());
    session.push().unwrap();
    let other = tempfile::tempdir().unwrap();
    run_git(
        other.path(),
        &["clone", "-q", origin.path().to_str().unwrap(), "."],
    );
    write(other.path(), "a.txt", "theirs\n");
    run_git(other.path(), &["commit", "-qam", "theirs"]);
    run_git(other.path(), &["push", "-q"]);
    write(dir.path(), "a.txt", "mine\n");
    run_git(dir.path(), &["commit", "-qam", "mine"]);
    let before = run_git(dir.path(), &["rev-parse", "HEAD"]);

    assert!(session.pull(PullStrategy::Rebase).is_err());
    let status = session.status().unwrap();
    assert!(status.is_rebasing);
    assert!(status.has_conflicts);

    session.abort_rebase().unwrap();
    let status = session.status().unwrap();
    assert!(!status.is_rebasing);
    assert_eq!(run_git(dir.path(), &["rev-parse", "HEAD"]), before);
}

#[test]
fn rebase_can_be_continued_after_resolving_conflicts() {
    let (dir, origin) = repo_with_bare_origin();
    let session = open(dir.path());
    session.push().unwrap();
    let other = tempfile::tempdir().unwrap();
    run_git(
        other.path(),
        &["clone", "-q", origin.path().to_str().unwrap(), "."],
    );
    write(other.path(), "a.txt", "theirs\n");
    run_git(other.path(), &["commit", "-qam", "theirs"]);
    run_git(other.path(), &["push", "-q"]);
    write(dir.path(), "a.txt", "mine\n");
    run_git(dir.path(), &["commit", "-qam", "mine"]);

    assert!(session.pull(PullStrategy::Rebase).is_err());
    write(dir.path(), "a.txt", "resolved\n");
    session.stage("a.txt".into()).unwrap();
    session.continue_rebase().unwrap();

    assert!(!session.status().unwrap().is_rebasing);
    assert_eq!(parent_count(dir.path()), 1);
    assert_eq!(
        fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "resolved\n"
    );
}

fn commit_at(dir: &Path, file: &str, message: &str, timestamp: i64) {
    write(dir, file, &format!("{message}\n"));
    run_git(dir, &["add", "-A"]);
    let date = format!("@{timestamp} +0000");
    let out = Command::new("git")
        .args(["commit", "-q", "-m", message])
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "T")
        .env("GIT_AUTHOR_EMAIL", "t@t.local")
        .env("GIT_COMMITTER_NAME", "T")
        .env("GIT_COMMITTER_EMAIL", "t@t.local")
        .env("GIT_AUTHOR_DATE", &date)
        .env("GIT_COMMITTER_DATE", &date)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "commit {message} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn topological_sort_keeps_each_line_of_history_together() {
    use gitcraft_core::CommitSort;
    let dir = init_repo();
    commit_at(dir.path(), "base.txt", "base", 1_000);
    run_git(dir.path(), &["checkout", "-q", "-b", "side"]);
    commit_at(dir.path(), "s1.txt", "s1", 2_000);
    commit_at(dir.path(), "s2.txt", "s2", 4_000);
    run_git(dir.path(), &["checkout", "-q", "main"]);
    commit_at(dir.path(), "m1.txt", "m1", 3_000);
    commit_at(dir.path(), "m2.txt", "m2", 5_000);

    let session = open(dir.path());
    let summaries = |sort| -> Vec<String> {
        session.set_commit_sort(sort);
        session
            .get_commit_graph(0, 50, None)
            .unwrap()
            .into_iter()
            .map(|r| r.summary)
            .collect()
    };

    // By date the two branches interleave.
    assert_eq!(
        summaries(CommitSort::ByDate),
        ["m2", "s2", "m1", "s1", "base"]
    );

    // Topologically each branch's commits stay contiguous, parents after children.
    let topo = summaries(CommitSort::Topological);
    assert_eq!(topo.len(), 5);
    assert_eq!(topo[4], "base");
    let pos = |name: &str| topo.iter().position(|s| s == name).unwrap();
    assert_eq!(pos("m2") + 1, pos("m1"));
    assert_eq!(pos("s2") + 1, pos("s1"));
}

#[test]
fn fetch_can_include_tags() {
    let (dir, origin) = repo_with_bare_origin();
    open(dir.path()).push().unwrap();
    let other = tempfile::tempdir().unwrap();
    run_git(
        other.path(),
        &["clone", "-q", origin.path().to_str().unwrap(), "."],
    );
    // A tag on a commit that is not reachable from any branch, so a plain fetch
    // would not pick it up.
    run_git(other.path(), &["checkout", "-q", "--detach"]);
    write(other.path(), "orphan.txt", "x\n");
    run_git(other.path(), &["add", "-A"]);
    run_git(other.path(), &["commit", "-q", "-m", "orphan"]);
    run_git(other.path(), &["tag", "orphan-tag"]);
    run_git(other.path(), &["push", "-q", "origin", "orphan-tag"]);

    let session = open(dir.path());
    session.fetch(false).unwrap();
    assert!(run_git(dir.path(), &["tag", "--list", "orphan-tag"])
        .trim()
        .is_empty());
    session.fetch(true).unwrap();
    assert_eq!(
        run_git(dir.path(), &["tag", "--list", "orphan-tag"]).trim(),
        "orphan-tag"
    );
}

#[test]
fn graph_rows_carry_the_author_email() {
    let dir = init_repo_with_commit();
    let rows = open(dir.path()).get_commit_graph(0, 10, None).unwrap();
    assert_eq!(rows[0].author_email, "tester@gitcraft.local");
    assert_eq!(rows[0].author_name, "GitCraft Tester");
}

#[test]
fn unpushed_commits_on_the_current_branch_are_marked() {
    let (dir, _origin) = repo_with_bare_origin();
    let session = open(dir.path());
    session.push().unwrap();
    write(dir.path(), "x.txt", "1\n");
    run_git(dir.path(), &["add", "-A"]);
    run_git(dir.path(), &["commit", "-qm", "local one"]);
    write(dir.path(), "y.txt", "2\n");
    run_git(dir.path(), &["add", "-A"]);
    run_git(dir.path(), &["commit", "-qm", "local two"]);

    let rows = session.get_commit_graph(0, 10, None).unwrap();
    // Commits made within the same second have no fixed order, so compare by name.
    let flag = |name: &str| rows.iter().find(|r| r.summary == name).unwrap().is_unpushed;
    assert!(flag("local two"));
    assert!(flag("local one"));
    assert!(!flag("initial"));
}

#[test]
fn commits_are_not_marked_unpushed_once_the_upstream_branch_is_gone() {
    let (dir, _origin) = repo_with_bare_origin();
    run_git(dir.path(), &["checkout", "-qb", "topic"]);
    run_git(dir.path(), &["push", "-q", "-u", "origin", "topic"]);
    write(dir.path(), "x.txt", "1\n");
    run_git(dir.path(), &["add", "-A"]);
    run_git(dir.path(), &["commit", "-qm", "squashed away"]);
    let session = open(dir.path());
    let rows = session.get_commit_graph(0, 10, None).unwrap();
    assert!(rows.iter().any(|r| r.is_unpushed));

    // The remote branch is deleted after a merge and pruned locally.
    run_git(dir.path(), &["push", "-q", "origin", "--delete", "topic"]);
    run_git(dir.path(), &["fetch", "-q", "--prune"]);
    let rows = session.get_commit_graph(0, 10, None).unwrap();
    assert!(rows.iter().all(|r| !r.is_unpushed));
}

#[test]
fn nothing_is_marked_unpushed_without_remote_branches() {
    let dir = init_repo_with_commit();
    let rows = open(dir.path()).get_commit_graph(0, 10, None).unwrap();
    assert!(rows.iter().all(|r| !r.is_unpushed));
}

#[test]
fn discard_all_clears_staged_unstaged_and_untracked_changes() {
    let dir = init_repo_with_commit();
    let session = open(dir.path());

    // Staged edit, staged addition, unstaged edit, and untracked file.
    write(dir.path(), "a.txt", "staged edit\n");
    write(dir.path(), "added.txt", "staged add\n");
    session.stage("a.txt".into()).unwrap();
    session.stage("added.txt".into()).unwrap();
    write(dir.path(), "b.txt", "unstaged edit\n");
    write(dir.path(), "untracked.txt", "untracked\n");

    session.discard_all().unwrap();

    let status = session.status().unwrap();
    assert!(status.is_clean, "expected clean repo, got {status:?}");
    assert_eq!(
        fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "alpha\n"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("b.txt")).unwrap(),
        "bravo\n"
    );
    assert!(!dir.path().join("added.txt").exists());
    assert!(!dir.path().join("untracked.txt").exists());
}

#[test]
fn discard_all_handles_unborn_head_with_staged_and_untracked_files() {
    let dir = init_repo();
    let session = open(dir.path());

    // Ignore *.log via local exclude; force-stage one and leave another unindexed.
    session.ignore_path("ignored.log".into(), true).unwrap();
    session.ignore_path("force_added.log".into(), true).unwrap();
    write(dir.path(), "ignored.log", "keep me\n");
    write(dir.path(), "force_added.log", "drop me\n");
    run_git(dir.path(), &["add", "-f", "force_added.log"]);

    write(dir.path(), "staged.txt", "staged\n");
    session.stage("staged.txt".into()).unwrap();
    write(dir.path(), "untracked.txt", "untracked\n");

    session.discard_all().unwrap();
    assert!(session.status().unwrap().is_clean);
    assert!(!dir.path().join("staged.txt").exists());
    assert!(!dir.path().join("untracked.txt").exists());
    assert!(!dir.path().join("force_added.log").exists());
    assert!(
        dir.path().join("ignored.log").exists(),
        "unrelated ignored files must be preserved"
    );

    // Also works on unborn HEAD when only untracked files exist (empty index).
    write(dir.path(), "only_untracked.txt", "untracked\n");
    session.discard_all().unwrap();
    assert!(session.status().unwrap().is_clean);
    assert!(!dir.path().join("only_untracked.txt").exists());
}

#[test]
fn discard_all_keeps_files_ignored_only_by_uncommitted_gitignore_rules() {
    let dir = init_repo_with_commit();
    write(dir.path(), ".gitignore", "*.tmp\n");
    run_git(dir.path(), &["add", ".gitignore"]);
    run_git(dir.path(), &["commit", "-qm", "ignore tmp"]);
    // A modified .gitignore ignores one more file, and an untracked one another.
    write(dir.path(), ".gitignore", "*.tmp\nsecret.env\n");
    write(dir.path(), "secret.env", "keep me\n");
    fs::create_dir(dir.path().join("sub")).unwrap();
    write(dir.path(), "sub/.gitignore", "local.cfg\n");
    write(dir.path(), "sub/local.cfg", "keep me too\n");

    open(dir.path()).discard_all().unwrap();

    assert!(dir.path().join("secret.env").exists());
    assert!(dir.path().join("sub/local.cfg").exists());
    assert!(!dir.path().join("sub/.gitignore").exists());
    assert_eq!(
        fs::read_to_string(dir.path().join(".gitignore")).unwrap(),
        "*.tmp\n"
    );
}

#[test]
fn discard_all_keeps_files_ignored_by_a_staged_new_gitignore() {
    for dir in [init_repo_with_commit(), init_repo()] {
        write(dir.path(), ".gitignore", "secret.env\n");
        write(dir.path(), "secret.env", "keep me\n");
        run_git(dir.path(), &["add", ".gitignore"]);

        open(dir.path()).discard_all().unwrap();

        assert!(dir.path().join("secret.env").exists());
        assert!(!dir.path().join(".gitignore").exists());
    }
}

#[test]
fn discard_all_removes_intent_to_add_and_restores_uncached_files() {
    let dir = init_repo_with_commit();
    write(dir.path(), "intended.txt", "intent\n");
    run_git(dir.path(), &["add", "-N", "intended.txt"]);
    run_git(dir.path(), &["rm", "-q", "--cached", "a.txt"]);
    write(dir.path(), "a.txt", "changed\n");
    let session = open(dir.path());

    session.discard_all().unwrap();

    assert!(session.status().unwrap().is_clean);
    assert!(!dir.path().join("intended.txt").exists());
    assert_eq!(
        fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "alpha\n"
    );
}

#[test]
fn discard_all_leaves_submodule_changes_even_when_git_recurses_submodules() {
    let library = init_repo_with_commit();
    let dir = init_repo_with_commit();
    let url = library.path().to_str().unwrap();
    run_git(
        dir.path(),
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            url,
            "lib",
        ],
    );
    run_git(dir.path(), &["commit", "-qm", "add lib"]);
    run_git(dir.path(), &["config", "submodule.recurse", "true"]);
    write(dir.path(), "lib/a.txt", "unsaved submodule work\n");
    write(dir.path(), "a.txt", "changed\n");

    open(dir.path()).discard_all().unwrap();

    assert_eq!(
        fs::read_to_string(dir.path().join("lib/a.txt")).unwrap(),
        "unsaved submodule work\n"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "alpha\n"
    );
}

#[test]
fn discard_all_refuses_to_overwrite_an_ignored_file_staged_for_removal() {
    let dir = init_repo_with_commit();
    run_git(dir.path(), &["rm", "-q", "--cached", "a.txt"]);
    write(dir.path(), ".gitignore", "a.txt\n");
    write(dir.path(), "a.txt", "local data\n");
    write(dir.path(), "untracked.txt", "untracked\n");

    let error = open(dir.path()).discard_all().unwrap_err();

    assert!(error.to_string().contains("Ignored local files"), "{error}");
    assert_eq!(
        fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "local data\n"
    );
    assert!(
        dir.path().join("untracked.txt").exists(),
        "nothing is discarded when the discard is refused"
    );
}

/// Adds a submodule at `lib` and leaves a modified, an untracked and an ignored file in it.
fn add_dirty_submodule(dir: &Path, library: &Path) {
    let url = library.to_str().unwrap();
    run_git(
        dir,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            url,
            "lib",
        ],
    );
    write(dir, "lib/a.txt", "unsaved submodule work\n");
    write(dir, "lib/new.txt", "untracked\n");
}

#[test]
fn discard_all_keeps_the_checkout_of_a_submodule_that_is_only_staged() {
    let library = init_repo_with_commit();
    for dir in [init_repo_with_commit(), init_repo()] {
        add_dirty_submodule(dir.path(), library.path());
        write(dir.path(), "staged.txt", "staged\n");
        run_git(dir.path(), &["add", "staged.txt"]);

        open(dir.path()).discard_all().unwrap();

        assert_eq!(
            fs::read_to_string(dir.path().join("lib/a.txt")).unwrap(),
            "unsaved submodule work\n"
        );
        assert!(dir.path().join("lib/new.txt").exists());
        assert!(!dir.path().join("staged.txt").exists());
        assert!(!dir.path().join(".gitmodules").exists());
        assert!(!run_git(dir.path(), &["ls-files"]).contains("lib"));
    }
}

/// Makes `path` a repository of its own holding one uncommitted file.
fn init_nested_repo(dir: &Path, path: &str, file: &str) {
    let nested = dir.join(path);
    fs::create_dir_all(&nested).unwrap();
    run_git(&nested, &["init", "-q"]);
    write(&nested, file, "nested work\n");
}

fn assert_discard_refused_keeping_nested_repo(dir: &Path, repo: &str, file: &str) {
    write(dir, "untracked.txt", "untracked\n");

    let error = open(dir).discard_all().unwrap_err();

    assert!(
        error.to_string().contains("nested Git repository"),
        "{error}"
    );
    assert!(dir.join(repo).join(".git").exists());
    assert_eq!(
        fs::read_to_string(dir.join(repo).join(file)).unwrap(),
        "nested work\n"
    );
    assert!(
        dir.join("untracked.txt").exists(),
        "nothing is discarded when the discard is refused"
    );
}

#[test]
fn discard_all_refuses_to_replace_a_nested_repository_with_a_tracked_file() {
    // At the file's own path, and further down inside a folder that took its place.
    for repo in ["a.txt", "a.txt/deeper/repo"] {
        let dir = init_repo_with_commit();
        fs::remove_file(dir.path().join("a.txt")).unwrap();
        init_nested_repo(dir.path(), repo, "work.txt");

        assert_discard_refused_keeping_nested_repo(dir.path(), repo, "work.txt");
    }
}

/// A case-insensitive volume, the macOS default, opens `.GIT` as `.git`.
#[cfg(target_os = "macos")]
#[test]
fn discard_all_finds_a_nested_repository_whose_git_folder_differs_in_case() {
    let dir = init_repo_with_commit();
    fs::remove_file(dir.path().join("a.txt")).unwrap();
    let repo = "a.txt/deeper/repo";
    init_nested_repo(dir.path(), repo, "work.txt");
    let nested = dir.path().join(repo);
    fs::rename(nested.join(".git"), nested.join(".GIT")).unwrap();
    if !nested.join(".git").exists() {
        return; // A case-sensitive volume: `.GIT` doesn't make a repository there.
    }

    assert_discard_refused_keeping_nested_repo(dir.path(), repo, "work.txt");
}

#[test]
fn discard_all_refuses_to_write_tracked_files_into_a_nested_repository() {
    let dir = init_repo_with_commit();
    fs::create_dir(dir.path().join("folder")).unwrap();
    write(dir.path(), "folder/file.txt", "tracked\n");
    run_git(dir.path(), &["add", "folder"]);
    run_git(dir.path(), &["commit", "-qm", "add folder"]);
    fs::remove_dir_all(dir.path().join("folder")).unwrap();
    init_nested_repo(dir.path(), "folder", "file.txt");

    assert_discard_refused_keeping_nested_repo(dir.path(), "folder", "file.txt");
}

/// The staged sibling makes `a.txt` a parent folder before it is checked as HEAD's file.
#[test]
fn discard_all_searches_a_replaced_file_that_also_holds_a_staged_file() {
    let dir = init_repo_with_commit();
    fs::remove_file(dir.path().join("a.txt")).unwrap();
    fs::create_dir(dir.path().join("a.txt")).unwrap();
    write(dir.path(), "a.txt/sibling.txt", "staged\n");
    run_git(dir.path(), &["add", "-A", "a.txt"]);
    let repo = "a.txt/deeper/repo";
    init_nested_repo(dir.path(), repo, "work.txt");

    assert_discard_refused_keeping_nested_repo(dir.path(), repo, "work.txt");
}

#[test]
fn discard_all_refuses_to_delete_staged_files_that_now_sit_in_a_nested_repository() {
    for dir in [init_repo_with_commit(), init_repo()] {
        fs::create_dir(dir.path().join("folder")).unwrap();
        write(dir.path(), "folder/file.txt", "staged\n");
        run_git(dir.path(), &["add", "folder/file.txt"]);
        // The folder becomes a repository afterwards, and the file is edited again.
        init_nested_repo(dir.path(), "folder", "file.txt");

        assert_discard_refused_keeping_nested_repo(dir.path(), "folder", "file.txt");
    }
}

#[test]
fn discard_all_keeps_a_nested_repository_over_a_staged_file_before_the_first_commit() {
    let dir = init_repo();
    write(dir.path(), "a.txt", "staged\n");
    run_git(dir.path(), &["add", "a.txt"]);
    fs::remove_file(dir.path().join("a.txt")).unwrap();
    init_nested_repo(dir.path(), "a.txt", "work.txt");

    // Refusing is as good as discarding, so long as the repository survives.
    let _ = open(dir.path()).discard_all();

    assert!(dir.path().join("a.txt/.git").exists());
    assert!(dir.path().join("a.txt/work.txt").exists());
}

/// Starts a two-commit cherry-pick or revert that conflicts on the first commit, then
/// resolves and commits that one with plain `git commit`. Git removes its `*_HEAD` marker
/// but still has the second commit queued.
fn repo_paused_between_sequence_commits(operation: &str) -> tempfile::TempDir {
    let dir = repo_with_conflicting_branch();
    let session = open(dir.path());
    let result = if operation == "cherry-pick" {
        run_git(dir.path(), &["switch", "-q", "other"]);
        write(dir.path(), "second.txt", "second\n");
        run_git(dir.path(), &["add", "second.txt"]);
        run_git(dir.path(), &["commit", "-qm", "second"]);
        run_git(dir.path(), &["switch", "-q", "main"]);
        Command::new("git")
            .args(["cherry-pick", "other~1", "other"])
            .current_dir(dir.path())
            .output()
    } else {
        write(dir.path(), "second.txt", "second\n");
        run_git(dir.path(), &["add", "second.txt"]);
        run_git(dir.path(), &["commit", "-qm", "second"]);
        write(dir.path(), "a.txt", "later\n");
        run_git(dir.path(), &["commit", "-qam", "later"]);
        Command::new("git")
            .args(["revert", "--no-edit", "HEAD~2", "HEAD~1"])
            .current_dir(dir.path())
            .output()
    };
    assert!(!result.unwrap().status.success(), "expected a conflict");
    write(dir.path(), "a.txt", "resolved\n");
    session.stage("a.txt".into()).unwrap();
    run_git(dir.path(), &["commit", "-qm", "resolved by hand"]);
    dir
}

#[test]
fn a_sequence_paused_between_commits_is_still_in_progress() {
    for operation in ["cherry-pick", "revert"] {
        let dir = repo_paused_between_sequence_commits(operation);
        let session = open(dir.path());
        write(dir.path(), "untracked.txt", "untracked\n");

        let status = session.status().unwrap();
        assert_eq!(status.is_cherry_picking, operation == "cherry-pick");
        assert_eq!(status.is_reverting, operation == "revert");
        assert!(!session.discard_all_if_idle().unwrap(), "{operation}");
        assert!(dir.path().join("untracked.txt").exists());

        // The banner's Continue finishes the queued commit.
        if operation == "cherry-pick" {
            session.continue_cherry_pick().unwrap();
        } else {
            session.continue_revert().unwrap();
        }
        let status = session.status().unwrap();
        assert!(!status.is_cherry_picking && !status.is_reverting);
    }
}

#[test]
fn discard_all_if_idle_leaves_a_merge_another_session_started() {
    let dir = repo_with_conflicting_branch();
    let discarding = open(dir.path());
    let merging = open(dir.path());
    let other = rev(dir.path(), "other");
    // The merge stops on a conflict, which the session may report as an error.
    let _ = merging.merge_commit(other, MergeType::Default);
    assert!(merging.status().unwrap().is_merging);
    write(dir.path(), "untracked.txt", "untracked\n");

    assert!(!discarding.discard_all_if_idle().unwrap());

    assert!(discarding.status().unwrap().is_merging);
    assert!(dir.path().join("untracked.txt").exists());
}

#[test]
fn discard_all_if_idle_discards_when_nothing_is_in_progress() {
    let dir = init_repo_with_commit();
    write(dir.path(), "a.txt", "changed\n");
    let session = open(dir.path());

    assert!(session.discard_all_if_idle().unwrap());

    assert!(session.status().unwrap().is_clean);
}

/// A repo on `main` where `other` changes a.txt's line one way and main changes it another,
/// so cherry-picking `other`'s tip, or reverting main's first change, conflicts.
fn repo_with_conflicting_branch() -> tempfile::TempDir {
    let dir = init_repo_with_commit();
    run_git(dir.path(), &["switch", "-qc", "other"]);
    write(dir.path(), "a.txt", "other\n");
    run_git(dir.path(), &["commit", "-qam", "other change"]);
    run_git(dir.path(), &["switch", "-q", "main"]);
    write(dir.path(), "a.txt", "main\n");
    run_git(dir.path(), &["commit", "-qam", "main change"]);
    dir
}

#[test]
fn conflicting_cherry_pick_reports_its_state_and_can_be_aborted() {
    let dir = repo_with_conflicting_branch();
    let session = open(dir.path());
    let before = run_git(dir.path(), &["rev-parse", "HEAD"]);

    assert!(session.cherry_pick("other".into()).is_err());
    let status = session.status().unwrap();
    assert!(status.is_cherry_picking);
    assert!(!status.is_reverting);
    assert!(status.has_conflicts);

    session.abort_cherry_pick().unwrap();
    let status = session.status().unwrap();
    assert!(!status.is_cherry_picking);
    assert!(status.is_clean);
    assert_eq!(run_git(dir.path(), &["rev-parse", "HEAD"]), before);
}

#[test]
fn cherry_pick_can_be_continued_after_resolving_conflicts() {
    let dir = repo_with_conflicting_branch();
    let session = open(dir.path());
    let before = run_git(dir.path(), &["rev-parse", "HEAD"]);

    assert!(session.cherry_pick("other".into()).is_err());
    write(dir.path(), "a.txt", "resolved\n");
    session.stage("a.txt".into()).unwrap();
    session.continue_cherry_pick().unwrap();

    assert!(!session.status().unwrap().is_cherry_picking);
    assert_eq!(run_git(dir.path(), &["rev-parse", "HEAD~1"]), before);
    assert_eq!(
        run_git(dir.path(), &["log", "-1", "--format=%s"]).trim(),
        "other change"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "resolved\n"
    );
}

#[test]
fn conflicting_revert_reports_its_state_and_can_be_aborted() {
    let dir = repo_with_conflicting_branch();
    // A later edit to the same line makes reverting "main change" conflict.
    write(dir.path(), "a.txt", "later\n");
    run_git(dir.path(), &["commit", "-qam", "later change"]);
    let session = open(dir.path());
    let before = run_git(dir.path(), &["rev-parse", "HEAD"]);

    assert!(session.revert_commit("HEAD~1".into()).is_err());
    let status = session.status().unwrap();
    assert!(status.is_reverting);
    assert!(!status.is_cherry_picking);
    assert!(status.has_conflicts);

    session.abort_revert().unwrap();
    let status = session.status().unwrap();
    assert!(!status.is_reverting);
    assert!(status.is_clean);
    assert_eq!(run_git(dir.path(), &["rev-parse", "HEAD"]), before);
}

#[test]
fn revert_can_be_continued_after_resolving_conflicts() {
    let dir = repo_with_conflicting_branch();
    write(dir.path(), "a.txt", "later\n");
    run_git(dir.path(), &["commit", "-qam", "later change"]);
    let session = open(dir.path());
    let before = run_git(dir.path(), &["rev-parse", "HEAD"]);

    assert!(session.revert_commit("HEAD~1".into()).is_err());
    write(dir.path(), "a.txt", "resolved\n");
    session.stage("a.txt".into()).unwrap();
    session.continue_revert().unwrap();

    assert!(!session.status().unwrap().is_reverting);
    assert_eq!(run_git(dir.path(), &["rev-parse", "HEAD~1"]), before);
    assert!(
        run_git(dir.path(), &["log", "-1", "--format=%s"]).starts_with("Revert \"main change\"")
    );
}

// MARK: merge_commit, one behavior per merge type

/// `main` has one commit; `feature` adds `feature.txt` on top. With `diverged`, `main` also
/// gets its own commit, so a fast-forward is impossible. HEAD is left on `main`.
fn merge_fixture(diverged: bool) -> tempfile::TempDir {
    let dir = init_repo_with_commit();
    // Merge results must not depend on the machine's merge.ff setting.
    run_git(dir.path(), &["config", "merge.ff", "true"]);
    run_git(dir.path(), &["checkout", "-b", "feature"]);
    write(dir.path(), "feature.txt", "feature\n");
    run_git(dir.path(), &["add", "-A"]);
    run_git(dir.path(), &["commit", "-m", "feature work"]);
    run_git(dir.path(), &["checkout", "main"]);
    if diverged {
        write(dir.path(), "main.txt", "main\n");
        run_git(dir.path(), &["add", "-A"]);
        run_git(dir.path(), &["commit", "-m", "main work"]);
    }
    dir
}

fn parents(dir: &Path, name: &str) -> Vec<String> {
    run_git(dir, &["rev-list", "--parents", "-n1", name])
        .split_whitespace()
        .skip(1)
        .map(str::to_owned)
        .collect()
}

#[test]
fn default_merge_fast_forwards_when_it_can() {
    let dir = merge_fixture(false);
    let feature = rev(dir.path(), "feature");

    open(dir.path())
        .merge_commit("feature".into(), MergeType::Default)
        .unwrap();

    assert_eq!(rev(dir.path(), "main"), feature, "no merge commit is made");
}

#[test]
fn default_merge_of_diverged_branches_makes_a_merge_commit() {
    let dir = merge_fixture(true);
    let (main, feature) = (rev(dir.path(), "main"), rev(dir.path(), "feature"));

    open(dir.path())
        .merge_commit("feature".into(), MergeType::Default)
        .unwrap();

    assert_eq!(parents(dir.path(), "main"), vec![main, feature]);
}

#[test]
fn no_fast_forward_merge_makes_a_merge_commit_even_when_it_could_fast_forward() {
    let dir = merge_fixture(false);
    let (main, feature) = (rev(dir.path(), "main"), rev(dir.path(), "feature"));

    open(dir.path())
        .merge_commit("feature".into(), MergeType::NoFastForward)
        .unwrap();

    assert_eq!(parents(dir.path(), "main"), vec![main, feature]);
}

#[test]
fn fast_forward_only_fast_forwards_when_it_can() {
    let dir = merge_fixture(false);
    let feature = rev(dir.path(), "feature");

    open(dir.path())
        .merge_commit("feature".into(), MergeType::FastForwardOnly)
        .unwrap();

    assert_eq!(rev(dir.path(), "main"), feature);
}

#[test]
fn fast_forward_only_refuses_diverged_branches_and_leaves_main_alone() {
    let dir = merge_fixture(true);
    let main = rev(dir.path(), "main");

    let err = open(dir.path())
        .merge_commit("feature".into(), MergeType::FastForwardOnly)
        .unwrap_err();

    assert!(
        err.to_string().to_lowercase().contains("fast-forward"),
        "git's refusal is surfaced, got: {err}"
    );
    assert_eq!(rev(dir.path(), "main"), main);
    assert!(!dir.path().join(".git/MERGE_HEAD").exists());
}

#[test]
fn squash_merge_stages_the_changes_without_committing() {
    let dir = merge_fixture(true);
    let main = rev(dir.path(), "main");

    open(dir.path())
        .merge_commit("feature".into(), MergeType::Squash)
        .unwrap();

    assert_eq!(rev(dir.path(), "main"), main, "no commit is made");
    assert_eq!(
        run_git(dir.path(), &["diff", "--cached", "--name-only"]).trim(),
        "feature.txt"
    );
    assert!(!dir.path().join(".git/MERGE_HEAD").exists());
}

#[test]
fn merging_a_branch_that_is_already_merged_warns_and_makes_no_commit() {
    let dir = merge_fixture(true);
    run_git(dir.path(), &["branch", "old-work", "HEAD~1"]);
    let main = rev(dir.path(), "main");

    let err = open(dir.path())
        .merge_commit("old-work".into(), MergeType::NoFastForward)
        .unwrap_err();

    assert!(
        matches!(err, GitCraftError::Warning { .. }),
        "reported as a warning, got: {err:?}"
    );
    assert!(err.to_string().contains("nothing to merge"));
    assert_eq!(rev(dir.path(), "main"), main, "no empty merge commit");
}

// ------------------------------------------------------------ file content ---

#[test]
fn working_file_content_distinguishes_staged_unstaged_and_deleted() {
    let dir = init_repo_with_commit();
    let session = open(dir.path());

    write(dir.path(), "notes.md", "# Staged\n");
    session.stage("notes.md".into()).unwrap();
    write(dir.path(), "notes.md", "# Unstaged\n");

    assert_eq!(
        session
            .get_working_file_content("notes.md".into(), true)
            .unwrap()
            .as_deref(),
        Some("# Staged\n")
    );
    assert_eq!(
        session
            .get_working_file_content("notes.md".into(), false)
            .unwrap()
            .as_deref(),
        Some("# Unstaged\n")
    );

    fs::remove_file(dir.path().join("notes.md")).unwrap();
    assert_eq!(
        session
            .get_working_file_content("notes.md".into(), false)
            .unwrap(),
        None
    );
}

#[test]
fn commit_file_content_reads_historical_blob_and_handles_deleted_files() {
    let dir = init_repo_with_commit();
    let session = open(dir.path());

    write(dir.path(), "readme.md", "# v1\n");
    run_git(dir.path(), &["add", "readme.md"]);
    run_git(dir.path(), &["commit", "-m", "add readme"]);
    let add_oid = rev(dir.path(), "HEAD");

    fs::remove_file(dir.path().join("readme.md")).unwrap();
    run_git(dir.path(), &["add", "-A"]);
    run_git(dir.path(), &["commit", "-m", "delete readme"]);
    let del_oid = rev(dir.path(), "HEAD");

    assert_eq!(
        session
            .get_commit_file_content(add_oid, "readme.md".into())
            .unwrap()
            .as_deref(),
        Some("# v1\n")
    );
    assert_eq!(
        session
            .get_commit_file_content(del_oid, "readme.md".into())
            .unwrap(),
        None
    );
}

#[test]
fn file_versions_return_before_and_after_for_working_and_commit_diffs() {
    let dir = init_repo_with_commit();
    let session = open(dir.path());

    write(dir.path(), "doc.md", "v1\n");
    run_git(dir.path(), &["add", "doc.md"]);
    run_git(dir.path(), &["commit", "-m", "add doc"]);
    let add_oid = rev(dir.path(), "HEAD");

    write(dir.path(), "doc.md", "v2\n");
    run_git(dir.path(), &["add", "doc.md"]);
    run_git(dir.path(), &["commit", "-m", "update doc"]);
    let edit_oid = rev(dir.path(), "HEAD");

    let add_pair = session
        .get_commit_file_versions(add_oid, "doc.md".into())
        .unwrap();
    assert_eq!(add_pair.old_content, None);
    assert_eq!(add_pair.new_content.as_deref(), Some("v1\n"));

    let edit_pair = session
        .get_commit_file_versions(edit_oid, "doc.md".into())
        .unwrap();
    assert_eq!(edit_pair.old_content.as_deref(), Some("v1\n"));
    assert_eq!(edit_pair.new_content.as_deref(), Some("v2\n"));

    write(dir.path(), "doc.md", "v3-staged\n");
    session.stage("doc.md".into()).unwrap();
    write(dir.path(), "doc.md", "v4-unstaged\n");

    let staged_pair = session
        .get_working_file_versions("doc.md".into(), true)
        .unwrap();
    assert_eq!(staged_pair.old_content.as_deref(), Some("v2\n"));
    assert_eq!(staged_pair.new_content.as_deref(), Some("v3-staged\n"));

    let unstaged_pair = session
        .get_working_file_versions("doc.md".into(), false)
        .unwrap();
    assert_eq!(unstaged_pair.old_content.as_deref(), Some("v3-staged\n"));
    assert_eq!(unstaged_pair.new_content.as_deref(), Some("v4-unstaged\n"));
}

#[test]
fn repo_asset_reads_from_matching_commit_index_or_working_tree() {
    let dir = init_repo_with_commit();
    let session = open(dir.path());

    fs::create_dir_all(dir.path().join("assets")).unwrap();
    write(dir.path(), "assets/logo.png", "v1-bytes");
    run_git(dir.path(), &["add", "assets/logo.png"]);
    run_git(dir.path(), &["commit", "-m", "add logo"]);

    write(dir.path(), "assets/logo.png", "v2-committed");
    run_git(dir.path(), &["add", "assets/logo.png"]);
    run_git(dir.path(), &["commit", "-m", "update logo"]);
    let v2_oid = rev(dir.path(), "HEAD");

    write(dir.path(), "assets/logo.png", "v3-staged");
    session.stage("assets/logo.png".into()).unwrap();
    write(dir.path(), "assets/logo.png", "v4-working");

    assert_eq!(
        session
            .get_repo_asset("assets/logo.png".into(), Some(v2_oid.clone()), false, false)
            .unwrap()
            .as_deref(),
        Some(b"v2-committed".as_slice())
    );
    assert_eq!(
        session
            .get_repo_asset("assets/logo.png".into(), Some(v2_oid), false, true)
            .unwrap()
            .as_deref(),
        Some(b"v1-bytes".as_slice())
    );
    assert_eq!(
        session
            .get_repo_asset("assets/logo.png".into(), None, true, false)
            .unwrap()
            .as_deref(),
        Some(b"v3-staged".as_slice())
    );
    assert_eq!(
        session
            .get_repo_asset("assets/logo.png".into(), None, true, true)
            .unwrap()
            .as_deref(),
        Some(b"v2-committed".as_slice())
    );
    assert_eq!(
        session
            .get_repo_asset("assets/logo.png".into(), None, false, false)
            .unwrap()
            .as_deref(),
        Some(b"v4-working".as_slice())
    );
    assert_eq!(
        session
            .get_repo_asset("assets/logo.png".into(), None, false, true)
            .unwrap()
            .as_deref(),
        Some(b"v3-staged".as_slice())
    );
    assert_eq!(
        session
            .get_repo_asset("assets/missing.png".into(), None, false, false)
            .unwrap(),
        None
    );
}

#[test]
fn commit_file_versions_follow_renames() {
    let dir = init_repo_with_commit();
    let session = open(dir.path());

    write(
        dir.path(),
        "a.md",
        "# Title\n\nline one\nline two\nline three\n",
    );
    run_git(dir.path(), &["add", "a.md"]);
    run_git(dir.path(), &["commit", "-m", "add a"]);
    run_git(dir.path(), &["mv", "a.md", "b.md"]);
    write(
        dir.path(),
        "b.md",
        "# Title\n\nline one\nline 2\nline three\n",
    );
    run_git(dir.path(), &["add", "b.md"]);
    run_git(dir.path(), &["commit", "-m", "rename a to b"]);
    let oid = rev(dir.path(), "HEAD");

    let pair = session
        .get_commit_file_versions(oid, "b.md".into())
        .unwrap();
    assert_eq!(
        pair.old_content.as_deref(),
        Some("# Title\n\nline one\nline two\nline three\n")
    );
    assert!(pair.new_content.unwrap().contains("line 2"));
}

#[test]
fn commit_file_versions_do_not_follow_moves_to_another_directory() {
    let dir = init_repo_with_commit();
    let session = open(dir.path());

    std::fs::create_dir_all(dir.path().join("docs")).unwrap();
    std::fs::create_dir_all(dir.path().join("guide")).unwrap();
    write(dir.path(), "docs/a.md", "# T\n\none\ntwo\nthree\nfour\n");
    run_git(dir.path(), &["add", "-A"]);
    run_git(dir.path(), &["commit", "-m", "add"]);
    run_git(dir.path(), &["mv", "docs/a.md", "guide/a.md"]);
    run_git(dir.path(), &["commit", "-m", "move"]);
    let oid = rev(dir.path(), "HEAD");

    let pair = session
        .get_commit_file_versions(oid, "guide/a.md".into())
        .unwrap();
    assert_eq!(pair.old_content, None);
    assert!(pair.new_content.is_some());
}

#[test]
fn stage_and_unstage_a_folder_takes_everything_inside_and_nothing_else() {
    let dir = init_repo_with_commit();
    let session = open(dir.path());
    std::fs::create_dir_all(dir.path().join("src/deep")).unwrap();
    write(dir.path(), "src/one.txt", "one\n");
    write(dir.path(), "src/deep/two.txt", "two\n");
    run_git(dir.path(), &["add", "src"]);
    run_git(dir.path(), &["commit", "-m", "src"]);

    write(dir.path(), "src/one.txt", "changed\n");
    std::fs::remove_file(dir.path().join("src/deep/two.txt")).unwrap();
    write(dir.path(), "src/new.txt", "new\n");
    write(dir.path(), "a.txt", "alpha changed\n");

    session.stage("src".into()).unwrap();

    let status = session.status().unwrap();
    let paths = |files: &[gitcraft_core::FileChange]| -> Vec<String> {
        files.iter().map(|f| f.path.clone()).collect()
    };
    assert_eq!(
        paths(&status.staged_files),
        ["src/deep/two.txt", "src/new.txt", "src/one.txt"]
    );
    assert_eq!(paths(&status.unstaged_files), ["a.txt"]);

    run_git(dir.path(), &["add", "a.txt"]);
    session.unstage("src".into()).unwrap();

    assert_eq!(paths(&session.status().unwrap().staged_files), ["a.txt"]);
}

#[test]
fn unstage_a_folder_before_the_first_commit() {
    let dir = init_repo();
    let session = open(dir.path());
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    write(dir.path(), "src/one.txt", "one\n");
    write(dir.path(), "src/two.txt", "two\n");
    session.stage("src".into()).unwrap();

    session.unstage("src".into()).unwrap();

    assert!(session.status().unwrap().staged_files.is_empty());
    assert!(dir.path().join("src/one.txt").exists());
}
