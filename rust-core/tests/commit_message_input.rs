mod common;

use common::*;
use gitcraft_core::CommitMessageOptions;
use std::fs;

fn stage(dir: &std::path::Path) {
    run_git(dir, &["add", "-A"]);
}

fn options(max: u32) -> CommitMessageOptions {
    CommitMessageOptions {
        max_patch_bytes: max,
    }
}

fn input(dir: &std::path::Path) -> gitcraft_core::CommitMessageInput {
    open(dir)
        .commit_message_input(CommitMessageOptions::default())
        .unwrap()
}

fn sections(patch: &str) -> usize {
    patch
        .lines()
        .filter(|l| l.starts_with("diff --git "))
        .count()
}

#[test]
fn nothing_staged_is_an_error() {
    let dir = init_repo_with_commit();
    let err = open(dir.path())
        .commit_message_input(CommitMessageOptions::default())
        .unwrap_err();
    assert_eq!(err.to_string(), "Nothing is staged.");
    // Changes that are not staged do not count.
    write(dir.path(), "a.txt", "changed\n");
    assert!(open(dir.path())
        .commit_message_input(CommitMessageOptions::default())
        .is_err());
}

#[test]
fn a_normal_change_gives_the_patch_the_totals_and_the_context() {
    let dir = init_repo_with_commit();
    commit_file(dir.path(), "c.txt", "charlie\n", "Add c");
    write(dir.path(), "a.txt", "alpha\nmore\nlines\n");
    write(dir.path(), "new.txt", "brand new\n");
    stage(dir.path());
    let got = input(dir.path());

    assert_eq!(got.branch, "main");
    assert_eq!(got.recent_subjects, ["Add c", "initial"]);
    assert_eq!(got.files_changed, 2);
    assert_eq!(got.insertions, 3);
    assert_eq!(got.deletions, 0);
    assert!(!got.truncated);
    assert!(got.excluded_paths.is_empty());
    assert_eq!(got.guidance, None);
    assert_eq!(sections(&got.patch), 2);
    assert!(got.patch.contains("+more\n+lines"));
    assert!(got.patch.contains("+brand new"));
    // Only staged changes are included.
    write(dir.path(), "b.txt", "bravo changed but not staged\n");
    assert!(!input(dir.path()).patch.contains("not staged"));
}

#[test]
fn files_that_should_not_be_sent_are_left_out_and_listed_with_the_reason() {
    let dir = init_repo_with_commit();
    write(dir.path(), "src.rs", "fn main() {}\n");
    write(
        dir.path(),
        "package-lock.json",
        "{ \"lockfileVersion\": 3 }\n",
    );
    write(dir.path(), ".env", "API_KEY=SUPERSECRET-VALUE\n");
    write(
        dir.path(),
        "server.pem",
        "-----BEGIN PRIVATE KEY-----\nSUPERSECRET-KEY\n", // gitcraft-allow-secret
    );
    write(dir.path(), ".env.example", "API_KEY=changeme\n");
    fs::write(
        dir.path().join("logo.png"),
        [0x89, b'P', b'N', b'G', 0, 1, 2, 3],
    )
    .unwrap();
    fs::create_dir_all(dir.path().join("node_modules/x")).unwrap();
    write(
        dir.path(),
        "node_modules/x/index.js",
        "module.exports = 1;\n",
    );
    fs::create_dir_all(dir.path().join(".ssh")).unwrap();
    write(
        dir.path(),
        ".ssh/config",
        "Host *\n  IdentityFile SUPERSECRET-PATH\n",
    );
    stage(dir.path());
    let got = input(dir.path());

    assert_eq!(got.files_changed, 8);
    assert!(got.patch.contains("fn main()"));
    assert!(got.patch.contains("changeme"), "a template is not a secret");
    for hidden in ["SUPERSECRET", "lockfileVersion", "module.exports", "PNG"] {
        assert!(!got.patch.contains(hidden), "{hidden} was sent");
    }
    let mut excluded = got.excluded_paths.clone();
    excluded.sort();
    assert_eq!(
        excluded,
        [
            ".env (looks like a secret)",
            ".ssh/config (looks like a secret)",
            "logo.png (binary file)",
            "node_modules/x/index.js (generated or vendored)",
            "package-lock.json (lockfile)",
            "server.pem (looks like a secret)",
        ]
    );
    assert_eq!(sections(&got.patch), 2);
}

