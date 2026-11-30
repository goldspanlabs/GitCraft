//! Copy as Markdown and Copy as prompt (section 12 of `docs/agent-phase2-spec.md`, "Endings").
//!
//! Both turn the comments the user chose into text for somewhere else: a pull request, a chat
//! message, or the author's coding agent. The wording is the user's when they edited it, else
//! the agent's. Comment text is untrusted, so it is quoted, and a code fence is always longer
//! than any run of backticks inside what it holds, so one comment cannot break the rest.

use super::model::{Comment, CommentStatus, ReviewDetail};

/// Which comments to include.
#[derive(Clone, Copy, Debug)]
pub enum Selection<'a> {
    /// The accepted ones. The default for both endings.
    Accepted,
    /// These, whatever their status.
    Ids(&'a [String]),
    /// Every comment, dismissed ones included.
    All,
}

fn selected<'a>(detail: &'a ReviewDetail, selection: Selection<'_>) -> Vec<&'a Comment> {
    let mut chosen: Vec<&Comment> = detail
        .comments
        .iter()
        .filter(|c| match selection {
            Selection::Accepted => c.status == CommentStatus::Accepted,
            Selection::Ids(ids) => ids.contains(&c.id),
            Selection::All => true,
        })
        .collect();
    chosen.sort_by(|a, b| {
        (&a.path, a.line_start, a.line_end, &a.id).cmp(&(&b.path, b.line_start, b.line_end, &b.id))
    });
    chosen
}

/// The user's wording if they edited it, else the agent's explanation.
fn wording(comment: &Comment) -> &str {
    comment
        .edited_body
        .as_deref()
        .filter(|b| !b.trim().is_empty())
        .unwrap_or(&comment.rationale)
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

fn place(comment: &Comment) -> String {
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
        inline_code(short(&review.head_oid)),
        date_from_ms(when),
        comments.len(),
        if comments.len() == 1 { "" } else { "s" },
    );
    if comments.is_empty() {
        out.push_str("_No comments selected._\n");
        return out;
    }
    let mut current_path: Option<&str> = None;
    for comment in comments {
        if current_path != Some(comment.path.as_str()) {
            out.push_str(&format!("## {}\n\n", inline_code(&comment.path)));
            current_path = Some(&comment.path);
        }
        let category = single_line(&comment.category);
        out.push_str(&format!(
            "### {} · {} ({:?}{})\n\n",
            single_line(&comment.title),
            inline_code(&place(comment)),
            comment.severity,
            if category.is_empty() {
                String::new()
            } else {
                format!(", {category}")
            },
        ));
        let body = wording(comment);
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

/// The comments as instructions for the author's coding agent. The conversation and any notes
/// the reviewer pasted are not included.
pub fn review_as_prompt(detail: &ReviewDetail, selection: Selection<'_>) -> String {
    let review = &detail.review;
    let comments = selected(detail, selection);
    let mut out = format!(
        "Address the review comments below on branch {} (commit {}, compared with {}). \
         Make the smallest change that fixes each point, and change nothing else.\n\n",
        inline_code(&review.branch),
        inline_code(short(&review.head_oid)),
        inline_code(base_name(&review.base_ref)),
    );
    if comments.is_empty() {
        out.push_str("There are no comments to address.\n");
        return out;
    }
    for (number, comment) in comments.iter().enumerate() {
        out.push_str(&format!(
            "{}. {} ({:?}): {}\n",
            number + 1,
            inline_code(&place(comment)),
            comment.severity,
            single_line(&comment.title),
        ));
        let body = wording(comment);
        if !body.trim().is_empty() {
            out.push_str("   Problem:\n");
            for line in body.trim().lines() {
                out.push_str(&format!("   {line}\n"));
            }
        }
        if let Some(patch) = comment
            .suggested_patch
            .as_deref()
            .filter(|p| !p.trim().is_empty())
        {
            out.push_str("   A possible change (check it before using):\n");
            for line in fenced(patch).lines() {
                out.push_str(&format!("   {line}\n"));
            }
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
#[path = "markdown_tests.rs"]
mod tests;
