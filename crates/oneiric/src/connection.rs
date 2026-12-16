//! The connection thread: one protocol client on its own tokio runtime.
//!
//! It streams daemon messages and connection status to the UI as [`Update`]s
//! and sends the commands the UI hands to [`CommandSender`], selecting over
//! both. It reconnects every second, resuming from the last event it saw. A
//! daemon that does not complete the handshake within [`CONNECT_TIMEOUT`]
//! counts as a failed connection attempt.
//!
//! Every command the UI hands over gets exactly one [`Update::Outcome`] under
//! its [`SubmissionId`]:
//!
//! - `Accepted` / `Rejected` / `Failed`: the daemon's reply, matched by
//!   request id.
//! - `NotSent`: the command arrived while connecting or waiting to retry, or
//!   its send failed. Nothing is queued.
//! - `Unknown`: it was sent, but the connection was lost before the reply.
//!   It is not retried: if the daemon committed it, its event arrives with
//!   the resume replay.

use std::collections::HashMap;
use std::time::Duration;

use oneiric_client::{Client, Resume};
use oneiric_protocol::{ServerMessage, WireCommand};
use oneiric_ui::view_model::{CommandOutcome, ConnectionStatus, NOT_CONNECTED, SubmissionId};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

const RETRY_AFTER: Duration = Duration::from_secs(1);

/// How long connecting (TCP, WebSocket upgrade, hello and welcome) may take
/// before the attempt is given up and retried. A local daemon answers in
/// milliseconds; one that accepts the socket and never answers must not
/// leave the app connecting forever.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// What the connection thread tells the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Update {
    /// A daemon message other than the reply to one of our commands.
    Message(ServerMessage),
    Status(ConnectionStatus),
    /// What became of a command the UI handed over.
    Outcome(SubmissionId, CommandOutcome),
}

type Submission = (SubmissionId, WireCommand);

/// Hands commands to the connection thread. Fails only once the thread has
/// stopped; the outcome of a sent command arrives later as an
/// [`Update::Outcome`].
#[derive(Debug, Clone)]
pub struct CommandSender(UnboundedSender<Submission>);

impl CommandSender {
    pub fn send(&self, id: SubmissionId, command: WireCommand) -> Result<(), String> {
        self.0
            .send((id, command))
            .map_err(|_| "the connection thread has stopped".to_owned())
    }
}

/// Both ends of a running connection thread.
///
/// The thread stops once the UI drops either end: it notices a dropped
/// `updates` the next time it has something to report (a message, a status
/// change, an outcome), so possibly not at once while the connection is
/// idle; it notices every [`CommandSender`] clone being dropped at once.
pub struct Connection {
    pub commands: CommandSender,
    pub updates: UnboundedReceiver<Update>,
}

/// Start the connection thread for the daemon at `url`.
pub fn start(url: String) -> std::io::Result<Connection> {
    let (commands, command_receiver) = mpsc::unbounded_channel();
    let (update_sender, updates) = mpsc::unbounded_channel();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    std::thread::Builder::new()
        .name("oneiric-connection".into())
        .spawn(move || runtime.block_on(run(url, command_receiver, update_sender)))?;
    Ok(Connection {
        commands: CommandSender(commands),
        updates,
    })
}

/// Why the loop stopped serving a connection.
enum Stop {
    /// The UI is gone (its end of a channel closed): end the thread.
    Shutdown,
    /// The connection failed; reconnect.
    Lost(String),
}

