//! Copy as Markdown and Copy as prompt (section 12 of `docs/agent-phase2-spec.md`, "Endings").
//!
//! Both turn the comments the user chose into text for somewhere else: a pull request, a chat
//! message, or the author's coding agent. Comment text is untrusted, so it is quoted, and a code fence is always longer
//! than any run of backticks inside what it holds, so one comment cannot break the rest.

use super::model::{
    FinishedReview, ReviewAnchor, ReviewComment, ReviewCommentStatus, ReviewDecision, ReviewDetail,
    ReviewMessage, ReviewMessageKind, ReviewMessageRole,
};

/// Which comments to include.
#[derive(Clone, Copy, Debug)]
pub enum Selection<'a> {
    /// The unresolved ones. The default for both endings.
    Open,
    /// These, whatever their status.
    Ids(&'a [String]),
    /// Every comment, resolved ones included.
    #[cfg(test)]
    All,
}

/// A comment and where the export says it is.
struct Placed<'a> {
    comment: &'a ReviewComment,
    at: ReviewAnchor,
    /// It has no known place at the head the export names, so `at` is where it was made.
    outdated: bool,
}

/// Both exports name the commit that was last reviewed. A comment with no known place there keeps its
/// original one and says which commit that was.
fn selected<'a>(detail: &'a ReviewDetail, selection: Selection<'_>) -> Vec<Placed<'a>> {
    let head = detail.reviewed_head();
    let mut placed: Vec<Placed<'a>> = detail
        .comments
        .iter()
        .filter(|c| match selection {
            Selection::Open => c.status == ReviewCommentStatus::Open,
            Selection::Ids(ids) => ids.contains(&c.id),
            #[cfg(test)]
            Selection::All => true,
        })
        .map(|comment| {
            let current = comment.anchor_at(head);
            Placed {
                comment,
                outdated: current.is_none(),
                at: current.unwrap_or_else(|| ReviewAnchor {
                    path: comment.path.clone(),
                    line_start: comment.line_start,
                    line_end: comment.line_end,
                }),
            }
        })
        .collect();
    placed.sort_by(|a, b| {
        (&a.at.path, a.at.line_start, a.at.line_end, &a.comment.id).cmp(&(
            &b.at.path,
            b.at.line_start,
            b.at.line_end,
            &b.comment.id,
        ))
    });
    placed
}

fn outdated_note(placed: &Placed<'_>) -> Option<String> {
    placed.outdated.then(|| {
        format!(
            "outdated, made against commit {}, so its lines may have moved",
            inline_code(short(&placed.comment.commit_oid))
        )
    })
}

/// How the user finished the review the export describes, if they have. An older decision,
/// about an earlier review, is not repeated.
fn finished(detail: &ReviewDetail) -> Option<&FinishedReview> {
    if detail.runs.is_empty() {
        detail.review.finished.last()
    } else {
        detail.review.current_decision(&detail.runs)
    }
}

fn decision_name(decision: ReviewDecision) -> &'static str {
    match decision {
        ReviewDecision::Comment => "Comment",
        ReviewDecision::Approve => "Approve",
        ReviewDecision::RequestChanges => "Request changes",
    }
}

fn longest_backtick_run(text: &str) -> usize {
    let mut longest = 0;
    let mut current = 0;
    for c in text.chars() {
        if c == '`' {
            current += 1;
            longest = longest.max(current);
        } else {
            current = 0;
        }
    }
    longest
}

/// `text` as inline code, with enough backticks around it to hold the ones inside.
pub fn inline_code(text: &str) -> String {
    let text = text.replace(['\n', '\r'], " ");
    let ticks = "`".repeat(longest_backtick_run(&text) + 1);
    if text.starts_with('`') || text.ends_with('`') {
        format!("{ticks} {text} {ticks}")
    } else {
        format!("{ticks}{text}{ticks}")
    }
}

/// `text` in a fenced code block. The fence is at least three backticks and longer than any
/// run inside.
pub fn fenced(text: &str) -> String {
    let fence = "`".repeat((longest_backtick_run(text) + 1).max(3));
    let text = text.trim_end_matches('\n');
    format!("{fence}\n{text}\n{fence}\n")
}

/// Every line of `text` as a block quote, so a fence or a heading inside it ends with the quote.
fn quoted(text: &str) -> String {
    let mut out = String::new();
    for line in text.trim().lines() {
        if line.trim().is_empty() {
            out.push_str(">\n");
        } else {
            out.push_str(&format!("> {line}\n"));
        }
    }
    out
}

fn single_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn place(comment: &ReviewAnchor) -> String {
    match (comment.line_start, comment.line_end) {
        (0, _) => comment.path.clone(),
        (a, b) if a == b => format!("{}:{a}", comment.path),
        (a, b) => format!("{}:{a}-{b}", comment.path),
    }
}

/// A date as `YYYY-MM-DD` (UTC) from milliseconds since 1970.
pub fn date_from_ms(ms: u64) -> String {
    // Days since 1970-01-01 to a civil date (Howard Hinnant's algorithm).
    let days = (ms / 86_400_000) as i64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    format!("{year:04}-{month:02}-{day:02}")
}

fn short(oid: &str) -> &str {
    oid.get(..7).unwrap_or(oid)
}

fn base_name(base_ref: &str) -> &str {
    ["refs/heads/", "refs/remotes/", "refs/tags/"]
        .iter()
        .find_map(|p| base_ref.strip_prefix(p))
        .unwrap_or(base_ref)
}

