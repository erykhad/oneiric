//! Click-through tests: the desktop app's real wiring (the root view
//! `AppView`, the thread list view, the connection thread, the protocol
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
use oneiric_protocol::WireEvent;
use oneiric_ui::elements::selector;
use oneiric_ui::view_model::CommandNotice;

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
        daemon.events(),
        [WireEvent::ThreadCreated {
            thread_id: 1,
            title: "Fix login".into(),
            created_at_ms: 1_000,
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
    assert_eq!(daemon.events().len(), 1);
}

#[gpui::test]
fn the_daemon_rejecting_an_empty_title_shows_in_the_status_line(cx: &mut TestAppContext) {
    let daemon = Daemon::start();
    let (view, cx) = open_app(cx, &daemon);

    click(cx, selector::NEW_THREAD_BUTTON);

    wait_until(cx, &view, "the rejection", |view| {
        matches!(view.model().notice(), Some(CommandNotice::Rejected(_)))
    });
    let status = cx.update(|_, cx| view.read(cx).model().status_label());
    assert_eq!(
        status,
        "0 threads · last command rejected: thread title must not be empty"
    );
    assert!(cx.update(|_, cx| view.read(cx).model().rows().is_empty()));
    assert!(daemon.events().is_empty());
}
