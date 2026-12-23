//! Restarting to update, through the desktop app's real wiring against a
//! real in-process daemon with a fake updater (see `click_through.rs`): the
//! account menu and the General page offer it, agents at work are asked
//! about first, the window follows the daemon's restart, and starts again
//! only in a version that has gone through.

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

use crate::settings_window::OPEN_SETTINGS_KEY;
use gpui::{Entity, TestAppContext, VisualTestContext};
use oneiric::AppView;
use oneiric::relaunch::Relaunch;
use oneiric::test_support::{Daemon, click, open_root, wait_for_app};
use oneiric_install::Installed;
use oneiric_install::updater::EndedUpdate;
use oneiric_protocol::ThreadId;
use oneiric_server::test_support::{FAKE_VERSION, FakeClaude, FakeUpdater, Recorded};
use oneiric_ui::elements::selector;
use oneiric_ui::view_model::ConnectionStatus;
use oneiric_ui::view_model::unsent::Unsent;
use oneiric_ui::views::NewThread;

/// The app as if installed in a root of its own, whose pointer the test
/// moves, counting how often it starts itself again.
struct InstalledApp {
    dir: tempfile::TempDir,
    started: Rc<Cell<u32>>,
}

impl InstalledApp {
    fn new(app: &Entity<AppView>, cx: &mut VisualTestContext) -> Self {
        let this = Self {
            dir: tempfile::tempdir().unwrap(),
            started: Rc::default(),
        };
        this.point_at(FAKE_VERSION);
        let started = this.started.clone();
        this.start_with(app, cx, move || {
            started.set(started.get() + 1);
            Ok(())
        });
        this
    }

    fn start_with(
        &self,
        app: &Entity<AppView>,
        cx: &mut VisualTestContext,
        start: impl Fn() -> std::io::Result<()> + 'static,
    ) {
        let installed = Installed {
            root: self.dir.path().to_owned(),
            version: FAKE_VERSION.into(),
        };
        let relaunch = Relaunch::with(Some(installed), move |_| start());
        cx.update(|_, cx| app.update(cx, |app, _| app.set_relaunch(relaunch)));
    }

