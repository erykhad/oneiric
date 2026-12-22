//! The connection thread: one protocol client on its own tokio runtime.
//!
//! It tells the UI what happens as [`Update`]s (connection status, the
//! project and thread rows and settings the daemon sends, and what became
//! of each command and setting write) and sends what the UI hands to
//! [`CommandSender`], selecting over both. Every connection watches the
//! daemon's settings, the plan usage and the providers' setup, so they
//! arrive after each (re)connect and on change, and follows the transcript
//! of the thread the UI last asked for ([`CommandSender::watch_transcript`]),
//! again after each reconnect.
//! It reconnects every second, resuming from the last change it saw. A
//! daemon that does not complete the handshake within [`CONNECT_TIMEOUT`]
//! counts as a failed connection attempt.
//!
//! Every command the UI hands over gets exactly one [`Update::Outcome`] under
//! its [`SubmissionId`], and every setting write one
//! [`Update::SettingOutcome`] under its own:
//!
//! - `Accepted` / `Rejected` / `Failed`: the daemon's reply, which the
//!   client matches to the submission.
//! - `NotSent`: the command arrived while connecting or waiting to retry.
//!   Nothing is queued.
//! - `Unknown`: it may have reached the daemon (sent, or its send failed
//!   part way), but no reply came before the connection was lost. It is not
//!   retried: if the daemon committed it, its row arrives when the
//!   connection resumes.

use std::time::Duration;

use oneiric_client::{Client, Incoming, Reply, Resume};
use oneiric_protocol::git::{
    WireChangeSources, WireChangesSource, WireGitStatus, WireSourceChanges,
};
use oneiric_protocol::providers::WireProviderStatus;
use oneiric_protocol::settings::{SettingStatus, Settings};
use oneiric_protocol::terminal::{
    TerminalId, WireBlock, WireScript, WireTerminal, WireTerminalCount,
};
use oneiric_protocol::transcript::{
    TranscriptChange, WireEntry, WireEntryAt, WireStreaming, WireTask, WireTurn,
};
use oneiric_protocol::usage::WireUsage;
use oneiric_protocol::{
    ProjectId, ServerMessage, ThreadId, WireCommand, WireMachine, WireProject, WireThread,
};
use oneiric_ui::view_model::settings::{SETTINGS_CHANGED, SettingWrite};
use oneiric_ui::view_model::terminals::{TerminalReply, TerminalRequest};
use oneiric_ui::view_model::{CommandOutcome, NOT_CONNECTED, SubmissionId};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

const RETRY_AFTER: Duration = Duration::from_secs(1);