/// The comments as a Markdown review, grouped by file.
pub fn review_as_markdown(detail: &ReviewDetail, selection: Selection<'_>) -> String {
    let review = &detail.review;
    let comments = selected(detail, selection);
    let when = review.last_reviewed_at_ms.unwrap_or(review.updated_at_ms);
    let mut out = format!(
        "# Review of {} against {}\n\nCommit {} · {} · {} comment{}\n\n",
        inline_code(&review.branch),
        inline_code(base_name(&review.base_ref)),
        inline_code(short(detail.reviewed_head())),
        date_from_ms(when),
        comments.len(),
        if comments.len() == 1 { "" } else { "s" },
    );
    if let Some(finished) = finished(detail) {
        out.push_str(&format!(
            "Decision: {}\n\n",
            decision_name(finished.decision)
        ));
        if !finished.summary.trim().is_empty() {
            out.push_str(&quoted(&finished.summary));
            out.push('\n');
        }
    }
    if comments.is_empty() {
        out.push_str("_No comments selected._\n");
        return out;
    }
    let mut current_path: Option<&str> = None;
    for placed in &comments {
        let comment = placed.comment;
        if current_path != Some(placed.at.path.as_str()) {
            out.push_str(&format!("## {}\n\n", inline_code(&placed.at.path)));
            current_path = Some(&placed.at.path);
        }
        let category = single_line(&comment.category);
        out.push_str(&format!(
            "### {} · {} ({:?}{})\n\n",
            single_line(&comment.title),
            inline_code(&place(&placed.at)),
            comment.severity,
            if category.is_empty() {
                String::new()
            } else {
                format!(", {category}")
            },
        ));
        if let Some(note) = outdated_note(placed) {
            out.push_str(&format!("_This comment is {note}._\n\n"));
        }
        let body = comment.rationale.as_str();
        if !body.trim().is_empty() {
            out.push_str(&quoted(body));
            out.push('\n');
        }
        if let Some(patch) = comment
            .suggested_patch
            .as_deref()
            .filter(|p| !p.trim().is_empty())
        {
            out.push_str("Suggested change (text only, check it before using):\n\n");
            out.push_str(&fenced(patch));
            out.push('\n');
        }
    }
    out
}

/// What the person and the reviewer said in a comment's thread, oldest first. Pasted text and
/// GitCraft's own notes are not replies.
fn replies<'a>(detail: &'a ReviewDetail, comment_id: &str) -> Vec<&'a ReviewMessage> {
    detail
        .conversation
        .messages
        .iter()
        .filter(|m| {
            m.pointer.as_ref().and_then(|p| p.comment_id.as_deref()) == Some(comment_id)
                && m.role != ReviewMessageRole::System
                && matches!(
                    m.kind,
                    ReviewMessageKind::Text
                        | ReviewMessageKind::Pointer
                        | ReviewMessageKind::Answer
                )
                && !m.text.trim().is_empty()
        })
        .collect()
}

/// The comments as instructions for the author's coding agent, each with its thread. Notes
/// the reviewer pasted are not included.
pub fn review_as_prompt(detail: &ReviewDetail, selection: Selection<'_>) -> String {
    let review = &detail.review;
    let comments = selected(detail, selection);
    let mut out = format!(
        "Address the review comments below on branch {} (commit {}, compared with {}). \
         Make the smallest change that fixes each point, and change nothing else.\n\n",
        inline_code(&review.branch),
        inline_code(short(detail.reviewed_head())),
        inline_code(base_name(&review.base_ref)),
    );
    if comments
        .iter()
        .any(|placed| !replies(detail, &placed.comment.id).is_empty())
    {
        out.push_str("Where a reply differs from its comment, the later one stands.\n\n");
    }
    if let Some(summary) = finished(detail)
        .map(|f| f.summary.as_str())
        .filter(|s| !s.trim().is_empty())
    {
        out.push_str("The reviewer's summary:\n\n");
        out.push_str(&quoted(summary));
        out.push('\n');
    }
    if comments.is_empty() {
        out.push_str("There are no comments to address.\n");
        return out;
    }
    for (number, placed) in comments.iter().enumerate() {
        let comment = placed.comment;
        let item = number + 1;
        // Everything under a numbered item lines up with its text, however many digits the
        // number has. Less than that, and a Markdown renderer ends the item.
        let indent = " ".repeat(format!("{item}. ").len());
        out.push_str(&format!(
            "{item}. {} ({:?}): {}\n",
            inline_code(&place(&placed.at)),
            comment.severity,
            single_line(&comment.title),
        ));
        if let Some(note) = outdated_note(placed) {
            out.push_str(&format!("{indent}(This comment is {note}.)\n"));
        }
        let body = comment.rationale.as_str();
        if !body.trim().is_empty() {
            out.push_str(&format!("{indent}Problem:\n"));
            // Quoted, so a fence or a heading inside the explanation ends with the quote and
            // cannot swallow the items after it.
            for line in quoted(body).lines() {
                out.push_str(&format!("{indent}{line}\n"));
            }
        }
        if let Some(patch) = comment
            .suggested_patch
            .as_deref()
            .filter(|p| !p.trim().is_empty())
        {
            out.push_str(&format!(
                "{indent}A possible change (check it before using):\n"
            ));
            for line in fenced(patch).lines() {
                out.push_str(&format!("{indent}{line}\n"));
            }
        }
        let thread = replies(detail, &comment.id);
        if !thread.is_empty() {
            out.push_str(&format!("{indent}Replies:\n"));
            for message in thread {
                let who = match message.role {
                    ReviewMessageRole::Agent => "The reviewer:",
                    _ => "The author:",
                };
                out.push_str(&format!("{indent}{who}\n"));
                // Quoted, like the explanation, so a reply cannot pass for another item.
                for line in quoted(&message.text).lines() {
                    out.push_str(&format!("{indent}{line}\n"));
                }
            }
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
#[path = "markdown_tests.rs"]
mod tests;
