//! Which project's settings apply (ADR 0028): the settings file knows
//! folders, the engine which of them are projects and which threads are in
//! one.

use oneiric_core::ProjectRoot;
use oneiric_engine::{EngineError, EngineHandle};
use oneiric_protocol::WireCommand;
use oneiric_settings::Loaded;
use tokio::sync::watch;

use crate::wire;

/// The folder of the project whose settings `command` takes something of
/// (the setup script its worktree runs); `None` for a command that takes
/// nothing, or concerns no project.
pub(crate) async fn project_of(
    command: &WireCommand,
    engine: &EngineHandle,
) -> Result<Option<ProjectRoot>, EngineError> {
    match command {
        WireCommand::CreateThreadInWorktree { project_id, .. }
        | WireCommand::CreateTerminalThread {
            project_id: Some(project_id),
            ..
        } => {
            let project_id = wire::project_id_from_wire(*project_id);
            engine.project_root(project_id).await
        }
        WireCommand::RetryWorktreeSetup { thread_id } => {
            let thread_id = wire::thread_id_from_wire(*thread_id);
            engine.project_root_of(thread_id).await
        }
        _ => Ok(None),
    }
}

/// Log what could not be used of the projects' overrides, now and after
/// each change, for as long as `engine` runs. An entry for a folder that is
/// no project is nobody's problem.
pub(crate) fn report(mut changes: watch::Receiver<Loaded>, engine: EngineHandle) {
    tokio::spawn(async move {
        loop {
            let loaded = changes.borrow_and_update().clone();
            let Ok(projects) = engine.project_roots().await else {
                return;
            };
            let entries = projects
                .iter()
                .filter_map(|(_, root)| loaded.overrides_for(root.as_str()));
            for problem in entries.flat_map(|entry| entry.problems()) {
                tracing::warn!("settings: {problem}");
            }
            if changes.changed().await.is_err() {
                return;
            }
        }
    });
}
