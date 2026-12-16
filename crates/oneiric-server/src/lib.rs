//! WebSocket server for the oneiric protocol.
//!
//! One connection = one client. The first frame must be
//! [`ClientMessage::Hello`]; the server answers with
//! [`ServerMessage::Welcome`] and streams what the engine's resume stream
//! yields (the events the client missed, then live ones; see
//! [`oneiric_engine::ResumeStream`]) while it handles commands, until the
//! socket closes. The connection only translates frames.
//!
//! Binds to loopback by default. Pairing and scoped auth for remote clients
//! are not implemented yet; do not expose this port beyond 127.0.0.1.
//!
//! Loopback binding does not keep web pages out: browsers let any site open
//! a WebSocket to 127.0.0.1, and DNS rebinding arrives with a foreign `Host`.
//! So every upgrade carrying an `Origin` header (all browsers send one) or a
//! non-loopback `Host` is refused with 403 ([`oneiric_loopback`]).

use axum::Router;
use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use oneiric_engine::{CommittedEvent, EngineError, EngineHandle};
use oneiric_protocol::{ClientMessage, PROTOCOL_VERSION, ServerMessage, WireEvent};
use tokio::net::TcpListener;
use tokio::sync::watch;

/// What every connection shares: the engine, and the signal to close.
#[derive(Clone)]
struct Shared {
    engine: EngineHandle,
    /// Becomes `true` when the server shuts down.
    shutdown: watch::Receiver<bool>,
}

/// Serve until the listener fails.
pub async fn serve(listener: TcpListener, engine: EngineHandle) -> std::io::Result<()> {
    serve_until(listener, engine, std::future::pending()).await
}

/// Serve until `shutdown` completes: then stop accepting and close every
/// open connection (clients reconnect and resume, as from any lost
/// connection).
pub async fn serve_until(
    listener: TcpListener,
    engine: EngineHandle,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let (closing, closed) = watch::channel(false);
    let app = Router::new().route("/ws", get(upgrade)).with_state(Shared {
        engine,
        shutdown: closed,
    });
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            shutdown.await;
            let _ = closing.send(true);
        })
        .await
}

/// Completes once the server shuts down (never, if it cannot any more).
async fn shut_down(shutdown: &mut watch::Receiver<bool>) {
    if shutdown.wait_for(|closing| *closing).await.is_err() {
        std::future::pending::<()>().await;
    }
}

async fn upgrade(
    ws: WebSocketUpgrade,
    headers: HeaderMap,
    State(shared): State<Shared>,
) -> Response {
    if let Err(reason) = oneiric_loopback::check_local_request(&headers) {
        tracing::warn!(reason, "refused websocket upgrade");
        return (StatusCode::FORBIDDEN, reason).into_response();
    }
    ws.on_upgrade(move |socket| async move {
        if let Err(err) = Connection::new(socket, shared).run().await {
            tracing::debug!(%err, "connection closed with error");
        }
    })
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
    shutdown: watch::Receiver<bool>,
}

impl Connection {
    fn new(socket: WebSocket, shared: Shared) -> Self {
        Self {
            socket,
            engine: shared.engine,
            shutdown: shared.shutdown,
        }
    }

    async fn run(mut self) -> Result<(), ConnectionError> {
        let (resume_after, client_log_id) = self.handshake().await?;
        let (opened, mut stream) = self
            .engine
            .open_stream(resume_after, client_log_id.as_deref())
            .await
            .map_err(ConnectionError::Engine)?;
        self.send(&ServerMessage::Welcome {
            protocol_version: PROTOCOL_VERSION,
            log_id: opened.log_id,
            latest_seq: opened.latest_seq,
            reset: opened.reset,
        })
        .await?;

        let mut shutdown = self.shutdown.clone();
        loop {
            tokio::select! {
                () = shut_down(&mut shutdown) => return Ok(()),
                incoming = self.socket.recv() => {
                    match incoming {
                        Some(Ok(Message::Text(text))) => self.handle_text(text.as_str()).await?,
                        Some(Ok(Message::Close(_))) | None => return Err(ConnectionError::Closed),
                        Some(Ok(_)) => {}
                        Some(Err(err)) => return Err(ConnectionError::Socket(err)),
                    }
                }
                event = stream.next() => {
                    match event.map_err(ConnectionError::Engine)? {
                        Some(event) => self.send_event(event).await?,
                        None => return Ok(()),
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

    async fn handle_text(&mut self, text: &str) -> Result<(), ConnectionError> {
        match serde_json::from_str::<ClientMessage>(text) {
            Ok(ClientMessage::Command {
                request_id,
                command,
            }) => {
                let reply = match self.engine.execute(command.into()).await {
                    Ok(_) => ServerMessage::Accepted { request_id },
                    Err(EngineError::Rejected(rule)) => ServerMessage::Rejected {
                        request_id,
                        reason: rule.to_string(),
                    },
                    // The store's transaction failed: nothing was committed.
                    Err(EngineError::Store(err)) => ServerMessage::Failed {
                        request_id,
                        reason: err.to_string(),
                    },
                    // Whether it committed cannot be known: close without a
                    // reply, and the client finds out when it resumes.
                    Err(err @ EngineError::Stopped) => return Err(ConnectionError::Engine(err)),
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
