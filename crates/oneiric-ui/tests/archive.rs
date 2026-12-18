//! Archiving from a row's context menu, and the "Archived" group, driven
//! through GPUI's real input dispatch in a test window.
//!
//! The test subscribes to the view's events and only records them; the same
//! view against a real daemon is covered by
//! `crates/oneiric/tests/click_through.rs`.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext};
use oneiric_protocol::{ProjectId, ThreadId, WireCommand, WireThread};
use oneiric_ui::elements::selector;
use oneiric_ui::test_support::{click, open};
use oneiric_ui::view_model::WorkspaceModel;

/// GPUI finds debug selectors by `&'static str`; the sidebar's are made
/// from ids.
fn named(selector: String) -> &'static str {
    selector.leak()
}

fn painted(cx: &mut VisualTestContext, selector: String) -> bool {
    cx.debug_bounds(named(selector)).is_some()
}

/// Open the context menu of the row painted as `selector` and choose its
/// `item`th entry (1 is the first) with the keyboard.
fn choose_from_menu(cx: &mut VisualTestContext, selector: String, item: usize) {
    let row = cx.debug_bounds(named(selector)).unwrap();
    cx.simulate_mouse_down(row.center(), MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(row.center(), MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    cx.simulate_keystrokes(&vec!["down"; item].join(" "));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
}

#[gpui::test]
fn a_threads_menu_archives_it(cx: &mut TestAppContext) {
    let (_view, recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());

    // Rename, then Archive.
    choose_from_menu(cx, selector::thread_row(ThreadId::new(2)), 2);

    assert_eq!(
        recorder.sent(),
        [WireCommand::ArchiveThread {
            thread_id: ThreadId::new(2)
        }]
    );
    // The row moves only when the daemon sends it archived.
    assert!(painted(cx, selector::thread_row(ThreadId::new(2))));
}

/// A thread's row shows an archive button on hover; it sends the same
/// command as the menu.
#[gpui::test]
fn a_threads_archive_button_archives_it(cx: &mut TestAppContext) {
    let (_view, recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());

    click(cx, named(selector::archive_thread(ThreadId::new(2))));

    assert_eq!(
        recorder.sent(),
        [WireCommand::ArchiveThread {
            thread_id: ThreadId::new(2)
        }]
    );
}

#[gpui::test]
fn the_archived_group_opens_on_click_and_its_rows_unarchive(cx: &mut TestAppContext) {
    let (view, recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());
    let archived = WireThread {
        thread_id: ThreadId::new(2),
        project_id: Some(ProjectId::new(2)),
        title: "Read how the sidebar groups threads".into(),
        created_at_ms: 0,
        archived_at_ms: Some(1),
    };
    cx.update(|_, cx| view.update(cx, |view, cx| view.upsert_thread(&archived, cx)));
    cx.run_until_parked();
    assert!(
        !painted(cx, selector::thread_row(ThreadId::new(2))),
        "hidden until opened"
    );

    click(cx, selector::ARCHIVED_ROW);
    assert!(painted(cx, selector::thread_row(ThreadId::new(2))));

    choose_from_menu(cx, selector::thread_row(ThreadId::new(2)), 2);
    assert_eq!(
        recorder.sent(),
        [WireCommand::UnarchiveThread {
            thread_id: ThreadId::new(2)
        }]
    );
}
