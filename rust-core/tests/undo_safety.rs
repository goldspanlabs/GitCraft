//! Undo/redo must preserve local bytes or refuse without changing repository state.
mod common;
use common::*;
use gitcraft_core::{HeadMove, MergeType, ResetMode};
use std::{fs, path::Path};

fn replay(
    session: &gitcraft_core::RepoSession,
    moved: &HeadMove,
    redo: bool,
) -> Result<(), gitcraft_core::GitCraftError> {
    let (expected, target) = if redo {
        (&moved.before, &moved.after)
    } else {
        (&moved.after, &moved.before)
    };
    session.undo_head_move(expected.clone(), target.oid.clone(), ResetMode::Keep)
}

fn state(dir: &Path) -> (String, String, String) {
    (
        run_git(dir, &["show-ref"]),
        run_git(dir, &["ls-files", "--stage"]),
        run_git(dir, &["symbolic-ref", "-q", "HEAD"]),
    )
}

#[test]
fn redo_preserves_unrelated_edits_and_refuses_staging_until_retried() {
    let dir = init_repo_with_commit();
    run_git(dir.path(), &["checkout", "-b", "source"]);
    let picked = commit_file(dir.path(), "picked.txt", "picked\n", "pick");
    run_git(dir.path(), &["checkout", "main"]);
    let session = open(dir.path());
    let moved = session.cherry_pick(picked).unwrap().unwrap();
    replay(&session, &moved, false).unwrap();
    write(dir.path(), "b.txt", "local bytes\n");
    run_git(dir.path(), &["add", "b.txt"]);
    let before = state(dir.path());
    assert!(replay(&session, &moved, true).is_err());
    assert_eq!(state(dir.path()), before);
    assert_eq!(
        fs::read(dir.path().join("b.txt")).unwrap(),
        b"local bytes\n"
    );
    run_git(dir.path(), &["reset", "--", "b.txt"]);
    replay(&session, &moved, true).unwrap();
    assert_eq!(head(dir.path()), moved.after.oid);
    assert_eq!(
        fs::read(dir.path().join("b.txt")).unwrap(),
        b"local bytes\n"
    );
}

#[test]
fn redo_and_checkout_refuse_untracked_and_ignored_file_directory_collisions() {
    for checkout in [false, true] {
        for ignored in [false, true] {
            for directory in [false, true] {
                let dir = init_repo_with_commit();
                run_git(dir.path(), &["checkout", "-b", "source"]);
                let target = commit_file(dir.path(), "collision", "committed\n", "target");
                run_git(dir.path(), &["checkout", "main"]);
                let session = open(dir.path());
                let moved = if checkout {
                    session.checkout_branch("source".into()).unwrap().unwrap()
                } else {
                    session.cherry_pick(target).unwrap().unwrap()
                };
                if checkout {
                    session
                        .undo_checkout(moved.after.clone(), moved.before.clone())
                        .unwrap();
                } else {
                    replay(&session, &moved, false).unwrap();
                }
                if ignored {
                    write(dir.path(), ".git/info/exclude", "collision\n");
                }
                let local = if directory {
                    fs::create_dir(dir.path().join("collision")).unwrap();
                    "collision/local.txt"
                } else {
                    "collision"
                };
                write(dir.path(), local, "valuable local bytes\n");
                let before = state(dir.path());
                let result = if checkout {
                    session.undo_checkout(moved.before.clone(), moved.after.clone())
                } else {
                    replay(&session, &moved, true)
                };
                assert!(
                    result.is_err(),
                    "checkout={checkout}, ignored={ignored}, directory={directory}"
                );
                assert_eq!(state(dir.path()), before);
                assert_eq!(
                    fs::read(dir.path().join(local)).unwrap(),
                    b"valuable local bytes\n"
                );
            }
        }
    }
}

