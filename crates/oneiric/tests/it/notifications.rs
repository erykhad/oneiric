//! Notifications end to end in the desktop app: a real in-process daemon
//! whose threads run a fake `claude` playing a recording, and GPUI's test
//! platform, which keeps the notifications it is asked to show.

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::{Duration, Instant};

use gpui::{
    Entity, SystemNotification, SystemNotificationResponse, TestAppContext, VisualTestContext,
};
use oneiric::AppView;
use oneiric::preferences::FILE_NAME;
use oneiric::test_support::{Daemon, click, open_root, open_root_at, wait_for_app};
use oneiric_client::Reply;
use oneiric_protocol::{ProjectId, ThreadId, WireCommand};
use oneiric_server::test_support::{FakeClaude, Recorded};
use oneiric_ui::elements::selector;
use oneiric_ui::view_model::Group;
use oneiric_ui::view_model::notifications::SHOW_NOTIFICATIONS;
use oneiric_ui::view_model::settings::SectionId;
use oneiric_ui::view_model::transcript::Row;

use super::settings_window::{OPEN_SETTINGS_KEY, leak};

const MESSAGE: &str = "Reply with exactly the word: hello";

fn daemon() -> Daemon {
    let claude = FakeClaude::playing([Recorded::new("2.1.352", "plain-turn", 0)]);
    Daemon::start_with_claude(claude)
}

/// Start a thread as the user would; Claude finishes its one turn.
fn start_thread(cx: &mut VisualTestContext) {
    click(cx, selector::COMPOSER_INPUT);
    cx.simulate_input(MESSAGE);
    click(cx, selector::NEW_THREAD_BUTTON);
}

/// Have another client make a thread.
fn new_thread(daemon: &Daemon, project_id: Option<ProjectId>) -> ThreadId {
    let created = daemon.send(WireCommand::CreateThread {
        title: "Made elsewhere".into(),
        project_id,
        model: None,
        issue: None,
        setup: Default::default(),
    });
    match created {
        Reply::Created(id) => id,
        reply => panic!("no thread: {reply:?}"),
    }
}

/// Wait until `count` notifications are shown, and return them.
fn wait_for_notifications(cx: &mut VisualTestContext, count: usize) -> Vec<SystemNotification> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        cx.run_until_parked();
        let shown = cx.delivered_system_notifications();
        if shown.len() == count {
            return shown;
        }
        assert!(Instant::now() < deadline, "not {count}: {shown:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn selected(cx: &mut VisualTestContext, app: &Entity<AppView>) -> Option<ThreadId> {
    cx.update(|_, cx| app.read(cx).workspace().read(cx).model().selected_thread())
}

#[gpui::test]
fn a_turn_that_ends_while_the_user_is_away_notifies_and_a_click_opens_it(cx: &mut TestAppContext) {
    let daemon = daemon();
    let (app, cx) = open_root(cx, &daemon);
    start_thread(cx);
    cx.deactivate_window();
    let shown = wait_for_notifications(cx, 1);
    assert_eq!(shown[0].title, MESSAGE);
    assert_eq!(shown[0].body, "Finished");

    // Another place in the app is open when the user clicks it.
    let new_thread = leak(selector::new_thread_in(Group::NoProject));
    click(cx, new_thread);
    assert_eq!(selected(cx, &app), None);
    cx.simulate_system_notification_response(SystemNotificationResponse {
        tag: shown[0].tag.clone(),
        action_id: None,
    });
    cx.run_until_parked();
    assert_eq!(selected(cx, &app), Some(daemon.threads()[0].thread_id));
    assert_eq!(cx.delivered_system_notifications(), []);
}

/// Clicked after the app quit, a notification starts it: before the daemon
/// has sent its threads.
#[gpui::test]
fn an_app_started_at_a_thread_shows_it_once_it_has_loaded(
    first: &mut TestAppContext,
    cx: &mut TestAppContext,
) {
    let daemon = daemon();
    let (_app, first) = open_root(first, &daemon);
    start_thread(first);
    first.deactivate_window();
    wait_for_notifications(first, 1);
    let id = daemon.threads()[0].thread_id;

    let (app, cx) = open_root_at(cx, &daemon, Some(id));
    wait_for_app(cx, &app, "the thread", |app, cx| {
        app.workspace().read(cx).model().selected_thread() == Some(id)
    });
}

