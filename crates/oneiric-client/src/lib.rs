//! Client side of the oneiric protocol.
//!
//! [`Client::connect`] performs the hello/welcome handshake. Pass a
//! [`Resume`] point from an earlier connection ([`Client::resume_point`]) to
//! have the daemon send what changed since. If the daemon cannot honour it,
//! the returned [`Welcome`] has `reset` set and the caller must discard its
//! state.
//!
//! The client matches replies to commands: the caller sends each command
//! with a key of its own ([`Client::send_command`]) and gets the reply back
//! under that key ([`Incoming::Reply`]). If the connection is lost first,
//! [`Client::into_unanswered`] lists the keys that got no reply; whether
//! those commands were committed shows in what the daemon sends on resume.

use futures_util::{SinkExt, StreamExt};
use oneiric_protocol::composer::{WireFoundFile, WirePlace, WireSlashCommand};
use oneiric_protocol::terminal::{TerminalId, WireLocatedFile, WireOpenTerminal};
use oneiric_protocol::{
    ClientMessage, PROTOCOL_VERSION, ServerMessage, ThreadId, WireCommand, WireMachine,
};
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
    /// Only changes committed after connecting.
    LiveOnly,
    /// A snapshot of every project and thread, then live changes.
    FromStart,
    /// What changed after `seq` in the log `log_id`, then live changes.
    After { log_id: String, seq: u64 },
}

/// A connection to the daemon. `K` is the caller's key for its commands.
pub struct Client<K = ()> {
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    next_request_id: u64,
    /// Commands sent and not answered yet, in the order they were sent.
    awaiting: Vec<(u64, K)>,
    /// Identity of the daemon's event log, from the handshake.
    log_id: String,
    /// Sequence number of the newest event received.
    last_seq: u64,
}

/// What the daemon reported when the connection opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Welcome {
    pub protocol_version: u32,
    pub log_id: String,
    pub latest_seq: u64,
    /// The resume point was not honoured: discard local state; a
    /// snapshot follows.
    pub reset: bool,
    /// Where the daemon runs.
    pub machine: WireMachine,
}

/// The daemon's reply to one command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// Committed.
    Accepted,
    /// Committed, and the command created this thread.
    Created(ThreadId),
    /// A rule refused it, with the rule's message; nothing was committed.
    Rejected(String),
    /// The daemon could not commit it; nothing was committed.
    Failed(String),
    /// A setting was not written: the settings file is no longer at the
    /// version the write named.
    Conflict,
    /// The commit message drafted for a `draft_commit_message`: its first
    /// line and its body (empty if it has none). Nothing was committed.
    CommitMessageDraft { subject: String, body: String },
    /// The terminal an `open_terminal` opened, or ran a script in again.
    TerminalOpened(TerminalId),
    /// The file an `edit_scripts` made sure of, on the daemon's machine.
    ScriptsFile(String),
    /// The file a `locate_file` found, if there is one.
    FileLocated(Option<WireLocatedFile>),
    /// The terminals a `close_terminals` was for are closed, or none is, if
    /// any is `running` something.
    TerminalsClosed {
        terminal_ids: Vec<TerminalId>,
        running: Vec<TerminalId>,
    },
    /// An `install_update` that asked did nothing: this many threads are
    /// working.
    UpdateWouldInterrupt(u64),
    /// What a pull request's detail can be set to, for a
    /// `read_pull_request_options`.
    PullRequestOptions(oneiric_protocol::pull_requests::WireDetailOptions),
    /// What a `find_start_points` found, and where a new branch starts,
    /// if known. Nothing was committed.
    StartPoints {
        /// The project's folder has no git repository to start from.
        no_repository: bool,
        base: Option<String>,
        points: Vec<oneiric_protocol::start::WireStartPoint>,
    },
    /// What a `find_files` found, best first.
    Files(Vec<WireFoundFile>),
    /// The commands and skills a `list_slash_commands` asked for.
    SlashCommands(Vec<WireSlashCommand>),
    /// Where a `save_image`'s image is kept.
    ImageSaved { path: String },
}

