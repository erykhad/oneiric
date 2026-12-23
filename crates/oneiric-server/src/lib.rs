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
//! One that follows a thread's transcript gets its newest page of turns,
//! then each change the engine publishes and what the executor streams for
//! it ([`StreamingFeed`]), and its tasks (subagents, background commands)
//! with each change, and the git status of its working folder
//! ([`git_status`]: read on following, once a turn ends, when its worktree
//! is ready, and when asked), which background fetches keep true while it is
//! watched, if the settings say so ([`auto_fetch`], ADR 0031); one that
//! follows a subagent gets its conversation, then each change. One that asks for a commit message for
//! a thread gets it (or why there is none) when the user's `claude` has
//! drafted it ([`oneiric_provider_claude::CommitDrafter`], ADR 0016), while
//! everything else keeps arriving. One that asks to watch GitHub gets
//! whether the user's `gh` is installed and signed in and every thread's
//! pull request, at once and after every change ([`github`]: one query
//! for every thread, every minute while anyone watches, and when a client
//! asks; ADR 0020). One that follows a thread's pull requests gets
//! those of the branches it works on, and the one it opens in full, read
//! for it alone ([`pull_requests`]: at once, every minute while it follows
//! them, and when it refreshes), and can comment on one, merge it or close
//! it (ADR 0023). One that follows a project's open items gets the newest
//! open pull requests and issues of its repository, and a page more of
//! either when it asks ([`open_items`], ADR 0032). One that follows a
//! thread's terminals gets their list and screens, then what they write
//! ([`Terminals`], ADR 0027). One that asks to watch the daemon's own
//! updates gets its version and how it stands with a newer one, and can
//! have that installed ([`updates`], ADR 0030). The connection only
//! translates frames; [`wire`] maps
//! domain types to wire types.
//!
//! Effects run on [`DaemonExecutor`]: a thread's worktree through the
//! user's own `git` (`oneiric-git`), and its turns on [`ClaudeExecutor`],
//! the user's own `claude` (`oneiric-provider-claude`).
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
use oneiric_engine::{EngineError, EngineHandle, TaskChange, TranscriptChange};
use oneiric_protocol::settings::{ClaudePermissionMode, SettingOverride, Settings};
use oneiric_protocol::{ClientMessage, PROTOCOL_VERSION, ServerMessage};
use oneiric_provider_claude::{
    ClaudeConfig, CommandLister, CommitDrafter, ConfigFeed, PermissionMode, StatusFeed,
    StatusReport, UsageFeed, UsageReport,
};
use oneiric_settings::{Loaded, SettingsWriter, WriteError};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, mpsc, watch};
use tokio::task::JoinSet;

use crate::updates::NotInstalled;

mod attachments;
mod auto_fetch;
mod claude;
mod commit;
mod composer;
mod git_actions;
mod git_status;
mod github;
mod open_items;
mod overrides;
mod pull_requests;
mod setup;
mod start_from;
mod terminals;
#[cfg(feature = "test-support")]
pub mod test_support;
mod transcript;
pub mod updates;
mod wire;
mod worktrees;

pub use auto_fetch::{AutoFetchServices, Repositories};
pub use claude::{ClaudeExecutor, IDLE_STOP_AFTER};
pub use github::{GithubServices, PULL_REQUESTS_INTERVAL};
pub use terminals::Terminals;
pub use transcript::{LiveStreaming, StreamingFeed};
pub use updates::Updates;
pub use worktrees::DaemonExecutor;

/// What every connection shares: the engine, the settings, the plan usage,
/// and the signal to close.
#[derive(Clone)]
struct Shared {
    engine: EngineHandle,
    settings: DaemonSettings,
    claude: ClaudeServices,
    github: github::GithubFeed,
    /// The background fetches of the repositories clients watch.
    fetcher: auto_fetch::Fetcher,
    /// The user's `gh`, for listing what a worktree may start from.
    gh: std::sync::Arc<dyn oneiric_github::Gh>,
    /// The commands and skills Claude offers, kept for every connection.
    commands: composer::Commands,
    streaming: StreamingFeed,
    terminals: Terminals,
    updates: Updates,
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

    /// The user's settings for Claude as they change, for what starts a
    /// `claude` for no project's thread: followed on the current tokio runtime for as long as anything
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

/// What the daemon has the user's `claude` do besides a thread's turns:
/// read the plan usage while clients watch it, check its setup, draft
/// commit messages, and say which commands and skills it offers.
#[derive(Clone)]
pub struct ClaudeServices {
    pub usage: UsageFeed,
    pub providers: StatusFeed,
    pub drafter: std::sync::Arc<dyn CommitDrafter>,
    pub commands: std::sync::Arc<dyn CommandLister>,
    /// Where the images users paste for it are kept (an absolute path).
    pub images: std::path::PathBuf,
}

/// What the adapter needs of `settings`: the path they give claude
/// (blank: claude is looked for), the model (blank: claude's own default),
/// the permission mode, auto-resume and auto-compact.
fn claude_config_of(settings: &Settings) -> ClaudeConfig {
    let claude = &settings.providers.claude;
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
        auto_resume: claude.auto_resume,
        auto_compact: claude.auto_compact,
    }
}

