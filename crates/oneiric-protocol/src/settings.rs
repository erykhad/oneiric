//! The daemon's settings, as `settings.json` holds them and clients see
//! them (see `docs/adr/0006-settings.md`).
//!
//! Every field has a default, so a file sets only what it changes. Every
//! setting's schema carries `x-oneiric-scope`: `machine` for a setting that
//! belongs to the daemon's machine and never leaves it, `user` for a
//! personal preference that may later sync between daemons.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Every setting, as all layers add up to.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Settings {
    /// The daemon's log.
    pub log: LogSettings,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct LogSettings {
    /// The most detailed records the daemon logs. `RUST_LOG`, when set,
    /// wins over this.
    #[schemars(extend("x-oneiric-scope" = "machine"))]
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
    fn an_empty_file_means_every_default() {
        let settings: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(settings, Settings::default());
        assert_eq!(settings.log.level, LogLevel::Info);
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
