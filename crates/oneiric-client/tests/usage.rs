//! Plan usage over the protocol: a real daemon in-process (`TestDaemon`,
//! its usage read from a fake instead of the real `claude`), a real client.
//!
//! These assert `oneiric-server`'s behaviour (what it sends a client that
//! watches the usage) as much as this client's; they live here because they
//! need a client on the other end.

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used)]

use std::time::Duration;

use oneiric_client::{Client, Incoming, Resume};
use oneiric_protocol::usage::{WireProvider, WireUsage, WireUsageStatus, WireUsageWindow};
use oneiric_protocol::{ServerMessage, WireCommand};
use oneiric_server::test_support::{FakeUsage, PlanUsage, PlanWindow, TestDaemon, WindowStatus};

fn plan(percent: f32) -> PlanUsage {
    PlanUsage {
        available: true,
        plan: Some("Claude Pro".into()),
        windows: vec![PlanWindow {
            id: "five_hour".into(),
            label: "Session".into(),
            used_percent: percent,
            resets_at_ms: Some(2_000_000_000_000),
            status: if percent >= 100. {
                WindowStatus::Limited
            } else {
                WindowStatus::Allowed
            },
        }],
    }
}

async fn next_within(client: &mut Client<()>) -> ServerMessage {
    let next = tokio::time::timeout(Duration::from_secs(10), client.next_message());
    let incoming = next
        .await
        .unwrap_or_else(|_| panic!("no message within 10 s"));
    match incoming.unwrap() {
        Incoming::Message(message) => message,
        Incoming::Reply((), reply) => panic!("expected a message, got the reply {reply:?}"),
    }
}

async fn usage_within(client: &mut Client<()>) -> WireUsage {
    match next_within(client).await {
        ServerMessage::Usage(usage) => usage,
        other => panic!("expected the usage, got {other:?}"),
    }
}

#[tokio::test]
async fn a_watching_client_gets_the_usage_and_its_changes() {
    let fake = FakeUsage::new(plan(38.));
    let daemon = TestDaemon::start_with_usage(fake.clone()).await;
    let (mut client, _) = Client::connect(&daemon.url(), "test", Resume::LiveOnly)
        .await
        .unwrap();
    client.watch_usage().await.unwrap();

    let usage = usage_within(&mut client).await;
    assert_eq!(usage.provider, WireProvider::Claude);
    assert!(usage.available);
    assert!(!usage.stale);
    assert_eq!(usage.plan.as_deref(), Some("Claude Pro"));
    assert_eq!(
        usage.windows,
        [WireUsageWindow {
            id: "five_hour".into(),
            label: "Session".into(),
            used_percent: 38.,
            resets_at_ms: Some(2_000_000_000_000),
            status: WireUsageStatus::Allowed,
        }]
    );
    // The test daemon's fixed clock.
    assert_eq!(usage.checked_at_ms, 1_000);

    fake.set(Ok(plan(100.)));
    // The daemon reads the fake again within 50 ms and sends what changed.
    let limited = loop {
        let usage = usage_within(&mut client).await;
        if usage.windows[0].used_percent == 100. {
            break usage;
        }
    };
    assert_eq!(limited.windows[0].status, WireUsageStatus::Limited);

    fake.set(Err("claude exited".into()));
    let stale = loop {
        let usage = usage_within(&mut client).await;
        if usage.stale {
            break usage;
        }
    };
    assert_eq!(stale.windows, limited.windows);
    assert_eq!(stale.checked_at_ms, limited.checked_at_ms);
}

#[tokio::test]
async fn watching_again_sends_the_usage_again() {
    let daemon = TestDaemon::start_with_usage(FakeUsage::new(plan(12.))).await;
    let (mut client, _) = Client::connect(&daemon.url(), "test", Resume::LiveOnly)
        .await
        .unwrap();
    client.watch_usage().await.unwrap();
    let first = usage_within(&mut client).await;
    client.watch_usage().await.unwrap();
    let again = usage_within(&mut client).await;
    assert_eq!(again.windows, first.windows);
}

#[tokio::test]
async fn a_client_that_does_not_watch_the_usage_gets_none() {
    let daemon = TestDaemon::start_with_usage(FakeUsage::new(plan(12.))).await;
    let (mut client, _) = Client::connect(&daemon.url(), "test", Resume::LiveOnly)
        .await
        .unwrap();
    // A watcher elsewhere keeps the daemon reading it.
    let (mut watcher, _) = Client::connect(&daemon.url(), "watcher", Resume::LiveOnly)
        .await
        .unwrap();
    watcher.watch_usage().await.unwrap();
    usage_within(&mut watcher).await;
    tokio::time::sleep(Duration::from_millis(300)).await;

    let (mut writer, _) = Client::<()>::connect(&daemon.url(), "writer", Resume::LiveOnly)
        .await
        .unwrap();
    writer
        .send_command(
            WireCommand::CreateThread {
                setup: Default::default(),
                issue: None,
                model: None,
                title: "after".into(),
                project_id: None,
            },
            (),
        )
        .await
        .unwrap();
    assert!(matches!(
        next_within(&mut client).await,
        ServerMessage::ThreadUpserted { .. }
    ));
}

/// The plain test daemon has no plan: a watcher learns there is no usage.
#[tokio::test]
async fn the_plain_test_daemon_has_no_usage() {
    let daemon = TestDaemon::start().await;
    let (mut client, _) = Client::connect(&daemon.url(), "test", Resume::LiveOnly)
        .await
        .unwrap();
    client.watch_usage().await.unwrap();
    let usage = usage_within(&mut client).await;
    assert!(!usage.available);
    assert!(usage.windows.is_empty());
}
