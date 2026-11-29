mod common;
use common::*;
use gitcraft_core::DropIntegration;

#[test]
fn cherry_pick_preserves_ignored_local_data() {
    let d = init_repo_with_commit();
    let p = d.path();
    run_git(p, &["checkout", "-b", "feature"]);
    let source = commit_file(p, "private.txt", "incoming\n", "incoming");
    run_git(p, &["checkout", "main"]);
    write(p, ".git/info/exclude", "private.txt\n");
    write(p, "private.txt", "valuable ignored\n");
    let s = open(p);
    let before = s.head_position().unwrap();
    assert!(s
        .integrate_drop(source, None, DropIntegration::CherryPick, before.clone())
        .is_err());
    assert_eq!(s.head_position().unwrap(), before);
    assert!(!s.status().unwrap().is_cherry_picking);
    assert_eq!(
        std::fs::read_to_string(p.join("private.txt")).unwrap(),
        "valuable ignored\n"
    );
}

#[test]
fn directory_rename_destinations_are_checked_before_merge_and_rebase() {
    for action in [DropIntegration::Merge, DropIntegration::Rebase] {
        let d = init_repo_with_commit();
        let p = d.path();
        std::fs::create_dir(p.join("old")).unwrap();
        commit_file(p, "old/f.txt", "base\n", "base directory");
        run_git(p, &["checkout", "-b", "feature"]);
        run_git(p, &["mv", "old", "new"]);
        run_git(p, &["commit", "-m", "rename directory"]);
        let source = head(p);
        run_git(p, &["checkout", "main"]);
        commit_file(p, "old/local.txt", "tracked local\n", "local addition");
        std::fs::create_dir(p.join("new")).unwrap();
        write(p, ".git/info/exclude", "new/\n");
        write(p, "new/local.txt", "valuable ignored\n");
        let s = open(p);
        let before = s.head_position().unwrap();
        let result = s.integrate_drop(source, None, action, before.clone());
        assert!(result.is_err());
        assert_eq!(s.head_position().unwrap(), before);
        assert!(!s.status().unwrap().is_merging && !s.status().unwrap().is_rebasing);
        assert_eq!(
            std::fs::read_to_string(p.join("new/local.txt")).unwrap(),
            "valuable ignored\n",
            "ignored content lost for {action:?}"
        );
    }
}

#[test]
fn continued_rebase_with_other_ref_updates_does_not_offer_head_only_undo() {
    let d = init_repo_with_commit();
    let p = d.path();
    run_git(p, &["checkout", "-b", "feature"]);
    let source = commit_file(p, "a.txt", "upstream\n", "upstream");
    run_git(p, &["checkout", "main"]);
    commit_file(p, "a.txt", "local\n", "local A");
    commit_file(p, "b-local.txt", "B\n", "local B");
    run_git(p, &["branch", "saved-B"]);
    commit_file(p, "c-local.txt", "C\n", "local C");
    run_git(p, &["config", "rebase.updateRefs", "true"]);
    let original_other = rev(p, "saved-B");
    let s = open(p);
    // Start outside the app: all app rebase entry points now disable update-refs.
    let result = std::process::Command::new("git")
        .args(["rebase", &source])
        .current_dir(p)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(s.status().unwrap().is_rebasing);
    write(p, "a.txt", "resolved\n");
    run_git(p, &["add", "a.txt"]);
    let movement = s.continue_rebase_with_move().unwrap();
    assert!(
        movement.is_none(),
        "a HEAD-only undo cannot restore other updated branch refs"
    );
    assert_ne!(rev(p, "saved-B"), original_other);
    assert!(!s.status().unwrap().is_rebasing);
}

#[test]
fn reorder_preserves_ignored_data_at_synthesized_rename_destinations() {
    let d = init_repo_with_commit();
    let p = d.path();
    std::fs::create_dir(p.join("old")).unwrap();
    commit_file(p, "old/f.txt", "base\n", "base directory");
    let a = commit_file(p, "old/local.txt", "tracked local\n", "local addition");
    std::fs::create_dir(p.join("new")).unwrap();
    run_git(p, &["mv", "old/f.txt", "new/f.txt"]);
    run_git(p, &["commit", "-m", "rename file"]);
    let b = head(p);
    write(p, ".git/info/exclude", "new/local.txt\n");
    write(p, "new/local.txt", "valuable ignored\n");
    let s = open(p);
    let before = s.head_position().unwrap();
    assert!(s.reorder_preview(a, Some(b)).is_err());
    assert_eq!(s.head_position().unwrap(), before);
    assert!(!s.status().unwrap().is_rebasing);
    assert_eq!(
        std::fs::read_to_string(p.join("new/local.txt")).unwrap(),
        "valuable ignored\n"
    );
}

