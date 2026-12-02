//! The review calls the app makes, in the shapes it needs. The rules are in the store and the
//! run lifecycle. These fill in what the app should not have to know.

use std::{
    collections::{HashMap, HashSet},
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
};

use super::{
    context::{ContextRequest, ReviewContextPreview, ReviewRefChoice},
    markdown::{review_as_markdown, review_as_prompt, Selection},
    owner,
    store::{is_plain_relative_path, is_valid_id, now_ms, write_atomic},
    view::shown_diff,
    FinishedReview, ReviewComment, ReviewCommentOrigin, ReviewCommentPatch, ReviewCommentStatus,
    ReviewDecision, ReviewDetail, ReviewInstruction, ReviewMessage, ReviewMessageKind,
    ReviewMessageRole, ReviewMessageState, ReviewPointer, ReviewSettings, ReviewSeverity,
    ReviewState, ReviewSummary, ReviewViewedFile,
};
use crate::{
    git_cli, validation::resolve_commit, workspace::config::sha256_hex, GitCraftError, RepoSession,
};

const MAX_TITLE_CHARS: usize = 120;
/// Reviews with at most this many comments and bytes are pasted inline; larger ones are written
/// to `<git-common-dir>/gitcraft/reviews/<id>/open-comments.md`.
const INLINE_TERMINAL_MAX_COMMENTS: usize = 2;
const INLINE_TERMINAL_MAX_BYTES: usize = 1200;