    fn point_at(&self, version: &str) {
        let pointer: PathBuf = self.dir.path().join(oneiric_install::POINTER_FILE);
        std::fs::write(pointer, format!(r#"{{"current":"{version}"}}"#)).unwrap();
    }
}

fn banner(app: &AppView, cx: &gpui::App) -> Option<String> {
    let banner = app.workspace().read(cx).model().banner()?;
    Some(format!("{}: {}", banner.title, banner.detail))
}

fn wait_until_ready(app: &Entity<AppView>, cx: &mut VisualTestContext) {
    wait_for_app(cx, app, "a version to be ready", |app, cx| {
        let view = app.workspace().read(cx);
        view.model().updates().ready() == Some("0.2.0")
    });
}

/// The account menu's first item.
fn restart_from_the_menu(cx: &mut VisualTestContext) {
    click(cx, selector::ACCOUNT_BUTTON);
    cx.run_until_parked();
    cx.simulate_keystrokes("down enter");
}

/// The updater of the version now installed.
fn installed(version: &str) -> FakeUpdater {
    let updater = FakeUpdater::up_to_date();
    updater.with(|install| {
        install.status.as_mut().unwrap().current = Some(version.into());
    });
    updater
}

#[gpui::test]
fn the_account_menu_restarts_into_the_new_version(cx: &mut TestAppContext) {
    let updater = FakeUpdater::offering("0.2.0");
    let mut daemon = Daemon::start_with_updater(updater.clone());
    let (app, cx) = open_root(cx, &daemon);
    let install = InstalledApp::new(&app, cx);
    wait_until_ready(&app, cx);

    restart_from_the_menu(cx);
    wait_for_app(cx, &app, "the window to say why it waits", |app, cx| {
        banner(app, cx).is_some_and(|text| text.starts_with("Updating Oneiric to 0.2.0"))
    });
    daemon.until_stopped();
    assert_eq!(
        updater.with(|install| install.handed_over.clone()),
        ["0.2.0"]
    );
    assert_eq!(install.started.get(), 0, "nothing is installed yet");

    install.point_at("0.2.0");
    daemon.restart_with_updater("0.2.0", installed("0.2.0"));
    wait_for_app(cx, &app, "the app to start again", |_, _| {
        install.started.get() > 0
    });
}

/// Quitting takes a moment, in which the connection may change again: that
/// starts no second app, nor leaves the next one what is not sent twice.
#[gpui::test]
fn it_starts_again_once_however_the_connection_changes(cx: &mut TestAppContext) {
    let mut daemon = Daemon::start_with_updater(FakeUpdater::offering("0.2.0"));
    let (app, cx) = open_root(cx, &daemon);
    let install = InstalledApp::new(&app, cx);
    wait_until_ready(&app, cx);
    restart_from_the_menu(cx);
    daemon.until_stopped();
    // Seen while the new daemon is not up yet, and again once it is.
    install.point_at("0.2.0");
    wait_for_app(cx, &app, "the app to start again", |_, _| {
        install.started.get() > 0
    });
    daemon.restart_with_updater("0.2.0", installed("0.2.0"));
    wait_for_app(cx, &app, "the new daemon", |app, cx| {
        let view = app.workspace().read(cx);
        view.model().status() == &ConnectionStatus::Connected
    });
    assert_eq!(install.started.get(), 1);
}

/// Start a thread with the message `text`; it is then shown.
fn start_thread(app: &Entity<AppView>, cx: &mut VisualTestContext, id: u64, text: &str) {
    write_draft(cx, text);
    cx.simulate_keystrokes("enter");
    wait_for_app(cx, app, "the new thread", |app, cx| {
        let view = app.workspace().read(cx);
        view.model().selected_thread() == Some(ThreadId::new(id))
    });
}

fn write_draft(cx: &mut VisualTestContext, text: &str) {
    cx.dispatch_action(NewThread);
    cx.run_until_parked();
    click(cx, selector::COMPOSER_INPUT);
    cx.simulate_input(text);
}

fn write_message(cx: &mut VisualTestContext, text: &str) {
    click(cx, selector::MESSAGE_INPUT);
    cx.simulate_input(text);
    cx.run_until_parked();
}

fn unsent(app: &Entity<AppView>, cx: &mut VisualTestContext) -> Unsent {
    cx.update(|_, cx| app.read(cx).workspace().read(cx).unsent(cx))
}

fn files_left(daemon: &Daemon) -> usize {
    let dir = daemon.settings_file();
    let entries = std::fs::read_dir(dir.parent().unwrap()).unwrap();
    let names = entries.map(|entry| entry.unwrap().file_name());
    names
        .filter(|name| name.to_string_lossy().starts_with("unsent-"))
        .count()
}

/// Two threads with half a message each, the second shown, and half a new
/// thread; then an update. Returns what was written just before it.
fn write_and_update(
    app: &Entity<AppView>,
    cx: &mut VisualTestContext,
    install: &InstalledApp,
    daemon: &mut Daemon,
) -> Unsent {
    wait_until_ready(app, cx);
    start_thread(app, cx, 1, "One");
    write_message(cx, "for the first");
    start_thread(app, cx, 2, "Two");
    write_draft(cx, "a third one");
    click(cx, "thread-row-2");
    write_message(cx, "for the second");
    let written = unsent(app, cx);

    restart_from_the_menu(cx);
    wait_for_app(cx, app, "the update to start", |app, cx| {
        let view = app.workspace().read(cx);
        view.model().updates().installing().is_some()
    });
    daemon.until_stopped();
    install.point_at("0.2.0");
    daemon.restart_with_updater("0.2.0", installed("0.2.0"));
    written
}

fn wait_for_second_thread(app: &Entity<AppView>, cx: &mut VisualTestContext) {
    wait_for_app(cx, app, "the thread that was shown", |app, cx| {
        let view = app.workspace().read(cx);
        view.model().selected_thread() == Some(ThreadId::new(2))
    });
}

/// Nothing the user wrote is lost, nor where they were.
#[gpui::test]
fn what_was_not_sent_is_there_after_the_restart(cx: &mut TestAppContext) {
    let mut daemon = Daemon::start_with_updater(FakeUpdater::offering("0.2.0"));
    let (app, window) = open_root(cx, &daemon);
    let install = InstalledApp::new(&app, window);
    let written = write_and_update(&app, window, &install, &mut daemon);
    assert_eq!(written.open, Some(ThreadId::new(2)));
    assert_eq!(written.draft.text, "a third one");
    let mut messages: Vec<_> = written.messages.iter().map(|m| m.text.as_str()).collect();
    messages.sort();
    assert_eq!(messages, ["for the first", "for the second"]);

    wait_for_app(window, &app, "the app to start again", |_, _| {
        install.started.get() > 0
    });
    assert_eq!(files_left(&daemon), 1);

    let (again, window) = open_root(cx, &daemon);
    wait_for_second_thread(&again, window);
    assert_eq!(unsent(&again, window), written);
    let shown = window.update(|_, cx| again.read(cx).workspace().read(cx).message_text(cx));
    assert_eq!(shown, "for the second");
    assert_eq!(files_left(&daemon), 0, "it is put back once");
}

/// The new version could not be started, so the user is asked to: what they
/// write until they close the window is there when they do.
#[gpui::test]
fn what_was_not_sent_outlives_a_restart_by_hand(cx: &mut TestAppContext) {
    let mut daemon = Daemon::start_with_updater(FakeUpdater::offering("0.2.0"));
    let (app, window) = open_root(cx, &daemon);
    let install = InstalledApp::new(&app, window);
    install.start_with(&app, window, || Err(std::io::Error::other("no launcher")));
    write_and_update(&app, window, &install, &mut daemon);
    wait_for_app(window, &app, "to be asked to restart", |app, cx| {
        banner(app, cx).is_some_and(|text| text.contains("start Oneiric again"))
    });
    assert_eq!(files_left(&daemon), 0, "this window has it");

    write_message(window, ", and more");
    let written = unsent(&app, window);
    // Only the main window keeps the app's view alive.
    drop(app);
    window.update(|window, _| window.remove_window());
    window.run_until_parked();
    assert_eq!(files_left(&daemon), 1);

    let (again, window) = open_root(cx, &daemon);
    wait_for_second_thread(&again, window);
    assert_eq!(unsent(&again, window), written);
    assert_eq!(files_left(&daemon), 0);
}

/// The new version did not run: this window stays, and says so.
#[gpui::test]
fn after_a_rollback_the_window_stays_and_says_why(cx: &mut TestAppContext) {
    let mut daemon = Daemon::start_with_updater(FakeUpdater::offering("0.2.0"));
    let (app, cx) = open_root(cx, &daemon);
    let install = InstalledApp::new(&app, cx);
    wait_until_ready(&app, cx);
    restart_from_the_menu(cx);
    wait_for_app(cx, &app, "the update to start", |app, cx| {
        let view = app.workspace().read(cx);
        view.model().updates().installing().is_some()
    });
    daemon.until_stopped();

    let updater = installed(FAKE_VERSION);
    updater.with(|install| {
        install.status.as_mut().unwrap().last = Some(EndedUpdate {
            from: FAKE_VERSION.into(),
            to: "0.2.0".into(),
            failure: Some("the new daemon exited before it was ready".into()),
        });
    });
    daemon.restart_with_updater(FAKE_VERSION, updater);
    wait_for_app(cx, &app, "why it is not the new version", |app, cx| {
        banner(app, cx).is_some_and(|text| {
            text.starts_with("Oneiric 0.2.0 was not installed")
                && text.contains("The new daemon exited")
        })
    });
    assert_eq!(install.started.get(), 0);
}

/// Agents at work are never interrupted without a word: Cancel leaves
/// everything as it is.
#[gpui::test]
fn a_restart_asks_first_while_a_thread_works(cx: &mut TestAppContext) {
    let updater = FakeUpdater::offering("0.2.0");
    let claude = FakeClaude::playing([Recorded::new("2.1.352", "tool-allowed", 0)]);
    let mut daemon = Daemon::start_with_claude(claude);
    daemon.restart_with_updater(FAKE_VERSION, updater.clone());
    let (app, cx) = open_root(cx, &daemon);
    wait_until_ready(&app, cx);
    daemon.start_a_turn();

    restart_from_the_menu(cx);
    wait_for_dialog(&app, cx);
    click(cx, selector::UPDATE_CANCEL);
    cx.run_until_parked();
    assert!(updater.with(|install| install.handed_over.is_empty()));

    restart_from_the_menu(cx);
    wait_for_dialog(&app, cx);
    click(cx, selector::UPDATE_CONFIRM);
    daemon.until_stopped();
    assert_eq!(updater.with(|install| install.handed_over.len()), 1);
}

#[gpui::test]
fn the_general_page_checks_restarts_and_says_what_went_wrong(cx: &mut TestAppContext) {
    let updater = FakeUpdater::up_to_date();
    updater.with(|install| {
        install.hand_over = Err("another oneiric-updater is running".into());
    });
    let daemon = Daemon::start_with_updater(updater.clone());
    let (app, cx) = open_root(cx, &daemon);
    let text = |app: &AppView, cx: &gpui::App| {
        let settings = app.settings().read(cx);
        let page = settings.page(Default::default(), "", Default::default());
        format!("{:?} {:?}", page.updates, page.notice)
    };
    wait_for_app(cx, &app, "the first check", |app, cx| {
        text(app, cx).contains("Up to date")
    });
    cx.simulate_keystrokes(OPEN_SETTINGS_KEY);
    wait_for_app(cx, &app, "the settings window", |app, _| {
        app.settings_window().is_some()
    });
    let handle = cx.update(|_, cx| app.read(cx).settings_window()).unwrap();
    let mut settings = VisualTestContext::from_window(handle.into(), cx);

    updater.with(|install| install.offer("0.2.0"));
    click(&mut settings, selector::SETTINGS_UPDATE_BUTTON);
    wait_for_app(cx, &app, "the version to be ready", |app, cx| {
        text(app, cx).contains("0.2.0 is ready")
    });
    settings.run_until_parked();
    click(&mut settings, selector::SETTINGS_UPDATE_BUTTON);
    wait_for_app(cx, &app, "why it did not start", |app, cx| {
        let text = text(app, cx);
        text.contains("did not start") && text.contains("Another oneiric-updater")
    });
    // Said there, where it was asked for, and it can be tried again.
    cx.update(|_, cx| {
        let app = app.read(cx);
        assert_eq!(banner(app, cx), None);
        assert_eq!(
            app.workspace().read(cx).model().status(),
            &ConnectionStatus::Connected
        );
        assert!(text(app, cx).contains("0.2.0 is ready"));
    });
}

fn wait_for_dialog(app: &Entity<AppView>, cx: &mut VisualTestContext) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        wait_for_app(cx, app, "the app", |_, _| true);
        cx.run_until_parked();
        if cx.debug_bounds(selector::UPDATE_CONFIRM).is_some() {
            return;
        }
        assert!(std::time::Instant::now() < deadline, "it never asked");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}
