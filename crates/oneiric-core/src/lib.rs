//! Domain model for oneiric.
//!
//! This crate is the functional core: [`decide`] turns a command into events
//! and [`State::apply`] folds events into state. Nothing here performs IO,
//! spawns tasks or reads the clock; time and fresh IDs arrive through
//! [`DecideContext`].
//!
//! Two kinds of thing live here. A [`Project`] is a folder the user works
//! in, known by its root path; no two projects share a folder. A [`Thread`]
//! is one conversation with a coding agent, and may belong to a project.

mod ids;
mod root;

pub use ids::{ProjectId, ThreadId, Timestamp};

use std::collections::BTreeMap;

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

/// A fact that happened. Events are never rejected once committed.
///
/// How events are stored is `oneiric-store`'s, and how clients see them is
/// the server's: neither follows these types' shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    ProjectCreated {
        project_id: ProjectId,
        name: String,
        /// Normalized: absolute, without trailing separators.
        root: String,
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
            Self::ProjectCreated { project_id, .. } | Self::ProjectRenamed { project_id, .. } => {
                Subject::Project(*project_id)
            }
            Self::ThreadCreated { thread_id, .. } | Self::ThreadRenamed { thread_id, .. } => {
                Subject::Thread(*thread_id)
            }
        }
    }
}

/// Inputs that would otherwise make [`decide`] impure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecideContext {
    pub now: Timestamp,
    pub next_thread_id: ThreadId,
    pub next_project_id: ProjectId,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecideError {
    #[error("thread title must not be empty")]
    EmptyTitle,
    #[error("thread {0} does not exist")]
    UnknownThread(ThreadId),
    #[error("project name must not be empty")]
    EmptyProjectName,
    #[error("project folder must not be empty")]
    EmptyRoot,
    #[error("project folder must be an absolute path, not {0:?}")]
    RelativeRoot(String),
    #[error("{root} is already project {project}")]
    DuplicateRoot { root: String, project: ProjectId },
    #[error("project {0} does not exist")]
    UnknownProject(ProjectId),
}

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
    /// The folder, absolute, without trailing separators.
    pub root: String,
    pub created_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thread {
    pub id: ThreadId,
    /// The project the thread belongs to, if any.
    pub project_id: Option<ProjectId>,
    pub title: String,
    pub created_at: Timestamp,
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
                    },
                );
            }
            Event::ThreadRenamed { thread_id, title } => {
                if let Some(thread) = self.threads.get_mut(thread_id) {
                    thread.title.clone_from(title);
                }
            }
        }
    }

    /// The project whose folder is `root` (normalized), if any.
    fn project_at(&self, root: &str) -> Option<&Project> {
        let key = root::key(root);
        self.projects
            .values()
            .find(|project| root::key(&project.root) == key)
    }
}

/// Decide which events a command produces against the current state.
pub fn decide(
    state: &State,
    command: &Command,
    ctx: DecideContext,
) -> Result<Vec<Event>, DecideError> {
    match command {
        Command::CreateProject { root, name } => {
            let root = root::normalized(root)?;
            if let Some(existing) = state.project_at(&root) {
                return Err(DecideError::DuplicateRoot {
                    root: existing.root.clone(),
                    project: existing.id,
                });
            }
            let name = match name {
                Some(name) => validated_project_name(name)?,
                None => root::default_name(&root),
            };
            Ok(vec![Event::ProjectCreated {
                project_id: ctx.next_project_id,
                name,
                root,
                created_at: ctx.now,
            }])
        }
        Command::RenameProject { project_id, name } => {
            if !state.projects.contains_key(project_id) {
                return Err(DecideError::UnknownProject(*project_id));
            }
            Ok(vec![Event::ProjectRenamed {
                project_id: *project_id,
                name: validated_project_name(name)?,
            }])
        }
        Command::CreateThread { title, project_id } => {
            if let Some(project_id) = project_id
                && !state.projects.contains_key(project_id)
            {
                return Err(DecideError::UnknownProject(*project_id));
            }
            let title = validated_title(title)?;
            Ok(vec![Event::ThreadCreated {
                thread_id: ctx.next_thread_id,
                project_id: *project_id,
                title,
                created_at: ctx.now,
            }])
        }
        Command::RenameThread { thread_id, title } => {
            if !state.threads.contains_key(thread_id) {
                return Err(DecideError::UnknownThread(*thread_id));
            }
            let title = validated_title(title)?;
            Ok(vec![Event::ThreadRenamed {
                thread_id: *thread_id,
                title,
            }])
        }
    }
}