#[test]
fn when_every_staged_file_is_left_out_the_patch_is_empty_and_not_the_whole_diff() {
    let dir = init_repo_with_commit();
    write(dir.path(), ".env", "API_KEY=SUPERSECRET-VALUE\n");
    write(dir.path(), "Cargo.lock", "# lock\n");
    stage(dir.path());
    let got = input(dir.path());
    assert_eq!(got.patch, "");
    assert_eq!(got.files_changed, 2);
    assert_eq!(got.excluded_paths.len(), 2);
    assert!(!got.truncated);
}

#[test]
fn file_names_that_look_like_patterns_are_matched_literally() {
    let dir = init_repo_with_commit();
    write(dir.path(), "main.rs", "fn main_rs() {}\n");
    write(dir.path(), "*.rs", "fn star_rs() {}\n");
    write(dir.path(), "a[1].txt", "bracket file\n");
    write(dir.path(), ".env", "API_KEY=SUPERSECRET-VALUE\n");
    write(dir.path(), ":(top)x", "magic file\n");
    stage(dir.path());
    let got = input(dir.path());
    // Every included file is present once, and nothing that was left out slipped in.
    assert_eq!(sections(&got.patch), 4, "{}", got.patch);
    for kept in ["main_rs", "star_rs", "bracket file", "magic file"] {
        assert_eq!(got.patch.matches(kept).count(), 1, "{kept}");
    }
    assert!(!got.patch.contains("SUPERSECRET"));
}

#[test]
fn a_large_patch_is_cut_by_whole_files_smallest_first() {
    let dir = init_repo_with_commit();
    write(dir.path(), "small.txt", "one line\n");
    write(dir.path(), "medium.txt", &"medium line\n".repeat(20));
    write(dir.path(), "huge.txt", &"huge line of text\n".repeat(2000));
    stage(dir.path());
    let got = open(dir.path())
        .commit_message_input(options(2000))
        .unwrap();
    assert!(got.truncated);
    assert!(got.patch.len() <= 2000);
    assert!(got.patch.contains("one line"));
    assert!(got.patch.contains("medium line"));
    assert!(!got.patch.contains("huge line"));
    assert_eq!(got.excluded_paths, ["huge.txt (over the size limit)"]);
    // Whole files only: each piece starts at its header and ends at a line end.
    assert!(got.patch.starts_with("diff --git "));
    assert!(got.patch.ends_with('\n'));
    // The totals still count everything staged.
    assert_eq!(got.files_changed, 3);
    assert_eq!(got.insertions, 1 + 20 + 2000);

    // With room for everything, nothing is left out.
    let all = open(dir.path())
        .commit_message_input(options(1_000_000))
        .unwrap();
    assert!(!all.truncated);
    assert_eq!(sections(&all.patch), 3);
}

#[test]
fn a_file_too_big_for_the_limit_on_its_own_leaves_an_empty_patch() {
    let dir = init_repo_with_commit();
    write(dir.path(), "huge.txt", &"huge line\n".repeat(500));
    stage(dir.path());
    let got = open(dir.path()).commit_message_input(options(100)).unwrap();
    assert!(got.truncated);
    assert_eq!(got.patch, "");
    assert_eq!(got.excluded_paths, ["huge.txt (over the size limit)"]);
}

#[test]
fn more_files_than_fit_on_one_command_line_are_all_included() {
    let dir = init_repo_with_commit();
    for n in 0..250 {
        write(
            dir.path(),
            &format!("file{n:03}.txt"),
            &format!("content {n}\n"),
        );
    }
    stage(dir.path());
    let got = input(dir.path());
    assert_eq!(got.files_changed, 250);
    assert_eq!(sections(&got.patch), 250);
    assert!(got.patch.contains("content 0\n"));
    assert!(got.patch.contains("content 249\n"));
    assert!(got.excluded_paths.is_empty());
}

