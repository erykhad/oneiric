//! The connection thread without a window: what it reports, and what happens
//! to commands it cannot deliver.

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use oneiric::connection::{self, Update};
use oneiric_protocol::providers::{WireProgram, WireSignIn};
use oneiric_protocol::settings::LogLevel;
use oneiric_protocol::{
    ClientMessage, PROTOCOL_VERSION, ServerMessage, ThreadId, WireCommand, WireMachine, WireThread,
};
use oneiric_server::test_support::{
    ClaudeStatus, FakeStatus, FakeUsage, FoundBy, PlanUsage, Program, SignIn, TestDaemon, Version,
    VersionStatus,
};
use oneiric_ui::view_model::changes::DiffRequest;
use oneiric_ui::view_model::settings::SettingWrite;
use oneiric_ui::view_model::{CommandOutcome, NOT_CONNECTED, SubmissionId};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio_tungstenite::tungstenite::Message;

async fn next(updates: &mut UnboundedReceiver<Update>) -> Update {
    tokio::time::timeout(Duration::from_secs(10), updates.recv())
        .await
        .expect("timed out waiting for an update")
        .expect("connection thread stopped")
}

fn create(title: &str) -> WireCommand {
    WireCommand::CreateThread {
        title: title.into(),
        project_id: None,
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
        Update::Connecting
    ));

    connection
        .commands
        .send(SubmissionId(7), create("lost"))
        .unwrap();

    // Never queued: refused while connecting or while waiting to retry.
    loop {
        match next(&mut connection.updates).await {
            Update::Outcome(id, outcome) => {
                assert_eq!(id, SubmissionId(7));
                assert_eq!(outcome, CommandOutcome::NotSent(NOT_CONNECTED.into()));
                break;
            }
            Update::Connecting | Update::Disconnected(_) => {}
            other => panic!("unexpected update {other:?}"),
        }
    }
}

#[tokio::test]
async fn a_daemon_that_accepts_but_never_answers_is_a_failed_attempt() {
    // Accepts TCP connections and never says anything (no WebSocket upgrade).
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let mut accepted = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            accepted.push(stream);
        }
    });
    let mut connection = connection::start(format!("ws://{addr}/ws")).unwrap();
    assert_eq!(next(&mut connection.updates).await, Update::Connecting);

    let started = std::time::Instant::now();
    let reason = match next(&mut connection.updates).await {
        Update::Disconnected(reason) => reason,
        other => panic!("expected a disconnect, got {other:?}"),
    };
    assert_eq!(reason, "oneiricd did not answer within 5 s");
    assert!(started.elapsed() >= connection::CONNECT_TIMEOUT - Duration::from_millis(100));

    // And it tries again, as after any other failed attempt.
    assert_eq!(next(&mut connection.updates).await, Update::Connecting);
}

#[tokio::test]
async fn commands_reach_the_daemon_and_its_replies_come_back() {
    let daemon = TestDaemon::start().await;
    let mut connection = connection::start(daemon.url()).unwrap();
    loop {
        if let Update::Connected { .. } = next(&mut connection.updates).await {
            break;
        }
    }

    connection
        .commands
        .send(SubmissionId(1), create("Fix login"))
        .unwrap();
    connection
        .commands
        .send(SubmissionId(2), create(""))
        .unwrap();

    // Replies come back under the submission's id, not the wire request id.
    let mut outcomes = Vec::new();
    let mut created = false;
    while !(outcomes.len() == 2 && created) {
        match next(&mut connection.updates).await {
            Update::Outcome(id, outcome) => outcomes.push((id, outcome)),
            Update::ThreadUpserted(_) => created = true,
            // A fresh connection starts with a snapshot; a command committed
            // before it was read is in it.
            Update::Snapshot { threads, .. } => created |= !threads.is_empty(),
            // Every connection watches the daemon's settings and usage.
            Update::Settings { .. } | Update::Usage(_) | Update::Providers(_) => {}
            other => panic!("unexpected update {other:?}"),
        }
    }
    assert_eq!(
        outcomes,
        [
            (SubmissionId(1), CommandOutcome::Created(ThreadId::new(1))),
            (
                SubmissionId(2),
                CommandOutcome::Rejected("thread title must not be empty".into())
            ),
        ]
    );
}

/// A file's diff comes back under the thread and path it was asked for,
/// as the diff or as why there is none.
#[tokio::test]
async fn a_diff_asked_for_comes_back_under_its_thread_and_path() {
    let daemon = TestDaemon::start().await;
    let mut connection = connection::start(daemon.url()).unwrap();
    loop {
        if let Update::Connected { .. } = next(&mut connection.updates).await {
            break;
        }
    }
    connection
        .commands
        .send(SubmissionId(1), create("No project"))
        .unwrap();
    loop {
        if let Update::Outcome(_, outcome) = next(&mut connection.updates).await {
            assert_eq!(outcome, CommandOutcome::Created(ThreadId::new(1)));
            break;
        }
    }

    connection.commands.read_file_diff(DiffRequest {
        thread_id: ThreadId::new(1),
        path: "README.md".into(),
        from: None,
    });
    loop {
        if let Update::FileDiff {
            thread_id,
            path,
            diff,
        } = next(&mut connection.updates).await
        {
            assert_eq!((thread_id, path.as_str()), (ThreadId::new(1), "README.md"));
            assert!(
                matches!(&diff, Err(reason) if reason.contains("no project")),
                "{diff:?}"
            );
            break;
        }
    }
}

