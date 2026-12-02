use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use super::*;
use crate::RepoSession;

const RUN: &str = "run-1";

fn git_env(dir: &Path, args: &[&str], env: &[(String, String)]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "Tester")
        .env("GIT_AUTHOR_EMAIL", "tester@gitcraft.local")
        .env("GIT_COMMITTER_NAME", "Tester")
        .env("GIT_COMMITTER_EMAIL", "tester@gitcraft.local")
        // Later pairs win, so a marked run overrides the names above.
        .envs(env.iter().map(|(k, v)| (k, v)))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn git(dir: &Path, args: &[&str]) -> String {
    git_env(dir, args, &[])
}

fn put(dir: &Path, name: &str, contents: &str) {
    let path = dir.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

struct Fixture {
    dir: tempfile::TempDir,
    session: RepoSession,
    head: String,
}

impl Fixture {
    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn create(&self) -> ReviewWorktree {
        self.session
            .create_review_worktree(RUN, &self.head)
            .unwrap()
    }

    /// Runs git in the review worktree the way a marked agent process would.
    fn as_agent(&self, tree: &ReviewWorktree, args: &[&str]) -> String {
        git_env(tree.path(), args, &run_environment(RUN))
    }

    fn failures(&self, tree: &ReviewWorktree) -> Vec<ReviewTamperCheck> {
        self.session
            .verify_review_worktree(tree)
            .failures
            .iter()
            .map(|f| f.check)
            .collect()
    }
}

/// A repository on `main` with a feature branch `topic` whose head holds `files`.
fn fixture_with(files: &[(&str, &str)]) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.name", "Tester"]);
    git(root, &["config", "user.email", "tester@gitcraft.local"]);
    put(root, "a.txt", "alpha\n");
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "initial"]);
    git(root, &["switch", "-qc", "topic"]);
    put(root, "b.txt", "bravo\n");
    for (name, contents) in files {
        put(root, name, contents);
    }
    git(root, &["add", "-A", "-f"]);
    git(root, &["commit", "-qm", "topic"]);
    let head = git(root, &["rev-parse", "HEAD"]);
    git(root, &["switch", "-q", "main"]);
    let session = RepoSession::new(root.to_string_lossy().into_owned()).unwrap();
    Fixture { dir, session, head }
}

fn fixture() -> Fixture {
    fixture_with(&[])
}

#[test]
fn the_worktree_is_detached_at_the_head_locked_and_under_the_git_directory() {
    let f = fixture();
    let tree = f.create();
    assert!(tree
        .path()
        .ends_with(Path::new(".git/gitcraft/worktrees/run-1")));
    assert_eq!(git(tree.path(), &["rev-parse", "HEAD"]), f.head);
    assert_eq!(
        fs::read_to_string(tree.path().join("b.txt")).unwrap(),
        "bravo\n"
    );
    let listed = crate::worktree::list_entries(f.path()).unwrap();
    let entry = listed.iter().find(|w| !w.is_main).unwrap();
    assert!(entry.is_detached && entry.is_locked);
    assert_eq!(entry.lock_reason.as_deref(), Some(LOCK_REASON));
    // The user's checkout is as it was.
    assert_eq!(git(f.path(), &["status", "--porcelain"]), "");
    assert_eq!(git(f.path(), &["symbolic-ref", "HEAD"]), "refs/heads/main");
}

#[test]
fn a_run_id_that_is_not_a_plain_name_is_refused() {
    let f = fixture();
    for bad in ["", "..", "../x", "a/b", ".hidden", "a b"] {
        assert!(
            f.session.create_review_worktree(bad, &f.head).is_err(),
            "{bad:?}"
        );
    }
    assert!(f.session.create_review_worktree(RUN, "topic").is_err());
}

#[test]
fn the_repositorys_hooks_do_not_run_when_the_worktree_is_made() {
    use std::os::unix::fs::PermissionsExt;
    let f = fixture();
    let ran = f.path().join("hook-ran");
    let hook = f.path().join(".git/hooks/post-checkout");
    put(
        f.path(),
        ".git/hooks/post-checkout",
        &format!("#!/bin/sh\ntouch '{}'\n", ran.display()),
    );
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    f.create();
    assert!(!ran.exists());
}