#[test]
fn files_with_long_paths_are_batched_by_the_size_of_their_names() {
    let dir = init_repo_with_commit();
    let folder = "d".repeat(180);
    fs::create_dir_all(dir.path().join(&folder)).unwrap();
    for n in 0..60 {
        write(
            dir.path(),
            &format!("{folder}/{}{n}.txt", "n".repeat(60)),
            &format!("long {n}\n"),
        );
    }
    stage(dir.path());
    let got = input(dir.path());
    assert_eq!(sections(&got.patch), 60);
}

#[test]
fn the_first_commit_in_a_new_repository_works() {
    let dir = init_repo();
    write(dir.path(), "hello.txt", "hello\n");
    stage(dir.path());
    let got = input(dir.path());
    assert_eq!(got.branch, "main");
    assert!(got.recent_subjects.is_empty());
    assert_eq!(got.files_changed, 1);
    assert!(got.patch.contains("+hello"));
}

#[test]
fn a_detached_head_is_described_as_such() {
    let dir = init_repo_with_commit();
    let sha = head(dir.path());
    run_git(dir.path(), &["checkout", "--detach", &sha]);
    write(dir.path(), "a.txt", "changed\n");
    stage(dir.path());
    assert_eq!(input(dir.path()).branch, "(detached HEAD)");
}

#[test]
fn names_that_are_not_ascii_are_kept() {
    let dir = init_repo_with_commit();
    write(dir.path(), "café.txt", "crème\n");
    stage(dir.path());
    let got = input(dir.path());
    assert!(got.patch.contains("café.txt"), "{}", got.patch);
    assert!(got.patch.contains("+crème"));
}

#[test]
fn files_marked_generated_in_gitattributes_are_left_out() {
    let dir = init_repo_with_commit();
    write(
        dir.path(),
        ".gitattributes",
        "api.gen.txt linguist-generated\n",
    );
    write(dir.path(), "api.gen.txt", "generated content\n");
    write(dir.path(), "api.txt", "written by hand\n");
    stage(dir.path());
    let got = input(dir.path());
    assert!(got.patch.contains("written by hand"));
    assert!(!got.patch.contains("generated content"));
    assert_eq!(got.excluded_paths, ["api.gen.txt (marked as generated)"]);
}

#[test]
fn the_repositorys_guidance_is_included_and_cut_to_a_size() {
    let dir = init_repo_with_commit();
    write(
        dir.path(),
        "AGENTS.md",
        &format!("Use short imperative subjects.\n{}", "x".repeat(5000)),
    );
    write(
        dir.path(),
        "CONTRIBUTING.md",
        "Not used when AGENTS.md exists.\n",
    );
    write(dir.path(), "a.txt", "changed\n");
    stage(dir.path());
    let guidance = input(dir.path()).guidance.unwrap();
    assert!(guidance.starts_with("AGENTS.md:\nUse short imperative subjects."));
    assert!(guidance.chars().count() <= "AGENTS.md:\n".len() + 3000);
    assert!(!guidance.contains("CONTRIBUTING"));

    fs::remove_file(dir.path().join("AGENTS.md")).unwrap();
    run_git(dir.path(), &["add", "-A"]);
    assert!(input(dir.path())
        .guidance
        .unwrap()
        .starts_with("CONTRIBUTING.md:\n"));

    fs::remove_file(dir.path().join("CONTRIBUTING.md")).unwrap();
    assert_eq!(input(dir.path()).guidance, None);
}

#[test]
fn deleted_files_and_mode_changes_are_described() {
    let dir = init_repo_with_commit();
    run_git(dir.path(), &["rm", "-q", "b.txt"]);
    let got = input(dir.path());
    assert_eq!(got.files_changed, 1);
    assert_eq!(got.deletions, 1);
    assert!(got.patch.contains("deleted file mode"));
    assert!(got.patch.contains("-bravo"));
}

