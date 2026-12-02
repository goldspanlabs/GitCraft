//! The model and effort each tier runs.
//!
//! Each tier uses one common model family. Claude Code resolves its family names itself.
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

/// What a tier runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentModelSetting {
    /// `None` leaves the choice to the agent's own configuration.
    pub model: Option<String>,
    pub effort: String,
    /// The family that was asked for but not listed, so the agent's default model is used.
    pub unavailable: Option<String>,
}

/// The family each tier uses, from the cheapest to the most capable.
fn model_families(adapter: AgentAdapter) -> [&'static str; 3] {
    match adapter {
        AgentAdapter::ClaudeCode => ["haiku", "sonnet", "opus"],
        AgentAdapter::Codex => ["luna", "sol", "astra"],
    }
}

/// The model and effort a tier runs.
pub fn resolve_model(
    adapter: AgentAdapter,
    tier: AgentModelTier,
    available: &[AgentListedModel],
) -> AgentModelSetting {
    let family = tier.family(adapter);
    let model = match adapter {
        // Claude Code resolves its family names itself.
        AgentAdapter::ClaudeCode => Some(family.to_owned()),
        AgentAdapter::Codex => available
            .iter()
            .find(|listed| listed.family == family)
            .map(|listed| listed.model.clone()),
    };
    AgentModelSetting {
        unavailable: model.is_none().then(|| family.to_owned()),
        model,
        effort: tier.effort().to_owned(),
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
    use crate::agents::is_valid_model_or_effort;
    use AgentAdapter::{ClaudeCode, Codex};
    use AgentModelTier::{Balance, Efficiency, Intelligence};

    fn listed(family: &str, model: &str) -> AgentListedModel {
        AgentListedModel {
            family: family.into(),
            model: model.into(),
        }
    }

    fn setting(model: Option<&str>, effort: &str, unavailable: Option<&str>) -> AgentModelSetting {
        AgentModelSetting {
            model: model.map(Into::into),
            effort: effort.into(),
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
                resolve_model(ClaudeCode, tier, &[]),
                setting(Some(claude), effort, None)
            );
            assert_eq!(
                resolve_model(Codex, tier, &all),
                setting(Some("gpt-9-x"), effort, None)
            );
        }
    }

    #[test]
    fn a_tier_whose_family_is_not_listed_runs_the_default_model_and_says_so() {
        assert_eq!(
            resolve_model(Codex, Intelligence, &[]),
            setting(None, "high", Some("astra"))
        );
    }

    #[test]
    fn every_tier_gives_values_a_run_accepts() {
        for adapter in AgentAdapter::ALL {
            for tier in [Efficiency, Balance, Intelligence] {
                let family = tier.family(adapter);
                let setting = resolve_model(adapter, tier, &[listed(family, "gpt-9.1-x")]);
                assert!(is_valid_model_or_effort(&setting.model.unwrap()));
                assert!(is_valid_model_or_effort(&setting.effort));
            }
        }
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
