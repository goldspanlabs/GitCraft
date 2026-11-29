mod common;
use common::{commit_file, head, init_repo_with_commit, open, rev, run_git, write};
use gitcraft_core::ResetMode;

fn fixture() -> (tempfile::TempDir, Vec<String>) {
    let dir = init_repo_with_commit();
    let mut oids = vec![head(dir.path())];
    // Keep these independent of initial a.txt/b.txt on case-insensitive volumes.
    for name in ["A", "B", "C"] {
        oids.push(commit_file(
            dir.path(),
            &format!("reorder-{name}.txt"),
            &format!("{name}\n"),
            name,
        ));
    }
    (dir, oids)
}
fn subjects(path: &std::path::Path) -> Vec<String> {
    run_git(path, &["log", "--reverse", "--format=%s"])
        .lines()
        .map(str::to_owned)
        .collect()
}

#[test]
fn preview_and_replay_move_in_both_directions_and_undo_redo() {
    for (source_index, anchor_index, expected_order) in [
        (1, 3, vec!["initial", "B", "C", "A"]),
        (3, 0, vec!["initial", "C", "A", "B"]),
    ] {
        let (dir, oids) = fixture();
        let session = open(dir.path());
        let tree = rev(dir.path(), "HEAD^{tree}");
        let preview = session
            .reorder_preview(oids[source_index].clone(), Some(oids[anchor_index].clone()))
            .unwrap();
        assert_eq!(
            preview
                .before
                .iter()
                .map(|c| c.summary.as_str())
                .collect::<Vec<_>>(),
            ["A", "B", "C"]
        );
        assert_eq!(head(dir.path()), oids[3], "preview is read-only");
        let movement = session
            .reorder_commit(preview.moved_oid, preview.after_oid, preview.head)
            .unwrap();
        assert_eq!(subjects(dir.path()), expected_order);
        assert_eq!(rev(dir.path(), "HEAD^{tree}"), tree);
        let reordered = movement.after.clone();
        session
            .undo_head_move(
                reordered.clone(),
                movement.before.oid.clone(),
                ResetMode::Keep,
            )
            .unwrap();
        assert_eq!(head(dir.path()), oids[3]);
        session
            .undo_head_move(movement.before, reordered.oid, ResetMode::Keep)
            .unwrap();
        assert_eq!(subjects(dir.path()), expected_order);
    }
}

#[test]
fn can_move_before_the_root_and_replay_root_in_a_new_position() {
    let (dir, oids) = fixture();
    let session = open(dir.path());
    let tree = rev(dir.path(), "HEAD^{tree}");
    let preview = session.reorder_preview(oids[3].clone(), None).unwrap();
    session
        .reorder_commit(preview.moved_oid, preview.after_oid, preview.head)
        .unwrap();
    assert_eq!(subjects(dir.path()), ["C", "initial", "A", "B"]);
    assert_eq!(rev(dir.path(), "HEAD^{tree}"), tree);
}

#[test]
fn refuses_noops_off_branch_and_stale_destination_without_mutation() {
    let (dir, oids) = fixture();
    let session = open(dir.path());
    for (source, after) in [(1, 0), (3, 3)] {
        assert!(session
            .reorder_preview(oids[source].clone(), Some(oids[after].clone()))
            .unwrap_err()
            .to_string()
            .contains("not change"));
    }
    let preview = session
        .reorder_preview(oids[1].clone(), Some(oids[3].clone()))
        .unwrap();
    run_git(dir.path(), &["checkout", "-b", "other", &oids[0]]);
    let other = commit_file(dir.path(), "other.txt", "other\n", "other");
    run_git(dir.path(), &["checkout", "main"]);
    assert!(session
        .reorder_preview(other, Some(oids[3].clone()))
        .is_err());
    run_git(dir.path(), &["checkout", "-b", "same-tip"]);
    assert!(session
        .reorder_commit(preview.moved_oid, preview.after_oid, preview.head)
        .is_err());
    assert_eq!(head(dir.path()), oids[3]);
}

#[test]
fn published_commits_are_checked_again_after_confirmation() {
    let (dir, oids) = fixture();
    let session = open(dir.path());
    let preview = session
        .reorder_preview(oids[1].clone(), Some(oids[3].clone()))
        .unwrap();
    run_git(
        dir.path(),
        &["update-ref", "refs/remotes/origin/main", &oids[2]],
    );
    assert!(session
        .reorder_commit(preview.moved_oid, preview.after_oid, preview.head)
        .unwrap_err()
        .to_string()
        .contains("unpublished"));
    assert_eq!(head(dir.path()), oids[3]);
}

