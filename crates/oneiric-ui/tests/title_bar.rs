//! The title bar's menus and the command palette its search box opens,
//! driven through GPUI's real input dispatch in a test window.
//!
//! The test subscribes to the view's events and only records them; the same
//! view against a real daemon is covered by
//! `crates/oneiric/tests/click_through.rs`.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use gpui::{Entity, TestAppContext, VisualTestContext};
use oneiric_protocol::ThreadId;
use oneiric_ui::elements::selector;
use oneiric_ui::test_support::{click, open};
use oneiric_ui::view_model::{Selection, WorkspaceModel};
use oneiric_ui::views::{WorkspaceView, app_menus};

fn named(selector: String) -> &'static str {
    selector.leak()
}

fn selection(view: &Entity<WorkspaceView>, cx: &mut VisualTestContext) -> Selection {
    cx.update(|_, cx| view.read(cx).model().selection())
}

/// The menus the app sets are the ones the title bar shows, and their
/// items act on the workspace.
#[gpui::test]
fn the_view_menu_hides_the_sidebar(cx: &mut TestAppContext) {
    cx.update(|cx| cx.set_menus(app_menus()));
    let (view, _recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());
    for menu in ["File", "Edit", "View", "Thread"] {
        assert!(
            cx.debug_bounds(named(selector::menu(menu))).is_some(),
            "{menu}"
        );
    }

    // Command palette, then Toggle sidebar.
    click(cx, named(selector::menu("View")));
    cx.simulate_keystrokes("down down enter");
    cx.run_until_parked();

    assert!(!cx.update(|_, cx| view.read(cx).model().sidebar_open()));
}

/// Ctrl+K opens the palette; typing finds a thread and Enter shows it.
#[gpui::test]
fn the_palette_finds_a_thread(cx: &mut TestAppContext) {
    let (view, _recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());

    click(cx, selector::SEARCH_BOX);
    cx.simulate_input("groups threads");
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    assert_eq!(selection(&view, cx), Selection::Thread(ThreadId::new(2)));
}

/// A command chosen in the palette runs as its menu item would.
#[gpui::test]
fn the_palette_runs_a_command(cx: &mut TestAppContext) {
    let (view, _recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());
    click(cx, named(selector::thread_row(ThreadId::new(2))));

    cx.simulate_keystrokes("ctrl-k");
    cx.run_until_parked();
    cx.simulate_input("toggle right");
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    assert!(!cx.update(|_, cx| view.read(cx).model().right_panel_open()));
}