#[test]
fn each_continue_checks_effective_paths_after_conflict_resolution() {
    for rename_risk in [false, true] {
        let dir = init_repo_with_commit();
        let path = dir.path();
        std::fs::create_dir(path.join("old")).unwrap();
        commit_file(path, "old/f.txt", "base\n", "base directory");
        run_git(path, &["checkout", "-b", "feature"]);
        if rename_risk {
            std::fs::create_dir(path.join("new")).unwrap();
            run_git(path, &["mv", "old/f.txt", "new/f.txt"]);
        }
        write(path, "a.txt", "upstream\n");
        run_git(path, &["add", "-A"]);
        run_git(path, &["commit", "-m", "upstream"]);
        let source = head(path);
        run_git(path, &["checkout", "main"]);
        commit_file(path, "a.txt", "local\n", "first conflict");
        commit_file(
            path,
            if rename_risk {
                "old/local.txt"
            } else {
                "extra.txt"
            },
            "local addition\n",
            "remaining replay",
        );
        let original = head(path);
        let ignored = if rename_risk {
            std::fs::create_dir(path.join("new")).unwrap();
            "new/local.txt"
        } else {
            "scratch.txt"
        };
        write(path, ".git/info/exclude", &format!("{ignored}\n"));
        write(path, ignored, "valuable ignored data\n");
        let session = open(path);
        assert!(session
            .integrate_drop(
                source,
                None,
                DropIntegration::Rebase,
                session.head_position().unwrap()
            )
            .is_err());
        assert!(session.status().unwrap().has_conflicts);
        write(path, "a.txt", "resolved\n");
        run_git(path, &["add", "a.txt"]);
        let paused = head(path);
        let index = run_git(path, &["write-tree"]);
        let result = session.continue_rebase_with_move();
        if rename_risk {
            assert!(result
                .unwrap_err()
                .to_string()
                .contains("Ignored local files"));
            assert_eq!(head(path), paused);
            assert_eq!(run_git(path, &["write-tree"]), index);
            assert!(session.status().unwrap().is_rebasing);
            session.abort_rebase().unwrap();
        } else {
            let movement = result.unwrap().unwrap();
            session
                .undo_head_move(
                    movement.after,
                    movement.before.oid,
                    gitcraft_core::ResetMode::Keep,
                )
                .unwrap();
        }
        assert_eq!(head(path), original);
        assert_eq!(
            std::fs::read_to_string(path.join(ignored)).unwrap(),
            "valuable ignored data\n"
        );
    }
}

#[test]
fn cherry_pick_does_not_block_ignored_paths_unchanged_by_the_picked_commit() {
    let dir = init_repo_with_commit();
    let path = dir.path();
    run_git(path, &["checkout", "-b", "feature"]);
    commit_file(
        path,
        "private.txt",
        "earlier tracked content\n",
        "earlier commit",
    );
    let source = commit_file(path, "unrelated.txt", "picked content\n", "pick only this");
    run_git(path, &["checkout", "main"]);
    write(path, ".git/info/exclude", "private.txt\n");
    write(path, "private.txt", "valuable ignored\n");
    let session = open(path);
    session
        .integrate_drop(
            source,
            None,
            DropIntegration::CherryPick,
            session.head_position().unwrap(),
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(path.join("private.txt")).unwrap(),
        "valuable ignored\n"
    );
    assert_eq!(
        std::fs::read_to_string(path.join("unrelated.txt")).unwrap(),
        "picked content\n"
    );
}

#[test]
fn root_cherry_pick_previews_its_effective_tree() {
    let dir = init_repo_with_commit();
    let path = dir.path();
    run_git(path, &["checkout", "--orphan", "root-source"]);
    run_git(path, &["rm", "-rf", "."]);
    let source = commit_file(path, "private.txt", "root content\n", "root commit");
    run_git(path, &["checkout", "main"]);
    write(path, ".git/info/exclude", "private.txt\n");
    write(path, "private.txt", "valuable ignored\n");
    let session = open(path);
    let before = session.head_position().unwrap();
    assert!(session
        .integrate_drop(source, None, DropIntegration::CherryPick, before.clone())
        .unwrap_err()
        .to_string()
        .contains("Ignored local files"));
    assert_eq!(session.head_position().unwrap(), before);
    assert_eq!(
        std::fs::read_to_string(path.join("private.txt")).unwrap(),
        "valuable ignored\n"
    );
}