/// Anyone can make a link to a thread: following one must not change it.
#[gpui::test]
fn an_app_started_at_an_archived_thread_leaves_it_in_the_archive(cx: &mut TestAppContext) {
    let daemon = daemon();
    let archived = new_thread(&daemon, None);
    daemon.send(WireCommand::ArchiveThread {
        thread_id: archived,
    });
    let (app, cx) = open_root_at(cx, &daemon, Some(archived));
    wait_for_app(cx, &app, "the threads", |app, cx| {
        app.workspace().read(cx).model().in_archive(archived)
    });
    // A command the app sent would be there before this one.
    start_thread(cx);
    wait_for_app(cx, &app, "the new thread", |app, cx| {
        app.workspace().read(cx).model().threads().len() == 2
    });
    let threads = daemon.threads();
    let thread = threads.iter().find(|thread| thread.thread_id == archived);
    assert!(thread.unwrap().archived_at_ms.is_some());
}

/// Its threads' rows do not change: only the project's does.
#[gpui::test]
fn archiving_a_project_takes_its_threads_notifications_back(cx: &mut TestAppContext) {
    let daemon = daemon();
    let folder = tempfile::tempdir().unwrap();
    daemon.send(WireCommand::CreateProject {
        root: folder.path().to_str().unwrap().into(),
        name: None,
    });
    let (_app, cx) = open_root(cx, &daemon);
    cx.deactivate_window();
    let project_id = ProjectId::new(1);
    let thread_id = new_thread(&daemon, Some(project_id));
    daemon.send(WireCommand::SendMessage {
        thread_id,
        text: MESSAGE.into(),
        attachments: Vec::new(),
    });
    wait_for_notifications(cx, 1);
    daemon.send(WireCommand::ArchiveProject { project_id });
    wait_for_notifications(cx, 0);
}

#[gpui::test]
fn coming_back_to_the_thread_takes_its_notification_back(cx: &mut TestAppContext) {
    let daemon = daemon();
    let (_app, cx) = open_root(cx, &daemon);
    start_thread(cx);
    cx.deactivate_window();
    wait_for_notifications(cx, 1);
    cx.update(|window, _| window.activate_window());
    wait_for_notifications(cx, 0);
}

#[gpui::test]
fn the_thread_on_screen_does_not_notify(cx: &mut TestAppContext) {
    let daemon = daemon();
    let (app, cx) = open_root(cx, &daemon);
    cx.update(|window, _| window.activate_window());
    start_thread(cx);
    wait_for_app(cx, &app, "the turn's end", |app, cx| {
        let model = app.workspace().read(cx).model();
        let reply = Row::Text {
            text: "hello".into(),
        };
        model.transcript_rows().contains(&reply) && !model.selected_running()
    });
    assert_eq!(cx.shown_system_notifications(), []);
}

/// Turned off in the settings window, what is shown goes, and it stays off
/// for the next start.
#[gpui::test]
fn turning_notifications_off_takes_back_those_shown(cx: &mut TestAppContext) {
    let daemon = daemon();
    let (app, cx) = open_root(cx, &daemon);
    start_thread(cx);
    cx.deactivate_window();
    wait_for_notifications(cx, 1);

    cx.simulate_keystrokes(OPEN_SETTINGS_KEY);
    wait_for_app(cx, &app, "the settings window", |app, _| {
        app.settings_window().is_some()
    });
    let handle = cx.update(|_, cx| app.read(cx).settings_window()).unwrap();
    let mut settings = VisualTestContext::from_window(handle.into(), cx);
    let section = selector::settings_section(SectionId::General.as_str());
    click(&mut settings, leak(section));
    assert_eq!(cx.delivered_system_notifications().len(), 1);
    let switch = leak(selector::settings_switch(SHOW_NOTIFICATIONS));
    click(&mut settings, switch);
    wait_for_notifications(cx, 0);

    let file = daemon.settings_file().with_file_name(FILE_NAME);
    wait_for_app(cx, &app, "the choice to be kept", |_, _| {
        std::fs::read_to_string(&file).is_ok_and(|text| text.contains("\"show\": false"))
    });
}