async fn run(
    url: String,
    mut commands: UnboundedReceiver<Submission>,
    updates: UnboundedSender<Update>,
) {
    // First connection loads the whole log; later ones resume where we left off.
    let mut resume = Resume::FromStart;
    loop {
        if updates
            .send(Update::Status(ConnectionStatus::Connecting))
            .is_err()
        {
            return;
        }
        let connect = tokio::time::timeout(
            CONNECT_TIMEOUT,
            Client::connect(&url, "oneiric-desktop", resume.clone()),
        );
        let Some(connected) = refusing_commands(connect, &mut commands, &updates).await else {
            return;
        };
        let connected = match connected {
            Ok(connected) => connected.map_err(|err| err.to_string()),
            Err(_elapsed) => Err(format!(
                "oneiricd did not answer within {} s",
                CONNECT_TIMEOUT.as_secs()
            )),
        };
        let reason = match connected {
            Ok((mut client, welcome)) => {
                // On reset the view-model drops its rows before the replay arrives.
                resume = client.resume_point();
                let welcome = ServerMessage::Welcome {
                    protocol_version: welcome.protocol_version,
                    log_id: welcome.log_id,
                    latest_seq: welcome.latest_seq,
                    reset: welcome.reset,
                };
                if updates.send(Update::Message(welcome)).is_err() {
                    return;
                }
                match serve(&mut client, &mut resume, &mut commands, &updates).await {
                    Stop::Shutdown => return,
                    Stop::Lost(reason) => reason,
                }
            }
            Err(reason) => reason,
        };
        if updates
            .send(Update::Status(ConnectionStatus::Disconnected(reason)))
            .is_err()
        {
            return;
        }
        let retry = tokio::time::sleep(RETRY_AFTER);
        if refusing_commands(retry, &mut commands, &updates)
            .await
            .is_none()
        {
            return;
        }
    }
}

/// Stream messages and send commands until the connection fails.
async fn serve(
    client: &mut Client,
    resume: &mut Resume,
    commands: &mut UnboundedReceiver<Submission>,
    updates: &UnboundedSender<Update>,
) -> Stop {
    // Commands sent on this connection and not answered yet, by request id
    // (which the client numbers per connection).
    let mut awaiting: HashMap<u64, SubmissionId> = HashMap::new();
    let stop = loop {
        // Both branches are cancel-safe: `next_message` loses nothing when
        // dropped before a frame arrives, and `recv` never loses a command.
        tokio::select! {
            message = client.next_message() => match message {
                Ok(message) => {
                    *resume = client.resume_point();
                    let update = match message {
                        ServerMessage::Accepted { request_id } if awaiting.contains_key(&request_id) => {
                            let id = awaiting.remove(&request_id);
                            id.map(|id| Update::Outcome(id, CommandOutcome::Accepted))
                        }
                        ServerMessage::Rejected { request_id, reason } if awaiting.contains_key(&request_id) => {
                            let id = awaiting.remove(&request_id);
                            id.map(|id| Update::Outcome(id, CommandOutcome::Rejected(reason)))
                        }
                        ServerMessage::Failed { request_id, reason } if awaiting.contains_key(&request_id) => {
                            let id = awaiting.remove(&request_id);
                            id.map(|id| Update::Outcome(id, CommandOutcome::Failed(reason)))
                        }
                        other => Some(Update::Message(other)),
                    };
                    if let Some(update) = update
                        && updates.send(update).is_err()
                    {
                        break Stop::Shutdown;
                    }
                }
                Err(err) => break Stop::Lost(err.to_string()),
            },
            command = commands.recv() => {
                let Some((id, command)) = command else {
                    break Stop::Shutdown;
                };
                match client.send_command(command).await {
                    Ok(request_id) => {
                        awaiting.insert(request_id, id);
                    }
                    Err(err) => {
                        let reason = err.to_string();
                        let outcome = CommandOutcome::NotSent(reason.clone());
                        if updates.send(Update::Outcome(id, outcome)).is_err() {
                            break Stop::Shutdown;
                        }
                        break Stop::Lost(reason);
                    }
                }
            }
        }
    };
    if let Stop::Lost(reason) = &stop {
        // Sent, but the reply went down with the connection.
        let mut lost: Vec<(u64, SubmissionId)> = awaiting.into_iter().collect();
        lost.sort_unstable_by_key(|(request_id, _)| *request_id);
        for (_, id) in lost {
            let outcome = CommandOutcome::Unknown(reason.clone());
            if updates.send(Update::Outcome(id, outcome)).is_err() {
                return Stop::Shutdown;
            }
        }
    }
    stop
}

/// Wait for `future` while answering every command with
/// [`CommandOutcome::NotSent`]. `None` if the UI went away meanwhile.
async fn refusing_commands<T>(
    future: impl Future<Output = T>,
    commands: &mut UnboundedReceiver<Submission>,
    updates: &UnboundedSender<Update>,
) -> Option<T> {
    tokio::pin!(future);
    loop {
        tokio::select! {
            output = &mut future => return Some(output),
            command = commands.recv() => {
                let (id, _) = command?;
                let outcome = CommandOutcome::NotSent(NOT_CONNECTED.to_owned());
                updates.send(Update::Outcome(id, outcome)).ok()?;
            }
        }
    }
}
