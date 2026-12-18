//! What `claude` writes to stdout, one JSON object per line, decoded
//! tolerantly: [`decode`] never fails. A type this adapter does not use yet
//! is [`Message::Unknown`]; a known type keeps its whole line in `raw`, so a
//! field the typed view leaves out (or could not read) is never lost.
//!
//! Shapes follow `sdk.d.ts` in `@anthropic-ai/claude-agent-sdk` 0.3.352 and
//! the recordings in `fixtures/claude-code/`.

use serde::Deserialize;
use serde_json::Value;

use crate::lenient::{self, open_enum};

/// One line from `claude`'s stdout.
#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    /// `system/init`: the session's setup, sent at the start of each turn.
    SystemInit(SystemInit),
    /// `system/session_state_changed` (sent only with
    /// `CLAUDE_CODE_SDK_READS_SESSION_STATE=1`, which the adapter sets).
    SessionStateChanged(SessionStateChanged),
    /// `system/api_retry`: a request failed and will be retried.
    ApiRetry(ApiRetry),
    /// `rate_limit_event`: the plan's rate-limit state after a request.
    RateLimit(RateLimitEvent),
    /// `assistant`: one message (often one content block) from the model.
    Assistant(Assistant),
    /// `result`: a turn ended.
    Result(TurnResult),
    /// `control_request`: `claude` asks the host something (a tool
    /// approval, a hook callback). Kept raw until turns answer them.
    ControlRequest(ControlRequest),
    /// `control_response`: the answer to a request the host sent. A
    /// [`crate::Session`] routes these to their callers; it passes on only
    /// those no caller waits for (one that came after its timeout).
    ControlResponse(ControlResponse),
    /// Any other JSON line, as it came.
    Unknown(Value),
    /// A line that is not JSON.
    NotJson(String),
}

impl Message {
    /// The line's `type` (and `subtype` for `system`), for logs.
    pub fn kind(&self) -> String {
        match self {
            Self::SystemInit(_) => "system/init".into(),
            Self::SessionStateChanged(_) => "system/session_state_changed".into(),
            Self::ApiRetry(_) => "system/api_retry".into(),
            Self::RateLimit(_) => "rate_limit_event".into(),
            Self::Assistant(_) => "assistant".into(),
            Self::Result(_) => "result".into(),
            Self::ControlRequest(_) => "control_request".into(),
            Self::ControlResponse(_) => "control_response".into(),
            Self::Unknown(value) => {
                let kind = value["type"].as_str().unwrap_or("?");
                match value["subtype"].as_str() {
                    Some(subtype) => format!("{kind}/{subtype}"),
                    None => kind.to_owned(),
                }
            }
            Self::NotJson(_) => "not-json".into(),
        }
    }
}

/// Decode one stdout line. Never fails: what it cannot read becomes
/// [`Message::Unknown`] or [`Message::NotJson`].
pub fn decode(line: &str) -> Message {
    match serde_json::from_str::<Value>(line) {
        Ok(value) => decode_value(value),
        Err(_) => Message::NotJson(line.to_owned()),
    }
}

fn decode_value(value: Value) -> Message {
    let kind = value["type"].as_str();
    let subtype = value["subtype"].as_str();
    match (kind, subtype) {
        (Some("system"), Some("init")) => typed(value, Message::SystemInit),
        (Some("system"), Some("session_state_changed")) => {
            typed(value, Message::SessionStateChanged)
        }
        (Some("system"), Some("api_retry")) => typed(value, Message::ApiRetry),
        (Some("rate_limit_event"), _) => typed(value, Message::RateLimit),
        (Some("assistant"), _) => typed(value, Message::Assistant),
        (Some("result"), _) => typed(value, Message::Result),
        (Some("control_request"), _) => typed(value, Message::ControlRequest),
        (Some("control_response"), _) => typed(value, Message::ControlResponse),
        _ => Message::Unknown(value),
    }
}

