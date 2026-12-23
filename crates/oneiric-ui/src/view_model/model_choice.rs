//! The model a thread's agent runs, as the composer's picker offers it:
//! the models the provider's program lists (`providers`), with the one in
//! effect checked: the thread's own, else the user's setting, else the
//! program's own pick. Beside them, how hard the model in effect can be told
//! to think, when it takes a level. The models are each provider's; one
//! the daemon adds needs only its mark and name here ([`ModelProvider`]).

use oneiric_protocol::providers::WireModel;
use oneiric_protocol::usage::WireProvider;

use super::AgentKind;

/// The models a provider's program offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderModels {
    pub provider: WireProvider,
    pub models: Vec<WireModel>,
}

/// A provider in the picker: its agent's mark, and its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelProvider {
    pub agent: AgentKind,
    pub name: &'static str,
}

impl ModelProvider {
    fn of(provider: WireProvider) -> Self {
        match provider {
            WireProvider::Claude => Self {
                agent: AgentKind::ClaudeCode,
                name: "Claude",
            },
        }
    }
}

/// What the picker shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelChoice {
    /// The model in effect, on the button, and whose it is.
    pub label: String,
    pub agent: AgentKind,
    /// The providers with models to choose from.
    pub providers: Vec<ModelProvider>,
    /// Every provider's models, in the providers' order.
    pub options: Vec<ModelOption>,
    /// The thread's own effort, on the button after the model.
    pub effort: Option<String>,
    /// How hard the model can think, Claude's own pick first; empty when it
    /// takes no level.
    pub efforts: Vec<EffortOption>,
}

impl ModelChoice {
    /// The models listed: `provider`'s, or everyone's while something is
    /// searched for.
    pub fn listed(&self, provider: AgentKind, searching: bool) -> Vec<ModelOption> {
        self.options
            .iter()
            .filter(|option| searching || option.agent == provider)
            .cloned()
            .collect()
    }
}

/// One level to choose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffortOption {
    /// What choosing it sends; `None` for Claude's own.
    pub value: Option<String>,
    pub label: String,
    pub checked: bool,
}

/// A level's name, for people.
fn effort_label(level: &str) -> String {
    match level {
        "xhigh" => "Extra high".to_owned(),
        level => {
            let mut letters = level.chars();
            letters
                .next()
                .map(|first| first.to_uppercase().chain(letters).collect())
                .unwrap_or_default()
        }
    }
}

/// One model to choose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelOption {
    /// Whose it is.
    pub agent: AgentKind,
    pub provider: &'static str,
    /// The name the program takes for it, which choosing it sends.
    pub value: String,
    pub label: String,
    pub description: Option<String>,
    pub checked: bool,
}

/// What claude adds to its own pick's name: too long for the button.
const RECOMMENDED: &str = " (recommended)";

