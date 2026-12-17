//! Ready-made models for the gallery and tests.

use oneiric_protocol::{ProjectId, ThreadId, WireMachine, WireProject, WireThread};

use super::WorkspaceModel;

impl WorkspaceModel {
    /// A model with `count` threads in no project, for the gallery and
    /// tests.
    pub fn fixture(count: u64) -> Self {
        let mut model = Self::default();
        model.connected(false);
        model.set_machine(fixture_machine());
        // Thread 1 changed most recently, so it is first.
        let threads: Vec<WireThread> = (1..=count)
            .map(|id| WireThread {
                thread_id: ThreadId::new(id),
                project_id: None,
                title: format!("Thread {id}: refactor the session state machine"),
                created_at_ms: 0,
                archived_at_ms: None,
            })
            .collect();
        model.show_snapshot(&[], &threads);
        model
    }

    /// A model with two projects, their threads, and a thread in no
    /// project, for the gallery and tests.
    pub fn fixture_with_projects() -> Self {
        let mut model = Self::default();
        model.connected(false);
        model.set_machine(fixture_machine());
        let project = |project_id: u64, name: &str, root: &str| WireProject {
            project_id: ProjectId::new(project_id),
            name: name.into(),
            root: root.into(),
            created_at_ms: 0,
            archived_at_ms: None,
        };
        let thread = |thread_id: u64, project_id: Option<u64>, title: &str| WireThread {
            thread_id: ThreadId::new(thread_id),
            project_id: project_id.map(ProjectId::new),
            title: title.into(),
            created_at_ms: 0,
            archived_at_ms: None,
        };
        model.show_snapshot(
            &[
                project(1, "oneiric", "C:\\work\\oneiric"),
                project(2, "the-zed", "C:\\work\\the-zed"),
            ],
            &[
                thread(4, Some(1), "Projects and threads in the sidebar"),
                thread(3, None, "Draft release notes"),
                thread(2, Some(2), "Read how the sidebar groups threads"),
                thread(1, Some(1), "Refactor the session state machine"),
            ],
        );
        model
    }
}

impl WorkspaceModel {
    /// [`Self::fixture_with_projects`] with an archived project and an
    /// archived thread, the "Archived" group open, for the gallery and
    /// tests.
    pub fn fixture_with_archived() -> Self {
        let mut model = Self::fixture_with_projects();
        model.upsert_project(&WireProject {
            project_id: ProjectId::new(3),
            name: "prototype".into(),
            root: "C:\\work\\prototype".into(),
            created_at_ms: 0,
            archived_at_ms: Some(1),
        });
        model.upsert_thread(&WireThread {
            thread_id: ThreadId::new(5),
            project_id: Some(ProjectId::new(3)),
            title: "Try a webview shell".into(),
            created_at_ms: 0,
            archived_at_ms: None,
        });
        model.upsert_thread(&WireThread {
            thread_id: ThreadId::new(3),
            project_id: None,
            title: "Draft release notes".into(),
            created_at_ms: 0,
            archived_at_ms: Some(1),
        });
        model.toggle_archived();
        model
    }
}

/// The daemon's machine in fixtures: a person and a desktop.
fn fixture_machine() -> WireMachine {
    WireMachine {
        user: "Ada Lovelace".into(),
        host: "ADA-DESKTOP".into(),
    }
}