/// How long connecting (TCP, WebSocket upgrade, hello and welcome) may take
/// before the attempt is given up and retried. A local daemon answers in
/// milliseconds; one that accepts the socket and never answers must not
/// leave the app connecting forever.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// What the connection thread tells the UI: one variant per fact.
#[derive(Debug, Clone, PartialEq)]
pub enum Update {
    /// Connecting (again).
    Connecting,
    /// Connected to the daemon on `machine`. With `reset`, the daemon could
    /// not resume from where the UI was: discard what it shows; a snapshot
    /// follows.
    Connected { reset: bool, machine: WireMachine },
    /// The connection failed or could not be made, and why.
    Disconnected(String),
    /// Every project and thread: replaces what the UI shows.
    Snapshot {
        projects: Vec<WireProject>,
        threads: Vec<WireThread>,
    },
    /// One project as it is after its latest change: it keeps its place,
    /// or goes last if new.
    ProjectUpserted(WireProject),
    /// One thread as it is after its latest change: its row moves to the
    /// top.
    ThreadUpserted(WireThread),
    /// The project with this id was deleted (its threads before it).
    ProjectRemoved(ProjectId),
    /// The thread with this id was deleted.
    ThreadRemoved(ThreadId),
    /// What became of a command the UI handed over.
    Outcome(SubmissionId, CommandOutcome),
    /// The commit message drafted for a thread ([`CommandSender::draft_commit_message`]),
    /// as subject and body, or why there is none.
    CommitDraft {
        thread_id: ThreadId,
        draft: Result<(String, String), String>,
    },
    /// The daemon's settings, as they now are.
    Settings {
        settings: Settings,
        version: String,
        /// Each setting's status: set in the file, its problems, what
        /// outranks it.
        status: Vec<SettingStatus>,
        /// What concerns the whole file.
        problems: Vec<String>,
    },
    /// What became of a setting write the UI handed over.
    SettingOutcome(SubmissionId, CommandOutcome),
    /// A provider's plan usage, as the daemon now reports it.
    Usage(WireUsage),
    /// The providers the daemon has, each with its setup as it last
    /// checked it: the whole list.
    Providers(Vec<WireProviderStatus>),
    /// A page of the followed thread's turns: the newest (`before` is
    /// `None`) or one asked for with [`CommandSender::read_transcript`].
    TranscriptPage {
        thread_id: ThreadId,
        before: Option<u64>,
        seq: u64,
        turns: Vec<WireTurn>,
        earlier: Option<u64>,
    },
    /// The event at `seq` changed a turn of the followed thread.
    TranscriptChanged {
        thread_id: ThreadId,
        seq: u64,
        change: Box<TranscriptChange>,
    },
    /// What the followed thread's agent is writing for turn `turn`.
    TranscriptStreaming {
        thread_id: ThreadId,
        turn: u64,
        streaming: Option<WireStreaming>,
    },
    /// The followed thread's tasks (subagents, background commands).
    Tasks {
        thread_id: ThreadId,
        seq: u64,
        tasks: Vec<WireTask>,
    },
    /// The followed thread's git status, as the daemon just read it.
    GitStatus {
        thread_id: ThreadId,
        status: WireGitStatus,
    },
    /// A thread's changes from a source other than the working tree.
    Changes {
        request_id: u64,
        thread_id: ThreadId,
        source: WireChangesSource,
        changes: WireSourceChanges,
    },
    /// What the Changes tab's mode menu offers for a thread.
    ChangeSources {
        thread_id: ThreadId,
        sources: WireChangeSources,
    },
    /// The event at `seq` changed a task of the followed thread.
    TaskChanged {
        thread_id: ThreadId,
        seq: u64,
        task: WireTask,
    },
    /// The followed subagent's conversation.
    SubagentTranscript {
        thread_id: ThreadId,
        task_id: String,
        seq: u64,
        prompt: Option<String>,
        entries: Vec<WireEntry>,
    },
    /// The event at `seq` changed an entry of the followed subagent.
    SubagentChanged {
        thread_id: ThreadId,
        task_id: String,
        seq: u64,
        entry: WireEntryAt,
    },
    /// The followed thread's terminals.
    Terminals {
        thread_id: ThreadId,
        terminals: Vec<WireTerminal>,
    },
    /// What a terminal shows, in place of what was drawn for it.
    TerminalScreen {
        terminal_id: TerminalId,
        columns: u16,
        lines: u16,
        /// How many lines that scrolled away it keeps.
        scrollback: usize,
        text: String,
        blocks: Vec<WireBlock>,
    },
    /// How many terminals each thread has open, for those that have any.
    TerminalCounts(Vec<WireTerminalCount>),
    /// What a terminal wrote since.
    TerminalOutput {
        terminal_id: TerminalId,
        text: String,
        blocks: Vec<WireBlock>,
        bell: bool,
    },
    /// What became of a terminal request that is answered, or why it was
    /// not done.
    TerminalReply {
        thread_id: ThreadId,
        reply: Result<TerminalReply, String>,
    },
    /// The scripts the thread can run.
    Scripts {
        thread_id: ThreadId,
        scripts: Vec<WireScript>,
        problem: Option<String>,
    },
}

