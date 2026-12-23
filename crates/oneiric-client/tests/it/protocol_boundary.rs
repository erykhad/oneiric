//! Protocol-boundary tests: a real daemon in-process, a real client, real
//! frames. The snapshots record what the daemon sends for each scenario.
//!
//! These assert `oneiric-server`'s and `oneiric-engine`'s behaviour (what
//! the daemon sends, how it resumes) as much as this client's; they live
//! here because they need a client on the other end.

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used)]

use oneiric_client::{Client, Incoming, Reply, Resume};
use oneiric_protocol::settings::{
    LogLevel, ProjectSettings, SettingOverride, SettingStatus, Settings,
};
use oneiric_protocol::{ProjectId, ServerMessage, ThreadId, WireCommand};
use oneiric_server::test_support::TestDaemon;

/// What the daemon sent, when it is not a reply to a command.
fn message(incoming: Incoming<()>) -> ServerMessage {
    match incoming {
        Incoming::Message(message) => message,
        Incoming::Reply((), reply) => panic!("expected a message, got the reply {reply:?}"),
    }
}

/// Create a thread in no project; the reply names it.
async fn create_thread(daemon: &TestDaemon, title: &str) -> ThreadId {
    let command = WireCommand::CreateThread {
        setup: Default::default(),
        issue: None,
        model: None,
        title: title.into(),
        project_id: None,
    };
    match send(daemon, command).await {
        Reply::Created(id) => id,
        reply => panic!("expected the created thread, got {reply:?}"),
    }
}

/// Send `command` from a client of its own and return the daemon's reply.
async fn send(daemon: &TestDaemon, command: WireCommand) -> Reply {
    let (mut client, _) = Client::connect(&daemon.url(), "writer", Resume::LiveOnly)
        .await
        .unwrap();
    client.send_command(command, ()).await.unwrap();
    loop {
        if let Incoming::Reply((), reply) = client.next_message().await.unwrap() {
            return reply;
        }
    }
}

#[tokio::test]
async fn daemon_creates_a_thread_and_streams_its_row() {
    let daemon = TestDaemon::start().await;
    let (mut client, welcome) = Client::connect(&daemon.url(), "test", Resume::LiveOnly)
        .await
        .unwrap();
    assert_eq!(welcome.latest_seq, 0);
    assert!(!welcome.reset);
    // It says where the daemon runs, for the client to show.
    assert!(!welcome.machine.user.is_empty(), "{:?}", welcome.machine);
    assert!(!welcome.machine.host.is_empty(), "{:?}", welcome.machine);

    client
        .send_command(
            WireCommand::CreateThread {
                setup: Default::default(),
                issue: None,
                model: None,
                title: "Fix login".into(),
                project_id: None,
            },
            (),
        )
        .await
        .unwrap();

    // The live event and the reply race.
    let mut event = None;
    let mut accepted = false;
    while event.is_none() || !accepted {
        match client.next_message().await.unwrap() {
            // The reply names the thread it created, so the client that
            // asked can open it.
            Incoming::Reply((), reply) => {
                assert_eq!(reply, Reply::Created(ThreadId::new(1)));
                accepted = true;
            }
            Incoming::Message(message) => event = Some(message),
        }
    }
    insta::assert_json_snapshot!("create_thread", event.unwrap());
}

#[tokio::test]
async fn daemon_rejects_invalid_commands() {
    let daemon = TestDaemon::start().await;
    let (mut client, _) = Client::connect(&daemon.url(), "test", Resume::LiveOnly)
        .await
        .unwrap();
    client
        .send_command(
            WireCommand::CreateThread {
                setup: Default::default(),
                issue: None,
                model: None,
                title: " ".into(),
                project_id: None,
            },
            (),
        )
        .await
        .unwrap();
    assert_eq!(
        client.next_message().await.unwrap(),
        Incoming::Reply((), Reply::Rejected("thread title must not be empty".into()))
    );
}

