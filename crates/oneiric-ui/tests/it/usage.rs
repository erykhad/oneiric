//! The status bar's usage meter, in a test window: shown only while there
//! is usage to show, at the end of the bar before the right pane's toggle.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use gpui::TestAppContext;
use oneiric_protocol::usage::WireUsageStatus;
use oneiric_ui::clock::unix_now_ms;
use oneiric_ui::elements::selector;
use oneiric_ui::test_support::open;
use oneiric_ui::view_model::{WorkspaceModel, usage};

#[gpui::test]
fn the_meter_sits_before_the_right_pane_toggle(cx: &mut TestAppContext) {
    let mut model = WorkspaceModel::fixture_with_projects();
    model.set_usage(Some(usage::fixture(
        38.,
        WireUsageStatus::Allowed,
        unix_now_ms(),
    )));
    let (_view, _recorder, cx) = open(cx, model);

    let meter = cx
        .debug_bounds(selector::USAGE_METER)
        .expect("the meter is painted");
    let toggle = cx.debug_bounds(selector::RIGHT_PANEL_TOGGLE).unwrap();
    assert!(meter.right() <= toggle.left(), "{meter:?} {toggle:?}");
    assert_eq!(meter.center().y, toggle.center().y);
}

#[gpui::test]
fn no_usage_draws_no_meter(cx: &mut TestAppContext) {
    let (_view, _recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());

    assert!(cx.debug_bounds(selector::USAGE_METER).is_none());
    assert!(cx.debug_bounds(selector::RIGHT_PANEL_TOGGLE).is_some());
}
