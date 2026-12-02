use serde_json::json;

use super::*;
use crate::review::model::ReviewCommentCheck;

fn files() -> ReviewedFiles {
    ReviewedFiles::new([
        "src/a.rs".to_owned(),
        "src/b.rs".to_owned(),
        "big.bin".to_owned(),
    ])
    .with_line_counts([("src/a.rs".to_owned(), 50), ("src/b.rs".to_owned(), 10)])
}

fn finding(path: &str, start: u64, end: u64, severity: &str, title: &str) -> serde_json::Value {
    json!({
        "path": path, "line_start": start, "line_end": end, "severity": severity,
        "category": "correctness", "title": title, "rationale": "Because.",
        "suggested_patch": null, "confidence": 0.7
    })
}

fn answer(findings: Vec<serde_json::Value>) -> String {
    json!({"summary": "Looks mostly fine.", "intent": {"text": "Add login", "source": "inferred"},
           "suggested_verdict": "comment", "findings": findings})
    .to_string()
}

fn review(findings: Vec<serde_json::Value>) -> ParsedReview {
    parse_review_result(&answer(findings), &files(), false, &[])
}

fn comment(id: &str, origin: ReviewCommentOrigin) -> ReviewComment {
    ParsedFinding {
        path: "src/a.rs".into(),
        line_start: 1,
        line_end: 1,
        severity: ReviewSeverity::Low,
        category: "c".into(),
        title: "t".into(),
        rationale: String::new(),
        suggested_patch: None,
        confidence: None,
    }
    .into_comment("run", "0123456789abcdef0123456789abcdef01234567")
    .tap(|c| {
        c.id = id.into();
        c.origin = origin;
        if origin == ReviewCommentOrigin::Human {
            c.run_id = None;
        }
    })
}

trait Tap: Sized {
    fn tap(mut self, f: impl FnOnce(&mut Self)) -> Self {
        f(&mut self);
        self
    }
}
impl Tap for ReviewComment {}

// ----- reading the JSON -----

#[test]
fn a_good_answer_is_read_in_full() {
    let parsed = review(vec![finding("src/a.rs", 3, 5, "high", "Missing check")]);
    assert_eq!(parsed.findings.len(), 1);
    let f = &parsed.findings[0];
    assert_eq!(
        (f.path.as_str(), f.line_start, f.line_end),
        ("src/a.rs", 3, 5)
    );
    assert_eq!(f.severity, ReviewSeverity::High);
    assert_eq!(f.confidence, Some(0.7));
    assert_eq!(parsed.summary, "Looks mostly fine.");
    assert_eq!(parsed.suggested_verdict.as_deref(), Some("comment"));
    assert_eq!(parsed.dropped_items, 0);
    assert_eq!(parsed.unparsed_text, None);
}

#[test]
fn an_answer_in_a_code_fence_or_with_words_around_it_is_still_read() {
    let body = answer(vec![finding("src/a.rs", 1, 1, "low", "x")]);
    for text in [
        format!("```json\n{body}\n```"),
        format!("```\n{body}\n```"),
        format!("Here is my review:\n{body}\nHope that helps!"),
        format!("   {body}   "),
    ] {
        let parsed = parse_review_result(&text, &files(), false, &[]);
        assert_eq!(parsed.findings.len(), 1, "{text}");
    }
}

#[test]
fn an_answer_that_is_not_json_is_kept_as_raw_text_and_is_not_an_error() {
    for text in [
        "",
        "I could not review this.",
        "{not json",
        "[1,2,3]",
        "null",
    ] {
        let parsed = parse_review_result(text, &files(), false, &[]);
        assert!(parsed.findings.is_empty(), "{text}");
        assert_eq!(
            parsed.unparsed_text.as_deref(),
            Some(text.trim_end()),
            "{text:?}"
        );
        assert!(parsed.summary.contains("could not be read"));
    }
}

