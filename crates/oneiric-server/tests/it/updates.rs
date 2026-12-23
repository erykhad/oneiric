//! The daemon's own updates over the protocol: a real daemon in-process
//! with a fake updater, and real clients. What the real updater does with a
//! real daemon is in `update_end_to_end.rs`.

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use oneiric_client::{Client, Incoming, Reply, Resume};
use oneiric_install::updater::{EndedUpdate, ReleaseReport};
use oneiric_protocol::updates::{WireNoUpdates, WireUpdate, WireUpdateState};
use oneiric_protocol::{ServerMessage, WireCommand};
use oneiric_server::test_support::{FAKE_VERSION, FakeClaude, FakeUpdater, Recorded, TestDaemon};
use oneiric_server::updates::UpdateOptions;

/// Checks only when asked: the first and next are hours away.
fn when_asked() -> UpdateOptions {
    UpdateOptions {
        first_after: Duration::from_secs(60 * 60),
        every: Duration::from_secs(60 * 60),
        look_again: Duration::from_millis(20),
        now_ms: || 1_000,
    }
}

/// Checks at once and then all the time.
fn often() -> UpdateOptions {
    UpdateOptions {
        first_after: Duration::ZERO,
        every: Duration::from_millis(20),
        ..when_asked()
    }
}

struct Watcher(Client<()>);

impl Watcher {
    async fn connect(daemon: &TestDaemon) -> Self {
        let (mut client, _) = Client::connect(&daemon.url(), "test", Resume::LiveOnly)
            .await
            .unwrap();
        client.watch_updates().await.unwrap();
        Self(client)
    }

    async fn next(&mut self) -> Incoming<()> {
        tokio::time::timeout(Duration::from_secs(10), self.0.next_message())
            .await
            .expect("a message within 10 s")
            .unwrap()
    }

    /// The next news of the update that satisfies `done`.
    async fn until(&mut self, done: impl Fn(&WireUpdateState) -> bool) -> WireUpdate {
        loop {
            if let Incoming::Message(ServerMessage::Update(update)) = self.next().await
                && done(&update.state)
            {
                return update;
            }
        }
    }

    async fn until_ready(&mut self, version: &str) {
        self.until(|state| *state == ready(version)).await;
    }

    async fn install(&mut self, ask: bool) -> Reply {
        self.0.install_update(ask, ()).await.unwrap();
        loop {
            if let Incoming::Reply((), reply) = self.next().await {
                return reply;
            }
        }
    }
}

fn ready(version: &str) -> WireUpdateState {
    WireUpdateState::Ready {
        version: version.into(),
    }
}

fn unavailable(reason: WireNoUpdates) -> WireUpdateState {
    WireUpdateState::Unavailable { reason }
}

/// Time enough for a daemon that checks [`often`] to do so many times.
async fn a_while() {
    tokio::time::sleep(Duration::from_millis(300)).await;
}

#[tokio::test]
async fn a_development_daemon_says_so_and_does_nothing() {
    let daemon = TestDaemon::start().await;
    let mut client = Watcher::connect(&daemon).await;
    let update = client.until(|_| true).await;
    assert_eq!(update.state, unavailable(WireNoUpdates::Development));
    client.0.check_for_updates().await.unwrap();
    let reply = client.install(false).await;
    assert!(matches!(reply, Reply::Rejected(_)), "{reply:?}");
}

#[tokio::test]
async fn a_new_version_is_staged_by_itself_and_never_installed_by_itself() {
    let updater = FakeUpdater::offering("0.2.0");
    let daemon = TestDaemon::start_with_updater(updater.clone(), often()).await;
    let mut client = Watcher::connect(&daemon).await;
    let update = client.until(|state| *state == ready("0.2.0")).await;
    assert_eq!(update.version, FAKE_VERSION);
    a_while().await;
    let install = updater.with(|install| install.clone());
    assert!(install.checks > 1, "it went on checking");
    assert_eq!(install.stages, 1, "it is staged once");
    assert!(install.handed_over.is_empty());
}

