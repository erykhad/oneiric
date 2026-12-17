//! What happened: [`Event`]s, committed facts that are never rejected, and
//! the [`Subject`] each one changes.

use crate::{ProjectId, ProjectRoot, ThreadId, Timestamp};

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
            | Self::ThreadDeleted { thread_id } => Subject::Thread(*thread_id),
        }
    }
}
