//! Running the user's agent CLIs (Claude Code, Codex) for tasks such as commit messages.
//!
//! This layer knows nothing about repositories: it takes a [`RunRequest`] and runs an agent.
//! See `docs/agent-phase1-spec.md` for the design and the milestone plan. Milestone 1 (this
//! module so far) holds the shared types, how a child process's environment is built, and
//! request validation. Milestone 2 adds finding an agent's program, its version, and its
//! sign-in status. The supervisor and the adapters follow in later milestones.

// The pieces here are used by the next milestones (discovery, supervisor, adapters). Remove
// this once the supervisor calls them.
#![allow(dead_code, unused_imports)]

mod discovery;
mod env;
mod error;
mod probe;
mod quick;
mod status;
mod types;
mod validation;

pub use discovery::{
    find_binary, is_executable_file, known_locations, read_version, DiscoveryEnv, FindOutcome,
    Found,
};
pub use env::{
    build_child_env, is_credential_name, is_valid_env_name, validate_env_var, ChildEnv, Redactor,
};
pub use error::AgentError;
pub use probe::probe_agent;
pub use quick::{run_quick, QuickError, QuickOutput};
pub use status::{
    configured_markers, parse_claude_status, parse_codex_status, parse_status, profile_markers,
    status_args, StatusReading,
};
pub use types::{
    AgentAdapter, AgentAuthState, AgentFoundVia, AgentProbe, AgentTaskKind, EnvVar, RunEvent,
    RunEventKind, RunRequest, RunSnapshot, RunState,
};
pub use validation::{
    is_valid_model_or_effort, validate_run_request, MAX_PROMPT_BYTES, MAX_STDIN_BYTES,
    MAX_TIMEOUT_SECS,
};
