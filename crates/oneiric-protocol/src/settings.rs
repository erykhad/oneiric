//! The daemon's settings, as `settings.json` holds them and clients see
//! them (see `docs/adr/0006-settings.md`).
//!
//! Every field has a default, so a file sets only what it changes. Every
//! setting's schema carries `x-oneiric-scope`: `machine` for a setting that
//! belongs to the daemon's machine and never leaves it, `user` for a
//! personal preference that may later sync between daemons.
//!
//! The schema is also where a client finds what it shows for a setting:
//! its title, its description, its scope and the values it can take
//! ([`definitions`]), so no client writes them out again.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Every setting, as all layers add up to.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Settings {
    /// The daemon's log.
    pub log: LogSettings,
    /// The coding agents oneiricd runs, one group of settings each.
    pub providers: ProvidersSettings,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct ProvidersSettings {
    /// Claude: the user's own claude, signed in on its own.
    pub claude: ClaudeSettings,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, rename_all = "camelCase")]
pub struct ClaudeSettings {
    /// Where oneiricd finds claude: the absolute path of its native
    /// program. Unset, it looks on PATH, then in ~/.local/bin, where
    /// Claude's installer puts it.
    #[schemars(title = "Claude path", extend("x-oneiric-scope" = "machine"))]
    pub path: Option<String>,
}

impl ClaudeSettings {
    /// The path to use instead of looking for claude: [`Self::path`],
    /// unless it is blank.
    pub fn explicit_path(&self) -> Option<&str> {
        self.path
            .as_deref()
            .map(str::trim)
            .filter(|path| !path.is_empty())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct LogSettings {
    /// The most detailed records oneiricd logs. The libraries it uses log
    /// info at most. RUST_LOG, when set, wins over this.
    #[schemars(title = "Log level", extend("x-oneiric-scope" = "machine"))]
    pub level: LogLevel,
}

/// How much the daemon logs, least to most.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Error,
    Warn,
    #[default]
    Info,
    Debug,
    Trace,
}

impl LogLevel {
    /// The level's name, as the file spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warn => "warn",
            Self::Info => "info",
            Self::Debug => "debug",
            Self::Trace => "trace",
        }
    }
}

/// How one setting stands, beyond its value: what a client shows next to
/// it. The daemon sends one for every setting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SettingStatus {
    /// The setting, as a dotted path (`log.level`).
    pub key: String,
    /// The settings file sets it; otherwise it has its default.
    pub set_in_file: bool,
    /// What the daemon could not use from the file for this setting, and
    /// what it does instead, for people.
    pub problems: Vec<String>,
    /// Something outranks the file for this setting, so the value the
    /// settings hold is not the one in effect.
    pub overridden_by: Option<SettingOverride>,
}

/// What outranks the settings file for one setting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SettingOverride {
    /// Where it comes from: an environment variable's name (`RUST_LOG`).
    pub source: String,
    /// What it is set to there, as written.
    pub value: String,
}

/// JSON Schema of `settings.json`, for editors.
pub fn json_schema() -> serde_json::Value {
    serde_json::json!(schemars::schema_for!(Settings))
}

/// Where a setting applies: its `x-oneiric-scope`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// The daemon's machine; the setting never leaves it.
    Machine,
    /// A personal preference.
    User,
}

/// One setting as the schema describes it: what a client shows for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingDefinition {
    /// Its dotted path (`log.level`).
    pub key: String,
    /// Its name, for people (`Log level`).
    pub title: String,
    /// What it does, for people, as one paragraph.
    pub description: String,
    pub scope: Scope,
    /// The values it can take, in the schema's order, when it takes one of
    /// a fixed few; empty otherwise.
    pub choices: Vec<String>,
}

/// Every setting, sorted by key: each property of [`json_schema`] that
/// carries `x-oneiric-scope`. Any other property is a group of settings,
/// so a setting may hold an object or a map and still be one setting.
pub fn definitions() -> Vec<SettingDefinition> {
    let mut found = Found::default();
    let schema = json_schema();
    walk(&schema, &schema, "", &mut found);
    found.settings.sort_by(|a, b| a.key.cmp(&b.key));
    found.settings
}

#[derive(Default)]
struct Found {
    settings: Vec<SettingDefinition>,
    /// Properties that are neither a setting nor a group of them.
    unscoped: Vec<String>,
}

