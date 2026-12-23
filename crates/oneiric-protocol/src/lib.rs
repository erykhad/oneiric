//! Wire protocol between `oneiricd` and its clients (desktop, iOS, tests).
//!
//! Messages are JSON text frames tagged by `type`. The daemon sends what
//! clients show, as data (rows): every project and thread
//! ([`ServerMessage::Snapshot`]), then each one as it changes
//! ([`ServerMessage::ProjectUpserted`], [`ServerMessage::ThreadUpserted`])
//! or is deleted ([`ServerMessage::ProjectRemoved`],
//! [`ServerMessage::ThreadRemoved`]; a deleted project's threads are
//! removed before it, and an id is never used again).
//! Clients render rows; they never interpret the daemon's events.
//!
//! A project is a folder on the daemon's machine; a thread belongs to one
//! project or to none (`project_id: null`). Projects are in creation order
//! (ascending `project_id`): an upserted project keeps its place, and a new
//! one goes last. Threads are most recently changed first: a client moves
//! each upserted thread to the top. A client that starts from a snapshot or
//! resumes gets a thread's project before the thread. A client that asks
//! for live changes only (`resume_after: null`) gets no row from before it
//! connected, so a thread may name a project it has not seen.
//!
//! Every change carries the sequence number of the event that made it,
//! within an event log, and every log has an id. A client that reconnects
//! sends the log id and the last sequence it saw in [`ClientMessage::Hello`];
//! the daemon sends each project and thread that changed since, once, as it
//! is now, oldest change first, so a resumed client ends with the order a
//! fresh one gets. A snapshot comes instead when that would be no larger,
//! or when rows in that order would break the promises above (a project
//! new to the client that changed again after it was created could arrive
//! after its threads, or after newer projects).
//! A client that starts fresh gets a snapshot. If the resume point does
//! not belong to the daemon's log (another log, or a sequence the log no
//! longer reaches, e.g. after the state was wiped), the daemon answers
//! [`ServerMessage::Welcome`] with `reset: true` and sends a snapshot;
//! the client must discard what it had.
//!
//! A thread runs turns on its agent: [`WireCommand::SendMessage`] starts
//! one, [`WireCommand::StopTurn`] stops it, and the thread's row says what
//! it is doing
//! ([`WireThread::status`]) as it changes. When the agent asks whether it
//! may run a tool call, the row lists the request
//! ([`WireThread::approvals`]) and its status is `needs_approval` until a
//! client answers it with [`WireCommand::ResolveApproval`] (or the turn
//! ends, which cancels it).
//!
//! Every command gets exactly one reply on the connection that sent it:
//! [`ServerMessage::Accepted`], [`ServerMessage::Rejected`] or
//! [`ServerMessage::Failed`]. If the daemon cannot tell whether a command
//! was committed (its engine stopped), it closes the connection instead of
//! replying; the client learns the truth from the log when it resumes.
//!
//! A client that sends [`ClientMessage::WatchSettings`] gets the daemon's
//! settings ([`ServerMessage::Settings`]) at once and again whenever they
//! change, for as long as the connection lasts. It changes one with
//! [`ClientMessage::WriteSetting`], naming the settings version it saw; the
//! daemon edits its settings file, keeping everything else in it as it was,
//! and replies like it replies to a command, or with
//! [`ServerMessage::Conflict`] if the file is no longer at that version.
//! A client watching the settings gets the settings a write left before
//! its reply, so its next write can name their version.
//!
//! A client that sends [`ClientMessage::WatchTranscript`] for a thread
//! gets the newest page of its turns ([`ServerMessage::TranscriptPage`]),
//! then each change to its turns ([`ServerMessage::TranscriptChanged`])
//! and what its agent is writing ([`ServerMessage::TranscriptStreaming`]),
//! until it watches another thread or none. Earlier pages come with
//! [`ClientMessage::ReadTranscript`]. A page holds whole turns, oldest
//! first; a change no newer than the page (by `seq`) is already in it.
//! After the page come the thread's tasks ([`ServerMessage::Tasks`]: its
//! subagents, background commands and workflows), then each change to one
//! ([`ServerMessage::TaskChanged`]), and the git status of its working
//! folder ([`ServerMessage::GitStatus`]), again after each turn ends, when
//! its worktree becomes ready, when the client sends
//! [`ClientMessage::RefreshGitStatus`], after
//! [`ClientMessage::StageFiles`], and when a background fetch or a setting
//! changed what it says. A client that sends
//! [`ClientMessage::WatchSubagent`] gets that task's subagent's
//! conversation ([`ServerMessage::SubagentTranscript`]), then each change
//! to it ([`ServerMessage::SubagentChanged`]), until it watches another or
//! none.
//!
//! A client that sends [`ClientMessage::WatchUsage`] gets each provider's
//! plan usage ([`ServerMessage::Usage`]) at once, if the daemon has read it
//! yet, and again whenever it changes, for as long as the connection
//! lasts. The daemon reads it only while some client watches it.
//!
//! A client that sends [`ClientMessage::WatchProviders`] gets the providers
//! the daemon has, each with its setup ([`ServerMessage::Providers`]: its
//! program, version and sign-in, as the daemon checked them), at once and
//! again whenever any of it changes. The daemon checks when first asked, when a provider's settings
//! change, and when a client sends [`ClientMessage::CheckProviders`].
//!
//! A client that sends [`ClientMessage::WatchGithub`] gets GitHub as the
//! daemon sees it through the user's `gh` ([`ServerMessage::Github`]:
//! whether `gh` is installed and signed in, and every thread's pull
//! request; the user's `git` too, checked with `gh`) at once and again
//! whenever it changes. The daemon reads it in one query for every
//! thread, every minute while some client watches, and at once when one
//! sends [`ClientMessage::RefreshPullRequests`] or
//! [`ClientMessage::CheckProviders`].
//!
//! A client that sends [`ClientMessage::WatchPullRequests`] for a thread
//! gets that thread's pull requests, those opened from the branches it
//! works on ([`ServerMessage::PullRequests`]), and, for the number it
//! names, that pull request in full ([`ServerMessage::PullRequest`]):
//! read for it alone through the user's `gh`, at once, every minute while
//! it follows them, and at once on [`ClientMessage::RefreshPullRequests`]
//! and after it comments on one, edits, reviews, merges or closes it
//! ([`ClientMessage::ActOnPullRequest`]). Asked for that pull request's
//! changes, it also gets its diffs
//! ([`ServerMessage::PullRequestChanges`]).
//!
//! A client that sends [`ClientMessage::WatchOpenItems`] for a project
//! gets the newest open pull requests and issues of its repository on
//! GitHub ([`ServerMessage::OpenItems`]), and the next page of either each
//! time it sends [`ClientMessage::ReadMoreOpenItems`]: read for it alone,
//! at once, every minute while it follows them, and at once on
//! [`ClientMessage::RefreshPullRequests`] and after it acts on a pull
//! request.
//!
//! A client starting a thread in its own worktree can ask what it may
//! start from with [`ClientMessage::FindStartPoints`]: the project's
//! branches, or its open pull requests or issues on GitHub, searched as
//! the user types ([`ServerMessage::StartPoints`]).
//!
//! A client that sends [`ClientMessage::WatchUpdates`] gets the daemon's
//! version and how it stands with a newer one ([`ServerMessage::Update`]) at
//! once and again whenever that changes. It can ask for a check
//! ([`ClientMessage::CheckForUpdates`]) and, once a version is ready, for
//! it to be installed ([`ClientMessage::InstallUpdate`]), which replaces the
//! daemon: the client reconnects at the same address ([`updates`]).
//!
//! A client that sends [`ClientMessage::WatchTerminals`] gets a thread's
//! terminals and what they show, then what they write ([`terminal`]).
//!
//! Changes are additive within a [`PROTOCOL_VERSION`]; anything else bumps it.
//! Version 1 is unreleased and may still change incompatibly.
//! The JSON Schema from [`json_schema`] is the contract for non-Rust clients
//! and is snapshot-tested, so any change shows up in review.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub mod composer;
pub mod git;
pub mod github;
pub mod open_items;
pub mod providers;
pub mod pull_requests;
pub mod settings;
pub mod start;
pub mod terminal;
pub mod transcript;
pub mod updates;
pub mod usage;

pub const PROTOCOL_VERSION: u32 = 1;

