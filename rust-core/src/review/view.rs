//! What the Review tab shows: the diff that was reviewed, by file, with the comments placed on
//! it, and what has changed since.

use std::collections::HashMap;

use super::{
    anchor::place_comments,
    context::{ReviewPlan, ReviewSizeLevel},
    focus::{focus_map, FocusInput},
    latest_review,
    lifecycle::context_request,
    rows::{path_from_diff_line, review_rows},
    snapshot::SnapshotHeader,
    viewed::file_diff_hash,
    ReviewComment, ReviewCommentStatus, ReviewDetail, ReviewDiffRow,
};
use crate::{commit_message::split_sections, git_cli, GitCraftError, RepoSession};

/// Where the branch is now, against the commit that is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewBranchState {
    Current,
    Moved,
    Missing,
}

/// One changed file of the diff.
#[derive(Clone, Debug, PartialEq)]
pub struct ReviewViewFile {
    pub path: String,
    pub additions: u32,
    pub deletions: u32,
    /// `false` when the file is listed without its changes.
    pub stored: bool,
    /// Why they are not shown, such as "looks like a secret" or "over the size limit".
    pub not_stored_reason: Option<String>,
    pub rows: Vec<ReviewDiffRow>,
    /// What to save when the user marks the file as viewed.
    pub diff_hash: String,
    pub viewed: bool,
    pub open_comments: u32,
    pub total_comments: u32,
    /// Why the file is this high in the reading order.
    pub focus_reasons: Vec<String>,
}

/// Where a comment shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewPlacedComment {
    pub comment_id: String,
    pub path: String,
    pub line_start: u32,
    pub line_end: u32,
    /// The row of its file it goes under. `None` if the diff does not show its lines.
    pub row_index: Option<u32>,
    /// It has no known place in this diff, so the path and lines are where it was made.
    pub outdated: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ReviewView {
    pub detail: ReviewDetail,
    /// The commits of the diff shown.
    pub head_oid: String,
    pub merge_base_oid: String,
    /// In the order a person should read them.
    pub files: Vec<ReviewViewFile>,
    pub comments: Vec<ReviewPlacedComment>,
    pub branch: ReviewBranchState,
}

/// What the branch has done since it was last reviewed.
#[derive(Clone, Debug, PartialEq)]
pub enum ReviewChanges {
    /// No files when there are no new commits, or they change nothing.
    Changed {
        from_oid: String,
        to_oid: String,
        files: Vec<ReviewViewFile>,
    },
    Unavailable {
        reason: String,
    },
}

/// The files of a saved diff, in reading order, with nothing marked or counted.
pub fn files_of(
    header: &SnapshotHeader,
    patch: &str,
) -> Result<Vec<ReviewViewFile>, GitCraftError> {
    // Each file is parsed by itself, so that the diff view's row limit applies to each and a
    // long file does not hide the ones after it.
    // A file can have two sections, as when it becomes a link: one removes it and one adds it.
    let mut by_path: HashMap<String, String> = HashMap::new();
    for section in split_sections(patch) {
        if let Some(path) = section.lines().next().and_then(path_from_diff_line) {
            by_path.entry(path).or_default().push_str(&section);
        }
    }
    let section_of = |path: &str| by_path.get(path).map(String::as_str);
    let inputs: Vec<FocusInput<'_>> = header
        .files
        .iter()
        .map(|file| {
            let patch = section_of(&file.path);
            // The line that says so comes before the first hunk.
            let says = |start: &str| {
                patch.is_some_and(|p| {
                    p.lines()
                        .take_while(|l| !l.starts_with("@@"))
                        .any(|l| l.starts_with(start))
                })
            };
            let status = if says("new file mode") {
                'A'
            } else if says("deleted file mode") {
                'D'
            } else {
                'M'
            };
            FocusInput {
                path: &file.path,
                status,
                added: file.additions,
                deleted: file.deletions,
                patch,
            }
        })
        .collect();
    // A review can list tens of thousands of files, too many to search once per file.
    let mut listed = HashMap::new();
    for file in &header.files {
        listed.entry(file.path.as_str()).or_insert(file);
    }
    focus_map(&inputs)
        .into_iter()
        .filter_map(|entry| Some((*listed.get(entry.path.as_str())?, entry.reasons)))
        .map(|(file, focus_reasons)| {
            let section = section_of(&file.path);
            let (rows, diff_hash) = match section {
                Some(section) => (review_rows(section)?, file_diff_hash(section, &file.path)),
                // Nothing to compare, so a mark lasts only as long as this commit is shown.
                None => (Vec::new(), format!("unstored-{}", header.head_oid)),
            };
            Ok(ReviewViewFile {
                path: file.path.clone(),
                additions: file.additions,
                deletions: file.deletions,
                stored: section.is_some(),
                not_stored_reason: file.not_stored_reason.clone(),
                rows,
                diff_hash,
                viewed: false,
                open_comments: 0,
                total_comments: 0,
                focus_reasons,
            })
        })
        .collect()
}

