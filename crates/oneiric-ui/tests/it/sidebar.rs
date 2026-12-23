//! The workspace's left sidebar, driven through GPUI's real input dispatch
//! in a test window: projects head their threads, a header collapses its
//! group, `+` starts a thread in that project, and a thread shows in the
//! centre when clicked.
//!
//! The test subscribes to the view's events and only records them; the same
//! view against a real daemon is covered by
//! `crates/oneiric/tests/it/click_through.rs`.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use gpui::{TestAppContext, VisualTestContext};
use oneiric_protocol::{ProjectId, ThreadId, WireCommand};
use oneiric_ui::elements::selector;
use oneiric_ui::test_support::{click, first_message, open};
use oneiric_ui::view_model::{Center, Group, RightTab, Selection, WorkspaceModel};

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
            setup: first_message("Port the sidebar"),
            issue: None,
            model: None,
            title: String::new(),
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
    let (view, recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());
    assert!(
        cx.debug_bounds(selector::ADD_PROJECT_FOOTER_BUTTON)
            .is_some()
    );

    cx.update(|_, cx| view.update(cx, |view, cx| view.add_project("C:\\work\\app", cx)));

    assert_eq!(
        recorder.sent(),
        [WireCommand::CreateProject {
            root: "C:\\work\\app".into(),
            name: None,
        }]
    );
}

/// The sidebar's footer collapses it; the status bar then offers the
/// button that brings it back, and only then.
#[gpui::test]
fn the_sidebar_collapses_and_comes_back(cx: &mut TestAppContext) {
    let (view, _recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());
    let sidebar_open =
        |cx: &mut VisualTestContext| cx.update(|_, cx| view.read(cx).model().sidebar_open());
    assert!(cx.debug_bounds(selector::SIDEBAR_TOGGLE).is_none());
    let collapse = cx.debug_bounds(selector::SIDEBAR_COLLAPSE).unwrap();

    click(cx, selector::SIDEBAR_COLLAPSE);
    // The button that brings it back is where the one that collapsed it
    // was, so the pointer can toggle without moving.
    assert_eq!(cx.debug_bounds(selector::SIDEBAR_TOGGLE).unwrap(), collapse);
    assert!(!sidebar_open(cx));
    assert!(!painted(cx, selector::thread_row(ThreadId::new(4))));
    assert!(
        cx.debug_bounds(selector::ADD_PROJECT_FOOTER_BUTTON)
            .is_none()
    );

    click(cx, selector::SIDEBAR_TOGGLE);
    assert!(sidebar_open(cx));
    assert!(painted(cx, selector::thread_row(ThreadId::new(4))));
    assert!(cx.debug_bounds(selector::SIDEBAR_TOGGLE).is_none());
}

/// The status bar's button hides the right pane and brings it back.
#[gpui::test]
fn the_right_panel_hides_and_comes_back(cx: &mut TestAppContext) {
    let (view, _recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());
    let shown =
        |cx: &mut VisualTestContext| cx.update(|_, cx| view.read(cx).model().right_panel_open());
    assert!(shown(cx));
    click(cx, selector::RIGHT_PANEL_TOGGLE);
    assert!(!shown(cx));
    click(cx, selector::RIGHT_PANEL_TOGGLE);
    assert!(shown(cx));
}

/// On the first run the sidebar says how to start, with a button that
/// adds a project.
#[gpui::test]
fn the_first_run_offers_to_add_a_project(cx: &mut TestAppContext) {
    let (view, recorder, cx) = open(cx, WorkspaceModel::fixture(0));
    assert!(
        cx.debug_bounds(selector::EMPTY_ADD_PROJECT_BUTTON)
            .is_some()
    );

    cx.update(|_, cx| view.update(cx, |view, cx| view.add_project("C:\\work\\app", cx)));
    assert_eq!(
        recorder.sent(),
        [WireCommand::CreateProject {
            root: "C:\\work\\app".into(),
            name: None,
        }]
    );
}

/// Once there is anything to list, the sidebar lists it instead.
#[gpui::test]
fn with_a_thread_there_is_no_first_run(cx: &mut TestAppContext) {
    let (_view, _recorder, cx) = open(cx, WorkspaceModel::fixture(1));
    assert!(
        cx.debug_bounds(selector::EMPTY_ADD_PROJECT_BUTTON)
            .is_none()
    );
}

/// The right pane opens on Changes; clicking History opens that tab.
#[gpui::test]
fn the_right_pane_switches_tabs(cx: &mut TestAppContext) {
    let (view, _recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());
    let tab = |cx: &mut VisualTestContext| cx.update(|_, cx| view.read(cx).model().right_tab());
    assert_eq!(tab(cx), RightTab::Changes);

    click(cx, named(selector::right_tab("History")));
    assert_eq!(tab(cx), RightTab::History);
}

/// The right pane's full-screen button hides the sidebar and centre and
/// brings them back; its More menu hides the pane.
#[gpui::test]
fn the_right_pane_goes_full_screen_and_hides_from_its_menu(cx: &mut TestAppContext) {
    let (view, _recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());
    let model = |cx: &mut VisualTestContext| cx.update(|_, cx| view.read(cx).model().clone());

    click(cx, selector::RIGHT_PANEL_FULL_SCREEN);
    assert!(model(cx).right_panel_full_screen());
    assert!(!painted(cx, selector::thread_row(ThreadId::new(4))));
    assert!(cx.debug_bounds(selector::COMPOSER_INPUT).is_none());

    click(cx, selector::RIGHT_PANEL_FULL_SCREEN);
    assert!(!model(cx).right_panel_full_screen());
    assert!(painted(cx, selector::thread_row(ThreadId::new(4))));

    // Its one item: Hide panel.
    click(cx, selector::RIGHT_PANEL_MORE);
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert!(!model(cx).right_panel_open());
}