#[test]
fn stale_branch_and_tag_undo_redo_leave_external_refs_and_config_alone() {
    for tag in [false, true] {
        let dir = init_repo_with_commit();
        let old = head(dir.path());
        let new = commit_file(dir.path(), "new.txt", "new\n", "new");
        let session = open(dir.path());
        let moved = if tag {
            session
                .create_tag(
                    "saved".into(),
                    Some(old.clone()),
                    Some("annotation".into()),
                    false,
                )
                .unwrap()
                .unwrap()
        } else {
            session
                .create_branch("saved".into(), Some(old.clone()), false)
                .unwrap()
                .unwrap()
        };
        run_git(dir.path(), &["update-ref", &moved.full_ref, &new]);
        run_git(
            dir.path(),
            &["config", "branch.saved.description", "external"],
        );
        let before = state(dir.path());
        assert!(session
            .undo_ref_move(
                moved.after_oid.clone(),
                moved.full_ref.clone(),
                None,
                moved.branch_config.clone()
            )
            .is_err());
        assert_eq!(state(dir.path()), before);
        // Redo of creation expects the ref to be absent: an externally recreated ref wins.
        assert!(session
            .undo_ref_move(
                None,
                moved.full_ref.clone(),
                moved.after_oid,
                moved.branch_config
            )
            .is_err());
        assert_eq!(state(dir.path()), before);
        assert_eq!(
            run_git(dir.path(), &["config", "branch.saved.description"]).trim(),
            "external"
        );
    }
}

#[test]
fn head_and_ref_lock_failures_preserve_state_and_allow_retry() {
    let dir = init_repo_with_commit();
    let first = head(dir.path());
    commit_file(dir.path(), "new.txt", "new\n", "new");
    let session = open(dir.path());
    let moved = session.reset_to(first, ResetMode::Soft).unwrap().unwrap();
    for lock in [".git/index.lock", ".git/refs/heads/main.lock"] {
        let before = state(dir.path());
        write(dir.path(), lock, "locked");
        assert!(session
            .undo_head_move(
                moved.after.clone(),
                moved.before.oid.clone(),
                ResetMode::Mixed
            )
            .is_err());
        assert_eq!(state(dir.path()), before);
        assert_eq!(fs::read(dir.path().join("new.txt")).unwrap(), b"new\n");
        fs::remove_file(dir.path().join(lock)).unwrap();
    }
    session
        .undo_head_move(moved.after, moved.before.oid, ResetMode::Mixed)
        .unwrap();
    let created = session
        .create_branch("saved".into(), None, false)
        .unwrap()
        .unwrap();
    write(dir.path(), ".git/refs/heads/saved.lock", "locked");
    let before = state(dir.path());
    assert!(session
        .undo_ref_move(
            created.after_oid.clone(),
            created.full_ref.clone(),
            None,
            vec![]
        )
        .is_err());
    assert_eq!(state(dir.path()), before);
    fs::remove_file(dir.path().join(".git/refs/heads/saved.lock")).unwrap();
    session
        .undo_ref_move(created.after_oid, created.full_ref, None, vec![])
        .unwrap();
}

#[test]
fn detached_checkout_and_commit_round_trip_restore_exact_positions() {
    let dir = init_repo_with_commit();
    let first = head(dir.path());
    commit_file(dir.path(), "later", "later\n", "later");
    let session = open(dir.path());
    let moved = session.checkout_branch(first).unwrap().unwrap();
    assert!(moved.after.branch.is_none());
    for _ in 0..3 {
        session
            .undo_checkout(moved.after.clone(), moved.before.clone())
            .unwrap();
        assert_eq!(session.head_position().unwrap(), moved.before);
        session
            .undo_checkout(moved.before.clone(), moved.after.clone())
            .unwrap();
        assert_eq!(session.head_position().unwrap(), moved.after);
    }
    write(dir.path(), "detached", "local\n");
    session.stage_all().unwrap();
    let committed = session
        .commit_with_options("detached".into(), false, false)
        .unwrap()
        .unwrap();
    session
        .undo_head_move(
            committed.after.clone(),
            committed.before.oid.clone(),
            ResetMode::Soft,
        )
        .unwrap();
    assert_eq!(session.head_position().unwrap(), committed.before);
    session
        .undo_head_move(
            committed.before,
            committed.after.oid.clone(),
            ResetMode::Soft,
        )
        .unwrap();
    assert_eq!(session.head_position().unwrap(), committed.after);
    assert_eq!(fs::read(dir.path().join("detached")).unwrap(), b"local\n");
}

