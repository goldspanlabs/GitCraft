use super::*;
use crate::review::model::*;

const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

fn review() -> Review {
    Review {
        schema_version: SCHEMA_VERSION,
        id: "r".repeat(32),
        repo_path_hint: String::new(),
        branch: "feature-x".into(),
        branch_kind: ReviewBranchKind::Local,
        base_ref: "refs/heads/main".into(),
        base_oid: "b".repeat(40),
        merge_base_oid: "c".repeat(40),
        head_oid: HEAD.into(),
        created_at_ms: 0,
        updated_at_ms: 1_700_000_000_000,
        last_reviewed_at_ms: Some(1_700_000_000_000),
        state: ReviewState::Active,
        finished: vec![],
        settings: ReviewSettings {
            agent: ReviewAgent {
                adapter: "claude_code".into(),
                profile_id: None,
                model: None,
                effort: None,
                depth: ReviewDepth::Standard,
            },
            focus: ReviewFocusToggles::default(),
            context_text: "TICKET: secret plan".into(),
        },
        intent: None,
        snapshots: vec![],
        size_bytes: 0,
        open_comments: 0,
        resolved_comments: 0,
    }
}

fn comment(
    id: &str,
    path: &str,
    start: u32,
    end: u32,
    status: ReviewCommentStatus,
) -> ReviewComment {
    ReviewComment {
        id: id.into(),
        review_id: "r".into(),
        run_id: Some("run".into()),
        origin: ReviewCommentOrigin::Agent,
        commit_oid: HEAD.into(),
        path: path.into(),
        line_start: start,
        line_end: end,
        severity: ReviewSeverity::High,
        category: "security".into(),
        title: format!("Title {id}"),
        rationale: format!("Agent explanation {id}."),
        suggested_patch: None,
        confidence: None,
        status,
        resolved_by: None,
        reopened_at_ms: None,
        checks: vec![],
        created_at_ms: 0,
        updated_at_ms: 0,
    }
}

fn detail(comments: Vec<ReviewComment>) -> ReviewDetail {
    let review = review();
    ReviewDetail {
        phase: ReviewPhase::ChangesRequested,
        review,
        runs: vec![],
        comments,
        conversation: ReviewConversation {
            messages: vec![ReviewMessage {
                id: "m".into(),
                review_id: "r".into(),
                role: ReviewMessageRole::User,
                kind: ReviewMessageKind::Text,
                text: "PRIVATE CONVERSATION".into(),
                pointer: None,
                state: ReviewMessageState::Sent,
                run_id: None,
                created_at_ms: 0,
            }],
            ..ReviewConversation::default()
        },
        instructions: vec![],
        viewed: vec![],
    }
}

#[test]
fn dates_are_formatted_in_utc() {
    assert_eq!(date_from_ms(0), "1970-01-01");
    assert_eq!(date_from_ms(1_700_000_000_000), "2023-11-14");
    assert_eq!(date_from_ms(951_782_400_000), "2000-02-29");
    assert_eq!(date_from_ms(1_709_164_800_000), "2024-02-29");
    assert_eq!(date_from_ms(4_102_444_799_000), "2099-12-31");
}

#[test]
fn inline_code_and_fences_are_longer_than_any_run_inside() {
    assert_eq!(inline_code("plain"), "`plain`");
    assert_eq!(inline_code("a`b"), "``a`b``");
    assert_eq!(inline_code("`edge`"), "`` `edge` ``");
    assert_eq!(inline_code("two\nlines"), "`two lines`");
    assert_eq!(fenced("code"), "```\ncode\n```\n");
    assert_eq!(fenced("has ``` inside"), "````\nhas ``` inside\n````\n");
    assert_eq!(fenced("a\n`````\nb\n"), "``````\na\n`````\nb\n``````\n");
}