/// The picker over the providers' models, for a thread whose own model is `own`, and own
/// effort `effort`, while the user's setting is `setting`; `None` while no models are known (the
/// program was not found, or not asked yet).
pub fn choice(
    offered: &[ProviderModels],
    own: Option<&str>,
    setting: Option<&str>,
    effort: Option<&str>,
) -> Option<ModelChoice> {
    let models: Vec<(ModelProvider, &WireModel)> = offered
        .iter()
        .flat_map(|offered| {
            let provider = ModelProvider::of(offered.provider);
            offered.models.iter().map(move |model| (provider, model))
        })
        .collect();
    let (first, _) = *models.first()?;
    let set = own.or(setting);
    let mut options: Vec<ModelOption> = models
        .iter()
        .map(|(provider, model)| ModelOption {
            agent: provider.agent,
            provider: provider.name,
            value: model.value.clone(),
            label: model.label.clone(),
            description: model.description.clone(),
            checked: match set {
                Some(set) => model.value == set,
                None => model.default,
            },
        })
        .collect();
    // One the program does not list (set by hand) still shows.
    if let Some(set) = set.filter(|_| !options.iter().any(|option| option.checked)) {
        options.push(ModelOption {
            agent: first.agent,
            provider: first.name,
            value: set.to_owned(),
            label: set.to_owned(),
            description: None,
            checked: true,
        });
    }
    let in_effect = options.iter().find(|option| option.checked);
    let label = in_effect.map_or("Model", |option| option.label.as_str());
    let agent = in_effect.map_or(first.agent, |option| option.agent);
    let levels = models
        .iter()
        .find(|(_, model)| match set {
            Some(set) => model.value == set,
            None => model.default,
        })
        .map_or(&[][..], |(_, model)| model.efforts.as_slice());
    let mut efforts = Vec::new();
    if !levels.is_empty() {
        efforts.push(EffortOption {
            value: None,
            label: "Claude’s default".to_owned(),
            checked: effort.is_none(),
        });
        efforts.extend(levels.iter().map(|level| EffortOption {
            value: Some(level.clone()),
            label: effort_label(level),
            checked: effort == Some(level),
        }));
    }
    Some(ModelChoice {
        label: label.strip_suffix(RECOMMENDED).unwrap_or(label).to_owned(),
        agent,
        providers: offered
            .iter()
            .filter(|offered| !offered.models.is_empty())
            .map(|offered| ModelProvider::of(offered.provider))
            .collect(),
        options,
        effort: effort.filter(|_| !levels.is_empty()).map(effort_label),
        efforts,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The picker while only Claude offers `models`.
    fn choice(
        models: &[WireModel],
        own: Option<&str>,
        setting: Option<&str>,
        effort: Option<&str>,
    ) -> Option<ModelChoice> {
        let claude = ProviderModels {
            provider: WireProvider::Claude,
            models: models.to_vec(),
        };
        super::choice(&[claude], own, setting, effort)
    }

    fn models() -> Vec<WireModel> {
        [
            ("default", "Default (recommended)"),
            ("opus", "Opus"),
            ("haiku", "Haiku"),
        ]
        .map(|(value, label)| WireModel {
            efforts: Vec::new(),
            value: value.into(),
            label: label.into(),
            description: None,
            default: value == "default",
        })
        .into()
    }

    fn checked(choice: &ModelChoice) -> Vec<&str> {
        choice
            .options
            .iter()
            .filter(|option| option.checked)
            .map(|option| option.value.as_str())
            .collect()
    }

    #[test]
    fn the_threads_own_model_wins_over_the_setting_and_that_over_the_programs_pick() {
        let unset = choice(&models(), None, None, None).unwrap();
        assert_eq!(unset.label, "Default");
        assert_eq!(checked(&unset), ["default"]);
        let setting = choice(&models(), None, Some("opus"), None).unwrap();
        assert_eq!(
            (setting.label.as_str(), checked(&setting)),
            ("Opus", vec!["opus"])
        );
        let own = choice(&models(), Some("haiku"), Some("opus"), None).unwrap();
        assert_eq!(
            (own.label.as_str(), checked(&own)),
            ("Haiku", vec!["haiku"])
        );
        let default = choice(&models(), Some("default"), Some("opus"), None).unwrap();
        assert_eq!(checked(&default), ["default"], "chosen over the setting");
    }

    #[test]
    fn a_model_not_listed_still_shows_and_none_are_offered_until_known() {
        let odd = choice(&models(), Some("claude-opus-5-5"), None, None).unwrap();
        assert_eq!(odd.label, "claude-opus-5-5");
        assert_eq!(odd.options.len(), 4);
        assert_eq!(choice(&[], Some("opus"), None, None), None);
    }

    /// The providers are those with models; each lists its own, and a
    /// search everyone's.
    #[test]
    fn each_provider_lists_its_own_models() {
        let choice = choice(&models(), None, None, None).unwrap();
        assert_eq!(choice.agent, AgentKind::ClaudeCode);
        let names: Vec<_> = choice.providers.iter().map(|p| p.name).collect();
        assert_eq!(names, ["Claude"]);
        assert_eq!(choice.listed(AgentKind::ClaudeCode, false).len(), 3);
        assert_eq!(choice.listed(AgentKind::ClaudeCode, true).len(), 3);
    }

    #[test]
    fn levels_are_offered_for_a_model_that_takes_them() {
        let mut models = models();
        models[1].efforts = ["low", "xhigh"].map(Into::into).into();
        let own = choice(&models, Some("opus"), None, Some("xhigh")).unwrap();
        assert_eq!(own.effort.as_deref(), Some("Extra high"));
        let offered: Vec<_> = own
            .efforts
            .iter()
            .map(|level| (level.label.as_str(), level.checked))
            .collect();
        assert_eq!(
            offered,
            [
                ("Claude’s default", false),
                ("Low", false),
                ("Extra high", true)
            ]
        );
        // A level kept from another model says nothing on one without.
        let haiku = choice(&models, Some("haiku"), None, Some("low")).unwrap();
        assert_eq!((haiku.effort, haiku.efforts), (None, Vec::new()));
    }
}