/// A typed view of a line that also keeps the line.
trait WithRaw: for<'de> Deserialize<'de> {
    fn set_raw(&mut self, raw: Value);
}

/// `value` as `T`, or [`Message::Unknown`] if it is not even an object.
fn typed<T: WithRaw>(value: Value, wrap: fn(T) -> Message) -> Message {
    match T::deserialize(&value) {
        Ok(mut typed) => {
            typed.set_raw(value);
            wrap(typed)
        }
        Err(_) => Message::Unknown(value),
    }
}

macro_rules! with_raw {
    ($($name:ident),*) => {
        $(impl WithRaw for $name {
            fn set_raw(&mut self, raw: Value) {
                self.raw = raw;
            }
        })*
    };
}

with_raw!(
    SystemInit,
    SessionStateChanged,
    ApiRetry,
    RateLimitEvent,
    TurnResult,
    ControlRequest,
    ControlResponse
);

impl WithRaw for Assistant {
    fn set_raw(&mut self, raw: Value) {
        let usage = &raw["message"]["usage"];
        self.usage = (!usage.is_null()).then(|| usage.clone());
        self.raw = raw;
    }
}

/// `system/init`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct SystemInit {
    #[serde(default, deserialize_with = "lenient::option")]
    pub session_id: Option<String>,
    #[serde(default, deserialize_with = "lenient::option")]
    pub cwd: Option<String>,
    #[serde(default, deserialize_with = "lenient::option")]
    pub model: Option<String>,
    #[serde(
        default,
        rename = "permissionMode",
        deserialize_with = "lenient::option"
    )]
    pub permission_mode: Option<String>,
    #[serde(default, deserialize_with = "lenient::option")]
    pub claude_code_version: Option<String>,
    /// The turn's capability list (ADR 0008: features are detected from
    /// it, not from version numbers).
    #[serde(default, deserialize_with = "lenient::list")]
    pub capabilities: Option<Vec<String>>,
    #[serde(skip)]
    pub raw: Value,
}

open_enum! {
    /// What the session is doing, from `system/session_state_changed`.
    pub enum SessionState {
        Idle = "idle",
        Running = "running",
        RequiresAction = "requires_action",
    }
}

/// `system/session_state_changed`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct SessionStateChanged {
    #[serde(default, deserialize_with = "lenient::option")]
    pub state: Option<SessionState>,
    #[serde(default, deserialize_with = "lenient::option")]
    pub session_id: Option<String>,
    #[serde(skip)]
    pub raw: Value,
}

/// `system/api_retry`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ApiRetry {
    #[serde(default, deserialize_with = "lenient::option")]
    pub attempt: Option<u32>,
    #[serde(default, deserialize_with = "lenient::option")]
    pub max_retries: Option<u32>,
    #[serde(default, deserialize_with = "lenient::option")]
    pub retry_delay_ms: Option<u64>,
    /// The HTTP status; absent for connection errors with no response.
    #[serde(default, deserialize_with = "lenient::option")]
    pub error_status: Option<u16>,
    /// `rate_limit`, `overloaded`, `authentication_failed`, ….
    #[serde(default, deserialize_with = "lenient::option")]
    pub error: Option<String>,
    /// Present only while the retry waits for a usage limit to reset.
    #[serde(default, deserialize_with = "lenient::option")]
    pub usage_limit: Option<UsageLimit>,
    #[serde(default, deserialize_with = "lenient::option")]
    pub session_id: Option<String>,
    #[serde(skip)]
    pub raw: Value,
}

/// Which usage limit a retry waits for, and when it resets.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct UsageLimit {
    /// The values of [`RateLimitInfo::rate_limit_type`]; absent when the
    /// API did not name one.
    #[serde(default, deserialize_with = "lenient::option")]
    pub rate_limit_type: Option<String>,
    /// Unix seconds.
    #[serde(default, deserialize_with = "lenient::option")]
    pub resets_at: Option<i64>,
}

