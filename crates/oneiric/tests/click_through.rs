//! Click-through tests: the desktop app's real wiring (the root view
//! `AppView`, the workspace view, the connection thread, the protocol
//! client) against a real in-process daemon (`TestDaemon`: server, engine,
//! SQLite store), through `oneiric::test_support`. Input goes through GPUI's
//! dispatch in a test window; clicks land on the bounds recorded for debug
//! selectors, never on hard-coded coordinates.

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use gpui::TestAppContext;
use oneiric::test_support::{Daemon, click, composer_text, has_row, open_app, wait_until};
use oneiric_protocol::{ThreadId, WireThread};
use oneiric_ui::elements::selector;
use oneiric_ui::view_model::{CommandOutcome, Group, Target};

#[gpui::test]
fn clicking_new_thread_creates_the_thread_in_the_daemon(cx: &mut TestAppContext) {
    let daemon = Daemon::start();
    let (view, cx) = open_app(cx, &daemon);
    assert!(cx.debug_bounds("thread-row-1").is_none());

    click(cx, selector::COMPOSER_INPUT);
    cx.simulate_input("Fix login");
    click(cx, selector::NEW_THREAD_BUTTON);
    assert_eq!(composer_text(&view, cx), "");

    wait_until(cx, &view, "the new row", |view| has_row(view, "Fix login"));
    assert!(cx.debug_bounds("thread-row-1").is_some(), "row not painted");
    assert_eq!(
        cx.update(|_, cx| view.read(cx).model().status_label()),
        "1 threads"
    );
    assert_eq!(
        daemon.threads(),
        [WireThread {
            model: None,
            thread_id: ThreadId::new(1),
            project_id: None,
            title: "Fix login".into(),
            created_at_ms: 1_000,
            archived_at_ms: None,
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
            ..WireThread::default()
        }]
    );
}

#[gpui::test]
fn enter_in_the_composer_creates_the_thread(cx: &mut TestAppContext) {
    let daemon = Daemon::start();
    let (view, cx) = open_app(cx, &daemon);

    click(cx, selector::COMPOSER_INPUT);
    cx.simulate_input("Ship it");
    cx.simulate_keystrokes("enter");
    assert_eq!(composer_text(&view, cx), "");

    wait_until(cx, &view, "the new row", |view| has_row(view, "Ship it"));
    assert_eq!(daemon.threads().len(), 1);
    // The draft turns into the thread it created.
    wait_until(cx, &view, "the new thread selected", |view| {
        view.model().selected_thread() == Some(ThreadId::new(1))
    });
}

#[gpui::test]
fn the_daemon_rejecting_an_empty_title_shows_in_the_status_line(cx: &mut TestAppContext) {
    let daemon = Daemon::start();
    let (view, cx) = open_app(cx, &daemon);

    click(cx, selector::NEW_THREAD_BUTTON);

    wait_until(cx, &view, "the rejection", |view| {
        matches!(view.model().notice(), Some(CommandOutcome::Rejected(_)))
    });
    let status = cx.update(|_, cx| view.read(cx).model().status_label());
    assert_eq!(
        status,
        "0 threads · command rejected: thread title must not be empty"
    );
    assert!(cx.update(|_, cx| view.read(cx).model().threads().is_empty()));
    assert!(daemon.threads().is_empty());
}

/// Adding a folder makes a project in the daemon; `+` on it starts a draft,
/// and the thread the composer creates belongs to that project.
#[gpui::test]
fn a_thread_started_from_a_project_belongs_to_it(cx: &mut TestAppContext) {
    let daemon = Daemon::start();
    let (view, cx) = open_app(cx, &daemon);
    // Any absolute path: the daemon does not look at the folder.
    let root = std::env::temp_dir().join("oneiric-click-through");
    let root = root.to_str().unwrap().to_owned();

    // The "Add project" button opens the platform's folder dialog, which a
    // test cannot answer; this is what it calls with the folder picked.
    cx.update(|_, cx| view.update(cx, |view, cx| view.add_project(&root, cx)));
    wait_until(cx, &view, "the project", |view| {
        view.model().projects().len() == 1
    });
    let project = cx.update(|_, cx| view.read(cx).model().projects()[0].clone());
    assert_eq!(project.root, root);
    assert_eq!(project.name, "oneiric-click-through");

    let plus = selector::new_thread_in(Group::Project(project.id)).leak();
    click(cx, plus);
    cx.simulate_input("Fix login");
    cx.simulate_keystrokes("enter");

    wait_until(cx, &view, "the new row", |view| has_row(view, "Fix login"));
    assert!(cx.debug_bounds("thread-row-1").is_some(), "row not painted");
    let threads = daemon.threads();
    assert_eq!(threads.len(), 1);
    assert_eq!(threads[0].project_id, Some(project.id));
}