/// Messages a client sends to the daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    /// Must be the first message on a connection.
    Hello {
        protocol_version: u32,
        client_name: String,
        /// `None`: live changes only, so rows may name projects the client
        /// has not seen. `Some(0)`: a snapshot, then live changes.
        /// `Some(n)`: what changed after `n` in the log named by `log_id`,
        /// then live changes.
        resume_after: Option<u64>,
        /// The log `resume_after` refers to, from an earlier `welcome`.
        log_id: Option<String>,
    },
    Command {
        request_id: u64,
        command: WireCommand,
    },
    /// Send the settings now and whenever they change. Sending it again
    /// sends them again.
    WatchSettings,
    /// Send each provider's plan usage now (if it has been read) and
    /// whenever it changes. Sending it again sends it again.
    WatchUsage,
    /// Send the providers the daemon has, each with its setup, now (a
    /// check starts if none has run) and whenever any of it changes.
    /// Sending it again sends them again.
    WatchProviders,
    /// Check every provider's setup again: find its program, read its
    /// version and ask it about its sign-in; `gh` and `git` too, as
    /// `refresh_pull_requests` does. Watching clients get the result as it
    /// changes (first with `checking: true`). Nothing else replies.
    CheckProviders,
    /// Send GitHub as the daemon sees it through the user's `gh` (whether
    /// it is installed and signed in, and every thread's pull request; the
    /// user's `git` too) now and whenever it changes (`github`). The
    /// daemon reads the pull requests, in one query for every thread, only
    /// while some client watches: when the first does, then every minute.
    /// Sending it again sends it again.
    WatchGithub,
    /// Check `gh` and `git` and read every thread's pull request again
    /// now, for a client's refresh. Watching clients get the result as it
    /// changes (first with `checking: true`). The pull requests this
    /// client follows (`watch_pull_requests`) are read again too. Nothing
    /// else replies.
    RefreshPullRequests,
    /// Follow thread `thread_id`'s Pull requests panel: the pull requests
    /// opened from the branches it works on (`pull_requests`), and, with
    /// `number`, that pull request in full (`pull_request`). Read
    /// through the user's `gh` at once, then every minute while followed,
    /// and at once on `refresh_pull_requests`. One thread at a time:
    /// another replaces it, and a new `number` (or none) with the same
    /// thread changes only the pull request followed; `null` stops. With
    /// `changes`, that pull request's diffs come too
    /// (`pull_request_changes`): at once, when its commits change, and on
    /// `refresh_pull_requests`. `number` is one of the repository the
    /// thread's branches are pushed to or, with `of_origin`, of the one
    /// its project's `origin` points at, whose open pull requests
    /// `open_items` lists: they differ when it works on a fork.
    WatchPullRequests {
        thread_id: Option<ThreadId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        number: Option<u64>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        of_origin: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        changes: bool,
    },
    /// Follow the open pull requests and issues of project `project_id`'s
    /// repository on GitHub (`open_items`): the newest few of each, read
    /// through the user's `gh` at once, then every minute while followed,
    /// and at once on `refresh_pull_requests`. One project at a time:
    /// another replaces it, and `null` stops. One this connection followed
    /// before goes on with what was read of it, at most a hundred of each.
    WatchOpenItems { project_id: Option<ProjectId> },
    /// Read the next page of `kind` of the open items this client follows,
    /// which must be `project_id`'s (else nothing happens). They come as
    /// `open_items`, first with `loading: true`; nothing else replies.
    ReadMoreOpenItems {
        project_id: ProjectId,
        kind: open_items::WireOpenItemKind,
    },
    /// Read what detail `field` of pull request `number` of `repository`,
    /// thread `thread_id`'s, can be set to. The reply is
    /// `pull_request_options`, or `rejected` or `failed` as
    /// `act_on_pull_request`'s.
    ReadPullRequestOptions {
        request_id: u64,
        thread_id: ThreadId,
        repository: pull_requests::WireGithubRepository,
        number: u64,
        field: pull_requests::WireDetailField,
    },
    /// Do `action` to pull request `number` of `repository`, the one
    /// thread `thread_id`'s branches are pushed to or its `origin` points
    /// at, through the user's own `gh`.
    /// Done on GitHub at once and not logged (ADR 0023). The reply is
    /// `accepted` once GitHub has done it, `rejected` (a blank comment, a
    /// thread whose branches are not on GitHub, or by now go to another
    /// repository) or `failed` (GitHub
    /// refused, or `gh` could not ask it, in its own words); the pull
    /// requests are read again either way. It goes on if the client goes
    /// away: one that lost its connection reads the pull request to see
    /// what became of it.
    ActOnPullRequest {
        request_id: u64,
        thread_id: ThreadId,
        repository: pull_requests::WireGithubRepository,
        number: u64,
        action: pull_requests::WirePullRequestAction,
    },
    /// Follow thread `thread_id`'s transcript: its newest page now, then
    /// each change and what its agent is writing. One thread at a time:
    /// another stops the last; `null` stops following.
    WatchTranscript { thread_id: Option<ThreadId> },
    /// Read the git status of the thread the client follows again, and
    /// send it (`git_status`), as after a turn. Nothing else replies;
    /// with no thread followed it does nothing.
    RefreshGitStatus,
    /// Stage (`staged: true`) or unstage the files `paths` of thread
    /// `thread_id`'s working folder (paths as the status names them), as
    /// Zed's git panel's checkboxes do, then send the followed thread's
    /// status (`git_status`). Refused, with the status sent all the same, for a
    /// thread whose folder git may not change now: in no repository,
    /// archived, or while a turn or a git action runs (ADR 0017).
    StageFiles {
        thread_id: ThreadId,
        paths: Vec<String>,
        staged: bool,
    },
    /// Send the page of thread `thread_id`'s turns that ends before
    /// `before` (a page's `earlier`).
    ReadTranscript { thread_id: ThreadId, before: u64 },
    /// Follow task `task_id` of thread `thread_id`: its subagent's
    /// conversation now, then each change to it. One at a time: another
    /// stops the last; `null` stops following.
    WatchSubagent {
        thread_id: ThreadId,
        task_id: Option<String>,
    },
    /// Set one setting in the daemon's settings file. The reply is
    /// `accepted`, `conflict` (the file changed since `expected_version`),
    /// `rejected` (no such setting or project, a setting no project can
    /// override, a value it cannot take, or a file that must be fixed by
    /// hand) or `failed` (the file could not be written).
    WriteSetting {
        request_id: u64,
        /// The project to override it for (ADR 0028), which only some
        /// settings allow; left out, it is the user's own setting.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project_id: Option<ProjectId>,
        /// The setting, as a dotted path (`log.level`).
        key: String,
        value: serde_json::Value,
        /// The `version` of the settings the client saw, so a change made
        /// since (by hand, or by another client) is never overwritten.
        expected_version: String,
    },
    /// Remove one setting from the daemon's settings file, so it has its
    /// default (nothing to do if the file does not set it). Replied to as
    /// `write_setting` is.
    ResetSetting {
        request_id: u64,
        /// The project whose override to remove, so it follows the user's
        /// setting again; left out, it is the user's own setting.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project_id: Option<ProjectId>,
        /// The setting, as a dotted path (`log.level`).
        key: String,
        /// The `version` of the settings the client saw, as for
        /// `write_setting`.
        expected_version: String,
    },
    /// Draft a commit message for everything thread `thread_id` has
    /// changed in its working folder (its worktree once ready, else its
    /// project's folder), with a small model through the user's own
    /// `claude`. Nothing is committed and nothing changes. The reply is
    /// `commit_message_draft`, `rejected` (no such thread, a thread in no
    /// project, or nothing to commit) or `failed` (git or `claude` could
    /// not make one: not installed, not signed in, timed out, …, in
    /// `reason`). It may take tens of seconds; other messages keep
    /// arriving meanwhile.
    DraftCommitMessage {
        request_id: u64,
        thread_id: ThreadId,
    },
    /// Read thread `thread_id`'s changes from `source` (ADR 0018): a
    /// branch against its base, a commit, or a turn. The reply is
    /// `changes`, naming the same request, thread and source; other
    /// messages keep arriving meanwhile, and replies to several reads may
    /// come in any order. `uncommitted` is the git status's, which this
    /// does not read.
    ReadChanges {
        request_id: u64,
        thread_id: ThreadId,
        source: git::WireChangesSource,
    },
    /// Read what the Changes tab's mode menu offers for thread
    /// `thread_id`: its repository's branches, the checked-out branch's
    /// commits, and its turns with snapshots. The reply is
    /// `change_sources`.
    ReadChangeSources { thread_id: ThreadId },
    /// Follow thread `thread_id`'s terminals: the list and what each shows
    /// now, then what changes. Terminals kept from before the daemon
    /// restarted open again now. One thread at a time: another stops the
    /// last; `null` stops following. The terminals run on either way.
    WatchTerminals { thread_id: Option<ThreadId> },
    /// Open a terminal of `cols` by `rows` cells in thread `thread_id`'s
    /// working folder, in a tab of its own or `beside` another. The reply
    /// is `terminal_opened`, `rejected` (no such thread, its folder is not
    /// there, no such script) or `failed` (the shell could not start).
    OpenTerminal {
        request_id: u64,
        thread_id: ThreadId,
        what: terminal::WireOpenTerminal,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        beside: Option<terminal::TerminalId>,
        cols: u16,
        rows: u16,
    },
    /// Type `text` into a terminal, as its keys and a paste send it. One
    /// that has ended takes nothing. Nothing replies.
    TerminalInput {
        terminal_id: terminal::TerminalId,
        text: String,
    },
    /// A terminal is shown in `cols` by `rows` cells now. Nothing replies;
    /// what the client already drew, its own emulator wraps again.
    ResizeTerminal {
        terminal_id: terminal::TerminalId,
        cols: u16,
        rows: u16,
    },
    /// Forget a terminal's scrollback, and have its shell clear the screen
    /// if it waits for a command. Nothing replies but its output.
    ClearTerminal { terminal_id: terminal::TerminalId },
    /// Find the file or folder `written` names, as terminal `terminal_id`
    /// printed it (or, without one, a command run in the thread's folder).
    /// The reply is `file_located`, or `rejected` (no such thread, or it is
    /// archived).
    LocateFile {
        request_id: u64,
        thread_id: ThreadId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        terminal_id: Option<terminal::TerminalId>,
        written: String,
    },
    /// Run what an ended terminal ran again, in its place. Nothing
    /// replies but its new screen, which says so if it did not start.
    RestartTerminal { terminal_id: terminal::TerminalId },
    /// End terminals and what runs in them, and forget them; with `ask`,
    /// only if nothing runs in any. The reply is `terminals_closed`, and
    /// the list follows if they were.
    CloseTerminals {
        request_id: u64,
        terminal_ids: Vec<terminal::TerminalId>,
        /// Left out while false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        ask: bool,
    },
    /// Send the daemon's version and how it stands with a newer one now and
    /// whenever that changes (`update`). Sending it again sends it again.
    WatchUpdates,
    /// Check for a newer version now, and download it if there is one,
    /// whatever `updates.auto` says. Watching clients get the result as it
    /// changes. Nothing else replies; it does nothing while a check runs,
    /// while one is being installed, or where updates are unavailable.
    CheckForUpdates,
    /// Switch to the version that is ready. With `ask`, only if no thread is
    /// working (a turn, a background task or a terminal runs), since that
    /// is interrupted; else the reply is `update_would_interrupt`. It is
    /// `accepted` once the updater has taken over (or already had): the
    /// daemon then exits. `rejected` if no version is ready, `failed` if
    /// the updater did not take over; the daemon then runs on.
    InstallUpdate {
        request_id: u64,
        /// Left out while false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        ask: bool,
    },
    /// Read the scripts thread `thread_id` can run. The reply is
    /// `scripts`.
    ReadScripts { thread_id: ThreadId },
    /// Make sure the file the thread's scripts are in is there (with
    /// `oneiric.json`'s layout, and no script, if it was not), so the user
    /// can edit it. The reply is `scripts_file`, `rejected` or `failed`.
    EditScripts {
        request_id: u64,
        thread_id: ThreadId,
    },
    /// List what a thread in project `project_id` can start its worktree
    /// from (ADR 0022): its branches, or its open pull requests or issues
    /// on GitHub (through the user's `gh`), whose names or titles match
    /// `query` (all, when empty), at most 20. The reply is
    /// `start_points` (with `no_repository` when the project's folder has
    /// none), `rejected` (no such project) or `failed` (git or `gh` could
    /// not list them: not on GitHub, not signed in, …, in `reason`). Each reply answers its own request; a
    /// client typing a search keeps only the latest's.
    FindStartPoints {
        request_id: u64,
        project_id: ProjectId,
        kind: start::WireStartKind,
        #[serde(default)]
        query: String,
    },
    /// Find files and folders in `place`'s folder to attach or mention
    /// (ADR 0025): those git keeps, or all but hidden ones where there is
    /// no repository, whose path matches `query` (each of its words, in
    /// any case), best first, at most 50. The reply is `files`, `rejected`
    /// (no such thread or project) or `failed`.
    FindFiles {
        request_id: u64,
        place: composer::WirePlace,
        #[serde(default)]
        query: String,
    },
    /// List the commands and skills a message in `place` can start with,
    /// as its agent offers them there. It may take seconds: the agent is
    /// asked, unless it was a moment ago. The reply is `slash_commands`,
    /// `rejected` (no such thread or project) or `failed` (the agent could
    /// not say).
    ListSlashCommands {
        request_id: u64,
        place: composer::WirePlace,
    },
    /// Keep an image the user pasted, so it can be attached: `data` is its
    /// bytes in base64, at most 10 MB of them, of `media_type`
    /// (`image/png`, `image/jpeg`, `image/gif` or `image/webp`). The reply
    /// is `image_saved`, `rejected` (not such an image, or too large) or
    /// `failed`.
    SaveImage {
        request_id: u64,
        media_type: String,
        data: String,
    },
}

