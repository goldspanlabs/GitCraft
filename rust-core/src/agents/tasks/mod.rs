//! What agents are asked to do. Each task says what it gives the agent, how it asks, and how
//! the answer is read.

pub mod commit_message;
pub mod review;

use super::AgentTaskKind;

/// The JSON Schema the agent's answer must follow, for agents that can enforce one.
pub fn output_schema(task: AgentTaskKind) -> &'static str {
    match task {
        AgentTaskKind::CommitMessage => commit_message::OUTPUT_SCHEMA,
        AgentTaskKind::Review => crate::review::prompt::REVIEW_SCHEMA,
        AgentTaskKind::ReviewFollowUp => crate::review::prompt::FOLLOW_UP_SCHEMA,
    }
}
