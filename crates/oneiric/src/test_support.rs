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
use oneiric_client::{Client, Incoming, Reply, Resume};
use oneiric_protocol::{ServerMessage, ThreadId, WireCommand, WireThread, WireThreadStatus};
use oneiric_server::test_support::{FAKE_VERSION, FakeClaude, FakeUpdater, FakeUsage, TestDaemon};
use oneiric_server::updates::UpdateOptions;
use oneiric_ui::view_model::ConnectionStatus;
use oneiric_ui::views::WorkspaceView;

pub use oneiric_ui::test_support::{click, composer_text, status_label};

use crate::AppView;
use crate::keymap_file::KeymapFile;
use crate::preferences::Preferences;
use crate::unsent::UnsentFile;

/// A real daemon (server, engine, SQLite store) on its own runtime.
pub struct Daemon {
    runtime: tokio::runtime::Runtime,
    daemon: TestDaemon,
}

impl Daemon {
    pub fn start() -> Self {
        let runtime = Self::runtime();
        let daemon = runtime.block_on(TestDaemon::start());
        Self { runtime, daemon }
    }

    /// A daemon whose plan usage is `usage`'s (never the real `claude`'s).
    pub fn start_with_usage(usage: FakeUsage) -> Self {
        let runtime = Self::runtime();
        let daemon = runtime.block_on(TestDaemon::start_with_usage(usage));
        Self { runtime, daemon }
    }

    /// A daemon on disk whose threads run `claude`, a fake that plays
    /// recordings (never the real `claude`).
    pub fn start_with_claude(claude: FakeClaude) -> Self {
        let runtime = Self::runtime();
        let daemon = runtime.block_on(TestDaemon::start_on_disk_with_claude(claude));
        Self { runtime, daemon }
    }

    /// Have the daemon update itself through `updater` from now on, as
    /// one of `version` that checks at once: it is started again, on the
    /// same address and state if it is on disk.
    pub fn restart_with_updater(&mut self, version: &str, updater: FakeUpdater) {
        let options = UpdateOptions {
            first_after: Duration::ZERO,
            ..UpdateOptions::default()
        };
        self.runtime
            .block_on(self.daemon.restart_as(version, updater, options));
    }

    /// A daemon on disk of [`FAKE_VERSION`] that updates itself through
    /// `updater`, checking at once.
    pub fn start_with_updater(updater: FakeUpdater) -> Self {
        let runtime = Self::runtime();
        let daemon = runtime.block_on(TestDaemon::start_on_disk());
        let mut daemon = Self { runtime, daemon };
        daemon.restart_with_updater(FAKE_VERSION, updater);
        daemon
    }

    /// Wait until the daemon has stopped for an update.
    pub fn until_stopped(&mut self) {
        self.runtime.block_on(self.daemon.until_stopped());
    }

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap()
    }

    pub fn url(&self) -> String {
        self.daemon.url()
    }

    /// The daemon's `settings.json`, which it follows as `oneiricd` does.
    pub fn settings_file(&self) -> std::path::PathBuf {
        self.daemon.settings_file()
    }

    /// Have a separate client send `command`; panics if it is refused.
    pub fn send(&self, command: WireCommand) -> Reply {
        self.runtime.block_on(async {
            let (mut client, _) = Client::connect(&self.url(), "check", Resume::LiveOnly)
                .await
                .unwrap();
            client.send_command(command, ()).await.unwrap();
            loop {
                if let Incoming::Reply((), reply) = client.next_message().await.unwrap() {
                    assert!(
                        matches!(reply, Reply::Accepted | Reply::Created(_)),
                        "{reply:?}"
                    );
                    return reply;
                }
            }
        })
    }

    /// Have a new thread, made by a separate client, start a turn, until
    /// its agent waits for an approval.
    pub fn start_a_turn(&self) {
        let commands = [
            WireCommand::CreateThread {
                setup: Default::default(),
                issue: None,
                model: None,
                title: "at work".into(),
                project_id: None,
            },
            WireCommand::SendMessage {
                attachments: Vec::new(),
                thread_id: ThreadId::new(1),
                text: "go".into(),
            },
        ];
        self.runtime.block_on(async {
            let (mut client, _) = Client::connect(&self.url(), "check", Resume::LiveOnly)
                .await
                .unwrap();
            for command in commands {
                client.send_command(command, ()).await.unwrap();
            }
            loop {
                if let Incoming::Message(ServerMessage::ThreadUpserted { thread, .. }) =
                    client.next_message().await.unwrap()
                    && thread.status == WireThreadStatus::NeedsApproval
                {
                    return;
                }
            }
        });
    }

    /// The daemon's threads, read by a separate client.
    pub fn threads(&self) -> Vec<WireThread> {
        self.runtime.block_on(async {
            let (mut client, _) = Client::<()>::connect(&self.url(), "check", Resume::FromStart)
                .await
                .unwrap();
            loop {
                if let Incoming::Message(ServerMessage::Snapshot { threads, .. }) =
                    client.next_message().await.unwrap()
                {
                    return threads;
                }
            }
        })
    }
}