/// What the UI hands to the connection thread.
#[derive(Debug)]
enum Submission {
    Command(SubmissionId, WireCommand),
    Setting(SubmissionId, SettingWrite),
    /// Check the providers again; nothing replies but their statuses.
    CheckProviders,
    /// Stage or unstage these paths of this thread's folder; nothing
    /// replies but the status.
    StageFiles {
        thread_id: ThreadId,
        paths: Vec<String>,
        staged: bool,
    },
    /// Read this thread's changes from this source; nothing replies but
    /// the changes.
    ReadChanges {
        request_id: u64,
        thread_id: ThreadId,
        source: WireChangesSource,
    },
    /// Read what this thread's mode menu offers; nothing replies but the
    /// sources.
    ReadChangeSources(ThreadId),
    /// Follow this thread's transcript (or none); kept across reconnects.
    Follow(Option<ThreadId>),
    /// Follow this subagent (thread and task), or none; kept across
    /// reconnects.
    FollowSubagent(Option<(ThreadId, String)>),
    /// Read the page of a thread's turns before `before`.
    ReadTranscript {
        thread_id: ThreadId,
        before: u64,
    },
    /// Ask for a commit message drafted for this thread's changes.
    DraftCommitMessage(ThreadId),
    /// Follow this thread's terminals (or none); kept across reconnects.
    FollowTerminals(Option<ThreadId>),
    Terminal(TerminalRequest),
}

/// Whose request a reply answers: the workspace and the settings window
/// number their submissions each on their own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Origin {
    Command(SubmissionId),
    Setting(SubmissionId),
    /// A commit message drafted for this thread.
    Draft(ThreadId),
    /// A request about this thread's terminals.
    Terminal(ThreadId),
}

impl Submission {
    /// Whose reply it waits for; `None` when none comes.
    fn origin(&self) -> Option<Origin> {
        match self {
            Submission::Command(id, _) => Some(Origin::Command(*id)),
            Submission::Setting(id, _) => Some(Origin::Setting(*id)),
            Submission::DraftCommitMessage(thread_id) => Some(Origin::Draft(*thread_id)),
            Submission::Terminal(
                TerminalRequest::Open { thread_id, .. }
                | TerminalRequest::Locate { thread_id, .. }
                | TerminalRequest::Close { thread_id, .. }
                | TerminalRequest::EditScripts(thread_id),
            ) => Some(Origin::Terminal(*thread_id)),
            Submission::Terminal(_)
            | Submission::FollowTerminals(_)
            | Submission::CheckProviders
            | Submission::StageFiles { .. }
            | Submission::ReadChanges { .. }
            | Submission::ReadChangeSources(_)
            | Submission::Follow(_)
            | Submission::FollowSubagent(_)
            | Submission::ReadTranscript { .. } => None,
        }
    }
}

impl Origin {
    /// The update that reports `outcome` for this submission.
    fn outcome(self, outcome: CommandOutcome) -> Update {
        match self {
            Origin::Command(id) => Update::Outcome(id, outcome),
            Origin::Setting(id) => Update::SettingOutcome(id, outcome),
            Origin::Draft(thread_id) => Update::CommitDraft {
                thread_id,
                draft: Err(problem(&outcome)),
            },
            Origin::Terminal(thread_id) => Update::TerminalReply {
                thread_id,
                reply: Err(problem(&outcome)),
            },
        }
    }

    /// The update for `reply`, which answers this submission.
    fn reply(self, reply: Reply) -> Update {
        match (self, reply) {
            (Origin::Draft(thread_id), Reply::CommitMessageDraft { subject, body }) => {
                Update::CommitDraft {
                    thread_id,
                    draft: Ok((subject, body)),
                }
            }
            (Origin::Terminal(thread_id), Reply::TerminalOpened(id)) => Update::TerminalReply {
                thread_id,
                reply: Ok(TerminalReply::Opened(id)),
            },
            (Origin::Terminal(thread_id), Reply::ScriptsFile(path)) => Update::TerminalReply {
                thread_id,
                reply: Ok(TerminalReply::ScriptsFile(path)),
            },
            (Origin::Terminal(thread_id), Reply::FileLocated(file)) => Update::TerminalReply {
                thread_id,
                reply: Ok(TerminalReply::Located(file)),
            },
            (
                Origin::Terminal(thread_id),
                Reply::TerminalsClosed {
                    terminal_ids,
                    running,
                },
            ) => Update::TerminalReply {
                thread_id,
                reply: Ok(TerminalReply::Closed {
                    terminal_ids,
                    running,
                }),
            },
            (origin, reply) => origin.outcome(outcome(reply)),
        }
    }
}

