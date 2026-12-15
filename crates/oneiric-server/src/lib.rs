//! WebSocket server for the oneiric protocol.
//!
//! One connection = one client. The first frame must be
//! [`ClientMessage::Hello`]; the server answers with
//! [`ServerMessage::Welcome`], replays events after the resume point (see
//! [`start_point`]), then
//! streams live events and handles commands until the socket closes.
//!
//! Binds to loopback by default. Pairing and scoped auth for remote clients
//! are not implemented yet; do not expose this port beyond 127.0.0.1.
//!
//! Loopback binding does not keep web pages out: browsers let any site open
//! a WebSocket to 127.0.0.1, and DNS rebinding arrives with a foreign `Host`.
//! So every upgrade carrying an `Origin` header (all browsers send one) or a
//! non-loopback `Host` is refused with 403.

use std::net::IpAddr;

use axum::Router;
use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use oneiric_engine::{CommittedEvent, EngineHandle};
use oneiric_protocol::{ClientMessage, PROTOCOL_VERSION, ServerMessage, WireEvent};
use tokio::net::TcpListener;
use tokio::sync::broadcast;

/// Upper bound on events sent in one catch-up batch.
const CATCH_UP_BATCH: usize = 500;

pub fn router(engine: EngineHandle) -> Router {
    Router::new().route("/ws", get(upgrade)).with_state(engine)
}

/// Serve until the listener fails.
pub async fn serve(listener: TcpListener, engine: EngineHandle) -> std::io::Result<()> {
    axum::serve(listener, router(engine)).await
}

async fn upgrade(
    ws: WebSocketUpgrade,
    headers: HeaderMap,
    State(engine): State<EngineHandle>,
) -> Response {
    if let Err(reason) = check_local_request(&headers) {
        tracing::warn!(reason, "refused websocket upgrade");
        return (StatusCode::FORBIDDEN, reason).into_response();
    }
    ws.on_upgrade(move |socket| async move {
        if let Err(err) = Connection::new(socket, engine).run().await {
            tracing::debug!(%err, "connection closed with error");
        }
    })
}

/// Where to start streaming for a client, and whether it must reset.
///
/// Returns `(last_sent, reset)`: events after `last_sent` are replayed. A
/// resume point is trusted only if it names this log and does not run past
/// its end; anything else (wiped state, lost commits, another daemon) resets
/// the client and replays from the start.
pub fn start_point(
    resume_after: Option<u64>,
    client_log_id: Option<&str>,
    log_id: &str,
    latest_seq: u64,
) -> (u64, bool) {
    match resume_after {
        None => (latest_seq, false),
        Some(0) => (0, false),
        Some(seq) if client_log_id == Some(log_id) && seq <= latest_seq => (seq, false),
        Some(_) => (0, true),
    }
}

/// Accept only requests a local, non-browser client would make.
fn check_local_request(headers: &HeaderMap) -> Result<(), &'static str> {
    if headers.contains_key(header::ORIGIN) {
        return Err("browser origins may not connect to oneiricd");
    }
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .ok_or("missing Host header")?;
    if is_loopback_host(host) {
        Ok(())
    } else {
        Err("Host must be a loopback address")
    }
}

/// True for `localhost`, `127.x.x.x` and `[::1]`, with or without a port.
fn is_loopback_host(host: &str) -> bool {
    let name = if let Some(rest) = host.strip_prefix('[') {
        rest.split_once(']').map_or(rest, |(inside, _)| inside)
    } else {
        match host.rsplit_once(':') {
            Some((name, port)) if port.chars().all(|c| c.is_ascii_digit()) => name,
            _ => host,
        }
    };
    name.eq_ignore_ascii_case("localhost")
        || name.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

#[derive(Debug)]
enum ConnectionError {
    Closed,
    Protocol(String),
    Socket(axum::Error),
    Engine(oneiric_engine::EngineError),
}

impl std::fmt::Display for ConnectionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Closed => write!(f, "client closed the connection"),
            Self::Protocol(message) => write!(f, "protocol error: {message}"),
            Self::Socket(err) => write!(f, "socket error: {err}"),
            Self::Engine(err) => write!(f, "engine error: {err}"),
        }
    }
}

struct Connection {
    socket: WebSocket,
    engine: EngineHandle,
    last_sent: u64,
}

impl Connection {
    fn new(socket: WebSocket, engine: EngineHandle) -> Self {
        Self {
            socket,
            engine,
            last_sent: 0,
        }
    }

    async fn run(mut self) -> Result<(), ConnectionError> {
        let (resume_after, client_log_id) = self.handshake().await?;
        // Subscribe before reading the backlog so no event falls in between.
        let mut live = self.engine.subscribe();
        let latest_seq = self
            .engine
            .latest_seq()
            .await
            .map_err(ConnectionError::Engine)?;
        let log_id = self.engine.log_id().to_owned();
        let (last_sent, reset) =
            start_point(resume_after, client_log_id.as_deref(), &log_id, latest_seq);
        self.send(&ServerMessage::Welcome {
            protocol_version: PROTOCOL_VERSION,
            log_id,
            latest_seq,
            reset,
        })
        .await?;
        self.last_sent = last_sent;
        self.catch_up().await?;

        loop {
            tokio::select! {
                incoming = self.socket.recv() => {
                    match incoming {
                        Some(Ok(Message::Text(text))) => self.handle_text(text.as_str()).await?,
                        Some(Ok(Message::Close(_))) | None => return Err(ConnectionError::Closed),
                        Some(Ok(_)) => {}
                        Some(Err(err)) => return Err(ConnectionError::Socket(err)),
                    }
                }
                event = live.recv() => {
                    match event {
                        Ok(event) => self.send_event(event).await?,
                        Err(broadcast::error::RecvError::Lagged(_)) => self.catch_up().await?,
                        Err(broadcast::error::RecvError::Closed) => return Ok(()),
                    }
                }
            }
        }
    }

