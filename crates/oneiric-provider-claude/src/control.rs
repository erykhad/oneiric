//! The typed answers to the control requests the adapter sends:
//! `initialize` and `get_usage`. Decoded leniently, like stdout messages
//! (`get_usage` is marked experimental in the SDK); each keeps the whole
//! answer in `raw`.

use serde::Deserialize;
use serde_json::{Value, json};

use crate::lenient;

/// The `initialize` request: no hooks, and the MCP servers the host
/// serves over the pipe, named in `servers`.
pub(crate) fn initialize_request(servers: &[&str]) -> Value {
    let mut request = json!({"subtype": "initialize", "hooks": null});
    if !servers.is_empty() {
        request["sdkMcpServers"] = json!(servers);
    }
    request
}

/// The `get_usage` request, without the scan of local transcripts that
/// fills `behaviors`: a usage meter needs only the plan's limits, and the
/// scan reads every transcript of the last seven days.
pub(crate) fn get_usage_request() -> Value {
    json!({"subtype": "get_usage", "skip_behaviors": true})
}

/// What `initialize` answered (`SDKControlInitializeResponse`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Initialized {
    #[serde(default, deserialize_with = "lenient::option")]
    pub account: Option<Account>,
    /// The PID of the process that answered.
    #[serde(default, deserialize_with = "lenient::option")]
    pub pid: Option<u32>,
    #[serde(default, deserialize_with = "lenient::option")]
    pub claude_code_version: Option<String>,
    #[serde(default, deserialize_with = "lenient::option")]
    pub current_permission_mode: Option<String>,
    /// What this `claude` supports (ADR 0008 detects features from it).
    #[serde(default, deserialize_with = "lenient::list")]
    pub capabilities: Option<Vec<String>>,
    /// The models offered, raw.
    #[serde(default, deserialize_with = "lenient::option")]
    pub models: Option<Value>,
    #[serde(skip)]
    pub raw: Value,
}

/// The signed-in account's kind. Its email and organization stay in
/// [`Initialized::raw`]: nothing needs them, and oneiric keeps no account
/// data of its own (ADR 0008).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Account {
    /// The plan as the CLI names it for display: `Claude Pro` from 2.1.352
    /// (where `get_usage` says `pro`). Absent when not signed in to a plan.
    #[serde(
        default,
        rename = "subscriptionType",
        deserialize_with = "lenient::option"
    )]
    pub subscription_type: Option<String>,
    /// `firstParty`, `bedrock`, `vertex`, `foundry`, `gateway`, ….
    #[serde(default, rename = "apiProvider", deserialize_with = "lenient::option")]
    pub api_provider: Option<String>,
}

/// What `get_usage` answered (`SDKControlGetUsageResponse`, experimental).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Usage {
    /// `pro`, `max`, `team`, `enterprise`; absent for an API key or a
    /// third-party provider.
    #[serde(default, deserialize_with = "lenient::option")]
    pub subscription_type: Option<String>,
    /// False where plan limits do not apply (API key, Bedrock, Vertex, a
    /// login without the profile scope); `rate_limits` is then absent.
    #[serde(default, deserialize_with = "lenient::flag")]
    pub rate_limits_available: bool,
    #[serde(default, deserialize_with = "lenient::option")]
    pub rate_limits: Option<RateLimits>,
    /// The session's own totals.
    #[serde(default, deserialize_with = "lenient::option")]
    pub session: Option<SessionTotals>,
    #[serde(skip)]
    pub raw: Value,
}

/// The plan's rate-limit windows, from the claude.ai usage endpoint.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct RateLimits {
    #[serde(default, deserialize_with = "lenient::option")]
    pub five_hour: Option<UsageWindow>,
    #[serde(default, deserialize_with = "lenient::option")]
    pub seven_day: Option<UsageWindow>,
    #[serde(default, deserialize_with = "lenient::option")]
    pub seven_day_oauth_apps: Option<UsageWindow>,
    #[serde(default, deserialize_with = "lenient::option")]
    pub seven_day_opus: Option<UsageWindow>,
    #[serde(default, deserialize_with = "lenient::option")]
    pub seven_day_sonnet: Option<UsageWindow>,
    /// Per-model weekly windows. Absent when nothing is known about them;
    /// empty when the endpoint listed none.
    #[serde(default, deserialize_with = "lenient::list")]
    pub model_scoped: Option<Vec<ModelScopedWindow>>,
    #[serde(default, deserialize_with = "lenient::option")]
    pub extra_usage: Option<ExtraUsage>,
}

/// One rate-limit window.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct UsageWindow {
    /// Percent used, 0 to 100. Use this, not `utilization_precise`, to
    /// tell whether the limit is reached.
    #[serde(default, deserialize_with = "lenient::option")]
    pub utilization: Option<f64>,
    /// The same to one decimal, for display.
    #[serde(default, deserialize_with = "lenient::option")]
    pub utilization_precise: Option<f64>,
    /// When the window resets, ISO 8601 as sent.
    #[serde(default, deserialize_with = "lenient::option")]
    pub resets_at: Option<String>,
}

