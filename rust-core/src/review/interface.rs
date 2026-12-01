//! The review calls the app makes, in the shapes it needs. The rules are in the store and the
//! run lifecycle. These fill in what the app should not have to know.

use super::{
    context::{ContextRequest, ReviewContextPreview, ReviewRefChoice},
    markdown::{review_as_markdown, review_as_prompt, Selection},
    owner,
    store::now_ms,
    view::shown_diff,
    FinishedReview, ReviewComment, ReviewCommentOrigin, ReviewCommentPatch, ReviewCommentStatus,
    ReviewDecision, ReviewDetail, ReviewInstruction, ReviewMessage, ReviewMessageKind,
    ReviewMessageRole, ReviewMessageState, ReviewPointer, ReviewSettings, ReviewSeverity,
    ReviewState, ReviewSummary, ReviewViewedFile,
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
    /// Adds the user's comment on the commit whose diff is shown.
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
        let (_, head_oid) = shown_diff(&detail)?;
        self.review_store().add_comment(
            review_id,
            ReviewComment {
                id: String::new(),
                review_id: String::new(),
                run_id: None,
                origin: ReviewCommentOrigin::Human,
                commit_oid: head_oid,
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
            .any(|left| left.run_id == run_id)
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

    // ----- calls that go straight to the store -----

    pub fn list_reviews(&self) -> Result<Vec<ReviewSummary>, GitCraftError> {
        self.review_store().list_reviews()
    }

    pub fn search_reviews(&self, query: String) -> Result<Vec<String>, GitCraftError> {
        self.review_store().search_reviews(&query)
    }

    /// Reads a review, first failing any run that a GitCraft that quit left behind.
    pub fn read_review(&self, review_id: &str) -> Result<ReviewDetail, GitCraftError> {
        self.open_review(review_id)
    }

    pub fn update_review_settings(
        &self,
        review_id: &str,
        settings: ReviewSettings,
    ) -> Result<(), GitCraftError> {
        self.review_store()
            .update_review_settings(review_id, settings)
    }

    pub fn set_review_state(
        &self,
        review_id: &str,
        state: ReviewState,
    ) -> Result<(), GitCraftError> {
        self.review_store().set_review_state(review_id, state)
    }

    /// Removes a review. One with a run in progress, here or in another GitCraft, is refused.
    pub fn delete_review(&self, review_id: &str) -> Result<(), GitCraftError> {
        let root = self.review_root();
        self.review_store()
            .delete_idle_review(review_id, &|id| owner::is_alive(&root, id))
    }

    pub fn edit_review_comment(
        &self,
        review_id: &str,
        comment_id: &str,
        patch: ReviewCommentPatch,
    ) -> Result<ReviewComment, GitCraftError> {
        self.review_store()
            .update_comment(review_id, comment_id, patch)
    }

    pub fn delete_review_comment(
        &self,
        review_id: &str,
        comment_id: &str,
    ) -> Result<(), GitCraftError> {
        self.review_store()
            .delete_human_comment(review_id, comment_id)
    }

    pub fn set_review_comment_status(
        &self,
        review_id: &str,
        comment_id: &str,
        status: ReviewCommentStatus,
    ) -> Result<ReviewComment, GitCraftError> {
        self.review_store()
            .set_comment_status(review_id, comment_id, status)
    }

    pub fn resolve_review_proposal(
        &self,
        review_id: &str,
        proposal_id: &str,
        accept: bool,
    ) -> Result<(), GitCraftError> {
        self.review_store()
            .resolve_proposal(review_id, proposal_id, accept)
    }

    pub fn set_review_file_viewed(
        &self,
        review_id: &str,
        file: ReviewViewedFile,
        viewed: bool,
    ) -> Result<(), GitCraftError> {
        self.review_store().set_viewed(review_id, file, viewed)
    }

    pub fn add_review_instruction(
        &self,
        review_id: &str,
        text: String,
    ) -> Result<ReviewInstruction, GitCraftError> {
        self.review_store()
            .add_standing_instruction(review_id, &text)
    }

    pub fn remove_review_instruction(
        &self,
        review_id: &str,
        instruction_id: &str,
    ) -> Result<(), GitCraftError> {
        self.review_store()
            .remove_standing_instruction(review_id, instruction_id)
    }

    pub fn finish_review(
        &self,
        review_id: &str,
        decision: ReviewDecision,
        summary: String,
    ) -> Result<FinishedReview, GitCraftError> {
        self.review_store()
            .finish_review(review_id, decision, &summary)
    }
}

#[cfg(test)]
#[path = "interface_tests.rs"]
mod tests;