/// Messages the daemon sends to a client.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    Welcome {
        protocol_version: u32,
        /// Identity of the daemon's event log.
        log_id: String,
        latest_seq: u64,
        /// The client's resume point did not belong to this log. Discard all
        /// state; a snapshot follows.
        reset: bool,
        /// Where the daemon runs, so a client can say which daemon it is
        /// connected to.
        machine: WireMachine,
    },
    /// The command was committed (or the setting written, or the pull
    /// request acted on). A
    /// `create_thread` names the thread it created, so the client that
    /// asked can open it.
    Accepted {
        request_id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        created_thread: Option<ThreadId>,
    },
    /// The command broke a rule (an empty title, an unknown thread, a
    /// folder that is already a project) and nothing was committed, or the
    /// setting was refused and the file left as it was. `reason` is the
    /// rule's own message.
    Rejected { request_id: u64, reason: String },
    /// The daemon could not commit the command (its state refused the
    /// write) or write the settings file; nothing changed, and sending it
    /// again may work.
    Failed { request_id: u64, reason: String },
    /// A setting was not written: the settings file is no longer at the
    /// write's `expected_version` (someone edited it, or another write came
    /// first). A client watching the settings gets them as they now are;
    /// it may send the write again against that version.
    Conflict { request_id: u64 },
    /// Every project, in creation order, and every thread, most recently
    /// changed first, as of the event at `seq`: it replaces whatever the
    /// client shows.
    Snapshot {
        seq: u64,
        projects: Vec<WireProject>,
        threads: Vec<WireThread>,
    },
    /// One project as it is after the event at `seq`, its latest change. A
    /// known project keeps its place; a new one goes last.
    ProjectUpserted { seq: u64, project: WireProject },
    /// One thread as it is after the event at `seq`, its latest change: its
    /// row, new or not, moves to the top of the threads.
    // Boxed to keep every message small.
    ThreadUpserted { seq: u64, thread: Box<WireThread> },
    /// The project was deleted by the event at `seq`: drop its row. Its
    /// threads came as `thread_removed` before it. A client that never saw
    /// the project may get this too.
    ProjectRemoved { seq: u64, project_id: ProjectId },
    /// The thread was deleted by the event at `seq`: drop its row (a
    /// client that never saw it may get this too).
    ThreadRemoved { seq: u64, thread_id: ThreadId },
    /// The daemon's settings as they now are, how each stands, and what in
    /// its settings file could not be used (each such setting has its
    /// default, or, when the whole file could not be used, every setting is
    /// as it last was).
    Settings {
        // Boxed: far larger than most messages.
        settings: Box<settings::Settings>,
        /// Which contents of the settings file these are; a write names it
        /// as its `expected_version`. Empty when there is no file.
        version: String,
        /// Every setting's status: whether the file sets it, what could not
        /// be used for it, and what outranks it.
        status: Vec<settings::SettingStatus>,
        /// What concerns the whole file rather than one setting (it does
        /// not parse, cannot be read, or is not watched), for people.
        problems: Vec<String>,
        /// Each project's settings, the user's with what the file overrides
        /// for it (ADR 0028). Sent again when a project is added or
        /// removed.
        projects: Vec<settings::ProjectSettings>,
    },
    /// One provider's plan usage as it now is, to a client watching it:
    /// it replaces what the client knew of that provider's usage.
    Usage(usage::WireUsage),
    /// The providers the daemon has, in the order to show them, each with
    /// its setup as it now is, to a client watching them: the whole list,
    /// which replaces what the client knew of the providers.
    Providers {
        providers: Vec<providers::WireProviderStatus>,
    },
    /// The daemon's version and how it now stands with a newer one, to a
    /// client watching it. Observed, not logged, so it carries no `seq`.
    Update(updates::WireUpdate),
    /// The reply to an `install_update` that asked: `threads` threads are
    /// working, so nothing was done.
    UpdateWouldInterrupt { request_id: u64, threads: u64 },
    /// GitHub as the daemon last read it through the user's `gh`, to a
    /// client watching it: it replaces what the client knew. Observed, not
    /// logged, so it carries no `seq`.
    Github(github::WireGithub),
    /// The pull requests of the thread a client follows with
    /// `watch_pull_requests`, as just read: they replace what it had.
    /// Observed, not logged, so it carries no `seq`.
    PullRequests {
        thread_id: ThreadId,
        list: pull_requests::WirePullRequestList,
    },
    /// The pull request a client follows with `watch_pull_requests`, as
    /// just read: it replaces what it had.
    PullRequest {
        thread_id: ThreadId,
        number: u64,
        // Boxed: far larger than most messages.
        view: Box<pull_requests::WirePullRequestView>,
    },
    /// What the pull request a client follows with `watch_pull_requests`
    /// and `changes` changes, as just read: it replaces what it had.
    PullRequestChanges {
        thread_id: ThreadId,
        number: u64,
        changes: Box<pull_requests::WirePullRequestChanges>,
    },
    /// The open items of the project a client follows with
    /// `watch_open_items`, as far as they were read: they replace what it
    /// had. Observed, not logged, so it carries no `seq`.
    OpenItems {
        project_id: ProjectId,
        items: open_items::WireOpenItems,
    },
    /// The reply to `read_pull_request_options`.
    PullRequestOptions {
        request_id: u64,
        options: pull_requests::WireDetailOptions,
    },
    /// Some of a thread's turns, oldest first, as of the event at `seq`:
    /// the newest (`before` left out), or those before `before`. `earlier`
    /// is where the page before this one ends, left out when this one
    /// starts with the thread's first turn.
    TranscriptPage {
        thread_id: ThreadId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<u64>,
        seq: u64,
        turns: Vec<transcript::WireTurn>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        earlier: Option<u64>,
    },
    /// The event at `seq` changed a turn of the thread a client follows.
    TranscriptChanged {
        thread_id: ThreadId,
        seq: u64,
        // Boxed: an entry is far larger than any other message.
        #[serde(flatten)]
        change: Box<transcript::TranscriptChange>,
    },
    /// What the agent of the thread a client follows is writing for turn
    /// `turn`, as far as it has got; left out once nothing streams.
    TranscriptStreaming {
        thread_id: ThreadId,
        turn: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        streaming: Option<transcript::WireStreaming>,
    },
    /// The tasks of the thread a client follows (its subagents,
    /// background commands and workflows), in the order they started, as of the event
    /// at `seq`: they replace the ones the client knew.
    Tasks {
        thread_id: ThreadId,
        seq: u64,
        tasks: Vec<transcript::WireTask>,
    },
    /// The event at `seq` changed (or started) a task of the thread a
    /// client follows: it replaces the task with its `task_id`, or goes
    /// last.
    TaskChanged {
        thread_id: ThreadId,
        seq: u64,
        // Boxed, as `transcript_changed`'s entry.
        task: Box<transcript::WireTask>,
    },
    /// The subagent a client follows, as of the event at `seq`: what it
    /// was asked (`prompt`, if known) and its conversation so far. A task
    /// the thread does not have, a command or a workflow has no entries.
    SubagentTranscript {
        thread_id: ThreadId,
        task_id: String,
        seq: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prompt: Option<String>,
        entries: Vec<transcript::WireEntry>,
    },
    /// The event at `seq` added or changed an entry of the subagent a
    /// client follows.
    SubagentChanged {
        thread_id: ThreadId,
        task_id: String,
        seq: u64,
        // Boxed, as `transcript_changed`'s.
        entry: Box<transcript::WireEntryAt>,
    },
    /// The git status of the thread a client follows, as the daemon just
    /// read it from the thread's working folder: it replaces the one the
    /// client had for that thread. It is observed, not logged, so it
    /// carries no `seq`.
    GitStatus {
        thread_id: ThreadId,
        status: git::WireGitStatus,
    },
    /// The changes a `read_changes` asked for.
    Changes {
        request_id: u64,
        thread_id: ThreadId,
        source: git::WireChangesSource,
        changes: git::WireSourceChanges,
    },
    /// What a `read_change_sources` asked for.
    ChangeSources {
        thread_id: ThreadId,
        sources: git::WireChangeSources,
    },
    /// A commit message drafted for a `draft_commit_message`: its first
    /// line, and what follows the blank line after it (empty if nothing
    /// does), as plain text for the user to edit.
    CommitMessageDraft {
        request_id: u64,
        subject: String,
        body: String,
    },
    /// What a `find_start_points` found, best match first. `base` is
    /// where a new branch starts by default: `origin`'s default branch
    /// (`origin/main`), when the project knows it without asking `origin`,
    /// or with no `origin` the branch or commit checked out. `no_repository` (left
    /// out when false): the project's folder is in no git repository, or
    /// git is not installed, so it has nothing to start from and no
    /// worktree can be made of it.
    StartPoints {
        request_id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base: Option<String>,
        points: Vec<start::WireStartPoint>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        no_repository: bool,
    },
    /// What a `find_files` found.
    Files {
        request_id: u64,
        files: Vec<composer::WireFoundFile>,
    },
    /// What a `list_slash_commands` asked for: the project's own first,
    /// then the user's, then the agent's.
    SlashCommands {
        request_id: u64,
        commands: Vec<composer::WireSlashCommand>,
    },
    /// Where a `save_image`'s image is, to attach it (`image`).
    ImageSaved { request_id: u64, path: String },
    /// The terminals of the thread a client follows, in the order they
    /// are shown, whenever that list or anything in it changes: it replaces
    /// the last one.
    Terminals {
        thread_id: ThreadId,
        terminals: Vec<terminal::WireTerminal>,
    },
    /// What a terminal shows, scrollback included, as text to draw on an
    /// empty emulator of `cols` by `rows` cells, with every command it
    /// remembers: it replaces what the client drew for it. It keeps
    /// `scrollback` lines that scrolled away, and so should the emulator.
    TerminalScreen {
        terminal_id: terminal::TerminalId,
        cols: u16,
        rows: u16,
        scrollback: u32,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        blocks: Vec<terminal::WireBlock>,
    },
    /// What a terminal wrote since, to draw on, and the commands that
    /// changed with it, as they now are.
    TerminalOutput {
        terminal_id: terminal::TerminalId,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        blocks: Vec<terminal::WireBlock>,
        /// Its program rang the bell. Left out while false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        bell: bool,
    },
    /// The file a `locate_file` asked for; left out if there is none.
    FileLocated {
        request_id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file: Option<terminal::WireLocatedFile>,
    },
    /// What a `close_terminals` for `terminal_ids` did: they are closed, or,
    /// if `running` names any, none is, for those run something.
    TerminalsClosed {
        request_id: u64,
        terminal_ids: Vec<terminal::TerminalId>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        running: Vec<terminal::TerminalId>,
    },
    /// The terminal an `open_terminal` opened (or, for a script, ran in
    /// again).
    TerminalOpened {
        request_id: u64,
        terminal_id: terminal::TerminalId,
    },
    /// The scripts a `read_scripts` asked for, in the file's order.
    /// `problem` says why its file could not be used, if it could not.
    Scripts {
        thread_id: ThreadId,
        scripts: Vec<terminal::WireScript>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        problem: Option<String>,
    },
    /// The file an `edit_scripts` made sure of: an absolute path on the
    /// daemon's machine.
    ScriptsFile { request_id: u64, path: String },
    /// The connection is about to close; the client should reconnect and resume.
    Error { message: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WireCommand {
    /// Add the folder at `root`, an absolute path on the daemon's machine,
    /// as a project. Without a `name` it is named after the folder. A
    /// folder can be only one project.
    CreateProject {
        root: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    RenameProject {
        project_id: ProjectId,
        name: String,
    },
    /// Start a thread in the project `project_id`, or in none when absent.
    /// With an `issue` of the project's GitHub repository (read through
    /// `gh`), the issue goes before the first message the user sends (the
    /// row's `seed` until then); one sent before it is read waits in the
    /// queue. An `issue` with no project is rejected.
    CreateThread {
        title: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project_id: Option<ProjectId>,
        /// The model its agent runs, as `set_thread_model`'s.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        issue: Option<start::WireIssueRef>,
        #[serde(flatten)]
        setup: composer::WireThreadSetup,
    },
    /// Start a thread in the project `project_id` that works in a git
    /// worktree of its own, outside the project's folder, starting from
    /// `start` (left out: the folder's current commit, on a new branch).
    /// The thread's row shows the worktree being made, then ready or
    /// failed; messages sent before it is ready wait in the queue.
    CreateThreadInWorktree {
        title: String,
        project_id: ProjectId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start: Option<start::WireStartFrom>,
        /// The model its agent runs, as `set_thread_model`'s.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(flatten)]
        setup: composer::WireThreadSetup,
    },
    /// Retry the step of setting up the thread's worktree that failed
    /// (its `setup.can_retry`): making it, copying files into it, or its
    /// setup script, as the settings give it now. Accepted with no change
    /// when nothing failed.
    RetryWorktreeSetup {
        thread_id: ThreadId,
    },
    /// Go on without the thread's failed setup script (its
    /// `setup.can_skip`): the warning clears and the first queued message
    /// is sent. Accepted with no change when no script failed.
    SkipWorktreeSetup {
        thread_id: ThreadId,
    },
    /// Start a thread whose agent is a program in a terminal (`claude`,
    /// `codex`), run in the user's shell in the thread's folder, or the
    /// shell alone when `command` is empty. It takes no messages; the user
    /// types into its terminal. With `worktree`, and in a project, it works
    /// in a git worktree of its own, starting from `start`, as
    /// `create_thread_in_worktree`'s does.
    CreateTerminalThread {
        title: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project_id: Option<ProjectId>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        worktree: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start: Option<start::WireStartFrom>,
        command: String,
    },
    RenameThread {
        thread_id: ThreadId,
        title: String,
    },
    /// Run `action` with git in the thread's working folder (ADR 0017):
    /// committing what is staged (every tracked change when nothing is)
    /// with `message`, or one a small model drafts when it is left out,
    /// after moving the changes to a new branch of the thread's own when
    /// `new_branch` (offered when committing on the default branch in the
    /// project's own folder); pushing; pulling; fetching; or undoing the
    /// last commit.
    /// Refused while a turn or another git action runs, or for a thread in
    /// no project. The row's `git` shows it running; each step and the
    /// outcome also show in the transcript's last turn.
    RunGitAction {
        thread_id: ThreadId,
        action: git::WireGitAction,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        new_branch: bool,
    },
    /// Hide a project, and its threads with it, until it is unarchived. It
    /// takes no new threads meanwhile. Archiving what is archived (or
    /// unarchiving what is not) is accepted and changes nothing. Its
    /// threads' queues are cleared and their running turns go on, as for
    /// `archive_thread`.
    ArchiveProject {
        project_id: ProjectId,
    },
    UnarchiveProject {
        project_id: ProjectId,
    },
    /// Hide a thread until it is unarchived, at once; repeating it changes
    /// nothing. Its queue is cleared. A running turn goes on (its row
    /// still says `running`, and it takes no messages) and the thread is
    /// fully archived when the turn ends, unless the turn waits for an
    /// approval, or asks for one later: nobody can answer it, so the
    /// approval is cancelled and the turn stopped.
    ArchiveThread {
        thread_id: ThreadId,
    },
    UnarchiveThread {
        thread_id: ThreadId,
    },
    /// Delete a project and every thread in it, archived ones too; its
    /// folder is never touched. `thread_ids` are the project's threads the
    /// user was shown when they confirmed it: if the project has one that
    /// is not among them, the delete is rejected and nothing changes.
    /// Deleting what is deleted is accepted and changes nothing.
    DeleteProject {
        project_id: ProjectId,
        thread_ids: Vec<ThreadId>,
    },
    /// Delete a thread; deleting it again is accepted and changes nothing.
    /// Its agent, if running, is stopped.
    DeleteThread {
        thread_id: ThreadId,
    },
    /// Send `text` to the thread's agent, starting a turn: its row's
    /// `status` goes to `running` and back to `idle` when the turn ends.
    /// While a turn runs it is queued instead (the row's `queue`), and
    /// sent when the turn completes. Sent as typed; one with nothing but
    /// whitespace and nothing attached is rejected. Either way a paused
    /// queue resumes.
    SendMessage {
        thread_id: ThreadId,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<composer::WireAttachment>,
    },
    /// Answer the approval `request_id` the thread's row lists: the agent
    /// runs the tool call (`allow`, this once) or is told the user declined
    /// it (`deny`); its questions get their answers (`answer`); its plan
    /// is accepted (`approve_plan`) or sent back (`keep_planning`).
    /// Rejected if the thread does not list that request (it was answered,
    /// or its turn ended), or if the answer does not fit its kind.
    ResolveApproval {
        thread_id: ThreadId,
        request_id: String,
        decision: WireApprovalDecision,
    },
    /// Stop the thread's running turn: the agent is asked to interrupt
    /// it, and its row goes back to `idle` when it has (any approval it
    /// was waiting for is cancelled). Accepted, and nothing changes, when
    /// no turn is running.
    StopTurn {
        thread_id: ThreadId,
    },
    /// Stop the thread's task `task_id` (a subagent, a background command
    /// or a workflow) alone: its turn, its queue and its other tasks go
    /// on. The task shows as stopped once the agent says it has ended
    /// (`task_changed`). Accepted, and nothing changes, for one that has
    /// ended already.
    StopTask {
        thread_id: ThreadId,
        task_id: String,
    },
    /// Send turn `turn`'s message again, as a new turn, as `send_message`
    /// would (queued while a turn runs). The daemon looks the message up.
    /// Rejected unless the thread's row lists the turn in `retry_turns`.
    RetryTurn {
        thread_id: ThreadId,
        turn: u64,
    },
    /// Change a queued message's text. Rejected for one no longer queued,
    /// or one being sent now.
    EditQueuedMessage {
        thread_id: ThreadId,
        message_id: u64,
        text: String,
    },
    /// Take a message out of the queue unsent. One already gone (sent, or
    /// removed) is accepted and changes nothing; one being sent now is
    /// rejected.
    RemoveQueuedMessage {
        thread_id: ThreadId,
        message_id: u64,
    },
    /// Send a queued message now: at once if no turn runs, or else the
    /// running turn is stopped and the message goes as soon as it has
    /// ended (and nothing else does). The queue resumes after it.
    /// Rejected while another queued message is being sent now.
    SendQueuedMessageNow {
        thread_id: ThreadId,
        message_id: u64,
    },
    /// Take every queued message out unsent, but one being sent now.
    ClearQueue {
        thread_id: ThreadId,
    },
    /// Choose whether the thread's turns wait out a plan's usage limit and
    /// go on by themselves once it resets: `true`, `false`, or `null` to
    /// follow the user's setting (`providers.claude.autoResume`). Applies
    /// at once, to a turn waiting now too: turned off, that turn stops
    /// waiting and ends usage-limited.
    SetAutoResume {
        thread_id: ThreadId,
        auto_resume: Option<bool>,
    },
    /// Choose the model the thread's agent runs, by the `value` its
    /// provider's status lists it under (`providers`' `models`), or `null`
    /// to follow the user's setting (`providers.claude.model`). It takes
    /// effect with the thread's next turn.
    SetThreadModel {
        thread_id: ThreadId,
        model: Option<String>,
    },
    /// Choose how hard the thread's model thinks, by a level its provider's
    /// status lists for the model (`efforts`), or `null` for as hard as the
    /// agent has it by itself. It takes effect with the thread's next turn.
    SetThreadEffort {
        thread_id: ThreadId,
        effort: Option<String>,
    },
    /// Choose the permission mode the thread keeps as its own. It applies
    /// at once, to a turn running now too, except bypassing permissions,
    /// which its agent takes only from its next turn on.
    SetPermissionMode {
        thread_id: ThreadId,
        mode: WirePermissionMode,
    },
}

/// The answer to an approval. Which ones fit depends on the request's
/// `kind`: a tool call takes `allow` or `deny`, and `allow_always` when
/// the request offers it (`always`); questions take `answer`
/// (or `deny`); a plan takes `approve_plan` or `keep_planning` (or
/// `deny`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireApprovalDecision {
    /// Run the tool call, this once.
    Allow,
    /// Run the tool call, and grant what the request's `always` says, so
    /// the same kind of call stops asking.
    AllowAlways,
    /// Do not run it.
    Deny,
    /// The answers to the questions, one per question in their order.
    Answer { answers: Vec<WireAnswer> },
    /// Accept the plan and leave plan mode in `mode`.
    ApprovePlan { mode: WirePermissionMode },
    /// Keep planning: with `feedback`, the agent is told what to change
    /// and plans on; without, its turn stops.
    KeepPlanning {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        feedback: Option<String>,
    },
}

/// What kind of answer a request wants; left out for a tool call.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WireRequestKind {
    /// Allow or deny one tool call.
    #[default]
    Tool,
    /// The agent's questions, each to answer.
    Question { questions: Vec<WireQuestion> },
    /// The agent's plan (Markdown), to accept or send back.
    Plan { plan: String },
    /// The agent asks to create these threads, which are many: allow or
    /// deny them all.
    Threads { threads: Vec<WireNewThread> },
}

