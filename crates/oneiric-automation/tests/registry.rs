#![cfg(debug_assertions)]
//! The element registry as the driver sees it: every tagged element with
//! its tag and the visible part of its bounds, once installed as the layout
//! observer. These also assert `oneiric-ui`'s side of the observer (which
//! elements it reports, and the clipping to the content mask); they live
//! here because the registry does.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use gpui::{
    Bounds, Pixels, Role, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point, px,
};
use oneiric_automation::registry::{self, ElementRegistry};
use oneiric_ui::elements::selector;
use oneiric_ui::test_support::open;
use oneiric_ui::view_model::ThreadListModel;

#[gpui::test]
fn every_tagged_element_is_recorded_with_its_tag_and_bounds(cx: &mut TestAppContext) {
    assert!(registry::install());
    let (_view, _recorder, cx) = open(cx, ThreadListModel::fixture(2));
    cx.run_until_parked();

    let elements = cx.update(|_, cx| cx.global::<ElementRegistry>().elements().to_vec());
    for (name, role, label) in [
        (selector::STATUS_LINE, Role::Status, "2 threads"),
        (
            selector::COMPOSER_INPUT,
            Role::TextInput,
            "New thread title",
        ),
        (selector::NEW_THREAD_BUTTON, Role::Button, "New thread"),
        (
            "thread-row-1",
            Role::ListItem,
            "Thread 1: refactor the session state machine",
        ),
        (
            "thread-row-2",
            Role::ListItem,
            "Thread 2: refactor the session state machine",
        ),
    ] {
        let element = elements
            .iter()
            .find(|element| element.selector() == name)
            .unwrap_or_else(|| panic!("{name} missing from {elements:?}"));
        assert_eq!(element.tag.role, role, "{name}");
        assert_eq!(element.tag.label, label, "{name}");
        assert_eq!(Some(element.bounds), cx.debug_bounds(name), "{name}");
    }
}

fn recorded_bounds(cx: &mut VisualTestContext, name: &str) -> Option<Bounds<Pixels>> {
    cx.update(|_, cx| {
        cx.global::<ElementRegistry>()
            .find(name)
            .map(|element| element.bounds)
    })
}

#[gpui::test]
fn a_row_scrolled_under_the_list_edge_is_recorded_by_its_visible_part(cx: &mut TestAppContext) {
    // A click aims at the centre of the recorded bounds, so they must be the
    // part of the row that is visible, not its full layout bounds.
    assert!(registry::install());
    let (_view, _recorder, cx) = open(cx, ThreadListModel::fixture(100));
    let before = recorded_bounds(cx, &selector::thread_row(1)).unwrap();
    let list_top = before.origin.y;

    cx.simulate_event(ScrollEvent {
        position: before.center(),
        delta: ScrollDelta::Pixels(point(px(0.0), px(-10.0))),
        ..Default::default()
    });

    let full = cx.debug_bounds("thread-row-1").unwrap();
    assert!(full.origin.y < list_top, "row 1 is not clipped: {full:?}");
    let visible = recorded_bounds(cx, &selector::thread_row(1)).unwrap();
    assert_eq!(visible.origin.y, list_top);
    assert_eq!(visible.bottom(), full.bottom());
    assert_eq!(visible.size.width, full.size.width);
}
