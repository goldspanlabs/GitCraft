//! The records a review is made of (section 4 of `docs/agent-phase2-spec.md`).
//!
//! They are plain data, written as JSON by the store. A record never holds a credential.

use serde::{Deserialize, Serialize};

/// The version written into every file. A file with a higher version was made by a newer
/// GitCraft and is left alone.
pub const SCHEMA_VERSION: u32 = 1;

fn schema_version() -> u32 {
    SCHEMA_VERSION
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewBranchKind {
    Local,
    Remote,
}

/// Whether a review is open work or finished. Nothing is archived or deleted automatically
/// by the store; the app decides.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewState {
    Active,
    Archived,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewDepth {
    Quick,
    Standard,
    Thorough,
}

#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ReviewFocusToggles {
    pub security: bool,
    pub tests: bool,
    pub api: bool,
    pub scope: bool,
}

/// Which agent reviews, and how. Names are the ones the Agents settings use.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewAgent {
    /// `claude_code` or `codex`.
    pub adapter: String,
    pub profile_id: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub depth: ReviewDepth,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewIntentSource {
    User,
    Inferred,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewIntent {
    pub text: String,
    pub source: ReviewIntentSource,
}

/// The settings a user can change after a review exists. The branch and base are not here
/// on purpose (decision D16): they are fixed when the review is created.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewSettings {
    pub agent: ReviewAgent,
    pub focus: ReviewFocusToggles,
    /// The Context field, the first message of the conversation.
    pub context_text: String,
}

/// Everything needed to create a review.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewReview {
    pub branch: String,
    pub branch_kind: ReviewBranchKind,
    pub base_ref: String,
    pub base_oid: String,
    pub merge_base_oid: String,
    pub head_oid: String,
    pub repo_path_hint: String,
    pub settings: ReviewSettings,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Review {
    #[serde(default = "schema_version")]
    pub schema_version: u32,
    pub id: String,
    /// For display only. Never used to open a repository.
    pub repo_path_hint: String,
    // Fixed once the review exists (D16). Only `ReviewStore::create_review` writes them.
    pub branch: String,
    pub branch_kind: ReviewBranchKind,
    pub base_ref: String,
    /// As of the latest run, or at creation.
    pub base_oid: String,
    pub merge_base_oid: String,
    /// The head of the latest run, or the head at creation.
    pub head_oid: String,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    pub last_reviewed_at_ms: Option<u64>,
    pub state: ReviewState,
    /// Each time the user finished the review, oldest first.
    #[serde(default)]
    pub finished: Vec<FinishedReview>,
    pub settings: ReviewSettings,
    pub intent: Option<ReviewIntent>,
    /// The diffs that have a stored snapshot, each by its merge base and head. The base
    /// branch can advance while the head stays put, which is a different diff.
    pub snapshots: Vec<ReviewSnapshotKey>,
    pub size_bytes: u64,
    /// Counts for the reviews list, kept here so the list reads one file per review.
    #[serde(default)]
    pub open_comments: u32,
    #[serde(default)]
    pub resolved_comments: u32,
}

/// The user's verdict when finishing a review. Nothing is posted anywhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewDecision {
    Comment,
    Approve,
    RequestChanges,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FinishedReview {
    /// The latest successful review run when it was finished.
    pub run_id: String,
    pub decision: ReviewDecision,
    pub summary: String,
    pub finished_at_ms: u64,
}

impl Review {
    /// The user's decision on the latest review, if they have finished it. A newer successful
    /// review run makes an earlier decision stop counting.
    pub fn current_decision<'a>(&'a self, runs: &[ReviewRun]) -> Option<&'a FinishedReview> {
        let latest = latest_review(runs)?;
        self.finished
            .last()
            .filter(|finished| finished.run_id == latest.id)
    }
}

/// The newest review run that succeeded.
pub fn latest_review(runs: &[ReviewRun]) -> Option<&ReviewRun> {
    runs.iter()
        .rev()
        .find(|r| r.kind == ReviewRunKind::Review && r.state == ReviewRunOutcome::Succeeded)
}