#[test]
fn merge_config_cannot_suppress_the_commit_required_for_undo() {
    for option in ["--no-commit", "--squash"] {
        let dir = init_repo_with_commit();
        run_git(dir.path(), &["checkout", "-b", "source"]);
        commit_file(dir.path(), "source", "source\n", "source");
        run_git(dir.path(), &["checkout", "main"]);
        commit_file(dir.path(), "local", "local\n", "local");
        run_git(dir.path(), &["config", "branch.main.mergeOptions", option]);
        let session = open(dir.path());
        let moved = session
            .merge_commit("source".into(), MergeType::Default)
            .unwrap()
            .expect("merge must record its HEAD move");
        assert_eq!(
            run_git(dir.path(), &["rev-list", "--parents", "-n", "1", "HEAD"])
                .split_whitespace()
                .count(),
            3
        );
        replay(&session, &moved, false).unwrap();
        assert!(!dir.path().join("source").exists());
        replay(&session, &moved, true).unwrap();
        assert_eq!(fs::read(dir.path().join("source")).unwrap(), b"source\n");
    }
}

#[test]
fn rebase_update_refs_does_not_move_other_branches_outside_the_undo_record() {
    let dir = init_repo_with_commit();
    run_git(dir.path(), &["checkout", "-b", "source"]);
    let onto = commit_file(dir.path(), "source", "source\n", "source");
    run_git(dir.path(), &["checkout", "main"]);
    let original = commit_file(dir.path(), "local", "local\n", "local");
    run_git(dir.path(), &["branch", "saved"]);
    run_git(dir.path(), &["config", "rebase.updateRefs", "true"]);
    let session = open(dir.path());
    let moved = session.rebase_onto(onto).unwrap().unwrap();
    assert_eq!(rev(dir.path(), "saved"), original);
    replay(&session, &moved, false).unwrap();
    assert_eq!(rev(dir.path(), "saved"), original);
    replay(&session, &moved, true).unwrap();
    assert_eq!(rev(dir.path(), "saved"), original);
}

#[test]
fn redo_refuses_an_overlapping_tracked_edit_and_can_be_retried() {
    let dir = init_repo_with_commit();
    run_git(dir.path(), &["checkout", "-b", "source"]);
    let picked = commit_file(dir.path(), "a.txt", "picked\n", "pick");
    run_git(dir.path(), &["checkout", "main"]);
    let session = open(dir.path());
    let moved = session.cherry_pick(picked).unwrap().unwrap();
    replay(&session, &moved, false).unwrap();
    write(dir.path(), "a.txt", "valuable edit\n");
    let before = state(dir.path());
    assert!(replay(&session, &moved, true).is_err());
    assert_eq!(state(dir.path()), before);
    assert_eq!(
        fs::read(dir.path().join("a.txt")).unwrap(),
        b"valuable edit\n"
    );
    run_git(dir.path(), &["checkout", "--", "a.txt"]);
    replay(&session, &moved, true).unwrap();
    assert_eq!(head(dir.path()), moved.after.oid);
}

#[test]
fn checkout_redo_refuses_a_branch_claimed_by_another_worktree() {
    let dir = init_repo_with_commit();
    run_git(dir.path(), &["branch", "other"]);
    let session = open(dir.path());
    let moved = session.checkout_branch("other".into()).unwrap().unwrap();
    session
        .undo_checkout(moved.after.clone(), moved.before.clone())
        .unwrap();
    let sibling = tempfile::tempdir().unwrap();
    run_git(
        dir.path(),
        &[
            "worktree",
            "add",
            sibling.path().join("wt").to_str().unwrap(),
            "other",
        ],
    );
    let before = state(dir.path());
    assert!(session.undo_checkout(moved.before, moved.after).is_err());
    assert_eq!(state(dir.path()), before);
}

