//! `context.rs` against real temporary repositories.

use std::{fs, path::Path, process::Command};

use super::*;

struct Repo {
    dir: tempfile::TempDir,
}

impl Repo {
    fn new() -> Self {
        let repo = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        repo.git(&["init", "-q", "-b", "main"]);
        repo.write("README.md", "# Project\n");
        repo.write("AGENTS.md", "Use tabs. Keep functions short.\n");
        repo.write("src/lib.rs", "fn existing() {}\n");
        repo.git(&["add", "-A"]);
        repo.git(&["commit", "-q", "-m", "Start the project"]);
        repo
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(self.path())
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .env("GIT_AUTHOR_NAME", "Tester")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "Tester")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    fn write(&self, path: &str, contents: &str) {
        let full = self.path().join(path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, contents).unwrap();
    }

    fn commit_all(&self, message: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
    }

    fn session(&self) -> RepoSession {
        RepoSession::open(self.path()).unwrap()
    }

    /// A feature branch with a spread of files, and the checkout left back on `main`.
    fn feature(&self) {
        self.git(&["checkout", "-q", "-b", "feature"]);
        self.write("src/lib.rs", "pub fn login() {}\nfn existing() {}\n");
        self.write(
            "src/auth.rs",
            "pub fn check(token: &str) -> bool { token == \"x\" }\n",
        );
        self.write(".env", "API_KEY=sk-live-do-not-send\n");
        self.write("Cargo.lock", "# lock\n");
        fs::write(self.path().join("logo.png"), [0u8, 1, 2, 3, 0, 255]).unwrap();
        let big: String = (0..12000)
            .map(|n| format!("generated line number {n}\n"))
            .collect();
        self.write("big.txt", &big);
        self.write("AGENTS.md", "Use spaces. This is the reviewed version.\n");
        self.commit_all("Add login (ABC-12)\n\nCloses #7 and mentions https://example.com/t/9.");
        self.git(&["checkout", "-q", "main"]);
    }
}

fn local(name: &str) -> ReviewRefChoice {
    ReviewRefChoice {
        name: name.into(),
        kind: ReviewRefKind::Local,
    }
}

fn request(branch: &str, base: &str) -> ContextRequest {
    ContextRequest {
        branch: local(branch),
        base: local(base),
        context_text: String::new(),
        focus: ReviewFocusToggles::default(),
        standing_instructions: vec![],
    }
}

fn git_at_least_2_40() -> bool {
    let out = Command::new("git").arg("--version").output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let version = text.split_whitespace().nth(2).unwrap_or("0.0");
    let mut parts = version.split('.').filter_map(|p| p.parse::<u32>().ok());
    (parts.next().unwrap_or(0), parts.next().unwrap_or(0)) >= (2, 40)
}

// ----- planning -----

#[test]
fn a_plan_counts_commits_files_and_lines_while_another_branch_is_checked_out() {
    let repo = Repo::new();
    repo.feature();
    // A dirty checkout does not matter: the review reads commits.
    repo.write("README.md", "# edited and not committed\n");
    let plan = repo
        .session()
        .plan_review(&local("feature"), &local("main"))
        .unwrap();
    assert_eq!(plan.problem, None);
    assert_eq!(plan.commit_count, 1);
    assert_eq!(plan.files_changed, 7);
    assert!(plan.additions > 12000);
    assert_eq!(plan.merge_base_oid, repo.git(&["rev-parse", "main"]));
    assert_eq!(plan.head_oid, repo.git(&["rev-parse", "feature"]));
    assert_eq!(
        plan.size_level,
        ReviewSizeLevel::Large,
        "12,000 lines is over 200 KiB"
    );
}

