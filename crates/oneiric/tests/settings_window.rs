//! The settings window, through the desktop app's real wiring against a
//! real in-process daemon (see `click_through.rs`): it opens from the
//! sidebar footer's menu and from `Ctrl+,`, shows the daemon's
//! settings, writes a change into the daemon's `settings.json`, resets one,
//! and closes with Esc, or with the main window.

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
    app.settings().read(cx).log_level()
}

/// A selector built at run time, as `click` needs a `'static` one.
fn leak(selector: String) -> &'static str {
    Box::leak(selector.into_boxed_str())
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

    // From the sidebar footer's menu: open it, pick its first item.
    click(cx, selector::SIDEBAR_FOOTER);
    cx.run_until_parked();
    cx.simulate_keystrokes("down enter");
    let mut settings = settings_window(cx, &app);
    click(
        &mut settings,
        leak(selector::settings_choice("log.level", "debug")),
    );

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

    settings.simulate_keystrokes("escape");
    wait_for_app(cx, &app, "the window to close", |app, _| {
        app.settings_window().is_none()
    });
    assert_eq!(cx.windows().len(), windows);
}

#[gpui::test]
fn reset_removes_the_setting_from_the_file(cx: &mut TestAppContext) {
    let daemon = Daemon::start();
    std::fs::write(
        daemon.settings_file(),
        "{\n  // mine\n  \"log\": { \"level\": \"trace\" }\n}\n",
    )
    .unwrap();
    let (app, cx) = open_root(cx, &daemon);
    wait_for_app(cx, &app, "the settings", |app, cx| {
        shown_level(app, cx) == Some(LogLevel::Trace)
    });

    cx.simulate_keystrokes(OPEN_SETTINGS_KEY);
    let mut settings = settings_window(cx, &app);
    click(&mut settings, leak(selector::settings_reset("log.level")));

    wait_for_app(cx, &app, "the default level", |app, cx| {
        shown_level(app, cx) == Some(LogLevel::Info)
    });
    let file = std::fs::read_to_string(daemon.settings_file()).unwrap();
    assert!(file.contains("// mine"), "{file}");
    assert!(!file.contains("level"), "{file}");
    // Nothing is left to reset.
    settings.run_until_parked();
    assert!(
        settings
            .debug_bounds(leak(selector::settings_reset("log.level")))
            .is_none()
    );
}

#[gpui::test]
fn closing_the_main_window_closes_settings_too(cx: &mut TestAppContext) {
    let daemon = Daemon::start();
    let (app, cx) = open_root(cx, &daemon);
    cx.simulate_keystrokes(OPEN_SETTINGS_KEY);
    settings_window(cx, &app);
    let settings: gpui::AnyWindowHandle = cx
        .update(|_, cx| app.read(cx).settings_window())
        .unwrap()
        .into();
    assert!(cx.windows().contains(&settings));
    // Only the main window keeps the app's view alive.
    drop(app);
    cx.update(|window, _| window.remove_window());
    cx.run_until_parked();
    assert!(!cx.windows().contains(&settings));
}