#[test]
fn refuses_merge_commits_in_the_rewritten_suffix() {
    let (dir, oids) = fixture();
    run_git(dir.path(), &["checkout", "-b", "feature", &oids[0]]);
    commit_file(dir.path(), "side.txt", "side\n", "side");
    run_git(dir.path(), &["checkout", "main"]);
    run_git(dir.path(), &["merge", "--no-edit", "feature"]);
    assert!(open(dir.path())
        .reorder_preview(oids[1].clone(), Some(head(dir.path())))
        .unwrap_err()
        .to_string()
        .contains("linear"));
}

#[test]
fn refuses_dirty_state_even_when_untracked_files_are_hidden() {
    for staged in [false, true] {
        let (dir, oids) = fixture();
        run_git(dir.path(), &["config", "status.showUntrackedFiles", "no"]);
        write(dir.path(), "local.txt", "local\n");
        if staged {
            run_git(dir.path(), &["add", "local.txt"]);
        }
        let before = run_git(dir.path(), &["write-tree"]);
        assert!(open(dir.path())
            .reorder_preview(oids[1].clone(), Some(oids[3].clone()))
            .is_err());
        assert_eq!(run_git(dir.path(), &["write-tree"]), before);
        assert_eq!(head(dir.path()), oids[3]);
    }
}

#[test]
fn user_rebase_config_does_not_squash_or_move_other_refs() {
    let (dir, oids) = fixture();
    for (name, value) in [
        ("rebase.updateRefs", "true"),
        ("rebase.autoSquash", "true"),
        ("rebase.autoStash", "true"),
    ] {
        run_git(dir.path(), &["config", name, value]);
    }
    run_git(dir.path(), &["branch", "saved-B", &oids[2]]);
    let session = open(dir.path());
    let preview = session
        .reorder_preview(oids[1].clone(), Some(oids[3].clone()))
        .unwrap();
    session
        .reorder_commit(preview.moved_oid, preview.after_oid, preview.head)
        .unwrap();
    assert_eq!(rev(dir.path(), "saved-B"), oids[2]);
    assert_eq!(subjects(dir.path()), ["initial", "B", "C", "A"]);
}

#[test]
fn conflicts_can_abort_or_continue_after_reopening_with_undo() {
    for abort in [false, true] {
        let dir = init_repo_with_commit();
        let base = head(dir.path());
        let a = commit_file(dir.path(), "a.txt", "A\n", "A");
        let b = commit_file(dir.path(), "a.txt", "B\n", "B");
        let session = open(dir.path());
        let preview = session.reorder_preview(b.clone(), Some(base)).unwrap();
        assert!(session
            .reorder_commit(preview.moved_oid, preview.after_oid, preview.head)
            .is_err());
        assert!(session.status().unwrap().is_rebasing);
        assert!(session.status().unwrap().has_conflicts);
        if abort {
            session.abort_rebase().unwrap();
        } else {
            drop(session);
            let session = open(dir.path());
            write(dir.path(), "a.txt", "B\n");
            run_git(dir.path(), &["add", "a.txt"]);
            // The next replay may conflict as well. Resolve until the rebase completes.
            let mut finished = None;
            for _ in 0..3 {
                match session.continue_rebase_with_move() {
                    Ok(value) => {
                        finished = value;
                        break;
                    }
                    Err(_) => {
                        write(dir.path(), "a.txt", "A\n");
                        run_git(dir.path(), &["add", "a.txt"]);
                    }
                }
            }
            let movement =
                finished.expect("completed rebase must retain its original HEAD for undo");
            assert_eq!(movement.before.oid, b);
            assert_eq!(subjects(dir.path()), ["initial", "B", "A"]);
            assert_ne!(head(dir.path()), a);
            session
                .undo_head_move(movement.after, movement.before.oid, ResetMode::Keep)
                .unwrap();
        }
        assert_eq!(head(dir.path()), b);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            "B\n"
        );
    }
}

