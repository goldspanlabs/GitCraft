use crate::GitCraftError;

/// Why a request to run an agent was refused before anything started.
///
/// Messages name the field or variable at fault and never include a value, so they are safe to
/// show and log even when the value was a secret.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AgentError {
    #[error("The environment variable name \"{0}\" is not valid.")]
    InvalidEnvName(String),
    #[error("The environment variable {0} cannot be passed to an agent.")]
    EnvVarNotAllowed(String),
    #[error("The value of the environment variable {0} is not valid.")]
    InvalidEnvValue(String),
    #[error(
        "The {0} is not valid. Use letters, digits and . _ : [ ] / - only, up to 100 characters."
    )]
    InvalidOption(&'static str),
    #[error("The agent program cannot be used: {0}")]
    BinaryNotUsable(String),
    #[error("The {field} is too large (the limit is {max} bytes).")]
    InputTooLarge { field: &'static str, max: usize },
    #[error("The prompt is empty.")]
    EmptyPrompt,
    #[error("The timeout must be between 1 and {max} seconds.")]
    InvalidTimeout { max: u32 },
    #[error("A review, and only a review, takes a folder to read: an existing one, given as an absolute path.")]
    InvalidWorkDir,
    #[error("GitCraft is closing, so no new agent run can start.")]
    ShuttingDown,
}

impl From<AgentError> for GitCraftError {
    fn from(err: AgentError) -> Self {
        GitCraftError::message(err.to_string())
    }
}