#[test]
fn the_markdown_groups_by_file_in_order_and_includes_only_open_comments_by_default() {
    let d = detail(vec![
        comment("b", "src/z.rs", 10, 12, ReviewCommentStatus::Open),
        comment("a2", "src/a.rs", 30, 30, ReviewCommentStatus::Open),
        comment("a1", "src/a.rs", 3, 4, ReviewCommentStatus::Open),
        comment("skip", "src/a.rs", 1, 1, ReviewCommentStatus::Resolved),
        comment("file", "src/z.rs", 0, 0, ReviewCommentStatus::Open),
    ]);
    let md = review_as_markdown(&d, Selection::Open);
    assert!(md.starts_with(
        "# Review of `feature-x` against `main`\n\nCommit `0123456` · 2023-11-14 · 4 comments\n"
    ));
    assert_eq!(md.matches("## `src/a.rs`").count(), 1);
    assert_eq!(md.matches("## `src/z.rs`").count(), 1);
    let order: Vec<usize> = ["Title a1", "Title a2", "Title file", "Title b"]
        .iter()
        .map(|t| md.find(t).unwrap())
        .collect();
    assert!(order.windows(2).all(|w| w[0] < w[1]), "{md}");
    assert!(
        md.contains("`src/a.rs:3-4`") && md.contains("`src/a.rs:30`") && md.contains("`src/z.rs`")
    );
    assert!(!md.contains("Title skip"));
    assert!(md.contains("(High, security)"));
}

#[test]
fn selecting_by_id_or_all_includes_other_statuses() {
    let d = detail(vec![
        comment("a", "a.rs", 1, 1, ReviewCommentStatus::Resolved),
        comment("b", "a.rs", 2, 2, ReviewCommentStatus::Open),
        comment("c", "a.rs", 3, 3, ReviewCommentStatus::Open),
    ]);
    let ids = ["a".to_owned()];
    let one = review_as_markdown(&d, Selection::Ids(&ids));
    assert!(one.contains("Title a") && !one.contains("Title b") && one.contains("1 comment\n"));
    let all = review_as_markdown(&d, Selection::All);
    assert!(all.contains("3 comments"));
}

#[test]
fn nothing_selected_says_so_in_both_formats() {
    let d = detail(vec![comment(
        "a",
        "a.rs",
        1,
        1,
        ReviewCommentStatus::Resolved,
    )]);
    assert!(review_as_markdown(&d, Selection::Open).contains("_No comments selected._"));
    assert!(review_as_prompt(&d, Selection::Open).contains("There are no comments to address."));
    assert!(review_as_markdown(&d, Selection::Ids(&[])).contains("_No comments selected._"));
}

#[test]
fn a_hostile_comment_cannot_break_the_comments_after_it() {
    let mut hostile = comment("a", "a.rs", 1, 1, ReviewCommentStatus::Open);
    hostile.title = "Title\n# Injected heading".into();
    hostile.rationale = "Text\n```\nopen fence that is never closed\n# not a heading\n".into();
    hostile.suggested_patch = Some("+code with ``` fence\n+and `````` more".into());
    let next = comment("b", "a.rs", 5, 5, ReviewCommentStatus::Open);
    let md = review_as_markdown(&detail(vec![hostile, next]), Selection::Open);
    // The title is one line, so it cannot start a heading of its own.
    assert!(md.contains("### Title # Injected heading ·"));
    assert!(!md.lines().any(|l| l == "# Injected heading"));
    // The body is quoted, so its fence and heading stay inside the quote.
    assert!(md.contains("> ```\n> open fence that is never closed\n> # not a heading\n"));
    assert!(!md.lines().any(|l| l == "# not a heading"));
    // The patch is fenced with more backticks than it contains.
    assert!(md.contains("```````\n+code with ``` fence\n+and `````` more\n```````\n"));
    // And the next comment starts as an ordinary heading, outside any quote.
    assert!(md.lines().any(|l| l.starts_with("### Title b ·")));
}

