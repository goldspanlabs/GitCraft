use super::*;
use crate::review::model::*;

const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

fn review() -> Review {
    Review {
        schema_version: SCHEMA_VERSION,
        id: "r".repeat(32),
        repo_path_hint: String::new(),
        branch: "feature-x".into(),
        branch_kind: BranchKind::Local,
        base_ref: "refs/heads/main".into(),
        base_oid: "b".repeat(40),
        merge_base_oid: "c".repeat(40),
        head_oid: HEAD.into(),
        created_at_ms: 0,
        updated_at_ms: 1_700_000_000_000,
        last_reviewed_at_ms: Some(1_700_000_000_000),
        state: ReviewState::Active,
        marked_ready: false,
        settings: ReviewSettings {
            agent: ReviewAgent {
                adapter: "claude_code".into(),
                profile_id: None,
                model: None,
                effort: None,
                depth: ReviewDepth::Standard,
            },
            focus: FocusToggles::default(),
            context_text: "TICKET: secret plan".into(),
        },
        intent: None,
        snapshot_heads: vec![],
        size_bytes: 0,
    }
}

fn comment(id: &str, path: &str, start: u32, end: u32, status: CommentStatus) -> Comment {
    Comment {
        id: id.into(),
        review_id: "r".into(),
        run_id: Some("run".into()),
        origin: CommentOrigin::Agent,
        commit_oid: HEAD.into(),
        path: path.into(),
        line_start: start,
        line_end: end,
        severity: Severity::High,
        category: "security".into(),
        title: format!("Title {id}"),
        rationale: format!("Agent explanation {id}."),
        suggested_patch: None,
        confidence: None,
        status,
        edited_body: None,
        dismissal_reason: None,
        created_at_ms: 0,
        updated_at_ms: 0,
    }
}

fn detail(comments: Vec<Comment>) -> ReviewDetail {
    let review = review();
    ReviewDetail {
        phase: ReviewPhase::ChangesRequested,
        review,
        runs: vec![],
        comments,
        conversation: Conversation {
            messages: vec![Message {
                id: "m".into(),
                review_id: "r".into(),
                role: MessageRole::User,
                kind: MessageKind::Text,
                text: "PRIVATE CONVERSATION".into(),
                pointer: None,
                state: MessageState::Sent,
                run_id: None,
                created_at_ms: 0,
            }],
            ..Conversation::default()
        },
        instructions: vec![],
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
fn the_markdown_groups_by_file_in_order_and_includes_only_accepted_comments_by_default() {
    let d = detail(vec![
        comment("b", "src/z.rs", 10, 12, CommentStatus::Accepted),
        comment("a2", "src/a.rs", 30, 30, CommentStatus::Accepted),
        comment("a1", "src/a.rs", 3, 4, CommentStatus::Accepted),
        comment("skip", "src/a.rs", 1, 1, CommentStatus::Dismissed),
        comment("maybe", "src/a.rs", 2, 2, CommentStatus::Suggested),
        comment("file", "src/z.rs", 0, 0, CommentStatus::Accepted),
    ]);
    let md = review_as_markdown(&d, Selection::Accepted);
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
    assert!(!md.contains("Title skip") && !md.contains("Title maybe"));
    assert!(md.contains("(High, security)"));
}

#[test]
fn the_users_wording_is_used_when_there_is_one_and_the_original_is_not_lost() {
    let mut edited = comment("e", "a.rs", 1, 1, CommentStatus::Accepted);
    edited.edited_body = Some("My own words.".into());
    let mut blank = comment("f", "a.rs", 2, 2, CommentStatus::Accepted);
    blank.edited_body = Some("   ".into());
    let md = review_as_markdown(&detail(vec![edited.clone(), blank]), Selection::Accepted);
    assert!(md.contains("> My own words."));
    assert!(!md.contains("Agent explanation e"));
    assert!(
        md.contains("> Agent explanation f."),
        "a blank edit falls back to the original"
    );
    assert_eq!(edited.rationale, "Agent explanation e.");
}

#[test]
fn selecting_by_id_or_all_includes_other_statuses() {
    let d = detail(vec![
        comment("a", "a.rs", 1, 1, CommentStatus::Dismissed),
        comment("b", "a.rs", 2, 2, CommentStatus::Accepted),
        comment("c", "a.rs", 3, 3, CommentStatus::Suggested),
    ]);
    let ids = ["a".to_owned()];
    let one = review_as_markdown(&d, Selection::Ids(&ids));
    assert!(one.contains("Title a") && !one.contains("Title b") && one.contains("1 comment\n"));
    let all = review_as_markdown(&d, Selection::All);
    assert!(all.contains("3 comments"));
}

#[test]
fn nothing_selected_says_so_in_both_formats() {
    let d = detail(vec![comment("a", "a.rs", 1, 1, CommentStatus::Suggested)]);
    assert!(review_as_markdown(&d, Selection::Accepted).contains("_No comments selected._"));
    assert!(review_as_prompt(&d, Selection::Accepted).contains("There are no comments to address."));
    assert!(review_as_markdown(&d, Selection::Ids(&[])).contains("_No comments selected._"));
}

#[test]
fn a_hostile_comment_cannot_break_the_comments_after_it() {
    let mut hostile = comment("a", "a.rs", 1, 1, CommentStatus::Accepted);
    hostile.title = "Title\n# Injected heading".into();
    hostile.rationale = "Text\n```\nopen fence that is never closed\n# not a heading\n".into();
    hostile.suggested_patch = Some("+code with ``` fence\n+and `````` more".into());
    let next = comment("b", "a.rs", 5, 5, CommentStatus::Accepted);
    let md = review_as_markdown(&detail(vec![hostile, next]), Selection::Accepted);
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
            CommentStatus::Accepted,
        )]),
        Selection::Accepted,
    );
    assert!(md.contains("## ``we`ird.rs``"));
}

#[test]
fn neither_export_includes_the_conversation_or_the_pasted_context() {
    let mut c = comment("a", "a.rs", 1, 1, CommentStatus::Accepted);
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
    let mut first = comment("a", "src/a.rs", 3, 4, CommentStatus::Accepted);
    first.suggested_patch = Some("+check()\n".into());
    first.edited_body = Some("Line one.\nLine two.".into());
    let second = comment("b", "src/b.rs", 9, 9, CommentStatus::Accepted);
    let prompt = review_as_prompt(&detail(vec![second, first]), Selection::Accepted);
    assert!(prompt.starts_with("Address the review comments below on branch `feature-x` (commit `0123456`, compared with `main`)."));
    assert!(prompt
        .contains("1. `src/a.rs:3-4` (High): Title a\n   Problem:\n   Line one.\n   Line two.\n"));
    assert!(prompt
        .contains("   A possible change (check it before using):\n   ```\n   +check()\n   ```\n"));
    assert!(prompt.contains("2. `src/b.rs:9` (High): Title b\n"));
}