/// A daemon that welcomes one client, reads one command and then drops the
/// connection without replying, as a half-dead socket would look. Await the
/// handle to learn whether it saw what it expected.
async fn daemon_that_hangs_up_after_a_command() -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let daemon = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
        let hello = socket.next().await.unwrap().unwrap();
        let hello: ClientMessage = serde_json::from_str(hello.to_text().unwrap()).unwrap();
        assert!(matches!(hello, ClientMessage::Hello { .. }), "{hello:?}");
        let welcome = ServerMessage::Welcome {
            protocol_version: PROTOCOL_VERSION,
            log_id: "fake".into(),
            latest_seq: 0,
            reset: false,
            machine: WireMachine {
                user: "Test".into(),
                host: "fake".into(),
            },
        };
        socket
            .send(Message::text(serde_json::to_string(&welcome).unwrap()))
            .await
            .unwrap();
        // Every connection watches the settings, the usage and the
        // providers before it sends a command.
        let command = loop {
            let message = socket.next().await.unwrap().unwrap();
            let message: ClientMessage = serde_json::from_str(message.to_text().unwrap()).unwrap();
            if !matches!(
                message,
                ClientMessage::WatchSettings
                    | ClientMessage::WatchUsage
                    | ClientMessage::WatchProviders
            ) {
                break message;
            }
        };
        assert!(
            matches!(command, ClientMessage::Command { .. }),
            "{command:?}"
        );
        drop(socket);
        // Keep refusing reconnects quietly: the listener is dropped here.
    });
    (format!("ws://{addr}/ws"), daemon)
}

#[tokio::test]
async fn a_command_whose_reply_is_lost_with_the_connection_is_reported_unknown() {
    let (url, daemon) = daemon_that_hangs_up_after_a_command().await;
    let mut connection = connection::start(url).unwrap();
    loop {
        if let Update::Connected { .. } = next(&mut connection.updates).await {
            break;
        }
    }

    connection
        .commands
        .send(SubmissionId(3), create("Fix login"))
        .unwrap();

    // The outcome comes before the status change, so the UI can say the
    // command may not have been sent while it still knows which one it was.
    match next(&mut connection.updates).await {
        Update::Outcome(id, CommandOutcome::Unknown(_)) => assert_eq!(id, SubmissionId(3)),
        other => panic!("expected an unknown outcome, got {other:?}"),
    }
    assert!(matches!(
        next(&mut connection.updates).await,
        Update::Disconnected(_)
    ));
    daemon.await.unwrap();
}