/// The merge base and head of the diff a review shows: that of the latest successful review,
/// or of its first snapshot before there is one. `review.head_oid` is not it, since it moves
/// when a run starts, whether or not the run succeeds.
pub(super) fn shown_diff(detail: &ReviewDetail) -> Result<(String, String), GitCraftError> {
    match latest_review(&detail.runs) {
        Some(run) => Ok((run.merge_base_oid.clone(), run.head_oid.clone())),
        None => detail
            .review
            .snapshots
            .first()
            .map(|s| (s.merge_base_oid.clone(), s.head_oid.clone()))
            .ok_or_else(|| GitCraftError::message("This review has no saved diff.")),
    }
}

/// Puts a comment on the diff of `head_oid`, and counts it against its file.
fn place(
    files: &mut [ReviewViewFile],
    comment: &ReviewComment,
    head_oid: &str,
) -> ReviewPlacedComment {
    let current = comment.anchor_at(head_oid);
    let outdated = current.is_none();
    let (path, line_start, line_end) = match current {
        Some(at) => (at.path, at.line_start, at.line_end),
        None => (comment.path.clone(), comment.line_start, comment.line_end),
    };
    let mut row_index = None;
    if let Some(file) = files.iter_mut().find(|f| f.path == path) {
        file.total_comments += 1;
        if comment.status == ReviewCommentStatus::Open {
            file.open_comments += 1;
        }
        row_index = place_comments(&file.rows, std::slice::from_ref(comment), head_oid)
            .markers
            .first()
            .map(|marker| marker.row_index as u32);
    }
    ReviewPlacedComment {
        comment_id: comment.id.clone(),
        path,
        line_start,
        line_end,
        row_index,
        outdated,
    }
}

impl RepoSession {
    /// The review as the Review tab shows it: the diff of the latest successful review, or of
    /// the review's first snapshot before there is one.
    pub fn review_view(&self, review_id: &str) -> Result<ReviewView, GitCraftError> {
        let detail = self.open_review(review_id)?;
        let (merge_base_oid, head_oid) = shown_diff(&detail)?;
        let (header, patch) =
            self.review_store()
                .read_snapshot(review_id, &merge_base_oid, &head_oid)?;
        let mut files = files_of(&header, &patch)?;
        for file in &mut files {
            file.viewed = detail
                .viewed
                .iter()
                .any(|v| v.path == file.path && v.diff_hash == file.diff_hash);
        }
        let comments = detail
            .comments
            .iter()
            .map(|comment| place(&mut files, comment, &head_oid))
            .collect();
        let branch = match self.resolve_choice(&context_request(&detail)?.branch) {
            Ok(now) if now == head_oid => ReviewBranchState::Current,
            Ok(_) => ReviewBranchState::Moved,
            Err(_) => ReviewBranchState::Missing,
        };
        Ok(ReviewView {
            detail,
            head_oid,
            merge_base_oid,
            files,
            comments,
            branch,
        })
    }

    /// The diff from the commit last reviewed to the branch as it is now, with the same files
    /// left out as in a review's diff.
    pub fn review_changes_since_last(
        &self,
        review_id: &str,
    ) -> Result<ReviewChanges, GitCraftError> {
        let detail = self.open_review(review_id)?;
        let unavailable = |reason: &str| {
            Ok(ReviewChanges::Unavailable {
                reason: reason.to_owned(),
            })
        };
        let Some(reviewed) = latest_review(&detail.runs) else {
            return unavailable("There is no finished review yet.");
        };
        let from_oid = reviewed.head_oid.clone();
        let Ok(to_oid) = self.resolve_choice(&context_request(&detail)?.branch) else {
            return unavailable("The branch no longer exists.");
        };
        let present = git_cli::run_status(
            &self.path,
            &["cat-file", "-e", &format!("{from_oid}^{{commit}}")],
        )?;
        if !present.status.success() {
            return unavailable("The last reviewed commit is no longer in the repository.");
        }
        let ancestor = git_cli::run_status(
            &self.path,
            &["merge-base", "--is-ancestor", &from_oid, &to_oid],
        )?;
        match ancestor.status.code() {
            Some(0) => {}
            Some(1) => return unavailable("The branch was rewritten since the last review."),
            _ => return Err(GitCraftError::message(ancestor.stderr.trim().to_owned())),
        }
        // The same reading of a diff as a review's own, from the old head to the new one.
        let snapshot = self.review_snapshot(&ReviewPlan {
            head_oid: to_oid.clone(),
            base_oid: from_oid.clone(),
            merge_base_oid: from_oid.clone(),
            commit_count: 0,
            files_changed: 0,
            additions: 0,
            deletions: 0,
            patch_bytes: 0,
            size_level: ReviewSizeLevel::Normal,
            problem: None,
        })?;
        Ok(ReviewChanges::Changed {
            files: files_of(&snapshot.header, &snapshot.patch)?,
            from_oid,
            to_oid,
        })
    }
}

#[cfg(test)]
#[path = "view_tests.rs"]
mod tests;
