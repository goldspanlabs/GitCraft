//! Running the user's agent CLIs (Claude Code, Codex) for tasks such as commit messages.
//!
//! This layer knows nothing about repositories: it takes a [`RunRequest`] and runs an agent.
//! See `docs/agent-phase1-spec.md` for the design and the milestone plan. Milestone 1 (this
//! module so far) holds the shared types, how a child process's environment is built, and
//! request validation. Discovery, the supervisor, and the adapters follow in later milestones.

// The pieces here are used by the next milestones (discovery, supervisor, adapters). Remove
// this once the supervisor calls them.
#![allow(dead_code, unused_imports)]

mod env;
mod error;
mod types;
mod validation;

pub use env::{
    build_child_env, is_credential_name, is_valid_env_name, validate_env_var, ChildEnv, Redactor,
};
pub use error::AgentError;
pub use types::{
    AgentAdapter, AgentAuthState, AgentFoundVia, AgentProbe, AgentTaskKind, EnvVar, RunEvent,
    RunEventKind, RunRequest, RunSnapshot, RunState,
};
pub use validation::{
    is_valid_model_or_effort, validate_run_request, MAX_PROMPT_BYTES, MAX_STDIN_BYTES,
    MAX_TIMEOUT_SECS,
};
