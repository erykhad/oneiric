//! Client side of the oneiric protocol.
//!
//! [`Client::connect`] performs the hello/welcome handshake and, given the last
//! sequence number the caller saw, makes the daemon replay what it missed.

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

pub struct Client {
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    next_request_id: u64,
    /// Sequence number of the newest event received; pass it to the next
    /// [`Client::connect`] to resume.
    pub last_seq: u64,
}

/// What the daemon reported when the connection opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Welcome {
    pub protocol_version: u32,
    pub latest_seq: u64,
}

impl Client {
    /// Connect to `url` (for example `ws://127.0.0.1:7878/ws`).
    pub async fn connect(
        url: &str,
        client_name: &str,
        resume_after: Option<u64>,
    ) -> Result<(Self, Welcome), ClientError> {
        let (socket, _) = connect_async(url).await?;
        let mut client = Self {
            socket,
            next_request_id: 1,
            last_seq: resume_after.unwrap_or(0),
        };
        client
            .send(&ClientMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                client_name: client_name.to_owned(),
                resume_after,
            })
            .await?;
        match client.next_message().await? {
            ServerMessage::Welcome {
                protocol_version,
                latest_seq,
            } => {
                if resume_after.is_none() {
                    client.last_seq = latest_seq;
                }
                Ok((
                    client,
                    Welcome {
                        protocol_version,
                        latest_seq,
                    },
                ))
            }
            ServerMessage::Error { message } => Err(ClientError::Refused(message)),
            other => Err(ClientError::Unexpected(Box::new(other))),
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
