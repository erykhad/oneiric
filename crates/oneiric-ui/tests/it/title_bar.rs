//! The title bar's menus behind its hamburger and the command palette its
//! search box opens, driven through GPUI's real input dispatch in a test
//! window.
//!
//! The test subscribes to the view's events and only records them; the same
//! view against a real daemon is covered by
//! `crates/oneiric/tests/it/click_through.rs`.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use gpui::{Action, Entity, Focusable as _, TestAppContext, VisualTestContext};
use oneiric_protocol::{ProjectId, ThreadId};
use oneiric_ui::elements::selector;
use oneiric_ui::test_support::{click, open};
use oneiric_ui::view_model::{Group, Selection, Target, WorkspaceModel};
use oneiric_ui::views::{Delete, RenameThread, WorkspaceView, app_menus};

fn named(selector: String) -> &'static str {
    selector.leak()
}

/// Move the pointer onto the element painted with debug selector
/// `selector`.
fn hover(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} was not painted"));
    cx.simulate_mouse_move(bounds.center(), None, gpui::Modifiers::none());
    cx.run_until_parked();
}

/// Open the app's menu `name` as a person would: the hamburger opens the
/// first menu, and pointing at another name opens that one.
fn open_menu(cx: &mut VisualTestContext, name: &str) {
    click(cx, selector::APP_MENU);
    if name != "File" {
        hover(cx, named(selector::menu(name)));
    }
}

fn menu_shown(cx: &mut VisualTestContext, name: &str) -> bool {
    cx.debug_bounds(named(selector::menu(name))).is_some()
}

fn selection(view: &Entity<WorkspaceView>, cx: &mut VisualTestContext) -> Selection {
    cx.update(|_, cx| view.read(cx).model().selection())
}

/// Whether the workspace would handle `action` now: what the title-bar
/// menus grey out by, and the palette lists by.
fn available(
    view: &Entity<WorkspaceView>,
    action: &dyn Action,
    cx: &mut VisualTestContext,
) -> bool {
    cx.update(|window, cx| {
        let focus = view.read(cx).focus_handle(cx);
        window.is_action_available_in(action, &focus, cx)
    })
}

/// As in Zed's title bar, the menus hide behind a hamburger: it opens the
/// first, every menu's name shows while one is open, and they fold away
/// again once it closes.
#[gpui::test]
fn the_hamburger_shows_the_menus_while_one_is_open(cx: &mut TestAppContext) {
    cx.update(|cx| cx.set_menus(app_menus()));
    let (_view, _recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());
    assert!(cx.debug_bounds(selector::APP_MENU).is_some());
    assert!(!menu_shown(cx, "File"));
    assert!(cx.debug_bounds(selector::TITLE).is_some());

    click(cx, selector::APP_MENU);
    // They take the title's room.
    assert!(cx.debug_bounds(selector::TITLE).is_none());
    for menu in ["File", "Edit", "View", "Thread"] {
        assert!(menu_shown(cx, menu), "{menu}");
    }
    assert!(cx.debug_bounds(selector::APP_MENU).is_none());

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!menu_shown(cx, "File"));
    assert!(cx.debug_bounds(selector::APP_MENU).is_some());
    assert!(cx.debug_bounds(selector::TITLE).is_some());
}

/// The thread's branch after the title gives way to the menus too, as
/// Zed's project and branch do.
#[gpui::test]
fn the_branch_hides_while_the_menus_show(cx: &mut TestAppContext) {
    cx.update(|cx| cx.set_menus(app_menus()));
    let model = WorkspaceModel::fixture_changes("changes-list").unwrap();
    let (_view, _recorder, cx) = open(cx, model);
    assert!(cx.debug_bounds(selector::TITLE_BAR_BRANCH).is_some());

    click(cx, selector::APP_MENU);
    assert!(cx.debug_bounds(selector::TITLE_BAR_BRANCH).is_none());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.debug_bounds(selector::TITLE_BAR_BRANCH).is_some());
}

/// The menus the app sets are the ones the title bar shows, and their
/// items act on the workspace; pointing at another menu's name opens it.
#[gpui::test]
fn the_view_menu_hides_the_sidebar(cx: &mut TestAppContext) {
    cx.update(|cx| cx.set_menus(app_menus()));
    let (view, _recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());

    // Command palette, then Toggle sidebar.
    open_menu(cx, "View");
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

/// Thread › Rename and Delete thread… act on a thread alone: while a new
/// thread is being written (even in a project, which F2 renames) neither is
/// available, so the menu greys them out; with a thread shown, Rename
/// edits its name.
#[gpui::test]
fn the_thread_menu_acts_on_a_thread_alone(cx: &mut TestAppContext) {
    cx.update(|cx| cx.set_menus(app_menus()));
    let (view, _recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());

    click(
        cx,
        named(selector::new_thread_in(Group::Project(ProjectId::new(2)))),
    );
    assert!(!available(&view, &RenameThread, cx));
    assert!(!available(&view, &Delete, cx));

    click(cx, named(selector::thread_row(ThreadId::new(2))));
    assert!(available(&view, &RenameThread, cx));
    assert!(available(&view, &Delete, cx));

    // New thread, then Rename.
    open_menu(cx, "Thread");
    cx.simulate_keystrokes("down down enter");
    cx.run_until_parked();
    assert_eq!(
        cx.update(|_, cx| view.read(cx).model().renaming()),
        Some(Target::Thread(ThreadId::new(2)))
    );
}

/// Escape closes a menu switched to by pointing at it, folds the names
/// away and gives focus back to the workspace.
#[gpui::test]
fn escape_closes_a_menu_switched_to(cx: &mut TestAppContext) {
    cx.update(|cx| cx.set_menus(app_menus()));
    let (view, _recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());
    click(cx, named(selector::thread_row(ThreadId::new(2))));

    open_menu(cx, "Edit");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    assert!(!menu_shown(cx, "Edit"));
    assert!(cx.debug_bounds(selector::APP_MENU).is_some());
    assert!(
        cx.update(|window, cx| { view.read(cx).focus_handle(cx).contains_focused(window, cx) })
    );
}

/// Pressing the open menu's own name closes it, as a menu bar does, and
/// the names fold away.
#[gpui::test]
fn pressing_the_open_menu_closes_it(cx: &mut TestAppContext) {
    cx.update(|cx| cx.set_menus(app_menus()));
    let (_view, _recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());

    open_menu(cx, "File");
    click(cx, named(selector::menu("File")));

    assert!(!menu_shown(cx, "File"));
    assert!(cx.debug_bounds(selector::APP_MENU).is_some());
}

/// The search box sits over the sidebar, goes with it, and comes back as
/// wide as it was.
#[gpui::test]
fn the_search_box_follows_the_sidebar(cx: &mut TestAppContext) {
    let (_view, _recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());
    let search = cx.debug_bounds(selector::SEARCH_BOX).unwrap();
    let row = cx
        .debug_bounds(named(selector::thread_row(ThreadId::new(2))))
        .unwrap();
    assert!(search.right() <= row.right());

    click(cx, selector::SIDEBAR_COLLAPSE);
    assert!(cx.debug_bounds(selector::SEARCH_BOX).is_none());

    click(cx, selector::SIDEBAR_TOGGLE);
    assert_eq!(cx.debug_bounds(selector::SEARCH_BOX), Some(search));
}
