//! What happened: [`Event`]s, committed facts that are never rejected, and
//! the [`Subject`] each one changes.

use crate::{ProjectId, ProjectRoot, ThreadId, Timestamp, TurnOutcome, TurnUsage};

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
    /// The thread's turn number `turn` began: with the user's message,
    /// or, with `text: None`, by the provider itself (a background task
    /// it ran finished and it went on with it).
    TurnStarted {
        thread_id: ThreadId,
        turn: u64,
        text: Option<String>,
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
    /// The provider asked to run `tool` during the turn and was told no,
    /// for `reason` (until approvals exist, every such request is denied).
    ToolCallDenied {
        thread_id: ThreadId,
        turn: u64,
        tool: String,
        reason: String,
    },
    /// The user asked to stop the turn; the provider was asked to
    /// interrupt it, and it ends when the provider says so.
    TurnStopRequested {
        thread_id: ThreadId,
        turn: u64,
    },
    /// The turn ended, with the provider's final reply and what it used
    /// when it said.
    TurnEnded {
        thread_id: ThreadId,
        turn: u64,
        outcome: TurnOutcome,
        reply: Option<String>,
        usage: Option<TurnUsage>,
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
            | Self::TurnStarted { thread_id, .. }
            | Self::ProviderSessionStarted { thread_id, .. }
            | Self::UsageLimitWaitStarted { thread_id, .. }
            | Self::UsageLimitWaitEnded { thread_id, .. }
            | Self::ToolCallDenied { thread_id, .. }
            | Self::TurnStopRequested { thread_id, .. }
            | Self::TurnEnded { thread_id, .. } => Subject::Thread(*thread_id),
        }
    }
}