/// `rate_limit_event`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RateLimitEvent {
    #[serde(default, deserialize_with = "lenient::option")]
    pub rate_limit_info: Option<RateLimitInfo>,
    #[serde(default, deserialize_with = "lenient::option")]
    pub session_id: Option<String>,
    #[serde(skip)]
    pub raw: Value,
}

open_enum! {
    /// Whether requests are allowed under a rate limit.
    pub enum RateLimitStatus {
        Allowed = "allowed",
        AllowedWarning = "allowed_warning",
        Rejected = "rejected",
    }
}

/// The plan's rate-limit state (`SDKRateLimitInfo`). Every field but
/// `status` is optional on the wire.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RateLimitInfo {
    #[serde(default, deserialize_with = "lenient::option")]
    pub status: Option<RateLimitStatus>,
    /// Unix seconds.
    #[serde(default, rename = "resetsAt", deserialize_with = "lenient::option")]
    pub resets_at: Option<i64>,
    /// `five_hour`, `seven_day`, `seven_day_opus`, `seven_day_sonnet`,
    /// `seven_day_overage_included`, `overage`, or a newer one.
    #[serde(
        default,
        rename = "rateLimitType",
        deserialize_with = "lenient::option"
    )]
    pub rate_limit_type: Option<String>,
    /// 0 to 1.
    #[serde(default, deserialize_with = "lenient::option")]
    pub utilization: Option<f64>,
    /// Each window by name (`five_hour`, `seven_day`, …); not in the SDK's
    /// type, but sent by 2.1.352.
    #[serde(
        default,
        rename = "unifiedWindows",
        deserialize_with = "lenient::option"
    )]
    pub unified_windows: Option<std::collections::BTreeMap<String, UnifiedWindow>>,
    #[serde(
        default,
        rename = "overageStatus",
        deserialize_with = "lenient::option"
    )]
    pub overage_status: Option<RateLimitStatus>,
    /// Unix seconds.
    #[serde(
        default,
        rename = "overageResetsAt",
        deserialize_with = "lenient::option"
    )]
    pub overage_resets_at: Option<i64>,
    #[serde(
        default,
        rename = "overageDisabledReason",
        deserialize_with = "lenient::option"
    )]
    pub overage_disabled_reason: Option<String>,
    #[serde(
        default,
        rename = "isUsingOverage",
        deserialize_with = "lenient::option"
    )]
    pub is_using_overage: Option<bool>,
}

/// One window of [`RateLimitInfo::unified_windows`].
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct UnifiedWindow {
    /// 0 to 1.
    #[serde(default, deserialize_with = "lenient::option")]
    pub utilization: Option<f64>,
    /// Unix seconds.
    #[serde(default, rename = "resetsAt", deserialize_with = "lenient::option")]
    pub resets_at: Option<i64>,
    #[serde(default, deserialize_with = "lenient::option")]
    pub status: Option<RateLimitStatus>,
}

/// `assistant`. The message body (content blocks) stays in `raw` until
/// turns read it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Assistant {
    /// Why the request failed, on a synthetic message the CLI writes for
    /// an API error: `authentication_failed`, `rate_limit`, `billing_error`,
    /// ….
    #[serde(default, deserialize_with = "lenient::option")]
    pub error: Option<String>,
    #[serde(default, deserialize_with = "lenient::option")]
    pub api_error_status: Option<u16>,
    /// `message.usage`, raw; not final while a response streams.
    #[serde(skip)]
    pub usage: Option<Value>,
    #[serde(default, deserialize_with = "lenient::option")]
    pub parent_tool_use_id: Option<String>,
    #[serde(default, deserialize_with = "lenient::option")]
    pub session_id: Option<String>,
    #[serde(skip)]
    pub raw: Value,
}

