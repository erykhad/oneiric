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
use oneiric_protocol::{ServerMessage, WireCommand};
use oneiric_server::test_support::TestDaemon;

/// What the daemon sent, when it is not a reply to a command.
fn message(incoming: Incoming<()>) -> ServerMessage {
    match incoming {
        Incoming::Message(message) => message,
        Incoming::Reply((), reply) => panic!("expected a message, got the reply {reply:?}"),
    }
}

async fn create_thread(daemon: &TestDaemon, title: &str) {
    let command = WireCommand::CreateThread {
        title: title.into(),
        project_id: None,
    };
    assert_eq!(send(daemon, command).await, Reply::Accepted);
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

    client
        .send_command(
            WireCommand::CreateThread {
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
            Incoming::Reply((), reply) => {
                assert_eq!(reply, Reply::Accepted);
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
            assert_eq!((seq, thread.thread_id), (1, 1))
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
        title: "Fix login".into(),
        project_id: Some(1),
    };
    assert_eq!(send(&daemon, thread).await, Reply::Accepted);
    create_thread(&daemon, "loose").await;

    // A folder is one project, and a thread needs a project that exists.
    let Reply::Rejected(reason) = send(&daemon, create_project()).await else {
        panic!("a second project on the same folder was not rejected");
    };
    assert_eq!(reason, format!("{root} is already project project-1"));
    let orphan = WireCommand::CreateThread {
        title: "x".into(),
        project_id: Some(9),
    };
    assert_eq!(
        send(&daemon, orphan).await,
        Reply::Rejected("project project-9 does not exist".into())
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
    assert_eq!(projects, [(1, "oneiric", root.as_str())]);
    let threads: Vec<_> = threads
        .iter()
        .map(|t| (t.title.as_str(), t.project_id))
        .collect();
    assert_eq!(threads, [("loose", None), ("Fix login", Some(1))]);

    // A renamed project keeps its place and comes as a row of its own.
    let rename = WireCommand::RenameProject {
        project_id: 1,
        name: "app".into(),
    };
    assert_eq!(send(&daemon, rename).await, Reply::Accepted);
    match message(client.next_message().await.unwrap()) {
        ServerMessage::ProjectUpserted { seq, project } => {
            assert_eq!(
                (seq, project.project_id, project.name.as_str()),
                (4, 1, "app")
            );
        }
        other => panic!("expected project 1, got {other:?}"),
    }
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
