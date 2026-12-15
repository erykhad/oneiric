//! Client side of the oneiric protocol.
//!
//! [`Client::connect`] performs the hello/welcome handshake. Pass a
//! [`Resume`] point from an earlier connection ([`Client::resume_point`]) to
//! have the daemon replay what was missed. If the daemon cannot honour it, the
//! returned [`Welcome`] has `reset` set and the caller must discard its state.

use futures_util::{SinkExt, StreamExt};
use oneiric_protocol::{ClientMessage, PROTOCOL_VERSION, ServerMessage, WireCommand};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("websocket: {0}")]
    Socket(#[from] tokio_tungstenite::tungstenite::Error),
    #[error("malformed server message: {0}")]
    Decode(#[from] serde_json::Error),
    #[error("daemon refused the connection: {0}")]
    Refused(String),
    #[error("unexpected message during handshake: {0:?}")]
    Unexpected(Box<ServerMessage>),
    #[error("connection closed")]
    Closed,
}

/// Where a new connection should start in the daemon's event log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resume {
    /// Only events committed after connecting.
    LiveOnly,
    /// The whole log, then live events.
    FromStart,
    /// Events after `seq` in the log `log_id`, then live events.
    After { log_id: String, seq: u64 },
}

pub struct Client {
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    next_request_id: u64,
    /// Identity of the daemon's event log, from the handshake.
    pub log_id: String,
    /// Sequence number of the newest event received.
    pub last_seq: u64,
}

/// What the daemon reported when the connection opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Welcome {
    pub protocol_version: u32,
    pub log_id: String,
    pub latest_seq: u64,
    /// The resume point was not honoured: discard local state; the daemon
    /// replays the log from the start.
    pub reset: bool,
}

impl Client {
    /// Connect to `url` (for example `ws://127.0.0.1:7878/ws`).
    pub async fn connect(
        url: &str,
        client_name: &str,
        resume: Resume,
    ) -> Result<(Self, Welcome), ClientError> {
        let (socket, _) = connect_async(url).await?;
        let (resume_after, resume_log_id) = match &resume {
            Resume::LiveOnly => (None, None),
            Resume::FromStart => (Some(0), None),
            Resume::After { log_id, seq } => (Some(*seq), Some(log_id.clone())),
        };
        let mut client = Self {
            socket,
            next_request_id: 1,
            log_id: String::new(),
            last_seq: 0,
        };
        client
            .send(&ClientMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                client_name: client_name.to_owned(),
                resume_after,
                log_id: resume_log_id,
            })
            .await?;
        match client.next_message().await? {
            ServerMessage::Welcome {
                protocol_version,
                log_id,
                latest_seq,
                reset,
            } => {
                client.log_id.clone_from(&log_id);
                client.last_seq = match resume {
                    _ if reset => 0,
                    Resume::LiveOnly => latest_seq,
                    Resume::FromStart => 0,
                    Resume::After { seq, .. } => seq,
                };
                Ok((
                    client,
                    Welcome {
                        protocol_version,
                        log_id,
                        latest_seq,
                        reset,
                    },
                ))
            }
            ServerMessage::Error { message } => Err(ClientError::Refused(message)),
            other => Err(ClientError::Unexpected(Box::new(other))),
        }
    }

    /// Where a reconnect should resume to miss nothing.
    pub fn resume_point(&self) -> Resume {
        Resume::After {
            log_id: self.log_id.clone(),
            seq: self.last_seq,
        }
    }

    /// Send a command; returns its request id. The outcome arrives later as
    /// [`ServerMessage::Accepted`] or [`ServerMessage::Rejected`].
    pub async fn send_command(&mut self, command: WireCommand) -> Result<u64, ClientError> {
        let request_id = self.next_request_id;
        self.next_request_id += 1;
        self.send(&ClientMessage::Command {
            request_id,
            command,
        })
        .await?;
        Ok(request_id)
    }

    /// Next message from the daemon, tracking the latest event sequence.
    pub async fn next_message(&mut self) -> Result<ServerMessage, ClientError> {
        loop {
            match self.socket.next().await {
                Some(Ok(Message::Text(text))) => {
                    let message: ServerMessage = serde_json::from_str(text.as_str())?;
                    if let ServerMessage::Event { seq, .. } = &message {
                        self.last_seq = self.last_seq.max(*seq);
                    }
                    return Ok(message);
                }
                Some(Ok(Message::Close(_))) | None => return Err(ClientError::Closed),
                Some(Ok(_)) => {}
                Some(Err(err)) => return Err(err.into()),
            }
        }
    }

    pub async fn close(mut self) -> Result<(), ClientError> {
        self.socket.close(None).await?;
        Ok(())
    }

    async fn send(&mut self, message: &ClientMessage) -> Result<(), ClientError> {
        let text = serde_json::to_string(message)?;
        self.socket.send(Message::Text(text.into())).await?;
        Ok(())
    }
}