#[test]
fn repeated_branch_and_annotated_tag_cycles_restore_exact_objects_and_config() {
    let dir = init_repo_with_commit();
    run_git(dir.path(), &["branch", "saved"]);
    run_git(
        dir.path(),
        &["config", "--add", "branch.saved.merge", "refs/heads/a"],
    );
    run_git(
        dir.path(),
        &["config", "--add", "branch.saved.merge", "refs/heads/b"],
    );
    let config = run_git(
        dir.path(),
        &["config", "--get-regexp", "^branch\\.saved\\."],
    );
    let session = open(dir.path());
    let deleted = session
        .delete_branch("saved".into(), false)
        .unwrap()
        .unwrap();
    let tag = session
        .create_tag("v1".into(), None, Some("annotation\n\nbody".into()), false)
        .unwrap()
        .unwrap();
    let tag_oid = tag.after_oid.clone().unwrap();
    let tag_bytes = run_git(dir.path(), &["cat-file", "tag", &tag_oid]);
    for _ in 0..3 {
        session
            .undo_ref_move(
                None,
                deleted.full_ref.clone(),
                deleted.before_oid.clone(),
                deleted.branch_config.clone(),
            )
            .unwrap();
        assert_eq!(
            run_git(
                dir.path(),
                &["config", "--get-regexp", "^branch\\.saved\\."]
            ),
            config
        );
        session
            .undo_ref_move(
                deleted.before_oid.clone(),
                deleted.full_ref.clone(),
                None,
                deleted.branch_config.clone(),
            )
            .unwrap();
        session
            .undo_ref_move(tag.after_oid.clone(), tag.full_ref.clone(), None, vec![])
            .unwrap();
        session
            .undo_ref_move(None, tag.full_ref.clone(), tag.after_oid.clone(), vec![])
            .unwrap();
        assert_eq!(rev(dir.path(), "refs/tags/v1"), tag_oid);
        assert_eq!(
            run_git(dir.path(), &["cat-file", "tag", "refs/tags/v1"]),
            tag_bytes
        );
    }
}

#[test]
fn executable_modes_symlinks_and_dirty_submodules_survive_round_trips() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let child = init_repo_with_commit();
    let dir = init_repo_with_commit();
    run_git(
        dir.path(),
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            child.path().to_str().unwrap(),
            "module",
        ],
    );
    run_git(dir.path(), &["commit", "-m", "add module"]);
    run_git(dir.path(), &["checkout", "-b", "source"]);
    write(dir.path(), "script", "#!/bin/sh\nexit 0\n");
    fs::set_permissions(dir.path().join("script"), fs::Permissions::from_mode(0o755)).unwrap();
    symlink("a.txt", dir.path().join("link")).unwrap();
    run_git(dir.path(), &["add", "script", "link"]);
    run_git(dir.path(), &["commit", "-m", "special paths"]);
    let picked = head(dir.path());
    run_git(dir.path(), &["checkout", "main"]);
    write(dir.path(), "module/a.txt", "dirty module\n");
    let module_head = head(&dir.path().join("module"));
    let session = open(dir.path());
    let moved = session.cherry_pick(picked).unwrap().unwrap();
    let index = run_git(dir.path(), &["ls-files", "--stage"]);
    for _ in 0..2 {
        replay(&session, &moved, false).unwrap();
        assert!(!dir.path().join("script").exists());
        assert!(fs::symlink_metadata(dir.path().join("link")).is_err());
        replay(&session, &moved, true).unwrap();
        assert_eq!(run_git(dir.path(), &["ls-files", "--stage"]), index);
        assert_eq!(
            fs::read_link(dir.path().join("link")).unwrap(),
            Path::new("a.txt")
        );
        assert_ne!(
            fs::metadata(dir.path().join("script"))
                .unwrap()
                .permissions()
                .mode()
                & 0o111,
            0
        );
        assert_eq!(head(&dir.path().join("module")), module_head);
        assert_eq!(
            fs::read(dir.path().join("module/a.txt")).unwrap(),
            b"dirty module\n"
        );
    }
}

