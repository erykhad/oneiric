//! The one place domain types meet wire types: commands arrive as
//! [`WireCommand`], and what clients show leaves as [`WireProject`] and
//! [`WireThread`] rows. The protocol crate knows nothing of the domain, and
//! the domain nothing of the protocol.

use oneiric_core::{Command, Project, ProjectId, Thread, ThreadId};
use oneiric_engine::Change;
use oneiric_protocol::{ServerMessage, WireCommand, WireProject, WireThread};

pub(crate) fn command(command: WireCommand) -> Command {
    match command {
        WireCommand::CreateProject { root, name } => Command::CreateProject { root, name },
        WireCommand::RenameProject { project_id, name } => Command::RenameProject {
            project_id: ProjectId::new(project_id),
            name,
        },
        WireCommand::CreateThread { title, project_id } => Command::CreateThread {
            title,
            project_id: project_id.map(ProjectId::new),
        },
        WireCommand::RenameThread { thread_id, title } => Command::RenameThread {
            thread_id: ThreadId::new(thread_id),
            title,
        },
    }
}

pub(crate) fn project(project: &Project) -> WireProject {
    WireProject {
        project_id: project.id.get(),
        name: project.name.clone(),
        root: project.root.as_str().to_owned(),
        created_at_ms: project.created_at.as_millis(),
    }
}

pub(crate) fn thread(thread: &Thread) -> WireThread {
    WireThread {
        thread_id: thread.id.get(),
        project_id: thread.project_id.map(ProjectId::get),
        title: thread.title.clone(),
        created_at_ms: thread.created_at.as_millis(),
    }
}

pub(crate) fn change(change: &Change) -> ServerMessage {
    match change {
        Change::Snapshot {
            seq,
            projects,
            threads,
        } => ServerMessage::Snapshot {
            seq: *seq,
            projects: projects.iter().map(project).collect(),
            threads: threads.iter().map(thread).collect(),
        },
        Change::ProjectUpserted { seq, project: row } => ServerMessage::ProjectUpserted {
            seq: *seq,
            project: project(row),
        },
        Change::ThreadUpserted { seq, thread: row } => ServerMessage::ThreadUpserted {
            seq: *seq,
            thread: thread(row),
        },
    }
}

#[cfg(test)]
mod tests {
    use oneiric_core::{ProjectRoot, Timestamp};

    use super::*;

    #[test]
    fn a_thread_leaves_as_its_row() {
        let row = Thread {
            id: ThreadId::new(2),
            project_id: Some(ProjectId::new(4)),
            title: "t".into(),
            created_at: Timestamp::from_millis(5),
        };
        assert_eq!(
            change(&Change::ThreadUpserted {
                seq: 9,
                thread: row
            }),
            ServerMessage::ThreadUpserted {
                seq: 9,
                thread: WireThread {
                    thread_id: 2,
                    project_id: Some(4),
                    title: "t".into(),
                    created_at_ms: 5,
                },
            }
        );
    }

    #[test]
    fn a_project_leaves_as_its_row() {
        let row = Project {
            id: ProjectId::new(4),
            name: "oneiric".into(),
            root: ProjectRoot::from_stored("/work/oneiric".into()),
            created_at: Timestamp::from_millis(5),
        };
        assert_eq!(
            change(&Change::ProjectUpserted {
                seq: 3,
                project: row
            }),
            ServerMessage::ProjectUpserted {
                seq: 3,
                project: WireProject {
                    project_id: 4,
                    name: "oneiric".into(),
                    root: "/work/oneiric".into(),
                    created_at_ms: 5,
                },
            }
        );
    }

    #[test]
    fn commands_arrive_as_domain_commands() {
        assert_eq!(
            command(WireCommand::RenameThread {
                thread_id: 3,
                title: "x".into()
            }),
            Command::RenameThread {
                thread_id: ThreadId::new(3),
                title: "x".into()
            }
        );
        assert_eq!(
            command(WireCommand::CreateThread {
                title: "x".into(),
                project_id: Some(2),
            }),
            Command::CreateThread {
                title: "x".into(),
                project_id: Some(ProjectId::new(2)),
            }
        );
    }
}