/// `result`: how a turn ended.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct TurnResult {
    /// `success`, `error_during_execution`, `error_max_turns`, ….
    #[serde(default, deserialize_with = "lenient::option")]
    pub subtype: Option<String>,
    #[serde(default, deserialize_with = "lenient::flag")]
    pub is_error: bool,
    /// `completed`, `aborted_tools`, ….
    #[serde(default, deserialize_with = "lenient::option")]
    pub terminal_reason: Option<String>,
    #[serde(default, deserialize_with = "lenient::option")]
    pub api_error_status: Option<u16>,
    /// The session's running total so far (not this turn's).
    #[serde(default, deserialize_with = "lenient::option")]
    pub total_cost_usd: Option<f64>,
    /// The main loop's usage for this turn, raw.
    #[serde(default, deserialize_with = "lenient::option")]
    pub usage: Option<Value>,
    /// Per-model running totals, raw.
    #[serde(default, rename = "modelUsage", deserialize_with = "lenient::option")]
    pub model_usage: Option<Value>,
    #[serde(default, deserialize_with = "lenient::option")]
    pub session_id: Option<String>,
    #[serde(skip)]
    pub raw: Value,
}

/// `control_request` from `claude`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ControlRequest {
    #[serde(default, deserialize_with = "lenient::option")]
    pub request_id: Option<String>,
    #[serde(skip)]
    pub raw: Value,
}

impl ControlRequest {
    /// The request's `subtype` (`can_use_tool`, `hook_callback`, …).
    pub fn subtype(&self) -> Option<&str> {
        self.raw["request"]["subtype"].as_str()
    }
}

/// `control_response`: `{"response": {"subtype": "success" | "error",
/// "request_id", "response" | "error"}}`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ControlResponse {
    #[serde(default, rename = "response", deserialize_with = "lenient::option")]
    body: Option<ResponseBody>,
    #[serde(skip)]
    pub raw: Value,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct ResponseBody {
    #[serde(default, deserialize_with = "lenient::option")]
    subtype: Option<String>,
    #[serde(default, deserialize_with = "lenient::option")]
    request_id: Option<String>,
    #[serde(default, deserialize_with = "lenient::option")]
    error: Option<String>,
}

impl ControlResponse {
    /// The id of the request this answers.
    pub fn request_id(&self) -> Option<&str> {
        self.body.as_ref()?.request_id.as_deref()
    }