    async fn handshake(&mut self) -> Result<(Option<u64>, Option<String>), ConnectionError> {
        let text = loop {
            match self.socket.recv().await {
                Some(Ok(Message::Text(text))) => break text,
                Some(Ok(Message::Close(_))) | None => return Err(ConnectionError::Closed),
                Some(Ok(_)) => {}
                Some(Err(err)) => return Err(ConnectionError::Socket(err)),
            }
        };
        match serde_json::from_str::<ClientMessage>(text.as_str()) {
            Ok(ClientMessage::Hello {
                protocol_version,
                resume_after,
                log_id,
                ..
            }) if protocol_version == PROTOCOL_VERSION => Ok((resume_after, log_id)),
            Ok(ClientMessage::Hello {
                protocol_version, ..
            }) => {
                let message = format!(
                    "unsupported protocol version {protocol_version}; server speaks {PROTOCOL_VERSION}"
                );
                self.send(&ServerMessage::Error {
                    message: message.clone(),
                })
                .await?;
                Err(ConnectionError::Protocol(message))
            }
            Ok(_) | Err(_) => {
                let message = "first message must be hello".to_owned();
                self.send(&ServerMessage::Error {
                    message: message.clone(),
                })
                .await?;
                Err(ConnectionError::Protocol(message))
            }
        }
    }

    /// Send every committed event after `last_sent`, in batches.
    async fn catch_up(&mut self) -> Result<(), ConnectionError> {
        loop {
            let batch = self
                .engine
                .read_after(self.last_sent, CATCH_UP_BATCH)
                .await
                .map_err(ConnectionError::Engine)?;
            let done = batch.len() < CATCH_UP_BATCH;
            for event in batch {
                self.send_event(event).await?;
            }
            if done {
                return Ok(());
            }
        }
    }

    async fn handle_text(&mut self, text: &str) -> Result<(), ConnectionError> {
        match serde_json::from_str::<ClientMessage>(text) {
            Ok(ClientMessage::Command {
                request_id,
                command,
            }) => {
                let reply = match self.engine.execute(command.into()).await {
                    Ok(_) => ServerMessage::Accepted { request_id },
                    Err(err) => ServerMessage::Rejected {
                        request_id,
                        reason: err.to_string(),
                    },
                };
                self.send(&reply).await
            }
            Ok(ClientMessage::Hello { .. }) => {
                self.send(&ServerMessage::Error {
                    message: "hello may only be sent once".into(),
                })
                .await
            }
            Err(err) => {
                self.send(&ServerMessage::Error {
                    message: format!("malformed message: {err}"),
                })
                .await
            }
        }
    }

    async fn send_event(&mut self, event: CommittedEvent) -> Result<(), ConnectionError> {
        if event.seq <= self.last_sent {
            return Ok(());
        }
        self.last_sent = event.seq;
        self.send(&ServerMessage::Event {
            seq: event.seq,
            event: WireEvent::from(&event.event),
        })
        .await
    }

    async fn send(&mut self, message: &ServerMessage) -> Result<(), ConnectionError> {
        let text = serde_json::to_string(message)
            .map_err(|err| ConnectionError::Protocol(err.to_string()))?;
        self.socket
            .send(Message::Text(text.into()))
            .await
            .map_err(ConnectionError::Socket)
    }
}

#[cfg(test)]
mod tests {
    use super::{is_loopback_host, start_point};

    #[test]
    fn resume_points_are_trusted_only_within_the_same_log() {
        assert_eq!(start_point(None, None, "log", 7), (7, false));
        assert_eq!(start_point(Some(0), None, "log", 7), (0, false));
        assert_eq!(start_point(Some(3), Some("log"), "log", 7), (3, false));
        assert_eq!(start_point(Some(7), Some("log"), "log", 7), (7, false));
        // Past the end of the log: state was wiped or commits were lost.
        assert_eq!(start_point(Some(8), Some("log"), "log", 7), (0, true));
        // Another log, or no log id at all.
        assert_eq!(start_point(Some(3), Some("other"), "log", 7), (0, true));
        assert_eq!(start_point(Some(3), None, "log", 7), (0, true));
    }

    #[test]
    fn loopback_hosts_are_recognised() {
        for host in [
            "localhost",
            "LOCALHOST:7878",
            "127.0.0.1",
            "127.0.0.1:7878",
            "[::1]:7878",
            "[::1]",
        ] {
            assert!(is_loopback_host(host), "{host} should be loopback");
        }
        for host in [
            "evil.example",
            "evil.example:7878",
            "192.168.1.5:7878",
            "localhost.evil.example",
            "[2001:db8::1]:80",
            "",
        ] {
            assert!(!is_loopback_host(host), "{host} should not be loopback");
        }
    }
}
