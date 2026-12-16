//! Protocol-boundary tests: a real daemon in-process, a real client, real
//! frames. The snapshots record what the daemon sends for each scenario.

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used)]

use oneiric_client::{Client, Resume};
use oneiric_protocol::{ServerMessage, WireCommand};
use oneiric_test_support::TestDaemon;

async fn create_thread(daemon: &TestDaemon, title: &str) {
    let (mut client, _) = Client::connect(&daemon.url(), "writer", Resume::LiveOnly)
        .await
        .unwrap();
    client
        .send_command(WireCommand::CreateThread {
            title: title.into(),
        })
        .await
        .unwrap();
    while !matches!(
        client.next_message().await.unwrap(),
        ServerMessage::Accepted { .. }
    ) {}
}

#[tokio::test]
async fn daemon_creates_a_thread_and_streams_the_event() {
    let daemon = TestDaemon::start().await;
    let (mut client, welcome) = Client::connect(&daemon.url(), "test", Resume::LiveOnly)
        .await
        .unwrap();
    assert_eq!(welcome.latest_seq, 0);
    assert!(!welcome.reset);

    client
        .send_command(WireCommand::CreateThread {
            title: "Fix login".into(),
        })
        .await
        .unwrap();

    let mut messages = vec![
        client.next_message().await.unwrap(),
        client.next_message().await.unwrap(),
    ];
    // Live event and command reply race; order them for a stable snapshot.
    messages.sort_by_key(|m| matches!(m, ServerMessage::Event { .. }));
    insta::assert_json_snapshot!("create_thread", messages);
}

#[tokio::test]
async fn daemon_rejects_invalid_commands() {
    let daemon = TestDaemon::start().await;
    let (mut client, _) = Client::connect(&daemon.url(), "test", Resume::LiveOnly)
        .await
        .unwrap();
    client
        .send_command(WireCommand::CreateThread { title: " ".into() })
        .await
        .unwrap();
    insta::assert_json_snapshot!("reject_empty_title", client.next_message().await.unwrap());
}

#[tokio::test]
async fn daemon_replays_missed_events_on_resume() {
    let daemon = TestDaemon::start().await;

    // First client sees thread 1, then disconnects.
    let (mut first, _) = Client::connect(&daemon.url(), "first", Resume::LiveOnly)
        .await
        .unwrap();
    first
        .send_command(WireCommand::CreateThread {
            title: "one".into(),
        })
        .await
        .unwrap();
    while !matches!(
        first.next_message().await.unwrap(),
        ServerMessage::Event { .. }
    ) {}
    let resume = first.resume_point();
    first.close().await.unwrap();

    // Meanwhile another client creates thread 2.
    create_thread(&daemon, "two").await;

    // The first client reconnects and gets exactly what it missed.
    let (mut resumed, welcome) = Client::connect(&daemon.url(), "first", resume)
        .await
        .unwrap();
    assert_eq!(welcome.latest_seq, 2);
    assert!(!welcome.reset);
    insta::assert_json_snapshot!(
        "resume_replays_missed",
        resumed.next_message().await.unwrap()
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
async fn daemon_replays_the_whole_log_from_start() {
    let daemon = TestDaemon::start().await;
    create_thread(&daemon, "one").await;
    create_thread(&daemon, "two").await;

    let (mut client, welcome) = Client::connect(&daemon.url(), "fresh", Resume::FromStart)
        .await
        .unwrap();
    assert!(!welcome.reset);
    let seqs = [
        client.next_message().await.unwrap(),
        client.next_message().await.unwrap(),
    ]
    .map(|m| match m {
        ServerMessage::Event { seq, .. } => seq,
        other => panic!("expected an event, got {other:?}"),
    });
    assert_eq!(seqs, [1, 2]);
}

#[tokio::test]
async fn daemon_resets_a_client_that_resumes_beyond_the_log() {
    // E.g. the state directory was wiped, or the last commits were lost.
    let daemon = TestDaemon::start().await;
    let log_id = Client::connect(&daemon.url(), "probe", Resume::LiveOnly)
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

    create_thread(&daemon, "after reset").await;
    match stale.next_message().await.unwrap() {
        ServerMessage::Event { seq, .. } => assert_eq!(seq, 1),
        other => panic!("expected event 1, got {other:?}"),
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
    match foreign.next_message().await.unwrap() {
        ServerMessage::Event { seq, .. } => assert_eq!(seq, 1),
        other => panic!("expected the full log from event 1, got {other:?}"),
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
        .send_command(WireCommand::CreateThread {
            title: "Fix login".into(),
        })
        .await
        .unwrap();
    match client.next_message().await.unwrap() {
        ServerMessage::Failed { reason, .. } => {
            assert!(reason.contains("broken by a migration"), "{reason}");
        }
        other => panic!("expected failed, got {other:?}"),
    }
}
