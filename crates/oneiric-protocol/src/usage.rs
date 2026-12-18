//! How much of a provider's plan has been used, as the daemon works it out
//! and clients show it (the desktop app's status bar).
//!
//! The daemon computes everything here, from what the provider reports
//! (Claude's `get_usage` control request and its `rate_limit_event`s): the
//! windows, their labels and order, and each one's status. A client only
//! renders it and words the times against its own clock.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// One provider's plan usage, as last known.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireUsage {
    pub provider: WireProvider,
    /// Whether plan limits apply and are known. `false` for a login whose
    /// plan has no limits to show (an API key), or before the provider has
    /// said; `windows` is then empty.
    pub available: bool,
    /// The plan, as the provider names it (`Claude Pro`); `null` when it
    /// does not say.
    pub plan: Option<String>,
    /// The limits, in the order to show them: the headline first.
    pub windows: Vec<WireUsageWindow>,
    /// When these values were read, in milliseconds since the Unix epoch.
    pub checked_at_ms: u64,
    /// The last refresh failed, so the values are those read at
    /// `checked_at_ms`.
    pub stale: bool,
}

/// A provider whose plan usage the daemon reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireProvider {
    Claude,
}

/// One limit of a plan: how much of it is used and when it resets.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WireUsageWindow {
    /// A stable key for the limit, as the daemon names it: `five_hour`,
    /// `seven_day`, `seven_day_opus`, or a model's bucket.
    pub id: String,
    /// What people call it, as the daemon words it: `Session`, `Weekly`,
    /// `Weekly · Opus`.
    pub label: String,
    /// How much is used, from 0 to 100.
    pub used_percent: f32,
    /// When it resets, in milliseconds since the Unix epoch; `null` when
    /// the provider does not say.
    pub resets_at_ms: Option<u64>,
    pub status: WireUsageStatus,
}

/// Where a limit stands, as the provider reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireUsageStatus {
    /// Within the limit.
    Allowed,
    /// Close to the limit.
    Warning,
    /// The limit is reached: requests are refused until it resets.
    Limited,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usage() -> WireUsage {
        WireUsage {
            provider: WireProvider::Claude,
            available: true,
            plan: Some("Claude Pro".into()),
            windows: vec![WireUsageWindow {
                id: "five_hour".into(),
                label: "Session".into(),
                used_percent: 38.5,
                resets_at_ms: Some(2_000),
                status: WireUsageStatus::Warning,
            }],
            checked_at_ms: 1_000,
            stale: false,
        }
    }

    /// Field names and enums are snake_case, as the rest of the protocol.
    #[test]
    fn usage_wire_format_is_stable() {
        let json = r#"{"provider":"claude","available":true,"plan":"Claude Pro","windows":[{"id":"five_hour","label":"Session","used_percent":38.5,"resets_at_ms":2000,"status":"warning"}],"checked_at_ms":1000,"stale":false}"#;
        assert_eq!(serde_json::to_string(&usage()).unwrap(), json);
        assert_eq!(serde_json::from_str::<WireUsage>(json).unwrap(), usage());
    }

    /// What is unknown is `null`, and reads back as `None`.
    #[test]
    fn unknown_plan_and_reset_are_null() {
        let mut usage = usage();
        usage.plan = None;
        usage.windows[0].resets_at_ms = None;
        usage.windows[0].status = WireUsageStatus::Limited;
        let json = serde_json::to_string(&usage).unwrap();
        assert!(json.contains(r#""plan":null"#), "{json}");
        assert!(json.contains(r#""resets_at_ms":null"#), "{json}");
        assert!(json.contains(r#""status":"limited""#), "{json}");
        assert_eq!(serde_json::from_str::<WireUsage>(&json).unwrap(), usage);
    }
}
