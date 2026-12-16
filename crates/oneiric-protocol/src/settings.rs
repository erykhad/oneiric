//! The daemon's settings, as `settings.json` holds them and clients see
//! them (see `docs/adr/0005-settings.md`).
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

/// Something in the settings file that could not be used.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SettingsProblem {
    /// The setting it concerns, as a dotted path (`log.level`); `None` when
    /// it concerns the whole file.
    pub key: Option<String>,
    /// What is wrong and what the daemon does instead, for people.
    pub message: String,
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