#[test]
fn ignored_file_blocking_a_target_directory_is_preserved_but_siblings_are_allowed() {
    for checkout in [false, true] {
        let dir = init_repo_with_commit();
        run_git(dir.path(), &["checkout", "-b", "source"]);
        fs::create_dir(dir.path().join("build")).unwrap();
        let target = commit_file(dir.path(), "build/committed", "committed\n", "directory");
        run_git(dir.path(), &["checkout", "main"]);
        let session = open(dir.path());
        let moved = if checkout {
            session.checkout_branch("source".into()).unwrap().unwrap()
        } else {
            session.cherry_pick(target).unwrap().unwrap()
        };
        if checkout {
            session
                .undo_checkout(moved.after.clone(), moved.before.clone())
                .unwrap();
        } else {
            replay(&session, &moved, false).unwrap();
        }
        write(dir.path(), ".git/info/exclude", "build\n");
        write(dir.path(), "build", "valuable ignored file\n");
        let before = state(dir.path());
        let attempt = || {
            if checkout {
                session.undo_checkout(moved.before.clone(), moved.after.clone())
            } else {
                replay(&session, &moved, true)
            }
        };
        assert!(attempt().is_err());
        assert_eq!(state(dir.path()), before);
        assert_eq!(
            fs::read(dir.path().join("build")).unwrap(),
            b"valuable ignored file\n"
        );
        fs::remove_file(dir.path().join("build")).unwrap();
        fs::create_dir(dir.path().join("build")).unwrap();
        write(dir.path(), "build/cache", "keep cache\n");
        attempt().unwrap();
        assert_eq!(
            fs::read(dir.path().join("build/cache")).unwrap(),
            b"keep cache\n"
        );
        assert_eq!(
            fs::read(dir.path().join("build/committed")).unwrap(),
            b"committed\n"
        );
    }
}

#[test]
fn remote_tags_return_no_local_undo_and_report_partial_failure() {
    let dir = init_repo_with_commit();
    let remote = tempfile::tempdir().unwrap();
    run_git(remote.path(), &["init", "--bare", "-b", "main"]);
    run_git(
        dir.path(),
        &["remote", "add", "origin", remote.path().to_str().unwrap()],
    );
    let session = open(dir.path());
    assert!(session
        .create_tag("published".into(), None, None, true)
        .unwrap()
        .is_none());
    assert_eq!(rev(remote.path(), "refs/tags/published"), head(dir.path()));
    assert!(session
        .delete_tag("published".into(), true)
        .unwrap()
        .is_none());
    assert!(session.ref_oid("refs/tags/published".into()).is_none());
    run_git(
        dir.path(),
        &[
            "remote",
            "set-url",
            "origin",
            remote.path().join("missing").to_str().unwrap(),
        ],
    );
    assert!(session
        .create_tag("local-only".into(), None, None, true)
        .is_err());
    assert_eq!(
        session.ref_oid("refs/tags/local-only".into()),
        Some(head(dir.path()))
    );
    // A failed remote deletion likewise leaves the local deletion completed.
    assert!(session.delete_tag("local-only".into(), true).is_err());
    assert!(session.ref_oid("refs/tags/local-only".into()).is_none());
}

#[test]
fn a_preexisting_head_ref_lock_cannot_partially_apply_keep_undo() {
    let dir = init_repo_with_commit();
    let first = head(dir.path());
    let session = open(dir.path());
    write(dir.path(), "new.txt", "committed bytes\n");
    session.stage_all().unwrap();
    let moved = session.commit("add new file".into()).unwrap().unwrap();
    for lock in [
        ".git/refs/heads/main.lock",
        ".git/HEAD.lock",
        ".git/index.lock",
    ] {
        write(dir.path(), lock, "locked");
        let before = state(dir.path());
        assert!(replay(&session, &moved, false).is_err());
        assert_eq!(state(dir.path()), before);
        assert_eq!(
            fs::read(dir.path().join("new.txt")).unwrap(),
            b"committed bytes\n"
        );
        fs::remove_file(dir.path().join(lock)).unwrap();
    }
    replay(&session, &moved, false).unwrap();
    assert_eq!(head(dir.path()), first);
    assert!(!dir.path().join("new.txt").exists());
}

#[test]
fn undo_of_a_deletion_and_checkout_preserves_colliding_local_bytes() {
    for checkout in [false, true] {
        let dir = init_repo_with_commit();
        let original = commit_file(dir.path(), "collision", "original\n", "tracked path");
        let session = open(dir.path());
        let moved = if checkout {
            let initial = rev(dir.path(), "HEAD~1");
            session
                .create_branch("empty".into(), Some(initial), false)
                .unwrap();
            session.checkout_branch("empty".into()).unwrap().unwrap()
        } else {
            run_git(dir.path(), &["rm", "collision"]);
            session.commit("remove path".into()).unwrap().unwrap()
        };
        write(dir.path(), ".git/info/exclude", "collision\n");
        write(dir.path(), "collision", "local ignored bytes\n");
        let before = state(dir.path());
        let undo = || {
            if checkout {
                session.undo_checkout(moved.after.clone(), moved.before.clone())
            } else {
                replay(&session, &moved, false)
            }
        };
        assert!(undo().is_err());
        assert_eq!(state(dir.path()), before);
        assert_eq!(
            fs::read(dir.path().join("collision")).unwrap(),
            b"local ignored bytes\n"
        );
        fs::remove_file(dir.path().join("collision")).unwrap();
        undo().unwrap();
        assert_eq!(head(dir.path()), original);
        assert_eq!(
            fs::read(dir.path().join("collision")).unwrap(),
            b"original\n"
        );
    }
}

