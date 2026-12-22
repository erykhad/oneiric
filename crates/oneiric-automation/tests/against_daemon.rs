#![cfg(debug_assertions)]
//! The input driver against the real desktop wiring and a real in-process
//! daemon: what an agent's `click` and `type_text` do through the dev-only
//! MCP server, minus the HTTP. Same harness as `oneiric`'s click-through tests
//! (`oneiric::test_support`).

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use gpui::{TestAppContext, VisualContext as _};
use oneiric::test_support::{Daemon, composer_text, has_row, open_app, wait_until};
use oneiric_automation::driver;
use oneiric_protocol::ThreadId;
use oneiric_ui::elements::selector;

#[gpui::test]
async fn the_driver_types_like_a_keyboard_against_the_daemon(cx: &mut TestAppContext) {
    // A newline is Enter: "abc" is submitted and the composer cleared before
    // "def" is typed, as with real input.
    let daemon = Daemon::start();
    let (view, cx) = open_app(cx, &daemon);
    let window = cx.window_handle();
    let frame = driver::fresh_frame(window, &mut cx.to_async())
        .await
        .unwrap();
    let (_, gesture) = driver::click(&frame, selector::COMPOSER_INPUT).unwrap();
    driver::perform(gesture, window, &mut cx.to_async())
        .await
        .unwrap();

    let gesture = driver::type_text("abc\ndef").unwrap();
    driver::perform(gesture, window, &mut cx.to_async())
        .await
        .unwrap();

    wait_until(cx, &view, "the new row", |view| has_row(view, "abc"));
    assert_eq!(composer_text(&view, cx), "def");
    // Its message is its first turn, so how it stands is that turn's to say.
    let threads = daemon.threads();
    let [thread] = &threads[..] else {
        panic!("one thread: {threads:?}");
    };
    assert_eq!(
        (thread.thread_id, thread.project_id, thread.title.as_str()),
        (ThreadId::new(1), None, "abc")
    );
    assert_eq!(thread.created_at_ms, 1_000);
}
