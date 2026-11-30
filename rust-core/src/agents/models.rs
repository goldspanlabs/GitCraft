//! Which models GitCraft offers, and what a saved choice runs.
//!
//! Only a few common model families are offered. Claude Code resolves its family names itself.
//! Codex model names carry a version, so its list is asked for and the newest of each family
//! is used.

use std::{path::Path, time::Duration};

use super::{quick::run_quick_until, AgentAdapter, ChildEnv};

/// A simple setting that stands for a model and an effort.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentModelTier {
    Efficiency,
    Balance,
    Intelligence,
}

impl AgentModelTier {
    const ALL: [AgentModelTier; 3] = [Self::Efficiency, Self::Balance, Self::Intelligence];

    /// The place of the tier's family in [`model_families`].
    fn rank(self) -> usize {
        match self {
            Self::Efficiency => 0,
            Self::Balance => 1,
            Self::Intelligence => 2,
        }
    }

    fn effort(self) -> &'static str {
        match self {
            Self::Efficiency | Self::Balance => "medium",
            Self::Intelligence => "high",
        }
    }

    fn family(self, adapter: AgentAdapter) -> &'static str {
        model_families(adapter)[self.rank()]
    }
}

/// A family the agent's program listed, and the model to run for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentListedModel {
    pub family: String,
    pub model: String,
}

/// What a saved choice runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentModelSetting {
    /// `None` leaves the choice to the agent's own configuration.
    pub model: Option<String>,
    pub effort: Option<String>,
    /// The family that was asked for but not listed, so the agent's default model is used.
    pub unavailable: Option<String>,
}

/// The families offered for an agent, from the cheapest to the most capable.
pub fn model_families(adapter: AgentAdapter) -> [&'static str; 3] {
    match adapter {
        AgentAdapter::ClaudeCode => ["haiku", "sonnet", "opus"],
        AgentAdapter::Codex => ["luna", "sol", "astra"],
    }
}

/// The model to run for a family, or `None` when it isn't known.
fn model_of(adapter: AgentAdapter, family: &str, available: &[AgentListedModel]) -> Option<String> {
    match adapter {
        // Claude Code resolves its family names itself.
        AgentAdapter::ClaudeCode => Some(family.to_owned()),
        AgentAdapter::Codex => available
            .iter()
            .find(|listed| listed.family == family)
            .map(|listed| listed.model.clone()),
    }
}

/// The families that can be offered now.
pub fn offered_families(adapter: AgentAdapter, available: &[AgentListedModel]) -> Vec<String> {
    model_families(adapter)
        .into_iter()
        .filter(|family| model_of(adapter, family, available).is_some())
        .map(str::to_owned)
        .collect()
}

/// The tiers that can be offered now.
pub fn offered_tiers(adapter: AgentAdapter, available: &[AgentListedModel]) -> Vec<AgentModelTier> {
    AgentModelTier::ALL
        .into_iter()
        .filter(|tier| model_of(adapter, tier.family(adapter), available).is_some())
        .collect()
}

/// What to run for a saved choice. A tier decides both the model and the effort. Otherwise
/// `model` is a family name, any other model name, or `None`.
pub fn resolve_model(
    adapter: AgentAdapter,
    tier: Option<AgentModelTier>,
    model: Option<&str>,
    effort: Option<&str>,
    available: &[AgentListedModel],
) -> AgentModelSetting {
    let effort = tier.map(AgentModelTier::effort).or(effort);
    let family = tier
        .map(|tier| tier.family(adapter))
        .or_else(|| model.filter(|name| model_families(adapter).contains(name)));
    let (model, unavailable) = match family {
        Some(family) => {
            let found = model_of(adapter, family, available);
            let missing = found.is_none().then(|| family.to_owned());
            (found, missing)
        }
        None => (model.map(str::to_owned), None),
    };
    AgentModelSetting {
        model,
        effort: effort.map(str::to_owned),
        unavailable,
    }
}

/// What is sent to `codex app-server` to get its models. No prompt is part of it.
const LIST_REQUESTS: &str = concat!(
    r#"{"id":1,"method":"initialize","params":{"clientInfo":{"name":"gitcraft","version":"1"}}}"#,
    "\n",
    r#"{"method":"initialized"}"#,
    "\n",
    r#"{"id":2,"method":"model/list","params":{"limit":100}}"#,
    "\n"
);

/// The complete answer to the `model/list` request, if the output holds it yet.
fn list_answer(output: &str) -> Option<serde_json::Value> {
    output
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find(|message| message["id"] == 2)
}

/// The version in a name of the form `gpt-<version>-<family>`, as numbers that can be compared.
fn version_of(model: &str, family: &str) -> Option<Vec<u32>> {
    model
        .strip_prefix("gpt-")?
        .strip_suffix(family)?
        .strip_suffix('-')?
        .split('.')
        .map(|part| part.parse().ok())
        .collect()
}

