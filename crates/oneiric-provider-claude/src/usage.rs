//! The plan's usage as oneiric shows it, worked out from a `get_usage`
//! answer: which windows, under what names, in what order, and whether each
//! is reached. The daemon sends it to clients as it is (`WireUsage`); they
//! only draw it.

use crate::control::{RateLimits, Usage, UsageWindow};

/// One plan's usage, as last read.
#[derive(Debug, Clone, PartialEq)]
pub struct PlanUsage {
    /// Whether plan limits apply and are known: `false` for an API key, a
    /// third-party provider, a login without the profile scope, or no
    /// usable `claude` at all. `windows` is then empty.
    pub available: bool,
    /// The plan, as people name it (`Claude Pro`); `None` when `claude`
    /// does not say.
    pub plan: Option<String>,
    /// The limits in the order to show them, the headline first.
    pub windows: Vec<PlanWindow>,
}

/// One limit of a plan.
#[derive(Debug, Clone, PartialEq)]
pub struct PlanWindow {
    /// A stable key: the window's key in `get_usage` (`five_hour`), or a
    /// per-model bucket's name.
    pub id: String,
    /// What people call it: `Session`, `Weekly`, `Weekly · Opus`.
    pub label: String,
    /// How much is used, from 0 to 100.
    pub used_percent: f32,
    /// When it resets, in milliseconds since the Unix epoch.
    pub resets_at_ms: Option<u64>,
    pub status: WindowStatus,
}

/// Where a limit stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowStatus {
    Allowed,
    /// Reached: requests are refused until it resets.
    Limited,
}

impl PlanUsage {
    /// No plan limits to show.
    pub fn unavailable() -> Self {
        Self {
            available: false,
            plan: None,
            windows: Vec::new(),
        }
    }

    /// The usage a `get_usage` answer reports. Its plan name, not
    /// `initialize`'s: the two word it differently (`pro`, `Claude Pro`),
    /// and only `get_usage` says it in a form documented as a fixed set.
    pub fn from_usage(usage: &Usage) -> Self {
        let plan = usage.subscription_type.as_deref().and_then(plan_name);
        match usage.rate_limits.as_ref() {
            Some(limits) if usage.rate_limits_available => Self {
                available: true,
                plan,
                windows: windows(limits),
            },
            _ => Self {
                plan,
                ..Self::unavailable()
            },
        }
    }
}

/// `pro` as `Claude Pro`; a kind this does not know, capitalised the same
/// way.
fn plan_name(kind: &str) -> Option<String> {
    let kind = kind.trim();
    let name = match kind {
        "" => return None,
        "pro" => "Pro".to_owned(),
        "max" => "Max".to_owned(),
        "team" => "Team".to_owned(),
        "enterprise" => "Enterprise".to_owned(),
        other => {
            let mut chars = other.chars();
            let first = chars.next()?;
            first.to_uppercase().chain(chars).collect()
        }
    };
    Some(format!("Claude {name}"))
}

