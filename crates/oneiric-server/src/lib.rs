//! WebSocket server for the oneiric protocol.
//!
//! One connection = one client. The first frame must be
//! [`ClientMessage::Hello`]; the server answers with
//! [`ServerMessage::Welcome`] and streams what the engine's resume stream
//! yields (a snapshot or what changed since the client's resume point,
//! then live changes; see [`oneiric_engine::ResumeStream`]) while it
//! handles commands, until the socket closes. A client that asks to watch
//! the settings gets them at once and after every change of the settings
//! file ([`oneiric_settings::Watched`]); one that asks to watch the plan
//! usage gets it at once (once read) and after every change
//! ([`oneiric_provider_claude::UsageFeed`], which reads it only while
//! someone watches); one that asks to watch the providers gets the ones
//! the daemon has, each with its setup, at once and after every change
//! ([`oneiric_provider_claude::StatusFeed`], which checks when first
//! watched, when the provider's settings change, and when a client asks).
//! The connection only translates frames; [`wire`] maps domain types to
//! wire types.
//!
//! Effects run on [`ClaudeExecutor`]: a thread's turns on the user's own
//! `claude` (`oneiric-provider-claude`).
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
use oneiric_engine::{EngineError, EngineHandle};
use oneiric_protocol::settings::{ClaudePermissionMode, SettingOverride};
use oneiric_protocol::{ClientMessage, PROTOCOL_VERSION, ServerMessage};
use oneiric_provider_claude::{
    ClaudeConfig, ConfigFeed, PermissionMode, StatusFeed, StatusReport, UsageFeed, UsageReport,
};
use oneiric_settings::{Loaded, SettingsWriter, WriteError};
use tokio::net::TcpListener;
use tokio::sync::watch;

mod claude;
#[cfg(feature = "test-support")]
pub mod test_support;
mod transcript;
mod wire;

pub use claude::{ClaudeExecutor, IDLE_STOP_AFTER};
pub use transcript::{LiveStreaming, StreamingFeed};

/// What every connection shares: the engine, the settings, the plan usage,
/// and the signal to close.
#[derive(Clone)]
struct Shared {
    engine: EngineHandle,
    settings: DaemonSettings,
    usage: UsageFeed,
    providers: StatusFeed,
    /// Becomes `true` when the server shuts down.
    shutdown: watch::Receiver<bool>,
}

/// The daemon's settings, for its connections: as they change, how to
/// change them ([`oneiric_settings::Watched`]), and what outranks the file
/// for some of them (`RUST_LOG` for `log.level`).
#[derive(Clone)]
pub struct DaemonSettings {
    pub changes: watch::Receiver<Loaded>,
    pub writer: SettingsWriter,
    /// Dotted setting keys, and what outranks the file for each.
    pub overrides: Vec<(String, SettingOverride)>,
}

impl DaemonSettings {
    pub fn of(watched: &oneiric_settings::Watched) -> Self {
        Self {
            changes: watched.subscribe(),
            writer: watched.writer(),
            overrides: Vec::new(),
        }
    }

    /// The settings for Claude as they change, for what starts a `claude`:
    /// followed on the current tokio runtime for as long as anything
    /// holds the feed.
    pub fn claude_config(&self) -> ConfigFeed {
        claude_config(self.changes.clone())
    }

    /// The same, with `by` outranking the file for the setting at `key`.
    pub fn overridden(mut self, key: &str, by: SettingOverride) -> Self {
        self.overrides.push((key.to_owned(), by));
        self
    }
}

/// What the adapter needs of `loaded`: the path the settings give claude
/// (blank: claude is looked for), the model (blank: claude's own default)
/// and the permission mode.
fn claude_config_of(loaded: &Loaded) -> ClaudeConfig {
    let claude = &loaded.settings.providers.claude;
    let given = |value: &Option<String>| {
        value
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    ClaudeConfig {
        path: given(&claude.path).map(std::path::PathBuf::from),
        model: given(&claude.model),
        permission_mode: match claude.permission_mode {
            ClaudePermissionMode::Default => PermissionMode::Default,
            ClaudePermissionMode::AcceptEdits => PermissionMode::AcceptEdits,
            ClaudePermissionMode::Plan => PermissionMode::Plan,
            ClaudePermissionMode::Auto => PermissionMode::Auto,
            ClaudePermissionMode::DontAsk => PermissionMode::DontAsk,
            ClaudePermissionMode::BypassPermissions => PermissionMode::BypassPermissions,
        },
    }
}

/// Follow `changes` into the settings for Claude, until the feed is
/// dropped or the settings are no longer followed.
fn claude_config(mut changes: watch::Receiver<Loaded>) -> ConfigFeed {
    let (config, feed) = watch::channel(claude_config_of(&changes.borrow_and_update()));
    tokio::spawn(async move {
        loop {
            tokio::select! {
                () = config.closed() => return,
                changed = changes.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    let next = claude_config_of(&changes.borrow_and_update());
                    config.send_if_modified(|current| {
                        let changed = *current != next;
                        *current = next;
                        changed
                    });
                }
            }
        }
    });
    feed
}

