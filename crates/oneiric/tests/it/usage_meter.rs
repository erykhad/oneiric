//! The status bar's usage meter in the real app (`AppView`, the connection
//! thread, the protocol client) against an in-process daemon (`TestDaemon`)
//! whose plan usage comes from a fake, never the real `claude`, through
//! `oneiric::test_support`.

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use gpui::TestAppContext;
use oneiric::test_support::{Daemon, open_app, wait_until};
use oneiric_server::test_support::{FakeUsage, PlanUsage, PlanWindow, WindowStatus};
use oneiric_ui::elements::selector;

fn plan(percent: f32) -> PlanUsage {
    PlanUsage {
        available: true,
        plan: Some("Claude Pro".into()),
        windows: vec![PlanWindow {
            id: "five_hour".into(),
            label: "Session".into(),
            used_percent: percent,
            resets_at_ms: None,
            status: WindowStatus::Allowed,
        }],
    }
}

#[gpui::test]
fn the_meter_shows_the_plan_usage_once_it_arrives(cx: &mut TestAppContext) {
    let usage = FakeUsage::new(plan(38.));
    let daemon = Daemon::start_with_usage(usage.clone());
    let (view, cx) = open_app(cx, &daemon);

    wait_until(cx, &view, "the usage meter", |view| {
        view.model().usage_meter().map(|meter| meter.label) == Some("38%".into())
    });
    assert!(
        cx.debug_bounds(selector::USAGE_METER).is_some(),
        "meter not painted"
    );

    usage.set(Ok(plan(81.)));
    wait_until(cx, &view, "the new usage", |view| {
        view.model().usage_meter().map(|meter| meter.label) == Some("81%".into())
    });
}

#[gpui::test]
fn without_plan_limits_there_is_no_meter(cx: &mut TestAppContext) {
    let daemon = Daemon::start_with_usage(FakeUsage::new(PlanUsage::unavailable()));
    let (view, cx) = open_app(cx, &daemon);

    wait_until(cx, &view, "the usage", |view| {
        view.model().usage().is_some()
    });
    assert_eq!(cx.update(|_, cx| view.read(cx).model().usage_meter()), None);
    assert!(cx.debug_bounds(selector::USAGE_METER).is_none());
}
