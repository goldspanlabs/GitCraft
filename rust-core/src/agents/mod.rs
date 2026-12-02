//! Running the user's agent CLIs (Claude Code, Codex) for tasks such as commit messages
//! and branch reviews.
//!
//! This layer knows nothing about repositories: it takes a [`RunRequest`] and runs an agent.
//! See `docs/agent-phase1-spec.md` for the design. The app-facing FFI adapters live in
//! [`interface`]; provider adapters live in [`adapters`]; task prompt/parser helpers live in
//! [`tasks`].

pub mod adapters;
mod discovery;
mod env;
mod error;
pub mod interface;
mod models;
mod probe;
mod quick;
mod runner;
mod status;
mod supervisor;
#[cfg(test)]
mod supervisor_tests;
pub mod tasks;
mod types;
mod validation;

pub use discovery::is_executable_file;
pub use env::{build_child_env, validate_env_var, ChildEnv, Redactor};
pub use error::AgentError;
pub use models::{AgentListedModel, AgentModelSetting, AgentModelTier};
#[cfg(test)]
pub use runner::{EnvSource, SupervisorLimits};
pub use supervisor::AgentSupervisor;
pub use types::{
    AgentAdapter, AgentAuthState, AgentFoundVia, AgentProbe, AgentTaskKind, EnvVar, RunEvent,
    RunEventKind, RunRequest, RunSnapshot, RunState,
};
#[cfg(test)]
pub use validation::is_valid_model_or_effort;
pub use validation::validate_run_request;