#[tokio::test]
async fn once_the_ui_drops_the_updates_sending_commands_fails() {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let connection = connection::start(format!("ws://127.0.0.1:{port}/ws")).unwrap();
    let commands = connection.commands.clone();
    drop(connection);
    // The thread notices the dropped update receiver and stops; after that
    // the command sender refuses instead of queueing into a dead channel.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while commands.send(SubmissionId(1), create("late")).is_ok() {
        assert!(std::time::Instant::now() < deadline, "thread never stopped");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Wait for the next welcome; whether it resets. The settings and the
/// usage the last connection watched may still arrive first: the usage is
/// read in the background, so it can come after that connection's snapshot.
async fn welcomed(updates: &mut UnboundedReceiver<Update>) -> bool {
    loop {
        match next(updates).await {
            Update::Connected { reset, .. } => return reset,
            Update::Connecting
            | Update::Disconnected(_)
            | Update::Settings { .. }
            | Update::Usage(_) => {}
            // A check of the providers the last connection asked for can
            // end at any time, so its result may still be on its way.
            Update::Providers(_) => {}
            other => panic!("unexpected update before the welcome: {other:?}"),
        }
    }
}

/// The threads of the snapshot that must come next (the settings, the
/// usage and the providers, which every connection watches, may come
/// before it).
async fn thread_list(updates: &mut UnboundedReceiver<Update>) -> Vec<WireThread> {
    loop {
        match next(updates).await {
            Update::Snapshot { threads, .. } => return threads,
            Update::Settings { .. } | Update::Usage(_) | Update::Providers(_) => {}
            other => panic!("expected a snapshot, got {other:?}"),
        }
    }
}

/// Create a thread and return the ids of every thread that arrives until
/// the command is accepted and a thread has come.
async fn create_and_collect(connection: &mut connection::Connection, id: u64) -> Vec<ThreadId> {
    connection
        .commands
        .send(SubmissionId(id), create(&format!("thread {id}")))
        .unwrap();
    let (mut accepted, mut ids) = (false, Vec::new());
    while !(accepted && !ids.is_empty()) {
        match next(&mut connection.updates).await {
            Update::Outcome(SubmissionId(got), CommandOutcome::Created(_)) if got == id => {
                accepted = true;
            }
            Update::ThreadUpserted(thread) => ids.push(thread.thread_id),
            // Every connection watches the daemon's settings, usage and
            // providers, again after each reconnect.
            Update::Settings { .. } | Update::Usage(_) | Update::Providers(_) => {}
            other => panic!("unexpected update {other:?}"),
        }
    }
    ids
}

/// The daemon restarts: the app reconnects and resumes, missing nothing and
/// repeating nothing (no list again, only the new thread). Its state is
/// wiped: the app is told to reset and gets the new, empty list.
#[tokio::test]
async fn the_app_resumes_after_a_restart_and_resets_after_a_wipe() {
    let mut daemon = TestDaemon::start_on_disk().await;
    let mut connection = connection::start(daemon.url()).unwrap();
    assert!(!welcomed(&mut connection.updates).await);
    assert!(thread_list(&mut connection.updates).await.is_empty());
    assert_eq!(
        create_and_collect(&mut connection, 1).await,
        [ThreadId::new(1)]
    );

    daemon.restart().await;
    assert!(
        !welcomed(&mut connection.updates).await,
        "a restart must not reset"
    );
    assert_eq!(
        create_and_collect(&mut connection, 2).await,
        [ThreadId::new(2)]
    );

    daemon.wipe().await;
    assert!(
        welcomed(&mut connection.updates).await,
        "a wiped log must reset"
    );
    assert!(thread_list(&mut connection.updates).await.is_empty());
    assert_eq!(
        create_and_collect(&mut connection, 3).await,
        [ThreadId::new(1)]
    );
}

#[tokio::test]
async fn settings_arrive_and_a_write_is_answered_under_its_own_id() {
    let daemon = TestDaemon::start().await;
    let mut connection = connection::start(daemon.url()).unwrap();
    let version = loop {
        if let Update::Settings { version, .. } = next(&mut connection.updates).await {
            break version;
        }
    };

    // Ids are the settings window's own: one equal to a command's is no
    // clash.
    connection
        .commands
        .send(SubmissionId(1), create("a thread"))
        .unwrap();
    let write = SettingWrite {
        key: "log.level".into(),
        value: Some("trace".into()),
        expected_version: version,
    };
    connection
        .commands
        .send_setting(SubmissionId(1), write)
        .unwrap();

    let (mut command, mut setting, mut traced) = (None, None, false);
    while command.is_none() || setting.is_none() || !traced {
        match next(&mut connection.updates).await {
            Update::Outcome(id, outcome) => command = Some((id, outcome)),
            Update::SettingOutcome(id, outcome) => setting = Some((id, outcome)),
            Update::Settings { settings, .. } => traced = settings.log.level == LogLevel::Trace,
            _ => {}
        }
    }
    assert_eq!(
        command,
        Some((SubmissionId(1), CommandOutcome::Created(ThreadId::new(1))))
    );
    assert_eq!(setting, Some((SubmissionId(1), CommandOutcome::Accepted)));
}

/// Every connection watches the plan usage: it arrives without asking.
#[tokio::test]
async fn the_plan_usage_arrives_on_every_connection() {
    let usage = FakeUsage::new(PlanUsage {
        available: true,
        plan: Some("Claude Max".into()),
        windows: Vec::new(),
    });
    let daemon = TestDaemon::start_with_usage(usage).await;
    let mut connection = connection::start(daemon.url()).unwrap();
    let usage = loop {
        if let Update::Usage(usage) = next(&mut connection.updates).await {
            break usage;
        }
    };
    assert_eq!(usage.plan.as_deref(), Some("Claude Max"));
    assert!(usage.available);
}

/// Every connection watches the providers' setup, and Check again reaches
/// the daemon, which checks again and sends what it found.
#[tokio::test]
async fn claudes_setup_arrives_and_check_again_checks_it_again() {
    let fake = FakeStatus::not_installed();
    let daemon = TestDaemon::start_with_provider_status(fake.clone()).await;
    let mut connection = connection::start(daemon.url()).unwrap();
    let checked = |update: Update| match update {
        Update::Providers(providers) => providers
            .into_iter()
            .next()
            .filter(|claude| !claude.checking),
        _ => None,
    };
    let first = loop {
        if let Some(status) = checked(next(&mut connection.updates).await) {
            break status;
        }
    };
    assert!(matches!(first.program, WireProgram::Missing { .. }));

    fake.set(ClaudeStatus {
        program: Program::Found {
            path: "C:/bin/claude.exe".into(),
            found_by: FoundBy::Path,
            version: Ok(VersionStatus::Tested(Version::new(2, 1, 352))),
        },
        sign_in: SignIn::Plan("Claude Pro".into()),
        models: Vec::new(),
    });
    connection.commands.check_providers().unwrap();
    let again = loop {
        if let Some(status) = checked(next(&mut connection.updates).await)
            && status.sign_in != WireSignIn::Unknown
        {
            break status;
        }
    };
    assert_eq!(
        again.sign_in,
        WireSignIn::Plan {
            plan: "Claude Pro".into(),
        }
    );
    assert_eq!(fake.checks().len(), 2);
}