#[test]
fn checkout_redo_refuses_a_target_branch_that_moved_externally() {
    let dir = init_repo_with_commit();
    run_git(dir.path(), &["branch", "other"]);
    let session = open(dir.path());
    let moved = session.checkout_branch("other".into()).unwrap().unwrap();
    session
        .undo_checkout(moved.after.clone(), moved.before.clone())
        .unwrap();
    let new = commit_file(dir.path(), "new", "new\n", "advance");
    run_git(dir.path(), &["update-ref", "refs/heads/other", &new]);
    // Restore HEAD to the exact position expected by redo; only its target changed.
    run_git(dir.path(), &["reset", "--hard", &moved.before.oid]);
    let before = state(dir.path());
    assert!(session.undo_checkout(moved.before, moved.after).is_err());
    assert_eq!(state(dir.path()), before);
    assert_eq!(rev(dir.path(), "other"), new);
}

#[test]
fn dangling_lock_symlinks_refuse_keep_undo_without_partial_changes() {
    use std::os::unix::fs::symlink;
    let dir = init_repo_with_commit();
    let session = open(dir.path());
    write(dir.path(), "new.txt", "valuable bytes\n");
    session.stage_all().unwrap();
    let moved = session.commit("new file".into()).unwrap().unwrap();
    for lock in [
        ".git/HEAD.lock",
        ".git/index.lock",
        ".git/refs/heads/main.lock",
    ] {
        let lock = dir.path().join(lock);
        symlink("missing-lock-target", &lock).unwrap();
        let before = state(dir.path());
        assert!(replay(&session, &moved, false).is_err());
        assert_eq!(state(dir.path()), before);
        assert_eq!(
            fs::read(dir.path().join("new.txt")).unwrap(),
            b"valuable bytes\n"
        );
        assert_eq!(
            fs::read_link(&lock).unwrap(),
            Path::new("missing-lock-target")
        );
        fs::remove_file(lock).unwrap();
    }
    replay(&session, &moved, false).unwrap();
    replay(&session, &moved, true).unwrap();
    assert_eq!(head(dir.path()), moved.after.oid);
}

#[test]
fn case_variant_ignored_collisions_follow_the_checkout_filesystem() {
    for checkout in [false, true] {
        // Same-name leaf, local directory blocking target file, local file blocking
        // target directory, and a harmless sibling under a differently cased directory.
        for shape in ["leaf", "local-dir", "target-dir", "sibling"] {
            let dir = init_repo_with_commit();
            run_git(dir.path(), &["checkout", "-b", "source"]);
            let target_path = if matches!(shape, "target-dir" | "sibling") {
                fs::create_dir(dir.path().join("collision")).unwrap();
                "collision/committed"
            } else {
                "collision"
            };
            let target = commit_file(dir.path(), target_path, "committed\n", "target");
            run_git(dir.path(), &["checkout", "main"]);
            let session = open(dir.path());
            let moved = if checkout {
                session.checkout_branch("source".into()).unwrap().unwrap()
            } else {
                session.cherry_pick(target).unwrap().unwrap()
            };
            if checkout {
                session
                    .undo_checkout(moved.after.clone(), moved.before.clone())
                    .unwrap();
            } else {
                replay(&session, &moved, false).unwrap();
            }
            write(dir.path(), ".git/info/exclude", "COLLISION\n");
            let local = if matches!(shape, "local-dir" | "sibling") {
                fs::create_dir(dir.path().join("COLLISION")).unwrap();
                "COLLISION/local.txt"
            } else {
                "COLLISION"
            };
            write(dir.path(), local, "valuable local bytes\n");
            let case_insensitive = fs::symlink_metadata(dir.path().join("collision")).is_ok();
            let before = state(dir.path());
            let result = if checkout {
                session.undo_checkout(moved.before.clone(), moved.after.clone())
            } else {
                replay(&session, &moved, true)
            };
            if case_insensitive && shape != "sibling" {
                assert!(result.is_err(), "checkout={checkout}, shape={shape}");
                assert_eq!(state(dir.path()), before);
            } else {
                result.unwrap();
                assert_eq!(head(dir.path()), moved.after.oid);
            }
            assert_eq!(
                fs::read(dir.path().join(local)).unwrap(),
                b"valuable local bytes\n"
            );
            eprintln!("case-insensitive={case_insensitive}, checkout={checkout}, shape={shape}");
        }
    }
}

