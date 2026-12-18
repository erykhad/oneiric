//! What the user asks for: [`Command`]s, which [`crate::decide`] accepts or
//! rejects.

use crate::{ProjectId, ThreadId};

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
    /// Start a thread, in a project or in none.
    CreateThread {
        title: String,
        project_id: Option<ProjectId>,
    },
    RenameThread {
        thread_id: ThreadId,
        title: String,
    },
    /// Hide a project, and its threads with it, until it is unarchived.
    ArchiveProject {
        project_id: ProjectId,
    },
    UnarchiveProject {
        project_id: ProjectId,
    },
    /// Hide a thread until it is unarchived.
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
    DeleteThread {
        thread_id: ThreadId,
    },
    /// Test only and temporary: asks for an [`crate::Effect::Probe`] on
    /// the thread, and commits no event. It exists so the outbox and the
    /// effect worker can be tested before any real effect does, and goes
    /// when the provider adds the first real one.
    #[cfg(feature = "test-support")]
    Probe {
        thread_id: ThreadId,
    },
}
