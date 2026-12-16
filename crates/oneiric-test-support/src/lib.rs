//! Helpers shared by tests across the workspace. Never a normal dependency.

// Tests may panic on setup failure; that is the point of a test helper.
#![allow(clippy::expect_used)]
// This crate defines TestDaemon, which clippy.toml keeps out of src/ elsewhere.
#![allow(clippy::disallowed_types)]

use std::net::SocketAddr;

use oneiric_core::Timestamp;
use oneiric_engine::Clock;
use oneiric_store::Store;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

/// A clock that always returns the same instant, for stable snapshots.
pub struct FixedClock(pub Timestamp);

impl Clock for FixedClock {
    fn now(&self) -> Timestamp {
        self.0
    }
}

/// A daemon on an ephemeral loopback port, by default with an in-memory
/// store.
pub struct TestDaemon {
    addr: SocketAddr,
    task: JoinHandle<()>,
}

impl TestDaemon {
    pub async fn start() -> Self {
        Self::start_with(Store::open_in_memory().expect("in-memory store")).await
    }

    /// A daemon on `store` (a file a test has prepared, say).
    pub async fn start_with(store: Store) -> Self {
        let engine = oneiric_engine::spawn(store, FixedClock(Timestamp::from_millis(1_000)))
            .expect("engine");
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("bind");
        let addr = listener.local_addr().expect("local addr");
        let task = tokio::spawn(async move {
            let _ = oneiric_server::serve(listener, engine).await;
        });
        Self { addr, task }
    }

    pub fn url(&self) -> String {
        format!("ws://{}/ws", self.addr)
    }
}

impl Drop for TestDaemon {
    fn drop(&mut self) {
        self.task.abort();
    }
}