#[tokio::test]
async fn daemon_sends_what_changed_on_resume() {
    let daemon = TestDaemon::start().await;

    // First client sees thread 1, then disconnects.
    let (mut first, _) = Client::connect(&daemon.url(), "first", Resume::LiveOnly)
        .await
        .unwrap();
    first
        .send_command(
            WireCommand::CreateThread {
                setup: Default::default(),
                issue: None,
                model: None,
                title: "one".into(),
                project_id: None,
            },
            (),
        )
        .await
        .unwrap();
    while !matches!(
        first.next_message().await.unwrap(),
        Incoming::Message(ServerMessage::ThreadUpserted { .. })
    ) {}
    let resume = first.resume_point();
    first.close().await.unwrap();

    // Meanwhile another client creates thread 2.
    create_thread(&daemon, "two").await;

    // The first client reconnects and gets exactly what changed.
    let (mut resumed, welcome) = Client::connect(&daemon.url(), "first", resume)
        .await
        .unwrap();
    assert_eq!(welcome.latest_seq, 2);
    assert!(!welcome.reset);
    insta::assert_json_snapshot!(
        "resume_sends_what_changed",
        message(resumed.next_message().await.unwrap())
    );
    assert_eq!(
        resumed.resume_point(),
        Resume::After {
            log_id: welcome.log_id,
            seq: 2
        }
    );
}

#[tokio::test]
async fn daemon_sends_a_snapshot_from_start() {
    let daemon = TestDaemon::start().await;
    create_thread(&daemon, "one").await;
    create_thread(&daemon, "two").await;

    let (mut client, welcome) = Client::connect(&daemon.url(), "fresh", Resume::FromStart)
        .await
        .unwrap();
    assert!(!welcome.reset);
    match message(client.next_message().await.unwrap()) {
        ServerMessage::Snapshot {
            seq,
            projects,
            threads,
        } => {
            assert_eq!(seq, 2);
            assert!(projects.is_empty());
            let titles: Vec<&str> = threads.iter().map(|t| t.title.as_str()).collect();
            // Most recently changed first.
            assert_eq!(titles, ["two", "one"]);
        }
        other => panic!("expected a snapshot, got {other:?}"),
    }
}

#[tokio::test]
async fn daemon_resets_a_client_that_resumes_beyond_the_log() {
    // E.g. the state directory was wiped, or the last commits were lost.
    let daemon = TestDaemon::start().await;
    let log_id = Client::<()>::connect(&daemon.url(), "probe", Resume::LiveOnly)
        .await
        .unwrap()
        .1
        .log_id;

    let (mut stale, welcome) = Client::connect(
        &daemon.url(),
        "stale",
        Resume::After {
            log_id: log_id.clone(),
            seq: 5,
        },
    )
    .await
    .unwrap();
    assert!(welcome.reset, "a resume point past the log must reset");
    assert_eq!(stale.resume_point(), Resume::After { log_id, seq: 0 });

    match message(stale.next_message().await.unwrap()) {
        ServerMessage::Snapshot {
            seq: 0,
            projects,
            threads,
        } => assert!(projects.is_empty() && threads.is_empty()),
        other => panic!("expected an empty snapshot, got {other:?}"),
    }
    create_thread(&daemon, "after reset").await;
    match message(stale.next_message().await.unwrap()) {
        ServerMessage::ThreadUpserted { seq, thread } => {
            assert_eq!((seq, thread.thread_id), (1, ThreadId::new(1)))
        }
        other => panic!("expected thread 1, got {other:?}"),
    }
}

#[tokio::test]
async fn daemon_resets_a_client_from_another_log() {
    let daemon = TestDaemon::start().await;
    create_thread(&daemon, "one").await;

    let (mut foreign, welcome) = Client::connect(
        &daemon.url(),
        "foreign",
        Resume::After {
            log_id: "some-other-log".into(),
            seq: 1,
        },
    )
    .await
    .unwrap();
    assert!(welcome.reset, "a resume point from another log must reset");
    match message(foreign.next_message().await.unwrap()) {
        ServerMessage::Snapshot { seq, threads, .. } => assert_eq!((seq, threads.len()), (1, 1)),
        other => panic!("expected a snapshot, got {other:?}"),
    }
}