#[test]
fn ignored_symlink_ancestors_are_preserved_regardless_of_the_link_target() {
    use std::os::unix::fs::symlink;
    for checkout in [false, true] {
        for contents in ["dangling", "directory", "existing-leaf"] {
            let dir = init_repo_with_commit();
            run_git(dir.path(), &["checkout", "-b", "source"]);
            fs::create_dir(dir.path().join("build")).unwrap();
            let target = commit_file(dir.path(), "build/committed", "committed\n", "target");
            run_git(dir.path(), &["checkout", "main"]);
            let session = open(dir.path());
            let moved = if checkout {
                session.checkout_branch("source".into()).unwrap().unwrap()
            } else {
                session.cherry_pick(target).unwrap().unwrap()
            };
            if checkout {
                session
                    .undo_checkout(moved.after.clone(), moved.before.clone())
                    .unwrap();
            } else {
                replay(&session, &moved, false).unwrap();
            }
            write(dir.path(), ".git/info/exclude", "build\ncache\n");
            if contents != "dangling" {
                fs::create_dir(dir.path().join("cache")).unwrap();
                write(dir.path(), "cache/valuable", "local bytes\n");
                if contents == "existing-leaf" {
                    write(dir.path(), "cache/committed", "local leaf\n");
                }
            }
            symlink("cache", dir.path().join("build")).unwrap();
            let before = state(dir.path());
            let result = if checkout {
                session.undo_checkout(moved.before.clone(), moved.after.clone())
            } else {
                replay(&session, &moved, true)
            };
            assert!(result.is_err(), "checkout={checkout}, contents={contents}");
            assert_eq!(state(dir.path()), before);
            assert_eq!(
                fs::read_link(dir.path().join("build")).unwrap(),
                Path::new("cache")
            );
            if contents != "dangling" {
                assert_eq!(
                    fs::read(dir.path().join("cache/valuable")).unwrap(),
                    b"local bytes\n"
                );
            }
            if contents == "existing-leaf" {
                assert_eq!(
                    fs::read(dir.path().join("cache/committed")).unwrap(),
                    b"local leaf\n"
                );
            }
        }
    }
}

#[test]
fn unrelated_hard_links_and_ignored_caches_do_not_block_replay() {
    for change_linked_file in [false, true] {
        let dir = init_repo_with_commit();
        run_git(dir.path(), &["checkout", "-b", "source"]);
        let changed = if change_linked_file {
            "a.txt"
        } else {
            "changed.txt"
        };
        let target = commit_file(dir.path(), changed, "committed\n", "target");
        run_git(dir.path(), &["checkout", "main"]);
        let session = open(dir.path());
        let moved = session.cherry_pick(target).unwrap().unwrap();
        replay(&session, &moved, false).unwrap();
        fs::hard_link(dir.path().join("a.txt"), dir.path().join("backup")).unwrap();
        write(dir.path(), ".git/info/exclude", "cache\n");
        fs::create_dir(dir.path().join("cache")).unwrap();
        for index in 0..1000 {
            write(dir.path(), &format!("cache/{index}"), "cached\n");
        }
        // Creating a hard link changes the tracked inode's ctime. Refresh its
        // stat cache so this tests pathname protection, not Git's stale-index check.
        run_git(dir.path(), &["update-index", "--refresh"]);
        replay(&session, &moved, true).unwrap();
        assert_eq!(head(dir.path()), moved.after.oid);
        assert_eq!(fs::read(dir.path().join("backup")).unwrap(), b"alpha\n");
        assert_eq!(fs::read(dir.path().join("cache/999")).unwrap(), b"cached\n");
    }
}