/// A thread an agent asks to create.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireNewThread {
    /// Blank: it is titled after its task.
    pub title: String,
    /// Its first message.
    pub task: String,
    /// Whether it works in a worktree of its own; left out when the agent
    /// did not say: as the user's last new thread in the project does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<bool>,
    /// The model the agent named for it; left out: its creator's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// The agent that created a thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireCreatedBy {
    /// The thread whose agent it was; it may have been deleted since.
    pub thread_id: ThreadId,
    /// The tool call that asked for it (`WireToolCall.id`), if known: its
    /// row links the threads it created.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call: Option<String>,
}

impl WireRequestKind {
    pub fn is_tool(&self) -> bool {
        *self == Self::Tool
    }
}

/// A question the agent asks, with the options it offers; the user may
/// also answer in words of their own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireQuestion {
    /// A short label for it ("Storage").
    pub header: String,
    pub question: String,
    pub options: Vec<WireQuestionOption>,
    /// Any number of options may be chosen. Left out while false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub multi_select: bool,
}

/// An option a question offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireQuestionOption {
    pub label: String,
    /// What choosing it means; left out when empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

/// The answer to one question: the options chosen, by label, and what the
/// user typed. Neither: the question was skipped.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireAnswer {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chosen: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other: Option<String>,
}

/// What "always allow" grants for a request, as the agent suggests it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "grant", rename_all = "snake_case")]
pub enum WireAlwaysAllow {
    /// The thread accepts edits from now on: its `permission_mode`
    /// becomes `accept_edits`.
    AcceptEdits,
    /// The agent keeps rules that allow calls like this one (Claude in
    /// the project's `.claude/settings.local.json`); `label` words what
    /// they cover (`cargo test`).
    Rules { label: String },
}

/// A permission mode a thread keeps as its own: the one the user picked,
/// the one an accepted plan leaves plan mode in (`default` or
/// `accept_edits`), or accepting edits from "always allow".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WirePermissionMode {
    /// Supervised: edits and commands that are not read-only ask first.
    Default,
    /// File edits go ahead without asking.
    AcceptEdits,
    /// The agent reads and plans, and changes nothing until its plan is
    /// accepted.
    Plan,
    /// The agent decides which calls to ask about.
    Auto,
    /// What the agent's own settings do not allow is denied without
    /// asking.
    DontAsk,
    /// Every call goes ahead without asking.
    BypassPermissions,
}

/// A project's id on the wire: a bare number, allocated by the daemon,
/// never by clients.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct ProjectId(u64);

impl ProjectId {
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

/// A thread's id on the wire: a bare number, allocated by the daemon,
/// never by clients.
#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    JsonSchema,
)]
#[serde(transparent)]
pub struct ThreadId(u64);

impl ThreadId {
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

/// The machine a daemon runs on and the user it runs as. Not an account:
/// it names the daemon, for people.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireMachine {
    /// The user's name as the system shows it (a full name where the system
    /// has one, else the login name).
    pub user: String,
    /// The machine's name as the system shows it.
    pub host: String,
}

/// A project as clients show it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireProject {
    pub project_id: ProjectId,
    pub name: String,
    /// The folder, an absolute path on the daemon's machine.
    pub root: String,
    pub created_at_ms: u64,
    /// When it was archived; `null` while it is not. An archived project's
    /// threads are hidden with it, whatever their own `archived_at_ms`.
    #[serde(default)]
    pub archived_at_ms: Option<u64>,
    /// The last thread started in it asked for a worktree
    /// (`create_thread_in_worktree`), so a new one may start the same way.
    /// Left out while false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub new_threads_in_worktree: bool,
}

/// A thread as clients show it.
// The default is an idle thread with nothing set, for tests and fixtures.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireThread {
    pub thread_id: ThreadId,
    /// The project the thread belongs to; `null` for none.
    pub project_id: Option<ProjectId>,
    pub title: String,
    pub created_at_ms: u64,
    /// When it was archived; `null` while it is not.
    #[serde(default)]
    pub archived_at_ms: Option<u64>,
    /// What it is doing; left out while it is idle.
    #[serde(default, skip_serializing_if = "WireThreadStatus::is_idle")]
    pub status: WireThreadStatus,
    /// The number of its last turn, once that has ended by itself (the user
    /// did not stop it) and no queued message follows: what a client may
    /// notify the user of, once for each number. How it ended is `status`:
    /// `idle` for a turn that completed. Left out otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_turn: Option<u64>,
    /// The tool calls its agent waits for an answer to, oldest first; left
    /// out when there are none. While there are any, `status` is
    /// `needs_approval`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub approvals: Vec<WireApproval>,
    /// Messages sent while a turn ran, in the order they will go: the
    /// first when a turn completes, unless `queue_paused`. Left out while
    /// empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queue: Vec<WireQueuedMessage>,
    /// The queue waits for the user: the last turn did not complete, or
    /// the user stopped it. Sending a message resumes it. Left out while
    /// false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub queue_paused: bool,
    /// Whether a turn a plan's usage limit stops waits for the reset and
    /// goes on by itself: the thread's own choice. Left out while the
    /// thread follows the user's setting (`providers.claude.autoResume`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_resume: Option<bool>,
    /// The model its agent runs, by the name its provider gives it: the
    /// thread's own choice. Left out while the thread follows the user's
    /// setting (`providers.claude.model`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// How hard its model thinks: the thread's own choice. Left out while
    /// it thinks as hard as the agent has it by itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// How much of its model's context its conversation took at the end
    /// of its last turn that said. Left out until one has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<WireContextUse>,
    /// The turns that offer Retry (`retry_turn`), by number, oldest first:
    /// each that failed, or that the daemon's stop cut off, until it is
    /// retried. Left out while empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub retry_turns: Vec<u64>,
    /// The permission mode the thread keeps as its own, which each start
    /// of its agent sets: the one the user picked, an accepted plan's, or
    /// accepting edits from "always allow". Left out while it starts in the user's setting's
    /// (`providers.claude.permissionMode`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<WirePermissionMode>,
    /// Its own git worktree, if it was started in one; left out if not.
    // Boxed to keep the row, and every message holding one, small.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<Box<WireWorktree>>,
    /// The git action it runs, or the last one it ran (ADR 0017).
    // Boxed, as `worktree`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<Box<git::WireGitRun>>,
    /// What goes before the first message the user sends it, in its
    /// first turn: the issue it started from (ADR 0022). Left
    /// out once that turn has started, or if it has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<String>,
    /// The agent that created it, with its first message (ADR 0026); left
    /// out for a thread the user started. It says nothing else of either.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by: Option<WireCreatedBy>,
    /// The command its agent is, for a thread that runs one in a terminal
    /// (`create_terminal_thread`); empty for the user's shell alone. Left
    /// out for every other thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<String>,
}

/// How much of a model's context a conversation takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireContextUse {
    pub tokens: u64,
    /// How many tokens the context holds.
    pub window: u64,
}

/// A thread's own git worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireWorktree {
    /// The branch it works on.
    pub branch: String,
    pub status: WireWorktreeStatus,
    /// Why its setup script failed, until the thread's next turn starts;
    /// left out if it did not. The thread can still run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup_failure: Option<WireSetupFailure>,
    /// Its setup as steps, to show above the thread's composer while it
    /// is made and set up, or a step failed; left out once it is ready
    /// with no failed setup script.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup: Option<WireWorktreeSetup>,
}

/// A new worktree's setup, step by step, and what the user can do about
/// a step that failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireWorktreeSetup {
    /// In order. The script's step is there only when there is a script.
    pub steps: Vec<WireSetupStep>,
    /// The setup script's command line, when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    /// A step failed: `retry_worktree_setup` starts again from it.
    pub can_retry: bool,
    /// The setup script failed: `skip_worktree_setup` goes on without it.
    pub can_skip: bool,
}

/// One step of setting up a new worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireSetupStep {
    pub step: WireSetupStepKind,
    pub state: WireSetupStepState,
    /// Why it failed, and for the script the end of what it printed;
    /// only when it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<WireSetupFailure>,
}

/// Which step of setting up a new worktree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireSetupStepKind {
    /// `git worktree add`.
    CreateWorktree,
    /// Copying in the untracked files `.worktreeinclude` names.
    CopyFiles,
    /// Running the user's setup script (`git.setupScript`).
    RunScript,
}

/// How a step of setting up a new worktree stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireSetupStepState {
    Pending,
    Running,
    Done,
    Failed,
}

/// Why a worktree's setup script failed (the `git.setupScript` setting).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireSetupFailure {
    /// What went wrong, for people: its exit code, a timeout, or why it
    /// could not start.
    pub message: String,
    /// The end of what it printed, stdout and stderr together.
    pub output: String,
}

/// Whether a thread's worktree is there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum WireWorktreeStatus {
    /// Being made; messages wait in the thread's queue.
    Creating,
    /// Made at `path`, where the user's setup script `script` runs now;
    /// messages still wait in the thread's queue.
    SettingUp { path: String, script: String },
    /// Ready at `path`, an absolute path on the daemon's machine, where the
    /// thread's agent works.
    Ready { path: String },
    /// It could not be made, for the reason `message`; the thread takes no
    /// message. `path` is where git made it, when only copying files into
    /// it failed: deleting the thread removes that folder and its branch.
    Failed {
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
}

/// A tool call the agent asks to run, waiting for the user's answer, in
/// the words to show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireApproval {
    /// The agent's id for the request; `resolve_approval` names it.
    pub request_id: String,
    /// The tool, as the agent names it (`Bash`, `Edit`).
    pub tool: String,
    /// What it acts on: a command, a file, a URL (may span lines).
    pub subject: String,
    /// What the agent says the call does, if it says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The tool call it asks about, if the agent said; a question's or a
    /// plan's card stands for that call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call: Option<String>,
    /// What kind of answer it wants; left out for a tool call.
    #[serde(default, skip_serializing_if = "WireRequestKind::is_tool")]
    pub kind: WireRequestKind,
    /// What `allow_always` would grant; left out when the request offers
    /// nothing to always allow (the agent suggested nothing, or said not
    /// to).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub always: Option<WireAlwaysAllow>,
    /// The subagent that asks; left out when the thread's own agent does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked_by: Option<WireAsker>,
    pub requested_at_ms: u64,
}

/// The subagent an approval comes from. One with nothing but its
/// `agent_id` is a subagent the daemon does not know.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireAsker {
    /// The agent's id for it: its task's `task_id`, unless it has a
    /// `workflow`.
    pub agent_id: String,
    /// Its type (`general-purpose`), if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_type: Option<String>,
    /// What it was started to do, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The name of the workflow whose agent it is; left out for a subagent
    /// of the thread's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow: Option<String>,
}

/// A message waiting in a thread's queue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireQueuedMessage {
    /// Its number in the thread's queue, never used again in it.
    pub message_id: u64,
    /// The message, as typed.
    pub text: String,
    /// What the user attached to it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<composer::WireAttachment>,
    /// It is being sent now: the running turn is being stopped, and it
    /// goes once that turn has ended. Left out while false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sending: bool,
}

/// What a thread is doing; while it runs no turn, how its last turn
/// ended if that needs the user, until its next turn starts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum WireThreadStatus {
    /// No turn is running (and the last one, if any, completed or was
    /// stopped).
    #[default]
    Idle,
    /// A turn is running.
    Running,
    /// A turn is running and waiting for a plan's usage limit to reset,
    /// at `resets_at_ms` (milliseconds since the Unix epoch) if known; the
    /// agent goes on by itself then.
    WaitingForUsageLimit { resets_at_ms: Option<u64> },
    /// A turn is running and its agent waits for the user to answer an
    /// approval (the row's `approvals`). It outranks waiting for a usage
    /// limit, which ends by itself.
    NeedsApproval,
    /// No turn is running, and the last one failed.
    Failed,
    /// No turn is running, and a plan's usage limit stopped the last one;
    /// it resets at `resets_at_ms` (milliseconds since the Unix epoch) if
    /// known.
    UsageLimited { resets_at_ms: Option<u64> },
}