#[test]
fn a_path_with_backticks_is_quoted_safely() {
    let md = review_as_markdown(
        &detail(vec![comment(
            "a",
            "we`ird.rs",
            1,
            1,
            ReviewCommentStatus::Open,
        )]),
        Selection::Open,
    );
    assert!(md.contains("## ``we`ird.rs``"));
}

#[test]
fn neither_export_includes_a_message_outside_a_thread_or_the_pasted_context() {
    let mut c = comment("a", "a.rs", 1, 1, ReviewCommentStatus::Open);
    c.suggested_patch = Some("+fix".into());
    let d = detail(vec![c]);
    for text in [
        review_as_markdown(&d, Selection::All),
        review_as_prompt(&d, Selection::All),
    ] {
        assert!(!text.contains("PRIVATE CONVERSATION"));
        assert!(!text.contains("TICKET: secret plan"));
    }
}

#[test]
fn the_prompt_names_the_branch_and_commit_and_numbers_the_points() {
    let mut first = comment("a", "src/a.rs", 3, 4, ReviewCommentStatus::Open);
    first.suggested_patch = Some("+check()\n".into());
    first.rationale = "Line one.\nLine two.".into();
    let second = comment("b", "src/b.rs", 9, 9, ReviewCommentStatus::Open);
    let prompt = review_as_prompt(&detail(vec![second, first]), Selection::Open);
    assert!(prompt.starts_with("Address the review comments below on branch `feature-x` (commit `0123456`, compared with `main`)."));
    assert!(prompt.contains(
        "1. `src/a.rs:3-4` (High): Title a\n   Problem:\n   > Line one.\n   > Line two.\n"
    ));
    assert!(prompt
        .contains("   A possible change (check it before using):\n   ```\n   +check()\n   ```\n"));
    assert!(prompt.contains("2. `src/b.rs:9` (High): Title b\n"));
}

const OLD_HEAD: &str = "9999999999999999999999999999999999999999";

fn earlier(mut c: ReviewComment) -> ReviewComment {
    c.commit_oid = OLD_HEAD.into();
    c
}

#[test]
fn every_unresolved_comment_is_exported_and_outdated_ones_say_so() {
    let d = detail(vec![
        comment("now", "a.rs", 1, 1, ReviewCommentStatus::Open),
        earlier(comment("old", "a.rs", 3, 3, ReviewCommentStatus::Open)),
        comment("done", "a.rs", 5, 5, ReviewCommentStatus::Resolved),
    ]);
    let note = "outdated, made against commit `9999999`, so its lines may have moved";
    for out in [
        review_as_markdown(&d, Selection::Open),
        review_as_prompt(&d, Selection::Open),
    ] {
        assert!(
            out.contains("Title now") && out.contains("Title old"),
            "{out}"
        );
        assert_eq!(out.matches(note).count(), 1, "{out}");
        assert!(!out.contains("Title done") && !out.contains("PRIVATE CONVERSATION"));
    }
    assert!(review_as_markdown(&d, Selection::Open).contains("2 comments\n"));
}

#[test]
fn a_comment_that_moved_is_exported_at_its_new_place() {
    let mut moved = earlier(comment("m", "a.rs", 3, 3, ReviewCommentStatus::Open));
    moved.checks.push(ReviewCommentCheck {
        run_id: "run".into(),
        head_oid: HEAD.into(),
        report: ReviewReport::StillPresent,
        anchor: Some(ReviewAnchor {
            path: "b.rs".into(),
            line_start: 40,
            line_end: 41,
        }),
        reason: String::new(),
    });
    let d = detail(vec![moved]);
    let md = review_as_markdown(&d, Selection::Open);
    assert!(
        md.contains("## `b.rs`") && md.contains("`b.rs:40-41`"),
        "{md}"
    );
    assert!(!md.contains("outdated"));
    assert!(review_as_prompt(&d, Selection::Open).contains("1. `b.rs:40-41` (High)"));
}