/// Hands commands to the connection thread. Fails only once the thread has
/// stopped; the outcome of a sent command arrives later as an
/// [`Update::Outcome`].
#[derive(Debug, Clone)]
pub struct CommandSender(UnboundedSender<Submission>);

impl CommandSender {
    pub fn send(&self, id: SubmissionId, command: WireCommand) -> Result<(), String> {
        self.submit(Submission::Command(id, command))
    }

    /// Hand over a setting write; its outcome arrives as
    /// [`Update::SettingOutcome`].
    pub fn send_setting(&self, id: SubmissionId, write: SettingWrite) -> Result<(), String> {
        self.submit(Submission::Setting(id, write))
    }

    /// Ask the daemon to check the providers again; it answers by sending
    /// their statuses. Dropped while not connected.
    pub fn check_providers(&self) -> Result<(), String> {
        self.submit(Submission::CheckProviders)
    }

    /// Read `thread_id`'s changes from `source`; they arrive as
    /// [`Update::Changes`]. Dropped while not connected.
    pub fn read_changes(&self, request_id: u64, thread_id: ThreadId, source: WireChangesSource) {
        let _ = self.submit(Submission::ReadChanges {
            request_id,
            thread_id,
            source,
        });
    }

    /// Read what `thread_id`'s mode menu offers; it arrives as
    /// [`Update::ChangeSources`]. Dropped while not connected.
    pub fn read_change_sources(&self, thread_id: ThreadId) {
        let _ = self.submit(Submission::ReadChangeSources(thread_id));
    }

    /// Stage (or unstage) `paths` in `thread_id`'s folder; its status
    /// arrives as [`Update::GitStatus`]. Dropped while not connected.
    pub fn stage_files(&self, thread_id: ThreadId, paths: Vec<String>, staged: bool) {
        let _ = self.submit(Submission::StageFiles {
            thread_id,
            paths,
            staged,
        });
    }

    /// Follow `thread_id`'s transcript (`None`: stop): its pages and
    /// changes arrive as [`Update::TranscriptPage`] and the rest, now and
    /// after every reconnect. Nothing to report if the thread has stopped.
    pub fn watch_transcript(&self, thread_id: Option<ThreadId>) {
        let _ = self.submit(Submission::Follow(thread_id));
    }

    /// Follow subagent `task_id` of a thread (`None`: stop): its
    /// conversation and changes arrive as [`Update::SubagentTranscript`]
    /// and [`Update::SubagentChanged`], now and after every reconnect.
    pub fn watch_subagent(&self, subagent: Option<(ThreadId, String)>) {
        let _ = self.submit(Submission::FollowSubagent(subagent));
    }

    /// Ask for the page of `thread_id`'s turns before `before`; it arrives
    /// as [`Update::TranscriptPage`], if the connection holds.
    pub fn read_transcript(&self, thread_id: ThreadId, before: u64) {
        let _ = self.submit(Submission::ReadTranscript { thread_id, before });
    }

    /// Ask for a commit message for what `thread_id` changed; it arrives
    /// as [`Update::CommitDraft`], or why there is none.
    pub fn draft_commit_message(&self, thread_id: ThreadId) {
        let _ = self.submit(Submission::DraftCommitMessage(thread_id));
    }

    /// Follow `thread_id`'s terminals (`None`: stop): they arrive as
    /// [`Update::Terminals`] and [`Update::TerminalScreen`], then
    /// [`Update::TerminalOutput`], now and after every reconnect.
    pub fn watch_terminals(&self, thread_id: Option<ThreadId>) {
        let _ = self.submit(Submission::FollowTerminals(thread_id));
    }

