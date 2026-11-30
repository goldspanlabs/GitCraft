//! Asking an agent to review a branch, and to answer a further turn of the conversation. The
//! prompts come from `review::prompt`, and `review::parse` reads the answers.

use crate::{
    agents::{
        adapters::{AdapterRegistry, BuiltinAdapters},
        AgentAdapter, AgentTaskKind, EnvVar, RunRequest,
    },
    review::{prompt::ReviewPrompt, ReviewDepth},
};

/// Who reviews, and how hard.
#[derive(Clone, Debug)]
pub struct ReviewRunOptions {
    pub adapter: AgentAdapter,
    pub binary_path: Option<String>,
    /// What the program printed for `--version`, from a probe.
    pub binary_version: Option<String>,
    pub depth: ReviewDepth,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub profile_env: Vec<EnvVar>,
    pub secret_env: Vec<EnvVar>,
}

/// How long a run may take before it is stopped.
pub fn timeout_secs(depth: ReviewDepth) -> u32 {
    match depth {
        ReviewDepth::Quick => 5 * 60,
        ReviewDepth::Standard => 10 * 60,
        ReviewDepth::Thorough => 20 * 60,
    }
}

/// A run request for a review of the code in `work_dir`, a review worktree. An error says why
/// this agent cannot review.
pub fn build_review_request(
    options: ReviewRunOptions,
    prompt: ReviewPrompt,
    work_dir: String,
) -> Result<RunRequest, String> {
    build(AgentTaskKind::Review, options, prompt, work_dir)
}

/// A run request for a further turn of a review's conversation.
pub fn build_follow_up_request(
    options: ReviewRunOptions,
    prompt: ReviewPrompt,
    work_dir: String,
) -> Result<RunRequest, String> {
    build(AgentTaskKind::ReviewFollowUp, options, prompt, work_dir)
}

fn build(
    task: AgentTaskKind,
    options: ReviewRunOptions,
    prompt: ReviewPrompt,
    work_dir: String,
) -> Result<RunRequest, String> {
    BuiltinAdapters
        .get(options.adapter)
        .ok_or_else(|| format!("{} cannot review.", options.adapter.display_name()))?
        .supports(task, options.binary_version.as_deref())?;
    Ok(RunRequest {
        adapter: options.adapter,
        task,
        binary_path: options.binary_path,
        model: options.model,
        effort: options.effort,
        prompt: prompt.instruction,
        stdin_text: prompt.stdin,
        profile_env: options.profile_env,
        secret_env: options.secret_env,
        timeout_secs: timeout_secs(options.depth),
        work_dir: Some(work_dir),
    })
}
