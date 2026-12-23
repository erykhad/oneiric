//! How this app's client preferences (ADR 0006) are held, whatever they
//! are about: each group is a plain struct with its defaults
//! ([`PreferenceGroup`]), and a table that says how the settings window
//! shows each of its fields ([`PreferenceRow`]). The window reads, changes
//! and resets one by its key (`gitPanel.sortBy`: the group's, then the
//! field's name), so adding one is a field in its group and its row there.
//!
//! The groups: [`super::terminal_preferences`], [`super::title_bar`],
//! [`super::git_panel`] and [`super::notifications`]. The theme is one of its
//! own.

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

/// Preferences about one thing: a struct whose fields a file keeps by name.
pub trait PreferenceGroup:
    Clone + Default + PartialEq + Serialize + DeserializeOwned + 'static
{
    /// What the group's keys start with, its dot included (`terminal.`). A
    /// daemon's setting's key may too, but for no name that is here.
    const PREFIX: &'static str;
    /// Every field's row, in the order the settings window lists them.
    const ROWS: &'static [PreferenceRow];

    /// Whether the row at `key` says anything as things are.
    fn applies(&self, _key: &str) -> bool {
        true
    }

    /// The value of the preference `key` names.
    fn value(&self, key: &str) -> Option<Value> {
        fields(self).remove(key.strip_prefix(Self::PREFIX)?)
    }

    /// These with the preference at `key` as `value`; `None` if it is
    /// already so, there is no such preference, or it cannot be that.
    fn with(&self, key: &str, value: Value) -> Option<Self> {
        let mut all = fields(self);
        *all.get_mut(key.strip_prefix(Self::PREFIX)?)? = value;
        let changed: Self = serde_json::from_value(Value::Object(all)).ok()?;
        (changed != *self).then_some(changed)
    }

    /// These with the preference at `key` at its default; `None` if it is
    /// already.
    fn reset(&self, key: &str) -> Option<Self> {
        self.with(key, Self::default().value(key)?)
    }

    /// What differs from the defaults, by name: what a file keeps, so a
    /// later default applies.
    fn changed(&self) -> Map<String, Value> {
        let defaults = fields(&Self::default());
        let mut changed = fields(self);
        changed.retain(|name, value| defaults.get(name) != Some(value));
        changed
    }

    /// The preferences a file keeps as `changed`: a name or a value they
    /// do not take is left out, and named.
    fn from_changed(changed: &Map<String, Value>) -> (Self, Vec<String>) {
        let mut unusable = Vec::new();
        let mut preferences = Self::default();
        for (name, value) in changed {
            let key = format!("{}{name}", Self::PREFIX);
            match preferences.with(&key, value.clone()) {
                Some(with) => preferences = with,
                None if preferences.value(&key).as_ref() == Some(value) => {}
                None => unusable.push(name.clone()),
            }
        }
        (preferences, unusable)
    }
}

fn fields(preferences: &impl PreferenceGroup) -> Map<String, Value> {
    match serde_json::to_value(preferences) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

/// One preference, as the settings window shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreferenceRow {
    pub key: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub control: PreferenceControl,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreferenceControl {
    /// A value of a few, each with its label, in a menu.
    Menu(&'static [(&'static str, &'static str)]),
    Switch,
    Number {
        min: u64,
        max: u64,
        unit: &'static str,
    },
    /// Words; what stands there while there are none.
    Text {
        placeholder: &'static str,
    },
}

pub(super) const fn row(
    key: &'static str,
    title: &'static str,
    description: &'static str,
    control: PreferenceControl,
) -> PreferenceRow {
    PreferenceRow {
        key,
        title,
        description,
        control,
    }
}

pub(super) const fn number(min: u64, max: u64, unit: &'static str) -> PreferenceControl {
    PreferenceControl::Number { min, max, unit }
}

/// An enum a preference's menu chooses from, spelled in a file as its
/// variants are, in camelCase.
macro_rules! choices {
    ($(#[$meta:meta])* $name:ident { $($(#[$variant_meta:meta])* $variant:ident),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        pub enum $name { $($(#[$variant_meta])* $variant),+ }
    };
}
pub(super) use choices;

/// Panics unless every row of a group names a field, every value it offers
/// is one the field takes, and every field has a row.
#[cfg(test)]
pub(super) fn assert_rows_change_every_field<T: PreferenceGroup + std::fmt::Debug>() {
    let defaults = T::default();
    for row in T::ROWS {
        let value = defaults.value(row.key).unwrap();
        let offered = match row.control {
            PreferenceControl::Menu(choices) => {
                assert!(choices.iter().any(|(choice, _)| value == *choice));
                choices.iter().map(|(choice, _)| (*choice).into()).collect()
            }
            PreferenceControl::Switch => vec![Value::Bool(true), Value::Bool(false)],
            PreferenceControl::Number { min, max, .. } => {
                let now = value.as_u64().unwrap();
                assert!((min..=max).contains(&now), "{}", row.key);
                vec![min.into(), max.into()]
            }
            PreferenceControl::Text { .. } => vec!["Font".into()],
        };
        for value in offered {
            let same = defaults.value(row.key).as_ref() == Some(&value);
            let changed = defaults.with(row.key, value.clone());
            assert_eq!(changed.is_none(), same, "{} {value}", row.key);
            if let Some(changed) = changed {
                assert_eq!(changed.value(row.key), Some(value));
                assert_eq!(changed.reset(row.key), Some(defaults.clone()));
            }
        }
    }
    assert_eq!(fields(&defaults).len(), T::ROWS.len());
}
