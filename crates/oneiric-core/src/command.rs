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
}