/// The newest listed model of each Codex family. Only names of the expected form are kept, so
/// nothing else the program printed can reach the app.
pub fn parse_model_list(output: &str) -> Vec<AgentListedModel> {
    let Some(answer) = list_answer(output) else {
        return Vec::new();
    };
    let Some(entries) = answer["result"]["data"].as_array() else {
        return Vec::new();
    };
    let names: Vec<&str> = entries
        .iter()
        .filter(|entry| entry["hidden"] != true)
        .filter_map(|entry| entry["model"].as_str())
        .collect();
    model_families(AgentAdapter::Codex)
        .into_iter()
        .filter_map(|family| {
            let (_, model) = names
                .iter()
                .filter_map(|name| Some((version_of(name, family)?, name)))
                .max()?;
            Some(AgentListedModel {
                family: family.to_owned(),
                model: (*model).to_owned(),
            })
        })
        .collect()
}

/// Asks the Codex program for its models. Any failure lists nothing: the app then offers fewer
/// choices, and the agent still works.
pub fn list_codex_models(
    program: &Path,
    env: &ChildEnv,
    cwd: &Path,
    timeout: Duration,
) -> Vec<AgentListedModel> {
    let output = run_quick_until(
        program,
        &["app-server"],
        env,
        cwd,
        timeout,
        LIST_REQUESTS.as_bytes(),
        |stdout| list_answer(&String::from_utf8_lossy(stdout)).is_some(),
    );
    match output {
        Ok(output) if !output.truncated => parse_model_list(&output.stdout),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use AgentAdapter::{ClaudeCode, Codex};
    use AgentModelTier::{Balance, Efficiency, Intelligence};

    fn listed(family: &str, model: &str) -> AgentListedModel {
        AgentListedModel {
            family: family.into(),
            model: model.into(),
        }
    }

    fn setting(
        model: Option<&str>,
        effort: Option<&str>,
        unavailable: Option<&str>,
    ) -> AgentModelSetting {
        AgentModelSetting {
            model: model.map(Into::into),
            effort: effort.map(Into::into),
            unavailable: unavailable.map(Into::into),
        }
    }

    #[test]
    fn each_tier_names_a_family_and_an_effort_for_each_agent() {
        for (tier, claude, codex, effort) in [
            (Efficiency, "haiku", "luna", "medium"),
            (Balance, "sonnet", "sol", "medium"),
            (Intelligence, "opus", "astra", "high"),
        ] {
            let all = [listed(codex, "gpt-9-x")];
            assert_eq!(
                resolve_model(ClaudeCode, Some(tier), None, Some("max"), &[]),
                setting(Some(claude), Some(effort), None)
            );
            assert_eq!(
                resolve_model(Codex, Some(tier), Some("ignored"), None, &all),
                setting(Some("gpt-9-x"), Some(effort), None)
            );
        }
    }

    #[test]
    fn a_family_or_tier_that_is_not_listed_runs_the_default_model_and_says_so() {
        assert_eq!(
            resolve_model(Codex, Some(Intelligence), None, None, &[]),
            setting(None, Some("high"), Some("astra"))
        );
        assert_eq!(
            resolve_model(Codex, None, Some("luna"), Some("low"), &[]),
            setting(None, Some("low"), Some("luna"))
        );
    }

    #[test]
    fn other_names_and_the_default_are_passed_on_as_they_are() {
        assert_eq!(
            resolve_model(Codex, None, Some("gpt-reserve"), None, &[]),
            setting(Some("gpt-reserve"), None, None)
        );
        assert_eq!(
            resolve_model(ClaudeCode, None, Some("opus"), Some("low"), &[]),
            setting(Some("opus"), Some("low"), None)
        );
        assert_eq!(
            resolve_model(Codex, None, None, None, &[]),
            setting(None, None, None)
        );
    }

    #[test]
    fn claude_offers_every_family_and_codex_only_the_listed_ones() {
        assert_eq!(
            offered_families(ClaudeCode, &[]),
            ["haiku", "sonnet", "opus"]
        );
        assert_eq!(
            offered_tiers(ClaudeCode, &[]),
            [Efficiency, Balance, Intelligence]
        );
        assert!(offered_families(Codex, &[]).is_empty());
        let some = [listed("astra", "gpt-2-astra"), listed("luna", "gpt-1-luna")];
        assert_eq!(offered_families(Codex, &some), ["luna", "astra"]);
        assert_eq!(offered_tiers(Codex, &some), [Efficiency, Intelligence]);
    }

    #[test]
    fn the_newest_visible_version_of_each_family_is_picked() {
        let answer = concat!(
            "{\"id\":1,\"result\":{}}\n",
            "not json\n",
            "{\"id\":2,\"result\":{\"data\":[",
            "{\"model\":\"gpt-6.2-sol\"},{\"model\":\"gpt-6.10-sol\"},{\"model\":\"gpt-6-sol\"},",
            "{\"model\":\"gpt-9-luna\",\"hidden\":true},{\"model\":\"gpt-6-luna\"},",
            "{\"model\":\"gpt-7-terra\"},{\"model\":\"gpt-8-sol-mini\"},",
            "{\"model\":\"gpt--astra\"},{\"model\":\"other-9-astra\"}",
            "]}}\n"
        );
        assert_eq!(
            parse_model_list(answer),
            [listed("luna", "gpt-6-luna"), listed("sol", "gpt-6.10-sol")]
        );
    }

    #[test]
    fn an_error_or_an_unfinished_answer_lists_nothing() {
        assert!(parse_model_list("{\"id\":2,\"error\":{\"code\":1}}\n").is_empty());
        assert!(parse_model_list("{\"id\":2,\"result\":{\"data\":[").is_empty());
        assert!(parse_model_list("").is_empty());
    }
}