#[test]
fn a_renamed_file_is_listed_as_a_new_and_an_old_path() {
    let dir = init_repo_with_commit();
    run_git(dir.path(), &["mv", "a.txt", "renamed.txt"]);
    let got = input(dir.path());
    // Renames are not detected, so each side is an ordinary change.
    assert_eq!(got.files_changed, 2);
    assert_eq!(sections(&got.patch), 2);
}

#[test]
fn a_file_replaced_by_a_folder_does_not_send_the_secret_below_it() {
    let dir = init_repo_with_commit();
    commit_file(dir.path(), "config", "plain\n", "Add config");
    // `config` becomes a folder holding a secret. A diff of the path `config` also covers it.
    fs::remove_file(dir.path().join("config")).unwrap();
    fs::create_dir(dir.path().join("config")).unwrap();
    write(dir.path(), "config/.env", "TOKEN=not-for-the-provider\n");
    stage(dir.path());
    let got = input(dir.path());
    assert!(!got.patch.contains("not-for-the-provider"), "{}", got.patch);
    assert!(!got.patch.contains("config/.env"), "{}", got.patch);
    assert!(
        got.excluded_paths
            .iter()
            .any(|p| p.starts_with("config/.env")),
        "{:?}",
        got.excluded_paths
    );
}

#[test]
fn files_in_secret_looking_folders_are_left_out_whatever_their_name() {
    let dir = init_repo_with_commit();
    fs::create_dir_all(dir.path().join("credentials")).unwrap();
    fs::create_dir_all(dir.path().join(".ssh")).unwrap();
    write(
        dir.path(),
        "credentials/service.json",
        "{\"k\":\"folder-secret\"}\n",
    );
    write(dir.path(), ".ssh/config.sample", "Host folder-secret\n");
    write(dir.path(), "ok.txt", "fine\n");
    stage(dir.path());
    let got = input(dir.path());
    assert!(!got.patch.contains("folder-secret"), "{}", got.patch);
    assert_eq!(sections(&got.patch), 1);
    assert_eq!(got.excluded_paths.len(), 2, "{:?}", got.excluded_paths);
}

#[cfg(unix)]
#[test]
fn guidance_that_is_a_symbolic_link_is_not_read() {
    let dir = init_repo_with_commit();
    let outside = tempfile::tempdir().unwrap();
    write(outside.path(), "creds.txt", "outside-secret\n");
    write(dir.path(), ".env", "TOKEN=inside-secret\n");
    std::os::unix::fs::symlink(
        outside.path().join("creds.txt"),
        dir.path().join("AGENTS.md"),
    )
    .unwrap();
    std::os::unix::fs::symlink(dir.path().join(".env"), dir.path().join("CONTRIBUTING.md"))
        .unwrap();
    write(dir.path(), "a.txt", "changed\n");
    stage(dir.path());
    let got = input(dir.path());
    assert_eq!(got.guidance, None, "{:?}", got.guidance);
}

#[test]
fn a_long_line_does_not_keep_later_small_changes_out() {
    let dir = init_repo_with_commit();
    // One changed line that is far too long for the limit, then a small two-line change.
    write(
        dir.path(),
        "a-long.txt",
        &format!("{}\n", "x".repeat(40_000)),
    );
    write(dir.path(), "z-small.txt", "one\ntwo\n");
    stage(dir.path());
    let got = open(dir.path())
        .commit_message_input(options(2_000))
        .unwrap();
    assert!(got.truncated);
    assert!(got.patch.contains("z-small.txt"), "{}", got.patch);
    assert!(!got.patch.contains("a-long.txt"));
    assert!(got
        .excluded_paths
        .iter()
        .any(|p| p.starts_with("a-long.txt") && p.contains("size limit")));
}

#[test]
fn a_huge_staged_file_is_left_out_without_being_held_in_memory() {
    let dir = init_repo_with_commit();
    // One 30 MB line. Nothing that size should be kept, and the small file still goes through.
    write(
        dir.path(),
        "big.txt",
        &format!("{}\n", "y".repeat(30 * 1024 * 1024)),
    );
    write(dir.path(), "small.txt", "tiny\n");
    stage(dir.path());
    let got = input(dir.path());
    assert!(got.truncated);
    assert!(got.patch.contains("small.txt"));
    assert!(!got.patch.contains("big.txt"));
    assert!(got.patch.len() < 100_000);
}

