//! Deleting from a row's context menu or with Del, driven through GPUI's
//! real input dispatch in a test window: a dialog says what goes and what
//! stays, focus starts on Cancel (so Enter never deletes), and only its
//! delete button sends the command.
//!
//! The test subscribes to the view's events and only records them; the same
//! view against a real daemon is covered by
//! `crates/oneiric/tests/click_through.rs`.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use gpui::{
    KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, MouseButton, TestAppContext, VisualTestContext,
};
use oneiric_protocol::{ProjectId, ThreadId, WireCommand};
use oneiric_ui::elements::selector;
use oneiric_ui::test_support::{click, open};
use oneiric_ui::view_model::WorkspaceModel;

/// GPUI finds debug selectors by `&'static str`; the sidebar's are made
/// from ids.
fn named(selector: String) -> &'static str {
    selector.leak()
}

/// Press and release `key` as a keyboard does: buttons act on the release.
fn press(cx: &mut VisualTestContext, key: &'static str) {
    let keystroke = Keystroke::parse(key).unwrap();
    cx.simulate_event(KeyDownEvent {
        keystroke: keystroke.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    cx.simulate_event(KeyUpEvent { keystroke });
    cx.run_until_parked();
}

fn dialog_open(cx: &mut VisualTestContext) -> bool {
    cx.debug_bounds(selector::DELETE_CONFIRM).is_some()
}

/// Open the row's context menu and choose its last item, Delete….
fn delete_from_menu(cx: &mut VisualTestContext, selector: String) {
    let row = cx.debug_bounds(named(selector)).unwrap();
    cx.simulate_mouse_down(row.center(), MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(row.center(), MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    // Rename, Archive, then (past the separator) Delete….
    cx.simulate_keystrokes("up enter");
    cx.run_until_parked();
}

#[gpui::test]
fn enter_in_the_delete_dialog_cancels(cx: &mut TestAppContext) {
    let (_view, recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());
    cx.update(|window, _| window.activate_window());
    delete_from_menu(cx, selector::thread_row(ThreadId::new(2)));
    assert!(dialog_open(cx));

    press(cx, "enter");

    assert!(recorder.sent().is_empty(), "Enter must not delete");
    assert!(!dialog_open(cx));
}

#[gpui::test]
fn del_on_the_selected_thread_deletes_it_once_confirmed(cx: &mut TestAppContext) {
    let (_view, recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());
    click(cx, named(selector::thread_row(ThreadId::new(3))));
    cx.simulate_keystrokes("delete");
    cx.run_until_parked();
    assert!(dialog_open(cx));
    assert!(recorder.sent().is_empty(), "nothing before it is confirmed");

    click(cx, selector::DELETE_CONFIRM);

    assert_eq!(
        recorder.sent(),
        [WireCommand::DeleteThread {
            child_ids: Vec::new(),
            thread_id: ThreadId::new(3)
        }]
    );
    assert!(!dialog_open(cx));
}

#[gpui::test]
fn a_projects_delete_names_the_threads_it_showed(cx: &mut TestAppContext) {
    let (_view, recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());
    delete_from_menu(
        cx,
        selector::group_row(oneiric_ui::view_model::Group::Project(ProjectId::new(1))),
    );
    click(cx, selector::DELETE_CONFIRM);
    assert_eq!(
        recorder.sent(),
        [WireCommand::DeleteProject {
            project_id: ProjectId::new(1),
            thread_ids: vec![ThreadId::new(4), ThreadId::new(1)],
        }]
    );
}

#[gpui::test]
fn cancel_sends_nothing(cx: &mut TestAppContext) {
    let (_view, recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());
    delete_from_menu(cx, selector::thread_row(ThreadId::new(4)));
    click(cx, selector::DELETE_CANCEL);
    assert!(recorder.sent().is_empty());
    assert!(!dialog_open(cx));
}

/// A cancelled dialog leaves Del working: it asks again.
#[gpui::test]
fn del_asks_again_after_a_cancel(cx: &mut TestAppContext) {
    let (_view, recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());
    cx.update(|window, _| window.activate_window());
    click(cx, named(selector::thread_row(ThreadId::new(3))));
    cx.simulate_keystrokes("delete");
    cx.run_until_parked();
    press(cx, "enter");
    assert!(!dialog_open(cx));

    click(cx, named(selector::thread_row(ThreadId::new(3))));
    cx.simulate_keystrokes("delete");
    cx.run_until_parked();
    assert!(dialog_open(cx), "Del asks again");
    click(cx, selector::DELETE_CONFIRM);
    assert_eq!(
        recorder.sent(),
        [WireCommand::DeleteThread {
            child_ids: Vec::new(),
            thread_id: ThreadId::new(3)
        }]
    );
}

/// From the keyboard: Tab moves from Cancel to the delete button, and
/// Enter there deletes.
#[gpui::test]
fn tab_then_enter_deletes(cx: &mut TestAppContext) {
    let (_view, recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());
    cx.update(|window, _| window.activate_window());
    click(cx, named(selector::thread_row(ThreadId::new(3))));
    cx.simulate_keystrokes("delete");
    cx.run_until_parked();
    press(cx, "tab");
    press(cx, "enter");
    assert_eq!(
        recorder.sent(),
        [WireCommand::DeleteThread {
            child_ids: Vec::new(),
            thread_id: ThreadId::new(3)
        }]
    );
    assert!(!dialog_open(cx));
}

/// Del deletes the selected thread only: with a new thread being written
/// in a project, it does nothing (the project's menu still deletes it).
#[gpui::test]
fn del_on_a_draft_deletes_nothing(cx: &mut TestAppContext) {
    let (_view, recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());
    click(
        cx,
        named(selector::new_thread_in(
            oneiric_ui::view_model::Group::Project(ProjectId::new(1)),
        )),
    );
    // The composer has focus and takes Del itself; give the workspace focus.
    click(
        cx,
        named(selector::group_row(oneiric_ui::view_model::Group::Project(
            ProjectId::new(2),
        ))),
    );
    click(
        cx,
        named(selector::group_row(oneiric_ui::view_model::Group::Project(
            ProjectId::new(2),
        ))),
    );
    cx.simulate_keystrokes("delete");
    cx.run_until_parked();
    assert!(!dialog_open(cx));
    assert!(recorder.sent().is_empty());
}