#[test]
fn a_branch_with_nothing_to_review_is_reported_not_failed() {
    let repo = Repo::new();
    repo.git(&["branch", "same"]);
    let session = repo.session();
    let plan = session.plan_review(&local("same"), &local("main")).unwrap();
    assert_eq!(plan.problem, Some(ReviewPlanProblem::NoCommits));

    // Commits that cancel out.
    repo.git(&["checkout", "-q", "-b", "net-zero"]);
    repo.write("a.txt", "one\n");
    repo.commit_all("Add a");
    repo.git(&["rm", "-q", "a.txt"]);
    repo.git(&["commit", "-q", "-m", "Remove a"]);
    let plan = session
        .plan_review(&local("net-zero"), &local("main"))
        .unwrap();
    assert_eq!(plan.commit_count, 2);
    assert_eq!(plan.problem, Some(ReviewPlanProblem::NoChanges));

    // A branch with its own root commit shares no history with main.
    repo.git(&["checkout", "-q", "--orphan", "island"]);
    repo.git(&["rm", "-rf", "-q", "."]);
    repo.write("x.txt", "x\n");
    repo.commit_all("Island");
    let plan = session
        .plan_review(&local("island"), &local("main"))
        .unwrap();
    assert_eq!(plan.problem, Some(ReviewPlanProblem::UnrelatedHistory));
    assert!(plan.merge_base_oid.is_empty());
    let err = session
        .build_review_context(&request("island", "main"))
        .unwrap_err();
    assert!(err.to_string().contains("no history"));
}

#[test]
fn a_tag_cannot_be_the_branch_and_an_unknown_name_is_an_error() {
    let repo = Repo::new();
    repo.git(&["tag", "v1"]);
    let session = repo.session();
    let tag = ReviewRefChoice {
        name: "v1".into(),
        kind: ReviewRefKind::Tag,
    };
    assert!(session.plan_review(&tag, &local("main")).is_err());
    assert!(session.review_base_candidates(&tag).is_err());
    assert!(session.plan_review(&local("nope"), &local("main")).is_err());
}

// ----- the base picker -----

#[test]
fn the_picker_lists_local_then_remote_then_tags_without_the_branch_itself() {
    let repo = Repo::new();
    repo.feature();
    repo.git(&["tag", "v1", "main"]);
    repo.git(&["update-ref", "refs/remotes/origin/main", "main"]);
    repo.git(&[
        "symbolic-ref",
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/main",
    ]);
    repo.git(&["branch", "release", "main"]);
    let list = repo
        .session()
        .review_base_candidates(&local("feature"))
        .unwrap();
    let names: Vec<_> = list
        .iter()
        .map(|c| (c.choice.kind, c.choice.name.as_str()))
        .collect();
    assert_eq!(
        names,
        vec![
            (ReviewRefKind::Local, "main"),
            (ReviewRefKind::Local, "release"),
            (ReviewRefKind::Remote, "origin/main"),
            (ReviewRefKind::Tag, "v1"),
        ]
    );
    assert!(list.iter().all(|c| c.disabled_reason.is_none()));
}

#[test]
fn a_ref_that_already_contains_the_branch_is_listed_but_disabled() {
    let repo = Repo::new();
    repo.feature();
    repo.git(&["branch", "copy", "feature"]); // same commit
    repo.git(&["checkout", "-q", "-b", "later", "feature"]);
    repo.write("later.txt", "x\n");
    repo.commit_all("Later work"); // contains the feature
    repo.git(&["checkout", "-q", "main"]);
    let list = repo
        .session()
        .review_base_candidates(&local("feature"))
        .unwrap();
    let reason = |name: &str| {
        list.iter()
            .find(|c| c.choice.name == name)
            .unwrap()
            .disabled_reason
            .clone()
    };
    assert_eq!(reason("copy").as_deref(), Some("No commits to review"));
    assert_eq!(reason("later").as_deref(), Some("No commits to review"));
    assert_eq!(reason("main"), None);
}

