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
use oneiric_protocol::settings::{LogLevel, Settings, SettingsProblem};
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
    let (mut client, _) = Client::connect(&daemon.url(), "writer", Resume::LiveOnly)
        .await
        .unwrap();
    client
        .send_command(
            WireCommand::CreateThread {
                title: title.into(),
            },
            (),
        )
        .await
        .unwrap();
    while !matches!(
        client.next_message().await.unwrap(),
        Incoming::Reply((), Reply::Accepted)
    ) {}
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
        .send_command(WireCommand::CreateThread { title: " ".into() }, ())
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
async fn daemon_sends_the_whole_list_from_start() {
    let daemon = TestDaemon::start().await;
    create_thread(&daemon, "one").await;
    create_thread(&daemon, "two").await;

    let (mut client, welcome) = Client::connect(&daemon.url(), "fresh", Resume::FromStart)
        .await
        .unwrap();
    assert!(!welcome.reset);
    match message(client.next_message().await.unwrap()) {
        ServerMessage::ThreadList { seq, threads } => {
            assert_eq!(seq, 2);
            let titles: Vec<&str> = threads.iter().map(|t| t.title.as_str()).collect();
            // Most recently changed first.
            assert_eq!(titles, ["two", "one"]);
        }
        other => panic!("expected the thread list, got {other:?}"),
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
        ServerMessage::ThreadList { seq: 0, threads } => assert!(threads.is_empty()),
        other => panic!("expected the empty thread list, got {other:?}"),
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
        ServerMessage::ThreadList { seq, threads } => assert_eq!((seq, threads.len()), (1, 1)),
        other => panic!("expected the whole thread list, got {other:?}"),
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

fn settings_of(message: ServerMessage) -> (Settings, Vec<SettingsProblem>) {
    match message {
        ServerMessage::Settings { settings, problems } => (settings, problems),
        other => panic!("expected settings, got {other:?}"),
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
    assert_eq!(problems, []);

    std::fs::write(daemon.settings_file(), r#"{ "log": { "level": "loud" } }"#).unwrap();
    let (settings, problems) = settings_of(next_within(&mut client).await);
    assert_eq!(settings, Settings::default());
    let [problem] = &problems[..] else {
        panic!("{problems:?}");
    };
    assert_eq!(problem.key.as_deref(), Some("log.level"));
    assert!(problem.message.contains("loud"), "{problem:?}");

    std::fs::write(daemon.settings_file(), r#"{ "log": { "level": "debug" } }"#).unwrap();
    let (settings, problems) = settings_of(next_within(&mut client).await);
    assert_eq!(settings.log.level, LogLevel::Debug);
    assert_eq!(problems, []);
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