/// Which diff a snapshot holds: the changes from `merge_base_oid` to `head_oid`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewSnapshotKey {
    pub merge_base_oid: String,
    pub head_oid: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewPhase {
    NeedsReview,
    Reviewing,
    ToTriage,
    ChangesRequested,
    Ready,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewRunKind {
    Review,
    FollowUp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewRunOutcome {
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
    TimedOut,
    /// The run changed the worktree or the repository, so nothing from it was kept.
    Tampered,
}

impl ReviewRunOutcome {
    pub fn is_active(self) -> bool {
        matches!(self, ReviewRunOutcome::Queued | ReviewRunOutcome::Running)
    }
}

/// What a review run did to the comments, as shown in its summary. Fixed when the run is
/// stored, and not changed afterwards.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewCounts {
    /// Comments this run resolved.
    pub fixed: u32,
    /// Comments asked about that are still open.
    pub still_open: u32,
    /// Comments this run added.
    pub new: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReviewRun {
    pub id: String,
    pub review_id: String,
    pub kind: ReviewRunKind,
    /// The id in the supervisor's table, while it is still known.
    pub supervisor_run_id: Option<String>,
    pub head_oid: String,
    pub base_oid: String,
    pub merge_base_oid: String,
    pub state: ReviewRunOutcome,
    pub started_at_ms: Option<u64>,
    pub finished_at_ms: Option<u64>,
    pub model_used: Option<String>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub error: Option<String>,
    pub dropped_items: u32,
    pub summary: Option<String>,
    pub suggested_verdict: Option<String>,
    #[serde(default)]
    pub counts: Option<ReviewCounts>,
    /// Which running GitCraft started the run (see `owner`).
    #[serde(default)]
    pub owner: Option<String>,
    /// An answer that could not be read, to show the user.
    #[serde(default)]
    pub raw_output: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewCommentOrigin {
    Agent,
    Human,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewSeverity {
    Info,
    Low,
    Medium,
    High,
}

/// A comment is open until someone resolves it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewCommentStatus {
    Open,
    Resolved,
}

/// Who resolved a comment.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewResolver {
    User,
    Agent,
}

/// What a later review run said about a comment.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewReport {
    StillPresent,
    Fixed,
    Unknown,
}

/// A place in a file, as new-side lines. Both 0 for the whole file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewAnchor {
    pub path: String,
    pub line_start: u32,
    pub line_end: u32,
}

/// One later run's report on a comment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewCommentCheck {
    pub run_id: String,
    pub head_oid: String,
    pub report: ReviewReport,
    /// Where the comment is at `head_oid`, for `StillPresent`.
    pub anchor: Option<ReviewAnchor>,
    pub reason: String,
}

/// A finding, or a comment the user wrote.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReviewComment {
    pub id: String,
    pub review_id: String,
    /// Absent for a comment the user wrote.
    pub run_id: Option<String>,
    pub origin: ReviewCommentOrigin,
    pub commit_oid: String,
    pub path: String,
    /// New-side lines. Both 0 for a comment on the whole file.
    pub line_start: u32,
    pub line_end: u32,
    pub severity: ReviewSeverity,
    pub category: String,
    pub title: String,
    pub rationale: String,
    /// Shown as text. Nothing applies it.
    pub suggested_patch: Option<String>,
    pub confidence: Option<f32>,
    pub status: ReviewCommentStatus,
    /// Set only while the comment is resolved.
    pub resolved_by: Option<ReviewResolver>,
    /// When the user last reopened it. A review run that started before this must not resolve
    /// it.
    pub reopened_at_ms: Option<u64>,
    /// What later runs reported, oldest first. The fields above keep the original place.
    #[serde(default)]
    pub checks: Vec<ReviewCommentCheck>,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
}

impl ReviewComment {
    /// The newest place the comment is known to have been, and the commit those lines are
    /// of. A later report that could not place it does not take that away.
    pub fn latest_place(&self) -> (ReviewAnchor, &str) {
        self.checks
            .iter()
            .rev()
            .find_map(|c| Some((c.anchor.clone()?, c.head_oid.as_str())))
            .unwrap_or_else(|| {
                let original = ReviewAnchor {
                    path: self.path.clone(),
                    line_start: self.line_start,
                    line_end: self.line_end,
                };
                (original, self.commit_oid.as_str())
            })
    }

    /// Where the comment is in the diff at `head_oid`, or `None` if it is outdated there.
    pub fn anchor_at(&self, head_oid: &str) -> Option<ReviewAnchor> {
        let original = || ReviewAnchor {
            path: self.path.clone(),
            line_start: self.line_start,
            line_end: self.line_end,
        };
        let check = self.checks.iter().rev().find(|c| c.head_oid == head_oid);
        match check.map(|c| (c.report, c.anchor.clone())) {
            Some((ReviewReport::StillPresent, Some(anchor))) => Some(anchor),
            // Its collapsed card keeps the old place.
            Some((ReviewReport::Fixed, _)) if self.status == ReviewCommentStatus::Resolved => {
                Some(original())
            }
            // The lines it was made against are still the lines of this commit.
            _ => (self.commit_oid == head_oid).then(original),
        }
    }
}