/// The windows to show, in order. The headline goes first: a reached limit
/// that refuses every request (the session or the week; the later reset if
/// both, an unknown one counting as later), else the session (`five_hour`)
/// if there is one, else the week (`seven_day`), else whichever comes
/// first. A reached per-model limit does not lead: other models still work.
/// `seven_day_oauth_apps` is left out: it counts third-party apps signed in
/// with the plan, which oneiric (driving `claude` itself) never uses, and
/// Claude Code's own `/usage` does not show it either.
fn windows(limits: &RateLimits) -> Vec<PlanWindow> {
    let keyed = [
        ("five_hour", "Session", &limits.five_hour),
        ("seven_day", "Weekly", &limits.seven_day),
        ("seven_day_opus", "Weekly · Opus", &limits.seven_day_opus),
        (
            "seven_day_sonnet",
            "Weekly · Sonnet",
            &limits.seven_day_sonnet,
        ),
    ]
    .into_iter()
    .filter_map(|(id, label, window)| {
        let UsageWindow {
            utilization,
            resets_at,
            ..
        } = window.as_ref()?;
        plan_window(id, label, *utilization, resets_at.as_deref())
    });
    let scoped = limits.model_scoped.iter().flatten().filter_map(|model| {
        plan_window(
            &model.display_name,
            &model.display_name,
            model.utilization,
            model.resets_at.as_deref(),
        )
    });
    let mut windows: Vec<PlanWindow> = keyed.chain(scoped).collect();
    let blocking = windows
        .iter()
        .enumerate()
        .filter(|(_, window)| {
            window.status == WindowStatus::Limited
                && matches!(window.id.as_str(), "five_hour" | "seven_day")
        })
        // `None` (unknown) sorts after every known reset.
        .max_by_key(|(_, window)| window.resets_at_ms.unwrap_or(u64::MAX))
        .map(|(at, _)| at);
    if let Some(at) = blocking {
        let headline = windows.remove(at);
        windows.insert(0, headline);
    }
    windows
}

/// A window, unless its utilization is unknown. `get_usage` gives it from 0
/// to 100, and no warning state: reached at 100, else allowed (the client
/// colours the meter by how full it is).
fn plan_window(
    id: &str,
    label: &str,
    utilization: Option<f64>,
    resets_at: Option<&str>,
) -> Option<PlanWindow> {
    let utilization = utilization?;
    Some(PlanWindow {
        id: id.to_owned(),
        label: label.to_owned(),
        used_percent: utilization.clamp(0., 100.) as f32,
        resets_at_ms: resets_at.and_then(epoch_ms),
        status: if utilization >= 100. {
            WindowStatus::Limited
        } else {
            WindowStatus::Allowed
        },
    })
}