    /// Hand over what the terminal panel asks for. What is answered comes
    /// as [`Update::TerminalReply`]; what is not (typing, a size) is
    /// dropped while not connected.
    pub fn terminal(&self, request: TerminalRequest) {
        let _ = self.submit(Submission::Terminal(request));
    }

    fn submit(&self, submission: Submission) -> Result<(), String> {
        self.0
            .send(submission)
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

/// What the UI follows, followed again on every connection: a thread's
/// transcript (with its tasks), a subagent, and a thread's terminals.
#[derive(Debug, Default)]
struct Following {
    thread: Option<ThreadId>,
    subagent: Option<(ThreadId, String)>,
    terminals: Option<ThreadId>,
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
    // The thread whose transcript the UI follows, and the subagent,
    // followed again on every connection.
    let mut following = Following::default();
    loop {
        if updates.send(Update::Connecting).is_err() {
            return;
        }
        let connect = tokio::time::timeout(
            CONNECT_TIMEOUT,
            Client::connect(&url, "oneiric-desktop", resume.clone()),
        );
        let Some(connected) =
            refusing_commands(connect, &mut commands, &mut following, &updates).await
        else {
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
            Ok((client, welcome)) => {
                // On reset the view-model drops its rows before the snapshot arrives.
                resume = client.resume_point();
                let connected = Update::Connected {
                    reset: welcome.reset,
                    machine: welcome.machine,
                };
                if updates.send(connected).is_err() {
                    return;
                }
                match serve(client, &mut resume, &mut commands, &mut following, &updates).await {
                    Stop::Shutdown => return,
                    Stop::Lost(reason) => reason,
                }
            }
            Err(reason) => reason,
        };
        if updates.send(Update::Disconnected(reason)).is_err() {
            return;
        }
        let retry = tokio::time::sleep(RETRY_AFTER);
        if refusing_commands(retry, &mut commands, &mut following, &updates)
            .await
            .is_none()
        {
            return;
        }
    }
}

/// Watch the settings and the plan usage and follow the transcript the UI
/// follows, then stream messages and send commands until the connection
/// fails.
async fn serve(
    mut client: Client<Origin>,
    resume: &mut Resume,
    commands: &mut UnboundedReceiver<Submission>,
    following: &mut Following,
    updates: &UnboundedSender<Update>,
) -> Stop {
    if let Err(err) = client.watch_settings().await {
        return Stop::Lost(err.to_string());
    }
    if let Err(err) = client.watch_usage().await {
        return Stop::Lost(err.to_string());
    }
    if let Err(err) = client.watch_providers().await {
        return Stop::Lost(err.to_string());
    }
    if following.thread.is_some()
        && let Err(err) = client.watch_transcript(following.thread).await
    {
        return Stop::Lost(err.to_string());
    }
    if let Some((thread_id, task_id)) = following.subagent.clone()
        && let Err(err) = client.watch_subagent(thread_id, Some(task_id)).await
    {
        return Stop::Lost(err.to_string());
    }
    if following.terminals.is_some()
        && let Err(err) = client.watch_terminals(following.terminals).await
    {
        return Stop::Lost(err.to_string());
    }
    let stop = loop {
        // Both branches are cancel-safe: `next_message` loses nothing when
        // dropped before a frame arrives, and `recv` never loses a command.
        tokio::select! {
            incoming = client.next_message() => {
                // The client tracks the highest seq it received.
                *resume = client.resume_point();
                let update = match incoming {
                    Ok(Incoming::Reply(origin, reply)) => origin.reply(reply),
                    Ok(Incoming::Message(ServerMessage::Snapshot { projects, threads, .. })) => {
                        Update::Snapshot { projects, threads }
                    }
                    Ok(Incoming::Message(ServerMessage::ProjectUpserted { project, .. })) => {
                        Update::ProjectUpserted(project)
                    }
                    Ok(Incoming::Message(ServerMessage::ThreadUpserted { thread, .. })) => {
                        Update::ThreadUpserted(thread)
                    }
                    Ok(Incoming::Message(ServerMessage::ProjectRemoved { project_id, .. })) => {
                        Update::ProjectRemoved(project_id)
                    }
                    Ok(Incoming::Message(ServerMessage::ThreadRemoved { thread_id, .. })) => {
                        Update::ThreadRemoved(thread_id)
                    }
                    Ok(Incoming::Message(ServerMessage::Settings {
                        settings,
                        version,
                        status,
                        problems,
                    })) => Update::Settings { settings, version, status, problems },
                    Ok(Incoming::Message(ServerMessage::Usage(usage))) => Update::Usage(usage),
                    Ok(Incoming::Message(ServerMessage::Providers { providers })) => {
                        Update::Providers(providers)
                    }
                    Ok(Incoming::Message(ServerMessage::TranscriptPage {
                        thread_id,
                        before,
                        seq,
                        turns,
                        earlier,
                    })) => Update::TranscriptPage { thread_id, before, seq, turns, earlier },
                    Ok(Incoming::Message(ServerMessage::TranscriptChanged {
                        thread_id,
                        seq,
                        change,
                    })) => Update::TranscriptChanged { thread_id, seq, change },
                    Ok(Incoming::Message(ServerMessage::TranscriptStreaming {
                        thread_id,
                        turn,
                        streaming,
                    })) => Update::TranscriptStreaming { thread_id, turn, streaming },
                    Ok(Incoming::Message(ServerMessage::Tasks { thread_id, seq, tasks })) => {
                        Update::Tasks { thread_id, seq, tasks }
                    }
                    Ok(Incoming::Message(ServerMessage::GitStatus { thread_id, status })) => {
                        Update::GitStatus { thread_id, status }
                    }
                    Ok(Incoming::Message(ServerMessage::Changes {
                        request_id,
                        thread_id,
                        source,
                        changes,
                    })) => Update::Changes {
                        request_id,
                        thread_id,
                        source,
                        changes,
                    },
                    Ok(Incoming::Message(ServerMessage::ChangeSources { thread_id, sources })) => {
                        Update::ChangeSources { thread_id, sources }
                    }
                    Ok(Incoming::Message(ServerMessage::TaskChanged { thread_id, seq, task })) => {
                        Update::TaskChanged { thread_id, seq, task }
                    }
                    Ok(Incoming::Message(ServerMessage::SubagentTranscript {
                        thread_id,
                        task_id,
                        seq,
                        prompt,
                        entries,
                    })) => Update::SubagentTranscript { thread_id, task_id, seq, prompt, entries },
                    Ok(Incoming::Message(ServerMessage::SubagentChanged {
                        thread_id,
                        task_id,
                        seq,
                        entry,
                    })) => Update::SubagentChanged { thread_id, task_id, seq, entry },
                    Ok(Incoming::Message(ServerMessage::Terminals { thread_id, terminals })) => {
                        Update::Terminals { thread_id, terminals }
                    }
                    Ok(Incoming::Message(ServerMessage::TerminalScreen {
                        terminal_id,
                        cols,
                        rows,
                        scrollback,
                        text,
                        blocks,
                    })) => Update::TerminalScreen {
                        terminal_id,
                        columns: cols,
                        lines: rows,
                        scrollback: usize::try_from(scrollback).unwrap_or(usize::MAX),
                        text,
                        blocks,
                    },
                    Ok(Incoming::Message(ServerMessage::TerminalCounts { counts })) => {
                        Update::TerminalCounts(counts)
                    }
                    Ok(Incoming::Message(ServerMessage::TerminalOutput {
                        terminal_id,
                        text,
                        blocks,
                        bell,
                    })) => Update::TerminalOutput { terminal_id, text, blocks, bell },
                    Ok(Incoming::Message(ServerMessage::Scripts {
                        thread_id,
                        scripts,
                        problem,
                    })) => Update::Scripts { thread_id, scripts, problem },
                    // The daemon is about to close the connection.
                    Ok(Incoming::Message(ServerMessage::Error { message })) => break Stop::Lost(message),
                    // Nothing else is sent once connected.
                    Ok(Incoming::Message(other)) => {
                        tracing::debug!(?other, "ignored an unexpected message");
                        continue;
                    }
                    Err(err) => break Stop::Lost(err.to_string()),
                };
                if updates.send(update).is_err() {
                    break Stop::Shutdown;
                }
            }
            command = commands.recv() => {
                let Some(submission) = command else {
                    break Stop::Shutdown;
                };
                let origin = submission.origin();
                let sent = match submission {
                    Submission::Follow(thread_id) => {
                        following.thread = thread_id;
                        client.watch_transcript(thread_id).await
                    }
                    Submission::FollowSubagent(subagent) => {
                        // Stopping names the thread followed until now.
                        let stopped = following.subagent.as_ref().map(|(thread, _)| *thread);
                        following.subagent.clone_from(&subagent);
                        match subagent {
                            Some((thread_id, task_id)) => {
                                client.watch_subagent(thread_id, Some(task_id)).await
                            }
                            None => match stopped {
                                Some(thread_id) => client.watch_subagent(thread_id, None).await,
                                None => Ok(()),
                            },
                        }
                    }
                    Submission::FollowTerminals(thread_id) => {
                        following.terminals = thread_id;
                        client.watch_terminals(thread_id).await
                    }
                    Submission::Terminal(request) => terminal(&mut client, request).await,
                    Submission::ReadTranscript { thread_id, before } => {
                        client.read_transcript(thread_id, before).await
                    }
                    Submission::DraftCommitMessage(thread_id) => {
                        client
                            .draft_commit_message(thread_id, Origin::Draft(thread_id))
                            .await
                    }
                    Submission::Command(id, command) => {
                        client.send_command(command, Origin::Command(id)).await
                    }
                    Submission::Setting(id, write) => {
                        let origin = Origin::Setting(id);
                        match write.value {
                            Some(value) => {
                                client
                                    .send_setting(&write.key, value, write.expected_version, origin)
                                    .await
                            }
                            None => {
                                client
                                    .reset_setting(&write.key, write.expected_version, origin)
                                    .await
                            }
                        }
                    }
                    Submission::CheckProviders => client.check_providers().await,
                    Submission::StageFiles {
                        thread_id,
                        paths,
                        staged,
                    } => client.stage_files(thread_id, paths, staged).await,
                    Submission::ReadChanges {
                        request_id,
                        thread_id,
                        source,
                    } => client.read_changes(request_id, thread_id, source).await,
                    Submission::ReadChangeSources(thread_id) => {
                        client.read_change_sources(thread_id).await
                    }
                };
                if let Err(err) = sent {
                    // The frame may have gone out before the send failed:
                    // whether the daemon has it is not known.
                    let reason = err.to_string();
                    if let Some(origin) = origin {
                        let outcome = CommandOutcome::Unknown(reason.clone());
                        if updates.send(origin.outcome(outcome)).is_err() {
                            break Stop::Shutdown;
                        }
                    }
                    break Stop::Lost(reason);
                }
            }
        }
    };
    if let Stop::Lost(reason) = &stop {
        // Sent, but the reply went down with the connection.
        for origin in client.into_unanswered() {
            let outcome = CommandOutcome::Unknown(reason.clone());
            if updates.send(origin.outcome(outcome)).is_err() {
                return Stop::Shutdown;
            }
        }
    }
    stop
}

/// The size a terminal opens in: the view that shows it gives it its own at
/// once.
const FIRST_SIZE: (u16, u16) = (80, 24);

async fn terminal(
    client: &mut Client<Origin>,
    request: TerminalRequest,
) -> Result<(), oneiric_client::ClientError> {
    match request {
        TerminalRequest::Open {
            thread_id,
            what,
            beside,
        } => {
            let origin = Origin::Terminal(thread_id);
            client
                .open_terminal(thread_id, what, beside, FIRST_SIZE, origin)
                .await
        }
        TerminalRequest::Input { terminal_id, text } => {
            client.terminal_input(terminal_id, text).await
        }
        TerminalRequest::Resize {
            terminal_id,
            columns,
            lines,
        } => client.resize_terminal(terminal_id, (columns, lines)).await,
        TerminalRequest::Clear(terminal_id) => client.clear_terminal(terminal_id).await,
        TerminalRequest::Locate {
            thread_id,
            terminal_id,
            written,
        } => {
            let origin = Origin::Terminal(thread_id);
            client
                .locate_file(thread_id, terminal_id, written, origin)
                .await
        }
        TerminalRequest::Restart(terminal_id) => client.restart_terminal(terminal_id).await,
        TerminalRequest::Close {
            thread_id,
            terminal_ids,
            ask,
        } => {
            let origin = Origin::Terminal(thread_id);
            client.close_terminals(terminal_ids, ask, origin).await
        }
        TerminalRequest::ReadScripts(thread_id) => client.read_scripts(thread_id).await,
        TerminalRequest::EditScripts(thread_id) => {
            client
                .edit_scripts(thread_id, Origin::Terminal(thread_id))
                .await
        }
    }
}

/// Why `outcome` brought no reply, in words for the user.
fn problem(outcome: &CommandOutcome) -> String {
    match outcome {
        CommandOutcome::Rejected(reason)
        | CommandOutcome::Failed(reason)
        | CommandOutcome::NotSent(reason)
        | CommandOutcome::Unknown(reason) => reason.clone(),
        CommandOutcome::Accepted | CommandOutcome::Created(_) => "No message came back.".to_owned(),
    }
}

fn outcome(reply: Reply) -> CommandOutcome {
    match reply {
        Reply::Accepted => CommandOutcome::Accepted,
        Reply::Created(thread) => CommandOutcome::Created(thread),
        Reply::Rejected(reason) => CommandOutcome::Rejected(reason),
        Reply::Failed(reason) => CommandOutcome::Failed(reason),
        // Only a settings write gets this, and the settings as the file now
        // is arrived before it.
        Reply::Conflict => CommandOutcome::Rejected(SETTINGS_CHANGED.to_owned()),
        // Only a draft request gets this, and it is read as a draft
        // ([`Origin::reply`]) before it gets here.
        Reply::CommitMessageDraft { .. } => CommandOutcome::Accepted,
        // Nor these but a terminal request, which reads them the same way.
        Reply::TerminalOpened(_)
        | Reply::ScriptsFile(_)
        | Reply::FileLocated(_)
        | Reply::TerminalsClosed { .. } => CommandOutcome::Accepted,
    }
}

/// Wait for `future` while answering every command with
/// [`CommandOutcome::NotSent`]; the thread to follow is kept for the next
/// connection, and an earlier page asked for is not read. `None` if the UI
/// went away meanwhile.
async fn refusing_commands<T>(
    future: impl Future<Output = T>,
    commands: &mut UnboundedReceiver<Submission>,
    following: &mut Following,
    updates: &UnboundedSender<Update>,
) -> Option<T> {
    tokio::pin!(future);
    loop {
        tokio::select! {
            output = &mut future => return Some(output),
            command = commands.recv() => match command? {
                Submission::Follow(thread_id) => following.thread = thread_id,
                Submission::FollowSubagent(subagent) => following.subagent = subagent,
                Submission::FollowTerminals(thread_id) => following.terminals = thread_id,
                // An earlier page, a check of the providers and a git
                // status refresh are dropped: the next connection sends the
                // newest page and the git status as it follows the thread,
                // and the settings window offers Check again only while
                // connected.
                submission => {
                    if let Some(origin) = submission.origin() {
                        let outcome = CommandOutcome::NotSent(NOT_CONNECTED.to_owned());
                        updates.send(origin.outcome(outcome)).ok()?;
                    }
                }
            },
        }
    }
}
