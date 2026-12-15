//! The connection thread without a window: what it reports, and what happens
//! to commands it cannot deliver.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use oneiric::connection::{self, Update};
use oneiric_protocol::{ServerMessage, WireCommand};
use oneiric_test_support::TestDaemon;
use oneiric_ui::view_model::{ConnectionStatus, NOT_CONNECTED};
use oneiric_ui::views::CommandSink;
use tokio::sync::mpsc::UnboundedReceiver;

async fn next(updates: &mut UnboundedReceiver<Update>) -> Update {
    tokio::time::timeout(Duration::from_secs(10), updates.recv())
        .await
        .expect("timed out waiting for an update")
        .expect("connection thread stopped")
}

fn create(title: &str) -> WireCommand {
    WireCommand::CreateThread {
        title: title.into(),
    }
}

#[tokio::test]
async fn a_command_sent_while_disconnected_is_reported_not_sent() {
    // A port nothing listens on.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut connection = connection::start(format!("ws://127.0.0.1:{port}/ws")).unwrap();
    assert!(matches!(
        next(&mut connection.updates).await,
        Update::Status(ConnectionStatus::Connecting)
    ));

    connection.commands.send(create("lost")).unwrap();

    // Never queued: refused while connecting or while waiting to retry.
    loop {
        match next(&mut connection.updates).await {
            Update::NotSent(reason) => {
                assert_eq!(reason, NOT_CONNECTED);
                break;
            }
            Update::Status(_) => {}
            Update::Message(message) => panic!("unexpected message {message:?}"),
        }
    }
}

#[tokio::test]
async fn commands_reach_the_daemon_and_its_replies_come_back() {
    let daemon = TestDaemon::start().await;
    let mut connection = connection::start(daemon.url()).unwrap();
    loop {
        if let Update::Message(ServerMessage::Welcome { .. }) = next(&mut connection.updates).await
        {
            break;
        }
    }

    connection.commands.send(create("Fix login")).unwrap();

    let mut accepted = false;
    let mut created = false;
    while !(accepted && created) {
        match next(&mut connection.updates).await {
            Update::Message(ServerMessage::Accepted { .. }) => accepted = true,
            Update::Message(ServerMessage::Event { .. }) => created = true,
            other => panic!("unexpected update {other:?}"),
        }
    }
}

#[tokio::test]
async fn dropping_the_receiver_side_reports_the_sink_as_closed() {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let connection = connection::start(format!("ws://127.0.0.1:{port}/ws")).unwrap();
    let commands = connection.commands.clone();
    drop(connection);
    // The thread notices the dropped update receiver and stops; after that
    // the sink refuses instead of queueing into a dead channel.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while commands.send(create("late")).is_ok() {
        assert!(std::time::Instant::now() < deadline, "thread never stopped");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