impl WireThreadStatus {
    pub fn is_idle(&self) -> bool {
        *self == Self::Idle
    }
}

/// JSON Schema for both message directions, the contract for non-Rust clients.
pub fn json_schema() -> serde_json::Value {
    serde_json::json!({
        "protocol_version": PROTOCOL_VERSION,
        "client_message": schemars::schema_for!(ClientMessage),
        "server_message": schemars::schema_for!(ServerMessage),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_matches_snapshot() {
        // Key order depends on whether serde_json's `preserve_order` feature is
        // unified in (GPUI dependencies enable it), so sort for a stable snapshot.
        insta::with_settings!({ sort_maps => true }, {
            insta::assert_json_snapshot!("protocol_schema", json_schema());
        });
    }

    #[test]
    fn hello_wire_format_is_stable() {
        let hello = ClientMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_name: "test".into(),
            resume_after: Some(4),
            log_id: Some("abc".into()),
        };
        assert_eq!(
            serde_json::to_string(&hello).unwrap(),
            r#"{"type":"hello","protocol_version":1,"client_name":"test","resume_after":4,"log_id":"abc"}"#
        );
    }

    /// A thread in no project is created as it always was: `project_id`
    /// is left out, and a message without it still reads.
    #[test]
    fn create_thread_without_a_project_is_unchanged() {
        let command = WireCommand::CreateThread {
            setup: Default::default(),
            issue: None,
            model: None,
            title: "t".into(),
            project_id: None,
        };
        let json = r#"{"type":"create_thread","title":"t"}"#;
        assert_eq!(serde_json::to_string(&command).unwrap(), json);
        assert_eq!(serde_json::from_str::<WireCommand>(json).unwrap(), command);
    }

    /// A message to a thread names it and carries the text as typed.
    #[test]
    fn send_message_wire_format() {
        let command = WireCommand::SendMessage {
            attachments: Vec::new(),
            thread_id: ThreadId::new(7),
            text: " hi\n".into(),
        };
        let json = r#"{"type":"send_message","thread_id":7,"text":" hi\n"}"#;
        assert_eq!(serde_json::to_string(&command).unwrap(), json);
        assert_eq!(serde_json::from_str::<WireCommand>(json).unwrap(), command);
    }

    /// A running thread says so; an idle one's row is as it always was.
    #[test]
    fn a_threads_status_is_on_its_row_unless_idle() {
        let thread = |status| WireThread {
            ended_turn: None,
            created_by: None,
            context: None,
            effort: None,
            model: None,
            thread_id: ThreadId::new(7),
            project_id: None,
            title: "t".into(),
            created_at_ms: 0,
            archived_at_ms: None,
            status,
            queue: Vec::new(),
            queue_paused: false,
            auto_resume: None,
            retry_turns: Vec::new(),
            approvals: Vec::new(),
            permission_mode: None,
            worktree: None,
            git: None,
            seed: None,
            terminal: None,
        };
        let running = thread(WireThreadStatus::Running);
        let json = r#"{"thread_id":7,"project_id":null,"title":"t","created_at_ms":0,"archived_at_ms":null,"status":{"state":"running"}}"#;
        assert_eq!(serde_json::to_string(&running).unwrap(), json);
        assert_eq!(serde_json::from_str::<WireThread>(json).unwrap(), running);
        let waiting = thread(WireThreadStatus::WaitingForUsageLimit {
            resets_at_ms: Some(946_684_800_000),
        });
        assert!(serde_json::to_string(&waiting).unwrap().ends_with(
            r#""status":{"state":"waiting_for_usage_limit","resets_at_ms":946684800000}}"#
        ));
        let failed = thread(WireThreadStatus::Failed);
        assert!(
            serde_json::to_string(&failed)
                .unwrap()
                .ends_with(r#""status":{"state":"failed"}}"#)
        );
        let limited = thread(WireThreadStatus::UsageLimited { resets_at_ms: None });
        assert!(
            serde_json::to_string(&limited)
                .unwrap()
                .ends_with(r#""status":{"state":"usage_limited","resets_at_ms":null}}"#)
        );
        let idle = r#"{"thread_id":7,"project_id":null,"title":"t","created_at_ms":0,"archived_at_ms":null}"#;
        assert_eq!(
            serde_json::to_string(&thread(WireThreadStatus::Idle)).unwrap(),
            idle
        );
        assert_eq!(
            serde_json::from_str::<WireThread>(idle).unwrap().status,
            WireThreadStatus::Idle
        );
    }

    /// A thread whose agent waits for an answer says so and lists what it
    /// asks; without one, `approvals` is left out.
    #[test]
    fn a_thread_needing_approval_lists_its_requests() {
        let thread = WireThread {
            ended_turn: None,
            created_by: None,
            context: None,
            effort: None,
            model: None,
            thread_id: ThreadId::new(7),
            project_id: None,
            title: "t".into(),
            created_at_ms: 0,
            archived_at_ms: None,
            status: WireThreadStatus::NeedsApproval,
            approvals: vec![WireApproval {
                asked_by: None,
                request_id: "r1".into(),
                tool: "Bash".into(),
                subject: "cargo test".into(),
                description: None,
                tool_call: None,
                kind: WireRequestKind::Tool,
                requested_at_ms: 5,
                always: None,
            }],
            queue: Vec::new(),
            queue_paused: false,
            auto_resume: None,
            retry_turns: Vec::new(),
            permission_mode: None,
            worktree: None,
            git: None,
            seed: None,
            terminal: None,
        };
        let json = r#"{"thread_id":7,"project_id":null,"title":"t","created_at_ms":0,"archived_at_ms":null,"status":{"state":"needs_approval"},"approvals":[{"request_id":"r1","tool":"Bash","subject":"cargo test","requested_at_ms":5}]}"#;
        assert_eq!(serde_json::to_string(&thread).unwrap(), json);
        assert_eq!(serde_json::from_str::<WireThread>(json).unwrap(), thread);
    }

    /// A request a subagent makes says which; one it does not know has
    /// only its id.
    #[test]
    fn an_approval_says_which_subagent_asks() {
        let asked = |asked_by| WireApproval {
            request_id: "r1".into(),
            tool: "Write".into(),
            subject: "hello.txt".into(),
            description: None,
            tool_call: None,
            kind: WireRequestKind::Tool,
            always: None,
            asked_by: Some(asked_by),
            requested_at_ms: 5,
        };
        let known = asked(WireAsker {
            agent_id: "a1".into(),
            agent_type: Some("general-purpose".into()),
            description: Some("Audit routes".into()),
            workflow: None,
        });
        let json = r#"{"request_id":"r1","tool":"Write","subject":"hello.txt","asked_by":{"agent_id":"a1","agent_type":"general-purpose","description":"Audit routes"},"requested_at_ms":5}"#;
        assert_eq!(serde_json::to_string(&known).unwrap(), json);
        assert_eq!(serde_json::from_str::<WireApproval>(json).unwrap(), known);
        let unknown = asked(WireAsker {
            agent_id: "a3".into(),
            agent_type: None,
            description: None,
            workflow: None,
        });
        let json = r#"{"request_id":"r1","tool":"Write","subject":"hello.txt","asked_by":{"agent_id":"a3"},"requested_at_ms":5}"#;
        assert_eq!(serde_json::to_string(&unknown).unwrap(), json);
        assert_eq!(serde_json::from_str::<WireApproval>(json).unwrap(), unknown);
    }

    /// A question's and a plan's request say what they ask; their
    /// answers carry data, while allow and deny stay words.
    #[test]
    fn questions_and_plans_and_their_answers_wire_format() {
        let question = WireApproval {
            asked_by: None,
            request_id: "q".into(),
            tool: "AskUserQuestion".into(),
            subject: "Which?".into(),
            description: None,
            tool_call: Some("toolu_2".into()),
            kind: WireRequestKind::Question {
                questions: vec![WireQuestion {
                    header: "Lang".into(),
                    question: "Which?".into(),
                    options: vec![WireQuestionOption {
                        label: "Rust".into(),
                        description: String::new(),
                    }],
                    multi_select: false,
                }],
            },
            requested_at_ms: 5,
            always: None,
        };
        let json = r#"{"request_id":"q","tool":"AskUserQuestion","subject":"Which?","tool_call":"toolu_2","kind":{"type":"question","questions":[{"header":"Lang","question":"Which?","options":[{"label":"Rust"}]}]},"requested_at_ms":5}"#;
        assert_eq!(serde_json::to_string(&question).unwrap(), json);
        assert_eq!(
            serde_json::from_str::<WireApproval>(json).unwrap(),
            question
        );
        for (decision, json) in [
            (WireApprovalDecision::Allow, r#""allow""#),
            (
                WireApprovalDecision::Answer {
                    answers: vec![WireAnswer {
                        chosen: vec!["Rust".into()],
                        other: Some("and Go".into()),
                    }],
                },
                r#"{"answer":{"answers":[{"chosen":["Rust"],"other":"and Go"}]}}"#,
            ),
            (
                WireApprovalDecision::ApprovePlan {
                    mode: WirePermissionMode::AcceptEdits,
                },
                r#"{"approve_plan":{"mode":"accept_edits"}}"#,
            ),
            (
                WireApprovalDecision::KeepPlanning { feedback: None },
                r#"{"keep_planning":{}}"#,
            ),
        ] {
            assert_eq!(serde_json::to_string(&decision).unwrap(), json);
            assert_eq!(
                serde_json::from_str::<WireApprovalDecision>(json).unwrap(),
                decision
            );
        }
    }

    #[test]
    fn a_threads_queue_is_on_its_row_unless_empty() {
        let thread = WireThread {
            ended_turn: None,
            created_by: None,
            context: None,
            effort: None,
            model: None,
            thread_id: ThreadId::new(7),
            project_id: None,
            title: "t".into(),
            created_at_ms: 0,
            archived_at_ms: None,
            status: WireThreadStatus::Running,
            queue: vec![
                WireQueuedMessage {
                    attachments: Vec::new(),
                    message_id: 1,
                    text: "a".into(),
                    sending: true,
                },
                WireQueuedMessage {
                    attachments: Vec::new(),
                    message_id: 2,
                    text: "b".into(),
                    sending: false,
                },
            ],
            queue_paused: true,
            auto_resume: None,
            retry_turns: Vec::new(),
            approvals: Vec::new(),
            permission_mode: None,
            worktree: None,
            git: None,
            seed: None,
            terminal: None,
        };
        let json = r#"{"thread_id":7,"project_id":null,"title":"t","created_at_ms":0,"archived_at_ms":null,"status":{"state":"running"},"queue":[{"message_id":1,"text":"a","sending":true},{"message_id":2,"text":"b"}],"queue_paused":true}"#;
        assert_eq!(serde_json::to_string(&thread).unwrap(), json);
        assert_eq!(serde_json::from_str::<WireThread>(json).unwrap(), thread);
        let command = WireCommand::SendQueuedMessageNow {
            thread_id: ThreadId::new(7),
            message_id: 2,
        };
        let json = r#"{"type":"send_queued_message_now","thread_id":7,"message_id":2}"#;
        assert_eq!(serde_json::to_string(&command).unwrap(), json);
    }

    #[test]
    fn set_auto_resume_wire_format() {
        for (auto_resume, json) in [
            (
                Some(false),
                r#"{"type":"set_auto_resume","thread_id":7,"auto_resume":false}"#,
            ),
            (
                None,
                r#"{"type":"set_auto_resume","thread_id":7,"auto_resume":null}"#,
            ),
        ] {
            let command = WireCommand::SetAutoResume {
                thread_id: ThreadId::new(7),
                auto_resume,
            };
            assert_eq!(serde_json::to_string(&command).unwrap(), json);
            assert_eq!(serde_json::from_str::<WireCommand>(json).unwrap(), command);
        }
    }

    #[test]
    fn set_thread_model_wire_format() {
        for (model, json) in [
            (
                Some("opus".to_owned()),
                r#"{"type":"set_thread_model","thread_id":7,"model":"opus"}"#,
            ),
            (
                None,
                r#"{"type":"set_thread_model","thread_id":7,"model":null}"#,
            ),
        ] {
            let command = WireCommand::SetThreadModel {
                thread_id: ThreadId::new(7),
                model,
            };
            assert_eq!(serde_json::to_string(&command).unwrap(), json);
            assert_eq!(serde_json::from_str::<WireCommand>(json).unwrap(), command);
        }
    }

    /// A thread can be started with a model of its own, and from an issue
    /// in its project's own checkout.
    #[test]
    fn create_thread_with_a_model_and_an_issue_wire_format() {
        let command = WireCommand::CreateThread {
            setup: Default::default(),
            title: "t".into(),
            project_id: Some(ProjectId::new(1)),
            model: Some("opus".into()),
            issue: Some(start::WireIssueRef {
                number: 418,
                title: "CSV emoji".into(),
            }),
        };
        let json = r#"{"type":"create_thread","title":"t","project_id":1,"model":"opus","issue":{"number":418,"title":"CSV emoji"}}"#;
        assert_eq!(serde_json::to_string(&command).unwrap(), json);
        assert_eq!(serde_json::from_str::<WireCommand>(json).unwrap(), command);
    }

    #[test]
    fn retry_turn_wire_format() {
        let command = WireCommand::RetryTurn {
            thread_id: ThreadId::new(7),
            turn: 3,
        };
        let json = r#"{"type":"retry_turn","thread_id":7,"turn":3}"#;
        assert_eq!(serde_json::to_string(&command).unwrap(), json);
        assert_eq!(serde_json::from_str::<WireCommand>(json).unwrap(), command);
    }

    #[test]
    fn draft_commit_message_wire_format() {
        let request = ClientMessage::DraftCommitMessage {
            request_id: 4,
            thread_id: ThreadId::new(7),
        };
        let json = r#"{"type":"draft_commit_message","request_id":4,"thread_id":7}"#;
        assert_eq!(serde_json::to_string(&request).unwrap(), json);
        assert_eq!(
            serde_json::from_str::<ClientMessage>(json).unwrap(),
            request
        );
        let draft = ServerMessage::CommitMessageDraft {
            request_id: 4,
            subject: "Add a thing".into(),
            body: "Because.".into(),
        };
        let json = r#"{"type":"commit_message_draft","request_id":4,"subject":"Add a thing","body":"Because."}"#;
        assert_eq!(serde_json::to_string(&draft).unwrap(), json);
        assert_eq!(serde_json::from_str::<ServerMessage>(json).unwrap(), draft);
    }

    /// A worktree without `start` starts from the current commit, as
    /// before ADR 0022; with it, from what the user picked.
    #[test]
    fn create_thread_in_worktree_wire_format() {
        let old = r#"{"type":"create_thread_in_worktree","title":"t","project_id":1}"#;
        assert_eq!(
            serde_json::from_str::<WireCommand>(old).unwrap(),
            WireCommand::CreateThreadInWorktree {
                setup: Default::default(),
                model: None,
                title: "t".into(),
                project_id: ProjectId::new(1),
                start: None,
            }
        );
        let command = WireCommand::CreateThreadInWorktree {
            setup: Default::default(),
            model: None,
            title: "t".into(),
            project_id: ProjectId::new(1),
            start: Some(start::WireStartFrom::Issue {
                base: None,
                number: 418,
                title: "CSV export breaks on emoji".into(),
                seed: true,
            }),
        };
        let json = r#"{"type":"create_thread_in_worktree","title":"t","project_id":1,"start":{"from":"issue","number":418,"title":"CSV export breaks on emoji","seed":true}}"#;
        assert_eq!(serde_json::to_string(&command).unwrap(), json);
        assert_eq!(serde_json::from_str::<WireCommand>(json).unwrap(), command);
        let based = start::WireStartFrom::BaseBranch {
            name: "release/2".into(),
        };
        let json = r#"{"from":"base_branch","name":"release/2"}"#;
        assert_eq!(serde_json::to_string(&based).unwrap(), json);
        assert_eq!(
            serde_json::from_str::<start::WireStartFrom>(json).unwrap(),
            based
        );
        let pull = r#"{"from":"pull_request","number":131,"branch":"eng-412"}"#;
        assert_eq!(
            serde_json::from_str::<start::WireStartFrom>(pull).unwrap(),
            start::WireStartFrom::PullRequest {
                number: 131,
                branch: "eng-412".into(),
            }
        );
    }

    #[test]
    fn open_items_wire_format() {
        use open_items::*;
        let more = ClientMessage::ReadMoreOpenItems {
            project_id: ProjectId::new(3),
            kind: WireOpenItemKind::PullRequest,
        };
        let json = r#"{"type":"read_more_open_items","project_id":3,"kind":"pull_request"}"#;
        assert_eq!(serde_json::to_string(&more).unwrap(), json);
        assert_eq!(serde_json::from_str::<ClientMessage>(json).unwrap(), more);
        let items = ServerMessage::OpenItems {
            project_id: ProjectId::new(3),
            items: WireOpenItems {
                repository: Some(pull_requests::WireGithubRepository {
                    owner: "acme".into(),
                    name: "web".into(),
                }),
                issues: vec![WireOpenIssue {
                    number: 418,
                    title: "CSV export breaks on emoji".into(),
                    url: "https://github.com/acme/web/issues/418".into(),
                }],
                more_issues: WireMoreItems {
                    total: 12,
                    more: true,
                    loading: false,
                },
                read_at_ms: Some(1),
                ..WireOpenItems::default()
            },
        };
        let json = r#"{"type":"open_items","project_id":3,"items":{"repository":{"owner":"acme","name":"web"},"pull_requests":[],"more_pull_requests":{"total":0,"more":false,"loading":false},"issues":[{"number":418,"title":"CSV export breaks on emoji","url":"https://github.com/acme/web/issues/418"}],"more_issues":{"total":12,"more":true,"loading":false},"read_at_ms":1}}"#;
        assert_eq!(serde_json::to_string(&items).unwrap(), json);
        assert_eq!(serde_json::from_str::<ServerMessage>(json).unwrap(), items);
    }

    #[test]
    fn find_start_points_wire_format() {
        let request = ClientMessage::FindStartPoints {
            request_id: 5,
            project_id: ProjectId::new(1),
            kind: start::WireStartKind::Issue,
            query: "csv".into(),
        };
        let json = r#"{"type":"find_start_points","request_id":5,"project_id":1,"kind":"issue","query":"csv"}"#;
        assert_eq!(serde_json::to_string(&request).unwrap(), json);
        assert_eq!(
            serde_json::from_str::<ClientMessage>(json).unwrap(),
            request
        );
        let found = ServerMessage::StartPoints {
            request_id: 5,
            base: Some("origin/main".into()),
            points: vec![
                start::WireStartPoint::Issue {
                    number: 418,
                    title: "CSV export breaks on emoji".into(),
                    branch: "418-csv-export-breaks-on-emoji".into(),
                },
                start::WireStartPoint::Branch {
                    name: "main".into(),
                    local: true,
                    commit: None,
                },
                start::WireStartPoint::Branch {
                    name: "release/2".into(),
                    local: false,
                    commit: Some(start::WireBranchCommit {
                        author: "Ana".into(),
                        committed_at_ms: 1000,
                        subject: "Cut 2.0".into(),
                    }),
                },
            ],
            no_repository: false,
        };
        let json = r#"{"type":"start_points","request_id":5,"base":"origin/main","points":[{"kind":"issue","number":418,"title":"CSV export breaks on emoji","branch":"418-csv-export-breaks-on-emoji"},{"kind":"branch","name":"main","local":true},{"kind":"branch","name":"release/2","local":false,"commit":{"author":"Ana","committed_at_ms":1000,"subject":"Cut 2.0"}}]}"#;
        assert_eq!(serde_json::to_string(&found).unwrap(), json);
        assert_eq!(serde_json::from_str::<ServerMessage>(json).unwrap(), found);
    }

    #[test]
    fn terminal_messages_wire_format() {
        use terminal::*;
        let id = TerminalId::new(9);
        for (message, json) in [
            (
                ClientMessage::OpenTerminal {
                    request_id: 4,
                    thread_id: ThreadId::new(7),
                    what: WireOpenTerminal::Shell { typed: None },
                    beside: None,
                    cols: 80,
                    rows: 24,
                },
                r#"{"type":"open_terminal","request_id":4,"thread_id":7,"what":{"open":"shell"},"cols":80,"rows":24}"#,
            ),
            (
                ClientMessage::TerminalInput {
                    terminal_id: id,
                    text: "ls\r".into(),
                },
                r#"{"type":"terminal_input","terminal_id":9,"text":"ls\r"}"#,
            ),
        ] {
            assert_eq!(serde_json::to_string(&message).unwrap(), json);
            assert_eq!(
                serde_json::from_str::<ClientMessage>(json).unwrap(),
                message
            );
        }
        let output = ServerMessage::TerminalOutput {
            terminal_id: id,
            text: "\u{1b}[1mok".into(),
            blocks: vec![WireBlock {
                id: 1,
                command: Some("ls".into()),
                state: WireBlockState::Finished { exit_code: Some(0) },
            }],
            bell: false,
        };
        let json = r#"{"type":"terminal_output","terminal_id":9,"text":"\u001b[1mok","blocks":[{"id":1,"command":"ls","state":{"state":"finished","exit_code":0}}]}"#;
        assert_eq!(serde_json::to_string(&output).unwrap(), json);
        assert_eq!(serde_json::from_str::<ServerMessage>(json).unwrap(), output);
        let terminal = WireTerminal {
            terminal_id: id,
            tab: 9,
            kind: WireTerminalKind::Shell,
            shell: "bash".into(),
            title: None,
            folder: "/work".into(),
            state: WireTerminalState::Exited { exit_code: None },
            port: None,
        };
        let json = r#"{"terminal_id":9,"tab":9,"kind":{"kind":"shell"},"shell":"bash","folder":"/work","state":{"state":"exited"}}"#;
        assert_eq!(serde_json::to_string(&terminal).unwrap(), json);
    }

    #[test]
    fn stop_turn_wire_format() {
        let command = WireCommand::StopTurn {
            thread_id: ThreadId::new(7),
        };
        let json = r#"{"type":"stop_turn","thread_id":7}"#;
        assert_eq!(serde_json::to_string(&command).unwrap(), json);
        assert_eq!(serde_json::from_str::<WireCommand>(json).unwrap(), command);
    }

    #[test]
    fn stop_task_wire_format() {
        let command = WireCommand::StopTask {
            thread_id: ThreadId::new(7),
            task_id: "a1b2".into(),
        };
        let json = r#"{"type":"stop_task","thread_id":7,"task_id":"a1b2"}"#;
        assert_eq!(serde_json::to_string(&command).unwrap(), json);
        assert_eq!(serde_json::from_str::<WireCommand>(json).unwrap(), command);
    }

    #[test]
    fn resolve_approval_wire_format() {
        let command = WireCommand::ResolveApproval {
            thread_id: ThreadId::new(7),
            request_id: "r1".into(),
            decision: WireApprovalDecision::Deny,
        };
        let json =
            r#"{"type":"resolve_approval","thread_id":7,"request_id":"r1","decision":"deny"}"#;
        assert_eq!(serde_json::to_string(&command).unwrap(), json);
        assert_eq!(serde_json::from_str::<WireCommand>(json).unwrap(), command);
    }

    /// Ids are typed in Rust and bare numbers on the wire.
    #[test]
    fn ids_are_bare_numbers_on_the_wire() {
        let thread = WireThread {
            ended_turn: None,
            created_by: None,
            context: None,
            effort: None,
            model: None,
            thread_id: ThreadId::new(7),
            project_id: Some(ProjectId::new(3)),
            title: "t".into(),
            created_at_ms: 0,
            archived_at_ms: None,
            status: WireThreadStatus::Idle,
            queue: Vec::new(),
            queue_paused: false,
            auto_resume: None,
            retry_turns: Vec::new(),
            approvals: Vec::new(),
            permission_mode: None,
            worktree: None,
            git: None,
            seed: None,
            terminal: None,
        };
        let json =
            r#"{"thread_id":7,"project_id":3,"title":"t","created_at_ms":0,"archived_at_ms":null}"#;
        assert_eq!(serde_json::to_string(&thread).unwrap(), json);
        assert_eq!(serde_json::from_str::<WireThread>(json).unwrap(), thread);
    }

    /// GitHub is watched and refreshed with bare messages, and arrives as
    /// its own fields beside the tag.
    #[test]
    fn github_wire_format_is_stable() {
        assert_eq!(
            serde_json::to_string(&ClientMessage::WatchGithub).unwrap(),
            r#"{"type":"watch_github"}"#
        );
        assert_eq!(
            serde_json::to_string(&ClientMessage::RefreshPullRequests).unwrap(),
            r#"{"type":"refresh_pull_requests"}"#
        );
        let message = ServerMessage::Github(github::WireGithub {
            checking: false,
            checked_at_ms: Some(1_000),
            cli: github::WireGhCli::Found {
                path: "/usr/bin/gh".into(),
                version: Some("2.106.0".into()),
                sign_in: github::WireGhSignIn::SignedIn {
                    login: "octocat".into(),
                },
            },
            git: git::WireGitProgram::Found {
                path: "/usr/bin/git".into(),
                version: Some("2.47.1".into()),
            },
            pull_requests: vec![github::WireThreadPullRequest {
                thread_id: ThreadId::new(7),
                pull_request: github::WirePullRequest {
                    number: 131,
                    title: "Rate-limit /api/export".into(),
                    url: "https://github.com/o/n/pull/131".into(),
                    state: github::WirePullRequestState::Open,
                    review: None,
                    checks: Some(github::WireChecks::Failing),
                    base_branch: "main".into(),
                    head_branch: "eng-412".into(),
                },
            }],
            read_at_ms: Some(1_000),
            stale: false,
            problem: None,
        });
        let json = r#"{"type":"github","checking":false,"checked_at_ms":1000,"cli":{"state":"found","path":"/usr/bin/gh","version":"2.106.0","sign_in":{"state":"signed_in","login":"octocat"}},"git":{"state":"found","path":"/usr/bin/git","version":"2.47.1"},"pull_requests":[{"thread_id":7,"pull_request":{"number":131,"title":"Rate-limit /api/export","url":"https://github.com/o/n/pull/131","state":"open","checks":"failing","base_branch":"main","head_branch":"eng-412"}}],"read_at_ms":1000,"stale":false}"#;
        assert_eq!(serde_json::to_string(&message).unwrap(), json);
        assert_eq!(
            serde_json::from_str::<ServerMessage>(json).unwrap(),
            message
        );
        // A daemon from before `git` was sent: not checked.
        let older = json.replace(
            r#""git":{"state":"found","path":"/usr/bin/git","version":"2.47.1"},"#,
            "",
        );
        let ServerMessage::Github(github) = serde_json::from_str::<ServerMessage>(&older).unwrap()
        else {
            panic!("not github");
        };
        assert_eq!(github.git, git::WireGitProgram::Unchecked);
    }

    /// A thread's pull requests are followed with its id and the number
    /// open, if any; they arrive under the thread, one pull request under
    /// its number too.
    #[test]
    fn pull_requests_wire_format_is_stable() {
        assert_eq!(
            serde_json::to_string(&ClientMessage::WatchPullRequests {
                thread_id: Some(ThreadId::new(7)),
                number: Some(131),
                of_origin: false,
                changes: false,
            })
            .unwrap(),
            r#"{"type":"watch_pull_requests","thread_id":7,"number":131}"#
        );
        assert_eq!(
            serde_json::to_string(&ClientMessage::WatchPullRequests {
                thread_id: Some(ThreadId::new(7)),
                number: Some(131),
                of_origin: true,
                changes: false,
            })
            .unwrap(),
            r#"{"type":"watch_pull_requests","thread_id":7,"number":131,"of_origin":true}"#
        );
        assert_eq!(
            serde_json::from_str::<ClientMessage>(
                r#"{"type":"watch_pull_requests","thread_id":null}"#
            )
            .unwrap(),
            ClientMessage::WatchPullRequests {
                thread_id: None,
                number: None,
                of_origin: false,
                changes: false,
            }
        );
        let summary = pull_requests::WirePullRequestSummary {
            number: 131,
            title: "Rate-limit /api/export".into(),
            url: "https://github.com/o/n/pull/131".into(),
            state: github::WirePullRequestState::Open,
            author: Some("octocat".into()),
            created_at_ms: Some(1_000),
            review: Some(github::WireReviewDecision::Approved),
            checks: Some(github::WireChecks::Failing),
            failing_checks: 1,
            comments: 2,
            base_branch: "eng-410".into(),
            head_branch: "eng-412".into(),
        };
        let message = ServerMessage::PullRequests {
            thread_id: ThreadId::new(7),
            list: pull_requests::WirePullRequestList {
                repository: Some(pull_requests::WireGithubRepository {
                    owner: "o".into(),
                    name: "n".into(),
                }),
                pull_requests: vec![pull_requests::WireListedPullRequest {
                    checked_out: true,
                    pull_request: summary,
                }],
                read_at_ms: Some(2_000),
                problem: None,
            },
        };
        let json = r#"{"type":"pull_requests","thread_id":7,"list":{"repository":{"owner":"o","name":"n"},"pull_requests":[{"checked_out":true,"pull_request":{"number":131,"title":"Rate-limit /api/export","url":"https://github.com/o/n/pull/131","state":"open","author":"octocat","created_at_ms":1000,"review":"approved","checks":"failing","failing_checks":1,"comments":2,"base_branch":"eng-410","head_branch":"eng-412"}}],"read_at_ms":2000}}"#;
        assert_eq!(serde_json::to_string(&message).unwrap(), json);
        assert_eq!(
            serde_json::from_str::<ServerMessage>(json).unwrap(),
            message
        );
        let missing = ServerMessage::PullRequest {
            thread_id: ThreadId::new(7),
            number: 999,
            view: Box::new(pull_requests::WirePullRequestView {
                pull_request: None,
                read_at_ms: Some(2_000),
                problem: Some("No pull request #999".into()),
            }),
        };
        let json = r#"{"type":"pull_request","thread_id":7,"number":999,"view":{"read_at_ms":2000,"problem":"No pull request #999"}}"#;
        assert_eq!(serde_json::to_string(&missing).unwrap(), json);
        let activity = pull_requests::WireActivity::Review {
            author: Some("ana-r".into()),
            at_ms: None,
            verdict: pull_requests::WireVerdict::ChangesRequested,
            body: String::new(),
            comments: 2,
            threads: Vec::new(),
            url: "u".into(),
        };
        assert_eq!(
            serde_json::to_string(&activity).unwrap(),
            r#"{"kind":"review","author":"ana-r","verdict":"changes_requested","body":"","comments":2,"url":"u"}"#
        );
        let commit = pull_requests::WireActivity::Commit(pull_requests::WirePullRequestCommit {
            author: None,
            at_ms: Some(1),
            oid: "c19e0a4f".into(),
            short_oid: "c19e0a4".into(),
            headline: "Add it".into(),
        });
        assert_eq!(
            serde_json::to_string(&commit).unwrap(),
            r#"{"kind":"commit","at_ms":1,"oid":"c19e0a4f","short_oid":"c19e0a4","headline":"Add it"}"#
        );
    }

    /// An action names the thread, the pull request and what to do to it;
    /// a merge, the commit the user saw.
    #[test]
    fn acting_on_a_pull_request_wire_format_is_stable() {
        use pull_requests::{
            WireDetailField, WireDiffSide, WireLineRange, WireLineSpot, WireMergeBlock,
            WireMergeMethod, WirePullRequestAction,
        };
        let act = |action| ClientMessage::ActOnPullRequest {
            request_id: 5,
            thread_id: ThreadId::new(7),
            repository: pull_requests::WireGithubRepository {
                owner: "o".into(),
                name: "n".into(),
            },
            number: 131,
            action,
        };
        let head = r#"{"type":"act_on_pull_request","request_id":5,"thread_id":7,"repository":{"owner":"o","name":"n"},"number":131,"action":"#;
        for (action, json) in [
            (
                WirePullRequestAction::Comment { body: "Hi".into() },
                r#"{"kind":"comment","body":"Hi"}"#,
            ),
            (
                WirePullRequestAction::Merge {
                    method: WireMergeMethod::Squash,
                    head_oid: "8d2b771e".into(),
                },
                r#"{"kind":"merge","method":"squash","head_oid":"8d2b771e"}"#,
            ),
            (
                WirePullRequestAction::SetDetails {
                    field: WireDetailField::Labels,
                    add: vec!["L1".into()],
                    remove: Vec::new(),
                },
                r#"{"kind":"set_details","field":"labels","add":["L1"],"remove":[]}"#,
            ),
            (
                WirePullRequestAction::CommentOnLines {
                    lines: WireLineRange {
                        path: "a.rs".into(),
                        end: WireLineSpot {
                            side: WireDiffSide::New,
                            line: 14,
                        },
                        start: None,
                    },
                    body: "Why?".into(),
                    head_oid: "8d2b771e".into(),
                    in_review: true,
                },
                r#"{"kind":"comment_on_lines","lines":{"path":"a.rs","end":{"side":"new","line":14}},"body":"Why?","head_oid":"8d2b771e","in_review":true}"#,
            ),
            (
                WirePullRequestAction::CancelMergeWhenReady,
                r#"{"kind":"cancel_merge_when_ready"}"#,
            ),
        ] {
            let message = act(action);
            let json = format!("{head}{json}}}");
            assert_eq!(serde_json::to_string(&message).unwrap(), json);
            assert_eq!(
                serde_json::from_str::<ClientMessage>(&json).unwrap(),
                message
            );
        }
        assert_eq!(
            serde_json::to_string(&WireMergeBlock::StackedOn {
                number: 129,
                mergeable: true
            })
            .unwrap(),
            r#"{"reason":"stacked_on","number":129,"mergeable":true}"#
        );
    }

    /// Usage is watched with a bare message, and arrives as the usage's
    /// own fields beside the tag.
    #[test]
    fn usage_wire_format_is_stable() {
        assert_eq!(
            serde_json::to_string(&ClientMessage::WatchUsage).unwrap(),
            r#"{"type":"watch_usage"}"#
        );
        let message = ServerMessage::Usage(usage::WireUsage {
            provider: usage::WireProvider::Claude,
            available: false,
            plan: None,
            windows: Vec::new(),
            checked_at_ms: 1_000,
            stale: false,
        });
        let json = r#"{"type":"usage","provider":"claude","available":false,"plan":null,"windows":[],"checked_at_ms":1000,"stale":false}"#;
        assert_eq!(serde_json::to_string(&message).unwrap(), json);
        assert_eq!(
            serde_json::from_str::<ServerMessage>(json).unwrap(),
            message
        );
    }

    /// Updates are watched and checked for with bare messages; the state
    /// arrives beside the version, tagged by what it is.
    #[test]
    fn updates_wire_format_is_stable() {
        for (message, json) in [
            (ClientMessage::WatchUpdates, r#"{"type":"watch_updates"}"#),
            (
                ClientMessage::CheckForUpdates,
                r#"{"type":"check_for_updates"}"#,
            ),
            (
                ClientMessage::InstallUpdate {
                    request_id: 3,
                    ask: false,
                },
                r#"{"type":"install_update","request_id":3}"#,
            ),
            (
                ClientMessage::InstallUpdate {
                    request_id: 3,
                    ask: true,
                },
                r#"{"type":"install_update","request_id":3,"ask":true}"#,
            ),
        ] {
            assert_eq!(serde_json::to_string(&message).unwrap(), json);
            assert_eq!(
                serde_json::from_str::<ClientMessage>(json).unwrap(),
                message
            );
        }
        let update = |state| {
            ServerMessage::Update(updates::WireUpdate {
                version: "0.1.0".into(),
                state,
            })
        };
        for (message, json) in [
            (
                update(updates::WireUpdateState::Unavailable {
                    reason: updates::WireNoUpdates::Development,
                }),
                r#"{"type":"update","version":"0.1.0","state":{"state":"unavailable","reason":{"reason":"development"}}}"#,
            ),
            (
                update(updates::WireUpdateState::UpToDate {
                    checked_at_ms: 1_000,
                }),
                r#"{"type":"update","version":"0.1.0","state":{"state":"up_to_date","checked_at_ms":1000}}"#,
            ),
            (
                update(updates::WireUpdateState::Ready {
                    version: "0.2.0".into(),
                }),
                r#"{"type":"update","version":"0.1.0","state":{"state":"ready","version":"0.2.0"}}"#,
            ),
            (
                ServerMessage::UpdateWouldInterrupt {
                    request_id: 3,
                    threads: 2,
                },
                r#"{"type":"update_would_interrupt","request_id":3,"threads":2}"#,
            ),
        ] {
            assert_eq!(serde_json::to_string(&message).unwrap(), json);
            assert_eq!(
                serde_json::from_str::<ServerMessage>(json).unwrap(),
                message
            );
        }
    }

    /// Providers are watched and checked with bare messages; a status
    /// arrives as its own fields beside the tag, each part tagged by what
    /// it is.
    #[test]
    fn providers_wire_format_is_stable() {
        assert_eq!(
            serde_json::to_string(&ClientMessage::WatchProviders).unwrap(),
            r#"{"type":"watch_providers"}"#
        );
        assert_eq!(
            serde_json::to_string(&ClientMessage::CheckProviders).unwrap(),
            r#"{"type":"check_providers"}"#
        );
        let claude = providers::WireProviderStatus {
            provider: usage::WireProvider::Claude,
            checking: false,
            checked_at_ms: Some(1_000),
            program: providers::WireProgram::Found {
                path: "C:/claude.exe".into(),
                found_by: providers::WireFoundBy::InstallFolder,
                version: providers::WireVersion::Newer {
                    version: "2.2.0".into(),
                    newest_tested: "2.1.352".into(),
                },
            },
            sign_in: providers::WireSignIn::Plan {
                plan: "Claude Pro".into(),
            },
            models: vec![providers::WireModel {
                efforts: Vec::new(),
                value: "opus".into(),
                label: "Opus".into(),
                description: None,
                default: false,
            }],
        };
        let message = ServerMessage::Providers {
            providers: vec![claude],
        };
        let json = r#"{"type":"providers","providers":[{"provider":"claude","checking":false,"checked_at_ms":1000,"program":{"state":"found","path":"C:/claude.exe","found_by":"install_folder","version":{"status":"newer","version":"2.2.0","newest_tested":"2.1.352"}},"sign_in":{"state":"plan","plan":"Claude Pro"},"models":[{"value":"opus","label":"Opus","description":null,"default":false}]}]}"#;
        assert_eq!(serde_json::to_string(&message).unwrap(), json);
        assert_eq!(
            serde_json::from_str::<ServerMessage>(json).unwrap(),
            message
        );
        // A status from before models were sent still reads, with none.
        let without: providers::WireProviderStatus = serde_json::from_str(
            r#"{"provider":"claude","checking":false,"checked_at_ms":null,"program":{"state":"unchecked"},"sign_in":{"state":"unknown"}}"#,
        )
        .unwrap();
        assert!(without.models.is_empty());
        let missing = providers::WireProgram::Missing {
            reason: providers::WireMissing::NotAtPath,
            path: Some("D:/tools/claude.exe".into()),
        };
        assert_eq!(
            serde_json::to_string(&missing).unwrap(),
            r#"{"state":"missing","reason":"not_at_path","path":"D:/tools/claude.exe"}"#
        );
    }

    #[test]
    fn transcript_wire_format_is_stable() {
        use transcript::*;
        assert_eq!(
            serde_json::to_string(&ClientMessage::WatchTranscript {
                thread_id: Some(ThreadId::new(4))
            })
            .unwrap(),
            r#"{"type":"watch_transcript","thread_id":4}"#
        );
        assert_eq!(
            serde_json::to_string(&ClientMessage::ReadTranscript {
                thread_id: ThreadId::new(4),
                before: 17
            })
            .unwrap(),
            r#"{"type":"read_transcript","thread_id":4,"before":17}"#
        );
        let page = ServerMessage::TranscriptPage {
            thread_id: ThreadId::new(4),
            before: None,
            seq: 30,
            turns: vec![WireTurn {
                header: WireTurnHeader {
                    attachments: Vec::new(),
                    turn: 2,
                    prompt: Some("run the tests".into()),
                    started_at_ms: 1_000,
                    ending: Some(WireTurnEnding {
                        model: None,
                        outcome: WireTurnOutcome::Interrupted { by_user: true },
                        ended_at_ms: 2_000,
                        usage: None,
                    }),
                },
                entries: vec![
                    WireEntry::Thinking {
                        text: None,
                        duration_ms: Some(8_000),
                    },
                    WireEntry::Tool(WireToolCall {
                        started_at_ms: None,
                        detail: None,
                        tests: None,
                        id: "toolu_1".into(),
                        tool: "Bash".into(),
                        tool_kind: WireToolKind::Command,
                        target: "cargo test".into(),
                        change: None,
                        status: Some(WireToolStatus::Stopped),
                        output: None,
                        background: false,
                    }),
                ],
            }],
            earlier: Some(12),
        };
        let json = r#"{"type":"transcript_page","thread_id":4,"seq":30,"turns":[{"turn":2,"prompt":"run the tests","started_at_ms":1000,"ending":{"outcome":{"kind":"interrupted","by_user":true},"ended_at_ms":2000},"entries":[{"kind":"thinking","duration_ms":8000},{"kind":"tool","id":"toolu_1","tool":"Bash","tool_kind":"command","target":"cargo test","status":"stopped"}]}],"earlier":12}"#;
        assert_eq!(serde_json::to_string(&page).unwrap(), json);
        assert_eq!(serde_json::from_str::<ServerMessage>(json).unwrap(), page);
        let changed = ServerMessage::TranscriptChanged {
            thread_id: ThreadId::new(4),
            seq: 31,
            change: Box::new(TranscriptChange {
                turn: WireTurnHeader {
                    attachments: Vec::new(),
                    turn: 3,
                    prompt: None,
                    started_at_ms: 3_000,
                    ending: None,
                },
                entry: Some(WireEntryAt {
                    index: 0,
                    entry: WireEntry::Text { text: "hi".into() },
                }),
            }),
        };
        let json = r#"{"type":"transcript_changed","thread_id":4,"seq":31,"turn":{"turn":3,"started_at_ms":3000},"entry":{"index":0,"entry":{"kind":"text","text":"hi"}}}"#;
        assert_eq!(serde_json::to_string(&changed).unwrap(), json);
        assert_eq!(
            serde_json::from_str::<ServerMessage>(json).unwrap(),
            changed
        );
        let streaming = ServerMessage::TranscriptStreaming {
            thread_id: ThreadId::new(4),
            turn: 3,
            streaming: Some(WireStreaming {
                thinking: false,
                text: "Hel".into(),
            }),
        };
        let json = r#"{"type":"transcript_streaming","thread_id":4,"turn":3,"streaming":{"thinking":false,"text":"Hel"}}"#;
        assert_eq!(serde_json::to_string(&streaming).unwrap(), json);
    }

    #[test]
    fn tasks_wire_format_is_stable() {
        use transcript::*;
        let round_trip = |message: ServerMessage, json: &str| {
            assert_eq!(serde_json::to_string(&message).unwrap(), json);
            assert_eq!(
                serde_json::from_str::<ServerMessage>(json).unwrap(),
                message
            );
        };
        assert_eq!(
            serde_json::to_string(&ClientMessage::WatchSubagent {
                thread_id: ThreadId::new(4),
                task_id: Some("k1".into()),
            })
            .unwrap(),
            r#"{"type":"watch_subagent","thread_id":4,"task_id":"k1"}"#
        );
        let running = WireTask {
            model: None,
            workflow_name: None,
            task_id: "k1".into(),
            kind: WireTaskKind::Subagent,
            tool_call: Some("toolu_1".into()),
            description: "Audit routes/reports".into(),
            agent_type: Some("general-purpose".into()),
            background: false,
            turn: 2,
            status: None,
            started_at_ms: Some(1_000),
            ended_at_ms: None,
            duration_ms: None,
            tool_uses: 1,
            tokens: None,
            activity: Some(WireTaskActivity {
                tool: "Read".into(),
                tool_kind: WireToolKind::Read,
                target: "src/routes/reports.ts".into(),
            }),
        };
        round_trip(
            ServerMessage::Tasks {
                thread_id: ThreadId::new(4),
                seq: 30,
                tasks: vec![running.clone()],
            },
            r#"{"type":"tasks","thread_id":4,"seq":30,"tasks":[{"task_id":"k1","kind":"subagent","tool_call":"toolu_1","description":"Audit routes/reports","agent_type":"general-purpose","turn":2,"started_at_ms":1000,"tool_uses":1,"activity":{"tool":"Read","tool_kind":"read","target":"src/routes/reports.ts"}}]}"#,
        );
        round_trip(
            ServerMessage::TaskChanged {
                thread_id: ThreadId::new(4),
                seq: 31,
                task: Box::new(WireTask {
                    model: None,
                    workflow_name: None,
                    task_id: "b1".into(),
                    kind: WireTaskKind::Command,
                    tool_call: None,
                    description: "pnpm dev".into(),
                    agent_type: None,
                    background: true,
                    turn: 2,
                    status: Some(WireTaskStatus::Failed),
                    started_at_ms: Some(1_000),
                    ended_at_ms: Some(3_000),
                    duration_ms: Some(2_000),
                    tool_uses: 0,
                    tokens: None,
                    activity: None,
                }),
            },
            r#"{"type":"task_changed","thread_id":4,"seq":31,"task":{"task_id":"b1","kind":"command","description":"pnpm dev","background":true,"turn":2,"status":"failed","started_at_ms":1000,"ended_at_ms":3000,"duration_ms":2000}}"#,
        );
        round_trip(
            ServerMessage::TaskChanged {
                thread_id: ThreadId::new(4),
                seq: 32,
                task: Box::new(WireTask {
                    model: Some("Haiku 5.5".into()),
                    ..running
                }),
            },
            r#"{"type":"task_changed","thread_id":4,"seq":32,"task":{"task_id":"k1","kind":"subagent","tool_call":"toolu_1","description":"Audit routes/reports","agent_type":"general-purpose","model":"Haiku 5.5","turn":2,"started_at_ms":1000,"tool_uses":1,"activity":{"tool":"Read","tool_kind":"read","target":"src/routes/reports.ts"}}}"#,
        );
        round_trip(
            ServerMessage::TaskChanged {
                thread_id: ThreadId::new(4),
                seq: 32,
                task: Box::new(WireTask {
                    tool_call: None,
                    task_id: "w1".into(),
                    kind: WireTaskKind::Workflow,
                    description: "Run two agents".into(),
                    agent_type: None,
                    model: None,
                    workflow_name: Some("red-blue".into()),
                    background: true,
                    turn: 2,
                    status: None,
                    started_at_ms: Some(1_000),
                    ended_at_ms: None,
                    duration_ms: None,
                    tool_uses: 0,
                    tokens: None,
                    activity: None,
                }),
            },
            r#"{"type":"task_changed","thread_id":4,"seq":32,"task":{"task_id":"w1","kind":"workflow","description":"Run two agents","workflow_name":"red-blue","background":true,"turn":2,"started_at_ms":1000}}"#,
        );
        round_trip(
            ServerMessage::SubagentTranscript {
                thread_id: ThreadId::new(4),
                task_id: "k1".into(),
                seq: 32,
                prompt: Some("Check export.ts".into()),
                entries: vec![WireEntry::Text { text: "2".into() }],
            },
            r#"{"type":"subagent_transcript","thread_id":4,"task_id":"k1","seq":32,"prompt":"Check export.ts","entries":[{"kind":"text","text":"2"}]}"#,
        );
        round_trip(
            ServerMessage::SubagentChanged {
                thread_id: ThreadId::new(4),
                task_id: "k1".into(),
                seq: 33,
                entry: Box::new(WireEntryAt {
                    index: 1,
                    entry: WireEntry::Text { text: "3".into() },
                }),
            },
            r#"{"type":"subagent_changed","thread_id":4,"task_id":"k1","seq":33,"entry":{"index":1,"entry":{"kind":"text","text":"3"}}}"#,
        );
    }

    /// A request says what always allowing it grants, the answer is a
    /// word, and a thread with a mode of its own says which.
    #[test]
    fn always_allow_and_a_threads_own_mode_wire_format() {
        let rules = WireApproval {
            asked_by: None,
            request_id: "r1".into(),
            tool: "Bash".into(),
            subject: "cargo test -p api".into(),
            description: None,
            tool_call: None,
            kind: WireRequestKind::Tool,
            always: Some(WireAlwaysAllow::Rules {
                label: "cargo test".into(),
            }),
            requested_at_ms: 5,
        };
        let json = r#"{"request_id":"r1","tool":"Bash","subject":"cargo test -p api","always":{"grant":"rules","label":"cargo test"},"requested_at_ms":5}"#;
        assert_eq!(serde_json::to_string(&rules).unwrap(), json);
        assert_eq!(serde_json::from_str::<WireApproval>(json).unwrap(), rules);
        assert_eq!(
            serde_json::to_string(&WireAlwaysAllow::AcceptEdits).unwrap(),
            r#"{"grant":"accept_edits"}"#
        );
        assert_eq!(
            serde_json::to_string(&WireApprovalDecision::AllowAlways).unwrap(),
            r#""allow_always""#
        );
        let thread = WireThread {
            ended_turn: None,
            created_by: None,
            context: None,
            effort: None,
            model: None,
            thread_id: ThreadId::new(7),
            project_id: None,
            title: "t".into(),
            created_at_ms: 0,
            archived_at_ms: None,
            status: WireThreadStatus::Idle,
            approvals: Vec::new(),
            queue: Vec::new(),
            queue_paused: false,
            auto_resume: None,
            retry_turns: Vec::new(),
            permission_mode: Some(WirePermissionMode::AcceptEdits),
            worktree: None,
            git: None,
            seed: None,
            terminal: None,
        };
        let json = r#"{"thread_id":7,"project_id":null,"title":"t","created_at_ms":0,"archived_at_ms":null,"permission_mode":"accept_edits"}"#;
        assert_eq!(serde_json::to_string(&thread).unwrap(), json);
        assert_eq!(serde_json::from_str::<WireThread>(json).unwrap(), thread);
    }

    #[test]
    fn git_status_is_tagged_by_state_and_leaves_out_what_is_empty() {
        use git::{WireChangeKind, WireChangedFile, WireGitStatus, WireRepoStatus, WireUpstream};
        let status = ServerMessage::GitStatus {
            thread_id: ThreadId::new(3),
            status: WireGitStatus::Repository(WireRepoStatus {
                branch: Some("oneiric/thread-3".into()),
                upstream: Some(WireUpstream {
                    name: "origin/main".into(),
                    ahead: 2,
                    behind: 0,
                    gone: false,
                }),
                files: vec![
                    WireChangedFile {
                        path: "src/new.rs".into(),
                        from: None,
                        kind: WireChangeKind::Untracked,
                        added: Some(12),
                        removed: Some(0),
                        staging: git::WireStaging::Staged,
                    },
                    WireChangedFile {
                        path: "logo.png".into(),
                        from: Some("old.png".into()),
                        kind: WireChangeKind::Renamed,
                        added: None,
                        removed: None,
                        staging: git::WireStaging::Unstaged,
                    },
                ],
                omitted: 0,
                default_branch: None,
                has_remote: false,
                last_commit: Some(git::WireCommit {
                    sha: "e52aa13".into(),
                    subject: "Rate-limit /api/export".into(),
                    has_parent: true,
                }),
                commits: None,
                commits_unavailable: None,
            }),
        };
        let json = r#"{"type":"git_status","thread_id":3,"status":{"state":"repository","branch":"oneiric/thread-3","upstream":{"name":"origin/main","ahead":2,"behind":0},"files":[{"path":"src/new.rs","kind":"untracked","added":12,"removed":0,"staging":"staged"},{"path":"logo.png","from":"old.png","kind":"renamed"}],"last_commit":{"sha":"e52aa13","subject":"Rate-limit /api/export","has_parent":true}}}"#;
        assert_eq!(serde_json::to_string(&status).unwrap(), json);
        assert_eq!(serde_json::from_str::<ServerMessage>(json).unwrap(), status);
        assert_eq!(
            serde_json::to_string(&WireGitStatus::NotARepository).unwrap(),
            r#"{"state":"not_a_repository"}"#
        );
        assert_eq!(
            serde_json::to_string(&ClientMessage::RefreshGitStatus).unwrap(),
            r#"{"type":"refresh_git_status"}"#
        );
        assert_eq!(
            serde_json::to_string(&ClientMessage::StageFiles {
                thread_id: ThreadId::new(3),
                paths: vec!["src/new.rs".into()],
                staged: true,
            })
            .unwrap(),
            r#"{"type":"stage_files","thread_id":3,"paths":["src/new.rs"],"staged":true}"#
        );
    }

    #[test]
    fn branch_commits_say_who_made_each_and_leave_out_what_is_empty() {
        use git::{WireBranchCommits, WireCommitAuthor, WireHistoryCommit};
        let commits = WireBranchCommits {
            local: vec![WireHistoryCommit {
                sha: "e7f0c21aa".into(),
                short_sha: "e7f0c21".into(),
                subject: "Remove unused import".into(),
                author: WireCommitAuthor::Claude,
                committed_at_ms: 5,
            }],
            remote: vec![WireHistoryCommit {
                sha: "8d2b771bb".into(),
                short_sha: "8d2b771".into(),
                subject: "Wire limiter".into(),
                author: WireCommitAuthor::Other { name: "Ada".into() },
                committed_at_ms: 4,
            }],
            more: false,
            user_name: None,
        };
        let json = r#"{"local":[{"sha":"e7f0c21aa","short_sha":"e7f0c21","subject":"Remove unused import","author":{"kind":"claude"},"committed_at_ms":5}],"remote":[{"sha":"8d2b771bb","short_sha":"8d2b771","subject":"Wire limiter","author":{"kind":"other","name":"Ada"},"committed_at_ms":4}]}"#;
        assert_eq!(serde_json::to_string(&commits).unwrap(), json);
        assert_eq!(
            serde_json::from_str::<WireBranchCommits>(json).unwrap(),
            commits
        );
        assert_eq!(
            serde_json::from_str::<WireBranchCommits>("{}").unwrap(),
            WireBranchCommits {
                local: Vec::new(),
                remote: Vec::new(),
                more: false,
                user_name: None,
            }
        );
    }
}