/// Collect the settings among `node`'s properties, `prefix` being `node`'s
/// own dotted path.
fn walk(root: &serde_json::Value, node: &serde_json::Value, prefix: &str, found: &mut Found) {
    let Some(properties) = resolve(root, node)
        .get("properties")
        .and_then(|value| value.as_object())
    else {
        return;
    };
    for (name, property) in properties {
        let key = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}.{name}")
        };
        let scope = match property.get("x-oneiric-scope").and_then(|v| v.as_str()) {
            Some("machine") => Some(Scope::Machine),
            Some("user") => Some(Scope::User),
            _ => None,
        };
        let target = resolve(root, property);
        match scope {
            Some(scope) => found.settings.push(SettingDefinition {
                title: text(property, target, "title").unwrap_or_else(|| key.clone()),
                description: text(property, target, "description").unwrap_or_default(),
                scope,
                choices: target
                    .get("enum")
                    .and_then(|values| values.as_array())
                    .into_iter()
                    .flatten()
                    .filter_map(|value| value.as_str().map(str::to_owned))
                    .collect(),
                key,
            }),
            None if target.get("properties").is_some() => walk(root, property, &key, found),
            None => found.unscoped.push(key),
        }
    }
}

/// The definition `node` refers to (`$ref`), or `node` itself.
fn resolve<'a>(root: &'a serde_json::Value, node: &'a serde_json::Value) -> &'a serde_json::Value {
    node.get("$ref")
        .and_then(|reference| reference.as_str())
        .and_then(|reference| reference.strip_prefix('#'))
        .and_then(|pointer| root.pointer(pointer))
        .unwrap_or(node)
}

/// The property's own `field`, else its definition's, as one paragraph.
fn text(property: &serde_json::Value, target: &serde_json::Value, field: &str) -> Option<String> {
    let value = property
        .get(field)
        .or_else(|| target.get(field))?
        .as_str()?;
    Some(value.split_whitespace().collect::<Vec<_>>().join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_schema_matches_snapshot() {
        insta::with_settings!({ sort_maps => true }, {
            insta::assert_json_snapshot!("settings_schema", json_schema());
        });
    }

    #[test]
    fn every_setting_is_defined_from_the_schema() {
        let definitions = definitions();
        assert_eq!(
            definitions,
            [
                SettingDefinition {
                    key: "log.level".into(),
                    title: "Log level".into(),
                    description: "The most detailed records oneiricd logs. The libraries it uses \
                              log info at most. RUST_LOG, when set, wins over this."
                        .into(),
                    scope: Scope::Machine,
                    choices: ["error", "warn", "info", "debug", "trace"]
                        .map(String::from)
                        .into(),
                },
                SettingDefinition {
                    key: "providers.claude.path".into(),
                    title: "Claude path".into(),
                    description: "Where oneiricd finds claude: the absolute path of its \
                                  native program. Unset, it looks on PATH, then in \
                                  ~/.local/bin, where Claude's installer puts it."
                        .into(),
                    scope: Scope::Machine,
                    choices: Vec::new(),
                },
            ]
        );
    }

    #[test]
    fn every_property_is_a_setting_or_a_group_of_them() {
        let mut found = Found::default();
        let schema = json_schema();
        walk(&schema, &schema, "", &mut found);
        assert_eq!(
            found.unscoped,
            Vec::<String>::new(),
            "give each setting an x-oneiric-scope"
        );
    }

    #[test]
    fn a_setting_may_hold_a_map() {
        let schema = serde_json::json!({
            "properties": {
                "env": {
                    "type": "object",
                    "additionalProperties": { "type": "string" },
                    "x-oneiric-scope": "user",
                },
                "group": { "$ref": "#/$defs/Group" },
            },
            "$defs": {
                "Group": {
                    "properties": {
                        "opt": { "type": ["string", "null"], "x-oneiric-scope": "machine" },
                    },
                },
            },
        });
        let mut found = Found::default();
        walk(&schema, &schema, "", &mut found);
        let keys: Vec<&str> = found.settings.iter().map(|s| s.key.as_str()).collect();
        assert_eq!(keys, ["env", "group.opt"]);
        assert!(found.unscoped.is_empty());
    }

    #[test]
    fn an_empty_file_means_every_default() {
        let settings: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(settings, Settings::default());
        assert_eq!(settings.log.level, LogLevel::Info);
    }

    #[test]
    fn a_blank_claude_path_means_look_for_it() {
        let set = |path: Option<&str>| ClaudeSettings {
            path: path.map(str::to_owned),
        };
        assert_eq!(set(None).explicit_path(), None);
        assert_eq!(set(Some("  ")).explicit_path(), None);
        assert_eq!(
            set(Some(" C:/bin/claude.exe ")).explicit_path(),
            Some("C:/bin/claude.exe")
        );
        let settings: Settings =
            serde_json::from_str(r#"{"providers":{"claude":{"path":"C:/bin/claude.exe"}}}"#)
                .unwrap();
        assert_eq!(
            settings.providers.claude.explicit_path(),
            Some("C:/bin/claude.exe")
        );
    }

    #[test]
    fn levels_are_spelled_as_the_file_spells_them() {
        for level in [
            LogLevel::Error,
            LogLevel::Warn,
            LogLevel::Info,
            LogLevel::Debug,
            LogLevel::Trace,
        ] {
            let json = serde_json::to_string(&level).unwrap();
            assert_eq!(json, format!("\"{}\"", level.as_str()));
        }
    }
}