/// Payload prepared for Zero-MCP Send to Terminal (`⌘↩`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewTerminalPayload {
    /// Text to bracketed-paste into the workspace terminal (never includes trailing Enter).
    pub paste_text: String,
    /// Path to `<git-common-dir>/gitcraft/reviews/<id>/open-comments.md` when written to disk,
    /// or `None` when short enough to paste inline.
    pub written_file_path: Option<String>,
    pub comment_count: u32,
}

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

    /// Prepares the Zero-MCP Send to Terminal (`⌘↩`) payload for a review.
    ///
    /// Short reviews (`<= 2` open comments and `<= 1200` bytes) are returned inline for direct
    /// bracketed paste; larger reviews are written atomically to
    /// `<git-common-dir>/gitcraft/reviews/<id>/open-comments.md` with a 1-line instruction to
    /// read and address the file (never auto-pressing Enter).
    pub fn prepare_review_terminal_payload(
        &self,
        review_id: &str,
        comment_ids: Option<Vec<String>>,
    ) -> Result<ReviewTerminalPayload, GitCraftError> {
        if !is_valid_id(review_id) {
            return Err(GitCraftError::message("The review id is not valid."));
        }
        let detail = self.open_review(review_id)?;
        let selected_count = match comment_ids.as_deref() {
            Some(ids) => detail
                .comments
                .iter()
                .filter(|c| ids.contains(&c.id))
                .count(),
            None => detail
                .comments
                .iter()
                .filter(|c| c.status == ReviewCommentStatus::Open)
                .count(),
        };
        if selected_count == 0 {
            return Err(GitCraftError::message(
                "There are no open review comments to send to the terminal.",
            ));
        }

        let selection = comment_ids
            .as_deref()
            .map_or(Selection::Open, Selection::Ids);
        let prompt = review_as_prompt(&detail, selection);

        if selected_count <= INLINE_TERMINAL_MAX_COMMENTS
            && prompt.len() <= INLINE_TERMINAL_MAX_BYTES
        {
            return Ok(ReviewTerminalPayload {
                paste_text: prompt.trim_end().to_owned(),
                written_file_path: None,
                comment_count: selected_count as u32,
            });
        }

        let out_path = Path::new(&self.common_dir)
            .join("gitcraft")
            .join("reviews")
            .join(review_id)
            .join("open-comments.md");
        write_atomic(&out_path, prompt.as_bytes())?;
        let _ = fs::set_permissions(&out_path, fs::Permissions::from_mode(0o600));
        let path_str = out_path.to_string_lossy().into_owned();
        let safe_path = path_str.replace(['\r', '\n'], " ");
        let plural = if selected_count == 1 {
            "comment"
        } else {
            "comments"
        };
        Ok(ReviewTerminalPayload {
            paste_text: format!(
                "Read and address the {selected_count} open review {plural} in `{safe_path}`"
            ),
            written_file_path: Some(path_str),
            comment_count: selected_count as u32,
        })
    }

    /// Adds a human inline comment anchored to the current checkout's working tree.
    ///
    /// Snapshots the working-tree file's SHA-256 (`wt:<sha256>`) as the baseline so already-dirty
    /// tracked files do not immediately false-positive as "Modified since comment", and untracked
    /// files are also tracked accurately.
    pub fn add_working_tree_comment(
        &self,
        review_id: &str,
        comment: NewReviewComment,
    ) -> Result<ReviewComment, GitCraftError> {
        if !is_plain_relative_path(&comment.path) {
            return Err(GitCraftError::message(
                "The comment file path must be a relative path inside the repository.",
            ));
        }
        if (comment.line_start == 0) != (comment.line_end == 0)
            || comment.line_start > comment.line_end
        {
            return Err(GitCraftError::message("The comment line range is invalid."));
        }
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
        let commit_oid = resolve_commit(&self.path, "HEAD").unwrap_or(detail.review.head_oid);
        let category = match fs::read(self.path.join(&comment.path)) {
            Ok(bytes) => format!("working-tree:{}", sha256_hex(&bytes)),
            Err(_) => "working-tree".into(),
        };
        self.review_store().add_comment(
            review_id,
            ReviewComment {
                id: String::new(),
                review_id: String::new(),
                run_id: None,
                origin: ReviewCommentOrigin::Human,
                commit_oid,
                path: comment.path,
                line_start: comment.line_start,
                line_end: comment.line_end,
                severity: ReviewSeverity::Info,
                category,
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

    /// Git-native "Modified since comment" touch detection.
    ///
    /// Returns the IDs of open comments in `review_id` whose target file has been modified
    /// since the comment was created (comparing content SHA-256 for working-tree comments, and
    /// `git diff --name-only <commit_oid>` for commit-anchored comments).
    pub fn touched_review_comment_ids(
        &self,
        review_id: &str,
    ) -> Result<Vec<String>, GitCraftError> {
        let detail = self.open_review(review_id)?;
        let mut by_commit: HashMap<&str, Vec<&ReviewComment>> = HashMap::new();
        let mut touched_ids = Vec::new();
        let mut file_hash_cache: HashMap<&str, Option<String>> = HashMap::new();

        for comment in &detail.comments {
            if comment.status != ReviewCommentStatus::Open || comment.commit_oid.is_empty() {
                continue;
            }
            if let Some(expected_hash) = comment.category.strip_prefix("working-tree:") {
                let current_hash =
                    file_hash_cache
                        .entry(comment.path.as_str())
                        .or_insert_with(|| {
                            if !is_plain_relative_path(&comment.path) {
                                return None;
                            }
                            fs::read(self.path.join(&comment.path))
                                .ok()
                                .map(|bytes| sha256_hex(&bytes))
                        });
                if current_hash.as_deref() != Some(expected_hash) {
                    touched_ids.push(comment.id.clone());
                }
            } else {
                by_commit
                    .entry(comment.commit_oid.as_str())
                    .or_default()
                    .push(comment);
            }
        }

        for (commit_oid, comments) in by_commit {
            let mut unique_paths: Vec<&str> = comments
                .iter()
                .map(|c| c.path.as_str())
                .collect::<HashSet<_>>()
                .into_iter()
                .collect();
            unique_paths.sort_unstable();

            let mut args = vec!["diff", "--name-only", "-z", commit_oid, "--"];
            args.extend(unique_paths.iter().copied());
            let Ok(output) = git_cli::run(&self.path, &args) else {
                continue;
            };
            let modified_paths: HashSet<&str> =
                output.split('\0').filter(|p| !p.is_empty()).collect();
            for comment in comments {
                if modified_paths.contains(comment.path.as_str()) {
                    touched_ids.push(comment.id.clone());
                }
            }
        }
        touched_ids.sort();
        Ok(touched_ids)
    }
}

#[cfg(test)]
#[path = "interface_tests.rs"]
mod tests;
