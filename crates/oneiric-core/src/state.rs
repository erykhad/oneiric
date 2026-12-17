//! The projection: [`State`], rebuilt by folding [`Event`]s with
//! [`State::apply`]. Folding never fails; whether an event may happen at
//! all was decided before it was committed.

use std::collections::BTreeMap;

use crate::{Event, ProjectId, ProjectRoot, ThreadId, Timestamp};

/// Projection of all projects and threads, rebuilt by folding events.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct State {
    pub projects: BTreeMap<ProjectId, Project>,
    pub threads: BTreeMap<ThreadId, Thread>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub id: ProjectId,
    pub name: String,
    pub root: ProjectRoot,
    pub created_at: Timestamp,
    /// When it was archived; `None` while it is not. Its threads are
    /// hidden with it.
    pub archived_at: Option<Timestamp>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thread {
    pub id: ThreadId,
    /// The project the thread belongs to, if any.
    pub project_id: Option<ProjectId>,
    pub title: String,
    pub created_at: Timestamp,
    /// When it was archived; `None` while it is not.
    pub archived_at: Option<Timestamp>,
}

impl State {
    pub fn apply(&mut self, event: &Event) {
        match event {
            Event::ProjectCreated {
                project_id,
                name,
                root,
                created_at,
            } => {
                self.projects.insert(
                    *project_id,
                    Project {
                        id: *project_id,
                        name: name.clone(),
                        root: root.clone(),
                        created_at: *created_at,
                        archived_at: None,
                    },
                );
            }
            Event::ProjectRenamed { project_id, name } => {
                if let Some(project) = self.projects.get_mut(project_id) {
                    project.name.clone_from(name);
                }
            }
            Event::ThreadCreated {
                thread_id,
                project_id,
                title,
                created_at,
            } => {
                self.threads.insert(
                    *thread_id,
                    Thread {
                        id: *thread_id,
                        project_id: *project_id,
                        title: title.clone(),
                        created_at: *created_at,
                        archived_at: None,
                    },
                );
            }
            Event::ThreadRenamed { thread_id, title } => {
                if let Some(thread) = self.threads.get_mut(thread_id) {
                    thread.title.clone_from(title);
                }
            }
            Event::ProjectArchived {
                project_id,
                archived_at,
            } => {
                if let Some(project) = self.projects.get_mut(project_id) {
                    project.archived_at = Some(*archived_at);
                }
            }
            Event::ProjectUnarchived { project_id } => {
                if let Some(project) = self.projects.get_mut(project_id) {
                    project.archived_at = None;
                }
            }
            Event::ThreadArchived {
                thread_id,
                archived_at,
            } => {
                if let Some(thread) = self.threads.get_mut(thread_id) {
                    thread.archived_at = Some(*archived_at);
                }
            }
            Event::ThreadUnarchived { thread_id } => {
                if let Some(thread) = self.threads.get_mut(thread_id) {
                    thread.archived_at = None;
                }
            }
        }
    }

    /// The project whose folder is `root`, if any.
    pub(crate) fn project_at(&self, root: &ProjectRoot) -> Option<&Project> {
        self.projects
            .values()
            .find(|project| project.root.same_folder(root))
    }
}