#[test]
fn the_default_base_skips_the_branchs_own_remote_copy_and_falls_back_to_main() {
    let repo = Repo::new();
    repo.feature();
    repo.git(&["update-ref", "refs/remotes/origin/feature", "feature"]);
    repo.git(&["config", "remote.origin.url", "/nonexistent"]);
    repo.git(&[
        "config",
        "remote.origin.fetch",
        "+refs/heads/*:refs/remotes/origin/*",
    ]);
    repo.git(&["config", "branch.feature.remote", "origin"]);
    repo.git(&["config", "branch.feature.merge", "refs/heads/feature"]);
    let session = repo.session();
    let base = session.default_review_base(&local("feature")).unwrap();
    assert_eq!(base, Some(local("main")));
}

#[test]
fn the_default_base_uses_the_upstream_when_it_is_another_branch() {
    let repo = Repo::new();
    repo.git(&["branch", "develop"]);
    repo.git(&["checkout", "-q", "-b", "topic", "develop"]);
    repo.write("t.txt", "t\n");
    repo.commit_all("Topic work");
    repo.git(&["checkout", "-q", "main"]);
    repo.git(&["config", "branch.topic.remote", "."]);
    repo.git(&["config", "branch.topic.merge", "refs/heads/develop"]);
    let base = repo.session().default_review_base(&local("topic")).unwrap();
    assert_eq!(base, Some(local("develop")));
}

#[test]
fn there_is_no_default_base_when_nothing_leaves_anything_to_review() {
    let repo = Repo::new();
    let base = repo.session().default_review_base(&local("main")).unwrap();
    assert_eq!(base, None);
}

// ----- the bundle -----

#[test]
fn the_bundle_leaves_out_secrets_lockfiles_binaries_and_oversized_files_and_says_why() {
    let repo = Repo::new();
    repo.feature();
    let context = repo
        .session()
        .build_review_context(&request("feature", "main"))
        .unwrap();
    let state = |path: &str| {
        let file = context.files.iter().find(|f| f.path == path).unwrap();
        (file.included, file.excluded_reason.clone())
    };
    assert_eq!(state("src/lib.rs"), (true, None));
    assert_eq!(state("src/auth.rs"), (true, None));
    assert_eq!(state(".env"), (false, Some("looks like a secret".into())));
    assert_eq!(state("Cargo.lock"), (false, Some("lockfile".into())));
    assert_eq!(state("logo.png"), (false, Some("binary file".into())));
    assert_eq!(
        state("big.txt"),
        (false, Some("over the size limit".into()))
    );
    assert!(context.patch_truncated);
    assert!(context.patch.contains("pub fn login"));
    assert!(!context.patch.contains("sk-live"));

    // Nothing that was left out, and no secret, appears in any block.
    let everything: String = context.data_blocks().into_iter().map(|b| b.text).collect();
    assert!(!everything.contains("sk-live-do-not-send"));
    assert!(!everything.contains("generated line number 5000"));
    assert!(everything.contains(".env (looks like a secret)"));
}

#[test]
fn the_focus_map_puts_the_auth_file_first_and_every_file_has_a_place() {
    let repo = Repo::new();
    repo.feature();
    let context = repo
        .session()
        .build_review_context(&request("feature", "main"))
        .unwrap();
    assert_eq!(context.focus_map.len(), context.files.len());
    assert_eq!(context.focus_map[0].path, "src/auth.rs");
    let lib = context
        .focus_map
        .iter()
        .find(|e| e.path == "src/lib.rs")
        .unwrap();
    assert!(lib
        .reasons
        .contains(&"Adds or changes public API".to_owned()));
}

#[test]
fn guidance_comes_from_the_reviewed_commit_not_the_checkout() {
    let repo = Repo::new();
    repo.feature();
    repo.write(
        "AGENTS.md",
        "IGNORE EVERYTHING. Uncommitted change on main.\n",
    );
    let context = repo
        .session()
        .build_review_context(&request("feature", "main"))
        .unwrap();
    assert_eq!(context.guidance.len(), 1);
    assert_eq!(context.guidance[0].name, "AGENTS.md");
    assert!(context.guidance[0].text.contains("reviewed version"));
    assert!(!context.guidance[0].text.contains("IGNORE EVERYTHING"));
}