    /// The answer: the success payload (`{}` when the CLI sent none), or
    /// the error text. Anything but `subtype: "success"` is an error.
    pub fn outcome(&self) -> Result<Value, String> {
        let body = self.body.as_ref();
        if body.and_then(|b| b.subtype.as_deref()) == Some("success") {
            let payload = &self.raw["response"]["response"];
            return Ok(if payload.is_null() {
                Value::Object(Default::default())
            } else {
                payload.clone()
            });
        }
        Err(body
            .and_then(|b| b.error.clone())
            .unwrap_or_else(|| format!("unrecognized control response: {}", self.raw)))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::PathBuf;

    use serde_json::json;

    use super::*;

    fn line(value: Value) -> Message {
        decode(&value.to_string())
    }

    #[test]
    fn a_line_that_is_not_json_is_kept_as_text() {
        assert_eq!(
            decode("running 1 test"),
            Message::NotJson("running 1 test".into())
        );
    }

    #[test]
    fn an_unknown_type_is_kept_raw() {
        let value = json!({"type": "keep_alive"});
        assert_eq!(line(value.clone()), Message::Unknown(value));
        let status = json!({"type": "system", "subtype": "status", "status": "requesting"});
        let decoded = line(status.clone());
        assert_eq!(decoded.kind(), "system/status");
        assert_eq!(decoded, Message::Unknown(status));
    }

    #[test]
    fn a_known_type_with_fields_of_the_wrong_shape_still_decodes() {
        let value =
            json!({"type": "result", "subtype": 7, "is_error": "yes", "total_cost_usd": "1"});
        let Message::Result(result) = line(value.clone()) else {
            panic!("not a result");
        };
        assert_eq!(result.subtype, None);
        assert!(!result.is_error);
        assert_eq!(result.total_cost_usd, None);
        assert_eq!(result.raw, value);
    }

    #[test]
    fn api_retry_keeps_its_usage_limit() {
        // Written from SDKAPIRetryMessage (sdk.d.ts 0.3.352); no recording
        // has one yet.
        let Message::ApiRetry(retry) = line(json!({
            "type": "system", "subtype": "api_retry", "attempt": 2, "max_retries": 10,
            "retry_delay_ms": 4000, "error_status": 429, "error": "rate_limit",
            "usage_limit": {"rate_limit_type": "five_hour", "resets_at": 1766102400},
            "uuid": "u", "session_id": "s"
        })) else {
            panic!("not an api_retry");
        };
        assert_eq!(retry.attempt, Some(2));
        assert_eq!(retry.error_status, Some(429));
        assert_eq!(retry.error.as_deref(), Some("rate_limit"));
        assert_eq!(
            retry.usage_limit,
            Some(UsageLimit {
                rate_limit_type: Some("five_hour".into()),
                resets_at: Some(1_766_102_400)
            })
        );
        let Message::ApiRetry(no_response) = line(json!({
            "type": "system", "subtype": "api_retry", "error_status": null, "error": "unknown"
        })) else {
            panic!("not an api_retry");
        };
        assert_eq!(no_response.error_status, None);
        assert_eq!(no_response.usage_limit, None);
    }

    #[test]
    fn a_rate_limit_event_decodes_its_windows() {
        // From plain-turn.jsonl (2.1.352), with a warning instead of the
        // scrubbed zeros.
        let Message::RateLimit(event) = line(json!({
            "type": "rate_limit_event",
            "rate_limit_info": {
                "status": "allowed_warning", "resetsAt": 946684800, "rateLimitType": "five_hour",
                "utilization": 0.91, "overageStatus": "rejected",
                "overageDisabledReason": "org_level_disabled", "isUsingOverage": false,
                "unifiedWindows": {
                    "five_hour": {"utilization": 0.91, "resetsAt": 946684800, "status": "allowed_warning"},
                    "seven_day": {"utilization": 0.2, "resetsAt": 946684800, "status": "allowed"}
                }
            },
            "session_id": "s"
        })) else {
            panic!("not a rate_limit_event");
        };
        let info = event.rate_limit_info.unwrap();
        assert_eq!(info.status, Some(RateLimitStatus::AllowedWarning));
        assert_eq!(info.rate_limit_type.as_deref(), Some("five_hour"));
        assert_eq!(info.utilization, Some(0.91));
        assert_eq!(info.overage_status, Some(RateLimitStatus::Rejected));
        assert_eq!(info.is_using_overage, Some(false));
        let windows = info.unified_windows.unwrap();
        assert_eq!(windows["seven_day"].utilization, Some(0.2));
        assert_eq!(
            windows["five_hour"].status,
            Some(RateLimitStatus::AllowedWarning)
        );
    }

    #[test]
    fn an_assistant_error_and_its_usage_are_kept() {
        let Message::Assistant(assistant) = line(json!({
            "type": "assistant",
            "message": {"content": [], "usage": {"input_tokens": 3}},
            "error": "rate_limit", "api_error_status": 429,
            "parent_tool_use_id": null, "session_id": "s"
        })) else {
            panic!("not an assistant message");
        };
        assert_eq!(assistant.error.as_deref(), Some("rate_limit"));
        assert_eq!(assistant.api_error_status, Some(429));
        assert_eq!(assistant.usage, Some(json!({"input_tokens": 3})));
    }

    #[test]
    fn a_control_response_says_which_request_and_how_it_went() {
        let Message::ControlResponse(ok) = line(json!({
            "type": "control_response",
            "response": {"subtype": "success", "request_id": "req_1", "response": {"a": 1}}
        })) else {
            panic!("not a control response");
        };
        assert_eq!(ok.request_id(), Some("req_1"));
        assert_eq!(ok.outcome(), Ok(json!({"a": 1})));
        let Message::ControlResponse(empty) = line(json!({
            "type": "control_response", "response": {"subtype": "success", "request_id": "req_2"}
        })) else {
            panic!("not a control response");
        };
        assert_eq!(empty.outcome(), Ok(json!({})));
        let Message::ControlResponse(err) = line(json!({
            "type": "control_response",
            "response": {"subtype": "error", "request_id": "req_3", "error": "unknown subtype"}
        })) else {
            panic!("not a control response");
        };
        assert_eq!(err.outcome(), Err("unknown subtype".into()));
    }

    #[test]
    fn a_control_request_names_its_subtype() {
        let Message::ControlRequest(request) = line(json!({
            "type": "control_request", "request_id": "r",
            "request": {"subtype": "can_use_tool", "tool_name": "Bash"}
        })) else {
            panic!("not a control request");
        };
        assert_eq!(request.request_id.as_deref(), Some("r"));
        assert_eq!(request.subtype(), Some("can_use_tool"));
    }

    /// The `out` lines of a recording, each as the JSON `claude` wrote.
    fn out_lines(path: &std::path::Path) -> Vec<String> {
        let text = std::fs::read_to_string(path).unwrap();
        text.lines()
            .filter_map(|record| {
                let record: Value = serde_json::from_str(record).unwrap();
                (record["dir"] == "out").then(|| match &record["line"] {
                    Value::Null => record["text"].as_str().unwrap().to_owned(),
                    line => line.to_string(),
                })
            })
            .collect()
    }

    fn fixtures() -> Vec<PathBuf> {
        let dir =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/claude-code/2.1.352");
        let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|e| e == "jsonl"))
            .collect();
        files.sort();
        assert!(files.len() >= 13, "{files:?}");
        files
    }

    #[test]
    fn every_2_1_352_recording_decodes_into_the_expected_kinds() {
        let mut kinds = BTreeSet::new();
        for path in fixtures() {
            for text in out_lines(&path) {
                let message = decode(&text);
                // A known type never falls back to Unknown.
                if let Message::Unknown(value) = &message {
                    let kind = value["type"].as_str().unwrap_or_default();
                    let subtype = value["subtype"].as_str().unwrap_or_default();
                    assert!(
                        !matches!(
                            (kind, subtype),
                            ("system", "init" | "session_state_changed" | "api_retry")
                                | ("rate_limit_event" | "assistant" | "result", _)
                                | ("control_request" | "control_response", _)
                        ),
                        "{} decoded as unknown: {text}",
                        path.display()
                    );
                }
                assert!(
                    !matches!(message, Message::NotJson(_)),
                    "{}: {text}",
                    path.display()
                );
                if let Message::Result(result) = &message {
                    assert!(result.subtype.is_some(), "{text}");
                    assert!(result.total_cost_usd.is_some(), "{text}");
                    assert!(result.model_usage.is_some(), "{text}");
                }
                if let Message::RateLimit(event) = &message {
                    let info = event.rate_limit_info.as_ref().unwrap();
                    assert!(info.status.is_some(), "{text}");
                }
                if let Message::SystemInit(init) = &message {
                    assert_eq!(init.claude_code_version.as_deref(), Some("2.1.352"));
                    assert!(init.capabilities.as_ref().is_some_and(|c| !c.is_empty()));
                }
                if let Message::SessionStateChanged(changed) = &message {
                    assert!(
                        matches!(
                            changed.state,
                            Some(
                                SessionState::Idle
                                    | SessionState::Running
                                    | SessionState::RequiresAction
                            )
                        ),
                        "{text}"
                    );
                }
                if let Message::ControlResponse(response) = &message {
                    assert!(response.request_id().is_some(), "{text}");
                    assert!(response.outcome().is_ok(), "{text}");
                }
                kinds.insert(message.kind());
            }
        }
        for expected in [
            "system/init",
            "system/session_state_changed",
            "rate_limit_event",
            "assistant",
            "result",
            "control_request",
            "control_response",
            "stream_event",
            "user",
        ] {
            assert!(kinds.contains(expected), "no {expected} in {kinds:?}");
        }
    }
}
