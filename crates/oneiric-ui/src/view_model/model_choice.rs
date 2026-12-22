//! The model a thread's agent runs, as the composer's picker offers it:
//! the models the provider's program lists (`providers`), with the one in
//! effect checked: the thread's own, else the user's setting, else the
//! program's own pick.

use oneiric_protocol::providers::WireModel;

/// What the picker shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelChoice {
    /// The model in effect, on the button.
    pub label: String,
    pub options: Vec<ModelOption>,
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

/// The picker over `models`, for a thread whose own model is `own` while
/// the user's setting is `setting`; `None` while no models are known (the
/// program was not found, or not asked yet).
pub fn choice(
    models: &[WireModel],
    own: Option<&str>,
    setting: Option<&str>,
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
    Some(ModelChoice {
        label: label.strip_suffix(RECOMMENDED).unwrap_or(label).to_owned(),
        options,
    })
}

/// A model by the name people know it by, from Claude's raw one
/// (`message.model`): `claude-haiku-5-5` and `claude-3-5-haiku-20241022`
/// are "Haiku". A name of any other shape is shown as it is.
pub fn model_name(raw: &str) -> String {
    let family = || {
        // A context window is in brackets: `claude-opus-5-6[1m]`.
        let name = raw.split('[').next()?.strip_prefix("claude-")?;
        let is_number = |part: &&str| part.chars().all(|c| c.is_ascii_digit());
        let (numbers, words): (Vec<&str>, Vec<&str>) = name.split('-').partition(is_number);
        let &[family] = words.as_slice() else {
            return None;
        };
        let mut letters = family.chars();
        let first = letters.next().filter(|_| !numbers.is_empty())?;
        (family.chars().all(|c| c.is_ascii_lowercase()))
            .then(|| first.to_uppercase().chain(letters).collect())
    };
    family().unwrap_or_else(|| raw.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claudes_raw_names_read_as_their_family_and_others_as_they_are() {
        for (raw, name) in [
            ("claude-haiku-5-5", "Haiku"),
            ("claude-haiku-4-5-20251001", "Haiku"),
            ("claude-3-5-haiku-20241022", "Haiku"),
            ("claude-opus-5-6[1m]", "Opus"),
            ("claude-test-model", "claude-test-model"),
            ("claude-instant", "claude-instant"),
            ("claude-", "claude-"),
            (
                "us.anthropic.claude-haiku-4-5-v1:0",
                "us.anthropic.claude-haiku-4-5-v1:0",
            ),
            ("glm-4.6", "glm-4.6"),
            ("", ""),
        ] {
            assert_eq!(model_name(raw), name);
        }
    }

    fn models() -> Vec<WireModel> {
        [
            ("default", "Default (recommended)"),
            ("opus", "Opus"),
            ("haiku", "Haiku"),
        ]
        .map(|(value, label)| WireModel {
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
        let unset = choice(&models(), None, None).unwrap();
        assert_eq!(unset.label, "Default");
        assert_eq!(checked(&unset), ["default"]);
        let setting = choice(&models(), None, Some("opus")).unwrap();
        assert_eq!(
            (setting.label.as_str(), checked(&setting)),
            ("Opus", vec!["opus"])
        );
        let own = choice(&models(), Some("haiku"), Some("opus")).unwrap();
        assert_eq!(
            (own.label.as_str(), checked(&own)),
            ("Haiku", vec!["haiku"])
        );
        let default = choice(&models(), Some("default"), Some("opus")).unwrap();
        assert_eq!(checked(&default), ["default"], "chosen over the setting");
    }

    #[test]
    fn a_model_not_listed_still_shows_and_none_are_offered_until_known() {
        let odd = choice(&models(), Some("claude-opus-5-5"), None).unwrap();
        assert_eq!(odd.label, "claude-opus-5-5");
        assert_eq!(odd.options.len(), 4);
        assert_eq!(choice(&[], Some("opus"), None), None);
    }
}
