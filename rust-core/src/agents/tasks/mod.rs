//! What agents are asked to do. Each task says what it gives the agent, how it asks, and how
//! the answer is read. Phase 1 has one task, writing a commit message.

pub mod commit_message;

use super::AgentTaskKind;

/// The JSON Schema the agent's answer must follow, for agents that can enforce one.
pub fn output_schema(task: AgentTaskKind) -> &'static str {
    match task {
        AgentTaskKind::CommitMessage => commit_message::OUTPUT_SCHEMA,
    }
}