fn validated_title(title: &str) -> Result<String, DecideError> {
    non_empty(title).ok_or(DecideError::EmptyTitle)
}

fn validated_project_name(name: &str) -> Result<String, DecideError> {
    non_empty(name).ok_or(DecideError::EmptyProjectName)
}

/// `text` trimmed, unless nothing is left.
fn non_empty(text: &str) -> Option<String> {
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(id: u64) -> DecideContext {
        DecideContext {
            now: Timestamp::from_millis(1_000),
            next_thread_id: ThreadId::new(id),
            next_project_id: ProjectId::new(id),
        }
    }

    /// An absolute path on the platform the tests run on.
    fn abs(rest: &str) -> String {
        if cfg!(windows) {
            format!("C:\\{}", rest.replace('/', "\\"))
        } else {
            format!("/{rest}")
        }
    }

    /// `state` after `commands`, each decided with the next free ids.
    fn after(commands: &[Command]) -> State {
        let mut state = State::default();
        for (index, command) in commands.iter().enumerate() {
            for event in decide(&state, command, ctx(index as u64 + 1)).unwrap() {
                state.apply(&event);
            }
        }
        state
    }

    fn create_project(root: &str) -> Command {
        Command::CreateProject {
            root: root.into(),
            name: None,
        }
    }

    #[test]
    fn create_thread_emits_created_event_with_trimmed_title() {
        let events = decide(
            &State::default(),
            &Command::CreateThread {
                title: "  Fix login  ".into(),
                project_id: None,
            },
            ctx(7),
        )
        .unwrap();

        assert_eq!(
            events,
            vec![Event::ThreadCreated {
                thread_id: ThreadId::new(7),
                project_id: None,
                title: "Fix login".into(),
                created_at: Timestamp::from_millis(1_000),
            }]
        );
    }

    #[test]
    fn empty_title_is_rejected() {
        let result = decide(
            &State::default(),
            &Command::CreateThread {
                title: "   ".into(),
                project_id: None,
            },
            ctx(1),
        );
        assert_eq!(result, Err(DecideError::EmptyTitle));
    }

    #[test]
    fn renaming_unknown_thread_is_rejected() {
        let result = decide(
            &State::default(),
            &Command::RenameThread {
                thread_id: ThreadId::new(9),
                title: "x".into(),
            },
            ctx(1),
        );
        assert_eq!(result, Err(DecideError::UnknownThread(ThreadId::new(9))));
    }

    #[test]
    fn applying_events_builds_the_projection() {
        let state = after(&[
            Command::CreateThread {
                title: "First".into(),
                project_id: None,
            },
            Command::RenameThread {
                thread_id: ThreadId::new(1),
                title: "Renamed".into(),
            },
        ]);
        assert_eq!(state.threads[&ThreadId::new(1)].title, "Renamed");
    }

    #[test]
    fn a_project_is_named_after_its_folder_unless_named() {
        let events = decide(
            &State::default(),
            &create_project(&format!(" {} ", abs("work/oneiric/"))),
            ctx(3),
        )
        .unwrap();
        assert_eq!(
            events,
            vec![Event::ProjectCreated {
                project_id: ProjectId::new(3),
                name: "oneiric".into(),
                root: abs("work/oneiric"),
                created_at: Timestamp::from_millis(1_000),
            }]
        );
        let named = Command::CreateProject {
            root: abs("work/oneiric"),
            name: Some("  Oneiric app ".into()),
        };
        let [Event::ProjectCreated { ref name, .. }] =
            decide(&State::default(), &named, ctx(1)).unwrap()[..]
        else {
            panic!("expected one ProjectCreated");
        };
        assert_eq!(name, "Oneiric app");
    }

    #[test]
    fn a_project_needs_an_absolute_folder_and_a_name() {
        let refused = |command: Command| decide(&State::default(), &command, ctx(1));
        assert_eq!(
            refused(create_project("oneiric")),
            Err(DecideError::RelativeRoot("oneiric".into()))
        );
        assert_eq!(refused(create_project(" ")), Err(DecideError::EmptyRoot));
        assert_eq!(
            refused(Command::CreateProject {
                root: abs("work"),
                name: Some(" ".into()),
            }),
            Err(DecideError::EmptyProjectName)
        );
    }

    /// No two projects share a folder, however it is spelled.
    #[test]
    fn a_folder_is_one_project() {
        let state = after(&[create_project(&abs("work/oneiric"))]);
        let again = format!("{}/", abs("work/oneiric"));
        assert_eq!(
            decide(&state, &create_project(&again), ctx(2)),
            Err(DecideError::DuplicateRoot {
                root: abs("work/oneiric"),
                project: ProjectId::new(1),
            })
        );
        assert!(decide(&state, &create_project(&abs("work/other")), ctx(2)).is_ok());
    }

    #[test]
    fn a_project_can_be_renamed_but_not_to_nothing() {
        let state = after(&[
            create_project(&abs("work/oneiric")),
            Command::RenameProject {
                project_id: ProjectId::new(1),
                name: " Renamed ".into(),
            },
        ]);
        assert_eq!(state.projects[&ProjectId::new(1)].name, "Renamed");
        let rename = |id: u64, name: &str| Command::RenameProject {
            project_id: ProjectId::new(id),
            name: name.into(),
        };
        assert_eq!(
            decide(&state, &rename(1, ""), ctx(3)),
            Err(DecideError::EmptyProjectName)
        );
        assert_eq!(
            decide(&state, &rename(4, "x"), ctx(3)),
            Err(DecideError::UnknownProject(ProjectId::new(4)))
        );
    }

    #[test]
    fn a_thread_belongs_to_an_existing_project_or_none() {
        let state = after(&[create_project(&abs("work/oneiric"))]);
        let in_project = |id: u64| Command::CreateThread {
            title: "Fix login".into(),
            project_id: Some(ProjectId::new(id)),
        };
        let [Event::ThreadCreated { project_id, .. }] =
            decide(&state, &in_project(1), ctx(2)).unwrap()[..]
        else {
            panic!("expected one ThreadCreated");
        };
        assert_eq!(project_id, Some(ProjectId::new(1)));
        assert_eq!(
            decide(&state, &in_project(2), ctx(2)),
            Err(DecideError::UnknownProject(ProjectId::new(2)))
        );
    }

    #[test]
    fn every_event_names_its_subject() {
        let state = after(&[
            create_project(&abs("work/oneiric")),
            Command::CreateThread {
                title: "t".into(),
                project_id: Some(ProjectId::new(1)),
            },
        ]);
        let thread = &state.threads[&ThreadId::new(2)];
        assert_eq!(thread.project_id, Some(ProjectId::new(1)));
        let renamed = Event::ThreadRenamed {
            thread_id: thread.id,
            title: "x".into(),
        };
        assert_eq!(renamed.subject(), Subject::Thread(ThreadId::new(2)));
        let renamed = Event::ProjectRenamed {
            project_id: ProjectId::new(1),
            name: "x".into(),
        };
        assert_eq!(renamed.subject(), Subject::Project(ProjectId::new(1)));
    }
}
