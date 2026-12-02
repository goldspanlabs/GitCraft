//! The review calls the app makes, in the shapes it needs. The rules are in the store and the
//! run lifecycle. These fill in what the app should not have to know.

use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use super::{
    context::{ContextRequest, ReviewContextPreview, ReviewRefChoice},
    markdown::{review_as_markdown, review_as_prompt, Selection},
    owner,
    store::{is_plain_relative_path, is_valid_id, now_ms},
    view::shown_diff,
    FinishedReview, Review, ReviewBranchKind, ReviewComment, ReviewCommentOrigin,
    ReviewCommentPatch, ReviewCommentStatus, ReviewDecision, ReviewDetail, ReviewInstruction,
    ReviewMessage, ReviewMessageKind, ReviewMessageRole, ReviewMessageState, ReviewPointer,
    ReviewSettings, ReviewSeverity, ReviewState, ReviewSummary, ReviewViewedFile,
};
use crate::{
    git_cli, validation::resolve_commit, workspace::config::sha256_hex, worktree, GitCraftError,
    RepoSession,
};

static EXPORT_TMP_COUNTER: AtomicU64 = AtomicU64::new(0);
const MAX_WORKING_TREE_HASH_BYTES: u64 = 4 * 1024 * 1024;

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
        write_atomic_private(&out_path, prompt.as_bytes())?;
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
        let hash = hash_working_tree_file(&self.path, &comment.path)?;
        let category = format!("working-tree:{hash}");
        let (mapped_start, mapped_end) = if comment.line_start == 0 {
            (0, 0)
        } else {
            map_working_range_to_head(
                &self.path,
                &comment.path,
                comment.line_start,
                comment.line_end,
            )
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
                line_start: mapped_start,
                line_end: mapped_end,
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
    /// Resolves the worktree checkout for the reviewed ref (local branch or unambiguous remote
    /// tracking checkout) and compares against it so viewing a feature branch's review from
    /// `main` never false-positives. Returns empty when no unambiguous checkout exists.
    pub fn touched_review_comment_ids(
        &self,
        review_id: &str,
    ) -> Result<Vec<String>, GitCraftError> {
        let detail = self.open_review(review_id)?;
        let Some(checkout_path) = self.checkout_for_review(&detail.review)? else {
            return Ok(Vec::new());
        };
        let mut by_commit: HashMap<&str, Vec<&ReviewComment>> = HashMap::new();
        let mut touched_ids = Vec::new();
        let mut file_hash_cache: HashMap<&str, Option<String>> = HashMap::new();

        for comment in &detail.comments {
            if comment.status != ReviewCommentStatus::Open || comment.commit_oid.is_empty() {
                continue;
            }
            if let Some(expected_hash) = comment.category.strip_prefix("working-tree:") {
                let current_hash = file_hash_cache
                    .entry(comment.path.as_str())
                    .or_insert_with(|| hash_working_tree_file(&checkout_path, &comment.path).ok());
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
            let Ok(output) = git_cli::run(&checkout_path, &args) else {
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

    /// Resolves the canonical worktree path for `review_id` (handling both local branch reviews
    /// and unambiguous remote-tracking branch reviews). Returns `None` if no checkout matches or
    /// if multiple worktrees ambiguously track the same remote ref.
    pub fn resolve_review_workspace_path(
        &self,
        review_id: &str,
    ) -> Result<Option<String>, GitCraftError> {
        let detail = self.open_review(review_id)?;
        Ok(self
            .checkout_for_review(&detail.review)?
            .map(|p| p.to_string_lossy().into_owned()))
    }

    fn checkout_for_review(&self, review: &Review) -> Result<Option<PathBuf>, GitCraftError> {
        let entries = worktree::list_user_entries(&self.path, &self.review_worktrees_root())?;
        match review.branch_kind {
            ReviewBranchKind::Local => Ok(entries
                .into_iter()
                .find(|wt| !wt.is_prunable && wt.branch.as_deref() == Some(review.branch.as_str()))
                .map(|wt| PathBuf::from(wt.path))),
            ReviewBranchKind::Remote => {
                // Match local branches whose configured upstream equals `review.branch` (e.g.
                // local `feature` tracking `origin/feature`). Require an unambiguous single match.
                let tracking_locals = self.local_branches_tracking_remote(&review.branch);
                let mut matches: Vec<PathBuf> = entries
                    .into_iter()
                    .filter(|wt| {
                        !wt.is_prunable
                            && wt
                                .branch
                                .as_deref()
                                .is_some_and(|b| tracking_locals.contains(b))
                    })
                    .map(|wt| PathBuf::from(wt.path))
                    .collect();
                if matches.len() == 1 {
                    Ok(matches.pop())
                } else {
                    Ok(None)
                }
            }
        }
    }

    fn local_branches_tracking_remote(&self, remote_ref: &str) -> HashSet<String> {
        let Ok(out) = git_cli::run(
            &self.path,
            &[
                "for-each-ref",
                "--format=%(refname:short)%00%(upstream:short)",
                "refs/heads",
            ],
        ) else {
            return HashSet::new();
        };
        out.lines()
            .filter_map(|line| {
                let (local, upstream) = line.split_once('\0')?;
                if upstream == remote_ref && !local.is_empty() {
                    Some(local.to_owned())
                } else {
                    None
                }
            })
            .collect()
    }
}

/// Safely hashes a working-tree file without following symlinks, without blocking on FIFOs/devices,
/// and with bounded memory (streaming 64 KiB chunks up to `MAX_WORKING_TREE_HASH_BYTES`).
fn hash_working_tree_file(root: &Path, rel_path: &str) -> Result<String, GitCraftError> {
    if !is_plain_relative_path(rel_path) {
        return Err(GitCraftError::message(format!(
            "Invalid working-tree path '{rel_path}'."
        )));
    }
    let full_path = root.join(rel_path);
    let sym_meta = match fs::symlink_metadata(&full_path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok("missing".to_owned()),
        Err(err) => {
            return Err(GitCraftError::message(format!(
                "Could not inspect '{rel_path}' in the working tree: {err}"
            )));
        }
    };
    if sym_meta.file_type().is_symlink() {
        let target = fs::read_link(&full_path).map_err(|err| {
            GitCraftError::message(format!("Could not read symlink '{rel_path}': {err}"))
        })?;
        return Ok(format!(
            "symlink:{}",
            sha256_hex(target.as_os_str().as_encoded_bytes())
        ));
    }
    if !sym_meta.file_type().is_file() {
        return Err(GitCraftError::message(format!(
            "Cannot read special file or directory '{rel_path}'."
        )));
    }

    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&full_path)
        .map_err(|err| {
            GitCraftError::message(format!(
                "Could not open '{rel_path}' in the working tree: {err}"
            ))
        })?;
    let opened_meta = file.metadata().map_err(GitCraftError::from_display)?;
    if !opened_meta.file_type().is_file() {
        return Err(GitCraftError::message(format!(
            "Cannot read special file or directory '{rel_path}'."
        )));
    }
    if opened_meta.len() > MAX_WORKING_TREE_HASH_BYTES {
        return Err(GitCraftError::message(format!(
            "'{rel_path}' exceeds the 4 MiB working-tree hash limit."
        )));
    }

    let mut bytes = Vec::with_capacity(opened_meta.len().min(64 * 1024) as usize);
    file.take(MAX_WORKING_TREE_HASH_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|err| {
            GitCraftError::message(format!(
                "Could not read '{rel_path}' in the working tree: {err}"
            ))
        })?;
    if bytes.len() as u64 > MAX_WORKING_TREE_HASH_BYTES {
        return Err(GitCraftError::message(format!(
            "'{rel_path}' exceeds the 4 MiB working-tree hash limit."
        )));
    }
    Ok(sha256_hex(&bytes))
}

/// Writes `bytes` atomically with `0o600` permissions created from the start (never world-readable
/// during write or rename).
fn write_atomic_private(path: &Path, bytes: &[u8]) -> Result<(), GitCraftError> {
    let dir = path
        .parent()
        .ok_or_else(|| GitCraftError::message("Export path has no parent directory."))?;
    fs::create_dir_all(dir).map_err(GitCraftError::from_display)?;
    let tmp = dir.join(format!(
        ".tmp-export-{}-{}",
        std::process::id(),
        EXPORT_TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&tmp, path)?;
        if let Ok(dir_file) = File::open(dir) {
            let _ = dir_file.sync_all();
        }
        Ok(())
    })();
    if let Err(err) = result {
        let _ = fs::remove_file(&tmp);
        return Err(GitCraftError::message(format!(
            "Could not write review export {}: {err}",
            path.display()
        )));
    }
    Ok(())
}

/// Maps a working-tree 1-based line range `[start, end]` back to `HEAD` line coordinates using
/// `git diff -U0 HEAD -- <path>`. If either endpoint falls inside an uncommitted insertion or
/// the file is untracked, returns `(0, 0)` (file-level) so `anchor_at(HEAD)` never attaches to
/// an unrelated line in the saved commit diff.
fn map_working_range_to_head(repo: &Path, rel_path: &str, start: u32, end: u32) -> (u32, u32) {
    let Ok(diff) = git_cli::run(
        repo,
        &[
            "-c",
            "color.ui=false",
            "-c",
            "color.diff=false",
            "diff",
            "--no-color",
            "-U0",
            "HEAD",
            "--",
            rel_path,
        ],
    ) else {
        return (0, 0);
    };
    if diff.trim().is_empty() {
        if !crate::validation::is_tracked(repo, rel_path) {
            return (0, 0);
        }
        return (start, end);
    }
    let map_line = |target: u32| -> Option<u32> {
        let mut delta: i64 = 0;
        for line in diff.lines() {
            let Some(rest) = line.strip_prefix("@@ -") else {
                continue;
            };
            let Some((old_part, after)) = rest.split_once(" +") else {
                continue;
            };
            let Some((new_part, _)) = after.split_once(" @@") else {
                continue;
            };
            let (old_count, new_start, new_count) = (
                parse_hunk_count(old_part),
                parse_hunk_start(new_part)?,
                parse_hunk_count(new_part),
            );
            if new_count > 0 && target >= new_start && target < new_start + new_count {
                return None;
            }
            // For deletion-only hunks (`new_count == 0`), Git's `new_start` names the line
            // immediately *before* the deletion, so only lines strictly after `new_start` shift.
            if (new_count == 0 && target > new_start)
                || (new_count > 0 && new_start + new_count <= target)
            {
                delta += i64::from(old_count) - i64::from(new_count);
            }
        }
        let mapped = i64::from(target) + delta;
        u32::try_from(mapped).ok().filter(|&v| v > 0)
    };
    match (map_line(start), map_line(end)) {
        (Some(s), Some(e)) if s <= e => (s, e),
        _ => (0, 0),
    }
}

fn parse_hunk_start(spec: &str) -> Option<u32> {
    spec.split(',').next()?.parse().ok()
}

fn parse_hunk_count(spec: &str) -> u32 {
    match spec.split_once(',') {
        Some((_, count)) => count.parse().unwrap_or(1),
        None => 1,
    }
}

#[cfg(test)]
#[path = "interface_tests.rs"]
mod tests;