/// Serve until the listener fails.
pub async fn serve(
    listener: TcpListener,
    engine: EngineHandle,
    settings: DaemonSettings,
    usage: UsageFeed,
    providers: StatusFeed,
) -> std::io::Result<()> {
    serve_until(
        listener,
        engine,
        settings,
        usage,
        providers,
        std::future::pending(),
    )
    .await
}

/// Serve until `shutdown` completes: then stop accepting and close every
/// open connection (clients reconnect and resume, as from any lost
/// connection).
pub async fn serve_until(
    listener: TcpListener,
    engine: EngineHandle,
    settings: DaemonSettings,
    usage: UsageFeed,
    providers: StatusFeed,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let (closing, closed) = watch::channel(false);
    let app = Router::new().route("/ws", get(upgrade)).with_state(Shared {
        engine,
        settings,
        usage,
        providers,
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
async fn until_closing(shutdown: &mut watch::Receiver<bool>) {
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
    settings: watch::Receiver<Loaded>,
    settings_writer: SettingsWriter,
    settings_overrides: Vec<(String, SettingOverride)>,
    /// The client asked for the settings and their changes.
    watching_settings: bool,
    usage_feed: UsageFeed,
    /// The plan usage and its changes, once the client asked for them.
    usage: Option<watch::Receiver<Option<UsageReport>>>,
    providers_feed: StatusFeed,
    /// Claude's setup and its changes, once the client asked for them.
    providers: Option<watch::Receiver<StatusReport>>,
    shutdown: watch::Receiver<bool>,
}

impl Connection {
    fn new(socket: WebSocket, shared: Shared) -> Self {
        Self {
            socket,
            engine: shared.engine,
            settings: shared.settings.changes,
            settings_writer: shared.settings.writer,
            settings_overrides: shared.settings.overrides,
            watching_settings: false,
            usage_feed: shared.usage,
            usage: None,
            providers_feed: shared.providers,
            providers: None,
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
            machine: wire::machine(),
        })
        .await?;

        let mut shutdown = self.shutdown.clone();
        loop {
            tokio::select! {
                () = until_closing(&mut shutdown) => return Ok(()),
                incoming = self.socket.recv() => {
                    match incoming {
                        Some(Ok(Message::Text(text))) => self.handle_text(text.as_str()).await?,
                        Some(Ok(Message::Close(_))) | None => return Err(ConnectionError::Closed),
                        Some(Ok(_)) => {}
                        Some(Err(err)) => return Err(ConnectionError::Socket(err)),
                    }
                }
                changed = self.settings.changed(), if self.watching_settings => {
                    match changed {
                        Ok(()) => self.send_settings().await?,
                        // The daemon stopped following its settings.
                        Err(_) => self.watching_settings = false,
                    }
                }
                changed = changed(&mut self.usage) => {
                    match changed {
                        Ok(()) => self.send_usage().await?,
                        // The monitor stopped.
                        Err(_) => self.usage = None,
                    }
                }
                changed = changed(&mut self.providers) => {
                    match changed {
                        Ok(()) => self.send_providers().await?,
                        // The monitor stopped.
                        Err(_) => self.providers = None,
                    }
                }
                change = stream.next() => {
                    match change.map_err(ConnectionError::Engine)? {
                        Some(change) => self.send(&wire::change(&change)).await?,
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
                let reply = match self.engine.execute(wire::command(command)).await {
                    Ok(events) => ServerMessage::Accepted {
                        request_id,
                        created_thread: wire::created_thread(&events),
                    },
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
            Ok(ClientMessage::WriteSetting {
                request_id,
                key,
                value,
                expected_version,
            }) => {
                let writer = self.settings_writer.clone();
                let written = tokio::task::spawn_blocking(move || {
                    writer.set(&key, &value, &expected_version)
                })
                .await;
                self.reply_to_write(request_id, written).await
            }
            Ok(ClientMessage::ResetSetting {
                request_id,
                key,
                expected_version,
            }) => {
                let writer = self.settings_writer.clone();
                let written =
                    tokio::task::spawn_blocking(move || writer.reset(&key, &expected_version))
                        .await;
                self.reply_to_write(request_id, written).await
            }
            Ok(ClientMessage::WatchSettings) => {
                self.watching_settings = true;
                self.send_settings().await
            }
            Ok(ClientMessage::WatchUsage) => {
                self.usage = Some(self.usage_feed.watch());
                self.send_usage().await
            }
            Ok(ClientMessage::WatchProviders) => {
                self.providers = Some(self.providers_feed.watch());
                self.send_providers().await
            }
            Ok(ClientMessage::CheckProviders) => {
                self.providers_feed.check_again();
                Ok(())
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

    /// Reply to a settings write. A watching client first gets the settings
    /// the write left (changed, or as the file now is after a conflict), so
    /// its next write can name their version as soon as this reply is in.
    async fn reply_to_write(
        &mut self,
        request_id: u64,
        written: Result<Result<(), WriteError>, tokio::task::JoinError>,
    ) -> Result<(), ConnectionError> {
        if self.watching_settings && self.settings.has_changed().unwrap_or(false) {
            self.send_settings().await?;
        }
        self.send(&write_reply(request_id, written)).await
    }

    /// Send the settings as they now are; a change before this is covered.
    async fn send_settings(&mut self) -> Result<(), ConnectionError> {
        let message = wire::settings(&self.settings.borrow_and_update(), &self.settings_overrides);
        self.send(&message).await
    }

    /// Send the plan usage as it now is, if it has been read; a change
    /// before this is covered.
    async fn send_usage(&mut self) -> Result<(), ConnectionError> {
        let message = self
            .usage
            .as_mut()
            .and_then(|usage| usage.borrow_and_update().as_ref().map(wire::usage));
        match message {
            Some(message) => self.send(&message).await,
            None => Ok(()),
        }
    }

    /// Send the providers, each with its setup, as they now are; a change
    /// before this is covered.
    async fn send_providers(&mut self) -> Result<(), ConnectionError> {
        let message = self
            .providers
            .as_mut()
            .map(|providers| wire::providers(&providers.borrow_and_update()));
        match message {
            Some(message) => self.send(&message).await,
            None => Ok(()),
        }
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

/// Completes when the watched value changes (never, while not watched).
async fn changed<T>(
    watched: &mut Option<watch::Receiver<T>>,
) -> Result<(), watch::error::RecvError> {
    match watched {
        Some(watched) => watched.changed().await,
        None => std::future::pending().await,
    }
}

/// The reply to a settings write or reset: what the writer said, or
/// `failed` if its blocking task did not finish.
fn write_reply(
    request_id: u64,
    written: Result<Result<(), WriteError>, tokio::task::JoinError>,
) -> ServerMessage {
    match written {
        Ok(Ok(())) => ServerMessage::Accepted {
            request_id,
            created_thread: None,
        },
        Ok(Err(WriteError::Conflict)) => ServerMessage::Conflict { request_id },
        Ok(Err(err @ WriteError::Io(_))) => ServerMessage::Failed {
            request_id,
            reason: err.to_string(),
        },
        Ok(Err(err)) => ServerMessage::Rejected {
            request_id,
            reason: err.to_string(),
        },
        Err(err) => ServerMessage::Failed {
            request_id,
            reason: format!("the write did not finish: {err}"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blank_claude_path_means_look_for_it() {
        let config = |text: &str| claude_config_of(&oneiric_settings::parse(text)).path;
        assert_eq!(config("{}"), None);
        assert_eq!(
            config(r#"{ "providers": { "claude": { "path": "  " } } }"#),
            None
        );
        assert_eq!(
            config(r#"{ "providers": { "claude": { "path": " C:/bin/claude.exe " } } }"#),
            Some(std::path::PathBuf::from("C:/bin/claude.exe"))
        );
    }

    #[test]
    fn the_model_and_mode_reach_what_starts_claude() {
        let config = claude_config_of(&oneiric_settings::parse(
            r#"{ "providers": { "claude": { "model": " opus ", "permissionMode": "bypassPermissions" } } }"#,
        ));
        assert_eq!(config.model.as_deref(), Some("opus"));
        assert_eq!(config.permission_mode, PermissionMode::BypassPermissions);
        let unset = claude_config_of(&oneiric_settings::parse("{}"));
        assert_eq!(
            (unset.model, unset.permission_mode),
            (None, PermissionMode::Default)
        );
    }
}