/// What arrives on a connection.
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming<K> {
    /// The reply to a command this client sent, under the caller's key.
    Reply(K, Reply),
    /// Anything else the daemon sends: thread rows, errors.
    Message(ServerMessage),
}

impl<K> Client<K> {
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
            awaiting: Vec::new(),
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
        match client.receive().await? {
            ServerMessage::Welcome {
                protocol_version,
                log_id,
                latest_seq,
                reset,
                machine,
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
                        machine,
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

    /// Send a command under the caller's `key`; its reply arrives later as
    /// [`Incoming::Reply`] with that key. If sending fails, the key is not
    /// kept and no reply will come; the frame may still have reached the
    /// daemon, so whether the command was committed is not known.
    pub async fn send_command(&mut self, command: WireCommand, key: K) -> Result<(), ClientError> {
        self.request(key, |request_id| ClientMessage::Command {
            request_id,
            command,
        })
        .await
    }

    /// Set one of the daemon's settings, if its settings are still at
    /// `expected_version` (the `version` of the last
    /// [`ServerMessage::Settings`]): for project `project_id` alone, if given. Its
    /// reply arrives as [`Incoming::Reply`] with `key`, as a command's does.
    pub async fn send_setting(
        &mut self,
        project_id: Option<oneiric_protocol::ProjectId>,
        setting: &str,
        value: serde_json::Value,
        expected_version: String,
        key: K,
    ) -> Result<(), ClientError> {
        self.request(key, |request_id| ClientMessage::WriteSetting {
            request_id,
            project_id,
            key: setting.to_owned(),
            value,
            expected_version,
        })
        .await
    }

    /// Remove one of the daemon's settings from its file, so it has its
    /// default (or project `project_id`, if given, has the user's own again), if its
    /// settings are still at `expected_version`. Its reply arrives as
    /// [`Incoming::Reply`] with `key`.
    pub async fn reset_setting(
        &mut self,
        project_id: Option<oneiric_protocol::ProjectId>,
        setting: &str,
        expected_version: String,
        key: K,
    ) -> Result<(), ClientError> {
        self.request(key, |request_id| ClientMessage::ResetSetting {
            request_id,
            project_id,
            key: setting.to_owned(),
            expected_version,
        })
        .await
    }

    /// Ask for a commit message for everything thread `thread_id` has
    /// changed. Its reply arrives as [`Incoming::Reply`] with `key`:
    /// [`Reply::CommitMessageDraft`], or why there is none
    /// ([`Reply::Rejected`], [`Reply::Failed`]). It may take tens of
    /// seconds; other messages keep arriving meanwhile.
    pub async fn draft_commit_message(
        &mut self,
        thread_id: ThreadId,
        key: K,
    ) -> Result<(), ClientError> {
        self.request(key, |request_id| ClientMessage::DraftCommitMessage {
            request_id,
            thread_id,
        })
        .await
    }

    /// Ask what a thread in project `project_id` can start its worktree
    /// from: branches, open pull requests or issues (`kind`) matching
    /// `query`. Its reply arrives as [`Incoming::Reply`] with `key`:
    /// [`Reply::StartPoints`], or why there are none ([`Reply::Rejected`],
    /// [`Reply::Failed`]).
    pub async fn find_start_points(
        &mut self,
        project_id: oneiric_protocol::ProjectId,
        kind: oneiric_protocol::start::WireStartKind,
        query: &str,
        key: K,
    ) -> Result<(), ClientError> {
        self.request(key, |request_id| ClientMessage::FindStartPoints {
            request_id,
            project_id,
            kind,
            query: query.to_owned(),
        })
        .await
    }

    /// Find files and folders in `place`'s folder matching `query`. Its
    /// reply arrives as [`Incoming::Reply`] with `key`: [`Reply::Files`],
    /// or why there are none ([`Reply::Rejected`], [`Reply::Failed`]).
    pub async fn find_files(
        &mut self,
        place: WirePlace,
        query: &str,
        key: K,
    ) -> Result<(), ClientError> {
        self.request(key, |request_id| ClientMessage::FindFiles {
            request_id,
            place,
            query: query.to_owned(),
        })
        .await
    }

    /// List the commands and skills a message in `place` can start with.
    /// Its reply arrives as [`Incoming::Reply`] with `key`:
    /// [`Reply::SlashCommands`], or why they are not known
    /// ([`Reply::Rejected`], [`Reply::Failed`]). It may take seconds.
    pub async fn list_slash_commands(
        &mut self,
        place: WirePlace,
        key: K,
    ) -> Result<(), ClientError> {
        self.request(key, |request_id| ClientMessage::ListSlashCommands {
            request_id,
            place,
        })
        .await
    }

    /// Have the daemon keep an image (`data` is its bytes in base64) so it
    /// can be attached. Its reply arrives as [`Incoming::Reply`] with
    /// `key`: [`Reply::ImageSaved`], or why it was not kept
    /// ([`Reply::Rejected`], [`Reply::Failed`]).
    pub async fn save_image(
        &mut self,
        media_type: String,
        data: String,
        key: K,
    ) -> Result<(), ClientError> {
        self.request(key, |request_id| ClientMessage::SaveImage {
            request_id,
            media_type,
            data,
        })
        .await
    }

    /// Send the message `make` builds with a new request id, and keep `key`
    /// for its reply.
    async fn request(
        &mut self,
        key: K,
        make: impl FnOnce(u64) -> ClientMessage,
    ) -> Result<(), ClientError> {
        let request_id = self.next_request_id;
        self.next_request_id += 1;
        self.send(&make(request_id)).await?;
        self.awaiting.push((request_id, key));
        Ok(())
    }

    /// Ask for the daemon's settings: they arrive as
    /// [`ServerMessage::Settings`] now and again whenever they change.
    pub async fn watch_settings(&mut self) -> Result<(), ClientError> {
        self.send(&ClientMessage::WatchSettings).await
    }

    /// Ask for the plan usage: it arrives as [`ServerMessage::Usage`] now
    /// (once the daemon has read it) and again whenever it changes.
    pub async fn watch_usage(&mut self) -> Result<(), ClientError> {
        self.send(&ClientMessage::WatchUsage).await
    }

    /// Ask for the providers the daemon has, each with its setup, now and
    /// whenever any of it changes ([`ServerMessage::Providers`]).
    pub async fn watch_providers(&mut self) -> Result<(), ClientError> {
        self.send(&ClientMessage::WatchProviders).await
    }

    /// Ask the daemon to check every provider's setup again; watching
    /// clients get the result as it changes.
    pub async fn check_providers(&mut self) -> Result<(), ClientError> {
        self.send(&ClientMessage::CheckProviders).await
    }

    /// Ask for the daemon's version and how it stands with a newer one, now
    /// and whenever that changes ([`ServerMessage::Update`]).
    pub async fn watch_updates(&mut self) -> Result<(), ClientError> {
        self.send(&ClientMessage::WatchUpdates).await
    }

    /// Ask the daemon to check for a newer version of itself now; watching
    /// clients get the result as it changes.
    pub async fn check_for_updates(&mut self) -> Result<(), ClientError> {
        self.send(&ClientMessage::CheckForUpdates).await
    }

    /// Have the daemon switch to the version that is ready, with `ask`
    /// only if no thread is working. Its reply arrives as
    /// [`Incoming::Reply`] with `key`: [`Reply::Accepted`] (the daemon then
    /// exits and the connection is lost), [`Reply::UpdateWouldInterrupt`],
    /// or why it did not ([`Reply::Rejected`], [`Reply::Failed`]).
    pub async fn install_update(&mut self, ask: bool, key: K) -> Result<(), ClientError> {
        self.request(key, |request_id| ClientMessage::InstallUpdate {
            request_id,
            ask,
        })
        .await
    }

    /// Ask for GitHub as the daemon sees it through the user's `gh`
    /// (whether it is signed in, and every thread's pull request), now and
    /// whenever it changes ([`ServerMessage::Github`]).
    pub async fn watch_github(&mut self) -> Result<(), ClientError> {
        self.send(&ClientMessage::WatchGithub).await
    }

    /// Ask the daemon to check `gh` and read every thread's pull request
    /// again now; watching clients get the result as it changes.
    pub async fn refresh_pull_requests(&mut self) -> Result<(), ClientError> {
        self.send(&ClientMessage::RefreshPullRequests).await
    }

    /// Do `action` to pull request `number` of `repository`, thread
    /// `thread_id`'s. Its reply arrives as [`Incoming::Reply`] with `key`:
    /// [`Reply::Accepted`] once GitHub has done it, else
    /// [`Reply::Rejected`] or [`Reply::Failed`] with why not. Other
    /// messages keep arriving meanwhile.
    pub async fn act_on_pull_request(
        &mut self,
        thread_id: ThreadId,
        repository: oneiric_protocol::pull_requests::WireGithubRepository,
        number: u64,
        action: oneiric_protocol::pull_requests::WirePullRequestAction,
        key: K,
    ) -> Result<(), ClientError> {
        self.request(key, |request_id| ClientMessage::ActOnPullRequest {
            request_id,
            thread_id,
            repository,
            number,
            action,
        })
        .await
    }

    /// Follow thread `thread_id`'s pull requests (`None`: stop), and pull
    /// request `number` of its branches' repository: they arrive as
    /// [`ServerMessage::PullRequests`] and [`ServerMessage::PullRequest`]
    /// at once, every minute and after
    /// [`Client::refresh_pull_requests`]; with `changes`, its diffs too, as
    /// [`ServerMessage::PullRequestChanges`].
    pub async fn watch_pull_requests(
        &mut self,
        thread_id: Option<ThreadId>,
        number: Option<u64>,
        changes: bool,
    ) -> Result<(), ClientError> {
        self.send(&ClientMessage::WatchPullRequests {
            thread_id,
            number,
            of_origin: false,
            changes,
        })
        .await
    }

    /// Follow thread `thread_id`'s pull requests as
    /// [`Client::watch_pull_requests`] does, and pull request `number` of
    /// the repository its `origin` points at, whatever its branches are
    /// pushed to.
    pub async fn watch_pull_request_of_origin(
        &mut self,
        thread_id: ThreadId,
        number: u64,
        changes: bool,
    ) -> Result<(), ClientError> {
        self.send(&ClientMessage::WatchPullRequests {
            thread_id: Some(thread_id),
            number: Some(number),
            of_origin: true,
            changes,
        })
        .await
    }

    /// Follow the open pull requests and issues of project `project_id`'s
    /// repository on GitHub (`None`: stop): they arrive as
    /// [`ServerMessage::OpenItems`] at once, every minute and after
    /// [`Client::refresh_pull_requests`].
    pub async fn watch_open_items(
        &mut self,
        project_id: Option<oneiric_protocol::ProjectId>,
    ) -> Result<(), ClientError> {
        self.send(&ClientMessage::WatchOpenItems { project_id })
            .await
    }

    /// Read the next page of `kind` of project `project_id`'s open items,
    /// while they are followed; they arrive as the rest do.
    pub async fn read_more_open_items(
        &mut self,
        project_id: oneiric_protocol::ProjectId,
        kind: oneiric_protocol::open_items::WireOpenItemKind,
    ) -> Result<(), ClientError> {
        self.send(&ClientMessage::ReadMoreOpenItems { project_id, kind })
            .await
    }

    /// Read what detail `field` of pull request `number` of `repository`,
    /// thread `thread_id`'s, can be set to. Its reply arrives as
    /// [`Incoming::Reply`] with `key`: [`Reply::PullRequestOptions`], or
    /// why there are none.
    pub async fn read_pull_request_options(
        &mut self,
        thread_id: ThreadId,
        repository: oneiric_protocol::pull_requests::WireGithubRepository,
        number: u64,
        field: oneiric_protocol::pull_requests::WireDetailField,
        key: K,
    ) -> Result<(), ClientError> {
        self.request(key, |request_id| ClientMessage::ReadPullRequestOptions {
            request_id,
            thread_id,
            repository,
            number,
            field,
        })
        .await
    }

    /// Ask the daemon to read the followed thread's git status again; it
    /// arrives as [`ServerMessage::GitStatus`].
    pub async fn refresh_git_status(&mut self) -> Result<(), ClientError> {
        self.send(&ClientMessage::RefreshGitStatus).await
    }

    /// Stage (or, with `staged` false, unstage) `paths` in thread
    /// `thread_id`'s working folder; its status follows as
    /// [`ServerMessage::GitStatus`].
    pub async fn stage_files(
        &mut self,
        thread_id: oneiric_protocol::ThreadId,
        paths: Vec<String>,
        staged: bool,
    ) -> Result<(), ClientError> {
        self.send(&ClientMessage::StageFiles {
            thread_id,
            paths,
            staged,
        })
        .await
    }

    /// Read thread `thread_id`'s changes from `source` (a branch against
    /// its base, a commit, a turn); they arrive as
    /// [`ServerMessage::Changes`].
    pub async fn read_changes(
        &mut self,
        request_id: u64,
        thread_id: oneiric_protocol::ThreadId,
        source: oneiric_protocol::git::WireChangesSource,
    ) -> Result<(), ClientError> {
        self.send(&ClientMessage::ReadChanges {
            request_id,
            thread_id,
            source,
        })
        .await
    }

    /// Read what the Changes tab's mode menu offers for thread
    /// `thread_id`; it arrives as [`ServerMessage::ChangeSources`].
    pub async fn read_change_sources(
        &mut self,
        thread_id: oneiric_protocol::ThreadId,
    ) -> Result<(), ClientError> {
        self.send(&ClientMessage::ReadChangeSources { thread_id })
            .await
    }

    /// Follow thread `thread_id`'s transcript (`None`: stop following):
    /// its newest page arrives as [`ServerMessage::TranscriptPage`], then
    /// [`ServerMessage::TranscriptChanged`] and
    /// [`ServerMessage::TranscriptStreaming`] as its turns run, and its git
    /// status as [`ServerMessage::GitStatus`].
    pub async fn watch_transcript(
        &mut self,
        thread_id: Option<ThreadId>,
    ) -> Result<(), ClientError> {
        self.send(&ClientMessage::WatchTranscript { thread_id })
            .await
    }

    /// Follow task `task_id` of thread `thread_id`'s subagent (`None`:
    /// stop following): its conversation arrives as
    /// [`ServerMessage::SubagentTranscript`], then
    /// [`ServerMessage::SubagentChanged`] as it goes on.
    pub async fn watch_subagent(
        &mut self,
        thread_id: ThreadId,
        task_id: Option<String>,
    ) -> Result<(), ClientError> {
        self.send(&ClientMessage::WatchSubagent { thread_id, task_id })
            .await
    }

    /// Ask for the page of thread `thread_id`'s turns before `before` (a
    /// page's `earlier`); it arrives as [`ServerMessage::TranscriptPage`].
    pub async fn read_transcript(
        &mut self,
        thread_id: ThreadId,
        before: u64,
    ) -> Result<(), ClientError> {
        self.send(&ClientMessage::ReadTranscript { thread_id, before })
            .await
    }

    /// Follow thread `thread_id`'s terminals (`None`: stop following):
    /// they arrive as [`ServerMessage::Terminals`], each with a
    /// [`ServerMessage::TerminalScreen`], then
    /// [`ServerMessage::TerminalOutput`] as they write.
    pub async fn watch_terminals(
        &mut self,
        thread_id: Option<ThreadId>,
    ) -> Result<(), ClientError> {
        self.send(&ClientMessage::WatchTerminals { thread_id })
            .await
    }

    /// Open a terminal of `size` (columns and rows) in thread `thread_id`,
    /// in a tab of its own or `beside` another. Its reply arrives as
    /// [`Incoming::Reply`] with `key`: [`Reply::TerminalOpened`], or why it
    /// did not open.
    pub async fn open_terminal(
        &mut self,
        thread_id: ThreadId,
        what: WireOpenTerminal,
        beside: Option<TerminalId>,
        size: (u16, u16),
        key: K,
    ) -> Result<(), ClientError> {
        self.request(key, |request_id| ClientMessage::OpenTerminal {
            request_id,
            thread_id,
            what,
            beside,
            cols: size.0,
            rows: size.1,
        })
        .await
    }

    /// Type `text` into a terminal.
    pub async fn terminal_input(
        &mut self,
        terminal_id: TerminalId,
        text: String,
    ) -> Result<(), ClientError> {
        self.send(&ClientMessage::TerminalInput { terminal_id, text })
            .await
    }

    /// A terminal is shown at `size` (columns and rows) now.
    pub async fn resize_terminal(
        &mut self,
        terminal_id: TerminalId,
        size: (u16, u16),
    ) -> Result<(), ClientError> {
        self.send(&ClientMessage::ResizeTerminal {
            terminal_id,
            cols: size.0,
            rows: size.1,
        })
        .await
    }

    /// Forget a terminal's scrollback, and clear its screen.
    pub async fn clear_terminal(&mut self, terminal_id: TerminalId) -> Result<(), ClientError> {
        self.send(&ClientMessage::ClearTerminal { terminal_id })
            .await
    }

    /// Find the file `written` names in terminal `terminal_id` of thread
    /// `thread_id`, or in the thread's folder. Its reply arrives as
    /// [`Incoming::Reply`] with `key`: [`Reply::FileLocated`], or why it
    /// was not looked for.
    pub async fn locate_file(
        &mut self,
        thread_id: ThreadId,
        terminal_id: Option<TerminalId>,
        written: String,
        key: K,
    ) -> Result<(), ClientError> {
        self.request(key, |request_id| ClientMessage::LocateFile {
            request_id,
            thread_id,
            terminal_id,
            written,
        })
        .await
    }

    /// Run what an ended terminal ran again.
    pub async fn restart_terminal(&mut self, terminal_id: TerminalId) -> Result<(), ClientError> {
        self.send(&ClientMessage::RestartTerminal { terminal_id })
            .await
    }

    /// End terminals, and forget them; if `ask`, only if nothing runs in
    /// any. Its reply arrives as [`Incoming::Reply`] with `key`:
    /// [`Reply::TerminalsClosed`].
    pub async fn close_terminals(
        &mut self,
        terminal_ids: Vec<TerminalId>,
        ask: bool,
        key: K,
    ) -> Result<(), ClientError> {
        self.request(key, |request_id| ClientMessage::CloseTerminals {
            request_id,
            terminal_ids,
            ask,
        })
        .await
    }

    /// Read the scripts thread `thread_id` can run; they arrive as
    /// [`ServerMessage::Scripts`].
    pub async fn read_scripts(&mut self, thread_id: ThreadId) -> Result<(), ClientError> {
        self.send(&ClientMessage::ReadScripts { thread_id }).await
    }

    /// Make sure the file thread `thread_id`'s scripts are in is there. Its
    /// reply arrives as [`Incoming::Reply`] with `key`:
    /// [`Reply::ScriptsFile`], or why there is none.
    pub async fn edit_scripts(&mut self, thread_id: ThreadId, key: K) -> Result<(), ClientError> {
        self.request(key, |request_id| ClientMessage::EditScripts {
            request_id,
            thread_id,
        })
        .await
    }

    /// The keys of commands sent on this connection that got no reply, in
    /// the order they were sent: once the connection is lost, whether they
    /// were committed is not known here.
    pub fn into_unanswered(self) -> Vec<K> {
        self.awaiting.into_iter().map(|(_, key)| key).collect()
    }

    /// Next message from the daemon, tracking the latest sequence it has
    /// seen and matching replies to the commands they answer.
    ///
    /// Cancel-safe: dropping the future before a frame arrives loses nothing.
    pub async fn next_message(&mut self) -> Result<Incoming<K>, ClientError> {
        let message = self.receive().await?;
        Ok(self.incoming(message))
    }

    /// The next frame from the daemon, decoded. Cancel-safe.
    async fn receive(&mut self) -> Result<ServerMessage, ClientError> {
        loop {
            match self.socket.next().await {
                Some(Ok(Message::Text(text))) => {
                    return Ok(serde_json::from_str(text.as_str())?);
                }
                Some(Ok(Message::Close(_))) | None => return Err(ClientError::Closed),
                Some(Ok(_)) => {}
                Some(Err(err)) => return Err(err.into()),
            }
        }
    }

    fn incoming(&mut self, message: ServerMessage) -> Incoming<K> {
        let (request_id, reply) = match message {
            ServerMessage::Snapshot { seq, .. }
            | ServerMessage::ProjectUpserted { seq, .. }
            | ServerMessage::ThreadUpserted { seq, .. }
            | ServerMessage::ProjectRemoved { seq, .. }
            | ServerMessage::ThreadRemoved { seq, .. } => {
                self.last_seq = self.last_seq.max(seq);
                return Incoming::Message(message);
            }
            ServerMessage::Accepted {
                request_id,
                created_thread,
            } => (
                request_id,
                created_thread.map_or(Reply::Accepted, Reply::Created),
            ),
            ServerMessage::Rejected {
                request_id,
                ref reason,
            } => (request_id, Reply::Rejected(reason.clone())),
            ServerMessage::Failed {
                request_id,
                ref reason,
            } => (request_id, Reply::Failed(reason.clone())),
            ServerMessage::Conflict { request_id } => (request_id, Reply::Conflict),
            ServerMessage::CommitMessageDraft {
                request_id,
                ref subject,
                ref body,
            } => (
                request_id,
                Reply::CommitMessageDraft {
                    subject: subject.clone(),
                    body: body.clone(),
                },
            ),
            ServerMessage::TerminalOpened {
                request_id,
                terminal_id,
            } => (request_id, Reply::TerminalOpened(terminal_id)),
            ServerMessage::ScriptsFile {
                request_id,
                ref path,
            } => (request_id, Reply::ScriptsFile(path.clone())),
            ServerMessage::FileLocated {
                request_id,
                ref file,
            } => (request_id, Reply::FileLocated(file.clone())),
            ServerMessage::TerminalsClosed {
                request_id,
                ref terminal_ids,
                ref running,
            } => (
                request_id,
                Reply::TerminalsClosed {
                    terminal_ids: terminal_ids.clone(),
                    running: running.clone(),
                },
            ),
            ServerMessage::UpdateWouldInterrupt {
                request_id,
                threads,
            } => (request_id, Reply::UpdateWouldInterrupt(threads)),
            ServerMessage::PullRequestOptions {
                request_id,
                ref options,
            } => (request_id, Reply::PullRequestOptions(options.clone())),
            ServerMessage::StartPoints {
                request_id,
                ref base,
                no_repository,
                ref points,
            } => (
                request_id,
                Reply::StartPoints {
                    no_repository,
                    base: base.clone(),
                    points: points.clone(),
                },
            ),
            ServerMessage::Files {
                request_id,
                ref files,
            } => (request_id, Reply::Files(files.clone())),
            ServerMessage::SlashCommands {
                request_id,
                ref commands,
            } => (request_id, Reply::SlashCommands(commands.clone())),
            ServerMessage::ImageSaved {
                request_id,
                ref path,
            } => (request_id, Reply::ImageSaved { path: path.clone() }),
            other => return Incoming::Message(other),
        };
        match self.awaiting.iter().position(|(id, _)| *id == request_id) {
            Some(index) => Incoming::Reply(self.awaiting.remove(index).1, reply),
            // A reply to nothing this client sent: pass it on as it is.
            None => Incoming::Message(message),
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
