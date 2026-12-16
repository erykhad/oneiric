//! The desktop app in a GPUI test window against a real in-process daemon,
//! for tests in this and other crates. Behind the `test-support` feature,
//! which only `[dev-dependencies]` enable.
//!
//! The daemon and the connection thread run on real threads, so
//! [`open_app`] lets the GPUI test scheduler park and [`wait_until`] polls
//! with a real-time deadline.

// Starting a daemon is what this module is for. Tests that use it start one
// too, so they belong in a crate's tests/ (clippy.toml, disallowed-types,
// which also lists `Daemon`).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::{Duration, Instant};

use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext, px, size};
use gpui_component::Root;
use oneiric_client::{Client, Incoming, Resume};
use oneiric_protocol::{ServerMessage, WireEvent};
use oneiric_test_support::TestDaemon;
use oneiric_ui::view_model::ConnectionStatus;
use oneiric_ui::views::ThreadListView;

pub use oneiric_ui::test_support::{click, composer_text, status_label};

use crate::AppView;

/// A real daemon (server, engine, SQLite store) on its own runtime.
pub struct Daemon {
    runtime: tokio::runtime::Runtime,
    daemon: TestDaemon,
}

impl Daemon {
    pub fn start() -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let daemon = runtime.block_on(TestDaemon::start());
        Self { runtime, daemon }
    }

    pub fn url(&self) -> String {
        self.daemon.url()
    }

    /// Every event in the daemon's log, read by a separate client.
    pub fn events(&self) -> Vec<WireEvent> {
        self.runtime.block_on(async {
            let (mut client, welcome) =
                Client::<()>::connect(&self.url(), "check", Resume::FromStart)
                    .await
                    .unwrap();
            let mut events = Vec::new();
            while (events.len() as u64) < welcome.latest_seq {
                if let Incoming::Message(ServerMessage::Event { event, .. }) =
                    client.next_message().await.unwrap()
                {
                    events.push(event);
                }
            }
            events
        })
    }
}

/// A 960×640 test window with the app's root view ([`AppView`], as
/// `oneiric::run` builds it) connected to `daemon`, once it is connected.
pub fn open_app<'a>(
    cx: &'a mut TestAppContext,
    daemon: &Daemon,
) -> (Entity<ThreadListView>, &'a mut VisualTestContext) {
    // The connection thread wakes GPUI tasks from outside the test scheduler.
    cx.executor().allow_parking();
    cx.update(oneiric_ui::init);
    let connection = crate::connection::start(daemon.url()).unwrap();
    let mut view = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let app = cx.new(|cx| AppView::new(connection, window, cx));
        view = Some(app.read(cx).thread_list().clone());
        Root::new(app, window, cx)
    });
    cx.simulate_resize(size(px(960.0), px(640.0)));
    let view = view.unwrap();
    wait_until(cx, &view, "the connection", |view| {
        view.model().status() == &ConnectionStatus::Connected
    });
    (view, cx)
}

/// Run the window until `done` holds for the thread list; panics after 10 s.
pub fn wait_until(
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
        let status = status_label(view, cx);
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {what}; status line: {status}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub fn has_row(view: &ThreadListView, title: &str) -> bool {
    view.model().rows().iter().any(|row| row.title == title)
}
