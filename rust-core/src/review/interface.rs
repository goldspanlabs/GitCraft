//! The review calls the app makes, in the shapes it needs. The rules are in the store and the
//! run lifecycle. These fill in what the app should not have to know.

use super::{
    context::{ContextRequest, ReviewContextPreview, ReviewRefChoice},
    markdown::{review_as_markdown, review_as_prompt, Selection},
    store::now_ms,
    ReviewComment, ReviewCommentOrigin, ReviewCommentStatus, ReviewMessage, ReviewMessageKind,
    ReviewMessageRole, ReviewMessageState, ReviewPointer, ReviewSettings, ReviewSeverity,
};
use crate::{GitCraftError, RepoSession};

const MAX_TITLE_CHARS: usize = 120;

/// A comment the user is writing.
#[derive(Clone, Debug)]
pub struct NewReviewComment {
    pub path: String,
    /// New-side lines. Both 0 for the whole file.
    pub line_start: u32,
    pub line_end: u32,
    pub body: String,
}

impl RepoSession {
    /// Adds the user's comment on the commit that was last reviewed, which is the one shown.
    pub fn add_review_comment(
        &self,
        review_id: &str,
        comment: NewReviewComment,
    ) -> Result<ReviewComment, GitCraftError> {
        let title: String = comment
            .body
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .ok_or_else(|| GitCraftError::message("The comment is empty."))?
            .chars()
            .take(MAX_TITLE_CHARS)
            .collect();
        let detail = self.open_review(review_id)?;
        self.review_store().add_comment(
            review_id,
            ReviewComment {
                id: String::new(),
                review_id: String::new(),
                run_id: None,
                origin: ReviewCommentOrigin::Human,
                commit_oid: detail.reviewed_head().to_owned(),
                path: comment.path,
                line_start: comment.line_start,
                line_end: comment.line_end,
                severity: ReviewSeverity::Info,
                category: "note".into(),
                title,
                rationale: comment.body,
                suggested_patch: None,
                confidence: None,
                status: ReviewCommentStatus::Open,
                resolved_by: None,
                reopened_at_ms: None,
                checks: Vec::new(),
                created_at_ms: now_ms(),
                updated_at_ms: now_ms(),
            },
        )
    }

    /// Adds the user's message to a comment's thread. While a run is active it is queued, to
    /// be answered when that run has ended.
    pub fn add_review_message(
        &self,
        review_id: &str,
        comment_id: &str,
        text: &str,
    ) -> Result<ReviewMessage, GitCraftError> {
        let detail = self.open_review(review_id)?;
        let busy = detail.runs.iter().any(|r| r.state.is_active());
        self.review_store().append_message(
            review_id,
            ReviewMessage {
                id: String::new(),
                review_id: String::new(),
                role: ReviewMessageRole::User,
                kind: ReviewMessageKind::Text,
                text: text.to_owned(),
                pointer: Some(ReviewPointer {
                    comment_id: Some(comment_id.to_owned()),
                    path: None,
                    line_start: None,
                    line_end: None,
                }),
                state: if busy {
                    ReviewMessageState::Queued
                } else {
                    ReviewMessageState::Sent
                },
                run_id: None,
                created_at_ms: 0,
            },
        )
    }

    /// Removes a left-over review worktree. One a run is using is refused.
    pub fn remove_abandoned_review_worktree(&self, run_id: &str) -> Result<(), GitCraftError> {
        if !self
            .abandoned_review_worktrees()?
            .iter()
            .any(|id| id == run_id)
        {
            return Err(GitCraftError::message(
                "That worktree is in use, or is no longer there.",
            ));
        }
        self.remove_leftover_review_worktree(run_id)
    }

    /// What a review of `branch` against `base` would send, without making one.
    pub fn preview_review_context(
        &self,
        branch: ReviewRefChoice,
        base: ReviewRefChoice,
        settings: ReviewSettings,
    ) -> Result<ReviewContextPreview, GitCraftError> {
        Ok(self
            .build_review_context(&ContextRequest {
                branch,
                base,
                context_text: settings.context_text,
                focus: settings.focus,
                standing_instructions: Vec::new(),
            })?
            .preview())
    }

    /// The review as Markdown: the comments of `comment_ids`, or every open one.
    pub fn export_review_markdown(
        &self,
        review_id: &str,
        comment_ids: Option<Vec<String>>,
    ) -> Result<String, GitCraftError> {
        let detail = self.open_review(review_id)?;
        let selection = comment_ids
            .as_deref()
            .map_or(Selection::Open, Selection::Ids);
        Ok(review_as_markdown(&detail, selection))
    }

    /// The same comments as instructions for a coding agent.
    pub fn export_review_prompt(
        &self,
        review_id: &str,
        comment_ids: Option<Vec<String>>,
    ) -> Result<String, GitCraftError> {
        let detail = self.open_review(review_id)?;
        let selection = comment_ids
            .as_deref()
            .map_or(Selection::Open, Selection::Ids);
        Ok(review_as_prompt(&detail, selection))
    }
}

#[cfg(test)]
#[path = "interface_tests.rs"]
mod tests;
