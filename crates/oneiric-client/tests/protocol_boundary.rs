//! Protocol-boundary tests: a real daemon in-process, a real client, real
//! frames. The snapshots double as golden transcripts for non-Rust clients.

use oneiric_client::Client;
use oneiric_protocol::{ServerMessage, WireCommand};
use oneiric_test_support::TestDaemon;

#[tokio::test]
async fn daemon_creates_a_thread_and_streams_the_event() {
    let daemon = TestDaemon::start().await;
    let (mut client, welcome) = Client::connect(&daemon.url(), "test", None).await.unwrap();
    assert_eq!(welcome.latest_seq, 0);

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
    let (mut client, _) = Client::connect(&daemon.url(), "test", None).await.unwrap();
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
    let (mut first, _) = Client::connect(&daemon.url(), "first", None).await.unwrap();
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
    let resume_from = first.last_seq;
    first.close().await.unwrap();

    // Meanwhile another client creates thread 2.
    let (mut other, _) = Client::connect(&daemon.url(), "other", None).await.unwrap();
    other
        .send_command(WireCommand::CreateThread {
            title: "two".into(),
        })
        .await
        .unwrap();
    while !matches!(
        other.next_message().await.unwrap(),
        ServerMessage::Accepted { .. }
    ) {}

    // The first client reconnects and gets exactly what it missed.
    let (mut resumed, welcome) = Client::connect(&daemon.url(), "first", Some(resume_from))
        .await
        .unwrap();
    assert_eq!(welcome.latest_seq, 2);
    insta::assert_json_snapshot!(
        "resume_replays_missed",
        resumed.next_message().await.unwrap()
    );
    assert_eq!(resumed.last_seq, 2);
}