#[test]
fn agent_configuration_and_secret_files_are_removed_at_any_depth() {
    let f = fixture_with(&[
        (".claude/settings.json", "{}"),
        (".mcp.json", "{}"),
        (".gemini/x", "x"),
        (".codex/config.toml", ""),
        (".agents/skills/s/SKILL.md", "s"),
        (".cursor/rules", "r"),
        (".env", "A=1"),
        (".env.production", "A=1"),
        (".env.example", "A="),
        (".env.sample", "A="),
        (".env.template", "A="),
        ("nested/.Claude/settings.json", "{}"),
        ("nested/.ENV", "A=1"),
        ("nested/keep.txt", "k"),
        ("AGENTS.md", "guidance"),
    ]);
    let tree = f.create();
    for gone in [
        ".claude",
        ".mcp.json",
        ".gemini",
        ".codex",
        ".agents",
        ".cursor",
        ".env",
        ".env.production",
        "nested/.Claude",
        "nested/.ENV",
    ] {
        assert!(!tree.path().join(gone).exists(), "{gone} is still there");
        assert!(
            tree.removed().iter().any(|r| r == gone),
            "{gone} is not in {:?}",
            tree.removed()
        );
    }
    for kept in [
        ".git",
        ".env.example",
        ".env.sample",
        ".env.template",
        "nested/keep.txt",
        "AGENTS.md",
    ] {
        assert!(tree.path().join(kept).exists(), "{kept} was removed");
    }
    // Removing them is not tampering.
    assert_eq!(f.failures(&tree), []);
}

#[test]
fn files_left_out_of_the_diff_as_secrets_are_not_there_to_read() {
    let secrets = [
        "server.pem",
        "deploy/ID_RSA",
        "credentials.json",
        "credentials/service.json",
        "app/secrets/db.yml",
        ".ssh/config.sample",
        "home/.aws/config",
        "secrets.toml",
        "release.keystore",
    ];
    let ordinary = ["secrets_manager.rs", "keyboard.swift", "docs/ssh.md"];
    let files: Vec<(&str, &str)> = secrets
        .iter()
        .chain(&ordinary)
        .map(|name| (*name, "x"))
        .collect();
    let f = fixture_with(&files);
    let tree = f.create();
    for gone in secrets {
        assert!(!tree.path().join(gone).exists(), "{gone} is still there");
        assert!(
            tree.removed().iter().any(|r| r == gone),
            "{gone} is not in {:?}",
            tree.removed()
        );
    }
    for kept in ordinary {
        assert!(tree.path().join(kept).exists(), "{kept} was removed");
    }
    assert_eq!(f.failures(&tree), []);
}

#[test]
fn stripping_removes_a_link_and_never_what_it_points_to() {
    let outside = tempfile::tempdir().unwrap();
    put(outside.path(), "precious.txt", "keep me");
    let f = fixture();
    git(f.path(), &["switch", "-q", "topic"]);
    std::os::unix::fs::symlink(outside.path(), f.path().join(".claude")).unwrap();
    std::os::unix::fs::symlink(outside.path(), f.path().join("link-dir")).unwrap();
    put(outside.path(), ".env", "A=1");
    git(f.path(), &["add", "-A", "-f"]);
    git(f.path(), &["commit", "-qm", "links"]);
    let head = git(f.path(), &["rev-parse", "HEAD"]);
    git(f.path(), &["switch", "-q", "main"]);
    let tree = f.session.create_review_worktree(RUN, &head).unwrap();
    assert!(fs::symlink_metadata(tree.path().join(".claude")).is_err());
    assert!(outside.path().join("precious.txt").exists());
    assert!(outside.path().join(".env").exists());
}

#[test]
fn a_run_that_only_reads_passes() {
    let f = fixture();
    let tree = f.create();
    fs::read_to_string(tree.path().join("b.txt")).unwrap();
    f.as_agent(&tree, &["status", "--porcelain"]);
    f.as_agent(&tree, &["log", "--oneline"]);
    let verdict = f.session.verify_review_worktree(&tree);
    assert!(verdict.is_clean(), "{verdict:?}");
}

#[test]
fn writing_changing_or_deleting_files_is_tampering() {
    type Act = fn(&Path);
    let acts: [(&str, Act); 6] = [
        ("new file", |w| put(w, "new.txt", "x")),
        ("new ignored-looking folder", |w| {
            fs::create_dir(w.join("target")).unwrap()
        }),
        ("same size rewrite", |w| put(w, "b.txt", "BRAVO\n")),
        ("deleted file", |w| {
            fs::remove_file(w.join("b.txt")).unwrap()
        }),
        ("restored stripped file", |w| put(w, ".env", "A=1")),
        ("mode change", |w| {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(w.join("b.txt"), fs::Permissions::from_mode(0o755)).unwrap()
        }),
    ];
    for (what, act) in acts {
        let f = fixture_with(&[(".env", "A=1")]);
        let tree = f.create();
        act(tree.path());
        assert!(
            f.failures(&tree).contains(&ReviewTamperCheck::Files),
            "{what} was not noticed"
        );
    }
}

