//! What differs between agents: how to start one for a task and how to read what it prints.
//!
//! The supervisor and runner know nothing about any particular agent. They ask an [`Adapter`]
//! for the command to run and give it the output to read. Adapters for Claude Code and Codex
//! are added in milestone 4. Until then the registry has none, and the tests use fakes.

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    sync::Arc,
};

use super::{AgentAdapter, RunRequest};

/// A command to run, and what to give it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandSpec {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    /// Written to the command's standard input.
    pub stdin: Vec<u8>,
    /// Files to put in the working folder before starting, as (plain file name, contents).
    /// For example a schema the agent should follow, or a file it should write its answer to.
    pub files: Vec<(String, Vec<u8>)>,
}

/// Something worth telling the user, found on one line of the agent's output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LineEvent {
    /// What the agent is doing now, for example "Reading auth.swift".
    Activity(String),
    Usage {
        input_tokens: Option<u64>,
        output_tokens: Option<u64>,
    },
    /// The model that is answering, when the agent says so.
    Model(String),
}

/// What a successful run produced.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Finished {
    /// The answer, for the task to read.
    pub result_text: String,
    pub model_used: Option<String>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
}

/// One agent's way of being started and read.
pub trait Adapter: Send + Sync {
    /// The command for `request`. `work_dir` is a new, empty folder the command runs in.
    fn build_command(&self, request: &RunRequest, work_dir: &Path) -> Result<CommandSpec, String>;

    /// Reads one line of standard output as it arrives. The default finds nothing.
    fn parse_line(&self, _line: &str) -> Vec<LineEvent> {
        Vec::new()
    }

    /// Reads the whole run once the command has ended. `exit_code` is `None` if it was ended
    /// by a signal. An error is a message for the user, and may come from output that explains
    /// why the agent failed even when it exited with an error code.
    fn finish(
        &self,
        exit_code: Option<i32>,
        stdout: &str,
        work_dir: &Path,
    ) -> Result<Finished, String>;
}

/// Where the supervisor finds the adapter for an agent.
pub trait AdapterRegistry: Send + Sync {
    fn get(&self, adapter: AgentAdapter) -> Option<Arc<dyn Adapter>>;
}

/// The adapters built into GitCraft. None are added yet.
pub struct BuiltinAdapters;

impl AdapterRegistry for BuiltinAdapters {
    fn get(&self, _adapter: AgentAdapter) -> Option<Arc<dyn Adapter>> {
        None
    }
}
