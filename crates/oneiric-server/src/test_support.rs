//! An in-process daemon for tests in this and other crates, behind the
//! `test-support` feature: enable it only from `[dev-dependencies]` (or
//! another crate's `test-support` feature), never in a shipped build. It
//! wires the engine and the server as `oneiricd` does, with a settings
//! file of its own in a temporary directory ([`TestDaemon::settings_file`]).

// Tests may panic on setup failure; that is the point of a test helper.
#![allow(clippy::expect_used)]
// This module defines TestDaemon, which clippy.toml keeps out of src/ elsewhere.
#![allow(clippy::disallowed_types)]

use std::net::SocketAddr;

use oneiric_core::Timestamp;
use oneiric_engine::{Clock, EngineHandle, NoExecutor};
use oneiric_protocol::settings::SettingOverride;
use oneiric_settings::Watched;
use oneiric_store::Store;
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

/// A clock that always returns the same instant, for stable snapshots.
pub struct FixedClock(pub Timestamp);

impl Clock for FixedClock {
    fn now(&self) -> Timestamp {
        self.0
    }
}

/// A daemon on an ephemeral loopback port, by default with an in-memory
/// store. One started on disk ([`TestDaemon::start_on_disk`]) can be
/// restarted on the same port, keeping its log or with a fresh one, so a
/// client's reconnect and resume can be tested.
pub struct TestDaemon {
    addr: SocketAddr,
    running: Running,
    /// The directory of an on-disk daemon's databases.
    dir: Option<tempfile::TempDir>,
    /// Which database file in `dir` is current; a wipe moves to the next.
    generation: u32,
    /// Holds the settings file; kept across restarts.
    config: tempfile::TempDir,
    settings: Watched,
    /// What outranks the settings file, as `RUST_LOG` does in `oneiricd`.
    overrides: Vec<(String, SettingOverride)>,
}

struct Running {
    task: JoinHandle<()>,
    stop: Option<oneshot::Sender<()>>,
    /// Stopped after the server, so the store is closed before the next
    /// daemon opens it.
    engine: Option<EngineHandle>,
}

impl TestDaemon {
    pub async fn start() -> Self {
        Self::start_with(Store::open_in_memory().expect("in-memory store")).await
    }

    /// A daemon on `store` (a file a test has prepared, say).
    pub async fn start_with(store: Store) -> Self {
        Self::start_overridden(store, Vec::new()).await
    }

    /// An in-memory daemon where `overrides` outrank its settings file, as
    /// `RUST_LOG` outranks `log.level` in `oneiricd`.
    pub async fn start_with_overrides(overrides: Vec<(String, SettingOverride)>) -> Self {
        let store = Store::open_in_memory().expect("in-memory store");
        Self::start_overridden(store, overrides).await
    }

    async fn start_overridden(store: Store, overrides: Vec<(String, SettingOverride)>) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("bind");
        let addr = listener.local_addr().expect("local addr");
        let config = tempfile::tempdir().expect("temporary directory");
        let settings = Watched::start(config.path().join(oneiric_settings::FILE_NAME));
        let mut daemon = Self {
            addr,
            running: Running::idle(),
            dir: None,
            generation: 0,
            config,
            settings,
            overrides,
        };
        daemon.running = Running::serve(listener, store, daemon.daemon_settings());
        daemon
    }

    fn daemon_settings(&self) -> crate::DaemonSettings {
        self.overrides.iter().fold(
            crate::DaemonSettings::of(&self.settings),
            |settings, (key, by)| settings.overridden(key, by.clone()),
        )
    }

    /// A daemon whose log is a file in a temporary directory.
    pub async fn start_on_disk() -> Self {
        let dir = tempfile::tempdir().expect("temporary directory");
        let store = Store::open(&dir.path().join("state-0.sqlite")).expect("store");
        let mut daemon = Self::start_with(store).await;
        daemon.dir = Some(dir);
        daemon
    }

    pub fn url(&self) -> String {
        format!("ws://{}/ws", self.addr)
    }

    /// The daemon's `settings.json` (absent until a test writes it). The
    /// daemon follows changes to it, as `oneiricd` does.
    pub fn settings_file(&self) -> std::path::PathBuf {
        self.config.path().join(oneiric_settings::FILE_NAME)
    }

    /// Stop the daemon (closing every connection) and start it again on the
    /// same port and the same log.
    pub async fn restart(&mut self) {
        let store = self.reopen(self.generation);
        self.run_again(store).await;
    }

    /// Stop the daemon and start it again on the same port with a new,
    /// empty log, as if its state had been wiped.
    pub async fn wipe(&mut self) {
        let store = self.reopen(self.generation + 1);
        self.generation += 1;
        self.run_again(store).await;
    }

    fn reopen(&self, generation: u32) -> Store {
        let dir = self.dir.as_ref().expect("restart needs a daemon on disk");
        Store::open(&dir.path().join(format!("state-{generation}.sqlite"))).expect("store")
    }

    async fn run_again(&mut self, store: Store) {
        self.running.stop().await;
        let listener = TcpListener::bind(self.addr).await.expect("bind again");
        self.running = Running::serve(listener, store, self.daemon_settings());
    }
}

impl Running {
    /// Nothing running yet.
    fn idle() -> Self {
        Self {
            task: tokio::spawn(async {}),
            stop: None,
            engine: None,
        }
    }

    fn serve(listener: TcpListener, store: Store, settings: crate::DaemonSettings) -> Self {
        let clock = FixedClock(Timestamp::from_millis(1_000));
        let engine = oneiric_engine::spawn(store, clock, NoExecutor).expect("engine");
        let (stop, stopped) = oneshot::channel::<()>();
        let served = engine.clone();
        let task = tokio::spawn(async move {
            let shutdown = async move {
                let _ = stopped.await;
            };
            let _ = crate::serve_until(listener, served, settings, shutdown).await;
        });
        Self {
            task,
            stop: Some(stop),
            engine: Some(engine),
        }
    }

    async fn stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        let _ = (&mut self.task).await;
        if let Some(engine) = self.engine.take() {
            engine.shutdown().await;
        }
    }
}

impl Drop for TestDaemon {
    fn drop(&mut self) {
        self.running.task.abort();
    }
}
