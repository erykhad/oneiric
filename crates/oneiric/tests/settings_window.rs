//! The settings window, through the desktop app's real wiring against a
//! real in-process daemon (see `click_through.rs`): it opens from the
//! thread list and from `Ctrl+,`, shows the daemon's settings, writes a
//! change into the daemon's `settings.json`, and closes with Esc.

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::{Duration, Instant};

use gpui::{TestAppContext, VisualTestContext};
use oneiric::AppView;
use oneiric::app::OPEN_SETTINGS_KEY;
use oneiric::test_support::{Daemon, click, open_root, wait_for_app};
use oneiric_protocol::settings::LogLevel;
use oneiric_ui::elements::selector;

/// The level the settings window shows as selected, if any.
fn shown_level(app: &AppView, cx: &gpui::App) -> Option<LogLevel> {
    app.settings()
        .read(cx)
        .model()
        .log_levels()
        .into_iter()
        .find(|option| option.selected)
        .map(|option| option.level)
}

/// A test context for the open settings window.
fn settings_window(cx: &mut VisualTestContext, app: &gpui::Entity<AppView>) -> VisualTestContext {
    wait_for_app(cx, app, "the settings window", |app, _| {
        app.settings_window().is_some()
    });
    let handle = cx.update(|_, cx| app.read(cx).settings_window()).unwrap();
    VisualTestContext::from_window(handle.into(), cx)
}

fn wait_for_file(daemon: &Daemon, text: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let file = std::fs::read_to_string(daemon.settings_file()).unwrap_or_default();
        if file.contains(text) {
            return file;
        }
        assert!(Instant::now() < deadline, "no {text:?} in: {file}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[gpui::test]
fn choosing_a_level_writes_it_to_the_daemon(cx: &mut TestAppContext) {
    let daemon = Daemon::start();
    std::fs::write(
        daemon.settings_file(),
        "{\n  // mine\n  \"log\": { \"level\": \"warn\" }\n}\n",
    )
    .unwrap();
    let (app, cx) = open_root(cx, &daemon);
    wait_for_app(cx, &app, "the settings", |app, cx| {
        shown_level(app, cx) == Some(LogLevel::Warn)
    });

    click(cx, selector::SETTINGS_BUTTON);
    let mut settings = settings_window(cx, &app);
    // `click` needs a `'static` selector.
    let debug: &'static str = Box::leak(selector::log_level_option("debug").into_boxed_str());
    click(&mut settings, debug);

    let file = wait_for_file(&daemon, "\"debug\"");
    assert!(file.contains("// mine"), "{file}");
    wait_for_app(cx, &app, "the new level", |app, cx| {
        shown_level(app, cx) == Some(LogLevel::Debug)
    });

    settings.simulate_keystrokes("escape");
    wait_for_app(cx, &app, "the window to close", |app, _| {
        app.settings_window().is_none()
    });
}

#[gpui::test]
fn the_shortcut_opens_the_window_once(cx: &mut TestAppContext) {
    let daemon = Daemon::start();
    let (app, cx) = open_root(cx, &daemon);
    let windows = cx.windows().len();

    cx.simulate_keystrokes(OPEN_SETTINGS_KEY);
    let mut settings = settings_window(cx, &app);
    settings.run_until_parked();
    assert_eq!(cx.windows().len(), windows + 1);

    // Again: the open window comes forward; no second one opens.
    cx.simulate_keystrokes(OPEN_SETTINGS_KEY);
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), windows + 1);

    click(&mut settings, selector::SETTINGS_CLOSE);
    wait_for_app(cx, &app, "the window to close", |app, _| {
        app.settings_window().is_none()
    });
    assert_eq!(cx.windows().len(), windows);
}