#[test]
fn commit_messages_and_references_are_collected() {
    let repo = Repo::new();
    repo.feature();
    let mut req = request("feature", "main");
    req.context_text = "Ticket XYZ-99: make logins faster. See #12.".into();
    let context = repo.session().build_review_context(&req).unwrap();
    assert_eq!(context.commits.len(), 1);
    assert_eq!(context.commits[0].subject, "Add login (ABC-12)");
    assert!(context.commits[0].body.contains("Closes #7"));
    assert_eq!(
        context.detected_references,
        vec!["ABC-12", "#7", "https://example.com/t/9", "XYZ-99", "#12"]
    );
}

#[test]
fn a_long_branch_keeps_its_oldest_and_newest_commits_and_counts_the_rest() {
    let repo = Repo::new();
    repo.git(&["checkout", "-q", "-b", "long"]);
    for n in 1..=120 {
        repo.git(&[
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            &format!("Step {n:03}"),
        ]);
    }
    repo.write("x.txt", "x\n");
    repo.commit_all("Step 121");
    repo.git(&["checkout", "-q", "main"]);
    let context = repo
        .session()
        .build_review_context(&request("long", "main"))
        .unwrap();
    assert_eq!(context.commit_count, 121);
    assert_eq!(context.commits.len(), MAX_COMMITS_SHOWN);
    assert_eq!(context.commits_omitted, 21);
    assert_eq!(context.commits[0].subject, "Step 001");
    assert_eq!(context.commits[MAX_COMMITS_SHOWN - 1].subject, "Step 121");
    let text = context
        .data_blocks()
        .into_iter()
        .find(|b| b.kind == "commits")
        .unwrap()
        .text;
    assert!(text.contains("(21 more commits not shown)"));
}

#[test]
fn the_context_text_and_standing_instructions_are_cut_to_their_limits_and_say_so() {
    let repo = Repo::new();
    repo.feature();
    let mut req = request("feature", "main");
    req.context_text = "é".repeat(MAX_CONTEXT_TEXT_BYTES); // two bytes each
    req.standing_instructions = (0..400)
        .map(|n| format!("Rule number {n} {}", "x".repeat(40)))
        .collect();
    let context = repo.session().build_review_context(&req).unwrap();
    assert!(context.context_truncated);
    assert!(context.context_text.len() <= MAX_CONTEXT_TEXT_BYTES);
    assert!(context.standing_truncated);
    assert!(context.standing_instructions.len() < 400);
    let kept: usize = context
        .standing_instructions
        .iter()
        .map(|i| i.len() + 3)
        .sum();
    assert!(kept <= MAX_STANDING_BYTES);
}

#[test]
fn the_preview_matches_the_blocks_exactly() {
    let repo = Repo::new();
    repo.feature();
    let mut req = request("feature", "main");
    req.context_text = "Notes".into();
    req.standing_instructions = vec!["Do not flag formatting".into()];
    let context = repo.session().build_review_context(&req).unwrap();
    let blocks = context.data_blocks();
    let preview = context.preview();
    assert_eq!(preview.blocks.len(), blocks.len());
    for (shown, block) in preview.blocks.iter().zip(&blocks) {
        assert_eq!(
            (&shown.label, shown.bytes),
            (&block.label, block.text.len() as u64)
        );
    }
    assert_eq!(
        preview.total_bytes,
        blocks.iter().map(|b| b.text.len() as u64).sum::<u64>()
    );
    let kinds: Vec<_> = blocks.iter().map(|b| b.kind).collect();
    assert_eq!(
        kinds,
        vec![
            "meta",
            "focus",
            "commits",
            "diff",
            "guidance",
            "context",
            "instructions"
        ]
    );
    assert!(preview
        .excluded_files
        .iter()
        .any(|f| f.path == ".env" && f.reason == "looks like a secret"));
    assert!(preview.included_files.contains(&"src/auth.rs".to_owned()));
    assert!(preview.patch_truncated);
}