#[test]
fn refuses_ignored_data_in_intermediate_trees() {
    let dir = init_repo_with_commit();
    let a = commit_file(dir.path(), "temporary.txt", "tracked\n", "A");
    run_git(dir.path(), &["rm", "temporary.txt"]);
    run_git(dir.path(), &["commit", "-m", "B"]);
    let c = commit_file(dir.path(), "c.txt", "C\n", "C");
    write(dir.path(), ".git/info/exclude", "temporary.txt\n");
    write(dir.path(), "temporary.txt", "valuable ignored data\n");
    let error = open(dir.path())
        .reorder_preview(a, Some(c.clone()))
        .unwrap_err();
    assert!(error.to_string().contains("Ignored local files"));
    assert_eq!(head(dir.path()), c);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("temporary.txt")).unwrap(),
        "valuable ignored data\n"
    );
}

#[test]
fn execution_rechecks_ignored_files_in_the_base_tree_after_preview() {
    let dir = init_repo_with_commit();
    let base = head(dir.path());
    run_git(dir.path(), &["rm", "a.txt"]);
    run_git(dir.path(), &["commit", "-m", "remove base file"]);
    let top = commit_file(dir.path(), "top.txt", "top\n", "top");
    let session = open(dir.path());
    let preview = session.reorder_preview(top.clone(), Some(base)).unwrap();
    write(dir.path(), ".git/info/exclude", "a.txt\n");
    write(dir.path(), "a.txt", "valuable ignored data\n");
    assert!(session
        .reorder_commit(preview.moved_oid, preview.after_oid, preview.head)
        .unwrap_err()
        .to_string()
        .contains("Ignored local files"));
    assert_eq!(head(dir.path()), top);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "valuable ignored data\n"
    );
}

#[test]
fn preview_refuses_detached_head_and_shallow_history() {
    let (dir, oids) = fixture();
    run_git(dir.path(), &["checkout", "--detach"]);
    assert!(open(dir.path())
        .reorder_preview(oids[1].clone(), Some(oids[3].clone()))
        .unwrap_err()
        .to_string()
        .contains("Check out"));
    run_git(dir.path(), &["checkout", "main"]);
    write(dir.path(), ".git/shallow", &format!("{}\n", oids[2]));
    assert!(open(dir.path())
        .reorder_preview(oids[2].clone(), Some(oids[3].clone()))
        .unwrap_err()
        .to_string()
        .contains("shallow"));
}

#[test]
fn reordering_retains_raw_commit_messages_and_authorship() {
    let (dir, mut oids) = fixture();
    let message = "C\n\n    indented message  \n# keep this\n\n\n";
    write(dir.path(), ".git/test-message", message);
    run_git(
        dir.path(),
        &[
            "commit",
            "--amend",
            "--cleanup=verbatim",
            "--author",
            "Another Author <author@example.test>",
            "-F",
            ".git/test-message",
        ],
    );
    oids[3] = head(dir.path());
    let session = open(dir.path());
    let preview = session
        .reorder_preview(oids[3].clone(), Some(oids[0].clone()))
        .unwrap();
    session
        .reorder_commit(preview.moved_oid, preview.after_oid, preview.head)
        .unwrap();
    let object = run_git(dir.path(), &["cat-file", "commit", "HEAD~2"]);
    assert_eq!(object.split_once("\n\n").unwrap().1, message);
    assert!(object.contains("author Another Author <author@example.test>"));
}

