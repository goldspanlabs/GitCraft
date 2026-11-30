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

/// The comments to export, and how many accepted ones were left out for belonging to an
/// earlier commit.
struct Chosen<'a> {
    comments: Vec<&'a Comment>,
    earlier_left_out: usize,
}

/// Both exports name the review's current head. By default only comments made against that
/// head are included, since the path and lines of an older one may have moved or gone. A
/// comment picked by id, or an export of everything, may include older ones, and each of those
/// says which commit it was made against.
fn selected<'a>(detail: &'a ReviewDetail, selection: Selection<'_>) -> Chosen<'a> {
    let head = detail.review.head_oid.as_str();
    let mut earlier_left_out = 0;
    let mut comments: Vec<&Comment> = detail
        .comments
        .iter()
        .filter(|c| match selection {
            Selection::Accepted => {
                let accepted = c.status == CommentStatus::Accepted;
                if accepted && c.commit_oid != head {
                    earlier_left_out += 1;
                }
                accepted && c.commit_oid == head
            }
            Selection::Ids(ids) => ids.contains(&c.id),
            Selection::All => true,
        })
        .collect();
    comments.sort_by(|a, b| {
        (&a.path, a.line_start, a.line_end, &a.id).cmp(&(&b.path, b.line_start, b.line_end, &b.id))
    });
    Chosen {
        comments,
        earlier_left_out,
    }
}

/// A note for a comment made against a commit other than the head the export names.
fn earlier_commit_note(comment: &Comment, head: &str) -> Option<String> {
    (comment.commit_oid != head).then(|| {
        format!(
            "made against an earlier commit, {}, so its lines may have moved",
            inline_code(short(&comment.commit_oid))
        )
    })
}

fn left_out_note(count: usize) -> Option<String> {
    (count > 0).then(|| {
        format!(
            "{count} accepted comment{} made against earlier commits {} not included.",
            if count == 1 { "" } else { "s" },
            if count == 1 { "is" } else { "are" }
        )
    })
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
    let Chosen {
        comments,
        earlier_left_out,
    } = selected(detail, selection);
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
    if let Some(note) = left_out_note(earlier_left_out) {
        out.push_str(&format!("_{note}_\n\n"));
    }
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
        if let Some(note) = earlier_commit_note(comment, &review.head_oid) {
            out.push_str(&format!("_This comment was {note}._\n\n"));
        }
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
    let Chosen {
        comments,
        earlier_left_out,
    } = selected(detail, selection);
    let mut out = format!(
        "Address the review comments below on branch {} (commit {}, compared with {}). \
         Make the smallest change that fixes each point, and change nothing else.\n\n",
        inline_code(&review.branch),
        inline_code(short(&review.head_oid)),
        inline_code(base_name(&review.base_ref)),
    );
    if let Some(note) = left_out_note(earlier_left_out) {
        out.push_str(&format!("{note}\n\n"));
    }
    if comments.is_empty() {
        out.push_str("There are no comments to address.\n");
        return out;
    }
    for (number, comment) in comments.iter().enumerate() {
        let item = number + 1;
        // Everything under a numbered item lines up with its text, however many digits the
        // number has. Less than that, and a Markdown renderer ends the item.
        let indent = " ".repeat(format!("{item}. ").len());
        out.push_str(&format!(
            "{item}. {} ({:?}): {}\n",
            inline_code(&place(comment)),
            comment.severity,
            single_line(&comment.title),
        ));
        if let Some(note) = earlier_commit_note(comment, &review.head_oid) {
            out.push_str(&format!("{indent}(This comment was {note}.)\n"));
        }
        let body = wording(comment);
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
        out.push('\n');
    }
    out
}

#[cfg(test)]
#[path = "markdown_tests.rs"]
mod tests;