/// A per-model weekly window.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ModelScopedWindow {
    /// The server's label for the model bucket.
    pub display_name: String,
    #[serde(default, deserialize_with = "lenient::option")]
    pub utilization: Option<f64>,
    #[serde(default, deserialize_with = "lenient::option")]
    pub utilization_precise: Option<f64>,
    #[serde(default, deserialize_with = "lenient::option")]
    pub resets_at: Option<String>,
}

/// Spending beyond the plan.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ExtraUsage {
    #[serde(default, deserialize_with = "lenient::flag")]
    pub is_enabled: bool,
    #[serde(default, deserialize_with = "lenient::option")]
    pub monthly_limit: Option<f64>,
    #[serde(default, deserialize_with = "lenient::option")]
    pub used_credits: Option<f64>,
    #[serde(default, deserialize_with = "lenient::option")]
    pub utilization: Option<f64>,
    #[serde(default, deserialize_with = "lenient::option")]
    pub currency: Option<String>,
}

/// Cost and usage of the session that answered.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct SessionTotals {
    #[serde(default, deserialize_with = "lenient::option")]
    pub total_cost_usd: Option<f64>,
    #[serde(default, deserialize_with = "lenient::option")]
    pub total_api_duration_ms: Option<u64>,
    #[serde(default, deserialize_with = "lenient::option")]
    pub total_duration_ms: Option<u64>,
    #[serde(default, deserialize_with = "lenient::option")]
    pub total_lines_added: Option<u64>,
    #[serde(default, deserialize_with = "lenient::option")]
    pub total_lines_removed: Option<u64>,
    /// Per-model totals, raw.
    #[serde(default, deserialize_with = "lenient::option")]
    pub model_usage: Option<Value>,
}

/// A control answer decoded as `T`, keeping the answer in `raw`. `None`
/// only if the answer is not a JSON object.
pub(crate) fn decode<T>(answer: Value, set_raw: fn(&mut T, Value)) -> Option<T>
where
    T: for<'de> Deserialize<'de>,
{
    if !answer.is_object() {
        return None;
    }
    let mut typed = T::deserialize(&answer).ok()?;
    set_raw(&mut typed, answer);
    Some(typed)
}

impl Initialized {
    pub(crate) fn decode(answer: Value) -> Option<Self> {
        decode(answer, |t: &mut Self, raw| t.raw = raw)
    }

    /// The models offered, in the order `claude` lists them; one without a
    /// `value` is skipped, one without a `displayName` goes by its value.
    pub fn model_list(&self) -> Vec<ModelInfo> {
        self.models
            .as_ref()
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|model| {
                let value = model.get("value")?.as_str()?.to_owned();
                let text = |field: &str| {
                    model
                        .get(field)
                        .and_then(Value::as_str)
                        .filter(|text| !text.trim().is_empty())
                        .map(str::to_owned)
                };
                Some(ModelInfo {
                    display_name: text("displayName").unwrap_or_else(|| value.clone()),
                    description: text("description"),
                    resolved: text("resolvedModel"),
                    efforts: model["supportedEffortLevels"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|level| level.as_str().map(str::to_owned))
                        .collect(),
                    default: value == DEFAULT_MODEL,
                    value,
                })
            })
            .collect()
    }
}

/// The name `claude` gives the model it picks itself, listed first as
/// "Default (recommended)": what it runs with no `--model`.
pub const DEFAULT_MODEL: &str = "default";

/// A model `claude` offers (`initialize`'s `models`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelInfo {
    /// What `--model` takes (`opus`).
    pub value: String,
    /// What `claude` calls it (`Opus`).
    pub display_name: String,
    pub description: Option<String>,
    /// The full name of the model it stands for (`claude-opus-5-5`).
    pub resolved: Option<String>,
    /// How hard it can be told to think (`low` to `max`), least first;
    /// empty when it takes no level.
    pub efforts: Vec<String>,
    /// It is `claude`'s own pick, used when no model is given.
    pub default: bool,
}

