//! The workspace's left sidebar, driven through GPUI's real input dispatch
//! in a test window: projects head their threads, a header collapses its
//! group, `+` starts a thread in that project, and a thread shows in the
//! centre when clicked.
//!
//! The test subscribes to the view's events and only records them; the same
//! view against a real daemon is covered by
//! `crates/oneiric/tests/click_through.rs`.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use gpui::{TestAppContext, VisualTestContext};
use oneiric_protocol::{ProjectId, ThreadId, WireCommand};
use oneiric_ui::elements::selector;
use oneiric_ui::test_support::{click, open};
use oneiric_ui::view_model::{Center, Group, Selection, WorkspaceModel};

/// GPUI finds debug selectors by `&'static str`; the sidebar's are made
/// from ids.
fn named(selector: String) -> &'static str {
    selector.leak()
}

fn painted(cx: &mut VisualTestContext, selector: String) -> bool {
    cx.debug_bounds(named(selector)).is_some()
}

#[gpui::test]
fn plus_on_a_project_starts_a_thread_in_it(cx: &mut TestAppContext) {
    let (view, recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());

    click(
        cx,
        named(selector::new_thread_in(Group::Project(ProjectId::new(2)))),
    );
    // The composer has focus: typing goes straight in.
    cx.simulate_input("Port the sidebar");
    cx.simulate_keystrokes("enter");

    assert_eq!(
        recorder.sent(),
        [WireCommand::CreateThread {
            title: "Port the sidebar".into(),
            project_id: Some(ProjectId::new(2)),
        }]
    );
    // `+` does not collapse the project it sits on.
    assert!(painted(cx, selector::thread_row(ThreadId::new(2))));
    assert_eq!(
        cx.update(|_, cx| view.read(cx).model().selection()),
        Selection::Draft(Group::Project(ProjectId::new(2)))
    );
}

#[gpui::test]
fn clicking_a_project_collapses_and_expands_its_threads(cx: &mut TestAppContext) {
    let (_view, _recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());
    assert!(painted(cx, selector::thread_row(ThreadId::new(4))));

    click(
        cx,
        named(selector::group_row(Group::Project(ProjectId::new(1)))),
    );
    assert!(!painted(cx, selector::thread_row(ThreadId::new(4))));
    assert!(!painted(cx, selector::thread_row(ThreadId::new(1))));
    assert!(
        painted(cx, selector::thread_row(ThreadId::new(2))),
        "other projects stay"
    );

    click(
        cx,
        named(selector::group_row(Group::Project(ProjectId::new(1)))),
    );
    assert!(painted(cx, selector::thread_row(ThreadId::new(4))));
}

#[gpui::test]
fn clicking_a_thread_shows_it_instead_of_the_composer(cx: &mut TestAppContext) {
    let (view, recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());
    assert!(cx.debug_bounds(selector::COMPOSER_INPUT).is_some());

    click(cx, named(selector::thread_row(ThreadId::new(2))));

    assert_eq!(
        cx.update(|_, cx| view.read(cx).model().center()),
        Center::Thread {
            title: "Read how the sidebar groups threads".into(),
            project: "the-zed".into(),
        }
    );
    assert!(cx.debug_bounds(selector::COMPOSER_INPUT).is_none());
    assert!(recorder.sent().is_empty());
}

/// The "Add project" button opens the platform's folder dialog; what it
/// picks is sent as is, for the daemon to validate and name.
#[gpui::test]
fn adding_a_project_sends_its_folder(cx: &mut TestAppContext) {
    let (view, recorder, cx) = open(cx, WorkspaceModel::fixture(0));
    assert!(cx.debug_bounds(selector::ADD_PROJECT_BUTTON).is_some());

    cx.update(|_, cx| view.update(cx, |view, cx| view.add_project("C:\\work\\app", cx)));

    assert_eq!(
        recorder.sent(),
        [WireCommand::CreateProject {
            root: "C:\\work\\app".into(),
            name: None,
        }]
    );
}

/// The toolbar's button collapses the sidebar; while it is collapsed the
/// centre's toolbar offers the same button to bring it back.
#[gpui::test]
fn the_sidebar_collapses_and_comes_back(cx: &mut TestAppContext) {
    let (view, _recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());
    let toggle_x =
        |cx: &mut VisualTestContext| cx.debug_bounds(selector::SIDEBAR_TOGGLE).unwrap().origin.x;
    let in_sidebar = toggle_x(cx);

    click(cx, selector::SIDEBAR_TOGGLE);
    assert!(!cx.update(|_, cx| view.read(cx).model().sidebar_open()));
    assert!(!painted(cx, selector::thread_row(ThreadId::new(4))));
    assert!(cx.debug_bounds(selector::ADD_PROJECT_BUTTON).is_none());
    // Now at the start of the centre's toolbar, at the window's left edge.
    assert!(toggle_x(cx) < in_sidebar, "the expand button did not move");

    click(cx, selector::SIDEBAR_TOGGLE);
    assert!(cx.update(|_, cx| view.read(cx).model().sidebar_open()));
    assert!(painted(cx, selector::thread_row(ThreadId::new(4))));
    assert_eq!(toggle_x(cx), in_sidebar);
}
