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
use oneiric_server::test_support::{FAKE_VERSION, FakeClaude, FakeUpdater, Recorded};
use oneiric_ui::elements::selector;
use oneiric_ui::view_model::ConnectionStatus;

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
        let relaunch = Relaunch::with(
            Some(Installed {
                root: this.dir.path().to_owned(),
                version: FAKE_VERSION.into(),
            }),
            move |_| {
                started.set(started.get() + 1);
                Ok(())
            },
        );
        cx.update(|_, cx| app.update(cx, |app, _| app.set_relaunch(relaunch)));
        this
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