#[test]
fn checkout_targets_are_validated_before_any_preflight_query() {
    let dir = init_repo_with_commit();
    let session = open(dir.path());
    let expected = session.head_position().unwrap();
    write(dir.path(), "local-file", "valuable bytes\n");
    let before = state(dir.path());
    for branch in [None, Some("refs/heads/main".to_owned())] {
        let target = gitcraft_core::HeadPosition {
            oid: "--output=local-file".to_owned(),
            branch,
        };
        assert!(session.undo_checkout(expected.clone(), target).is_err());
        assert_eq!(
            fs::read(dir.path().join("local-file")).unwrap(),
            b"valuable bytes\n"
        );
        assert_eq!(state(dir.path()), before);
    }
}

#[test]
fn ignored_submodule_configuration_cannot_hide_a_destination_collision() {
    for checkout in [false, true] {
        let dir = init_repo_with_commit();
        let gitlink = format!("160000,{},module", head(dir.path()));
        run_git(dir.path(), &["checkout", "-b", "source"]);
        run_git(
            dir.path(),
            &["update-index", "--add", "--cacheinfo", &gitlink],
        );
        run_git(dir.path(), &["commit", "-m", "add gitlink"]);
        let target = head(dir.path());
        run_git(dir.path(), &["checkout", "main"]);
        let session = open(dir.path());
        let moved = if checkout {
            session.checkout_branch("source".into()).unwrap().unwrap()
        } else {
            session.cherry_pick(target).unwrap().unwrap()
        };
        if checkout {
            session
                .undo_checkout(moved.after.clone(), moved.before.clone())
                .unwrap();
        } else {
            replay(&session, &moved, false).unwrap();
        }
        let path = dir.path().join("module");
        if path.exists() {
            fs::remove_dir(&path).unwrap();
        }
        write(dir.path(), ".git/info/exclude", "module\n");
        write(dir.path(), "module", "valuable local bytes\n");
        run_git(dir.path(), &["config", "diff.ignoreSubmodules", "all"]);
        let before = state(dir.path());
        let result = if checkout {
            session.undo_checkout(moved.before.clone(), moved.after.clone())
        } else {
            replay(&session, &moved, true)
        };
        assert!(result.is_err(), "checkout={checkout}");
        assert_eq!(state(dir.path()), before);
        assert_eq!(fs::read(path).unwrap(), b"valuable local bytes\n");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn non_utf8_paths_are_preserved_in_queries_and_collision_checks() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    for checkout in [false, true] {
        let dir = init_repo_with_commit();
        let raw = dir.path().join(OsStr::from_bytes(b"picked-\xff"));
        let unrelated = dir.path().join(OsStr::from_bytes(b"local-\xfe"));
        run_git(dir.path(), &["checkout", "-b", "source"]);
        fs::write(&raw, b"committed\n").unwrap();
        run_git(dir.path(), &["add", "-A"]);
        run_git(dir.path(), &["commit", "-m", "raw path"]);
        let target = head(dir.path());
        run_git(dir.path(), &["checkout", "main"]);
        fs::write(&unrelated, b"unrelated bytes\n").unwrap();
        let session = open(dir.path());
        let moved = if checkout {
            session.checkout_branch("source".into()).unwrap().unwrap()
        } else {
            session.cherry_pick(target).unwrap().unwrap()
        };
        if checkout {
            session
                .undo_checkout(moved.after.clone(), moved.before.clone())
                .unwrap();
        } else {
            replay(&session, &moved, false).unwrap();
        }
        fs::write(&raw, b"valuable local bytes\n").unwrap();
        let before = state(dir.path());
        let redo = || {
            if checkout {
                session.undo_checkout(moved.before.clone(), moved.after.clone())
            } else {
                replay(&session, &moved, true)
            }
        };
        assert!(redo().is_err());
        assert_eq!(state(dir.path()), before);
        assert_eq!(fs::read(&raw).unwrap(), b"valuable local bytes\n");
        fs::remove_file(&raw).unwrap();
        redo().unwrap();
        assert_eq!(head(dir.path()), moved.after.oid);
        assert_eq!(fs::read(&raw).unwrap(), b"committed\n");
        assert_eq!(fs::read(&unrelated).unwrap(), b"unrelated bytes\n");
    }
}