#[test]
fn only_a_finder_file_is_passed_over() {
    let f = fixture();
    let tree = f.create();
    put(tree.path(), ".DS_Store", "finder");
    assert_eq!(f.failures(&tree), []);

    type Act = fn(&Path);
    let hiding: [Act; 2] = [
        |w| put(w, "sub/.DS_Store/new.txt", "x"),
        |w| std::os::unix::fs::symlink("/etc", w.join(".DS_Store")).unwrap(),
    ];
    for act in hiding {
        let f = fixture_with(&[("sub/kept.txt", "k")]);
        let tree = f.create();
        act(tree.path());
        assert!(f.failures(&tree).contains(&ReviewTamperCheck::Files));
    }
}

#[test]
fn marking_an_index_entry_is_tampering() {
    for flag in ["--assume-unchanged", "--skip-worktree"] {
        let f = fixture();
        let tree = f.create();
        f.as_agent(&tree, &["update-index", flag, "b.txt"]);
        assert!(
            f.failures(&tree).contains(&ReviewTamperCheck::Index),
            "{flag} was not noticed"
        );
    }
}

#[test]
fn a_sparse_checkout_still_gives_the_review_every_file() {
    for mode in ["--cone", "--no-cone"] {
        for sparse_index in ["--sparse-index", "--no-sparse-index"] {
            if mode == "--no-cone" && sparse_index == "--sparse-index" {
                continue;
            }
            let f = fixture_with(&[("shown/a.txt", "a"), ("hidden/deep/b.txt", "b")]);
            // The user works on the branch with only part of it checked out.
            git(f.path(), &["switch", "-q", "topic"]);
            let mut args = vec!["sparse-checkout", "set", mode];
            if mode == "--cone" {
                args.extend([sparse_index, "shown"]);
            } else {
                args.push("/shown/");
            }
            git(f.path(), &args);
            assert!(!f.path().join("hidden").exists());
            let settings = || {
                (
                    git(f.path(), &["config", "--list", "--show-origin"]),
                    git(f.path(), &["sparse-checkout", "list"]),
                )
            };
            let before = settings();

            let tree = f.create();
            for name in ["shown/a.txt", "hidden/deep/b.txt", "b.txt"] {
                assert!(tree.path().join(name).exists(), "{mode}: {name} is missing");
            }
            assert!(f.session.verify_review_worktree(&tree).is_clean());
            f.session.remove_review_worktree(tree).unwrap();
            assert_eq!(settings(), before);
            assert!(!f.path().join("hidden").exists());
        }
    }
}

#[test]
fn turning_a_staged_file_into_an_intention_to_add_it_is_tampering() {
    // For an empty file the entry lists the same, though its removal is now what is staged.
    let f = fixture_with(&[("empty.txt", "")]);
    let tree = f.create();
    f.as_agent(&tree, &["rm", "-q", "--cached", "empty.txt"]);
    f.as_agent(&tree, &["add", "--intent-to-add", "empty.txt"]);
    assert!(f.failures(&tree).contains(&ReviewTamperCheck::Index));
}

