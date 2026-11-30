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
pub enum BranchKind {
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
pub struct FocusToggles {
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
pub enum IntentSource {
    User,
    Inferred,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Intent {
    pub text: String,
    pub source: IntentSource,
}

/// The settings a user can change after a review exists. The branch and base are not here
/// on purpose (decision D16): they are fixed when the review is created.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewSettings {
    pub agent: ReviewAgent,
    pub focus: FocusToggles,
    /// The Context field, the first message of the conversation.
    pub context_text: String,
}

/// Everything needed to create a review.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewReview {
    pub branch: String,
    pub branch_kind: BranchKind,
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
    pub branch_kind: BranchKind,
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
    /// Set by the user, and only meaningful while no comment is accepted.
    pub marked_ready: bool,
    pub settings: ReviewSettings,
    pub intent: Option<Intent>,
    /// Heads that have a stored snapshot.
    pub snapshot_heads: Vec<String>,
    pub size_bytes: u64,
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
pub enum RunKind {
    Review,
    FollowUp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunOutcome {
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
    TimedOut,
    /// The run changed the worktree or the repository, so nothing from it was kept.
    Tampered,
}

impl RunOutcome {
    pub fn is_active(self) -> bool {
        matches!(self, RunOutcome::Queued | RunOutcome::Running)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReviewRun {
    pub id: String,
    pub review_id: String,
    pub kind: RunKind,
    /// The id in the supervisor's table, while it is still known.
    pub supervisor_run_id: Option<String>,
    pub head_oid: String,
    pub base_oid: String,
    pub merge_base_oid: String,
    pub state: RunOutcome,
    pub started_at_ms: Option<u64>,
    pub finished_at_ms: Option<u64>,
    pub model_used: Option<String>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub error: Option<String>,
    pub dropped_items: u32,
    pub summary: Option<String>,
    pub suggested_verdict: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommentOrigin {
    Agent,
    Human,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Info,
    Low,
    Medium,
    High,
}

/// Phase 2 uses these three. Phase 5 adds posted, resolved, fixed and stale.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommentStatus {
    Suggested,
    Accepted,
    Dismissed,
}

/// A finding, or a comment the user wrote.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Comment {
    pub id: String,
    pub review_id: String,
    /// Absent for a comment the user wrote.
    pub run_id: Option<String>,
    pub origin: CommentOrigin,
    pub commit_oid: String,
    pub path: String,
    /// New-side lines. Both 0 for a comment on the whole file.
    pub line_start: u32,
    pub line_end: u32,
    pub severity: Severity,
    pub category: String,
    pub title: String,
    pub rationale: String,
    /// Shown as text. Nothing applies it.
    pub suggested_patch: Option<String>,
    pub confidence: Option<f32>,
    pub status: CommentStatus,
    /// The user's wording, kept next to the agent's original.
    pub edited_body: Option<String>,
    /// Sent back to the agent as steering.
    pub dismissal_reason: Option<String>,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
}

/// What the user can change on a comment. `None` leaves a field alone.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CommentPatch {
    pub title: Option<String>,
    pub rationale: Option<String>,
    pub severity: Option<Severity>,
    /// `Some(None)` clears the edited wording.
    pub edited_body: Option<Option<String>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
    User,
    Agent,
    System,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageKind {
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
pub enum MessageState {
    Sent,
    /// Waiting for the running turn to end (decision D10).
    Queued,
    Delivered,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pointer {
    pub comment_id: Option<String>,
    pub path: Option<String>,
    pub line_start: Option<u32>,
    pub line_end: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub id: String,
    pub review_id: String,
    pub role: MessageRole,
    pub kind: MessageKind,
    pub text: String,
    pub pointer: Option<Pointer>,
    pub state: MessageState,
    pub run_id: Option<String>,
    pub created_at_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalKind {
    Revise,
    Add,
    Withdraw,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalState {
    Pending,
    Accepted,
    Rejected,
}

/// An agent's suggestion about its own comments. The user accepts or rejects it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Proposal {
    pub id: String,
    pub review_id: String,
    pub run_id: String,
    pub kind: ProposalKind,
    pub target_comment_id: Option<String>,
    pub new_title: Option<String>,
    pub new_rationale: Option<String>,
    pub new_severity: Option<Severity>,
    pub new_comment: Option<Comment>,
    pub state: ProposalState,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StandingInstruction {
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
    Message(Message),
    Proposal(Box<Proposal>),
    MessageDelivered { message_id: String },
    ProposalResolved { proposal_id: String, accepted: bool },
}

/// The conversation after folding its entries.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Conversation {
    pub messages: Vec<Message>,
    pub proposals: Vec<Proposal>,
    /// Last lines that could not be read, such as one cut short by a crash.
    pub dropped_lines: u32,
}

/// What `read_review` returns.
#[derive(Clone, Debug, PartialEq)]
pub struct ReviewDetail {
    pub review: Review,
    pub runs: Vec<ReviewRun>,
    pub comments: Vec<Comment>,
    pub conversation: Conversation,
    pub instructions: Vec<StandingInstruction>,
    pub phase: ReviewPhase,
}

/// A row of the reviews list, read from one small file per review.
#[derive(Clone, Debug, PartialEq)]
pub struct ReviewSummary {
    pub id: String,
    pub branch: String,
    pub base_ref: String,
    pub state: ReviewState,
    pub last_reviewed_at_ms: Option<u64>,
    pub updated_at_ms: u64,
    pub agent_adapter: String,
    pub size_bytes: u64,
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
    comments: &[Comment],
    current_head: Option<&str>,
) -> ReviewPhase {
    if runs.iter().any(|run| run.state.is_active()) {
        return ReviewPhase::Reviewing;
    }
    let reviewed = runs
        .iter()
        .any(|run| run.kind == RunKind::Review && run.state == RunOutcome::Succeeded);
    let head_moved = current_head.is_some_and(|head| head != review.head_oid);
    if !reviewed || head_moved {
        return ReviewPhase::NeedsReview;
    }
    if comments
        .iter()
        .any(|comment| comment.status == CommentStatus::Suggested)
    {
        return ReviewPhase::ToTriage;
    }
    if comments
        .iter()
        .any(|comment| comment.status == CommentStatus::Accepted)
    {
        return ReviewPhase::ChangesRequested;
    }
    if review.marked_ready {
        ReviewPhase::Ready
    } else {
        ReviewPhase::ToTriage
    }
}
