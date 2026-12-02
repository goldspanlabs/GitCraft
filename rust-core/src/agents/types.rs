//! Types shared by the agent layer. They mirror the UDL dictionaries planned in section 4 of
//! `docs/agent-phase1-spec.md`, which are added when the interface is exposed to Swift.

/// An agent program GitCraft knows how to run. Phase 1 has two built-in adapters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AgentAdapter {
    ClaudeCode,
    Codex,
}

impl AgentAdapter {
    pub const ALL: [AgentAdapter; 2] = [AgentAdapter::ClaudeCode, AgentAdapter::Codex];

    /// The name of the executable to look for.
    pub fn binary_name(self) -> &'static str {
        match self {
            AgentAdapter::ClaudeCode => "claude",
            AgentAdapter::Codex => "codex",
        }
    }

    /// The name shown to the user.
    pub fn display_name(self) -> &'static str {
        match self {
            AgentAdapter::ClaudeCode => "Claude Code",
            AgentAdapter::Codex => "Codex",
        }
    }
}

/// What a run is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AgentTaskKind {
    CommitMessage,
    /// A review of a branch, reading the files in `RunRequest::work_dir`.
    Review,
    /// A further turn of a review's conversation.
    ReviewFollowUp,
}

impl AgentTaskKind {
    /// Whether the agent reads files for this task, in a folder the caller prepared.
    pub fn is_review(self) -> bool {
        matches!(self, AgentTaskKind::Review | AgentTaskKind::ReviewFollowUp)
    }
}

/// How an agent's program was located.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentFoundVia {
    CustomPath,
    KnownLocation,
    Path,
    LoginShell,
}

/// Whether an agent can be used without further sign-in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentAuthState {
    /// The agent's status command says it is signed in.
    Ready,
    SignedOut,
    /// A key or custom endpoint is configured, so there is no login to check.
    ConfiguredByProfile,
    /// There is no usable status command. Testing the agent decides.
    CannotTell,
}

/// The result of looking for an agent and asking it whether it is signed in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentProbe {
    pub adapter: AgentAdapter,
    pub binary_path: Option<String>,
    pub found_via: Option<AgentFoundVia>,
    pub version: Option<String>,
    /// `None` when the program was not found.
    pub auth: Option<AgentAuthState>,
    /// For example "claude.ai" or "api_key", as the agent reports it.
    pub auth_detail: Option<String>,
    /// A message the Agents pane can show.
    pub problem: Option<String>,
    /// The newest model of each family a Codex program listed. Empty for Claude Code, and when
    /// the list could not be read.
    pub models: Vec<super::AgentListedModel>,
}

/// One environment variable passed to an agent.
#[derive(Clone, PartialEq, Eq)]
pub struct EnvVar {
    pub name: String,
    pub value: String,
}

// A derived `Debug` would print values, and some of them are secrets.
impl std::fmt::Debug for EnvVar {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EnvVar")
            .field("name", &self.name)
            .field("value", &"***")
            .finish()
    }
}

/// Everything needed to run an agent once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunRequest {
    pub adapter: AgentAdapter,
    pub task: AgentTaskKind,
    /// The program to run, from a probe. Must be an absolute path.
    pub binary_path: Option<String>,
    /// `None` leaves the choice to the agent's own configuration.
    pub model: Option<String>,
    /// `None` leaves the choice to the agent's own configuration.
    pub effort: Option<String>,
    /// The instruction.
    pub prompt: String,
    /// The data the instruction is about, passed on standard input.
    pub stdin_text: String,
    /// Non-secret variables from the selected profile.
    pub profile_env: Vec<EnvVar>,
    /// Secret variables, for this run only. Never stored.
    pub secret_env: Vec<EnvVar>,
    pub timeout_secs: u32,
    /// A folder the caller prepared for the agent to run in, such as a review worktree. It is
    /// never written to or removed by the runner. `None` runs in a new, empty folder. A review
    /// needs one, and no other task may name one.
    pub work_dir: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunState {
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
    TimedOut,
}

impl RunState {
    /// Whether the run has ended and will change no more.
    pub fn is_finished(self) -> bool {
        !matches!(self, RunState::Queued | RunState::Running)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunEventKind {
    State,
    Activity,
    Output,
    Usage,
    Warning,
}

/// One entry in a run's event log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunEvent {
    /// 1, 2, 3, ... within a run.
    pub seq: u64,
    pub kind: RunEventKind,
    /// A short human-readable line, with secrets removed.
    pub text: String,
}

/// A run as it stands now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunSnapshot {
    pub run_id: String,
    pub adapter: AgentAdapter,
    pub task: AgentTaskKind,
    pub state: RunState,
    pub queue_position: Option<u32>,
    pub started_at_ms: Option<u64>,
    pub finished_at_ms: Option<u64>,
    /// The model that ran, if the agent says.
    pub model_used: Option<String>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    /// The adapter's extracted final result.
    pub result_text: Option<String>,
    /// A message for the user, with secrets removed.
    pub error: Option<String>,
    /// The last part of the agent's error output, with secrets removed.
    pub stderr_tail: Option<String>,
}