/// A project is a folder on the daemon's machine; threads may belong to it,
/// and a fresh client sees both, each thread with its project.
#[tokio::test]
async fn daemon_keeps_projects_and_their_threads() {
    let daemon = TestDaemon::start().await;
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().join("oneiric");
    let root = root.to_str().unwrap().to_owned();
    let create_project = || WireCommand::CreateProject {
        root: root.clone(),
        name: None,
    };
    assert_eq!(send(&daemon, create_project()).await, Reply::Accepted);
    let thread = WireCommand::CreateThread {
        setup: Default::default(),
        issue: None,
        model: None,
        title: "Fix login".into(),
        project_id: Some(ProjectId::new(1)),
    };
    assert_eq!(
        send(&daemon, thread).await,
        Reply::Created(ThreadId::new(1))
    );
    assert_eq!(create_thread(&daemon, "loose").await, ThreadId::new(2));

    // A folder is one project, and a thread needs a project that exists.
    let Reply::Rejected(reason) = send(&daemon, create_project()).await else {
        panic!("a second project on the same folder was not rejected");
    };
    assert_eq!(reason, format!("{root} is already the project \"oneiric\""));
    let orphan = WireCommand::CreateThread {
        setup: Default::default(),
        issue: None,
        model: None,
        title: "x".into(),
        project_id: Some(ProjectId::new(9)),
    };
    assert_eq!(
        send(&daemon, orphan).await,
        Reply::Rejected("project-9 does not exist".into())
    );

    let (mut client, _) = Client::connect(&daemon.url(), "fresh", Resume::FromStart)
        .await
        .unwrap();
    let ServerMessage::Snapshot {
        seq,
        projects,
        threads,
    } = message(client.next_message().await.unwrap())
    else {
        panic!("expected a snapshot");
    };
    assert_eq!(seq, 3);
    let projects: Vec<_> = projects
        .iter()
        .map(|p| (p.project_id, p.name.as_str(), p.root.as_str()))
        .collect();
    assert_eq!(projects, [(ProjectId::new(1), "oneiric", root.as_str())]);
    let threads: Vec<_> = threads
        .iter()
        .map(|t| (t.title.as_str(), t.project_id))
        .collect();
    assert_eq!(
        threads,
        [("loose", None), ("Fix login", Some(ProjectId::new(1)))]
    );

    // A renamed project keeps its place and comes as a row of its own.
    let rename = WireCommand::RenameProject {
        project_id: ProjectId::new(1),
        name: "app".into(),
    };
    assert_eq!(send(&daemon, rename).await, Reply::Accepted);
    match message(client.next_message().await.unwrap()) {
        ServerMessage::ProjectUpserted { seq, project } => {
            assert_eq!(
                (seq, project.project_id, project.name.as_str()),
                (4, ProjectId::new(1), "app")
            );
        }
        other => panic!("expected project 1, got {other:?}"),
    }
}

