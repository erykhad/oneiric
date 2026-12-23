//! Archiving from a row's context menu, and the archive the sidebar
//! footer's clock shows in the projects' place, driven through GPUI's real
//! input dispatch in a test window.
//!
//! The test subscribes to the view's events and only records them; the same
//! view against a real daemon is covered by
//! `crates/oneiric/tests/it/click_through.rs`.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext};
use oneiric_protocol::{ProjectId, ThreadId, WireCommand, WireThread};
use oneiric_ui::elements::selector;
use oneiric_ui::test_support::{click, first_message, open};
use oneiric_ui::view_model::{Group, Selection, WorkspaceModel};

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

/// An archived row leaves the projects; the footer's clock lists it in
/// their place, where its menu unarchives it. Once the daemon sends it
/// unarchived the archive is empty, and the projects come back.
#[gpui::test]
fn the_clock_shows_the_archive_and_its_rows_unarchive(cx: &mut TestAppContext) {
    let (view, recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());
    let archived = WireThread {
        ended_turn: None,
        created_by: None,
        context: None,
        effort: None,
        model: None,
        thread_id: ThreadId::new(2),
        project_id: Some(ProjectId::new(2)),
        title: "Read how the sidebar groups threads".into(),
        created_at_ms: 0,
        archived_at_ms: Some(1),
        status: Default::default(),
        queue: Vec::new(),
        queue_paused: false,
        retry_turns: Vec::new(),
        approvals: Vec::new(),
        auto_resume: None,
        permission_mode: None,
        worktree: None,
        git: None,
        seed: None,
        terminal: None,
    };
    cx.update(|window, cx| view.update(cx, |view, cx| view.upsert_thread(&archived, window, cx)));
    cx.run_until_parked();
    assert!(
        !painted(cx, selector::thread_row(ThreadId::new(2))),
        "hidden until the archive is shown"
    );
    assert!(painted(cx, selector::thread_row(ThreadId::new(1))));

    click(cx, selector::ARCHIVED_BUTTON);
    assert!(painted(cx, selector::thread_row(ThreadId::new(2))));
    assert!(
        !painted(cx, selector::thread_row(ThreadId::new(1))),
        "the archive takes the projects' place"
    );

    choose_from_menu(cx, selector::thread_row(ThreadId::new(2)), 2);
    assert_eq!(
        recorder.sent(),
        [WireCommand::UnarchiveThread {
            thread_id: ThreadId::new(2)
        }]
    );

    let unarchived = WireThread {
        archived_at_ms: None,
        ..archived
    };
    cx.update(|window, cx| view.update(cx, |view, cx| view.upsert_thread(&unarchived, window, cx)));
    cx.run_until_parked();
    assert!(painted(cx, selector::thread_row(ThreadId::new(1))));
    assert!(painted(cx, selector::thread_row(ThreadId::new(2))));
}

/// Starting a new thread from the menu while the archive is shown brings
/// the projects back, where the draft is.
#[gpui::test]
fn a_new_thread_leaves_the_archive(cx: &mut TestAppContext) {
    let (_view, _recorder, cx) = open(cx, WorkspaceModel::fixture_with_archived());
    assert!(!painted(cx, selector::thread_row(ThreadId::new(1))));
    // Opening the archived project's threads gives the workspace focus.
    click(
        cx,
        named(selector::group_row(Group::Project(ProjectId::new(3)))),
    );
    cx.dispatch_action(oneiric_ui::views::NewThread);
    cx.run_until_parked();
    assert!(painted(cx, selector::thread_row(ThreadId::new(1))));
}

/// A draft stays in the centre while the archive is shown; sending it
/// brings the projects back, so the new thread is not hidden behind the
/// archive when it arrives.
#[gpui::test]
fn sending_a_new_thread_leaves_the_archive(cx: &mut TestAppContext) {
    let (_view, recorder, cx) = open(cx, WorkspaceModel::fixture_with_archived());
    assert!(!painted(cx, selector::thread_row(ThreadId::new(1))));

    click(cx, selector::COMPOSER_INPUT);
    cx.simulate_input("New idea");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    assert_eq!(
        recorder.sent(),
        [WireCommand::CreateThread {
            setup: first_message("New idea"),
            issue: None,
            model: None,
            title: String::new(),
            project_id: None,
        }]
    );
    assert!(painted(cx, selector::thread_row(ThreadId::new(1))));
}

/// With everything archived the sidebar shows the first run's placeholder;
/// the clock still shows the archive.
#[gpui::test]
fn with_everything_archived_the_placeholder_shows(cx: &mut TestAppContext) {
    let (view, _recorder, cx) = open(cx, WorkspaceModel::fixture(0));
    let archived = WireThread {
        ended_turn: None,
        created_by: None,
        context: None,
        effort: None,
        model: None,
        thread_id: ThreadId::new(1),
        project_id: None,
        title: "Old idea".into(),
        created_at_ms: 0,
        archived_at_ms: Some(1),
        status: Default::default(),
        queue: Vec::new(),
        queue_paused: false,
        retry_turns: Vec::new(),
        approvals: Vec::new(),
        auto_resume: None,
        permission_mode: None,
        worktree: None,
        git: None,
        seed: None,
        terminal: None,
    };
    cx.update(|window, cx| view.update(cx, |view, cx| view.upsert_thread(&archived, window, cx)));
    cx.run_until_parked();
    assert!(
        cx.debug_bounds(selector::EMPTY_ADD_PROJECT_BUTTON)
            .is_some()
    );

    click(cx, selector::ARCHIVED_BUTTON);
    assert!(painted(cx, selector::thread_row(ThreadId::new(1))));
    assert!(
        cx.debug_bounds(selector::EMPTY_ADD_PROJECT_BUTTON)
            .is_none()
    );
}

