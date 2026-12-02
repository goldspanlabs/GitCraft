//! Reading an agent's answer into findings and proposals (section 10 of
//! `docs/agent-phase2-spec.md`).
//!
//! The answer is untrusted text. Every item is checked, and an item that fails is dropped and
//! counted, never repaired or guessed at. A answer that cannot be read at all is kept as raw
//! text, so a broken agent never breaks a review. Nothing here runs or applies anything.

use std::collections::HashMap;

use serde_json::Value;

use super::{
    model::{
        ReviewAnchor, ReviewComment, ReviewCommentOrigin, ReviewCommentStatus, ReviewIntent,
        ReviewIntentSource, ReviewProposal, ReviewProposalKind, ReviewProposalState, ReviewReport,
        ReviewSeverity,
    },
    store::is_plain_relative_path,
};

pub const MAX_FINDINGS: usize = 30;
/// The follow-up schema allows this many proposals, and the parser holds to it too.
pub const MAX_PROPOSALS: usize = 30;
const MAX_ITEMS_CONSIDERED: usize = 500;
/// The review's one-sentence summary.
const MAX_REVIEW_SUMMARY_CHARS: usize = 300;
const MAX_SUMMARY_CHARS: usize = 2000;
const MAX_REASON_CHARS: usize = 500;
const MAX_TITLE_CHARS: usize = 120;
const MAX_CATEGORY_CHARS: usize = 40;
const MAX_RATIONALE_CHARS: usize = 2000;
const MAX_PATCH_CHARS: usize = 4000;
const MAX_ANSWER_CHARS: usize = 8000;
/// How much of an answer that could not be read is kept to show.
const MAX_RAW_CHARS: usize = 20_000;

/// The files the reviewed diff touches, with the length of each at the reviewed commit.
#[derive(Clone, Debug, Default)]
pub struct ReviewedFiles {
    /// `None` when the length is not known (a very large file), so lines are not checked.
    files: HashMap<String, Option<u32>>,
}

impl ReviewedFiles {
    pub fn new(files: impl IntoIterator<Item = String>) -> Self {
        Self {
            files: files.into_iter().map(|f| (f, None)).collect(),
        }
    }