#[test]
fn continuing_a_detached_rebase_still_works_and_reports_undo_position() {
    let dir = init_repo_with_commit();
    run_git(dir.path(), &["checkout", "-b", "feature"]);
    commit_file(dir.path(), "a.txt", "feature\n", "feature");
    run_git(dir.path(), &["checkout", "main"]);
    let original = commit_file(dir.path(), "a.txt", "main\n", "main");
    run_git(dir.path(), &["checkout", "--detach"]);
    let result = std::process::Command::new("git")
        .args(["rebase", "feature"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!result.status.success());
    write(dir.path(), "a.txt", "resolved\n");
    run_git(dir.path(), &["add", "a.txt"]);
    let session = open(dir.path());
    let movement = session.continue_rebase_with_move().unwrap().unwrap();
    assert_eq!(movement.before.oid, original);
    assert!(movement.before.branch.is_none());
    assert!(movement.after.branch.is_none());
    assert!(!session.status().unwrap().is_rebasing);
}

#[test]
fn detached_interactive_rebase_is_not_complete_when_continue_stops_at_break() {
    let (dir, oids) = fixture();
    run_git(dir.path(), &["checkout", "--detach"]);
    let todo = format!(
        "edit {}\nbreak\npick {}\npick {}\npick {}\n",
        oids[0], oids[1], oids[2], oids[3]
    );
    let result = std::process::Command::new("git")
        .args([
            "rebase",
            "--interactive",
            "--force-rebase",
            "--root",
            "--no-update-refs",
        ])
        .env(
            "GIT_SEQUENCE_EDITOR",
            "sh -c 'printf \"%s\" \"$TEST_REORDER_TODO\" > \"$1\"' --",
        )
        .env("TEST_REORDER_TODO", todo)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let session = open(dir.path());
    assert!(session.status().unwrap().is_rebasing);
    assert!(
        session.continue_rebase_with_move().unwrap().is_none(),
        "break is a pause, not an undoable completion"
    );
    assert!(session.status().unwrap().is_rebasing);
    drop(session);
    let session = open(dir.path());
    let movement = session.continue_rebase_with_move().unwrap().unwrap();
    assert!(!session.status().unwrap().is_rebasing);
    assert_eq!(movement.before.oid, oids[3]);
    assert!(movement.after.branch.is_none());
    session
        .undo_head_move(movement.after, movement.before.oid, ResetMode::Keep)
        .unwrap();
    assert_eq!(head(dir.path()), oids[3]);
}

#[test]
fn reordering_allows_noncolliding_siblings_in_ignored_directories() {
    let dir = init_repo_with_commit();
    let root = head(dir.path());
    std::fs::create_dir(dir.path().join("cache")).unwrap();
    let a = commit_file(dir.path(), "cache/tracked.txt", "tracked\n", "A");
    run_git(dir.path(), &["rm", "cache/tracked.txt"]);
    run_git(dir.path(), &["commit", "-m", "B"]);
    let c = commit_file(dir.path(), "c.txt", "C\n", "C");
    std::fs::create_dir_all(dir.path().join("cache")).unwrap();
    write(dir.path(), ".git/info/exclude", "cache/\n");
    write(dir.path(), "cache/local.txt", "keep local\n");
    let session = open(dir.path());
    // Moving C before A replays A's tree with cache/tracked.txt alongside cache/local.txt.
    let preview = session.reorder_preview(c, Some(root)).unwrap();
    assert_eq!(preview.before[0].oid_hex, a);
    session
        .reorder_commit(preview.moved_oid, preview.after_oid, preview.head)
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.path().join("cache/local.txt")).unwrap(),
        "keep local\n"
    );
}

#[test]
fn each_reorder_plan_scans_ignored_paths_once_and_skips_empty_tree_checks() {
    let trace_dir = tempfile::tempdir().unwrap();
    let trace_path = trace_dir.path().join("git-trace.log");
    // Run the existing two-direction regression in an isolated child so GIT_TRACE cannot
    // affect other tests. Each direction runs one preview and one execution plan.
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "preview_and_replay_move_in_both_directions_and_undo_redo",
        ])
        .env("GIT_TRACE", &trace_path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let trace = std::fs::read_to_string(trace_path).unwrap();
    assert_eq!(
        trace
            .lines()
            .filter(|line| line.contains("built-in: git ls-files --others --ignored"))
            .count(),
        4,
        "one ignored scan per plan"
    );
    assert_eq!(
        trace
            .lines()
            .filter(|line| line.contains("built-in: git ls-tree"))
            .count(),
        0,
        "no tree collision queries when there are no ignored paths"
    );
}

#[test]
fn ignored_hard_link_backup_does_not_block_unrelated_reorder() {
    let (dir, oids) = fixture();
    write(dir.path(), ".git/info/exclude", "backup.txt\n");
    std::fs::hard_link(dir.path().join("a.txt"), dir.path().join("backup.txt")).unwrap();
    let session = open(dir.path());
    let preview = session
        .reorder_preview(oids[1].clone(), Some(oids[3].clone()))
        .unwrap();
    let movement = session
        .reorder_commit(preview.moved_oid, preview.after_oid, preview.head)
        .unwrap();
    assert_eq!(subjects(dir.path()), ["initial", "B", "C", "A"]);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("backup.txt")).unwrap(),
        "alpha\n"
    );
    session
        .undo_head_move(movement.after, movement.before.oid, ResetMode::Keep)
        .unwrap();
    assert_eq!(head(dir.path()), oids[3]);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("backup.txt")).unwrap(),
        "alpha\n"
    );
}
