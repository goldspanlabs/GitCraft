//! The functions the app calls. They have the shapes the interface file (`gitcraft_core.udl`)
//! needs: owned arguments and the app's error type. The logic is in the modules they call.

use crate::GitCraftError;

use super::{
    discovery::DiscoveryEnv,
    models, probe,
    tasks::commit_message::{self, CommitMessageDraft, CommitMessageInput, CommitMessagePreset},
    AgentAdapter, AgentListedModel, AgentModelSetting, AgentModelTier, AgentProbe, EnvVar,
    RunRequest,
};

/// Looks for the agent on this machine and asks whether it can be used. See
/// [`probe::probe_agent`]. `secret_names` are the names of secrets saved for the selected
/// profile. Their values are not needed and not given.
pub fn probe_agent(
    adapter: AgentAdapter,
    custom_path: Option<String>,
    profile_env: Vec<EnvVar>,
    secret_names: Vec<String>,
) -> AgentProbe {
    probe::probe_agent(
        adapter,
        custom_path.as_deref(),
        &profile_env,
        &secret_names,
        &DiscoveryEnv::from_process(),
    )
}

/// Stops any agent check (a version or sign-in command) that is running. The app calls this when
/// it quits, so a check does not outlive it. The checks that were stopped report a problem.
pub fn stop_agent_probes() {
    super::quick::stop_active_commands();
}

/// The name shown to the user.
pub fn agent_display_name(adapter: AgentAdapter) -> String {
    adapter.display_name().to_owned()
}

/// The name of the program to look for.
pub fn agent_binary_name(adapter: AgentAdapter) -> String {
    adapter.binary_name().to_owned()
}

/// The command a user runs in a terminal to sign in. GitCraft does not run it.
pub fn agent_sign_in_command(adapter: AgentAdapter) -> String {
    match adapter {
        AgentAdapter::ClaudeCode => "claude auth login",
        AgentAdapter::Codex => "codex login",
    }
    .to_owned()
}

/// How to install the agent, for when it is not found.
pub fn agent_install_hint(adapter: AgentAdapter) -> String {
    match adapter {
        AgentAdapter::ClaudeCode => "brew install --cask claude-code",
        AgentAdapter::Codex => "brew install --cask codex",
    }
    .to_owned()
}

/// The model families offered for an agent, whether or not they can be offered now.
pub fn agent_model_families(adapter: AgentAdapter) -> Vec<String> {
    models::model_families(adapter).map(str::to_owned).to_vec()
}

/// The families that can be offered, given what a probe listed.
pub fn agent_offered_families(
    adapter: AgentAdapter,
    available: Vec<AgentListedModel>,
) -> Vec<String> {
    models::offered_families(adapter, &available)
}

/// The tiers that can be offered, given what a probe listed.
pub fn agent_offered_tiers(
    adapter: AgentAdapter,
    available: Vec<AgentListedModel>,
) -> Vec<AgentModelTier> {
    models::offered_tiers(adapter, &available)
}

/// The model and effort a saved choice runs. See [`models::resolve_model`].
pub fn resolve_agent_model(
    adapter: AgentAdapter,
    tier: Option<AgentModelTier>,
    model: Option<String>,
    effort: Option<String>,
    available: Vec<AgentListedModel>,
) -> AgentModelSetting {
    models::resolve_model(
        adapter,
        tier,
        model.as_deref(),
        effort.as_deref(),
        &available,
    )
}

/// Effort levels worth offering. A level the model does not support is refused by the agent.
pub fn agent_effort_levels(adapter: AgentAdapter) -> Vec<String> {
    let levels: &[&str] = match adapter {
        AgentAdapter::ClaudeCode => &["low", "medium", "high", "xhigh", "max"],
        AgentAdapter::Codex => &["low", "medium", "high", "xhigh", "max"],
    };
    levels.iter().map(|level| (*level).to_owned()).collect()
}

