//! What happened: [`Event`]s, committed facts that are never rejected, and
//! the [`Subject`] each one changes.

use crate::{
    ApprovalOutcome, ApprovalRequest, Attachment, CreatedBy, GitAction, GitStep, IssueRef,
    PermissionMode, ProjectId, ProjectRoot, SetupFailure, StartFrom, ThreadId, Timestamp,
    TranscriptItem, TurnOutcome, TurnUsage,
};

/// A fact that happened. Events are never rejected once committed.
///
/// How events are stored is `oneiric-store`'s, and how clients see them is
/// the server's: neither follows these types' shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    ProjectCreated {
        project_id: ProjectId,
        name: String,
        root: ProjectRoot,
        created_at: Timestamp,
    },
    ProjectRenamed {
        project_id: ProjectId,
        name: String,
    },
    ThreadCreated {
        thread_id: ThreadId,
        project_id: Option<ProjectId>,
        title: String,
        created_at: Timestamp,
        /// The agent that created it; `None` for one the user started.
        created_by: Option<CreatedBy>,
    },
    ThreadRenamed {
        thread_id: ThreadId,
        title: String,
    },
    ProjectArchived {
        project_id: ProjectId,
        archived_at: Timestamp,
    },
    ProjectUnarchived {
        project_id: ProjectId,
    },
    ThreadArchived {
        thread_id: ThreadId,
        archived_at: Timestamp,
    },
    ThreadUnarchived {
        thread_id: ThreadId,
    },
    /// The project is gone. Its threads were deleted before it, each by
    /// an event of its own.
    ProjectDeleted {
        project_id: ProjectId,
    },
    ThreadDeleted {
        thread_id: ThreadId,
    },
    /// The thread's own choice of whether a turn a plan's usage limit
    /// stops waits for the limit to reset and goes on: on, off, or `None`
    /// to follow the user's setting (`providers.claude.autoResume`).
    AutoResumeSet {
        thread_id: ThreadId,
        auto_resume: Option<bool>,
    },
    /// The model the thread's provider runs is now `model`, by the name
    /// the provider gives it, or `None` to follow the user's setting
    /// (`providers.claude.model`). It takes effect with its next turn.
    ThreadModelSet {
        thread_id: ThreadId,
        model: Option<String>,
    },
    /// How hard the thread's model thinks is now `effort`, by the name the
    /// provider gives the level, or `None` for the provider's own. It
    /// takes effect with its next turn.
    ThreadEffortSet {
        thread_id: ThreadId,
        effort: Option<String>,
    },
    /// The thread, working in its project's own checkout, starts from
    /// `issue`, which is being read to go before its first message (ADR
    /// 0022): messages wait until [`Event::FirstMessageSeeded`].
    IssueRequested {
        thread_id: ThreadId,
        issue: IssueRef,
    },
    /// The thread's own permission mode is now `mode`: the user picked it,
    /// accepted a plan in it, or chose to always allow edits. Its provider
    /// is switched too, and every later start sets it again.
    PermissionModeSet {
        thread_id: ThreadId,
        mode: PermissionMode,
    },
    /// The thread's turn number `turn` began: with the user's message,
    /// or, with `text: None`, by the provider itself (a background task
    /// it ran finished and it went on with it).
    TurnStarted {
        thread_id: ThreadId,
        turn: u64,
        text: Option<String>,
        /// What the user attached to the message.
        attachments: Vec<Attachment>,
        started_at: Timestamp,
    },
    /// The thread's provider session is now `session_id` (Claude's
    /// `session_id`): the one its next process resumes.
    ProviderSessionStarted {
        thread_id: ThreadId,
        session_id: String,
    },
    /// The turn is waiting for a plan's usage limit to reset, at
    /// `resets_at` if the provider said when.
    UsageLimitWaitStarted {
        thread_id: ThreadId,
        turn: u64,
        resets_at: Option<Timestamp>,
    },
    /// The turn is no longer waiting for a usage limit: it went on.
    UsageLimitWaitEnded {
        thread_id: ThreadId,
        turn: u64,
    },
    /// The provider asked, during the turn, whether it may run a tool
    /// call; the request waits for the user's answer.
    ApprovalRequested {
        thread_id: ThreadId,
        turn: u64,
        request: ApprovalRequest,
        requested_at: Timestamp,
    },
    /// The turn's approval `request_id` no longer waits: the user allowed
    /// or denied it, or it was cancelled (withdrawn, or its turn ended).
    ApprovalResolved {
        thread_id: ThreadId,
        turn: u64,
        request_id: String,
        outcome: ApprovalOutcome,
    },
    /// The provider asked to run `tool` during the turn and was told no at
    /// once, for `reason`, without asking the user (a question or a plan
    /// to accept, which oneiric cannot show yet).
    ToolCallDenied {
        thread_id: ThreadId,
        turn: u64,
        tool: String,
        reason: String,
    },
    /// The user sent `text` while a turn ran: it waits in the thread's
    /// queue as message number `message_id`, and a paused queue resumes.
    MessageQueued {
        thread_id: ThreadId,
        message_id: u64,
        text: String,
        attachments: Vec<Attachment>,
    },
    /// A queued message's text changed.
    QueuedMessageEdited {
        thread_id: ThreadId,
        message_id: u64,
        text: String,
    },
    /// A queued message was taken out unsent.
    QueuedMessageRemoved {
        thread_id: ThreadId,
        message_id: u64,
    },
    /// Every queued message but one being sent now was taken out unsent.
    QueueCleared {
        thread_id: ThreadId,
    },
    /// The user asked to send a queued message now, while a turn ran: it
    /// goes as soon as that turn ends.
    QueuedMessageSteered {
        thread_id: ThreadId,
        message_id: u64,
    },
    /// A queued message left the queue to be sent: the turn it starts
    /// comes next, in the same commit.
    QueuedMessageSent {
        thread_id: ThreadId,
        message_id: u64,
    },
    /// The user asked to stop the turn; the provider was asked to
    /// interrupt it, and it ends when the provider says so.
    TurnStopRequested {
        thread_id: ThreadId,
        turn: u64,
    },
    /// The user retried turn `turn`: its message goes again, as a new
    /// turn or queued, in the same commit, and the turn no longer offers
    /// a retry.
    TurnRetried {
        thread_id: ThreadId,
        turn: u64,
    },
    /// A finished piece of turn `turn` (a reply's text, a thought, a tool
    /// call or its result, a task starting or ending), kept for the
    /// thread's transcript (ADR 0011). Nothing in the projection depends
    /// on it.
    TranscriptRecorded {
        thread_id: ThreadId,
        turn: u64,
        item: TranscriptItem,
    },
    /// The thread asked for a git worktree of its project, on the branch
    /// `branch`, to run in (ADR 0014), starting from `start` (ADR 0022).
    /// It is committed with the thread's [`Event::ThreadCreated`].
    /// `setup_script` is the setup script the settings gave then, to run
    /// once it is made (ADR 0021).
    WorktreeRequested {
        thread_id: ThreadId,
        branch: String,
        start: StartFrom,
        setup_script: Option<String>,
    },
    /// `git worktree add` made the thread's worktree at `path`; the files
    /// its `.worktreeinclude` names are being copied in (ADR 0021).
    WorktreeCopyStarted {
        thread_id: ThreadId,
        path: String,
    },
    /// The user retried the step of setting up the thread's worktree that
    /// failed (ADR 0021): making it, copying files into it, or its setup
    /// script, now `setup_script` as the settings give it.
    WorktreeRetried {
        thread_id: ThreadId,
        setup_script: Option<String>,
    },
    /// The user went on without the thread's failed setup script (ADR
    /// 0021): its failure is cleared and its queue resumes.
    WorktreeSetupSkipped {
        thread_id: ThreadId,
    },
    /// The issue the thread started from was read as `text`: it goes before what the user sends first, in the
    /// thread's first turn (ADR 0022).
    FirstMessageSeeded {
        thread_id: ThreadId,
        text: String,
    },
    /// The thread's agent is a program in a terminal (ADR 0027): `command`,
    /// run in the user's shell, or the shell alone when it is empty. It is
    /// committed with the thread's [`Event::ThreadCreated`].
    TerminalThreadStarted {
        thread_id: ThreadId,
        command: String,
    },
    /// The thread's worktree is ready, at `path`.
    WorktreeCreated {
        thread_id: ThreadId,
        path: String,
    },
    /// The thread's worktree was made at `path`, its files copied in, and
    /// the user's setup script `script` runs in it (ADR 0021). Committed
    /// instead of [`Event::WorktreeCreated`] when there is a script (a
    /// retried script starts with [`Event::WorktreeRetried`] instead);
    /// messages wait until it ends.
    WorktreeSetupStarted {
        thread_id: ThreadId,
        path: String,
        script: String,
    },
    /// The thread's setup script ended: the worktree is ready, with why
    /// the script failed if it did.
    WorktreeSetupEnded {
        thread_id: ThreadId,
        failure: Option<SetupFailure>,
    },
    /// The thread's worktree could not be made, or the files its
    /// `.worktreeinclude` names could not be copied in, for the reason
    /// `message`.
    WorktreeFailed {
        thread_id: ThreadId,
        message: String,
    },
    /// The user started git action `action` in the thread (ADR 0017),
    /// shown in its last turn, `turn` (0 before its first).
    GitActionStarted {
        thread_id: ThreadId,
        turn: u64,
        action: GitAction,
        started_at: Timestamp,
    },
    /// A step of the thread's running git action is done.
    GitStepDone {
        thread_id: ThreadId,
        turn: u64,
        step: GitStep,
    },
    /// The thread's git action ended, having stopped for the reason
    /// `failure` if it did.
    GitActionEnded {
        thread_id: ThreadId,
        turn: u64,
        failure: Option<String>,
    },
    /// The turn ended, with the provider's final reply and what it used
    /// when it said.
    TurnEnded {
        thread_id: ThreadId,
        turn: u64,
        outcome: TurnOutcome,
        reply: Option<String>,
        usage: Option<TurnUsage>,
        /// The model that answered, by its full name, if the provider said.
        model: Option<String>,
        ended_at: Timestamp,
    },
}