#[test]
fn no_filter_program_runs_when_the_worktree_is_made() {
    // The reviewed branch chooses which files a filter of the user's applies to.
    let f = fixture_with(&[(
        ".gitattributes",
        "b.txt filter=mark\nc.txt filter=a.b=c\nd.txt filter=proc\ne.txt filter=late\n",
    )]);
    git(f.path(), &["switch", "-q", "topic"]);
    for name in ["c.txt", "d.txt", "e.txt"] {
        put(f.path(), name, "as committed\n");
    }
    git(f.path(), &["add", "-A"]);
    git(f.path(), &["commit", "-qm", "filtered"]);
    let head = git(f.path(), &["rev-parse", "HEAD"]);
    git(f.path(), &["switch", "-q", "main"]);

    let ran = tempfile::tempdir().unwrap();
    let program = |name: &str| format!("touch '{}'; cat", ran.path().join(name).display());
    for (key, value) in [
        ("filter.mark.smudge", program("smudge")),
        ("filter.mark.required", "true".to_owned()),
        ("filter.a.b=c.smudge", program("odd-name")),
        ("filter.proc.process", program("process")),
        ("filter.proc.required", "true".to_owned()),
    ] {
        git(f.path(), &["config", key, &value]);
    }
    // Settings that apply only inside the new worktree.
    put(
        f.path(),
        ".git/late-config",
        &format!("[filter \"late\"]\n\tsmudge = \"{}\"\n", program("late")),
    );
    git(
        f.path(),
        &[
            "config",
            "includeIf.gitdir:**/worktrees/run-1.path",
            "late-config",
        ],
    );

    let tree = f.session.create_review_worktree(RUN, &head).unwrap();
    let left: Vec<_> = fs::read_dir(ran.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert!(left.is_empty(), "ran: {left:?}");
    assert_eq!(
        fs::read_to_string(tree.path().join("b.txt")).unwrap(),
        "bravo\n"
    );
    for name in ["c.txt", "d.txt", "e.txt"] {
        assert_eq!(
            fs::read_to_string(tree.path().join(name)).unwrap(),
            "as committed\n"
        );
    }
    assert!(f.session.verify_review_worktree(&tree).is_clean());
    assert!(left.is_empty());
}

#[test]
fn staging_something_is_tampering() {
    let f = fixture();
    let tree = f.create();
    f.as_agent(&tree, &["rm", "-q", "--cached", "b.txt"]);
    assert!(f.failures(&tree).contains(&ReviewTamperCheck::Index));
}

#[test]
fn committing_in_the_worktree_is_tampering() {
    let f = fixture();
    let tree = f.create();
    f.as_agent(&tree, &["commit", "-q", "--allow-empty", "-m", "agent"]);
    assert!(f.failures(&tree).contains(&ReviewTamperCheck::Head));
}

#[test]
fn a_ref_the_run_moved_created_or_tagged_is_tampering() {
    for args in [
        &["branch", "-f", "topic", "main"][..],
        &["branch", "agent-branch"][..],
        &["update-ref", "refs/heads/main", "HEAD"][..],
        &["tag", "agent-tag"][..],
        &["tag", "-a", "-m", "m", "agent-annotated"][..],
    ] {
        let f = fixture();
        let tree = f.create();
        f.as_agent(&tree, args);
        assert!(
            f.failures(&tree).contains(&ReviewTamperCheck::Refs),
            "{args:?} was not noticed"
        );
    }
}

#[test]
fn stashing_in_the_worktree_is_tampering() {
    let f = fixture();
    let tree = f.create();
    put(tree.path(), "b.txt", "changed\n");
    f.as_agent(&tree, &["stash", "-q"]);
    assert!(f.failures(&tree).contains(&ReviewTamperCheck::Refs));
}

#[test]
fn a_ref_the_run_moved_and_then_put_back_is_tampering() {
    for restored_by_the_run in [true, false] {
        let f = fixture();
        let tree = f.create();
        f.as_agent(&tree, &["branch", "-f", "topic", "main"]);
        let restore = ["branch", "-f", "topic", f.head.as_str()];
        if restored_by_the_run {
            f.as_agent(&tree, &restore);
        } else {
            git(f.path(), &restore);
        }
        let verdict = f.session.verify_review_worktree(&tree);
        assert!(verdict.changed_refs.is_empty(), "{verdict:?}");
        assert!(
            verdict.failures.iter().any(
                |x| x.check == ReviewTamperCheck::Refs && x.detail.contains("refs/heads/topic")
            ),
            "{verdict:?}"
        );
    }
}

#[test]
fn moving_the_worktrees_head_and_putting_it_back_is_tampering() {
    let f = fixture();
    let tree = f.create();
    f.as_agent(&tree, &["checkout", "-q", "--detach", "main"]);
    f.as_agent(&tree, &["checkout", "-q", "--detach", &f.head]);
    assert!(f.failures(&tree).contains(&ReviewTamperCheck::Refs));
}

#[test]
fn checking_out_another_branch_in_the_users_checkout_is_tampering() {
    let f = fixture();
    let tree = f.create();
    git_env(f.path(), &["switch", "-q", "topic"], &run_environment(RUN));
    assert!(f.failures(&tree).contains(&ReviewTamperCheck::Refs));
}

#[test]
fn what_the_user_does_during_a_run_is_reported_but_is_not_tampering() {
    let origin = fixture();
    let f = fixture();
    git(
        f.path(),
        &["remote", "add", "origin", &origin.path().to_string_lossy()],
    );
    let tree = f.create();
    git(f.path(), &["fetch", "-q", "origin"]);
    git(f.path(), &["commit", "-q", "--allow-empty", "-m", "mine"]);
    git(f.path(), &["branch", "mine"]);
    git(f.path(), &["tag", "v1"]);
    git(f.path(), &["switch", "-q", "topic"]);
    git(f.path(), &["branch", "-qD", "mine"]);
    put(f.path(), "a.txt", "edited by me\n");
    let verdict = f.session.verify_review_worktree(&tree);
    assert!(verdict.is_clean(), "{verdict:?}");
    assert!(
        verdict.changed_refs.iter().any(|r| r == "refs/heads/main"),
        "{:?}",
        verdict.changed_refs
    );
}

#[test]
fn a_replaced_git_file_is_tampering_and_no_git_command_follows_it() {
    use std::os::unix::fs::PermissionsExt;
    let f = fixture();
    let tree = f.create();
    // A repository of the agent's own, whose settings would run a program during `status`.
    let evil = tempfile::tempdir().unwrap();
    git(evil.path(), &["init", "-q"]);
    let ran = evil.path().join("ran");
    let program = evil.path().join("monitor");
    put(
        evil.path(),
        "monitor",
        &format!("#!/bin/sh\ntouch '{}'\n", ran.display()),
    );
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    git(
        evil.path(),
        &["config", "core.fsmonitor", &program.to_string_lossy()],
    );
    fs::write(
        tree.path().join(".git"),
        format!("gitdir: {}\n", evil.path().join(".git").display()),
    )
    .unwrap();
    assert_eq!(f.failures(&tree), [ReviewTamperCheck::GitFile]);
    assert!(!ran.exists());
    f.session.remove_review_worktree(tree).unwrap();
    assert!(!ran.exists());
    assert_eq!(crate::worktree::list_entries(f.path()).unwrap().len(), 1);
}

#[test]
fn a_worktree_that_is_gone_or_replaced_by_a_link_is_tampering() {
    let outside = tempfile::tempdir().unwrap();
    put(outside.path(), "precious.txt", "keep me");
    let f = fixture();
    let tree = f.create();
    let path = tree.path().to_owned();
    fs::remove_dir_all(&path).unwrap();
    std::os::unix::fs::symlink(outside.path(), &path).unwrap();
    assert!(!f.session.verify_review_worktree(&tree).is_clean());
    f.session.remove_review_worktree(tree).unwrap();
    assert!(outside.path().join("precious.txt").exists());
    assert!(fs::symlink_metadata(&path).is_err());
    assert_eq!(crate::worktree::list_entries(f.path()).unwrap().len(), 1);
}

#[test]
fn removing_a_changed_worktree_takes_it_and_its_registration_away() {
    let f = fixture();
    let tree = f.create();
    let path = tree.path().to_owned();
    put(tree.path(), "new.txt", "x");
    f.session.remove_review_worktree(tree).unwrap();
    assert!(!path.exists());
    assert_eq!(crate::worktree::list_entries(f.path()).unwrap().len(), 1);
}

#[test]
fn leftovers_are_the_review_worktrees_with_no_live_run() {
    let f = fixture();
    let _live = f.session.create_review_worktree("live", &f.head).unwrap();
    let dead = f.session.create_review_worktree("dead", &f.head).unwrap();
    // A folder a crash left before Git knew about it.
    let half: PathBuf = dead.path().parent().unwrap().join("half");
    fs::create_dir(&half).unwrap();
    let user = tempfile::tempdir().unwrap();
    let user_tree = user.path().join("mine");
    git(
        f.path(),
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            &user_tree.to_string_lossy(),
        ],
    );
    let live = vec!["live".to_owned()];
    assert_eq!(
        f.session.leftover_review_worktrees(&live).unwrap(),
        ["dead", "half"]
    );
    f.session.remove_leftover_review_worktree("dead").unwrap();
    f.session.remove_leftover_review_worktree("half").unwrap();
    assert!(f
        .session
        .leftover_review_worktrees(&live)
        .unwrap()
        .is_empty());
    assert!(user_tree.exists());
    assert!(f.session.remove_leftover_review_worktree("..").is_err());
}