/// What the user can change on a comment they wrote. `None` leaves a field alone.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReviewCommentPatch {
    pub title: Option<String>,
    pub rationale: Option<String>,
    pub severity: Option<ReviewSeverity>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewMessageRole {
    User,
    Agent,
    System,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewMessageKind {
    Context,
    Text,
    Pasted,
    Pointer,
    StandingInstruction,
    Answer,
    ProposalNotice,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewMessageState {
    Sent,
    /// Waiting for the running turn to end (decision D10).
    Queued,
    Delivered,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewPointer {
    pub comment_id: Option<String>,
    pub path: Option<String>,
    pub line_start: Option<u32>,
    pub line_end: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewMessage {
    pub id: String,
    pub review_id: String,
    pub role: ReviewMessageRole,
    pub kind: ReviewMessageKind,
    pub text: String,
    pub pointer: Option<ReviewPointer>,
    pub state: ReviewMessageState,
    pub run_id: Option<String>,
    pub created_at_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewProposalKind {
    Revise,
    Withdraw,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewProposalState {
    Pending,
    Accepted,
    Rejected,
}

/// An agent's suggestion about its own comments. The user accepts or rejects it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReviewProposal {
    pub id: String,
    pub review_id: String,
    pub run_id: String,
    pub kind: ReviewProposalKind,
    pub target_comment_id: Option<String>,
    pub new_title: Option<String>,
    pub new_rationale: Option<String>,
    pub new_severity: Option<ReviewSeverity>,
    pub state: ReviewProposalState,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewInstruction {
    pub id: String,
    pub review_id: String,
    pub text: String,
    pub created_at_ms: u64,
}

/// One line of `conversation.jsonl`. The file is append-only: a change to a message or a
/// proposal is a later entry, folded in when the file is read.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "entry", rename_all = "snake_case")]
pub enum ConversationEntry {
    Message(ReviewMessage),
    Proposal(Box<ReviewProposal>),
    MessageDelivered { message_id: String },
    ProposalResolved { proposal_id: String, accepted: bool },
}

/// The conversation after folding its entries.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReviewConversation {
    pub messages: Vec<ReviewMessage>,
    pub proposals: Vec<ReviewProposal>,
    /// Last lines that could not be read, such as one cut short by a crash.
    pub dropped_lines: u32,
}

/// A file the user has looked at, and the hash of its changes at that time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewViewedFile {
    pub path: String,
    pub diff_hash: String,
}

/// What `read_review` returns.
#[derive(Clone, Debug, PartialEq)]
pub struct ReviewDetail {
    pub review: Review,
    pub runs: Vec<ReviewRun>,
    pub comments: Vec<ReviewComment>,
    pub conversation: ReviewConversation,
    pub instructions: Vec<ReviewInstruction>,
    pub viewed: Vec<ReviewViewedFile>,
    pub phase: ReviewPhase,
}

impl ReviewDetail {
    /// The commit whose diff is shown: that of the latest successful review, or of the first
    /// snapshot before there is one. `review.head_oid` moves as soon as a run starts, and
    /// stays there if it fails, so it says less than this.
    pub fn reviewed_head(&self) -> &str {
        match latest_review(&self.runs) {
            Some(run) => &run.head_oid,
            None => self
                .review
                .snapshots
                .first()
                .map_or(&self.review.head_oid, |s| &s.head_oid),
        }
    }
}

/// A row of the reviews list, read from one small file per review.
#[derive(Clone, Debug, PartialEq)]
pub struct ReviewSummary {
    pub id: String,
    pub branch: String,
    /// `Local` for a review that cannot be opened.
    pub branch_kind: ReviewBranchKind,
    pub base_ref: String,
    pub state: ReviewState,
    pub last_reviewed_at_ms: Option<u64>,
    pub updated_at_ms: u64,
    pub agent_adapter: String,
    pub size_bytes: u64,
    pub open_comments: u32,
    pub resolved_comments: u32,
    /// Set when the review cannot be opened, and why.
    pub problem: Option<ReviewProblem>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReviewProblem {
    /// Made by a newer GitCraft. Left untouched.
    NewerVersion { found: u32 },
    /// A file could not be read. It was renamed aside and nothing was deleted.
    Damaged { reason: String },
}

/// Works out the phase from the records (section 4). Never stored.
pub fn derive_phase(
    review: &Review,
    runs: &[ReviewRun],
    _comments: &[ReviewComment],
    current_head: Option<&str>,
) -> ReviewPhase {
    if runs.iter().any(|run| run.state.is_active()) {
        return ReviewPhase::Reviewing;
    }
    // A success at an earlier head, or against an earlier base, does not make the current
    // one reviewed. `record_run` moves the review's head, base, and merge base to the newest
    // review run, so a later run that failed or was cancelled leaves it needing a review.
    let reviewed = runs.iter().any(|run| {
        run.kind == ReviewRunKind::Review
            && run.state == ReviewRunOutcome::Succeeded
            && run.head_oid == review.head_oid
            && run.base_oid == review.base_oid
            && run.merge_base_oid == review.merge_base_oid
    });
    let head_moved = current_head.is_some_and(|head| head != review.head_oid);
    if !reviewed || head_moved {
        return ReviewPhase::NeedsReview;
    }
    match review.current_decision(runs).map(|f| f.decision) {
        Some(ReviewDecision::Approve) => ReviewPhase::Ready,
        Some(ReviewDecision::RequestChanges) => ReviewPhase::ChangesRequested,
        Some(ReviewDecision::Comment) | None => ReviewPhase::ToTriage,
    }
}

#[cfg(test)]
mod phase_tests {
    use super::*;

    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const MB: &str = "cccccccccccccccccccccccccccccccccccccccc";
    const MB2: &str = "dddddddddddddddddddddddddddddddddddddddd";

    fn review(head: &str, merge_base: &str) -> Review {
        Review {
            schema_version: SCHEMA_VERSION,
            id: "r".repeat(32),
            repo_path_hint: String::new(),
            branch: "b".into(),
            branch_kind: ReviewBranchKind::Local,
            base_ref: "refs/heads/main".into(),
            base_oid: MB.into(),
            merge_base_oid: merge_base.into(),
            head_oid: head.into(),
            created_at_ms: 0,
            updated_at_ms: 0,
            last_reviewed_at_ms: None,
            state: ReviewState::Active,
            finished: vec![],
            settings: ReviewSettings {
                agent: ReviewAgent {
                    adapter: "claude_code".into(),
                    profile_id: None,
                    model: None,
                    effort: None,
                    depth: ReviewDepth::Standard,
                },
                focus: ReviewFocusToggles::default(),
                context_text: String::new(),
            },
            intent: None,
            snapshots: vec![],
            size_bytes: 0,
            open_comments: 0,
            resolved_comments: 0,
        }
    }

    fn run(state: ReviewRunOutcome, head: &str, merge_base: &str) -> ReviewRun {
        ReviewRun {
            id: "x".into(),
            review_id: "r".into(),
            kind: ReviewRunKind::Review,
            supervisor_run_id: None,
            head_oid: head.into(),
            base_oid: MB.into(),
            merge_base_oid: merge_base.into(),
            state,
            started_at_ms: None,
            finished_at_ms: None,
            model_used: None,
            input_tokens: None,
            output_tokens: None,
            error: None,
            dropped_items: 0,
            summary: None,
            suggested_verdict: None,
            counts: None,
            owner: None,
            raw_output: None,
        }
    }

    #[test]
    fn a_success_at_an_earlier_head_does_not_make_a_later_failed_run_reviewed() {
        // Reviewed at A, then a run at B that failed. The review's head moved to B when that
        // run was recorded, so B has never been reviewed.
        let review = review(B, MB);
        let runs = [
            run(ReviewRunOutcome::Succeeded, A, MB),
            run(ReviewRunOutcome::Failed, B, MB),
        ];
        assert_eq!(
            derive_phase(&review, &runs, &[], None),
            ReviewPhase::NeedsReview
        );
        let cancelled = [
            run(ReviewRunOutcome::Succeeded, A, MB),
            run(ReviewRunOutcome::Cancelled, B, MB),
        ];
        assert_eq!(
            derive_phase(&review, &cancelled, &[], None),
            ReviewPhase::NeedsReview
        );
    }

    #[test]
    fn a_success_against_an_earlier_merge_base_does_not_count_for_the_current_diff() {
        let review = review(A, MB2);
        let runs = [run(ReviewRunOutcome::Succeeded, A, MB)];
        assert_eq!(
            derive_phase(&review, &runs, &[], None),
            ReviewPhase::NeedsReview
        );
    }

    #[test]
    fn a_success_at_the_current_head_and_diff_is_reviewed() {
        let review = review(B, MB);
        let runs = [
            run(ReviewRunOutcome::Failed, A, MB),
            run(ReviewRunOutcome::Succeeded, B, MB),
        ];
        assert_eq!(
            derive_phase(&review, &runs, &[], None),
            ReviewPhase::ToTriage
        );
    }
}