/// What an event is about: the one project or thread it changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Subject {
    Project(ProjectId),
    Thread(ThreadId),
}

impl Event {
    /// The project or thread the event changes.
    pub fn subject(&self) -> Subject {
        match self {
            Self::ProjectCreated { project_id, .. }
            | Self::ProjectRenamed { project_id, .. }
            | Self::ProjectArchived { project_id, .. }
            | Self::ProjectUnarchived { project_id }
            | Self::ProjectDeleted { project_id } => Subject::Project(*project_id),
            Self::ThreadCreated { thread_id, .. }
            | Self::ThreadRenamed { thread_id, .. }
            | Self::ThreadArchived { thread_id, .. }
            | Self::ThreadUnarchived { thread_id }
            | Self::ThreadDeleted { thread_id }
            | Self::AutoResumeSet { thread_id, .. }
            | Self::ThreadModelSet { thread_id, .. }
            | Self::ThreadEffortSet { thread_id, .. }
            | Self::IssueRequested { thread_id, .. }
            | Self::PermissionModeSet { thread_id, .. }
            | Self::TurnStarted { thread_id, .. }
            | Self::ProviderSessionStarted { thread_id, .. }
            | Self::UsageLimitWaitStarted { thread_id, .. }
            | Self::UsageLimitWaitEnded { thread_id, .. }
            | Self::ApprovalRequested { thread_id, .. }
            | Self::ApprovalResolved { thread_id, .. }
            | Self::ToolCallDenied { thread_id, .. }
            | Self::TurnStopRequested { thread_id, .. }
            | Self::TurnRetried { thread_id, .. }
            | Self::MessageQueued { thread_id, .. }
            | Self::QueuedMessageEdited { thread_id, .. }
            | Self::QueuedMessageRemoved { thread_id, .. }
            | Self::QueueCleared { thread_id }
            | Self::QueuedMessageSteered { thread_id, .. }
            | Self::QueuedMessageSent { thread_id, .. }
            | Self::TranscriptRecorded { thread_id, .. }
            | Self::WorktreeRequested { thread_id, .. }
            | Self::TerminalThreadStarted { thread_id, .. }
            | Self::WorktreeCreated { thread_id, .. }
            | Self::WorktreeCopyStarted { thread_id, .. }
            | Self::WorktreeRetried { thread_id, .. }
            | Self::WorktreeSetupSkipped { thread_id }
            | Self::WorktreeSetupStarted { thread_id, .. }
            | Self::WorktreeSetupEnded { thread_id, .. }
            | Self::FirstMessageSeeded { thread_id, .. }
            | Self::WorktreeFailed { thread_id, .. }
            | Self::GitActionStarted { thread_id, .. }
            | Self::GitStepDone { thread_id, .. }
            | Self::GitActionEnded { thread_id, .. }
            | Self::TurnEnded { thread_id, .. } => Subject::Thread(*thread_id),
        }
    }
}