#[test]
fn a_linked_checkout_puts_review_worktrees_in_the_shared_git_directory() {
    let f = fixture();
    let elsewhere = tempfile::tempdir().unwrap();
    let linked = elsewhere.path().join("linked");
    git(
        f.path(),
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            &linked.to_string_lossy(),
        ],
    );
    let session = RepoSession::new(linked.to_string_lossy().into_owned()).unwrap();
    let tree = session.create_review_worktree(RUN, &f.head).unwrap();
    assert!(tree
        .path()
        .starts_with(f.path().canonicalize().unwrap().join(".git/gitcraft")));
    assert!(session.verify_review_worktree(&tree).is_clean());
}

/// The checkout a run was started from can be removed while the agent works.
#[test]
fn a_run_is_checked_and_cleared_away_after_its_checkout_is_removed() {
    let f = fixture();
    let elsewhere = tempfile::tempdir().unwrap();
    let linked = elsewhere.path().join("linked");
    let linked_text = linked.to_string_lossy().into_owned();
    git(
        f.path(),
        &["worktree", "add", "-q", "--detach", &linked_text],
    );
    let session = RepoSession::new(linked_text.clone()).unwrap();
    let tree = session.create_review_worktree(RUN, &f.head).unwrap();
    git(f.path(), &["worktree", "remove", &linked_text]);

    let verdict = session.verify_review_worktree(&tree);

    assert!(verdict.is_clean(), "{:?}", verdict.failures);
    assert!(
        verdict.changed_refs.is_empty(),
        "{:?}",
        verdict.changed_refs
    );
    let path = tree.path().to_owned();
    session.remove_review_worktree(tree).unwrap();
    assert!(!path.exists());
    assert!(f.session.leftover_review_worktrees(&[]).unwrap().is_empty());
}