/// A 960×640 test window with the app's root view ([`AppView`], as
/// `oneiric::run` builds it, keys bound) connected to `daemon`, once it is
/// connected; and its workspace.
pub fn open_app<'a>(
    cx: &'a mut TestAppContext,
    daemon: &Daemon,
) -> (Entity<WorkspaceView>, &'a mut VisualTestContext) {
    let (app, cx) = open_root(cx, daemon);
    let view = cx.update(|_, cx| app.read(cx).workspace().clone());
    (view, cx)
}

/// [`open_app`], returning the root view itself. The app keeps its client
/// preferences in the daemon's temporary config directory, so a test never
/// touches a real one.
pub fn open_root<'a>(
    cx: &'a mut TestAppContext,
    daemon: &Daemon,
) -> (Entity<AppView>, &'a mut VisualTestContext) {
    open_root_at(cx, daemon, None)
}

/// [`open_root`], started at the thread `open`, if one is given, as
/// `oneiric::run` starts it for a notification clicked after the app quit.
pub fn open_root_at<'a>(
    cx: &'a mut TestAppContext,
    daemon: &Daemon,
    open: Option<ThreadId>,
) -> (Entity<AppView>, &'a mut VisualTestContext) {
    let config_dir = daemon.settings_file().parent().unwrap().to_path_buf();
    // The connection thread wakes GPUI tasks from outside the test scheduler.
    cx.executor().allow_parking();
    cx.update(oneiric_ui::init).unwrap();
    cx.update(crate::notify::set_identity);
    cx.update(crate::app::set_menus);
    let connection = crate::connection::start(daemon.url()).unwrap();
    let mut root = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let preferences = Preferences::load(&config_dir);
        let keymap_file = KeymapFile::load(&config_dir);
        let unsent = UnsentFile::take(&config_dir);
        let app =
            cx.new(|cx| AppView::new(connection, preferences, keymap_file, unsent, window, cx));
        if let Some(id) = open {
            app.update(cx, |app, cx| app.open_thread(id, window, cx));
        }
        root = Some(app.clone());
        Root::new(app, window, cx)
    });
    cx.simulate_resize(size(px(960.0), px(640.0)));
    let root = root.unwrap();
    let view = cx.update(|_, cx| root.read(cx).workspace().clone());
    wait_until(cx, &view, "the connection", |view| {
        view.model().status() == &ConnectionStatus::Connected
    });
    (root, cx)
}

/// Run the windows until `done` holds for the app; panics after 10 s.
pub fn wait_for_app(
    cx: &mut VisualTestContext,
    app: &Entity<AppView>,
    what: &str,
    done: impl Fn(&AppView, &gpui::App) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        cx.run_until_parked();
        if cx.update(|_, cx| done(app.read(cx), cx)) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Run the window until `done` holds for the workspace; panics after 10 s.
pub fn wait_until(
    cx: &mut VisualTestContext,
    view: &Entity<WorkspaceView>,
    what: &str,
    done: impl Fn(&WorkspaceView) -> bool,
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

pub fn has_row(view: &WorkspaceView, title: &str) -> bool {
    view.model().threads().iter().any(|row| row.title == title)
}
