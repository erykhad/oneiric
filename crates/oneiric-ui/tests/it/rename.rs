//! Renaming a project or thread in its sidebar row, driven through GPUI's
//! real input dispatch in a test window: F2 or the row's context menu opens
//! the name in a field, Enter sends the rename, Esc or leaving the field
//! cancels it.
//!
//! The test subscribes to the view's events and only records them; the same
//! view against a real daemon is covered by
//! `crates/oneiric/tests/it/click_through.rs`.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use gpui::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext};
use oneiric_protocol::{ProjectId, ThreadId, WireCommand};
use oneiric_ui::elements::selector;
use oneiric_ui::test_support::{click, open};
use oneiric_ui::theme::TextSize;
use oneiric_ui::view_model::{Group, Target, WorkspaceModel};
use oneiric_ui::views::WorkspaceView;

/// GPUI finds debug selectors by `&'static str`; the sidebar's are made
/// from ids.
fn named(selector: String) -> &'static str {
    selector.leak()
}

fn renaming(view: &Entity<WorkspaceView>, cx: &mut VisualTestContext) -> Option<Target> {
    cx.update(|_, cx| view.read(cx).model().renaming())
}

fn rename_text(view: &Entity<WorkspaceView>, cx: &mut VisualTestContext) -> String {
    cx.update(|_, cx| view.read(cx).rename_text(cx))
}

fn field_shown(cx: &mut VisualTestContext) -> bool {
    cx.debug_bounds(selector::RENAME_INPUT).is_some()
}

/// A thread's row shows a rename button on hover; it opens the name in
/// the row, as F2 does.
#[gpui::test]
fn a_threads_rename_button_opens_its_name(cx: &mut TestAppContext) {
    let (view, _recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());

    click(cx, named(selector::rename_thread(ThreadId::new(2))));

    assert_eq!(renaming(&view, cx), Some(Target::Thread(ThreadId::new(2))));
    assert!(field_shown(cx));
    assert_eq!(
        rename_text(&view, cx),
        "Read how the sidebar groups threads"
    );
}

#[gpui::test]
fn f2_renames_the_selected_thread_and_enter_sends_it(cx: &mut TestAppContext) {
    let (view, recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());
    click(cx, named(selector::thread_row(ThreadId::new(2))));

    cx.simulate_keystrokes("f2");
    assert_eq!(renaming(&view, cx), Some(Target::Thread(ThreadId::new(2))));
    assert!(field_shown(cx));
    assert_eq!(
        rename_text(&view, cx),
        "Read how the sidebar groups threads"
    );
    // The name is selected and the field focused: typing replaces it.
    cx.simulate_input("Grouping in Zed");
    cx.simulate_keystrokes("enter");

    assert_eq!(
        recorder.sent(),
        [WireCommand::RenameThread {
            thread_id: ThreadId::new(2),
            title: "Grouping in Zed".into(),
        }]
    );
    assert_eq!(renaming(&view, cx), None);
    assert!(!field_shown(cx));
}

#[gpui::test]
fn f2_while_writing_a_thread_in_a_project_renames_the_project(cx: &mut TestAppContext) {
    let (view, recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());
    click(
        cx,
        named(selector::new_thread_in(Group::Project(ProjectId::new(1)))),
    );

    cx.simulate_keystrokes("f2");
    assert_eq!(
        renaming(&view, cx),
        Some(Target::Project(ProjectId::new(1)))
    );
    cx.simulate_input("Oneiric app");
    cx.simulate_keystrokes("enter");

    assert_eq!(
        recorder.sent(),
        [WireCommand::RenameProject {
            project_id: ProjectId::new(1),
            name: "Oneiric app".into(),
        }]
    );
}

#[gpui::test]
fn escape_cancels_the_rename(cx: &mut TestAppContext) {
    let (view, recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());
    click(cx, named(selector::thread_row(ThreadId::new(3))));
    cx.simulate_keystrokes("f2");
    cx.simulate_input("Something else");

    cx.simulate_keystrokes("escape");

    assert_eq!(renaming(&view, cx), None);
    assert!(!field_shown(cx));
    assert!(recorder.sent().is_empty());
}

/// Leaving the field (clicking another row) cancels, as Esc does: only
/// Enter sends a name, so a half-typed one is never sent by a stray click.
#[gpui::test]
fn leaving_the_field_cancels_the_rename(cx: &mut TestAppContext) {
    let (view, recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());
    // GPUI tells a field it lost focus only in the active window.
    cx.update(|window, _| window.activate_window());
    click(cx, named(selector::thread_row(ThreadId::new(3))));
    cx.simulate_keystrokes("f2");
    cx.simulate_input("Release notes");

    click(cx, named(selector::thread_row(ThreadId::new(2))));

    assert!(recorder.sent().is_empty());
    assert_eq!(renaming(&view, cx), None);
    assert!(!field_shown(cx));
}

#[gpui::test]
fn a_rows_context_menu_renames_it(cx: &mut TestAppContext) {
    let (view, recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());
    // In the active window, so the menu closing could take focus from the
    // field (and end the rename) if it came back the wrong way.
    cx.update(|window, _| window.activate_window());
    let row = cx
        .debug_bounds(named(selector::group_row(Group::Project(ProjectId::new(
            2,
        )))))
        .unwrap();

    cx.simulate_mouse_down(row.center(), MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(row.center(), MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    // Rename is the menu's only item.
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();

    assert_eq!(
        renaming(&view, cx),
        Some(Target::Project(ProjectId::new(2)))
    );
    assert_eq!(rename_text(&view, cx), "the-zed");
    cx.simulate_input("zed");
    cx.simulate_keystrokes("enter");
    assert_eq!(
        recorder.sent(),
        [WireCommand::RenameProject {
            project_id: ProjectId::new(2),
            name: "zed".into(),
        }]
    );
}

/// A thread's row is two lines; its rename field takes the first, one
/// line tall, so the second (when, and what state) stays under it.
#[gpui::test]
fn a_threads_rename_field_is_one_line_tall(cx: &mut TestAppContext) {
    let (_view, _recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());
    click(cx, named(selector::rename_thread(ThreadId::new(2))));

    let field = cx.debug_bounds(selector::RENAME_INPUT).unwrap();
    assert_eq!(field.size.height, TextSize::Ui.line_height());
}