#[test]
fn a_text_converter_cannot_change_what_is_sent() {
    let dir = init_repo_with_commit();
    write(dir.path(), ".gitattributes", "*.txt diff=leak\n");
    run_git(
        dir.path(),
        &["config", "diff.leak.textconv", "echo CONVERTED-LEAK #"],
    );
    write(dir.path(), "a.txt", "staged change\n");
    stage(dir.path());
    let got = input(dir.path());
    assert!(got.patch.contains("staged change"), "{}", got.patch);
    assert!(!got.patch.contains("CONVERTED-LEAK"), "{}", got.patch);
}

#[test]
fn the_users_diff_prefix_settings_do_not_hide_the_patch() {
    let dir = init_repo_with_commit();
    for setting in ["diff.noprefix", "diff.mnemonicPrefix"] {
        run_git(dir.path(), &["config", setting, "true"]);
    }
    write(dir.path(), "a.txt", "changed under odd settings\n");
    stage(dir.path());
    let got = input(dir.path());
    assert!(
        got.patch.contains("changed under odd settings"),
        "{}",
        got.patch
    );
    assert!(got.excluded_paths.is_empty(), "{:?}", got.excluded_paths);
}

#[test]
fn names_git_has_to_quote_still_get_their_patch() {
    let dir = init_repo_with_commit();
    for name in ["we\"ird.txt", "back\\slash.txt", "tab\tname.txt"] {
        write(dir.path(), name, "quoted name content\n");
    }
    stage(dir.path());
    let got = input(dir.path());
    assert_eq!(sections(&got.patch), 3, "{}", got.patch);
    assert!(got.excluded_paths.is_empty(), "{:?}", got.excluded_paths);
}

#[cfg(unix)]
#[test]
fn a_file_that_becomes_a_symbolic_link_shows_both_sides() {
    let dir = init_repo_with_commit();
    commit_file(dir.path(), "link", "was a file\n", "Add link");
    fs::remove_file(dir.path().join("link")).unwrap();
    std::os::unix::fs::symlink("a.txt", dir.path().join("link")).unwrap();
    stage(dir.path());
    let got = input(dir.path());
    assert!(got.patch.contains("deleted file mode"), "{}", got.patch);
    assert!(got.patch.contains("new file mode 120000"), "{}", got.patch);
}

#[cfg(unix)]
#[test]
fn files_with_unreadable_names_still_count_in_the_totals() {
    use std::os::unix::ffi::OsStrExt;
    let dir = init_repo_with_commit();
    let name = std::ffi::OsStr::from_bytes(b"bad\xff.txt");
    fs::write(dir.path().join(name), "one\ntwo\nthree\n").unwrap();
    write(dir.path(), "ok.txt", "fine\n");
    stage(dir.path());
    let got = input(dir.path());
    assert_eq!(got.files_changed, 2);
    assert_eq!(got.insertions, 4);
    assert!(!got.patch.contains("three"), "{}", got.patch);
    assert!(got
        .excluded_paths
        .iter()
        .any(|p| p.contains("not readable")));
}

#[test]
fn an_unstaged_attributes_edit_cannot_bring_a_generated_file_back() {
    let dir = init_repo_with_commit();
    commit_file(
        dir.path(),
        ".gitattributes",
        "gen.txt linguist-generated\n",
        "Mark generated",
    );
    // The marking is removed in the working tree only.
    write(dir.path(), ".gitattributes", "");
    write(dir.path(), "gen.txt", "generated content\n");
    run_git(dir.path(), &["add", "gen.txt"]);
    let got = input(dir.path());
    assert!(!got.patch.contains("generated content"), "{}", got.patch);
    assert!(got
        .excluded_paths
        .iter()
        .any(|p| p.starts_with("gen.txt") && p.contains("generated")));
}