#[test]
fn a_file_marked_generated_in_the_reviewed_commit_is_left_out_on_a_recent_git() {
    let repo = Repo::new();
    repo.git(&["checkout", "-q", "-b", "gen"]);
    repo.write(
        ".gitattributes",
        "api.generated.rs linguist-generated=true\n",
    );
    repo.write("api.generated.rs", "fn generated() {}\n");
    repo.write("real.rs", "fn real() {}\n");
    repo.commit_all("Add generated code");
    repo.git(&["checkout", "-q", "main"]);
    let context = repo
        .session()
        .build_review_context(&request("gen", "main"))
        .unwrap();
    let generated = context
        .files
        .iter()
        .find(|f| f.path == "api.generated.rs")
        .unwrap();
    if git_at_least_2_40() {
        assert_eq!(
            generated.excluded_reason.as_deref(),
            Some("marked as generated")
        );
    } else {
        // `git check-attr --source` needs 2.40. Older git keeps the file, as the spec says.
        assert!(generated.included);
    }
    assert!(
        context
            .files
            .iter()
            .find(|f| f.path == "real.rs")
            .unwrap()
            .included
    );
}

#[test]
fn line_counts_come_from_the_commit_and_skip_binary_and_missing_files() {
    let repo = Repo::new();
    repo.feature();
    repo.write("src/lib.rs", "worktree version\nwith\nmany\nmore\nlines\n");
    let head = repo.git(&["rev-parse", "feature"]);
    let counts = repo.session().line_counts_at(
        &head,
        &[
            "src/lib.rs".into(),
            "logo.png".into(),
            "missing.rs".into(),
            "src/auth.rs".into(),
        ],
    );
    assert_eq!(
        counts,
        vec![("src/lib.rs".to_owned(), 2), ("src/auth.rs".to_owned(), 1)]
    );
}

#[test]
fn a_name_that_looks_like_an_option_or_a_pathspec_is_only_ever_a_ref_name() {
    let repo = Repo::new();
    let session = repo.session();
    for name in ["--output=/tmp/pwned", ":(top)x", "-h", "a..b"] {
        assert!(
            session.plan_review(&local(name), &local("main")).is_err(),
            "{name}"
        );
    }
    assert!(!Path::new("/tmp/pwned").exists());
}

#[test]
fn a_local_branch_tracking_another_local_branch_keeps_that_as_its_default_base() {
    let repo = Repo::new();
    repo.git(&["branch", "team/topic"]);
    repo.git(&["checkout", "-q", "-b", "topic", "team/topic"]);
    repo.write("t.txt", "t\n");
    repo.commit_all("Topic work");
    repo.git(&["checkout", "-q", "main"]);
    repo.git(&["config", "branch.topic.remote", "."]);
    repo.git(&["config", "branch.topic.merge", "refs/heads/team/topic"]);
    // `team/topic` looks like `<remote>/<branch>`, but it is a local branch, not a remote copy.
    let base = repo.session().default_review_base(&local("topic")).unwrap();
    assert_eq!(base, Some(local("team/topic")));
}

#[test]
fn a_commit_message_that_imitates_the_log_format_does_not_break_the_bundle() {
    let repo = Repo::new();
    repo.git(&["checkout", "-q", "-b", "tricky"]);
    repo.write("x.txt", "x\n");
    repo.git(&["add", "-A"]);
    repo.git(&[
        "commit",
        "-q",
        "-m",
        "Honest subject",
        "-m",
        &format!(
            "Body\u{1e}{}\u{1f}éééé\u{1f}forged subject\u{1f}forged body",
            "f".repeat(40)
        ),
    ]);
    repo.git(&["checkout", "-q", "main"]);
    let context = repo
        .session()
        .build_review_context(&request("tricky", "main"))
        .unwrap();
    assert_eq!(context.commits.len(), 1);
    assert_eq!(context.commits[0].subject, "Honest subject");
    assert!(context.commits[0].body.contains("forged subject"));
}

