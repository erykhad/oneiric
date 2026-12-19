//! The conversation end to end in the desktop app: the root view, the
//! connection thread and a real in-process daemon whose threads run a fake
//! `claude` playing a recording. The selected thread's transcript is
//! followed, and a turn's reply shows in its conversation as it ends.

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use gpui::TestAppContext;
use oneiric::test_support::{Daemon, click, has_row, open_app, wait_until};
use oneiric_server::test_support::{FakeClaude, Recorded};
use oneiric_ui::elements::selector;
use oneiric_ui::view_model::transcript::Row;

#[gpui::test]
fn a_sent_message_and_claudes_reply_show_in_the_conversation(cx: &mut TestAppContext) {
    let claude = FakeClaude::playing([Recorded::new("2.1.352", "plain-turn", 0)]);
    let daemon = Daemon::start_with_claude(claude);
    let (view, cx) = open_app(cx, &daemon);

    click(cx, selector::COMPOSER_INPUT);
    cx.simulate_input("Say hello");
    click(cx, selector::NEW_THREAD_BUTTON);
    wait_until(cx, &view, "the new thread, selected", |view| {
        has_row(view, "Say hello") && view.model().selected_thread().is_some()
    });
    // Its transcript is followed: the empty page has come.
    wait_until(cx, &view, "the thread's empty transcript", |view| {
        view.model().transcript().is_empty()
    });

    click(cx, selector::MESSAGE_INPUT);
    cx.simulate_input("Reply with exactly the word: hello");
    cx.simulate_keystrokes("enter");
    wait_until(cx, &view, "claude's reply in the conversation", |view| {
        let rows = view.model().transcript_rows();
        rows.contains(&Row::Text {
            text: "hello".into(),
        }) && rows.contains(&Row::User {
            text: "Reply with exactly the word: hello".into(),
        })
    });
    assert!(cx.debug_bounds(selector::CONVERSATION).is_some());
}