/// Clicking an archived thread unarchives it and shows the projects with
/// it selected; its row is listed there once the daemon sends it
/// unarchived.
#[gpui::test]
fn clicking_an_archived_thread_opens_it_in_the_projects(cx: &mut TestAppContext) {
    let (view, recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());
    let archived = WireThread {
        ended_turn: None,
        created_by: None,
        context: None,
        effort: None,
        model: None,
        thread_id: ThreadId::new(2),
        project_id: Some(ProjectId::new(2)),
        title: "Read how the sidebar groups threads".into(),
        created_at_ms: 0,
        archived_at_ms: Some(1),
        status: Default::default(),
        queue: Vec::new(),
        queue_paused: false,
        retry_turns: Vec::new(),
        approvals: Vec::new(),
        auto_resume: None,
        permission_mode: None,
        worktree: None,
        git: None,
        seed: None,
        terminal: None,
    };
    cx.update(|window, cx| view.update(cx, |view, cx| view.upsert_thread(&archived, window, cx)));
    cx.run_until_parked();
    click(cx, selector::ARCHIVED_BUTTON);

    click(cx, named(selector::thread_row(ThreadId::new(2))));

    assert_eq!(
        recorder.sent(),
        [WireCommand::UnarchiveThread {
            thread_id: ThreadId::new(2)
        }]
    );
    assert!(painted(cx, selector::thread_row(ThreadId::new(1))));
    let unarchived = WireThread {
        archived_at_ms: None,
        ..archived
    };
    cx.update(|window, cx| view.update(cx, |view, cx| view.upsert_thread(&unarchived, window, cx)));
    cx.run_until_parked();
    assert!(painted(cx, selector::thread_row(ThreadId::new(2))));
    assert_eq!(
        cx.update(|_, cx| view.read(cx).model().selection()),
        Selection::Thread(ThreadId::new(2))
    );
}

/// Zed's sidebar keys: Ctrl+G (Cmd+G) shows or hides the archive, and
/// Shift+Backspace archives the thread shown.
#[gpui::test]
fn keys_toggle_the_archive_and_archive_the_thread_shown(cx: &mut TestAppContext) {
    let (view, recorder, cx) = open(cx, WorkspaceModel::fixture_with_archived());
    let archive_open =
        |cx: &mut VisualTestContext| cx.update(|_, cx| view.read(cx).model().archived_open());
    // Show the projects, and select a thread there, which focuses the
    // workspace.
    click(cx, selector::ARCHIVED_BUTTON);
    assert!(!archive_open(cx));
    click(cx, named(selector::thread_row(ThreadId::new(2))));

    cx.simulate_keystrokes("secondary-g");
    assert!(archive_open(cx));
    cx.simulate_keystrokes("secondary-g");
    assert!(!archive_open(cx));

    cx.simulate_keystrokes("shift-backspace");
    assert_eq!(
        recorder.sent(),
        [WireCommand::ArchiveThread {
            thread_id: ThreadId::new(2)
        }]
    );
}

/// A thread in the archive shows a delete button on hover in place of
/// rename and archive, whether it is archived itself or in an archived
/// project; it asks first, as Delete… does.
#[gpui::test]
fn a_thread_in_the_archive_deletes_from_its_row(cx: &mut TestAppContext) {
    let (_view, recorder, cx) = open(cx, WorkspaceModel::fixture_with_archived());
    for id in [3, 5].map(ThreadId::new) {
        assert!(painted(cx, selector::delete_thread(id)));
        assert!(!painted(cx, selector::archive_thread(id)));
        assert!(!painted(cx, selector::rename_thread(id)));
    }

    click(cx, named(selector::delete_thread(ThreadId::new(3))));
    assert!(recorder.sent().is_empty(), "it asks first");
    click(cx, selector::DELETE_CONFIRM);
    assert_eq!(
        recorder.sent(),
        [WireCommand::DeleteThread {
            thread_id: ThreadId::new(3)
        }]
    );
}

/// Unarchive on a thread in an archived project unarchives that thread;
/// the daemon brings the project back with it alone.
#[gpui::test]
fn unarchiving_a_thread_in_an_archived_project_sends_the_thread(cx: &mut TestAppContext) {
    let (_view, recorder, cx) = open(cx, WorkspaceModel::fixture_with_archived());
    choose_from_menu(cx, selector::thread_row(ThreadId::new(5)), 2);
    assert_eq!(
        recorder.sent(),
        [WireCommand::UnarchiveThread {
            thread_id: ThreadId::new(5)
        }]
    );
}

/// The keys that archive and delete never reach the rows while a text
/// field has focus: there they only edit text, on every platform (on
/// macOS the field has no binding of its own for Cmd+Shift+Backspace).
#[gpui::test]
fn row_keys_do_nothing_to_rows_while_typing(cx: &mut TestAppContext) {
    let (view, recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());
    click(cx, named(selector::thread_row(ThreadId::new(2))));
    cx.simulate_keystrokes("f2");
    assert!(cx.update(|_, cx| view.read(cx).model().renaming().is_some()));

    let delete = if cfg!(target_os = "macos") {
        "cmd-shift-backspace"
    } else {
        "ctrl-backspace"
    };
    cx.simulate_keystrokes(&format!("shift-backspace {delete}"));

    assert!(recorder.sent().is_empty());
    assert!(cx.debug_bounds(selector::DELETE_CONFIRM).is_none());
    assert!(cx.update(|_, cx| view.read(cx).model().renaming().is_some()));
}