/// The built-in prompts for a commit message.
pub fn commit_message_presets() -> Vec<CommitMessagePreset> {
    commit_message::presets()
}

/// A run request that asks the agent for a commit message. `instruction` is a preset's text or
/// the user's own prompt.
#[allow(clippy::too_many_arguments)]
pub fn build_commit_message_request(
    adapter: AgentAdapter,
    binary_path: Option<String>,
    input: CommitMessageInput,
    instruction: String,
    model: Option<String>,
    effort: Option<String>,
    profile_env: Vec<EnvVar>,
    secret_env: Vec<EnvVar>,
    timeout_secs: u32,
) -> RunRequest {
    commit_message::build_commit_message_request(
        adapter,
        binary_path,
        &input,
        &instruction,
        model,
        effort,
        profile_env,
        secret_env,
        timeout_secs,
    )
}

/// Reads an agent's answer into a summary and a description.
pub fn parse_commit_message_result(
    result_text: String,
) -> Result<CommitMessageDraft, GitCraftError> {
    commit_message::parse_commit_message_result(&result_text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_agent_has_names_and_commands_for_the_app() {
        for adapter in AgentAdapter::ALL {
            assert!(!agent_display_name(adapter).is_empty());
            assert!(!agent_binary_name(adapter).is_empty());
            assert!(!agent_sign_in_command(adapter).is_empty());
            assert!(agent_install_hint(adapter).starts_with("brew install"));
            assert!(!agent_effort_levels(adapter).is_empty());
        }
        assert_eq!(agent_binary_name(AgentAdapter::ClaudeCode), "claude");
        assert_eq!(agent_sign_in_command(AgentAdapter::Codex), "codex login");
        assert_eq!(
            agent_model_families(AgentAdapter::ClaudeCode),
            ["haiku", "sonnet", "opus"]
        );
        assert_eq!(
            agent_model_families(AgentAdapter::Codex),
            ["luna", "sol", "astra"]
        );
    }

    #[test]
    fn every_offered_model_and_effort_passes_request_validation() {
        for adapter in AgentAdapter::ALL {
            for value in agent_model_families(adapter)
                .into_iter()
                .chain(agent_effort_levels(adapter))
            {
                assert!(
                    crate::agents::is_valid_model_or_effort(&value),
                    "{value} is offered but would be refused"
                );
            }
        }
    }

    #[test]
    fn the_request_and_the_answer_go_through_the_app_shaped_functions() {
        let input = CommitMessageInput {
            patch: "diff --git a/a b/a\n+1\n".into(),
            files_changed: 1,
            insertions: 1,
            deletions: 0,
            truncated: false,
            excluded_paths: vec![],
            branch: "main".into(),
            recent_subjects: vec![],
            guidance: None,
        };
        let preset = commit_message_presets().remove(0);
        let request = build_commit_message_request(
            AgentAdapter::Codex,
            Some("/usr/bin/codex".into()),
            input,
            preset.instruction,
            None,
            Some("low".into()),
            vec![],
            vec![],
            60,
        );
        assert!(request.stdin_text.contains("STAGED PATCH"));
        assert_eq!(request.effort.as_deref(), Some("low"));

        let draft = parse_commit_message_result(
            "{\"summary\":\"Add a thing\",\"description\":\"\"}".into(),
        )
        .unwrap();
        assert_eq!(draft.summary, "Add a thing");
        assert!(parse_commit_message_result(String::new()).is_err());
    }

    #[test]
    fn probing_an_agent_that_is_not_installed_reports_nothing_found() {
        // A name no machine has, through a custom path that does not exist.
        let probe = probe_agent(
            AgentAdapter::Codex,
            Some("/definitely/not/here/codex".into()),
            vec![],
            vec![],
        );
        assert_eq!(probe.binary_path, None);
        assert!(probe
            .problem
            .unwrap()
            .contains("/definitely/not/here/codex"));
    }
}