/// A refresh of the worktree list must not run Git in a review's copy: the agent works there,
/// and `verify_review_worktree` checks it before Git is run in it.
#[test]
fn listing_worktrees_does_not_run_git_in_a_review_copy() {
    let f = fixture();
    let elsewhere = tempfile::tempdir().unwrap();
    let linked = elsewhere.path().join("linked");
    git(
        f.path(),
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            &linked.to_string_lossy(),
        ],
    );
    put(&linked, "README.md", "changed in the user's worktree\n");
    let tree = f.create();
    put(tree.path(), "scratch.txt", "the agent's file\n");
    put(tree.path(), "b.txt", "changed by the agent\n");

    let review_path = tree.path().canonicalize().unwrap();
    let linked_path = linked.canonicalize().unwrap();
    for listed in [
        f.session.list_worktrees().unwrap(),
        f.session.list_worktrees_with_sibling_counts().unwrap(),
    ] {
        assert!(
            !listed.iter().any(|w| Path::new(&w.path) == review_path),
            "internal review copy must be filtered out by the core"
        );
        let mine = listed
            .iter()
            .find(|w| Path::new(&w.path) == linked_path)
            .unwrap();
        assert!(mine.dirty_count > 0, "the user's worktree is still counted");
    }
    assert!(
        !f.session
            .list_worktree_entries()
            .unwrap()
            .iter()
            .any(|w| Path::new(&w.path) == review_path),
        "internal review copy must be filtered out of entry listings too"
    );
}

#[test]
fn listing_worktrees_skips_a_review_folder_replaced_with_a_symlink() {
    let f = fixture();
    let tree = f.create();
    let review_path = tree.path().canonicalize().unwrap();

    // Another repository outside the exclusion root whose `core.fsmonitor` would touch a
    // marker file if `git status` were ever run in it.
    let outside = tempfile::tempdir().unwrap();
    let other_repo = outside.path().join("other");
    let marker = outside.path().join("fsmonitor-ran");
    fs::create_dir(&other_repo).unwrap();
    git(&other_repo, &["init", "-q"]);
    git(
        &other_repo,
        &[
            "config",
            "core.fsmonitor",
            &format!("touch '{}' && true", marker.display()),
        ],
    );

    // Replace the registered review folder with a symlink to `other_repo`.
    fs::remove_dir_all(&review_path).unwrap();
    std::os::unix::fs::symlink(&other_repo, &review_path).unwrap();

    for listed in [
        f.session.list_worktrees().unwrap(),
        f.session.list_worktrees_with_sibling_counts().unwrap(),
        f.session.list_worktree_entries().unwrap(),
    ] {
        assert!(
            !listed.iter().any(|w| Path::new(&w.path) == review_path),
            "symlinked review copy must stay excluded from worktree listings"
        );
    }
    assert!(
        !marker.exists(),
        "git status must never run through a symlinked review folder"
    );
}

