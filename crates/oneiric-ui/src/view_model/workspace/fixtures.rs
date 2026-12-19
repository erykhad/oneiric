//! Ready-made models for the gallery and tests.

use oneiric_protocol::{
    ProjectId, ThreadId, WireApproval, WireMachine, WireProject, WireQueuedMessage, WireThread,
    WireThreadStatus,
};

use super::WorkspaceModel;
use crate::clock::unix_now_ms;

/// `minutes` before now, in milliseconds since the Unix epoch, so the
/// gallery shows threads of a realistic age ("4m", "3h", "2d").
fn minutes_ago(minutes: u64) -> u64 {
    unix_now_ms().saturating_sub(minutes * 60_000)
}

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
                created_at_ms: minutes_ago(id * 7),
                archived_at_ms: None,
                status: Default::default(),
                queue: Vec::new(),
                queue_paused: false,
                approvals: Vec::new(),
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
        let thread = |thread_id: u64, project_id: Option<u64>, title: &str, minutes| WireThread {
            thread_id: ThreadId::new(thread_id),
            project_id: project_id.map(ProjectId::new),
            title: title.into(),
            created_at_ms: minutes_ago(minutes),
            archived_at_ms: None,
            status: Default::default(),
            queue: Vec::new(),
            queue_paused: false,
            approvals: Vec::new(),
        };
        model.show_snapshot(
            &[
                project(1, "oneiric", "C:\\work\\oneiric"),
                project(2, "the-zed", "C:\\work\\the-zed"),
            ],
            &[
                thread(4, Some(1), "Projects and threads in the sidebar", 0),
                thread(3, None, "Draft release notes", 4),
                thread(2, Some(2), "Read how the sidebar groups threads", 3 * 60),
                thread(
                    1,
                    Some(1),
                    "Refactor the session state machine",
                    2 * 24 * 60,
                ),
            ],
        );
        model
    }
}

impl WorkspaceModel {
    /// [`Self::fixture_with_projects`] with an archived project and an
    /// archived thread, the archive open, for the gallery and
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
            created_at_ms: minutes_ago(12 * 24 * 60),
            archived_at_ms: None,
            status: Default::default(),
            queue: Vec::new(),
            queue_paused: false,
            approvals: Vec::new(),
        });
        model.upsert_thread(&WireThread {
            thread_id: ThreadId::new(3),
            project_id: None,
            title: "Draft release notes".into(),
            created_at_ms: minutes_ago(4),
            archived_at_ms: Some(1),
            status: Default::default(),
            queue: Vec::new(),
            queue_paused: false,
            approvals: Vec::new(),
        });
        model.toggle_archived();
        model
    }
}

impl WorkspaceModel {
    /// [`Self::fixture_with_projects`] with one thread running a turn (and
    /// selected), one waiting for a usage limit that resets in 2h 14m, one
    /// whose last turn failed and one whose last turn a usage limit
    /// stopped (it resets in 1h 5m), for the gallery and tests.
    pub fn fixture_with_turns() -> Self {
        let mut model = Self::fixture_with_projects();
        let now = unix_now_ms();
        model.upsert_thread(&WireThread {
            thread_id: ThreadId::new(2),
            project_id: Some(ProjectId::new(2)),
            title: "Read how the sidebar groups threads".into(),
            created_at_ms: minutes_ago(3 * 60),
            archived_at_ms: None,
            status: WireThreadStatus::WaitingForUsageLimit {
                resets_at_ms: Some(now + (2 * 60 + 14) * 60_000 + 30_000),
            },
            queue: Vec::new(),
            queue_paused: false,
            approvals: Vec::new(),
        });
        model.upsert_thread(&WireThread {
            thread_id: ThreadId::new(3),
            project_id: None,
            title: "Draft release notes".into(),
            created_at_ms: minutes_ago(4),
            archived_at_ms: None,
            status: WireThreadStatus::UsageLimited {
                resets_at_ms: Some(now + 65 * 60_000 + 30_000),
            },
            queue: Vec::new(),
            queue_paused: false,
            approvals: Vec::new(),
        });
        model.upsert_thread(&WireThread {
            thread_id: ThreadId::new(1),
            project_id: Some(ProjectId::new(1)),
            title: "Refactor the session state machine".into(),
            created_at_ms: minutes_ago(2 * 24 * 60),
            archived_at_ms: None,
            status: WireThreadStatus::Failed,
            queue: Vec::new(),
            queue_paused: false,
            approvals: Vec::new(),
        });
        model.upsert_thread(&WireThread {
            thread_id: ThreadId::new(4),
            project_id: Some(ProjectId::new(1)),
            title: "Projects and threads in the sidebar".into(),
            created_at_ms: minutes_ago(0),
            archived_at_ms: None,
            status: WireThreadStatus::Running,
            queue: Vec::new(),
            queue_paused: false,
            approvals: Vec::new(),
        });
        model.set_now(now);
        model.select_thread(ThreadId::new(4));
        model
    }

    /// [`Self::fixture_with_projects`] with one thread (selected) whose
    /// agent asks to run a command, for the gallery and tests.
    pub fn fixture_with_approval() -> Self {
        let mut model = Self::fixture_with_projects();
        let now = unix_now_ms();
        model.upsert_thread(&WireThread {
            thread_id: ThreadId::new(4),
            project_id: Some(ProjectId::new(1)),
            title: "Projects and threads in the sidebar".into(),
            created_at_ms: minutes_ago(0),
            archived_at_ms: None,
            status: WireThreadStatus::NeedsApproval,
            approvals: vec![WireApproval {
                request_id: "r1".into(),
                tool: "Bash".into(),
                subject: "cargo add gpui-component --features tree-sitter".into(),
                description: Some("Add the component library to oneiric-ui".into()),
                requested_at_ms: now,
            }],
            queue: Vec::new(),
            queue_paused: false,
        });
        model.set_now(now);
        model.select_thread(ThreadId::new(4));
        model
    }
}

impl WorkspaceModel {
    /// [`Self::fixture_with_turns`] with two messages queued on the
    /// selected, running thread (the first on its way if `sending`), or,
    /// if `paused`, that thread stopped with one message left in its
    /// paused queue, for the gallery and tests.
    pub fn fixture_with_queue(sending: bool, paused: bool) -> Self {
        let mut model = Self::fixture_with_turns();
        let queued = |id: u64, text: &str, sending| WireQueuedMessage {
            message_id: id,
            text: text.into(),
            sending,
        };
        let queue = if paused {
            vec![queued(2, "Mount it on /api/reports too", false)]
        } else {
            vec![
                queued(1, "Also add a test for a burst of 20 requests", sending),
                queued(2, "Mount it on /api/reports too", false),
            ]
        };
        model.upsert_thread(&WireThread {
            thread_id: ThreadId::new(4),
            project_id: Some(ProjectId::new(1)),
            title: "Projects and threads in the sidebar".into(),
            created_at_ms: minutes_ago(0),
            archived_at_ms: None,
            status: if paused {
                WireThreadStatus::Idle
            } else {
                WireThreadStatus::Running
            },
            queue,
            queue_paused: paused,
            approvals: Vec::new(),
        });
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