impl Usage {
    pub(crate) fn decode(answer: Value) -> Option<Self> {
        decode(answer, |t: &mut Self, raw| t.raw = raw)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The `initialize` answer from plain-turn.jsonl (2.1.352), cut down.
    fn initialize_answer() -> Value {
        json!({
            "commands": [], "agents": [], "output_style": "default",
            "models": [{"value": "default", "displayName": "Default (recommended)"}],
            "account": {"email": "<account>", "organization": "<account>",
                        "subscriptionType": "Claude Pro", "apiProvider": "firstParty"},
            "pid": 8360, "claude_code_version": "2.1.352",
            "current_permission_mode": "default",
            "capabilities": ["ui_surface_v1", "get_usage_detached_v1"]
        })
    }

    #[test]
    fn initialize_reads_the_account_kind_pid_and_capabilities() {
        let init = Initialized::decode(initialize_answer()).unwrap();
        let account = init.account.as_ref().unwrap();
        assert_eq!(account.subscription_type.as_deref(), Some("Claude Pro"));
        assert_eq!(account.api_provider.as_deref(), Some("firstParty"));
        assert_eq!(init.pid, Some(8360));
        assert_eq!(init.claude_code_version.as_deref(), Some("2.1.352"));
        assert_eq!(init.current_permission_mode.as_deref(), Some("default"));
        assert_eq!(init.capabilities.as_ref().unwrap().len(), 2);
        assert!(init.models.as_ref().unwrap().is_array());
        assert_eq!(init.raw["account"]["email"], "<account>");
    }

    /// A `get_usage` answer written from `SDKControlGetUsageResponse`
    /// (sdk.d.ts 0.3.352). Replace with a recording once one is in
    /// `fixtures/claude-code/`.
    pub(crate) fn usage_answer() -> Value {
        json!({
            "session": {
                "total_cost_usd": 0.0, "total_api_duration_ms": 0, "total_duration_ms": 12,
                "total_lines_added": 0, "total_lines_removed": 0, "model_usage": {}
            },
            "subscription_type": "pro",
            "rate_limits_available": true,
            "rate_limits": {
                "five_hour": {"utilization": 42, "utilization_precise": 41.7,
                              "resets_at": "2026-12-18T23:00:00.000Z"},
                "seven_day": {"utilization": 12, "resets_at": "2026-12-22T08:00:00.000Z"},
                "seven_day_oauth_apps": null,
                "seven_day_opus": {"utilization": null, "utilization_precise": null, "resets_at": null},
                "model_scoped": [
                    {"display_name": "Fable", "utilization": 3, "resets_at": "2026-12-22T08:00:00.000Z"},
                    {"utilization": 9}
                ],
                "extra_usage": {"is_enabled": false, "monthly_limit": null, "used_credits": null,
                                "utilization": null, "currency": null}
            },
            "behaviors": null
        })
    }

    #[test]
    fn usage_reads_every_window() {
        let usage = Usage::decode(usage_answer()).unwrap();
        assert_eq!(usage.subscription_type.as_deref(), Some("pro"));
        assert!(usage.rate_limits_available);
        let limits = usage.rate_limits.as_ref().unwrap();
        let five = limits.five_hour.as_ref().unwrap();
        assert_eq!(five.utilization, Some(42.0));
        assert_eq!(five.utilization_precise, Some(41.7));
        assert_eq!(five.resets_at.as_deref(), Some("2026-12-18T23:00:00.000Z"));
        let seven = limits.seven_day.as_ref().unwrap();
        assert_eq!(seven.utilization_precise, None);
        assert_eq!(limits.seven_day_oauth_apps, None);
        assert_eq!(limits.seven_day_opus, Some(UsageWindow::default()));
        assert_eq!(limits.seven_day_sonnet, None);
        // The entry without a display name is dropped, not an error.
        let scoped = limits.model_scoped.as_ref().unwrap();
        assert_eq!(scoped.len(), 1);
        assert_eq!(scoped[0].display_name, "Fable");
        assert_eq!(scoped[0].utilization, Some(3.0));
        let extra = limits.extra_usage.as_ref().unwrap();
        assert!(!extra.is_enabled);
        let session = usage.session.as_ref().unwrap();
        assert_eq!(session.total_duration_ms, Some(12));
        assert_eq!(usage.raw["behaviors"], Value::Null);
    }

    #[test]
    fn usage_without_plan_limits_has_none() {
        // An API-key session.
        let usage = Usage::decode(json!({
            "session": {}, "subscription_type": null,
            "rate_limits_available": false, "rate_limits": null, "behaviors": null
        }))
        .unwrap();
        assert_eq!(usage.subscription_type, None);
        assert!(!usage.rate_limits_available);
        assert_eq!(usage.rate_limits, None);
    }

    #[test]
    fn an_answer_that_is_not_an_object_does_not_decode() {
        assert_eq!(Usage::decode(json!("nope")), None);
        assert_eq!(Initialized::decode(json!([1])), None);
    }

    #[test]
    fn requests_are_what_the_sdk_sends() {
        assert_eq!(
            initialize_request(&[]),
            json!({"subtype": "initialize", "hooks": null})
        );
        assert_eq!(
            get_usage_request(),
            json!({"subtype": "get_usage", "skip_behaviors": true})
        );
    }

    #[test]
    fn the_models_are_listed_as_claude_names_them() {
        let init = Initialized::decode(json!({"models": [
            {"value": "default", "displayName": "Default (recommended)",
             "description": "Opus 5.5 · For complex work and everyday tasks"},
            {"value": "opus", "displayName": "Opus"},
            {"value": "haiku"},
            {"displayName": "no value"},
        ]}))
        .unwrap();
        let models: Vec<(String, String, bool)> = init
            .model_list()
            .into_iter()
            .map(|m| (m.value, m.display_name, m.default))
            .collect();
        assert_eq!(
            models,
            [
                ("default".into(), "Default (recommended)".into(), true),
                ("opus".into(), "Opus".into(), false),
                ("haiku".into(), "haiku".into(), false),
            ]
        );
        assert!(
            Initialized::decode(json!({}))
                .unwrap()
                .model_list()
                .is_empty()
        );
    }
}