// Git's names are bytes. Two that are not valid text must not be read as the same name.

fn raw(bytes: &[u8]) -> &std::ffi::OsStr {
    std::os::unix::ffi::OsStrExt::from_bytes(bytes)
}

#[test]
fn index_paths_that_are_not_text_are_told_apart() {
    let f = fixture();
    let tree = f.create();
    let blob = git(tree.path(), &["rev-parse", "HEAD:b.txt"]);
    // Staged in the index only, since the filesystem may refuse such a name.
    let stage = |how: &str, path: &[u8]| {
        let mut entry = format!("100644,{blob},").into_bytes();
        entry.extend_from_slice(path);
        let mut command = Command::new("git");
        command.current_dir(tree.path()).args(["update-index", how]);
        if how == "--add" {
            command.arg("--cacheinfo").arg(raw(&entry));
        } else {
            command.arg(raw(path));
        }
        assert!(command.status().unwrap().success());
    };
    stage("--add", b"x\xff");
    let first = index_of(tree.path()).unwrap();
    stage("--force-remove", b"x\xff");
    stage("--add", b"x\xfe");
    assert_ne!(index_of(tree.path()).unwrap(), first);
}

#[test]
fn ref_names_that_are_not_text_are_told_apart() {
    let f = fixture();
    // A packed ref needs no file of that name.
    let pack = |name: &[u8]| {
        let mut line = format!("{} ", f.head).into_bytes();
        line.extend_from_slice(b"refs/heads/x");
        line.extend_from_slice(name);
        line.push(b'\n');
        fs::write(f.path().join(".git/packed-refs"), line).unwrap();
    };
    pack(b"\xff");
    let first = f.session.all_refs().unwrap();
    pack(b"\xfe");
    assert_ne!(f.session.all_refs().unwrap(), first);
}

#[test]
fn a_filter_whose_name_is_not_text_does_not_run_either() {
    let f = fixture();
    git(f.path(), &["switch", "-q", "topic"]);
    fs::write(f.path().join(".gitattributes"), b"b.txt filter=m\xff\n").unwrap();
    git(f.path(), &["add", "-A"]);
    git(f.path(), &["commit", "-qm", "filtered"]);
    let head = git(f.path(), &["rev-parse", "HEAD"]);
    git(f.path(), &["switch", "-q", "main"]);
    let ran = f.path().join("filter-ran");
    let mut config = fs::read(f.path().join(".git/config")).unwrap();
    config.extend_from_slice(b"[filter \"m\xff\"]\n");
    config.extend_from_slice(format!("\tsmudge = \"touch '{}'; cat\"\n", ran.display()).as_bytes());
    fs::write(f.path().join(".git/config"), config).unwrap();
    f.session.create_review_worktree(RUN, &head).unwrap();
    assert!(!ran.exists());
}

#[test]
fn a_ref_log_that_vanishes_during_the_search_is_not_a_failure() {
    // The user may delete a branch or a checkout while the logs are being read.
    use std::sync::atomic::{AtomicBool, Ordering};
    let dir = tempfile::tempdir().unwrap();
    let logs = dir.path().join("logs");
    fs::create_dir_all(&logs).unwrap();
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            while !done.load(Ordering::Relaxed) {
                for name in 0..20 {
                    let folder = logs.join(format!("refs/{name}"));
                    // A branch with a folder in its name, then one by the folder's own name.
                    fs::create_dir_all(&folder).unwrap();
                    fs::write(folder.join("log"), "a b Someone <s@x> 0 +0000\n").unwrap();
                    fs::remove_dir_all(&folder).unwrap();
                    fs::write(&folder, "a b Someone <s@x> 0 +0000\n").unwrap();
                    fs::remove_file(&folder).unwrap();
                }
                let _ = fs::remove_dir_all(logs.join("refs"));
            }
        });
        let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let mut failure = None;
        while failure.is_none() && std::time::Instant::now() < until {
            let mut found = Vec::new();
            failure = logs_naming(&logs, &logs, b" run <", &mut found).err();
        }
        done.store(true, Ordering::Relaxed);
        assert!(failure.is_none(), "{failure:?}");
    });
}