/// An ISO 8601 instant as milliseconds since the Unix epoch; `None` if it
/// does not parse or is before the epoch.
fn epoch_ms(iso: &str) -> Option<u64> {
    let instant: jiff::Timestamp = iso.parse().ok()?;
    u64::try_from(instant.as_millisecond()).ok()
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::replay;

    fn usage(answer: Value) -> Usage {
        Usage::decode(answer).unwrap()
    }

    fn window(utilization: f64) -> Value {
        json!({"utilization": utilization, "resets_at": "2026-12-22T08:00:00.000Z"})
    }

    /// A signed-in answer with these `rate_limits`.
    fn limits(rate_limits: Value) -> PlanUsage {
        PlanUsage::from_usage(&usage(json!({
            "subscription_type": "pro",
            "rate_limits_available": true,
            "rate_limits": rate_limits,
        })))
    }

    fn ids(plan: &PlanUsage) -> Vec<&str> {
        plan.windows.iter().map(|w| w.id.as_str()).collect()
    }

    fn labels(plan: &PlanUsage) -> Vec<&str> {
        plan.windows.iter().map(|w| w.label.as_str()).collect()
    }

    #[test]
    fn every_window_is_named_and_the_session_comes_first() {
        let plan = limits(json!({
            "five_hour": window(42.),
            "seven_day": window(12.),
            "seven_day_opus": window(5.),
            "seven_day_sonnet": window(7.),
            "model_scoped": [{"display_name": "Fable", "utilization": 3}],
        }));
        assert!(plan.available);
        assert_eq!(
            ids(&plan),
            [
                "five_hour",
                "seven_day",
                "seven_day_opus",
                "seven_day_sonnet",
                "Fable"
            ]
        );
        assert_eq!(
            labels(&plan),
            [
                "Session",
                "Weekly",
                "Weekly · Opus",
                "Weekly · Sonnet",
                "Fable"
            ]
        );
    }

    #[test]
    fn without_a_session_window_the_weekly_one_leads() {
        let plan = limits(json!({
            "five_hour": null,
            "seven_day_sonnet": window(7.),
            "seven_day": window(12.),
        }));
        assert_eq!(ids(&plan), ["seven_day", "seven_day_sonnet"]);
    }

    /// A spent week refuses every request whatever the session says, so
    /// it leads: the meter must not show a calm session share then.
    #[test]
    fn a_reached_limit_that_blocks_everything_leads() {
        let reached = |resets_at: &str| json!({"utilization": 100, "resets_at": resets_at});
        let plan = limits(json!({
            "five_hour": window(20.),
            "seven_day": reached("2026-12-22T08:00:00Z"),
        }));
        assert_eq!(ids(&plan), ["seven_day", "five_hour"]);
        // Both reached: work resumes only when the later one resets.
        let plan = limits(json!({
            "five_hour": reached("2026-12-19T13:00:00Z"),
            "seven_day": reached("2026-12-22T08:00:00Z"),
        }));
        assert_eq!(ids(&plan), ["seven_day", "five_hour"]);
        let plan = limits(json!({
            "five_hour": reached("2026-12-23T13:00:00Z"),
            "seven_day": reached("2026-12-22T08:00:00Z"),
        }));
        assert_eq!(ids(&plan), ["five_hour", "seven_day"]);
        // An unknown reset may be the later one.
        let plan = limits(json!({
            "five_hour": {"utilization": 100},
            "seven_day": reached("2026-12-22T08:00:00Z"),
        }));
        assert_eq!(ids(&plan), ["five_hour", "seven_day"]);
    }

    /// A spent per-model limit leaves the other models working: the
    /// session still leads.
    #[test]
    fn a_reached_model_limit_does_not_lead() {
        let plan = limits(json!({
            "five_hour": window(20.),
            "seven_day_opus": window(100.),
            "model_scoped": [{"display_name": "Fable", "utilization": 100}],
        }));
        assert_eq!(ids(&plan), ["five_hour", "seven_day_opus", "Fable"]);
    }

    #[test]
    fn with_neither_the_first_window_leads() {
        let plan = limits(json!({
            "model_scoped": [
                {"display_name": "Fable", "utilization": 3},
                {"display_name": "Haiku", "utilization": 1},
            ],
            "seven_day_opus": window(5.),
        }));
        assert_eq!(ids(&plan), ["seven_day_opus", "Fable", "Haiku"]);
    }

    #[test]
    fn null_windows_and_null_utilization_are_skipped() {
        let plan = limits(json!({
            "five_hour": {"utilization": null, "utilization_precise": null, "resets_at": null},
            "seven_day": window(12.),
            "seven_day_opus": null,
            "model_scoped": [{"display_name": "Fable", "utilization": null}],
        }));
        assert_eq!(ids(&plan), ["seven_day"]);
    }

    #[test]
    fn the_oauth_apps_window_is_left_out() {
        let plan = limits(json!({
            "seven_day": window(12.),
            "seven_day_oauth_apps": window(50.),
        }));
        assert_eq!(ids(&plan), ["seven_day"]);
    }

    #[test]
    fn utilization_is_clamped_and_limited_at_one_hundred() {
        let plan = limits(json!({
            "five_hour": window(100.),
            "seven_day": window(130.),
            "seven_day_opus": window(-4.),
            "seven_day_sonnet": window(99.9),
        }));
        let shown: Vec<(f32, WindowStatus)> = plan
            .windows
            .iter()
            .map(|w| (w.used_percent, w.status))
            .collect();
        assert_eq!(
            shown,
            [
                (100., WindowStatus::Limited),
                (100., WindowStatus::Limited),
                (0., WindowStatus::Allowed),
                (99.9, WindowStatus::Allowed),
            ]
        );
    }

    #[test]
    fn resets_are_milliseconds_and_unreadable_ones_are_none() {
        let plan = limits(json!({
            "five_hour": {"utilization": 1, "resets_at": "2026-12-18T23:00:00.000Z"},
            "seven_day": {"utilization": 1, "resets_at": "next tuesday"},
            "seven_day_opus": {"utilization": 1, "resets_at": "1969-12-31T00:00:00Z"},
            "seven_day_sonnet": {"utilization": 1},
            "model_scoped": [{"display_name": "Fable", "utilization": 1,
                              "resets_at": "2026-12-19T01:00:00+02:00"}],
        }));
        let resets: Vec<Option<u64>> = plan.windows.iter().map(|w| w.resets_at_ms).collect();
        assert_eq!(
            resets,
            [
                Some(1_797_634_800_000),
                None,
                None,
                None,
                Some(1_797_634_800_000)
            ]
        );
    }

    #[test]
    fn the_plan_is_named_from_get_usage() {
        let plan = |kind: Value| {
            PlanUsage::from_usage(&usage(json!({
                "subscription_type": kind, "rate_limits_available": false
            })))
            .plan
        };
        assert_eq!(plan(json!("pro")).as_deref(), Some("Claude Pro"));
        assert_eq!(plan(json!("max")).as_deref(), Some("Claude Max"));
        assert_eq!(plan(json!("team")).as_deref(), Some("Claude Team"));
        assert_eq!(
            plan(json!("enterprise")).as_deref(),
            Some("Claude Enterprise")
        );
        assert_eq!(plan(json!("ultra")).as_deref(), Some("Claude Ultra"));
        assert_eq!(plan(json!(null)), None);
        assert_eq!(plan(json!("")), None);
    }

    #[test]
    fn without_plan_limits_nothing_is_available() {
        // An API key: no limits.
        let api_key = PlanUsage::from_usage(&usage(json!({
            "subscription_type": null, "rate_limits_available": false, "rate_limits": null
        })));
        assert_eq!(api_key, PlanUsage::unavailable());
        // Limits said to be available but not sent.
        let missing = PlanUsage::from_usage(&usage(json!({
            "subscription_type": "max", "rate_limits_available": true, "rate_limits": null
        })));
        assert!(!missing.available);
        assert!(missing.windows.is_empty());
        assert_eq!(missing.plan.as_deref(), Some("Claude Max"));
        // Limits sent but said not to apply.
        let refused = PlanUsage::from_usage(&usage(json!({
            "rate_limits_available": false, "rate_limits": {"five_hour": window(3.)}
        })));
        assert!(!refused.available);
        assert!(refused.windows.is_empty());
    }

    /// The answer in `fixtures/claude-code/synthetic/get-usage.jsonl`.
    #[test]
    fn the_synthetic_get_usage_answer() {
        let answer = replay::load("synthetic", "get-usage", 0)
            .into_iter()
            .find_map(|step| {
                let replay::Step::Out(line) = step else {
                    return None;
                };
                let line: Value = serde_json::from_str(&line).unwrap();
                let response = &line["response"];
                (response["request_id"] == "req_2").then(|| response["response"].clone())
            })
            .unwrap();
        let plan = PlanUsage::from_usage(&usage(answer));
        let epoch_2000 = Some(946_684_800_000);
        assert_eq!(
            plan,
            PlanUsage {
                available: true,
                plan: Some("Claude Pro".into()),
                windows: vec![
                    PlanWindow {
                        id: "five_hour".into(),
                        label: "Session".into(),
                        used_percent: 0.,
                        resets_at_ms: epoch_2000,
                        status: WindowStatus::Allowed,
                    },
                    PlanWindow {
                        id: "seven_day".into(),
                        label: "Weekly".into(),
                        used_percent: 0.,
                        resets_at_ms: epoch_2000,
                        status: WindowStatus::Allowed,
                    },
                    PlanWindow {
                        id: "seven_day_sonnet".into(),
                        label: "Weekly · Sonnet".into(),
                        used_percent: 0.,
                        resets_at_ms: None,
                        status: WindowStatus::Allowed,
                    },
                ],
            }
        );
    }
}