fn reviewed(id: &str) -> ReviewRun {
    ReviewRun {
        id: id.into(),
        review_id: "r".into(),
        kind: ReviewRunKind::Review,
        supervisor_run_id: None,
        head_oid: HEAD.into(),
        base_oid: "b".repeat(40),
        merge_base_oid: "c".repeat(40),
        state: ReviewRunOutcome::Succeeded,
        started_at_ms: None,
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

#[test]
fn the_decision_and_summary_of_the_current_review_are_included() {
    let mut d = detail(vec![]);
    d.runs = vec![reviewed("run")];
    d.review.finished = vec![FinishedReview {
        run_id: "run".into(),
        decision: ReviewDecision::RequestChanges,
        summary: "Please fix ``` this".into(),
        finished_at_ms: 0,
    }];
    let md = review_as_markdown(&d, Selection::Open);
    assert!(
        md.contains("Decision: Request changes") && md.contains("> Please fix ``` this"),
        "{md}"
    );
    let prompt = review_as_prompt(&d, Selection::Open);
    assert!(prompt.contains("> Please fix ``` this") && !prompt.contains("Decision:"));

    // A newer review makes the decision stop counting.
    d.runs.push(reviewed("newer"));
    for out in [
        review_as_markdown(&d, Selection::Open),
        review_as_prompt(&d, Selection::Open),
    ] {
        assert!(!out.contains("Please fix") && !out.contains("Decision:"));
    }
}

#[test]
fn the_prompt_quotes_explanations_and_indents_by_the_width_of_the_item_number() {
    let comments: Vec<ReviewComment> = (1..=12)
        .map(|n| {
            let mut c = comment(&format!("c{n:02}"), "a.rs", n, n, ReviewCommentStatus::Open);
            c.rationale = if n == 10 {
                "Opens a fence\n```\nand never closes it\n# not a heading".into()
            } else {
                "Plain problem.".into()
            };
            c.suggested_patch = Some("+fix".into());
            c
        })
        .collect();
    let prompt = review_as_prompt(&detail(comments), Selection::Open);
    // Items 1 to 9 continue at three spaces, items 10 and up at four.
    assert!(prompt.contains("\n9. `a.rs:9`"));
    assert!(prompt.contains("   Problem:\n   > Plain problem.\n   A possible change"));
    assert!(prompt.contains("\n10. `a.rs:10`"));
    assert!(prompt.contains(
        "    Problem:\n    > Opens a fence\n    > ```\n    > and never closes it\n    > # not a heading\n    A possible change"
    ));
    assert!(prompt.contains("    ```\n    +fix\n    ```\n"));
    // The next item after the hostile one starts as an item, outside the quote.
    assert!(prompt.lines().any(|l| l.starts_with("11. `a.rs:11`")));
    // No explanation line is left unquoted.
    for line in prompt
        .lines()
        .filter(|l| l.contains("never closes") || l.contains("not a heading"))
    {
        assert!(line.trim_start().starts_with("> "), "{line}");
    }
}

#[test]
fn a_review_that_has_not_succeeded_does_not_make_comments_outdated() {
    let mut d = detail(vec![comment("a", "a.rs", 3, 3, ReviewCommentStatus::Open)]);
    let mut failed = reviewed("second");
    failed.head_oid = "7".repeat(40);
    failed.state = ReviewRunOutcome::Failed;
    d.runs = vec![reviewed("run"), failed];
    // The store moves the review's head to the newest run, whatever became of it.
    d.review.head_oid = "7".repeat(40);
    for out in [
        review_as_markdown(&d, Selection::Open),
        review_as_prompt(&d, Selection::Open),
    ] {
        assert!(!out.contains("outdated"), "{out}");
        assert!(
            out.contains("`0123456`") && !out.contains("7777777"),
            "{out}"
        );
    }
}

fn message(comment: &str, role: ReviewMessageRole, text: &str) -> ReviewMessage {
    ReviewMessage {
        id: text.into(),
        review_id: "r".into(),
        role,
        kind: match role {
            ReviewMessageRole::Agent => ReviewMessageKind::Answer,
            _ => ReviewMessageKind::Text,
        },
        text: text.into(),
        pointer: Some(ReviewPointer {
            comment_id: Some(comment.into()),
            path: None,
            line_start: None,
            line_end: None,
        }),
        state: ReviewMessageState::Sent,
        run_id: None,
        created_at_ms: 0,
    }
}

const LATER_STANDS: &str = "Where a reply differs from its comment, the later one stands.";

#[test]
fn the_prompt_carries_each_comments_thread_in_order() {
    let mut d = detail(vec![
        comment("a", "a.rs", 1, 1, ReviewCommentStatus::Open),
        comment("b", "b.rs", 2, 2, ReviewCommentStatus::Open),
    ]);
    d.conversation.messages = vec![
        message("a", ReviewMessageRole::User, "Why?\nIt is checked."),
        message("b", ReviewMessageRole::User, "About b."),
        message("a", ReviewMessageRole::Agent, "Not on this path."),
        message("a", ReviewMessageRole::User, "Then guard it."),
    ];
    let prompt = review_as_prompt(&d, Selection::Open);
    assert!(prompt.contains(LATER_STANDS), "{prompt}");
    assert!(
        prompt.contains(
            "   Replies:\n   The author:\n   > Why?\n   > It is checked.\n   The reviewer:\n   \
             > Not on this path.\n   The author:\n   > Then guard it.\n"
        ),
        "{prompt}"
    );
    let second = prompt.find("2. `b.rs:2`").unwrap();
    assert!(prompt.find("About b.").unwrap() > second);
    assert!(prompt.find("Then guard it.").unwrap() < second);

    d.conversation.messages.clear();
    let bare = review_as_prompt(&d, Selection::Open);
    assert!(!bare.contains(LATER_STANDS) && !bare.contains("Replies:"));
    assert!(!review_as_markdown(&d, Selection::Open).contains("Replies:"));
}

#[test]
fn a_thread_cannot_break_out_of_the_prompt() {
    let mut d = detail(vec![
        comment("a", "a.rs", 1, 1, ReviewCommentStatus::Open),
        comment("b", "b.rs", 2, 2, ReviewCommentStatus::Open),
    ]);
    d.conversation.messages = vec![message(
        "a",
        ReviewMessageRole::User,
        "```\n# Heading\n10. fake",
    )];
    let prompt = review_as_prompt(&d, Selection::Open);
    assert!(
        prompt.contains("   > ```\n   > # Heading\n   > 10. fake\n"),
        "{prompt}"
    );
    assert!(!prompt.lines().any(|l| l == "# Heading" || l == "10. fake"));
    assert!(prompt.lines().any(|l| l.starts_with("2. `b.rs:2`")));
}

#[test]
fn pasted_text_notes_and_resolved_threads_stay_out() {
    let mut d = detail(vec![
        comment("a", "a.rs", 1, 1, ReviewCommentStatus::Open),
        comment("done", "a.rs", 2, 2, ReviewCommentStatus::Resolved),
    ]);
    let mut messages = vec![message("done", ReviewMessageRole::User, "SETTLED")];
    for kind in [
        ReviewMessageKind::Pasted,
        ReviewMessageKind::Context,
        ReviewMessageKind::StandingInstruction,
        ReviewMessageKind::ProposalNotice,
    ] {
        let mut m = message("a", ReviewMessageRole::User, "HIDDEN");
        m.kind = kind;
        messages.push(m);
    }
    messages.push(message("a", ReviewMessageRole::System, "HIDDEN"));
    d.conversation.messages = messages;
    let prompt = review_as_prompt(&d, Selection::Open);
    assert!(
        !prompt.contains("HIDDEN") && !prompt.contains("SETTLED"),
        "{prompt}"
    );
    assert!(!prompt.contains("Replies:") && !prompt.contains(LATER_STANDS));
}
