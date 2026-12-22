//! The model a thread's agent runs, as the composer's picker offers it:
//! the models the provider's program lists (`providers`), with the one in
//! effect checked: the thread's own, else the user's setting, else the
//! program's own pick. Under them, how hard the model in effect can be told
//! to think, when it takes a level.

use oneiric_protocol::providers::WireModel;

/// What the picker shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelChoice {
    /// The model in effect, on the button.
    pub label: String,
    pub options: Vec<ModelOption>,
    /// The thread's own effort, on the button after the model.
    pub effort: Option<String>,
    /// How hard the model can think, Claude's own pick first; empty when it
    /// takes no level.
    pub efforts: Vec<EffortOption>,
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
    /// The name the program takes for it, which choosing it sends.
    pub value: String,
    pub label: String,
    pub description: Option<String>,
    pub checked: bool,
}

/// What claude adds to its own pick's name: too long for the button.
const RECOMMENDED: &str = " (recommended)";

/// The picker over `models`, for a thread whose own model is `own`, and own
/// effort `effort`, while the user's setting is `setting`; `None` while no models are known (the
/// program was not found, or not asked yet).
pub fn choice(
    models: &[WireModel],
    own: Option<&str>,
    setting: Option<&str>,
    effort: Option<&str>,
) -> Option<ModelChoice> {
    if models.is_empty() {
        return None;
    }
    let set = own.or(setting);
    let mut options: Vec<ModelOption> = models
        .iter()
        .map(|model| ModelOption {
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
            value: set.to_owned(),
            label: set.to_owned(),
            description: None,
            checked: true,
        });
    }
    let label = options
        .iter()
        .find(|option| option.checked)
        .map_or("Model", |option| option.label.as_str());
    let levels = models
        .iter()
        .find(|model| match set {
            Some(set) => model.value == set,
            None => model.default,
        })
        .map_or(&[][..], |model| model.efforts.as_slice());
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
        options,
        effort: effort.filter(|_| !levels.is_empty()).map(effort_label),
        efforts,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
