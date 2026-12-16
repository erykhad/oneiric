//! The daemon must refuse connections a web page could make: browsers attach an
//! `Origin` header to every WebSocket, and DNS rebinding arrives with a foreign
//! `Host`. Loopback binding alone does not stop either.
//!
//! These assert `oneiric-server`'s behaviour (with `oneiric-loopback`'s
//! policy); they live here because they need a client on the other end.

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used)]

use oneiric_server::test_support::TestDaemon;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error, http::StatusCode};

async fn status_with_header(daemon: &TestDaemon, name: &'static str, value: &str) -> StatusCode {
    let mut request = daemon.url().into_client_request().unwrap();
    request.headers_mut().insert(name, value.parse().unwrap());
    match connect_async(request).await {
        Ok(_) => StatusCode::SWITCHING_PROTOCOLS,
        Err(Error::Http(response)) => response.status(),
        Err(other) => panic!("unexpected error: {other}"),
    }
}

#[tokio::test]
async fn daemon_refuses_browser_origins() {
    let daemon = TestDaemon::start().await;
    let status = status_with_header(&daemon, "origin", "https://evil.example").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn daemon_refuses_non_loopback_host() {
    let daemon = TestDaemon::start().await;
    let status = status_with_header(&daemon, "host", "evil.example:7878").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn daemon_accepts_localhost_host() {
    let daemon = TestDaemon::start().await;
    let status = status_with_header(&daemon, "host", "localhost:7878").await;
    assert_eq!(status, StatusCode::SWITCHING_PROTOCOLS);
}