/// Follow `changes` into the settings for Claude, until the feed is
/// dropped or the settings are no longer followed.
fn claude_config(mut changes: watch::Receiver<Loaded>) -> ConfigFeed {
    let config_of = |loaded: &Loaded| claude_config_of(&loaded.settings);
    let (config, feed) = watch::channel(config_of(&changes.borrow_and_update()));
    tokio::spawn(async move {
        loop {
            tokio::select! {
                () = config.closed() => return,
                changed = changes.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    let next = config_of(&changes.borrow_and_update());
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

/// Serve until the listener fails. `streaming` is what the executor's
/// turns stream ([`ClaudeExecutor::streaming`]); `github` is what reads
/// the threads' pull requests while clients watch them; `auto_fetch` what
/// the background fetches of the repositories they watch need.
#[expect(
    clippy::too_many_arguments,
    reason = "each is a service of its own the daemon starts"
)]
pub async fn serve(
    listener: TcpListener,
    engine: EngineHandle,
    settings: DaemonSettings,
    claude: ClaudeServices,
    github: GithubServices,
    auto_fetch: AutoFetchServices,
    streaming: StreamingFeed,
    terminals: Terminals,
    updates: Updates,
) -> std::io::Result<()> {
    serve_until(
        listener,
        engine,
        settings,
        claude,
        github,
        auto_fetch,
        streaming,
        terminals,
        updates,
        std::future::pending(),
    )
    .await
}

/// Serve until `shutdown` completes: then stop accepting and close every
/// open connection (clients reconnect and resume, as from any lost
/// connection).
#[expect(
    clippy::too_many_arguments,
    reason = "each is a service of its own the daemon starts"
)]
pub async fn serve_until(
    listener: TcpListener,
    engine: EngineHandle,
    settings: DaemonSettings,
    claude: ClaudeServices,
    github: GithubServices,
    auto_fetch: AutoFetchServices,
    streaming: StreamingFeed,
    terminals: Terminals,
    updates: Updates,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let (closing, closed) = watch::channel(false);
    terminals.follow(engine.clone());
    overrides::report(settings.changes.clone(), engine.clone());
    let gh = std::sync::Arc::clone(&github.gh);
    let github = github::monitor(github, engine.clone());
    let fetcher = auto_fetch::start(auto_fetch, settings.changes.clone());
    let commands = composer::Commands::new(std::sync::Arc::clone(&claude.commands));
    let app = Router::new().route("/ws", get(upgrade)).with_state(Shared {
        engine,
        settings,
        claude,
        github,
        fetcher,
        gh,
        commands,
        streaming,
        terminals,
        updates,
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

/// The largest message a client may send: room for the largest image kept,
/// in base64, so one too large is refused in words rather than by closing
/// the connection.
const MAX_MESSAGE: usize = 2 * composer::MAX_IMAGE;

async fn upgrade(
    ws: WebSocketUpgrade,
    headers: HeaderMap,
    State(shared): State<Shared>,
) -> Response {
    if let Err(reason) = oneiric_loopback::check_local_request(&headers) {
        tracing::warn!(reason, "refused websocket upgrade");
        return (StatusCode::FORBIDDEN, reason).into_response();
    }
    ws.max_message_size(MAX_MESSAGE)
        .max_frame_size(MAX_MESSAGE)
        .on_upgrade(move |socket| async move {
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
    /// The projects whose settings it was last sent.
    settings_projects: Vec<(oneiric_core::ProjectId, oneiric_core::ProjectRoot)>,
    usage_feed: UsageFeed,
    /// The plan usage and its changes, once the client asked for them.
    usage: Option<watch::Receiver<Option<UsageReport>>>,
    providers_feed: StatusFeed,
    /// Claude's setup and its changes, once the client asked for them.
    providers: Option<watch::Receiver<StatusReport>>,
    github_feed: github::GithubFeed,
    /// GitHub as the daemon reads it, once the client asked for it.
    github: Option<watch::Receiver<github::GithubReport>>,
    /// The pull requests the client follows (`watch_pull_requests`).
    pull_requests: Option<pull_requests::Following>,
    /// What the follower reads, to send on.
    pull_requests_read: mpsc::UnboundedSender<pull_requests::Read>,
    pull_requests_reads: mpsc::UnboundedReceiver<pull_requests::Read>,
    /// The project whose open items the client follows
    /// (`watch_open_items`), and what its follower reads, to send on.
    open_items: Option<open_items::Following>,
    open_items_kept: open_items::Kept,
    open_items_read: mpsc::UnboundedSender<ServerMessage>,
    open_items_reads: mpsc::UnboundedReceiver<ServerMessage>,
    /// Replies to what the client did to pull requests, each from a task
    /// of its own that outlives the connection, and whether to read them
    /// again for it.
    pull_request_done: pull_requests::Done,
    pull_request_dones: mpsc::UnboundedReceiver<(ServerMessage, bool)>,
    /// Files being marked as viewed, or not, once any was: in order.
    pull_request_marks: Option<mpsc::UnboundedSender<(u64, pull_requests::Act)>>,
    streaming_feed: StreamingFeed,
    /// The thread whose transcript the client follows, if any.
    transcript: Option<Following>,
    /// The subagent the client follows, if any.
    subagent: Option<FollowingSubagent>,
    /// Reading the followed thread's git status.
    git: GitReads,
    fetcher: auto_fetch::Fetcher,
    /// The folder of that status, while its repository is one background
    /// fetches keep up to date.
    fetched: Option<auto_fetch::Watching>,
    drafter: std::sync::Arc<dyn CommitDrafter>,
    /// The user's `gh`, which lists what a worktree may start from.
    github_gh: std::sync::Arc<dyn oneiric_github::Gh>,
    /// The commands and skills Claude offers in a folder.
    commands: composer::Commands,
    /// Where pasted images are kept.
    images: std::path::PathBuf,
    /// Commit messages being drafted for this client, and start points
    /// being listed, each ending in its reply; dropped (and their
    /// `claude` or `gh` killed) with the connection.
    drafts: JoinSet<ServerMessage>,
    /// The request each task in `drafts` answers, so one whose task
    /// panicked still gets a reply.
    draft_requests: std::collections::HashMap<tokio::task::Id, u64>,
    /// Changes and change sources being read for this client, each ending
    /// in its reply (ADR 0018).
    reads: JoinSet<ServerMessage>,
    terminals: Terminals,
    /// The thread whose terminals the client follows, if any.
    following_terminals: Option<terminals::Following>,
    updates_feed: Updates,
    /// How the daemon stands with a newer version, once the client asked.
    updates: Option<watch::Receiver<oneiric_protocol::updates::WireUpdate>>,
    shutdown: watch::Receiver<bool>,
}

/// A thread's transcript a connection follows.
struct Following {
    thread_id: oneiric_core::ThreadId,
    /// The log's last event when its page was read: changes up to it are
    /// in the page.
    seq: u64,
    changes: broadcast::Receiver<TranscriptChange>,
    streaming: broadcast::Receiver<LiveStreaming>,
    /// The log's last event when its tasks were read.
    tasks_seq: u64,
    tasks: broadcast::Receiver<TaskChange>,
}

/// The git status reads of a connection: at most one runs at a time, and
/// one asked for meanwhile runs after it, so a burst of changes reads the
/// status at most twice.
struct GitReads {
    done: mpsc::UnboundedSender<Result<Option<git_status::Read>, EngineError>>,
    finished: mpsc::UnboundedReceiver<Result<Option<git_status::Read>, EngineError>>,
    /// A read is running.
    reading: bool,
    /// Another read was asked for while one ran.
    again: bool,
    /// The folder the followed thread's status was last read from.
    last_folder: Option<oneiric_core::WorkingFolder>,
    /// The fallback for its default branch it was last read with.
    last_fallback: Option<git_status::Fallback>,
    /// How many background fetches had changed something when the read
    /// that runs, or ran last, began.
    seen_fetches: u64,
    /// The settings as they change, for what a status depends on of them.
    settings: watch::Receiver<Loaded>,
}

impl GitReads {
    fn new(settings: watch::Receiver<Loaded>) -> Self {
        let (done, finished) = mpsc::unbounded_channel();
        Self {
            done,
            finished,
            reading: false,
            again: false,
            last_folder: None,
            last_fallback: None,
            seen_fetches: 0,
            settings,
        }
    }
}

/// A subagent a connection follows.
struct FollowingSubagent {
    thread_id: oneiric_core::ThreadId,
    task_id: String,
    /// The log's last event when its conversation was read.
    seq: u64,
    changes: broadcast::Receiver<TaskChange>,
}

impl Connection {
    fn new(socket: WebSocket, shared: Shared) -> Self {
        let (pull_requests_read, pull_requests_reads) = mpsc::unbounded_channel();
        let (open_items_read, open_items_reads) = mpsc::unbounded_channel();
        let (pull_request_done, pull_request_dones) = mpsc::unbounded_channel();
        Self {
            socket,
            engine: shared.engine,
            git: GitReads::new(shared.settings.changes.clone()),
            fetcher: shared.fetcher,
            fetched: None,
            settings: shared.settings.changes,
            settings_writer: shared.settings.writer,
            settings_overrides: shared.settings.overrides,
            watching_settings: false,
            settings_projects: Vec::new(),
            usage_feed: shared.claude.usage,
            usage: None,
            providers_feed: shared.claude.providers,
            providers: None,
            github_feed: shared.github,
            github: None,
            pull_requests: None,
            pull_requests_read,
            pull_requests_reads,
            open_items: None,
            open_items_kept: open_items::Kept::default(),
            open_items_read,
            open_items_reads,
            pull_request_done,
            pull_request_dones,
            pull_request_marks: None,
            github_gh: shared.gh,
            commands: shared.commands,
            images: shared.claude.images,
            streaming_feed: shared.streaming,
            transcript: None,
            subagent: None,
            drafter: shared.claude.drafter,
            drafts: JoinSet::new(),
            draft_requests: std::collections::HashMap::new(),
            reads: JoinSet::new(),
            terminals: shared.terminals,
            following_terminals: None,
            updates_feed: shared.updates,
            updates: None,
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
                () = until_closing(&mut shutdown) => return self.farewell().await,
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
                Ok(()) = self.git.settings.changed() => self.git_settings_changed(),
                () = auto_fetch::changed(self.fetched.as_ref()) => self.read_git_status(),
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
                changed = changed(&mut self.github) => {
                    match changed {
                        Ok(()) => self.send_github().await?,
                        // The monitor stopped.
                        Err(_) => self.github = None,
                    }
                }
                changed = changed(&mut self.updates) => {
                    match changed {
                        Ok(()) => self.send_update().await?,
                        // Nothing tells of updates any more.
                        Err(_) => self.updates = None,
                    }
                }
                followed = transcript_changed(&mut self.transcript) => {
                    self.transcript_changed(followed).await?;
                }
                change = subagent_changed(&mut self.subagent) => {
                    self.subagent_changed(change).await?;
                }
                Some(done) = self.drafts.join_next_with_id(), if !self.drafts.is_empty() => {
                    self.drafted(done).await?;
                }
                Some(done) = self.reads.join_next(), if !self.reads.is_empty() => {
                    match done {
                        Ok(reply) => self.send(&reply).await?,
                        Err(err) => tracing::error!(%err, "reading changes did not finish"),
                    }
                }
                change = stream.next() => {
                    match change.map_err(ConnectionError::Engine)? {
                        Some(change) => {
                            self.send(&wire::change(&change)).await?;
                            self.thread_changed(&change);
                            if let oneiric_engine::Change::ThreadUpserted { thread, .. } = &change {
                                self.terminals_thread_changed(thread.id).await?;
                            }
                            if let oneiric_engine::Change::ProjectUpserted { .. }
                            | oneiric_engine::Change::ProjectRemoved { .. } = &change
                            {
                                self.settings_projects_changed().await?;
                            }
                        }
                        None => return Ok(()),
                    }
                }
                changes = terminals::changed(&mut self.following_terminals) => {
                    self.terminals_changed(changes).await?;
                }
                Some(read) = self.git.finished.recv() => {
                    self.git_status_read(read).await?;
                }
                Some((reply, reread)) = self.pull_request_dones.recv() => {
                    self.send(&reply).await?;
                    // Done or refused, the client sees how it now stands.
                    if reread {
                        self.github_feed.refresh();
                        if let Some(following) = &self.pull_requests {
                            following.acted();
                        }
                        if let Some(following) = &self.open_items {
                            following.refresh();
                        }
                    }
                }
                Some(items) = self.open_items_reads.recv() => {
                    if self
                        .open_items
                        .as_ref()
                        .is_some_and(|following| following.current(&items))
                    {
                        self.send(&items).await?;
                    }
                }
                Some(read) = self.pull_requests_reads.recv() => {
                    if self
                        .pull_requests
                        .as_ref()
                        .is_some_and(|following| following.current(&read))
                    {
                        self.send(&read.message).await?;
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
                // Whether anything would be interrupted was asked already.
                if self.updates_feed.installing() && starts_work(&command) {
                    let reason = "Oneiric is restarting to update".to_owned();
                    return self
                        .send(&ServerMessage::Rejected { request_id, reason })
                        .await;
                }
                let project = overrides::project_of(&command, &self.engine)
                    .await
                    .map_err(ConnectionError::Engine)?;
                let command = {
                    let loaded = self.settings.borrow();
                    let project = project.as_ref().map(oneiric_core::ProjectRoot::as_str);
                    wire::command(command, loaded.settings_for(project))
                };
                let reply = match self.engine.execute(command).await {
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
                project_id,
                key,
                value,
                expected_version,
            }) => {
                self.write_setting(
                    request_id,
                    project_id,
                    move |writer, project| match project {
                        Some(project) => {
                            writer.set_for_project(project, &key, &value, &expected_version)
                        }
                        None => writer.set(&key, &value, &expected_version),
                    },
                )
                .await
            }
            Ok(ClientMessage::ResetSetting {
                request_id,
                project_id,
                key,
                expected_version,
            }) => {
                self.write_setting(
                    request_id,
                    project_id,
                    move |writer, project| match project {
                        Some(project) => writer.reset_for_project(project, &key, &expected_version),
                        None => writer.reset(&key, &expected_version),
                    },
                )
                .await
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
                self.github_feed.refresh();
                Ok(())
            }
            Ok(ClientMessage::WatchGithub) => {
                self.github = Some(self.github_feed.watch());
                self.send_github().await
            }
            Ok(ClientMessage::RefreshPullRequests) => {
                self.github_feed.refresh();
                if let Some(following) = &self.pull_requests {
                    following.refresh();
                }
                if let Some(following) = &self.open_items {
                    following.refresh();
                }
                Ok(())
            }
            Ok(ClientMessage::WatchOpenItems { project_id }) => {
                // The last follower stops before this one starts.
                self.open_items = None;
                self.open_items = project_id.map(|project_id| {
                    open_items::follow(
                        &self.github_feed,
                        self.engine.clone(),
                        wire::project_id_from_wire(project_id),
                        self.open_items_kept.clone(),
                        self.open_items_read.clone(),
                    )
                });
                Ok(())
            }
            Ok(ClientMessage::ReadMoreOpenItems { project_id, kind }) => {
                if let Some(following) = &self.open_items {
                    following.more(wire::project_id_from_wire(project_id), kind);
                }
                Ok(())
            }
            Ok(ClientMessage::ActOnPullRequest {
                request_id,
                thread_id,
                repository,
                number,
                action,
            }) => {
                let act = pull_requests::Act {
                    thread_id: wire::thread_from_wire(thread_id),
                    repository,
                    number,
                    action,
                };
                let (feed, engine) = (self.github_feed.clone(), self.engine.clone());
                let done = self.pull_request_done.clone();
                if act.is_mark() {
                    let marks = self
                        .pull_request_marks
                        .get_or_insert_with(|| pull_requests::act_in_order(feed, engine, done));
                    let _ = marks.send((request_id, act));
                } else {
                    pull_requests::act_apart(feed, engine, request_id, act, done);
                }
                Ok(())
            }
            Ok(ClientMessage::ReadPullRequestOptions {
                request_id,
                thread_id,
                repository,
                number,
                field,
            }) => {
                let options = pull_requests::options(
                    self.github_feed.clone(),
                    self.engine.clone(),
                    request_id,
                    wire::thread_from_wire(thread_id),
                    repository,
                    number,
                    field,
                );
                self.reads
                    .spawn(pull_requests::always_replying(request_id, options));
                Ok(())
            }
            Ok(ClientMessage::WatchPullRequests {
                thread_id,
                number,
                of_origin,
                changes,
            }) => {
                let open = pull_requests::Open::new(number, of_origin, changes);
                let thread_id = thread_id.map(wire::thread_from_wire);
                match (&self.pull_requests, thread_id) {
                    (_, None) => self.pull_requests = None,
                    (Some(following), Some(thread_id)) if following.thread_id == thread_id => {
                        following.open(open);
                    }
                    (_, Some(thread_id)) => {
                        // The last follower stops before this one starts.
                        self.pull_requests = None;
                        self.pull_requests = Some(pull_requests::follow(
                            self.github_feed.clone(),
                            self.engine.clone(),
                            thread_id,
                            open,
                            self.pull_requests_read.clone(),
                        ));
                    }
                }
                Ok(())
            }
            Ok(ClientMessage::WatchTranscript { thread_id }) => match thread_id {
                Some(thread_id) => {
                    self.git.last_folder = None;
                    self.git.last_fallback = None;
                    self.fetched = None;
                    self.follow(wire::thread_from_wire(thread_id)).await?;
                    self.read_git_status();
                    Ok(())
                }
                None => {
                    self.transcript = None;
                    self.fetched = None;
                    Ok(())
                }
            },
            Ok(ClientMessage::WatchSubagent { thread_id, task_id }) => match task_id {
                Some(task_id) => {
                    self.follow_subagent(wire::thread_from_wire(thread_id), task_id)
                        .await
                }
                None => {
                    self.subagent = None;
                    Ok(())
                }
            },
            Ok(ClientMessage::RefreshGitStatus) => {
                self.read_git_status();
                Ok(())
            }
            Ok(ClientMessage::StageFiles {
                thread_id,
                paths,
                staged,
            }) => {
                let thread_id = wire::thread_from_wire(thread_id);
                if let Err(reason) = git_status::stage(&self.engine, thread_id, paths, staged).await
                {
                    tracing::info!(%thread_id, %reason, "staging was refused");
                }
                // Refused or not, the client sees how the index stands.
                self.read_git_status();
                Ok(())
            }
            Ok(ClientMessage::ReadTranscript { thread_id, before }) => {
                let page = self
                    .engine
                    .transcript(wire::thread_from_wire(thread_id), Some(before))
                    .await
                    .map_err(ConnectionError::Engine)?;
                self.send(&wire::transcript::page(&page, Some(before)))
                    .await
            }
            Ok(ClientMessage::DraftCommitMessage {
                request_id,
                thread_id,
            }) => {
                let folder = self
                    .engine
                    .working_folder(wire::thread_from_wire(thread_id))
                    .await
                    .map_err(ConnectionError::Engine)?;
                let drafter = self.drafter.clone();
                let task = self.drafts.spawn(async move {
                    commit::reply(request_id, commit::draft(drafter.as_ref(), folder).await)
                });
                self.draft_requests.insert(task.id(), request_id);
                Ok(())
            }
            Ok(ClientMessage::ReadChanges {
                request_id,
                thread_id,
                source,
            }) => {
                let engine = self.engine.clone();
                let thread_id = wire::thread_from_wire(thread_id);
                self.reads.spawn(async move {
                    git_status::changes(&engine, request_id, thread_id, source).await
                });
                Ok(())
            }
            Ok(ClientMessage::ReadChangeSources { thread_id }) => {
                let engine = self.engine.clone();
                let settings = self.settings.clone();
                let thread_id = wire::thread_from_wire(thread_id);
                self.reads
                    .spawn(async move { git_status::sources(&engine, &settings, thread_id).await });
                Ok(())
            }
            Ok(ClientMessage::WatchTerminals { thread_id }) => {
                self.follow_terminals(thread_id.map(wire::thread_from_wire))
                    .await
            }
            Ok(ClientMessage::OpenTerminal {
                request_id,
                thread_id,
                what,
                beside,
                cols,
                rows,
            }) => {
                let thread_id = wire::thread_from_wire(thread_id);
                let size = oneiric_pty::Size::new(cols, rows);
                self.open_terminal(request_id, thread_id, what, beside, size)
                    .await
            }
            Ok(ClientMessage::TerminalInput { terminal_id, text }) => {
                self.terminal_input(terminal_id, text);
                Ok(())
            }
            Ok(ClientMessage::ResizeTerminal {
                terminal_id,
                cols,
                rows,
            }) => {
                self.resize_terminal(terminal_id, oneiric_pty::Size::new(cols, rows))
                    .await
            }
            Ok(ClientMessage::ClearTerminal { terminal_id }) => {
                self.clear_terminal(terminal_id).await
            }
            Ok(ClientMessage::LocateFile {
                request_id,
                thread_id,
                terminal_id,
                written,
            }) => {
                let thread_id = wire::thread_from_wire(thread_id);
                self.locate_file(request_id, thread_id, terminal_id, written)
                    .await
            }
            Ok(ClientMessage::RestartTerminal { terminal_id }) => {
                self.restart_terminal(terminal_id).await
            }
            Ok(ClientMessage::CloseTerminals {
                request_id,
                terminal_ids,
                ask,
            }) => self.close_terminals(request_id, terminal_ids, ask).await,
            Ok(ClientMessage::WatchUpdates) => {
                self.updates = Some(self.updates_feed.watch());
                self.send_update().await
            }
            Ok(ClientMessage::CheckForUpdates) => {
                self.updates_feed.check_now();
                Ok(())
            }
            Ok(ClientMessage::InstallUpdate { request_id, ask }) => {
                let updates = self.updates_feed.clone();
                let (engine, terminals) = (self.engine.clone(), self.terminals.clone());
                self.reads.spawn(async move {
                    install_update(request_id, ask, &updates, &engine, terminals).await
                });
                Ok(())
            }
            Ok(ClientMessage::ReadScripts { thread_id }) => {
                self.read_scripts(wire::thread_from_wire(thread_id)).await
            }
            Ok(ClientMessage::EditScripts {
                request_id,
                thread_id,
            }) => {
                self.edit_scripts(request_id, wire::thread_from_wire(thread_id))
                    .await
            }
            Ok(ClientMessage::FindStartPoints {
                request_id,
                project_id,
                kind,
                query,
            }) => {
                let root = self
                    .engine
                    .project_root(wire::project_id_from_wire(project_id))
                    .await
                    .map_err(ConnectionError::Engine)?;
                let gh = self.github_gh.clone();
                let fallback = git_status::fallback_branch(&self.settings.borrow(), root.as_ref());
                let task = self.drafts.spawn(async move {
                    let found = start_from::find(root, kind, query, fallback, gh).await;
                    start_from::reply(request_id, found)
                });
                self.draft_requests.insert(task.id(), request_id);
                Ok(())
            }
            Ok(ClientMessage::FindFiles {
                request_id,
                place,
                query,
            }) => {
                let folder = composer::folder(&self.engine, place)
                    .await
                    .map_err(ConnectionError::Engine)?;
                let task = self
                    .drafts
                    .spawn(composer::files(request_id, folder, query));
                self.draft_requests.insert(task.id(), request_id);
                Ok(())
            }
            Ok(ClientMessage::ListSlashCommands { request_id, place }) => {
                let folder = composer::folder(&self.engine, place)
                    .await
                    .map_err(ConnectionError::Engine)?;
                let commands = self.commands.clone();
                let task = self
                    .drafts
                    .spawn(async move { commands.reply(request_id, folder).await });
                self.draft_requests.insert(task.id(), request_id);
                Ok(())
            }
            Ok(ClientMessage::SaveImage {
                request_id,
                media_type,
                data,
            }) => {
                let images = self.images.clone();
                let task = self
                    .drafts
                    .spawn(composer::save_image(request_id, images, media_type, data));
                self.draft_requests.insert(task.id(), request_id);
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

    /// Send a finished draft's reply, or, if its task panicked, say it
    /// failed.
    async fn drafted(
        &mut self,
        done: Result<(tokio::task::Id, ServerMessage), tokio::task::JoinError>,
    ) -> Result<(), ConnectionError> {
        let (id, reply) = match done {
            Ok((id, reply)) => (id, Some(reply)),
            Err(err) => {
                tracing::error!(%err, "drafting a commit message did not finish");
                (err.id(), None)
            }
        };
        let Some(request_id) = self.draft_requests.remove(&id) else {
            return Ok(());
        };
        let reply = reply.unwrap_or_else(|| ServerMessage::Failed {
            request_id,
            reason: "drafting the commit message did not finish".into(),
        });
        self.send(&reply).await
    }

    /// Write to the settings file with `write`, given the folder of project
    /// `project_id` if the change is for one, and reply to it.
    async fn write_setting(
        &mut self,
        request_id: u64,
        project_id: Option<oneiric_protocol::ProjectId>,
        write: impl FnOnce(&SettingsWriter, Option<&str>) -> Result<(), WriteError> + Send + 'static,
    ) -> Result<(), ConnectionError> {
        let project = match project_id {
            None => None,
            Some(id) => {
                let root = self.engine.project_root(wire::project_id_from_wire(id));
                let Some(root) = root.await.map_err(ConnectionError::Engine)? else {
                    let reason = "the project does not exist".to_owned();
                    return self
                        .send(&ServerMessage::Rejected { request_id, reason })
                        .await;
                };
                Some(root)
            }
        };
        let writer = self.settings_writer.clone();
        let written = tokio::task::spawn_blocking(move || {
            let project = project.as_ref().map(oneiric_core::ProjectRoot::as_str);
            write(&writer, project)
        })
        .await;
        self.reply_to_write(request_id, written).await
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
        let projects = self.engine.project_roots().await;
        self.settings_projects = projects.map_err(ConnectionError::Engine)?;
        let message = wire::settings(
            &self.settings.borrow_and_update(),
            &self.settings_overrides,
            &self.settings_projects,
        );
        self.send(&message).await
    }

    /// A project was added, changed or removed: the settings go again if
    /// that makes them another list of projects.
    async fn settings_projects_changed(&mut self) -> Result<(), ConnectionError> {
        if !self.watching_settings {
            return Ok(());
        }
        let projects = self.engine.project_roots().await;
        if projects.map_err(ConnectionError::Engine)? == self.settings_projects {
            return Ok(());
        }
        self.send_settings().await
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

    /// Send how the daemon stands with a newer version; a change before
    /// this is covered.
    async fn send_update(&mut self) -> Result<(), ConnectionError> {
        let message = self
            .updates
            .as_mut()
            .map(|updates| ServerMessage::Update(updates.borrow_and_update().clone()));
        match message {
            Some(message) => self.send(&message).await,
            None => Ok(()),
        }
    }

    /// What the client must still hear before the daemon closes the
    /// connection: that it is being updated, which is why.
    async fn farewell(&mut self) -> Result<(), ConnectionError> {
        while let Some(done) = self.reads.try_join_next() {
            if let Ok(reply) = done {
                self.send(&reply).await?;
            }
        }
        let unsaid = self
            .updates
            .as_ref()
            .is_some_and(|updates| updates.has_changed().unwrap_or(false));
        if unsaid {
            self.send_update().await?;
        }
        Ok(())
    }

    /// Send GitHub as the monitor last read it; a change before this is
    /// covered.
    async fn send_github(&mut self) -> Result<(), ConnectionError> {
        let message = self
            .github
            .as_mut()
            .map(|github| github::message(&github.borrow_and_update()));
        match message {
            Some(message) => self.send(&message).await,
            None => Ok(()),
        }
    }

    /// Follow `thread_id`'s transcript: listen for its changes first, so
    /// none falls between, then send its newest page.
    async fn follow(&mut self, thread_id: oneiric_core::ThreadId) -> Result<(), ConnectionError> {
        let changes = self.engine.transcript_changes();
        let streaming = self.streaming_feed.subscribe();
        let tasks = self.engine.task_changes();
        let page = self
            .engine
            .transcript(thread_id, None)
            .await
            .map_err(ConnectionError::Engine)?;
        let list = self
            .engine
            .tasks(thread_id)
            .await
            .map_err(ConnectionError::Engine)?;
        self.transcript = Some(Following {
            thread_id,
            seq: page.seq,
            changes,
            streaming,
            tasks_seq: list.seq,
            tasks,
        });
        self.send(&wire::transcript::page(&page, None)).await?;
        self.send(&wire::transcript::tasks(&list)).await
    }

    /// Read the followed thread's git status, now or, if a read is
    /// running, once it ends; the result comes on `git.finished`.
    fn read_git_status(&mut self) {
        let Some(following) = &self.transcript else {
            return;
        };
        if self.git.reading {
            self.git.again = true;
            return;
        }
        self.git.reading = true;
        self.git.seen_fetches = self.fetcher.changes();
        let engine = self.engine.clone();
        let settings = self.settings.clone();
        let thread_id = following.thread_id;
        let done = self.git.done.clone();
        tokio::spawn(async move {
            let _ = done.send(git_status::read(&engine, &settings, thread_id).await);
        });
    }

    /// The settings changed: read the followed thread's git status again if
    /// its default branch now has another fallback.
    fn git_settings_changed(&mut self) {
        let stale = {
            let settings = self.git.settings.borrow_and_update();
            let last = self.git.last_fallback.as_ref();
            // With none yet, the read that runs may have begun before.
            last.is_none_or(|last| last.is_stale(&settings))
        };
        if stale {
            self.read_git_status();
        }
    }

    /// Have the repository `read` is of fetched in the background, while
    /// this client watches it.
    fn watch_fetches(&mut self, read: &git_status::Read) {
        let Some(dir) = read.fetchable() else {
            self.fetched = None;
            return;
        };
        if self.fetched.as_ref().is_some_and(|last| last.is_of(&dir)) {
            return;
        }
        let project = read.fallback.project.clone();
        self.fetched = Some(self.fetcher.watch(dir, project, self.git.seen_fetches));
    }

    /// Read the followed thread's git status again if `change` to its row
    /// calls for it ([`git_status::needs_read`]).
    fn thread_changed(&mut self, change: &oneiric_engine::Change) {
        let (Some(following), oneiric_engine::Change::ThreadUpserted { thread, .. }) =
            (&self.transcript, change)
        else {
            return;
        };
        if thread.id == following.thread_id
            && git_status::needs_read(thread, self.git.last_folder.as_ref())
        {
            self.read_git_status();
        }
    }

    /// Send a git status read if it is the followed thread's, then start
    /// the read asked for while it ran, if any.
    async fn git_status_read(
        &mut self,
        read: Result<Option<git_status::Read>, EngineError>,
    ) -> Result<(), ConnectionError> {
        self.git.reading = false;
        let read = read.map_err(ConnectionError::Engine)?;
        if let Some(read) = read
            && self
                .transcript
                .as_ref()
                .is_some_and(|following| following.thread_id == read.thread_id)
        {
            self.git.last_folder = Some(read.folder.clone());
            self.git.last_fallback = Some(read.fallback.clone());
            self.watch_fetches(&read);
            self.send(&git_status::message(read)).await?;
        }
        if std::mem::take(&mut self.git.again) {
            self.read_git_status();
        }
        Ok(())
    }

    /// Follow subagent `task_id` of `thread_id`: listen for its changes
    /// first, so none falls between, then send its conversation.
    async fn follow_subagent(
        &mut self,
        thread_id: oneiric_core::ThreadId,
        task_id: String,
    ) -> Result<(), ConnectionError> {
        let changes = self.engine.task_changes();
        let page = self
            .engine
            .subagent(thread_id, task_id.clone())
            .await
            .map_err(ConnectionError::Engine)?;
        let message = wire::transcript::subagent(thread_id, &task_id, page.as_ref());
        self.subagent = Some(FollowingSubagent {
            thread_id,
            // A task the thread does not have changes in nothing it sends.
            seq: page.as_ref().map_or(0, |page| page.seq),
            task_id,
            changes,
        });
        self.send(&message).await
    }

    /// Send on a change to the followed subagent's conversation; one that
    /// fell behind reads it again.
    async fn subagent_changed(
        &mut self,
        change: Result<TaskChange, broadcast::error::RecvError>,
    ) -> Result<(), ConnectionError> {
        let Some(following) = &self.subagent else {
            return Ok(());
        };
        match change {
            Ok(change @ TaskChange::Entry { .. })
                if change.thread_id() == following.thread_id
                    && change.seq() > following.seq
                    && matches!(&change, TaskChange::Entry { task_id, .. } if *task_id == following.task_id) =>
            {
                self.send(&wire::transcript::task_change(&change)).await
            }
            Ok(_) => Ok(()),
            Err(broadcast::error::RecvError::Lagged(_)) => {
                let (thread_id, task_id) = (following.thread_id, following.task_id.clone());
                self.follow_subagent(thread_id, task_id).await
            }
            Err(broadcast::error::RecvError::Closed) => {
                self.subagent = None;
                Ok(())
            }
        }
    }

    /// Send on what changed in the followed thread's transcript; one
    /// that fell behind reads its page again.
    async fn transcript_changed(&mut self, followed: Followed) -> Result<(), ConnectionError> {
        let Some(following) = &self.transcript else {
            return Ok(());
        };
        let thread_id = following.thread_id;
        match followed {
            Followed::Change(change)
                if change.thread_id == thread_id && change.seq > following.seq =>
            {
                self.send(&wire::transcript::change(&change)).await
            }
            Followed::Streaming(live) if live.thread_id == thread_id => {
                self.send(&wire::transcript::streaming(&live)).await
            }
            Followed::Task(change)
                if matches!(*change, TaskChange::Task { .. })
                    && change.thread_id() == thread_id
                    && change.seq() > following.tasks_seq =>
            {
                self.send(&wire::transcript::task_change(&change)).await
            }
            Followed::Lagged => self.follow(thread_id).await,
            Followed::Closed => {
                self.transcript = None;
                Ok(())
            }
            Followed::Change(_) | Followed::Streaming(_) | Followed::Task(_) => Ok(()),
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

/// What came for a followed transcript.
enum Followed {
    Change(Box<TranscriptChange>),
    Streaming(LiveStreaming),
    Task(Box<TaskChange>),
    /// The connection fell behind and missed changes.
    Lagged,
    /// The engine or the executor stopped.
    Closed,
}

/// Completes when something comes for the followed transcript (never,
/// while none is followed). What streams may be skipped when behind: each
/// says all that streams so far.
async fn transcript_changed(following: &mut Option<Following>) -> Followed {
    let Some(following) = following else {
        return std::future::pending().await;
    };
    loop {
        // What streamed is sent on before the change committed after it
        // (the executor sends it first), so a stale frame never follows
        // the finished piece that replaced it.
        tokio::select! {
            biased;
            live = following.streaming.recv() => match live {
                Ok(live) => return Followed::Streaming(live),
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return Followed::Closed,
            },
            change = following.changes.recv() => return match change {
                Ok(change) => Followed::Change(Box::new(change)),
                Err(broadcast::error::RecvError::Lagged(_)) => Followed::Lagged,
                Err(broadcast::error::RecvError::Closed) => Followed::Closed,
            },
            change = following.tasks.recv() => return match change {
                Ok(change) => Followed::Task(Box::new(change)),
                Err(broadcast::error::RecvError::Lagged(_)) => Followed::Lagged,
                Err(broadcast::error::RecvError::Closed) => Followed::Closed,
            },
        }
    }
}

/// Completes when something comes for the followed subagent (never, while
/// none is followed).
async fn subagent_changed(
    following: &mut Option<FollowingSubagent>,
) -> Result<TaskChange, broadcast::error::RecvError> {
    match following {
        Some(following) => following.changes.recv().await,
        None => std::future::pending().await,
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

/// Whether `command` starts something a restart would interrupt.
fn starts_work(command: &oneiric_protocol::WireCommand) -> bool {
    use oneiric_protocol::WireCommand;
    matches!(
        command,
        WireCommand::CreateThread { .. }
            | WireCommand::CreateThreadInWorktree { .. }
            | WireCommand::CreateTerminalThread { .. }
            | WireCommand::RetryWorktreeSetup { .. }
            | WireCommand::SkipWorktreeSetup { .. }
            | WireCommand::RunGitAction { .. }
            | WireCommand::SendMessage { .. }
            | WireCommand::SendQueuedMessageNow { .. }
            | WireCommand::RetryTurn { .. }
    )
}

/// Do an `install_update`: with `ask`, only if nothing would be
/// interrupted by it.
async fn install_update(
    request_id: u64,
    ask: bool,
    updates: &Updates,
    engine: &EngineHandle,
    terminals: Terminals,
) -> ServerMessage {
    if ask {
        let mut working = match engine.working_threads().await {
            Ok(working) => working,
            Err(err) => {
                return ServerMessage::Failed {
                    request_id,
                    reason: err.to_string(),
                };
            }
        };
        let in_terminals = tokio::task::spawn_blocking(move || terminals.working_threads()).await;
        working.extend(in_terminals.unwrap_or_default());
        if !working.is_empty() {
            return ServerMessage::UpdateWouldInterrupt {
                request_id,
                threads: working.len() as u64,
            };
        }
    }
    match updates.install().await {
        Ok(()) => ServerMessage::Accepted {
            request_id,
            created_thread: None,
        },
        Err(NotInstalled::Rejected(reason)) => ServerMessage::Rejected { request_id, reason },
        Err(NotInstalled::Failed(reason)) => ServerMessage::Failed { request_id, reason },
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
        let config = |text: &str| claude_config_of(&oneiric_settings::parse(text).settings).path;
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
        ).settings);
        assert_eq!(config.model.as_deref(), Some("opus"));
        assert_eq!(config.permission_mode, PermissionMode::BypassPermissions);
        let unset = claude_config_of(&oneiric_settings::parse("{}").settings);
        assert_eq!(
            (unset.model, unset.permission_mode),
            (None, PermissionMode::Default)
        );
    }
}