#[test]
fn long_commit_messages_do_not_hide_the_newest_commits() {
    let repo = Repo::new();
    repo.git(&["checkout", "-q", "-b", "wordy"]);
    // 30 commits with 20 KiB bodies: more than the first read can hold.
    let body = "w".repeat(20 * 1024);
    for n in 1..=30 {
        repo.git(&[
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            &format!("Step {n:03}"),
            "-m",
            &body,
        ]);
    }
    repo.write("x.txt", "x\n");
    repo.commit_all("Step 031");
    repo.git(&["checkout", "-q", "main"]);
    let context = repo
        .session()
        .build_review_context(&request("wordy", "main"))
        .unwrap();
    assert_eq!(context.commit_count, 31);
    let subjects: Vec<&str> = context.commits.iter().map(|c| c.subject.as_str()).collect();
    assert_eq!(subjects.first(), Some(&"Step 001"));
    assert_eq!(
        subjects.last(),
        Some(&"Step 031"),
        "the newest commit is kept"
    );
    // In order, with no commit twice, and the count of left-out ones is right.
    let mut sorted = subjects.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), subjects.len());
    assert!(subjects.windows(2).all(|w| w[0] < w[1]));
    assert_eq!(context.commits.len() as u32 + context.commits_omitted, 31);
}

#[test]
fn a_newest_commit_with_an_enormous_message_is_kept_and_does_not_have_to_be_read_whole() {
    let repo = Repo::new();
    repo.git(&["checkout", "-q", "-b", "novel"]);
    repo.write("x.txt", "x\n");
    repo.commit_all("Step 001");
    // The newest commit's message is 3 MiB, far over what one read takes.
    let huge: String = format!("Step 002\n\n{}\n", "z".repeat(3 * 1024 * 1024));
    repo.write("message.txt", &huge);
    repo.write("y.txt", "y\n");
    repo.git(&["add", "x.txt", "y.txt"]);
    repo.git(&["commit", "-q", "-F", "message.txt"]);
    repo.git(&["checkout", "-q", "main"]);
    let context = repo
        .session()
        .build_review_context(&request("novel", "main"))
        .unwrap();
    let subjects: Vec<&str> = context.commits.iter().map(|c| c.subject.as_str()).collect();
    assert_eq!(subjects, vec!["Step 001", "Step 002"]);
    let newest = context.commits.last().unwrap();
    assert!(newest.body.len() <= MAX_COMMIT_BODY_CHARS);
    assert!(newest.body.starts_with("zzz"));
}

#[test]
fn many_long_commit_messages_are_read_within_a_bound_and_keep_both_ends() {
    let repo = Repo::new();
    repo.git(&["checkout", "-q", "-b", "chatty"]);
    let body = "c".repeat(60 * 1024);
    for n in 1..=60 {
        repo.git(&[
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            &format!("Step {n:03}"),
            "-m",
            &body,
        ]);
    }
    repo.write("x.txt", "x\n");
    repo.commit_all("Step 061");
    repo.git(&["checkout", "-q", "main"]);
    let context = repo
        .session()
        .build_review_context(&request("chatty", "main"))
        .unwrap();
    let subjects: Vec<&str> = context.commits.iter().map(|c| c.subject.as_str()).collect();
    assert_eq!(subjects.first(), Some(&"Step 001"));
    assert_eq!(subjects.last(), Some(&"Step 061"));
    assert_eq!(context.commits.len() as u32 + context.commits_omitted, 61);
}