#[tokio::test]
async fn turned_off_it_checks_only_when_asked_and_turned_on_by_itself() {
    let updater = FakeUpdater::offering("0.2.0");
    let mut daemon = TestDaemon::start_on_disk().await;
    std::fs::write(daemon.settings_file(), r#"{"updates":{"auto":false}}"#).unwrap();
    daemon
        .until_settings(|settings| !settings.updates.auto)
        .await;
    daemon
        .restart_as(FAKE_VERSION, updater.clone(), often())
        .await;
    let mut client = Watcher::connect(&daemon).await;
    a_while().await;
    assert_eq!(updater.with(|install| install.checks), 0);

    updater.with(|install| install.check = Ok(ReleaseReport::UpToDate));
    client.0.check_for_updates().await.unwrap();
    client
        .until(|state| {
            *state
                == WireUpdateState::UpToDate {
                    checked_at_ms: 1_000,
                }
        })
        .await;
    a_while().await;
    assert_eq!(updater.with(|install| install.checks), 1);

    updater.with(|install| install.offer("0.2.0"));
    std::fs::write(daemon.settings_file(), "{}").unwrap();
    client.until_ready("0.2.0").await;
}

/// Losing the network must neither nag nor take away what is ready; a
/// release that is taken back is not installed.
#[tokio::test]
async fn what_is_ready_stays_so_when_a_check_fails_but_not_when_it_is_withdrawn() {
    let updater = FakeUpdater::offering("0.2.0");
    let daemon = TestDaemon::start_with_updater(updater.clone(), often()).await;
    let mut client = Watcher::connect(&daemon).await;
    client.until_ready("0.2.0").await;
    let checks = updater.with(|install| {
        install.check = Ok(ReleaseReport::Failed {
            reason: "offline".into(),
        });
        install.checks
    });
    while updater.with(|install| install.checks) < checks + 3 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    updater.with(|install| install.check = Ok(ReleaseReport::UpToDate));
    // The next news is that there is none: nothing was said meanwhile.
    let update = client.until(|_| true).await;
    assert!(
        matches!(update.state, WireUpdateState::UpToDate { .. }),
        "{update:?}"
    );
}

#[tokio::test]
async fn a_failed_check_says_why_and_the_next_one_can_find_a_version() {
    let updater = FakeUpdater::up_to_date();
    updater.with(|install| install.check = Err("no answer from GitHub".into()));
    let daemon = TestDaemon::start_with_updater(updater.clone(), when_asked()).await;
    let mut client = Watcher::connect(&daemon).await;
    client
        .until(|state| *state == WireUpdateState::Unchecked)
        .await;
    client.0.check_for_updates().await.unwrap();
    client
        .until(|state| {
            *state
                == WireUpdateState::CheckFailed {
                    reason: "no answer from GitHub".into(),
                }
        })
        .await;
    updater.with(|install| {
        install.offer("0.2.0");
        install.stage = Ok(ReleaseReport::Failed {
            reason: "the hash is wrong".into(),
        });
        install.stage_takes = Duration::from_millis(200);
    });
    client.0.check_for_updates().await.unwrap();
    client
        .until(|state| {
            *state
                == WireUpdateState::Downloading {
                    version: "0.2.0".into(),
                }
        })
        .await;
    client
        .until(|state| matches!(state, WireUpdateState::CheckFailed { .. }))
        .await;
    updater.with(|install| install.offer("0.2.0"));
    client.0.check_for_updates().await.unwrap();
    client.until_ready("0.2.0").await;
}

/// The daemon a rollback starts: it says why, and does not press the same
/// version on the user again.
#[tokio::test]
async fn a_version_that_failed_is_offered_again_only_when_asked() {
    let updater = FakeUpdater::offering("0.2.0");
    updater.with(|install| {
        let status = install.status.as_mut().unwrap();
        status.staged = Some("0.2.0".into());
        status.last = Some(EndedUpdate {
            from: FAKE_VERSION.into(),
            to: "0.2.0".into(),
            failure: Some("the new daemon exited".into()),
        });
    });
    let failed = WireUpdateState::InstallFailed {
        version: "0.2.0".into(),
        reason: "the new daemon exited".into(),
    };
    let mut daemon = TestDaemon::start_with_updater(updater.clone(), often()).await;
    let mut client = Watcher::connect(&daemon).await;
    client.until(|state| *state == failed).await;
    a_while().await;
    assert!(updater.with(|install| install.checks) > 1);
    assert_eq!(updater.with(|install| install.stages), 0);
    // Nor does a check that finds nothing take back what went wrong.
    updater.with(|install| install.check = Ok(ReleaseReport::UpToDate));
    a_while().await;
    updater.with(|install| install.offer("0.2.0"));
    let mut late = Watcher::connect(&daemon).await;
    assert_eq!(late.until(|_| true).await.state, failed);
    client.0.check_for_updates().await.unwrap();
    client.until_ready("0.2.0").await;

    // A newer one is a new offer.
    updater.with(|install| {
        install.offer("0.3.0");
        install.stages = 0;
    });
    daemon
        .restart_as(FAKE_VERSION, updater.clone(), often())
        .await;
    let mut client = Watcher::connect(&daemon).await;
    client.until_ready("0.3.0").await;
}

/// A second click, and a second window, start nothing more.
#[tokio::test]
async fn two_clients_install_one_update_and_hear_of_it() {
    let updater = FakeUpdater::offering("0.2.0");
    let mut daemon = TestDaemon::start_with_updater(updater.clone(), often()).await;
    let mut one = Watcher::connect(&daemon).await;
    let mut two = Watcher::connect(&daemon).await;
    one.until_ready("0.2.0").await;
    two.until_ready("0.2.0").await;
    one.0.install_update(true, ()).await.unwrap();
    two.0.install_update(true, ()).await.unwrap();
    one.0.install_update(false, ()).await.unwrap();
    for client in [&mut one, &mut two] {
        client
            .until(|state| {
                *state
                    == WireUpdateState::Installing {
                        version: "0.2.0".into(),
                    }
            })
            .await;
    }
    daemon.until_stopped().await;
    assert_eq!(
        updater.with(|install| install.handed_over.clone()),
        ["0.2.0"]
    );

    let next = FakeUpdater::up_to_date();
    next.with(|install| {
        install.status.as_mut().unwrap().current = Some("0.2.0".into());
    });
    daemon.restart_as("0.2.0", next, when_asked()).await;
    let mut client = Watcher::connect(&daemon).await;
    let update = client.until(|_| true).await;
    assert_eq!(update.version, "0.2.0");
    assert_eq!(update.state, WireUpdateState::Unchecked);
}

#[tokio::test]
async fn an_updater_that_refuses_leaves_the_daemon_running_and_the_version_ready() {
    let updater = FakeUpdater::offering("0.2.0");
    updater.with(|install| install.hand_over = Err("another oneiric-updater is running".into()));
    let daemon = TestDaemon::start_with_updater(updater.clone(), often()).await;
    let mut client = Watcher::connect(&daemon).await;
    client.until_ready("0.2.0").await;
    assert_eq!(
        client.install(true).await,
        Reply::Failed("another oneiric-updater is running".into())
    );
    let mut again = Watcher::connect(&daemon).await;
    again.until_ready("0.2.0").await;
}

/// What is started once the hand-over is under way would be cut off
/// without a word: it is refused, and the client keeps the text.
#[tokio::test]
async fn nothing_new_starts_while_a_version_is_installed() {
    let updater = FakeUpdater::offering("0.2.0");
    updater.with(|install| install.hand_over_takes = Duration::from_secs(2));
    let mut daemon = TestDaemon::start_with_updater(updater, often()).await;
    let mut client = Watcher::connect(&daemon).await;
    client.until_ready("0.2.0").await;
    client.0.install_update(true, ()).await.unwrap();
    client
        .until(|state| matches!(state, WireUpdateState::Installing { .. }))
        .await;
    let start = WireCommand::CreateThread {
        setup: Default::default(),
        issue: None,
        model: None,
        title: "t".into(),
        project_id: None,
    };
    client.0.send_command(start, ()).await.unwrap();
    let reply = loop {
        if let Incoming::Reply((), reply) = client.next().await {
            break reply;
        }
    };
    assert_eq!(
        reply,
        Reply::Rejected("Oneiric is restarting to update".into())
    );
    daemon.until_stopped().await;
}

/// Agent work is never cut off without asking first.
#[tokio::test]
async fn an_update_asks_while_a_thread_works() {
    let updater = FakeUpdater::offering("0.2.0");
    let claude = FakeClaude::playing([Recorded::new("2.1.352", "tool-allowed", 0)]);
    let mut daemon = TestDaemon::start_on_disk_with_claude(claude).await;
    daemon
        .restart_as(FAKE_VERSION, updater.clone(), often())
        .await;
    let mut client = Watcher::connect(&daemon).await;
    client.until_ready("0.2.0").await;
    for command in [
        WireCommand::CreateThread {
            setup: Default::default(),
            issue: None,
            model: None,
            title: "t".into(),
            project_id: None,
        },
        WireCommand::SendMessage {
            attachments: Vec::new(),
            thread_id: oneiric_protocol::ThreadId::new(1),
            text: "go".into(),
        },
    ] {
        client.0.send_command(command, ()).await.unwrap();
    }
    // The recorded turn waits for an approval nobody gives.
    loop {
        if let Incoming::Message(ServerMessage::ThreadUpserted { thread, .. }) = client.next().await
            && thread.status == oneiric_protocol::WireThreadStatus::NeedsApproval
        {
            break;
        }
    }
    assert_eq!(client.install(true).await, Reply::UpdateWouldInterrupt(1));
    assert!(updater.with(|install| install.handed_over.is_empty()));
    assert_eq!(client.install(false).await, Reply::Accepted);
    daemon.until_stopped().await;
}

/// What an updater that died left behind is ended before anything else; one
/// still at work is waited for.
#[tokio::test]
async fn an_update_left_half_done_is_ended_first() {
    let updater = FakeUpdater::offering("0.2.0");
    updater.with(|install| {
        install.status.as_mut().unwrap().pending = Some("0.2.0".into());
        install.recover = Err("another oneiric-updater is running".into());
    });
    let daemon = TestDaemon::start_with_updater(updater.clone(), often()).await;
    let mut client = Watcher::connect(&daemon).await;
    while updater.with(|install| install.recovers) < 3 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(updater.with(|install| install.checks), 0);
    updater.with(|install| install.recover = Ok(()));
    client.until_ready("0.2.0").await;
}

#[tokio::test]
async fn a_build_without_a_key_or_with_another_version_current_never_updates() {
    let no_key = FakeUpdater::offering("0.2.0");
    no_key.with(|install| install.status.as_mut().unwrap().has_key = false);
    let superseded = FakeUpdater::offering("0.3.0");
    superseded.with(|install| {
        install.status.as_mut().unwrap().current = Some("0.2.0".into());
    });
    for (updater, reason) in [
        (no_key, WireNoUpdates::NoKey),
        (
            superseded,
            WireNoUpdates::Superseded {
                version: "0.2.0".into(),
            },
        ),
    ] {
        let daemon = TestDaemon::start_with_updater(updater.clone(), often()).await;
        let mut client = Watcher::connect(&daemon).await;
        client
            .until(|state| *state == unavailable(reason.clone()))
            .await;
        a_while().await;
        assert_eq!(updater.with(|install| install.checks), 0);
    }
}