/// F2 while writing a thread in a project renames the project in its row;
/// a name the daemon refuses opens the rename again, and the one it takes
/// shows when the daemon sends the project renamed.
#[gpui::test]
fn renaming_a_project_in_its_row_renames_it_in_the_daemon(cx: &mut TestAppContext) {
    let daemon = Daemon::start();
    let (view, cx) = open_app(cx, &daemon);
    let root = std::env::temp_dir().join("oneiric-rename");
    let root = root.to_str().unwrap().to_owned();
    cx.update(|_, cx| view.update(cx, |view, cx| view.add_project(&root, cx)));
    wait_until(cx, &view, "the project", |view| {
        view.model().projects().len() == 1
    });
    let id = cx.update(|_, cx| view.read(cx).model().projects()[0].id);
    click(cx, selector::new_thread_in(Group::Project(id)).leak());

    // The name is selected: Backspace empties it, which the daemon refuses.
    cx.simulate_keystrokes("f2 backspace enter");
    wait_until(cx, &view, "the rejection", |view| {
        matches!(view.model().notice(), Some(CommandOutcome::Rejected(_)))
    });
    assert_eq!(
        cx.update(|_, cx| view.read(cx).model().renaming()),
        Some(Target::Project(id)),
        "the refused rename opens again"
    );

    cx.simulate_input("Renamed");
    cx.simulate_keystrokes("enter");
    wait_until(cx, &view, "the renamed project", |view| {
        view.model().projects()[0].name == "Renamed"
    });
    assert_eq!(cx.update(|_, cx| view.read(cx).model().renaming()), None);
}

/// Archiving a thread from its menu moves it into the archive the
/// sidebar footer's clock shows, once the daemon has archived it;
/// unarchiving brings it back to its group, and the emptied archive
/// gives way to the projects.
#[gpui::test]
fn archiving_a_thread_moves_it_into_the_archive(cx: &mut TestAppContext) {
    let daemon = Daemon::start();
    let (view, cx) = open_app(cx, &daemon);
    click(cx, selector::COMPOSER_INPUT);
    cx.simulate_input("Old idea");
    cx.simulate_keystrokes("enter");
    wait_until(cx, &view, "the new row", |view| has_row(view, "Old idea"));

    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.archive(Target::Thread(ThreadId::new(1)), cx)
        })
    });
    wait_until(cx, &view, "the archived row", |view| {
        view.model().threads()[0].archived
    });
    assert!(
        cx.debug_bounds("thread-row-1").is_none(),
        "hidden until the archive is shown"
    );
    click(cx, selector::ARCHIVED_BUTTON);
    assert!(cx.debug_bounds("thread-row-1").is_some());
    assert!(daemon.threads()[0].archived_at_ms.is_some());

    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.unarchive(Target::Thread(ThreadId::new(1)), cx)
        })
    });
    wait_until(cx, &view, "the unarchived row", |view| {
        !view.model().threads()[0].archived
    });
    assert!(cx.debug_bounds("thread-row-1").is_some());
    assert!(!cx.update(|_, cx| view.read(cx).model().archived_open()));
}

/// Clicking an archived thread in the archive unarchives it in the daemon
/// and opens it in the projects, selected.
#[gpui::test]
fn clicking_an_archived_thread_unarchives_and_opens_it(cx: &mut TestAppContext) {
    let daemon = Daemon::start();
    let (view, cx) = open_app(cx, &daemon);
    click(cx, selector::COMPOSER_INPUT);
    cx.simulate_input("Old idea");
    cx.simulate_keystrokes("enter");
    wait_until(cx, &view, "the new row", |view| has_row(view, "Old idea"));
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.archive(Target::Thread(ThreadId::new(1)), cx)
        })
    });
    wait_until(cx, &view, "the archived row", |view| {
        view.model().threads()[0].archived
    });
    click(cx, selector::ARCHIVED_BUTTON);

    click(cx, "thread-row-1");

    wait_until(cx, &view, "the unarchived row", |view| {
        !view.model().threads()[0].archived
    });
    assert!(daemon.threads()[0].archived_at_ms.is_none());
    assert!(!cx.update(|_, cx| view.read(cx).model().archived_open()));
    assert!(cx.debug_bounds("thread-row-1").is_some());
    assert_eq!(
        cx.update(|_, cx| view.read(cx).model().selected_thread()),
        Some(ThreadId::new(1))
    );
}

/// Deleting a project, once confirmed, deletes it and its threads in the
/// daemon; their rows go when the daemon sends them removed.
#[gpui::test]
fn a_confirmed_delete_removes_the_project_and_its_threads(cx: &mut TestAppContext) {
    let daemon = Daemon::start();
    let (view, cx) = open_app(cx, &daemon);
    let root = std::env::temp_dir().join("oneiric-delete");
    let root = root.to_str().unwrap().to_owned();
    cx.update(|_, cx| view.update(cx, |view, cx| view.add_project(&root, cx)));
    wait_until(cx, &view, "the project", |view| {
        view.model().projects().len() == 1
    });
    let id = cx.update(|_, cx| view.read(cx).model().projects()[0].id);
    click(cx, selector::new_thread_in(Group::Project(id)).leak());
    cx.simulate_input("Doomed");
    cx.simulate_keystrokes("enter");
    wait_until(cx, &view, "the new row", |view| has_row(view, "Doomed"));

    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.confirm_delete(Target::Project(id), window, cx);
        });
    });
    cx.run_until_parked();
    click(cx, selector::DELETE_CONFIRM);

    wait_until(cx, &view, "the rows to go", |view| {
        view.model().projects().is_empty() && view.model().threads().is_empty()
    });
    assert!(daemon.threads().is_empty());
}
