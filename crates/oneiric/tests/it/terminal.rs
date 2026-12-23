//! A terminal end to end, in the desktop app's real wiring (as in
//! `click_through.rs`): the panel, the connection thread, a real in-process
//! daemon and this machine's real shell.

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::{Duration, Instant};

use gpui::{Entity, TestAppContext, VisualTestContext};
use oneiric::test_support::{Daemon, click, has_row, open_app, wait_until};
use oneiric_ui::elements::selector;
use oneiric_ui::views::WorkspaceView;

/// What the thread's one terminal shows.
fn shown(view: &Entity<WorkspaceView>, cx: &mut VisualTestContext) -> String {
    cx.update(|_, cx| {
        let view = view.read(cx);
        let terminals = view.model().terminals().terminals();
        terminals
            .first()
            .and_then(|terminal| view.terminal_view(terminal.terminal_id))
            .map(|terminal| terminal.read(cx).emulator().text())
            .unwrap_or_default()
    })
}

/// Wait for the terminal to show something: a shell may take many seconds
/// to start on a busy machine.
fn until_shown(
    view: &Entity<WorkspaceView>,
    cx: &mut VisualTestContext,
    what: &str,
    done: impl Fn(&str) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        cx.run_until_parked();
        let text = shown(view, cx);
        if done(&text) {
            return;
        }
        assert!(Instant::now() < deadline, "no {what} in {text:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[gpui::test]
fn a_command_typed_into_the_panel_runs_in_a_real_shell(cx: &mut TestAppContext) {
    let daemon = Daemon::start();
    let (view, cx) = open_app(cx, &daemon);
    click(cx, selector::COMPOSER_INPUT);
    cx.simulate_input("Try it");
    cx.simulate_keystrokes("enter");
    wait_until(cx, &view, "the new row", |view| has_row(view, "Try it"));

    // Opening the panel opens a first terminal, which gets the keyboard.
    click(cx, selector::TERMINAL_TOGGLE);
    until_shown(&view, cx, "prompt", |text| !text.trim().is_empty());
    // The words apart, so the line typed is not taken for what it prints.
    cx.simulate_input(if cfg!(windows) {
        "echo ('one' + 'iric')"
    } else {
        "echo one''iric"
    });
    cx.simulate_keystrokes("enter");
    until_shown(&view, cx, "output", |text| {
        text.lines().any(|line| line.trim() == "oneiric")
    });
}