    pub fn with_line_counts(mut self, counts: impl IntoIterator<Item = (String, u32)>) -> Self {
        for (path, count) in counts {
            if let Some(slot) = self.files.get_mut(&path) {
                *slot = Some(count);
            }
        }
        self
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ParsedFinding {
    pub path: String,
    pub line_start: u32,
    pub line_end: u32,
    pub severity: ReviewSeverity,
    pub category: String,
    pub title: String,
    pub rationale: String,
    pub suggested_patch: Option<String>,
    pub confidence: Option<f32>,
}

impl ParsedFinding {
    /// A comment ready for the store, which sets the id and the times.
    pub fn into_comment(self, run_id: &str, commit_oid: &str) -> ReviewComment {
        ReviewComment {
            id: String::new(),
            review_id: String::new(),
            run_id: Some(run_id.to_owned()),
            origin: ReviewCommentOrigin::Agent,
            commit_oid: commit_oid.to_owned(),
            path: self.path,
            line_start: self.line_start,
            line_end: self.line_end,
            severity: self.severity,
            category: self.category,
            title: self.title,
            rationale: self.rationale,
            suggested_patch: self.suggested_patch,
            confidence: self.confidence,
            status: ReviewCommentStatus::Open,
            resolved_by: None,
            reopened_at_ms: None,
            checks: Vec::new(),
            created_at_ms: 0,
            updated_at_ms: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ParsedReview {
    /// Exactly one for each open comment that was asked about, in the order given.
    pub checks: Vec<ParsedCheck>,
    pub summary: String,
    pub intent: Option<ReviewIntent>,
    /// `approve`, `comment`, or `request_changes`. Shown as a suggestion, and never acted on.
    pub suggested_verdict: Option<String>,
    pub findings: Vec<ParsedFinding>,
    /// Items that were invalid, unknown, or beyond the number considered.
    pub dropped_items: u32,
    /// Valid items left out because only the best `MAX_FINDINGS` are kept.
    pub dropped_for_cap: u32,
    /// The agent's text, when it could not be read as an answer at all.
    pub unparsed_text: Option<String>,
}

/// What the agent said about one earlier comment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedCheck {
    pub comment_id: String,
    pub report: ReviewReport,
    pub anchor: Option<ReviewAnchor>,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ParsedProposal {
    pub kind: ReviewProposalKind,
    pub target_comment_id: Option<String>,
    pub new_title: Option<String>,
    pub new_rationale: Option<String>,
    pub new_severity: Option<ReviewSeverity>,
}

impl ParsedProposal {
    pub fn into_proposal(self, run_id: &str) -> ReviewProposal {
        ReviewProposal {
            id: String::new(),
            review_id: String::new(),
            run_id: run_id.to_owned(),
            kind: self.kind,
            target_comment_id: self.target_comment_id,
            new_title: self.new_title,
            new_rationale: self.new_rationale,
            new_severity: self.new_severity,
            state: ReviewProposalState::Pending,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ParsedFollowUp {
    /// The reply shown in the thread. If the agent did not answer in the schema, this is its
    /// text as it was.
    pub answer: String,
    pub proposals: Vec<ParsedProposal>,
    pub dropped_items: u32,
}

// ---------------------------------------------------------------------------------------
// Reading JSON out of text

/// Removes control characters other than a line break and a tab. A text from an agent can hold
/// terminal escapes, and nothing here should put those on screen or into a file.
fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}

fn chars_at_most(text: &str, max: usize) -> bool {
    text.chars().nth(max).is_none()
}

fn first_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// The start of an answer that could not be read, made safe to keep and show.
pub(super) fn raw_excerpt(text: &str) -> String {
    first_chars(&clean(text), MAX_RAW_CHARS)
}

/// The JSON object in an agent's answer. Agents that cannot be held to a schema may wrap it in a
/// code fence or add a sentence around it, so the outermost braces are tried as a second
/// attempt.
fn extract_object(text: &str) -> Option<serde_json::Map<String, Value>> {
    let text = text.trim();
    let unfenced = text
        .strip_prefix("```json")
        .or_else(|| text.strip_prefix("```"))
        .map(|rest| rest.trim_start().trim_end_matches("```").trim())
        .unwrap_or(text);
    let try_parse = |candidate: &str| match serde_json::from_str::<Value>(candidate) {
        Ok(Value::Object(map)) => Some(map),
        _ => None,
    };
    try_parse(unfenced).or_else(|| {
        let start = unfenced.find('{')?;
        let end = unfenced.rfind('}')?;
        (start < end).then(|| try_parse(&unfenced[start..=end]))?
    })
}

fn severity_from(text: &str) -> Option<ReviewSeverity> {
    match text.trim().to_ascii_lowercase().as_str() {
        "info" => Some(ReviewSeverity::Info),
        "low" => Some(ReviewSeverity::Low),
        "medium" => Some(ReviewSeverity::Medium),
        "high" => Some(ReviewSeverity::High),
        _ => None,
    }
}

fn string_field<'a>(item: &'a serde_json::Map<String, Value>, name: &str) -> Option<&'a str> {
    item.get(name).and_then(Value::as_str)
}

fn line_field(item: &serde_json::Map<String, Value>, name: &str) -> Option<u32> {
    let value = item.get(name)?;
    let number = value.as_u64().or_else(|| {
        // A whole number written as `12.0`.
        value
            .as_f64()
            .filter(|f| f.fract() == 0.0 && *f >= 0.0)
            .map(|f| f as u64)
    })?;
    u32::try_from(number).ok()
}

/// A file of the diff and lines in it, if the item names a real one.
fn parse_anchor(
    item: &serde_json::Map<String, Value>,
    files: &ReviewedFiles,
) -> Option<ReviewAnchor> {
    let path = string_field(item, "path")?;
    if !is_plain_relative_path(path) {
        return None;
    }
    let known_length = *files.files.get(path)?;
    let (line_start, line_end) = (
        line_field(item, "line_start")?,
        line_field(item, "line_end")?,
    );
    match (line_start, line_end) {
        (0, 0) => {}
        (start, end) => {
            if start == 0 || start > end {
                return None;
            }
            if known_length.is_some_and(|length| end > length) {
                return None;
            }
        }
    }
    Some(ReviewAnchor {
        path: path.to_owned(),
        line_start,
        line_end,
    })
}

/// The reports on the open comments. A comment with no usable report is `Unknown`. Returns the
/// reports and how many items were dropped.
fn parse_checks(
    items: Option<&Value>,
    files: &ReviewedFiles,
    open: &[ReviewComment],
) -> (Vec<ParsedCheck>, u32) {
    let mut dropped = 0u32;
    let mut found: HashMap<&str, ParsedCheck> = HashMap::new();
    let items = match items.map(Value::as_array) {
        Some(Some(items)) => items.as_slice(),
        Some(None) => {
            dropped += 1;
            &[]
        }
        None => &[],
    };
    dropped += items.len().saturating_sub(MAX_ITEMS_CONSIDERED) as u32;
    for item in items.iter().take(MAX_ITEMS_CONSIDERED) {
        let known = item.as_object().and_then(|item| {
            let id = string_field(item, "id")?;
            let comment = open.iter().find(|c| c.id == id)?;
            let report = match string_field(item, "report")? {
                "still_present" => ReviewReport::StillPresent,
                "fixed" => ReviewReport::Fixed,
                "unknown" => ReviewReport::Unknown,
                _ => return None,
            };
            Some((item, comment.id.as_str(), report))
        });
        let Some((item, id, mut report)) = known else {
            dropped += 1;
            continue;
        };
        if let Some(first) = found.get_mut(id) {
            // Two reports on one comment cannot both be trusted, and "fixed" would close it.
            first.report = ReviewReport::Unknown;
            first.anchor = None;
            dropped += 1;
            continue;
        }
        let mut anchor = None;
        if report == ReviewReport::StillPresent {
            anchor = parse_anchor(item, files);
            if anchor.is_none() {
                report = ReviewReport::Unknown;
                dropped += 1;
            }
        }
        let reason = clean(string_field(item, "reason").unwrap_or(""));
        found.insert(
            id,
            ParsedCheck {
                comment_id: id.to_owned(),
                report,
                anchor,
                reason: first_chars(reason.trim(), MAX_REASON_CHARS),
            },
        );
    }
    let checks = open
        .iter()
        .map(|c| {
            found.remove(c.id.as_str()).unwrap_or_else(|| ParsedCheck {
                comment_id: c.id.clone(),
                report: ReviewReport::Unknown,
                anchor: None,
                reason: String::new(),
            })
        })
        .collect();
    (checks, dropped)
}

/// Whether a finding says again what an open comment already says, where it is now.
fn repeats_open(finding: &ParsedFinding, comment: &ReviewComment, check: &ParsedCheck) -> bool {
    let at = check
        .anchor
        .clone()
        .unwrap_or_else(|| comment.latest_place().0);
    finding.path == at.path
        && ranges_overlap(
            finding.line_start,
            finding.line_end,
            at.line_start,
            at.line_end,
        )
        && same_title(&finding.title, &comment.title)
}

/// One finding, or why not. Used for the findings of a review and for an added comment.
fn parse_finding(item: &Value, files: &ReviewedFiles) -> Option<ParsedFinding> {
    let item = item.as_object()?;
    let ReviewAnchor {
        path,
        line_start,
        line_end,
    } = parse_anchor(item, files)?;
    let severity = severity_from(string_field(item, "severity")?)?;
    let category = clean(string_field(item, "category")?).trim().to_owned();
    let title = clean(string_field(item, "title")?).trim().to_owned();
    // The schema requires a string here, empty or not. A missing or wrongly typed one is an
    // invalid finding, the same as a bad title.
    let rationale = clean(string_field(item, "rationale")?).trim().to_owned();
    if title.is_empty() || category.is_empty() {
        return None;
    }
    if !chars_at_most(&title, MAX_TITLE_CHARS)
        || !chars_at_most(&category, MAX_CATEGORY_CHARS)
        || !chars_at_most(&rationale, MAX_RATIONALE_CHARS)
    {
        return None;
    }
    let suggested_patch = match item.get("suggested_patch") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => {
            let text = clean(text);
            if !chars_at_most(&text, MAX_PATCH_CHARS) {
                return None;
            }
            (!text.trim().is_empty()).then_some(text)
        }
        Some(_) => return None,
    };
    let confidence = match item.get("confidence") {
        None | Some(Value::Null) => None,
        Some(value) => Some(value.as_f64()?.clamp(0.0, 1.0) as f32),
    };
    Some(ParsedFinding {
        path,
        line_start,
        line_end,
        severity,
        category,
        title,
        rationale,
        suggested_patch,
        confidence,
    })
}

fn overlaps(a: &ParsedFinding, b: &ParsedFinding) -> bool {
    ranges_overlap(a.line_start, a.line_end, b.line_start, b.line_end)
}

fn ranges_overlap(a_start: u32, a_end: u32, b_start: u32, b_end: u32) -> bool {
    if a_start == 0 || b_start == 0 {
        return a_start == b_start; // two whole-file comments
    }
    a_start <= b_end && b_start <= a_end
}

fn same_title(a: &str, b: &str) -> bool {
    let norm = |s: &str| {
        s.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    };
    norm(a) == norm(b)
}

/// Orders findings best first: higher severity, then higher confidence. The sort is stable, so
/// equal findings stay in the order the agent gave them.
fn rank_best_first(findings: &mut [ParsedFinding]) {
    findings.sort_by(|a, b| {
        b.severity.cmp(&a.severity).then_with(|| {
            b.confidence
                .unwrap_or(0.0)
                .partial_cmp(&a.confidence.unwrap_or(0.0))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
    });
}

/// Drops every finding that repeats a better one: the same file, overlapping lines, and the
/// same title. The findings must already be ranked best first, so each one is checked against
/// all of the winners before it. Dropping against only the first match could leave two
/// findings that both overlap a better third.
fn drop_duplicates(ranked: Vec<ParsedFinding>) -> (Vec<ParsedFinding>, u32) {
    let mut kept: Vec<ParsedFinding> = Vec::new();
    let mut dropped = 0;
    for finding in ranked {
        let repeats = kept.iter().any(|k| {
            k.path == finding.path && overlaps(k, &finding) && same_title(&k.title, &finding.title)
        });
        if repeats {
            dropped += 1;
        } else {
            kept.push(finding);
        }
    }
    (kept, dropped)
}

// ---------------------------------------------------------------------------------------
// The two answers

/// Reads the answer of a review run. `context_given` says whether the user wrote any Context,
/// which decides whether the intent the agent reports may be called the user's.
/// `open` are the comments the agent was asked to report on.
pub fn parse_review_result(
    text: &str,
    files: &ReviewedFiles,
    context_given: bool,
    open: &[ReviewComment],
) -> ParsedReview {
    let Some(object) = extract_object(text) else {
        return ParsedReview {
            checks: parse_checks(None, files, open).0,
            summary: "The agent's answer could not be read as findings.".to_owned(),
            intent: None,
            suggested_verdict: None,
            findings: Vec::new(),
            dropped_items: 0,
            dropped_for_cap: 0,
            unparsed_text: Some(raw_excerpt(text)),
        };
    };
    let mut dropped_items = 0u32;
    let mut valid: Vec<ParsedFinding> = Vec::new();
    if let Some(items) = object.get("findings") {
        match items.as_array() {
            Some(items) => {
                dropped_items += items.len().saturating_sub(MAX_ITEMS_CONSIDERED) as u32;
                for item in items.iter().take(MAX_ITEMS_CONSIDERED) {
                    match parse_finding(item, files) {
                        Some(finding) => valid.push(finding),
                        None => dropped_items += 1,
                    }
                }
            }
            None => dropped_items += 1,
        }
    }
    // Rank first, so the best of a group of repeats is the one that stays, then keep the cap.
    rank_best_first(&mut valid);
    let (mut findings, duplicates) = drop_duplicates(valid);
    dropped_items += duplicates;
    let (checks, dropped_reports) = parse_checks(object.get("prior"), files, open);
    dropped_items += dropped_reports;
    let before = findings.len();
    findings.retain(|finding| {
        !open.iter().zip(&checks).any(|(c, check)| {
            check.report != ReviewReport::Fixed && repeats_open(finding, c, check)
        })
    });
    dropped_items += (before - findings.len()) as u32;
    let dropped_for_cap = findings.len().saturating_sub(MAX_FINDINGS) as u32;
    findings.truncate(MAX_FINDINGS);

    let intent = object
        .get("intent")
        .and_then(Value::as_object)
        .and_then(|intent| {
            let text = clean(string_field(intent, "text")?).trim().to_owned();
            if text.is_empty() || !chars_at_most(&text, MAX_SUMMARY_CHARS) {
                return None;
            }
            let claimed_user = string_field(intent, "source")
                .is_some_and(|s| s.trim().eq_ignore_ascii_case("user"));
            Some(ReviewIntent {
                text,
                source: if claimed_user && context_given {
                    ReviewIntentSource::User
                } else {
                    ReviewIntentSource::Inferred
                },
            })
        });
    let suggested_verdict = string_field(&object, "suggested_verdict")
        .map(|v| v.trim().to_ascii_lowercase())
        .filter(|v| matches!(v.as_str(), "approve" | "comment" | "request_changes"));
    let summary = first_chars(
        clean(string_field(&object, "summary").unwrap_or("")).trim(),
        MAX_REVIEW_SUMMARY_CHARS,
    );
    ParsedReview {
        checks,
        summary,
        intent,
        suggested_verdict,
        findings,
        dropped_items,
        dropped_for_cap,
        unparsed_text: None,
    }
}

/// Reads the answer of a follow-up turn in the thread of `thread_comment`. A proposal may
/// only be about that comment, and only if the agent wrote it.
pub fn parse_follow_up_result(text: &str, thread_comment: &ReviewComment) -> ParsedFollowUp {
    let Some(object) = extract_object(text) else {
        // An agent that answers in plain words has still answered.
        return ParsedFollowUp {
            answer: first_chars(clean(text).trim(), MAX_ANSWER_CHARS),
            proposals: Vec::new(),
            dropped_items: 0,
        };
    };
    let answer = first_chars(
        clean(string_field(&object, "answer").unwrap_or("")).trim(),
        MAX_ANSWER_CHARS,
    );
    let mut dropped_items = 0u32;
    let mut proposals = Vec::new();
    if let Some(items) = object.get("proposals") {
        match items.as_array() {
            Some(items) => {
                dropped_items += items.len().saturating_sub(MAX_ITEMS_CONSIDERED) as u32;
                for item in items.iter().take(MAX_ITEMS_CONSIDERED) {
                    match parse_proposal(item, thread_comment) {
                        Some(proposal) if proposals.len() < MAX_PROPOSALS => {
                            proposals.push(proposal)
                        }
                        // Valid, but beyond the cap an answer is allowed to carry.
                        Some(_) | None => dropped_items += 1,
                    }
                }
            }
            None => dropped_items += 1,
        }
    }
    ParsedFollowUp {
        answer,
        proposals,
        dropped_items,
    }
}

fn parse_proposal(item: &Value, thread_comment: &ReviewComment) -> Option<ParsedProposal> {
    let item = item.as_object()?;
    let kind = match string_field(item, "kind")?
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "revise" => ReviewProposalKind::Revise,
        "withdraw" => ReviewProposalKind::Withdraw,
        _ => return None,
    };
    let target = string_field(item, "target_comment_id")?;
    if target != thread_comment.id || thread_comment.origin == ReviewCommentOrigin::Human {
        return None;
    }
    if kind == ReviewProposalKind::Withdraw {
        return Some(ParsedProposal {
            kind,
            target_comment_id: Some(target.to_owned()),
            new_title: None,
            new_rationale: None,
            new_severity: None,
        });
    }
    let new_title = match string_field(item, "new_title") {
        None => None,
        Some(t) => {
            let t = clean(t).trim().to_owned();
            if t.is_empty() || !chars_at_most(&t, MAX_TITLE_CHARS) {
                return None;
            }
            Some(t)
        }
    };
    let new_rationale = match string_field(item, "new_rationale") {
        None => None,
        Some(r) => {
            let r = clean(r).trim().to_owned();
            if !chars_at_most(&r, MAX_RATIONALE_CHARS) {
                return None;
            }
            Some(r)
        }
    };
    let new_severity = match string_field(item, "new_severity") {
        None => None,
        Some(s) => Some(severity_from(s)?),
    };
    if new_title.is_none() && new_rationale.is_none() && new_severity.is_none() {
        return None; // a revision that revises nothing
    }
    Some(ParsedProposal {
        kind,
        target_comment_id: Some(target.to_owned()),
        new_title,
        new_rationale,
        new_severity,
    })
}

#[cfg(test)]
#[path = "parse_tests.rs"]
mod tests;