/// Unarchiving a thread in an archived project brings the project back
/// with that thread alone: the project's other thread comes archived.
#[tokio::test]
async fn daemon_unarchives_one_thread_of_an_archived_project() {
    let daemon = TestDaemon::start().await;
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().join("oneiric").to_str().unwrap().to_owned();
    let project = WireCommand::CreateProject { root, name: None };
    assert_eq!(send(&daemon, project).await, Reply::Accepted);
    for title in ["opened", "stays hidden"] {
        let thread = WireCommand::CreateThread {
            setup: Default::default(),
            issue: None,
            model: None,
            title: title.into(),
            project_id: Some(ProjectId::new(1)),
        };
        send(&daemon, thread).await;
    }
    let archive = WireCommand::ArchiveProject {
        project_id: ProjectId::new(1),
    };
    assert_eq!(send(&daemon, archive).await, Reply::Accepted);
    let (mut client, _) = Client::connect(&daemon.url(), "watcher", Resume::LiveOnly)
        .await
        .unwrap();

    let unarchive = WireCommand::UnarchiveThread {
        thread_id: ThreadId::new(1),
    };
    assert_eq!(send(&daemon, unarchive).await, Reply::Accepted);
    let (mut project, mut hidden) = (None, None);
    while project.is_none() || hidden.is_none() {
        match message(client.next_message().await.unwrap()) {
            ServerMessage::ProjectUpserted { project: row, .. } => project = Some(row),
            ServerMessage::ThreadUpserted { thread, .. } => {
                assert_eq!(
                    thread.thread_id,
                    ThreadId::new(2),
                    "only the other thread changes"
                );
                hidden = Some(thread);
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(project.unwrap().archived_at_ms, None);
    assert!(hidden.unwrap().archived_at_ms.is_some());
}

/// Archiving changes a row: it comes again with the time it was archived,
/// and without it once unarchived. An archived project takes no new thread.
#[tokio::test]
async fn daemon_archives_and_unarchives_rows() {
    let daemon = TestDaemon::start().await;
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().join("oneiric").to_str().unwrap().to_owned();
    let project = WireCommand::CreateProject { root, name: None };
    assert_eq!(send(&daemon, project).await, Reply::Accepted);
    create_thread(&daemon, "loose").await;
    let (mut client, _) = Client::connect(&daemon.url(), "watcher", Resume::LiveOnly)
        .await
        .unwrap();

    let archive = WireCommand::ArchiveThread {
        thread_id: ThreadId::new(1),
    };
    assert_eq!(send(&daemon, archive.clone()).await, Reply::Accepted);
    let ServerMessage::ThreadUpserted { seq, thread } =
        message(client.next_message().await.unwrap())
    else {
        panic!("expected thread 1");
    };
    assert_eq!((seq, thread.thread_id), (3, ThreadId::new(1)));
    assert!(thread.archived_at_ms.is_some());
    // Again: accepted, and nothing changes, so no row comes.
    assert_eq!(send(&daemon, archive).await, Reply::Accepted);
    let unarchive = WireCommand::UnarchiveThread {
        thread_id: ThreadId::new(1),
    };
    assert_eq!(send(&daemon, unarchive).await, Reply::Accepted);
    let ServerMessage::ThreadUpserted { seq, thread } =
        message(client.next_message().await.unwrap())
    else {
        panic!("expected thread 1");
    };
    assert_eq!((seq, thread.archived_at_ms), (4, None));

    let archive = WireCommand::ArchiveProject {
        project_id: ProjectId::new(1),
    };
    assert_eq!(send(&daemon, archive).await, Reply::Accepted);
    let ServerMessage::ProjectUpserted { project, .. } =
        message(client.next_message().await.unwrap())
    else {
        panic!("expected project 1");
    };
    assert!(project.archived_at_ms.is_some());
    let thread = WireCommand::CreateThread {
        setup: Default::default(),
        issue: None,
        model: None,
        title: "x".into(),
        project_id: Some(ProjectId::new(1)),
    };
    assert_eq!(
        send(&daemon, thread).await,
        Reply::Rejected("the project \"oneiric\" is archived".into())
    );
    let unarchive = WireCommand::UnarchiveProject {
        project_id: ProjectId::new(1),
    };
    assert_eq!(send(&daemon, unarchive).await, Reply::Accepted);
    let ServerMessage::ProjectUpserted { project, .. } =
        message(client.next_message().await.unwrap())
    else {
        panic!("expected project 1");
    };
    assert_eq!(project.archived_at_ms, None);
}

/// Deleting comes as removed rows: a project's threads before it. The
/// delete names the threads the user was shown; one they were not
/// refuses it. A snapshot leaves deleted rows out.
#[tokio::test]
async fn daemon_deletes_rows() {
    let daemon = TestDaemon::start().await;
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().join("oneiric").to_str().unwrap().to_owned();
    let project = WireCommand::CreateProject { root, name: None };
    assert_eq!(send(&daemon, project).await, Reply::Accepted);
    let in_project = WireCommand::CreateThread {
        setup: Default::default(),
        issue: None,
        model: None,
        title: "in it".into(),
        project_id: Some(ProjectId::new(1)),
    };
    assert_eq!(
        send(&daemon, in_project).await,
        Reply::Created(ThreadId::new(1))
    );
    create_thread(&daemon, "loose").await;
    let (mut client, _) = Client::connect(&daemon.url(), "watcher", Resume::LiveOnly)
        .await
        .unwrap();

    let unseen = WireCommand::DeleteProject {
        project_id: ProjectId::new(1),
        thread_ids: vec![],
    };
    assert_eq!(
        send(&daemon, unseen).await,
        Reply::Rejected(
            "the project \"oneiric\" has threads that were not shown when deleting it was confirmed"
                .into()
        )
    );
    let delete = WireCommand::DeleteProject {
        project_id: ProjectId::new(1),
        thread_ids: vec![ThreadId::new(1)],
    };
    assert_eq!(send(&daemon, delete).await, Reply::Accepted);
    assert_eq!(
        message(client.next_message().await.unwrap()),
        ServerMessage::ThreadRemoved {
            seq: 4,
            thread_id: ThreadId::new(1)
        }
    );
    assert_eq!(
        message(client.next_message().await.unwrap()),
        ServerMessage::ProjectRemoved {
            seq: 5,
            project_id: ProjectId::new(1)
        }
    );
    let delete = WireCommand::DeleteThread {
        thread_id: ThreadId::new(2),
    };
    assert_eq!(send(&daemon, delete.clone()).await, Reply::Accepted);
    assert_eq!(
        message(client.next_message().await.unwrap()),
        ServerMessage::ThreadRemoved {
            seq: 6,
            thread_id: ThreadId::new(2)
        }
    );
    // A removal counts towards where the client resumes from.
    assert!(matches!(
        client.resume_point(),
        Resume::After { seq: 6, .. }
    ));
    // Again: accepted, nothing changes.
    assert_eq!(send(&daemon, delete).await, Reply::Accepted);

    let (mut fresh, _) = Client::connect(&daemon.url(), "fresh", Resume::FromStart)
        .await
        .unwrap();
    let ServerMessage::Snapshot {
        projects, threads, ..
    } = message(fresh.next_message().await.unwrap())
    else {
        panic!("expected a snapshot");
    };
    assert!(projects.is_empty() && threads.is_empty());
}

/// A command the state cannot commit is `failed`, not `rejected`: no rule
/// refused it, nothing was committed, and sending it again may work.
#[tokio::test]
async fn daemon_reports_a_write_it_could_not_commit_as_failed() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("state.sqlite");
    drop(oneiric_store::Store::open(&db).unwrap());
    oneiric_store::testing::refuse_appends(&db).unwrap();
    let daemon = TestDaemon::start_with(oneiric_store::Store::open(&db).unwrap()).await;
    let (mut client, _) = Client::connect(&daemon.url(), "test", Resume::LiveOnly)
        .await
        .unwrap();
    client
        .send_command(
            WireCommand::CreateThread {
                setup: Default::default(),
                issue: None,
                model: None,
                title: "Fix login".into(),
                project_id: None,
            },
            (),
        )
        .await
        .unwrap();
    match client.next_message().await.unwrap() {
        Incoming::Reply((), Reply::Failed(reason)) => {
            assert!(reason.contains("broken by a migration"), "{reason}");
        }
        other => panic!("expected failed, got {other:?}"),
    }
}

/// The next message, or a failure after a while instead of a hung test.
async fn next_within(client: &mut Client<()>) -> ServerMessage {
    let next = tokio::time::timeout(std::time::Duration::from_secs(10), client.next_message());
    let incoming = next
        .await
        .unwrap_or_else(|_| panic!("no message within 10 s"));
    message(incoming.unwrap())
}

/// The settings, and every problem: the file's and each setting's.
fn settings_of(message: ServerMessage) -> (Settings, Vec<String>) {
    let (settings, problems, _) = versioned_settings_of(message);
    (settings, problems)
}

/// The status of `log.level` in a settings message.
fn level_status(message: &ServerMessage) -> SettingStatus {
    match message {
        ServerMessage::Settings { status, .. } => status
            .iter()
            .find(|status| status.key == "log.level")
            .cloned()
            .unwrap(),
        other => panic!("expected settings, got {other:?}"),
    }
}

fn versioned_settings_of(message: ServerMessage) -> (Settings, Vec<String>, String) {
    match message {
        ServerMessage::Settings {
            settings,
            problems,
            version,
            status,
            ..
        } => {
            let problems = problems
                .into_iter()
                .chain(status.into_iter().flat_map(|status| status.problems))
                .collect();
            (*settings, problems, version)
        }
        other => panic!("expected settings, got {other:?}"),
    }
}

/// The reply to the one request `client` has in flight, skipping messages.
async fn reply_within(client: &mut Client<()>) -> Reply {
    loop {
        let next = tokio::time::timeout(std::time::Duration::from_secs(10), client.next_message());
        match next
            .await
            .unwrap_or_else(|_| panic!("no reply within 10 s"))
            .unwrap()
        {
            Incoming::Reply((), reply) => return reply,
            Incoming::Message(_) => {}
        }
    }
}

/// The messages before the next reply, and the reply.
async fn until_reply(client: &mut Client<()>) -> (Vec<ServerMessage>, Reply) {
    let mut before = Vec::new();
    loop {
        let next = tokio::time::timeout(std::time::Duration::from_secs(10), client.next_message());
        match next
            .await
            .unwrap_or_else(|_| panic!("no reply within 10 s"))
            .unwrap()
        {
            Incoming::Reply((), reply) => return (before, reply),
            Incoming::Message(message) => before.push(message),
        }
    }
}

#[tokio::test]
async fn a_client_watching_settings_gets_them_now_and_on_every_change() {
    let daemon = TestDaemon::start().await;
    let (mut client, _) = Client::connect(&daemon.url(), "test", Resume::LiveOnly)
        .await
        .unwrap();
    client.watch_settings().await.unwrap();
    let (settings, problems) = settings_of(next_within(&mut client).await);
    assert_eq!(settings, Settings::default());
    assert_eq!(problems, Vec::<String>::new());

    std::fs::write(daemon.settings_file(), r#"{ "log": { "level": "loud" } }"#).unwrap();
    let message = next_within(&mut client).await;
    let status = level_status(&message);
    let (settings, problems) = settings_of(message);
    assert_eq!(settings, Settings::default());
    let [problem] = &status.problems[..] else {
        panic!("{problems:?}");
    };
    assert!(problem.contains("loud"), "{problem:?}");

    std::fs::write(daemon.settings_file(), r#"{ "log": { "level": "debug" } }"#).unwrap();
    let (settings, problems) = settings_of(next_within(&mut client).await);
    assert_eq!(settings.log.level, LogLevel::Debug);
    assert_eq!(problems, Vec::<String>::new());
}

/// The settings of each project in a settings message, and its version.
fn projects_of(message: ServerMessage) -> (Vec<ProjectSettings>, String) {
    match message {
        ServerMessage::Settings {
            projects, version, ..
        } => (projects, version),
        other => panic!("expected settings, got {other:?}"),
    }
}

/// The next settings message, skipping rows and replies.
async fn next_projects(client: &mut Client<()>) -> (Vec<ProjectSettings>, String) {
    let wait = async {
        loop {
            if let Incoming::Message(message @ ServerMessage::Settings { .. }) =
                client.next_message().await.unwrap()
            {
                return projects_of(message);
            }
        }
    };
    let next = tokio::time::timeout(std::time::Duration::from_secs(10), wait);
    next.await
        .unwrap_or_else(|_| panic!("no settings within 10 s"))
}

/// A client is told what applies in each project, already put together:
/// for a new project at once, and after a write for one.
#[tokio::test]
async fn a_project_has_settings_of_its_own_over_the_users() {
    let daemon = TestDaemon::start().await;
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().to_str().unwrap().replace('\\', "/");
    let before = serde_json::json!({
        "git": { "setupScript": "npm ci" },
        "projects": {
            folder: { "log": { "level": "debug" }, "terminal": { "env": { "A": "a" } } },
            "/no/such/project": { "git": 3 },
        },
    });
    std::fs::write(daemon.settings_file(), before.to_string()).unwrap();
    daemon
        .until_settings(|settings| settings.git.setup_script.is_some())
        .await;
    let (mut client, _) = Client::connect(&daemon.url(), "test", Resume::LiveOnly)
        .await
        .unwrap();
    client.watch_settings().await.unwrap();
    let message = next_within(&mut client).await;
    // An entry for a folder that is no project is nobody's problem.
    assert_eq!(settings_of(message.clone()).1, Vec::<String>::new());
    assert_eq!(projects_of(message).0, []);

    let create = WireCommand::CreateProject {
        root: root.path().to_str().unwrap().to_owned(),
        name: None,
    };
    client.send_command(create, ()).await.unwrap();
    let (projects, version) = next_projects(&mut client).await;
    let [project] = &projects[..] else {
        panic!("{projects:?}");
    };
    let id = ProjectId::new(1);
    assert_eq!(project.project_id, id);
    let script = |project: &ProjectSettings| project.settings.git.setup_script.clone();
    assert_eq!(script(project).as_deref(), Some("npm ci"));
    assert_eq!(project.own_variables, ["A"]);
    let status = |project: &ProjectSettings, key: &str| {
        let status = project.status.iter().find(|status| status.key == key);
        status.unwrap().clone()
    };
    assert!(!status(project, "git.setupScript").set_in_file);
    let level = status(project, "log.level");
    assert!(!level.set_in_file);
    assert!(
        level.problems[0].contains("applies to every project"),
        "{level:?}"
    );

    // Written for the project alone, into the entry the file has.
    let write = |value: &str| serde_json::Value::from(value);
    client
        .send_setting(Some(id), "git.setupScript", write("pnpm i"), version, ())
        .await
        .unwrap();
    let (sent, reply) = until_reply(&mut client).await;
    assert_eq!(reply, Reply::Accepted);
    let message = sent.into_iter().next_back().unwrap();
    let users = settings_of(message.clone()).0;
    assert_eq!(users.git.setup_script.as_deref(), Some("npm ci"));
    let (projects, version) = projects_of(message);
    assert_eq!(script(&projects[0]).as_deref(), Some("pnpm i"));
    assert!(status(&projects[0], "git.setupScript").set_in_file);
    let file = std::fs::read_to_string(daemon.settings_file()).unwrap();
    assert_eq!(entries(&file), 2, "{file}");

    // And back to the user's.
    client
        .reset_setting(Some(id), "git.setupScript", version, ())
        .await
        .unwrap();
    let (sent, reply) = until_reply(&mut client).await;
    assert_eq!(reply, Reply::Accepted);
    let (projects, _) = projects_of(sent.into_iter().next_back().unwrap());
    assert_eq!(script(&projects[0]).as_deref(), Some("npm ci"));
}

/// How many projects' entries the settings file `text` has.
fn entries(text: &str) -> usize {
    let file: serde_json::Value = serde_json::from_str(text).unwrap();
    file["projects"].as_object().unwrap().len()
}

#[tokio::test]
async fn a_write_for_a_project_that_cannot_be_is_rejected() {
    let daemon = TestDaemon::start().await;
    let root = tempfile::tempdir().unwrap();
    let (mut client, _) = Client::connect(&daemon.url(), "test", Resume::LiveOnly)
        .await
        .unwrap();
    let create = WireCommand::CreateProject {
        root: root.path().to_str().unwrap().to_owned(),
        name: None,
    };
    client.send_command(create, ()).await.unwrap();
    assert_eq!(reply_within(&mut client).await, Reply::Accepted);
    for (project, setting, says) in [
        (1, "log.level", "applies to every project"),
        (2, "git.setupScript", "the project does not exist"),
    ] {
        client
            .send_setting(
                Some(ProjectId::new(project)),
                setting,
                "debug".into(),
                String::new(),
                (),
            )
            .await
            .unwrap();
        match reply_within(&mut client).await {
            Reply::Rejected(reason) => assert!(reason.contains(says), "{reason}"),
            other => panic!("{setting}: {other:?}"),
        }
    }
    assert!(!daemon.settings_file().exists());
}

#[tokio::test]
async fn a_client_that_does_not_watch_settings_gets_none() {
    let daemon = TestDaemon::start().await;
    let (mut client, _) = Client::connect(&daemon.url(), "test", Resume::LiveOnly)
        .await
        .unwrap();
    std::fs::write(daemon.settings_file(), r#"{ "log": { "level": "debug" } }"#).unwrap();
    // Long enough for the daemon to have read the change.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    create_thread(&daemon, "after").await;
    assert!(matches!(
        next_within(&mut client).await,
        ServerMessage::ThreadUpserted { .. }
    ));
}

#[tokio::test]
async fn a_written_setting_reaches_the_file_and_every_watcher() {
    let daemon = TestDaemon::start().await;
    std::fs::write(
        daemon.settings_file(),
        "{\n  // kept\n  \"log\": { \"level\": \"warn\" }\n}\n",
    )
    .unwrap();
    let (mut watcher, _) = Client::connect(&daemon.url(), "watcher", Resume::LiveOnly)
        .await
        .unwrap();
    watcher.watch_settings().await.unwrap();
    // The daemon may not have read the file yet; it sends it once it has.
    let version = loop {
        let (settings, _, version) = versioned_settings_of(next_within(&mut watcher).await);
        if settings.log.level == LogLevel::Warn {
            break version;
        }
    };

    let (mut writer, _) = Client::connect(&daemon.url(), "writer", Resume::LiveOnly)
        .await
        .unwrap();
    writer
        .send_setting(None, "log.level", "debug".into(), version.clone(), ())
        .await
        .unwrap();
    assert_eq!(reply_within(&mut writer).await, Reply::Accepted);

    let (settings, problems, new_version) = versioned_settings_of(next_within(&mut watcher).await);
    assert_eq!(settings.log.level, LogLevel::Debug);
    assert_eq!(problems, Vec::<String>::new());
    assert_ne!(new_version, version);
    let file = std::fs::read_to_string(daemon.settings_file()).unwrap();
    assert!(file.contains("// kept"), "{file}");
}

#[tokio::test]
async fn a_write_the_daemon_cannot_make_is_rejected() {
    let daemon = TestDaemon::start().await;
    let (mut client, _) = Client::connect(&daemon.url(), "test", Resume::LiveOnly)
        .await
        .unwrap();
    // No file: its version is empty.
    for (setting, value, says) in [
        ("log.levle", "debug", "no setting `log.levle`"),
        ("log.level", "loud", "loud"),
    ] {
        client
            .send_setting(None, setting, value.into(), String::new(), ())
            .await
            .unwrap();
        match reply_within(&mut client).await {
            Reply::Rejected(reason) => assert!(reason.contains(says), "{reason}"),
            other => panic!("{setting}={value}: {other:?}"),
        }
    }
    assert!(!daemon.settings_file().exists());
}

#[tokio::test]
async fn a_write_against_an_old_version_is_a_conflict_after_the_settings_as_they_are() {
    let daemon = TestDaemon::start().await;
    let (mut client, _) = Client::connect(&daemon.url(), "test", Resume::LiveOnly)
        .await
        .unwrap();
    client.watch_settings().await.unwrap();
    // The daemon may not have read the file yet; it sends it once it has.
    std::fs::write(daemon.settings_file(), r#"{ "log": { "level": "warn" } }"#).unwrap();
    loop {
        let (settings, _) = settings_of(next_within(&mut client).await);
        if settings.log.level == LogLevel::Warn {
            break;
        }
    }
    client
        .send_setting(None, "log.level", "debug".into(), "stale".into(), ())
        .await
        .unwrap();
    let (before, reply) = until_reply(&mut client).await;
    assert_eq!(reply, Reply::Conflict);
    // Nothing changed, so nothing new came first.
    assert_eq!(before, []);
    let file = std::fs::read_to_string(daemon.settings_file()).unwrap();
    assert!(file.contains("warn"), "{file}");
}

#[tokio::test]
async fn a_reset_removes_the_setting_and_watchers_see_its_default() {
    let daemon = TestDaemon::start().await;
    std::fs::write(
        daemon.settings_file(),
        "{\n  // kept\n  \"log\": { \"level\": \"warn\" }\n}\n",
    )
    .unwrap();
    let (mut client, _) = Client::connect(&daemon.url(), "test", Resume::LiveOnly)
        .await
        .unwrap();
    client.watch_settings().await.unwrap();
    // The daemon may not have read the file yet; it sends it once it has.
    let version = loop {
        let message = next_within(&mut client).await;
        if level_status(&message).set_in_file
            && let ServerMessage::Settings { version, .. } = message
        {
            break version;
        }
    };

    client
        .reset_setting(None, "log.level", version, ())
        .await
        .unwrap();
    // The settings the reset left come before its reply.
    let (before, reply) = until_reply(&mut client).await;
    assert_eq!(reply, Reply::Accepted);
    let [message] = &before[..] else {
        panic!("{before:?}");
    };
    assert!(!level_status(message).set_in_file);
    let (settings, _) = settings_of(message.clone());
    assert_eq!(settings.log.level, LogLevel::Info);
    let file = std::fs::read_to_string(daemon.settings_file()).unwrap();
    assert!(file.contains("// kept"), "{file}");
    assert!(!file.contains("level"), "{file}");
}

#[tokio::test]
async fn a_setting_something_outranks_says_what() {
    let rust_log = SettingOverride {
        source: "RUST_LOG".into(),
        value: "oneiric_server=trace,info".into(),
    };
    let daemon =
        TestDaemon::start_with_overrides(vec![("log.level".into(), rust_log.clone())]).await;
    let (mut client, _) = Client::connect(&daemon.url(), "test", Resume::LiveOnly)
        .await
        .unwrap();
    client.watch_settings().await.unwrap();
    let status = level_status(&next_within(&mut client).await);
    assert_eq!(status.overridden_by, Some(rust_log));
}