#[test]
fn raw_text_has_terminal_escapes_removed_and_is_capped() {
    let parsed = parse_review_result("\u{1b}[31mred\u{1b}[0m\u{7}", &files(), false, &[]);
    assert_eq!(parsed.unparsed_text.as_deref(), Some("[31mred[0m"));
    let long = "x".repeat(MAX_RAW_CHARS + 500);
    let parsed = parse_review_result(&long, &files(), false, &[]);
    assert_eq!(parsed.unparsed_text.unwrap().chars().count(), MAX_RAW_CHARS);
}

#[test]
fn an_answer_with_no_findings_key_has_none_and_nothing_dropped() {
    let parsed = parse_review_result(r#"{"summary":"All good."}"#, &files(), false, &[]);
    assert!(parsed.findings.is_empty());
    assert_eq!(parsed.dropped_items, 0);
    assert_eq!(parsed.summary, "All good.");
}

// ----- dropping bad items -----

#[test]
fn every_kind_of_bad_finding_is_dropped_and_counted_and_good_ones_survive() {
    let mut bad_severity = finding("src/a.rs", 1, 1, "catastrophic", "x");
    bad_severity["severity"] = json!("catastrophic");
    let mut no_title = finding("src/a.rs", 1, 1, "low", "");
    no_title["title"] = json!("   ");
    let mut string_line = finding("src/a.rs", 1, 1, "low", "x");
    string_line["line_start"] = json!("one");
    let mut bad_patch = finding("src/a.rs", 1, 1, "low", "x");
    bad_patch["suggested_patch"] = json!(42);
    let mut bad_confidence = finding("src/a.rs", 1, 1, "low", "x");
    bad_confidence["confidence"] = json!("high");
    let parsed = review(vec![
        finding("../etc/passwd", 1, 1, "low", "escape"),
        finding("/etc/passwd", 1, 1, "low", "absolute"),
        finding("src/unknown.rs", 1, 1, "low", "not in the diff"),
        finding("src/a.rs", 0, 5, "low", "zero start"),
        finding("src/a.rs", 9, 3, "low", "backwards"),
        finding("src/b.rs", 1, 11, "low", "past the end of a 10 line file"),
        bad_severity,
        no_title,
        string_line,
        bad_patch,
        bad_confidence,
        json!("not an object"),
        json!(null),
        finding("src/a.rs", 4, 4, "medium", "the only good one"),
    ]);
    assert_eq!(parsed.findings.len(), 1);
    assert_eq!(parsed.findings[0].title, "the only good one");
    assert_eq!(parsed.dropped_items, 13);
}

#[test]
fn a_file_of_unknown_length_does_not_check_the_line() {
    let parsed = review(vec![finding(
        "big.bin", 900_000, 900_001, "low", "far down",
    )]);
    assert_eq!(parsed.findings.len(), 1);
}

#[test]
fn a_comment_on_a_whole_file_needs_both_lines_zero() {
    let parsed = review(vec![
        finding("src/a.rs", 0, 0, "info", "whole file"),
        finding("src/a.rs", 0, 3, "info", "half zero"),
    ]);
    assert_eq!(parsed.findings.len(), 1);
    assert_eq!(parsed.findings[0].title, "whole file");
}

#[test]
fn over_long_text_is_dropped_not_cut() {
    let long_title = "t".repeat(MAX_TITLE_CHARS + 1);
    let mut long_rationale = finding("src/a.rs", 1, 1, "low", "ok");
    long_rationale["rationale"] = json!("r".repeat(MAX_RATIONALE_CHARS + 1));
    let mut long_patch = finding("src/a.rs", 2, 2, "low", "ok2");
    long_patch["suggested_patch"] = json!("p".repeat(MAX_PATCH_CHARS + 1));
    let mut at_limit = finding("src/a.rs", 3, 3, "low", &"t".repeat(MAX_TITLE_CHARS));
    at_limit["rationale"] = json!("r".repeat(MAX_RATIONALE_CHARS));
    let parsed = review(vec![
        finding("src/a.rs", 1, 1, "low", &long_title),
        long_rationale,
        long_patch,
        at_limit,
    ]);
    assert_eq!(parsed.findings.len(), 1);
    assert_eq!(parsed.dropped_items, 3);
}

#[test]
fn control_characters_are_removed_from_every_text_but_line_breaks_and_tabs_stay() {
    let mut item = finding("src/a.rs", 1, 1, "low", "Title\u{1b}[31m with escape");
    item["rationale"] = json!("Line one\nLine\ttwo\u{7}\u{0}");
    item["suggested_patch"] = json!("+fixed\u{1b}[0m\n");
    let parsed = review(vec![item]);
    let f = &parsed.findings[0];
    assert_eq!(f.title, "Title[31m with escape");
    assert_eq!(f.rationale, "Line one\nLine\ttwo");
    assert_eq!(f.suggested_patch.as_deref(), Some("+fixed[0m\n"));
}

#[test]
fn confidence_is_clamped_and_severity_is_case_insensitive() {
    let mut item = finding("src/a.rs", 1, 1, "HIGH", "x");
    item["confidence"] = json!(7);
    let parsed = review(vec![item]);
    assert_eq!(parsed.findings[0].severity, ReviewSeverity::High);
    assert_eq!(parsed.findings[0].confidence, Some(1.0));
}

#[test]
fn line_numbers_written_as_whole_floats_are_accepted() {
    let mut item = finding("src/a.rs", 1, 1, "low", "x");
    item["line_start"] = json!(2.0);
    item["line_end"] = json!(3.0);
    let parsed = review(vec![item]);
    assert_eq!(
        (parsed.findings[0].line_start, parsed.findings[0].line_end),
        (2, 3)
    );
    let mut half = finding("src/a.rs", 1, 1, "low", "y");
    half["line_start"] = json!(2.5);
    assert!(review(vec![half]).findings.is_empty());
}

// ----- duplicates and the cap -----

#[test]
fn duplicates_keep_the_higher_severity() {
    let parsed = review(vec![
        finding("src/a.rs", 3, 6, "low", "Null  check missing"),
        finding("src/a.rs", 5, 9, "high", "null check MISSING"),
        finding("src/a.rs", 30, 31, "low", "Null check missing"), // not overlapping: kept
        finding("src/b.rs", 3, 6, "low", "Null check missing"),   // another file: kept
    ]);
    assert_eq!(parsed.findings.len(), 3);
    assert_eq!(parsed.dropped_items, 1);
    let first = parsed.findings.iter().find(|f| f.line_start == 5).unwrap();
    assert_eq!(first.severity, ReviewSeverity::High);
    assert!(parsed
        .findings
        .iter()
        .all(|f| !(f.line_start == 3 && f.path == "src/a.rs")));
}

#[test]
fn only_the_best_thirty_are_kept_and_the_rest_are_counted_apart() {
    let mut items = Vec::new();
    for n in 1..=45u64 {
        let severity = if n <= 5 { "high" } else { "low" };
        // Different titles and lines so none are duplicates.
        items.push(finding("src/a.rs", n, n, severity, &format!("Problem {n}")));
    }
    let parsed = review(items);
    assert_eq!(parsed.findings.len(), MAX_FINDINGS);
    assert_eq!(parsed.dropped_for_cap, 15);
    assert_eq!(parsed.dropped_items, 0);
    assert!(parsed.findings[..5]
        .iter()
        .all(|f| f.severity == ReviewSeverity::High));
}

#[test]
fn an_absurd_number_of_items_is_not_all_examined() {
    let items: Vec<_> = (0..(MAX_ITEMS_CONSIDERED + 10)).map(|_| json!(1)).collect();
    let parsed = review(items);
    assert_eq!(parsed.dropped_items as usize, MAX_ITEMS_CONSIDERED + 10);
}

// ----- intent and verdict -----

#[test]
fn the_intent_is_the_users_only_when_the_user_gave_context() {
    let text = json!({"intent": {"text": "Make login faster", "source": "user"}}).to_string();
    let with = parse_review_result(&text, &files(), true, &[]);
    assert_eq!(with.intent.unwrap().source, ReviewIntentSource::User);
    let without = parse_review_result(&text, &files(), false, &[]);
    assert_eq!(without.intent.unwrap().source, ReviewIntentSource::Inferred);
    let inferred = json!({"intent": {"text": "x", "source": "inferred"}}).to_string();
    assert_eq!(
        parse_review_result(&inferred, &files(), true, &[])
            .intent
            .unwrap()
            .source,
        ReviewIntentSource::Inferred
    );
}

#[test]
fn an_unreadable_intent_or_verdict_is_left_out() {
    let text = json!({"intent": {"text": "  "}, "suggested_verdict": "merge it now"}).to_string();
    let parsed = parse_review_result(&text, &files(), true, &[]);
    assert_eq!(parsed.intent, None);
    assert_eq!(parsed.suggested_verdict, None);
    let text = json!({"intent": {"text": "x".repeat(MAX_SUMMARY_CHARS + 1)}}).to_string();
    assert_eq!(parse_review_result(&text, &files(), true, &[]).intent, None);
    let text = json!({"suggested_verdict": " Request_Changes "}).to_string();
    assert_eq!(
        parse_review_result(&text, &files(), true, &[])
            .suggested_verdict
            .as_deref(),
        Some("request_changes")
    );
}

#[test]
fn a_finding_becomes_an_open_agent_comment_for_the_store() {
    let parsed = review(vec![finding("src/a.rs", 3, 5, "high", "Missing check")]);
    let oid = "0123456789abcdef0123456789abcdef01234567";
    let comment = parsed.findings[0].clone().into_comment("run1", oid);
    assert_eq!(comment.origin, ReviewCommentOrigin::Agent);
    assert_eq!(comment.status, ReviewCommentStatus::Open);
    assert_eq!(comment.run_id.as_deref(), Some("run1"));
    assert_eq!(comment.commit_oid, oid);
    assert!(comment.resolved_by.is_none() && comment.reopened_at_ms.is_none());
}

// ----- follow-up turns -----

fn follow_up(proposals: Vec<serde_json::Value>) -> ParsedFollowUp {
    let text = json!({"answer": "Fixed my note.", "proposals": proposals}).to_string();
    parse_follow_up_result(&text, &comment("c1", ReviewCommentOrigin::Agent))
}

#[test]
fn a_follow_up_with_valid_proposals_of_each_kind() {
    let parsed = follow_up(vec![
        json!({"kind": "revise", "target_comment_id": "c1", "new_title": "Better title", "new_severity": "high"}),
        json!({"kind": "withdraw", "target_comment_id": "c1"}),
    ]);
    assert_eq!(parsed.answer, "Fixed my note.");
    assert_eq!(parsed.proposals.len(), 2);
    assert_eq!(parsed.dropped_items, 0);
    assert_eq!(parsed.proposals[0].new_severity, Some(ReviewSeverity::High));
    assert_eq!(parsed.proposals[1].kind, ReviewProposalKind::Withdraw);
}

#[test]
fn a_proposal_about_a_comment_the_user_wrote_or_one_that_does_not_exist_is_dropped() {
    let parsed = follow_up(vec![
        json!({"kind": "revise", "target_comment_id": "mine", "new_title": "x"}),
        json!({"kind": "withdraw", "target_comment_id": "mine"}),
        json!({"kind": "revise", "target_comment_id": "ghost", "new_title": "x"}),
        json!({"kind": "revise", "target_comment_id": "c1"}),
        json!({"kind": "revise", "target_comment_id": "c1", "new_title": ""}),
        json!({"kind": "revise", "target_comment_id": "c1", "new_severity": "dire"}),
        json!({"kind": "delete_everything", "target_comment_id": "c1"}),
        json!({"kind": "add"}),
        json!("junk"),
    ]);
    assert!(parsed.proposals.is_empty());
    assert_eq!(parsed.dropped_items, 9);
}

#[test]
fn a_follow_up_answered_in_plain_words_is_still_an_answer() {
    let parsed = parse_follow_up_result(
        "It is intentional, so no change.\u{1b}[0m",
        &comment("c1", ReviewCommentOrigin::Agent),
    );
    assert_eq!(parsed.answer, "It is intentional, so no change.[0m");
    assert!(parsed.proposals.is_empty());
}

#[test]
fn a_proposal_becomes_a_pending_store_proposal() {
    let parsed = follow_up(vec![json!({"kind": "withdraw", "target_comment_id": "c1"})]);
    let proposal = parsed.proposals[0].clone().into_proposal("run9");
    assert_eq!(proposal.state, ReviewProposalState::Pending);
    assert_eq!(proposal.run_id, "run9");
}

#[test]
fn follow_up_proposals_are_capped_like_findings() {
    let many: Vec<_> = (0..(MAX_PROPOSALS + 12))
        .map(|n| {
            json!({"kind": "revise", "target_comment_id": "c1", "new_title": format!("Point {n}")})
        })
        .collect();
    let parsed = follow_up(many);
    assert_eq!(parsed.proposals.len(), MAX_PROPOSALS);
    assert_eq!(parsed.dropped_items, 12);
}

#[test]
fn a_finding_must_carry_a_string_rationale() {
    let mut missing = finding("src/a.rs", 1, 1, "low", "no rationale");
    missing.as_object_mut().unwrap().remove("rationale");
    let mut number = finding("src/a.rs", 2, 2, "low", "numeric rationale");
    number["rationale"] = json!(42);
    let mut null = finding("src/a.rs", 3, 3, "low", "null rationale");
    null["rationale"] = json!(null);
    let mut empty = finding("src/a.rs", 4, 4, "low", "empty rationale is fine");
    empty["rationale"] = json!("");
    let parsed = review(vec![missing, number, null, empty]);
    assert_eq!(parsed.findings.len(), 1);
    assert_eq!(parsed.findings[0].title, "empty rationale is fine");
    assert_eq!(parsed.dropped_items, 3);
}

#[test]
fn a_better_finding_replaces_every_repeat_it_overlaps_not_only_the_first() {
    // Low 1-3 and low 5-7 do not overlap each other, but high 2-6 overlaps both. Same file and
    // title, so the high one is the only one left.
    let parsed = review(vec![
        finding("src/a.rs", 1, 3, "low", "Missing check"),
        finding("src/a.rs", 5, 7, "low", "Missing check"),
        finding("src/a.rs", 2, 6, "high", "missing  CHECK"),
    ]);
    assert_eq!(parsed.findings.len(), 1);
    assert_eq!(parsed.findings[0].severity, ReviewSeverity::High);
    assert_eq!(
        (parsed.findings[0].line_start, parsed.findings[0].line_end),
        (2, 6)
    );
    assert_eq!(parsed.dropped_items, 2);
}

#[test]
fn repeats_of_equal_rank_keep_the_one_given_first() {
    let parsed = review(vec![
        finding("src/a.rs", 1, 4, "medium", "Same point"),
        finding("src/a.rs", 3, 6, "medium", "Same point"),
    ]);
    assert_eq!(parsed.findings.len(), 1);
    assert_eq!(parsed.findings[0].line_start, 1);
}

// ----- reports on earlier comments -----

fn prior(
    id: &str,
    report: &str,
    path: serde_json::Value,
    line: serde_json::Value,
) -> serde_json::Value {
    json!({"id": id, "report": report, "path": path, "line_start": line, "line_end": line, "reason": "r"})
}

#[test]
fn every_open_comment_gets_exactly_one_report() {
    let open = [
        comment("a", ReviewCommentOrigin::Agent),
        comment("b", ReviewCommentOrigin::Human),
        comment("c", ReviewCommentOrigin::Agent),
        comment("d", ReviewCommentOrigin::Agent),
    ];
    let text = json!({"summary": "s", "intent": null, "suggested_verdict": null, "findings": [], "prior": [
        prior("a", "fixed", json!(null), json!(null)),
        prior("a", "unknown", json!(null), json!(null)),
        prior("b", "still_present", json!("src/a.rs"), json!(7)),
        prior("c", "still_present", json!("../etc"), json!(1)),
        prior("zz", "fixed", json!(null), json!(null)),
    ]})
    .to_string();
    let parsed = parse_review_result(&text, &files(), false, &open);
    let got: Vec<_> = parsed
        .checks
        .iter()
        .map(|c| (c.comment_id.as_str(), c.report))
        .collect();
    assert_eq!(
        got,
        [
            ("a", ReviewReport::Unknown), // reported twice
            ("b", ReviewReport::StillPresent),
            ("c", ReviewReport::Unknown),
            ("d", ReviewReport::Unknown)
        ]
    );
    assert_eq!(
        parsed.checks[1].anchor,
        Some(ReviewAnchor {
            path: "src/a.rs".into(),
            line_start: 7,
            line_end: 7
        })
    );
    assert_eq!(parsed.dropped_items, 3); // the repeat, the bad path, the unknown id
}

#[test]
fn a_finding_that_repeats_an_open_comment_is_dropped() {
    let open = [comment("a", ReviewCommentOrigin::Agent)]; // src/a.rs:1, title "t"
    let text = json!({"summary": "s", "intent": null, "suggested_verdict": null,
        "findings": [finding("src/a.rs", 7, 7, "low", "T")],
        "prior": [prior("a", "still_present", json!("src/a.rs"), json!(7))]})
    .to_string();
    let parsed = parse_review_result(&text, &files(), false, &open);
    assert!(parsed.findings.is_empty());
    assert_eq!(parsed.dropped_items, 1);
}

#[test]
fn a_summary_is_cut_to_three_hundred_characters() {
    let text = json!({"summary": "x".repeat(400), "findings": []}).to_string();
    assert_eq!(
        parse_review_result(&text, &files(), false, &[])
            .summary
            .chars()
            .count(),
        300
    );
}

#[test]
fn an_unreadable_answer_reports_every_open_comment_as_unknown() {
    let open = [comment("a", ReviewCommentOrigin::Agent)];
    let parsed = parse_review_result("not json", &files(), false, &open);
    assert_eq!(parsed.checks[0].report, ReviewReport::Unknown);
}

#[test]
fn nothing_can_be_proposed_in_the_thread_of_the_users_comment() {
    let text = json!({"answer": "ok", "proposals": [
        {"kind": "withdraw", "target_comment_id": "mine"}
    ]})
    .to_string();
    let parsed = parse_follow_up_result(&text, &comment("mine", ReviewCommentOrigin::Human));
    assert!(parsed.proposals.is_empty());
    assert_eq!(parsed.dropped_items, 1);
}

#[test]
fn a_proposal_about_another_agent_comment_is_dropped() {
    let parsed = follow_up(vec![json!({"kind": "withdraw", "target_comment_id": "c2"})]);
    assert!(parsed.proposals.is_empty());
    assert_eq!(parsed.dropped_items, 1);
}

#[test]
fn a_finding_repeating_a_moved_comment_is_dropped_even_when_its_report_is_unknown() {
    let mut moved = comment("a", ReviewCommentOrigin::Agent); // made at src/a.rs:1
    moved.checks.push(ReviewCommentCheck {
        run_id: "second".into(),
        head_oid: "d".repeat(40),
        report: ReviewReport::StillPresent,
        anchor: Some(ReviewAnchor {
            path: "src/a.rs".into(),
            line_start: 40,
            line_end: 40,
        }),
        reason: String::new(),
    });
    let text = json!({"summary": "s", "findings": [finding("src/a.rs", 40, 40, "low", "t")],
        "prior": [prior("a", "unknown", json!(null), json!(null))]})
    .to_string();
    let parsed = parse_review_result(&text, &files(), false, &[moved]);
    assert!(parsed.findings.is_empty());
}

// 3: contradicting reports never resolve anything
#[test]
fn a_comment_reported_twice_is_unknown_in_either_order() {
    for reports in [
        ["fixed", "unknown"],
        ["unknown", "fixed"],
        ["fixed", "fixed"],
    ] {
        let items: Vec<_> = reports
            .iter()
            .map(|r| prior("a", r, json!(null), json!(null)))
            .collect();
        let text = json!({"summary": "s", "findings": [], "prior": items}).to_string();
        let parsed = parse_review_result(
            &text,
            &files(),
            false,
            &[comment("a", ReviewCommentOrigin::Agent)],
        );
        assert_eq!(
            parsed.checks[0].report,
            ReviewReport::Unknown,
            "{reports:?}"
        );
        assert_eq!(parsed.dropped_items, 1);
    }
}
