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
use oneiric_protocol::{ThreadId, WireThread};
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
    assert_eq!(
        daemon.threads(),
        [WireThread {
            model: None,
            thread_id: ThreadId::new(1),
            project_id: None,
            title: "abc".into(),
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
