//! Click-through tests: the desktop app's real wiring (the thread list view,
//! the connection thread, the protocol client) against a real in-process
//! daemon (`TestDaemon`: server, engine, SQLite store). Input goes through
//! GPUI's dispatch in a test window; clicks land on the bounds recorded for
//! debug selectors, never on hard-coded coordinates.
//!
//! The daemon and the connection thread run on real threads, so the GPUI test
//! scheduler is allowed to park and the tests poll with a real-time deadline.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::{Duration, Instant};

use gpui::{Entity, Modifiers, TestAppContext, VisualContext as _, VisualTestContext, px, size};
use gpui_component::Root;
use oneiric::driver;
use oneiric_client::{Client, Resume};
use oneiric_protocol::{ServerMessage, WireEvent};
use oneiric_test_support::TestDaemon;
use oneiric_ui::elements::selector;
use oneiric_ui::view_model::{CommandNotice, ConnectionStatus};
use oneiric_ui::views::ThreadListView;

struct Daemon {
    runtime: tokio::runtime::Runtime,
    daemon: TestDaemon,
}

impl Daemon {
    fn start() -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let daemon = runtime.block_on(TestDaemon::start());
        Self { runtime, daemon }
    }

    /// Every event in the daemon's log, read by a separate client.
    fn events(&self) -> Vec<WireEvent> {
        self.runtime.block_on(async {
            let (mut client, welcome) =
                Client::connect(&self.daemon.url(), "check", Resume::FromStart)
                    .await
                    .unwrap();
            let mut events = Vec::new();
            while (events.len() as u64) < welcome.latest_seq {
                if let ServerMessage::Event { event, .. } = client.next_message().await.unwrap() {
                    events.push(event);
                }
            }
            events
        })
    }
}

fn open_app<'a>(
    cx: &'a mut TestAppContext,
    daemon: &Daemon,
) -> (Entity<ThreadListView>, &'a mut VisualTestContext) {
    // The connection thread wakes GPUI tasks from outside the test scheduler.
    cx.executor().allow_parking();
    cx.update(oneiric_ui::init);
    let connection = oneiric::connection::start(daemon.daemon.url()).unwrap();
    let mut view = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let list = oneiric::app::thread_list(connection, window, cx);
        view = Some(list.clone());
        Root::new(list, window, cx)
    });
    cx.simulate_resize(size(px(960.0), px(640.0)));
    let view = view.unwrap();
    wait_until(cx, &view, "the connection", |view| {
        view.model().status() == &ConnectionStatus::Connected
    });
    (view, cx)
}

fn wait_until(
    cx: &mut VisualTestContext,
    view: &Entity<ThreadListView>,
    what: &str,
    done: impl Fn(&ThreadListView) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        cx.run_until_parked();
        if cx.update(|_, cx| done(view.read(cx))) {
            return;
        }
        let status = cx.update(|_, cx| view.read(cx).model().status_label());
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {what}; status line: {status}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} was not painted"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

fn has_row(view: &ThreadListView, title: &str) -> bool {
    view.model().rows().iter().any(|row| row.title == title)
}

fn composer_text(view: &Entity<ThreadListView>, cx: &mut VisualTestContext) -> String {
    cx.update(|_, cx| view.read(cx).composer_text(cx))
}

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
        daemon.events(),
        [WireEvent::ThreadCreated {
            thread_id: 1,
            title: "abc".into(),
            created_at_ms: 1_000,
        }]
    );
}
