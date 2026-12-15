//! WebSocket server for the oneiric protocol.
//!
//! One connection = one client. The first frame must be
//! [`ClientMessage::Hello`]; the server answers with
//! [`ServerMessage::Welcome`], replays events after `resume_after`, then
//! streams live events and handles commands until the socket closes.
//!
//! Binds to loopback by default. Pairing and scoped auth for remote clients
//! are not implemented yet; do not expose this port beyond 127.0.0.1.

use axum::Router;
use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::response::Response;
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

async fn upgrade(ws: WebSocketUpgrade, State(engine): State<EngineHandle>) -> Response {
    ws.on_upgrade(move |socket| async move {
        if let Err(err) = Connection::new(socket, engine).run().await {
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
        let resume_after = self.handshake().await?;
        // Subscribe before reading the backlog so no event falls in between.
        let mut live = self.engine.subscribe();
        let latest_seq = self
            .engine
            .latest_seq()
            .await
            .map_err(ConnectionError::Engine)?;
        self.send(&ServerMessage::Welcome {
            protocol_version: PROTOCOL_VERSION,
            latest_seq,
        })
        .await?;
        self.last_sent = resume_after.unwrap_or(latest_seq);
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

    async fn handshake(&mut self) -> Result<Option<u64>, ConnectionError> {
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
                ..
            }) if protocol_version == PROTOCOL_VERSION => Ok(resume_after),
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
