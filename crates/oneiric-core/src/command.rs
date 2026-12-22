//! What the user asks for, and what effects report: [`Command`]s, which
//! [`crate::decide`] accepts or rejects.

use crate::{
    ApprovalDecision, ApprovalRequest, GitAction, GitStep, IssueRef, NewThreads, PermissionMode,
    ProjectId, SetupFailure, StartFrom, ThreadId, ThreadSetup, Timestamp, TranscriptItem,
    TurnOutcome, TurnUsage, UserMessage,
};

/// A request to change state. Commands may be rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Add the folder at `root` (an absolute path) as a project, named
    /// `name`, or after the folder when `name` is `None`.
    CreateProject {
        root: String,
        name: Option<String>,
    },
    RenameProject {
        project_id: ProjectId,
        name: String,
    },
    /// Start a thread, in a project or in none, whose provider runs
    /// `model` (`None`: the user's setting). With an `issue` of its
    /// project's repository, the issue goes before its first message;
    /// messages sent before it is read wait in the thread's queue. A
    /// message in `setup` starts its first turn, as
    /// [`Command::SendMessage`] would.
    CreateThread {
        title: String,
        project_id: Option<ProjectId>,
        model: Option<String>,
        issue: Option<IssueRef>,
        setup: ThreadSetup,
    },
    /// The agent of thread `thread_id` asks, in its turn `turn` and tool
    /// call `tool_call`, for new threads (ADR 0026): they are created and
    /// start at once, or, when they are many, the user is asked first, as
    /// request `request_id`.
    CreateThreads {
        thread_id: ThreadId,
        turn: u64,
        request_id: String,
        tool_call: Option<String>,
        asked: NewThreads,
    },
    /// Start a thread in project `project_id` that runs in a git worktree
    /// of its own (ADR 0014), starting from `start` (ADR 0022). Messages
    /// sent before the worktree is ready wait in the thread's queue.
    /// `setup_script` is the setup script the settings give now, to run
    /// once it is made (ADR 0021); the daemon fills it in. `model` and
    /// `setup` are as for [`Command::CreateThread`]; its message waits in
    /// the queue until the worktree is ready.
    CreateThreadInWorktree {
        title: String,
        project_id: ProjectId,
        start: StartFrom,
        setup_script: Option<String>,
        model: Option<String>,
        setup: ThreadSetup,
    },
    /// `git worktree add` made the thread's worktree at `path` (an
    /// absolute path), and the files its `.worktreeinclude` names are
    /// being copied in: what [`crate::Effect::CreateWorktree`] reports
    /// between its steps (ADR 0021). `seed` is what goes before the
    /// thread's first message (an issue, when asked for; ADR 0022).
    StartWorktreeCopy {
        thread_id: ThreadId,
        path: String,
        seed: Option<String>,
    },
    /// Retry the step of setting up the thread's worktree that failed
    /// (ADR 0021): making it, copying files into it, or its setup script,
    /// which is now `setup_script` as the settings give it (the daemon
    /// fills it in). With no script, a failed script is gone past, as by
    /// [`Command::SkipWorktreeSetup`]. Nothing failed, nothing changes.
    RetryWorktree {
        thread_id: ThreadId,
        setup_script: Option<String>,
    },
    /// Go on without the thread's failed setup script (ADR 0021): the
    /// failure is cleared, and the first queued message, if any, is sent.
    /// No failure, nothing changes.
    SkipWorktreeSetup {
        thread_id: ThreadId,
    },
    /// Start a thread whose agent is a program in a terminal rather than a
    /// provider (ADR 0027): `command` runs in the user's shell, or, when
    /// it is empty, the shell alone. In a project it may work in a git
    /// worktree of its own, starting from `worktree` and set up by
    /// `setup_script`, as `CreateThreadInWorktree`'s does.
    CreateTerminalThread {
        title: String,
        project_id: Option<ProjectId>,
        worktree: Option<StartFrom>,
        setup_script: Option<String>,
        command: String,
    },
    /// The thread's worktree is ready at `path` (an absolute path): what
    /// [`crate::Effect::CreateWorktree`] reports. The first queued message,
    /// if any, is sent.
    RecordWorktree {
        thread_id: ThreadId,
        path: String,
    },
    /// The thread's worktree was made at `path` (an absolute path), its
    /// files copied in, and the setup script `script` starts in it: what
    /// [`crate::Effect::CreateWorktree`] reports instead of
    /// [`Command::RecordWorktree`] when there is a script (ADR 0021).
    StartWorktreeSetup {
        thread_id: ThreadId,
        path: String,
        script: String,
    },
    /// The thread's setup script ended, having failed for `failure` if it
    /// did. The worktree is ready either way; the first queued message
    /// is sent if it succeeded.
    EndWorktreeSetup {
        thread_id: ThreadId,
        failure: Option<SetupFailure>,
    },
    /// The thread's worktree could not be made, or the files its
    /// `.worktreeinclude` names could not be copied in, for the reason
    /// `message`. While its setup script runs, the setup failed for that reason
    /// instead (a daemon that stopped meanwhile).
    FailWorktree {
        thread_id: ThreadId,
        message: String,
    },
    RenameThread {
        thread_id: ThreadId,
        title: String,
    },
    /// Run `action` with git in the thread's working folder (ADR 0017):
    /// committing what is staged (every tracked change when nothing is),
    /// with `message` or one a small model
    /// drafts, after moving the changes to a branch of the thread's own
    /// when `new_branch` (for a commit made from the default branch);
    /// pushing; pulling; fetching; or undoing the last commit. One at a
    /// time, and only while no turn runs;
    /// messages sent meanwhile wait in the queue.
    RunGitAction {
        thread_id: ThreadId,
        action: GitAction,
        message: Option<String>,
        new_branch: bool,
    },
    /// A step of the thread's running git action is done: what
    /// [`crate::Effect::RunGitAction`] reports as it goes.
    RecordGitStep {
        thread_id: ThreadId,
        step: GitStep,
    },
    /// The thread's git action ended, having stopped for the reason
    /// `failure` if it did. The first queued message, if any, is sent.
    EndGitAction {
        thread_id: ThreadId,
        failure: Option<String>,
    },
    /// Hide a project, and its threads with it, until it is unarchived.
    ArchiveProject {
        project_id: ProjectId,
    },
    UnarchiveProject {
        project_id: ProjectId,
    },
    /// Hide a thread until it is unarchived, at once. Its queue is
    /// cleared; a running turn goes on, and the thread is fully archived
    /// when it ends, unless the turn waits for an approval (nobody can
    /// answer it now): that is cancelled and the turn stopped, as it is
    /// for an approval asked later.
    ArchiveThread {
        thread_id: ThreadId,
    },
    UnarchiveThread {
        thread_id: ThreadId,
    },
    /// Delete a project and every thread in it. `thread_ids` are the
    /// threads the user was shown when they confirmed it: a thread in the
    /// project that is not among them refuses the delete. The folder is
    /// never touched.
    DeleteProject {
        project_id: ProjectId,
        thread_ids: Vec<ThreadId>,
    },
    /// Delete a thread; its provider process, if one runs, is stopped.
    DeleteThread {
        thread_id: ThreadId,
    },
    /// Send `message` to the thread's provider, starting a turn, or, while a
    /// turn runs, queue it to be sent when the turn completes. Either way
    /// a paused queue resumes.
    SendMessage {
        thread_id: ThreadId,
        message: UserMessage,
    },
    /// Change the text of a queued message.
    EditQueuedMessage {
        thread_id: ThreadId,
        message_id: u64,
        text: String,
    },
    /// Take a message out of the queue unsent. One already gone (sent, or
    /// removed) is accepted with nothing to do.
    RemoveQueuedMessage {
        thread_id: ThreadId,
        message_id: u64,
    },
    /// Send a queued message now ("steering"): at once if no turn runs,
    /// else the running turn is interrupted and the message goes as soon
    /// as it ends. Either way the queue resumes after it.
    SendQueuedMessageNow {
        thread_id: ThreadId,
        message_id: u64,
    },
    /// Take every queued message out unsent (one being sent now stays).
    ClearQueue {
        thread_id: ThreadId,
    },
    /// Answer the thread's pending approval `request_id`. Refused unless
    /// that request is waiting in the thread's running turn.
    ResolveApproval {
        thread_id: ThreadId,
        request_id: String,
        decision: ApprovalDecision,
    },

    /// Choose whether the thread's turns go on by themselves once a plan's
    /// usage limit that stopped them resets: on, off, or `None` to follow
    /// the user's setting. Its provider process, if one runs, is told at
    /// once.
    SetAutoResume {
        thread_id: ThreadId,
        auto_resume: Option<bool>,
    },

    /// Choose the model the thread's provider runs, by the name the
    /// provider gives it, or `None` to follow the user's setting. It takes
    /// effect with the thread's next turn.
    SetThreadModel {
        thread_id: ThreadId,
        model: Option<String>,
    },

    /// Choose how hard the thread's model thinks, by the name the provider
    /// gives the level, or `None` for the provider's own. It takes effect
    /// with the thread's next turn.
    SetThreadEffort {
        thread_id: ThreadId,
        effort: Option<String>,
    },

    /// Choose the permission mode the thread keeps as its own. Its
    /// provider process, if one runs, is switched at once.
    SetPermissionMode {
        thread_id: ThreadId,
        mode: PermissionMode,
    },

    /// The issue the thread starts from was read (or could not be, and is
    /// only named): `text` goes before its first message. What
    /// [`crate::Effect::ReadIssue`] reports. The first queued message, if
    /// any, is sent.
    SeedFirstMessage {
        thread_id: ThreadId,
        text: String,
    },

    /// Stop the thread's running turn: its provider is asked to interrupt
    /// it, and it ends interrupted. Nothing happens if no turn is running.
    StopTurn {
        thread_id: ThreadId,
    },
    /// Stop the thread's task `task_id` alone: its turn, its queue and its
    /// other tasks go on. The task ends as its provider reports it, so
    /// until then it still runs. The core keeps no tasks and does not
    /// judge the id: one that has ended, or whose process is gone, is
    /// nothing to stop.
    StopTask {
        thread_id: ThreadId,
        task_id: String,
    },
    /// Send turn `turn`'s message again, as a new turn: as
    /// [`Command::SendMessage`] sends it, so while a turn runs it is
    /// queued. Refused unless that turn offers it (see
    /// [`crate::Thread::retryable`]); once retried it no longer does.
    RetryTurn {
        thread_id: ThreadId,
        turn: u64,
    },

    // Reported by the provider's executor while a thread's provider runs:
    // what it found out, decided like any command. One about a turn that
    // is not the thread's current one is refused.
    /// The thread's provider session is `session_id`.
    RecordProviderSession {
        thread_id: ThreadId,
        session_id: String,
    },
    /// The provider began a turn by itself (it went on with a background
    /// task that finished); nothing happens if a turn is running.
    StartProviderTurn {
        thread_id: ThreadId,
    },
    /// The turn waits for a usage limit to reset, at `resets_at` if known.
    WaitForUsageLimit {
        thread_id: ThreadId,
        turn: u64,
        resets_at: Option<Timestamp>,
    },
    /// The turn went on after waiting for a usage limit.
    EndUsageLimitWait {
        thread_id: ThreadId,
        turn: u64,
    },
    /// The provider asks whether it may run a tool call; it waits for the
    /// user's answer. Asking again for the same request changes nothing.
    RequestApproval {
        thread_id: ThreadId,
        turn: u64,
        request: ApprovalRequest,
    },
    /// The provider withdrew its request `request_id`: nobody need answer
    /// it. Nothing happens if it is not waiting.
    WithdrawApproval {
        thread_id: ThreadId,
        turn: u64,
        request_id: String,
    },
    /// A finished piece of a turn, for the thread's transcript. With
    /// `turn`, it belongs to that turn, which must be running; with
    /// `None` (a background task that ended while no turn ran), to the
    /// thread's last turn.
    RecordTranscript {
        thread_id: ThreadId,
        turn: Option<u64>,
        item: TranscriptItem,
    },
    /// The provider asked to run `tool` and was told no, for `reason`.
    RecordToolDenied {
        thread_id: ThreadId,
        turn: u64,
        tool: String,
        reason: String,
    },
    /// The turn ended.
    EndTurn {
        thread_id: ThreadId,
        turn: u64,
        outcome: TurnOutcome,
        reply: Option<String>,
        usage: Option<TurnUsage>,
        /// The model that answered, by its full name, if the provider said.
        model: Option<String>,
    },
    /// The thread's provider process ended without saying how its turn
    /// went (the daemon stopped or died while it ran): the running turn,
    /// if any, ends interrupted. What [`crate::Effect::interrupted`] gives
    /// for a turn's effect.
    EndInterruptedTurn {
        thread_id: ThreadId,
    },
    /// A turn snapshot (or dropping a deleted thread's) did not run: the
    /// daemon stopped first. It changes nothing (ADR 0018); what
    /// [`crate::Effect::interrupted`] gives for those effects.
    NoteSnapshotMissed {
        thread_id: ThreadId,
    },
}