#[test]
fn structural_conflicts_refuse_ignored_data_before_integration_on_either_side() {
    for action in [
        DropIntegration::CherryPick,
        DropIntegration::Rebase,
        DropIntegration::Merge,
    ] {
        for source_is_file in [false, true] {
            let dir = init_repo_with_commit();
            let path = dir.path();
            let add_side = |is_file: bool| {
                if is_file {
                    commit_file(path, "dir", "file content\n", "file side");
                } else {
                    std::fs::create_dir(path.join("dir")).unwrap();
                    commit_file(path, "dir/child", "directory content\n", "directory side");
                }
            };
            run_git(path, &["checkout", "-b", "feature"]);
            add_side(source_is_file);
            let source = head(path);
            run_git(path, &["checkout", "main"]);
            add_side(!source_is_file);
            // Actual Git conflict filenames use HEAD on one side and an operation-
            // specific commit label on the other. Neither is the synthetic preview ID.
            let incoming = format!("dir~{} (file side)", &source[..7]);
            write(path, ".git/info/exclude", "dir~*\n");
            for name in ["dir~HEAD", incoming.as_str()] {
                write(path, name, "valuable ignored data\n");
            }
            let session = open(path);
            let before = session.head_position().unwrap();
            let index = run_git(path, &["write-tree"]);
            let error = session
                .integrate_drop(source, None, action, before.clone())
                .unwrap_err();
            assert!(
                error.to_string().contains("Structural conflicts")
                    || (action == DropIntegration::Merge
                        && error.to_string().contains("Ignored local files")),
                "{action:?}: {error}"
            );
            assert_eq!(session.head_position().unwrap(), before);
            assert_eq!(run_git(path, &["write-tree"]), index);
            let status = session.status().unwrap();
            assert!(!status.is_rebasing && !status.is_merging && !status.is_cherry_picking);
            for name in ["dir~HEAD", incoming.as_str()] {
                assert_eq!(
                    std::fs::read_to_string(path.join(name)).unwrap(),
                    "valuable ignored data\n"
                );
            }
        }
    }
}

#[test]
fn rebase_continue_refuses_label_dependent_conflict_paths() {
    let dir = init_repo_with_commit();
    let path = dir.path();
    run_git(path, &["checkout", "-b", "feature"]);
    commit_file(path, "a.txt", "upstream\n", "upstream conflict");
    std::fs::create_dir(path.join("dir")).unwrap();
    let source = commit_file(path, "dir/child", "directory content\n", "directory side");
    run_git(path, &["checkout", "main"]);
    commit_file(path, "a.txt", "local\n", "first conflict");
    let file = commit_file(path, "dir", "file content\n", "file side");
    let original = head(path);
    let ignored = format!("dir~{} (file side)", &file[..7]);
    write(path, ".git/info/exclude", "dir~*\n");
    write(path, &ignored, "valuable ignored data\n");
    let session = open(path);
    assert!(session
        .integrate_drop(
            source,
            None,
            DropIntegration::Rebase,
            session.head_position().unwrap()
        )
        .is_err());
    assert!(session.status().unwrap().has_conflicts);
    write(path, "a.txt", "resolved\n");
    run_git(path, &["add", "a.txt"]);
    let paused = head(path);
    let index = run_git(path, &["write-tree"]);
    let error = session.continue_rebase_with_move().unwrap_err();
    assert!(
        error.to_string().contains("Structural conflicts"),
        "{error}"
    );
    assert_eq!(head(path), paused);
    assert_eq!(run_git(path, &["write-tree"]), index);
    assert!(session.status().unwrap().is_rebasing);
    assert_eq!(
        std::fs::read_to_string(path.join(&ignored)).unwrap(),
        "valuable ignored data\n"
    );
    session.abort_rebase().unwrap();
    assert_eq!(head(path), original);
    assert_eq!(
        std::fs::read_to_string(path.join(ignored)).unwrap(),
        "valuable ignored data\n"
    );
}

#[test]
fn reorder_refuses_label_dependent_conflict_paths() {
    let dir = init_repo_with_commit();
    let path = dir.path();
    let file = commit_file(path, "dir", "file content\n", "file side");
    run_git(path, &["rm", "dir"]);
    std::fs::create_dir(path.join("dir")).unwrap();
    let directory = commit_file(path, "dir/child", "directory content\n", "directory side");
    write(path, ".git/info/exclude", "dir~*\n");
    write(path, "dir~HEAD", "valuable ignored data\n");
    let session = open(path);
    let before = session.head_position().unwrap();
    let index = run_git(path, &["write-tree"]);
    let error = session.reorder_preview(file, Some(directory)).unwrap_err();
    assert!(
        error.to_string().contains("Structural conflicts"),
        "{error}"
    );
    assert_eq!(session.head_position().unwrap(), before);
    assert_eq!(run_git(path, &["write-tree"]), index);
    assert!(!session.status().unwrap().is_rebasing);
    assert_eq!(
        std::fs::read_to_string(path.join("dir~HEAD")).unwrap(),
        "valuable ignored data\n"
    );
}
