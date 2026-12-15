//! The connection thread: one protocol client on its own tokio runtime.
//!
//! It streams daemon messages and connection status to the UI as [`Update`]s
//! and sends the commands the UI hands to [`CommandSender`], selecting over
//! both. It reconnects every second, resuming from the last event it saw.
//!
//! A command is sent only over a live connection; nothing is queued. A command
//! that arrives while connecting or waiting to retry, or whose send fails, is
//! answered with [`Update::NotSent`]. A command that was sent but whose reply
//! was lost with the connection is not retried: if the daemon committed it,
//! its event arrives with the resume replay.

use std::time::Duration;

use oneiric_client::{Client, Resume};
use oneiric_protocol::{ServerMessage, WireCommand};
use oneiric_ui::view_model::{ConnectionStatus, NOT_CONNECTED};
use oneiric_ui::views::CommandSink;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

const RETRY_AFTER: Duration = Duration::from_secs(1);

/// What the connection thread tells the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Update {
    Message(ServerMessage),
    Status(ConnectionStatus),
    /// A command was not sent, with the reason.
    NotSent(String),
}

/// Hands commands to the connection thread. This is the desktop app's
/// [`CommandSink`]; it fails only once the thread has stopped.
#[derive(Debug, Clone)]
pub struct CommandSender(UnboundedSender<WireCommand>);

impl CommandSink for CommandSender {
    fn send(&self, command: WireCommand) -> Result<(), String> {
        self.0
            .send(command)
            .map_err(|_| "the connection thread has stopped".to_owned())
    }
}

/// Both ends of a running connection thread. Dropping `updates` stops it.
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
    mut commands: UnboundedReceiver<WireCommand>,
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
        let connect = Client::connect(&url, "oneiric-desktop", resume.clone());
        let Some(connected) = refusing_commands(connect, &mut commands, &updates).await else {
            return;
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
            Err(err) => err.to_string(),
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
    commands: &mut UnboundedReceiver<WireCommand>,
    updates: &UnboundedSender<Update>,
) -> Stop {
    loop {
        // Both branches are cancel-safe: `next_message` loses nothing when
        // dropped before a frame arrives, and `recv` never loses a command.
        tokio::select! {
            message = client.next_message() => match message {
                Ok(message) => {
                    *resume = client.resume_point();
                    if updates.send(Update::Message(message)).is_err() {
                        return Stop::Shutdown;
                    }
                }
                Err(err) => return Stop::Lost(err.to_string()),
            },
            command = commands.recv() => {
                let Some(command) = command else {
                    return Stop::Shutdown;
                };
                if let Err(err) = client.send_command(command).await {
                    let reason = err.to_string();
                    let _ = updates.send(Update::NotSent(reason.clone()));
                    return Stop::Lost(reason);
                }
            }
        }
    }
}

/// Wait for `future` while answering every command with [`Update::NotSent`].
/// `None` if the UI went away meanwhile.
async fn refusing_commands<T>(
    future: impl Future<Output = T>,
    commands: &mut UnboundedReceiver<WireCommand>,
    updates: &UnboundedSender<Update>,
) -> Option<T> {
    tokio::pin!(future);
    loop {
        tokio::select! {
            output = &mut future => return Some(output),
            command = commands.recv() => {
                command.as_ref()?;
                updates.send(Update::NotSent(NOT_CONNECTED.to_owned())).ok()?;
            }
        }
    }
}
