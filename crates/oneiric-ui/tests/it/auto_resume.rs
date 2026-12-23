//! A thread's auto-resume chosen from its context menu's submenu, driven
//! through GPUI's real input dispatch in a test window. The test records
//! the view's events; the daemon's side is `oneiric-server`'s
//! `tests/auto_resume.rs`.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use gpui::{Modifiers, MouseButton, TestAppContext};
use oneiric_protocol::{ThreadId, WireCommand};
use oneiric_ui::elements::selector;
use oneiric_ui::test_support::open;
use oneiric_ui::view_model::WorkspaceModel;

#[gpui::test]
fn a_threads_menu_chooses_its_auto_resume(cx: &mut TestAppContext) {
    let (_view, recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());
    let row = cx
        .debug_bounds(selector::thread_row(ThreadId::new(2)).leak())
        .unwrap();
    cx.simulate_mouse_down(row.center(), MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(row.center(), MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    // Rename, Archive, then (past the separator) Auto-resume, whose
    // submenu opens on its first choice, Follow setting; the next is
    // Resume at reset.
    cx.simulate_keystrokes("down down down right");
    cx.run_until_parked();
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();

    assert_eq!(
        recorder.sent(),
        [WireCommand::SetAutoResume {
            thread_id: ThreadId::new(2),
            auto_resume: Some(true),
        }]
    );
}
