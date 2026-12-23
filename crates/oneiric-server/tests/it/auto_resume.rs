//! Auto-resume after a usage limit end to end (ADR 0012): a real daemon
//! in-process, a client speaking the protocol, and a fake `claude`
//! playing the synthetic usage-limit files, through the executor
//! (`oneiric_server::ClaudeExecutor`).

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used)]

use std::time::Duration;

use oneiric_client::{Client, Incoming, Reply, Resume};
use oneiric_core::{Event, Timestamp, TurnOutcome};
use oneiric_protocol::{ServerMessage, ThreadId, WireCommand, WireThread, WireThreadStatus};
use oneiric_server::test_support::{FakeClaude, Recorded, TestDaemon};

/// The provider session of the synthetic usage-limit files.
const SESSION: &str = "00000000-0000-0000-0000-000000000002";

/// When the limit of the synthetic usage-limit files resets, in ms.
const RESETS_AT_MS: u64 = 946_684_800_000;

fn waiting() -> WireThreadStatus {
    WireThreadStatus::WaitingForUsageLimit {
        resets_at_ms: Some(RESETS_AT_MS),
    }
}

/// A client that has seen the snapshot.
async fn connect(daemon: &TestDaemon) -> Client<()> {
    let (mut client, _) = Client::connect(&daemon.url(), "test", Resume::FromStart)
        .await
        .unwrap();
    match client.next_message().await.unwrap() {
        Incoming::Message(ServerMessage::Snapshot { .. }) => client,
        other => panic!("expected the snapshot, got {other:?}"),
    }
}

/// Send `command` and wait for its reply, skipping rows.
async fn send(client: &mut Client<()>, command: WireCommand) -> Reply {
    client.send_command(command, ()).await.unwrap();
    loop {
        if let Incoming::Reply((), reply) = client.next_message().await.unwrap() {
            return reply;
        }
    }
}

async fn create_thread(client: &mut Client<()>) -> ThreadId {
    let command = WireCommand::CreateThread {
        setup: Default::default(),
        issue: None,
        model: None,
        title: "t".into(),
        project_id: None,
    };
    match send(client, command).await {
        Reply::Created(id) => id,
        reply => panic!("expected the created thread, got {reply:?}"),
    }
}

fn hello(thread_id: ThreadId) -> WireCommand {
    WireCommand::SendMessage {
        attachments: Vec::new(),
        thread_id,
        text: "Reply with exactly the word: hello".into(),
    }
}

fn set_auto_resume(thread_id: ThreadId, auto_resume: Option<bool>) -> WireCommand {
    WireCommand::SetAutoResume {
        thread_id,
        auto_resume,
    }
}

/// Wait (up to 10 s) for thread `id`'s row to satisfy `done`, and return
/// it.
async fn until_row(
    client: &mut Client<()>,
    id: ThreadId,
    done: impl Fn(&WireThread) -> bool,
) -> WireThread {
    let wait = async {
        loop {
            if let Incoming::Message(ServerMessage::ThreadUpserted { thread, .. }) =
                client.next_message().await.unwrap()
                && thread.thread_id == id
                && done(&thread)
            {
                return *thread;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), wait)
        .await
        .unwrap_or_else(|_| panic!("thread {id:?} never got there"))
}

async fn until_status(client: &mut Client<()>, id: ThreadId, status: WireThreadStatus) {
    until_row(client, id, |thread| thread.status == status).await;
}

/// Wait (up to 10 s) until the daemon's log satisfies `done`.
async fn until_logged(daemon: &TestDaemon, done: impl Fn(&[Event]) -> bool) {
    let wait = async {
        while !done(&daemon.events()) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), wait)
        .await
        .unwrap_or_else(|_| panic!("never logged; the log: {:#?}", daemon.events()));
}

/// How the turns in `events` ended.
fn turn_ends(events: &[Event]) -> Vec<TurnOutcome> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::TurnEnded { outcome, .. } => Some(outcome.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn claude_waits_for_a_limit_as_the_setting_says_unless_the_thread_chooses() {
    let claude = FakeClaude::playing([Recorded::new("2.1.352", "plain-turn", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude.clone()).await;
    let mut client = connect(&daemon).await;

    // On by default.
    let first = create_thread(&mut client).await;
    send(&mut client, hello(first)).await;
    until_status(&mut client, first, WireThreadStatus::Running).await;
    until_status(&mut client, first, WireThreadStatus::Idle).await;

    // The setting off, and a thread that chooses for itself.
    std::fs::write(
        daemon.settings_file(),
        r#"{ "providers": { "claude": { "autoResume": false } } }"#,
    )
    .unwrap();
    daemon
        .until_claude_config(|config| !config.auto_resume)
        .await;
    let following = create_thread(&mut client).await;
    send(&mut client, hello(following)).await;
    until_status(&mut client, following, WireThreadStatus::Idle).await;
    let choosing = create_thread(&mut client).await;
    assert_eq!(
        send(&mut client, set_auto_resume(choosing, Some(true))).await,
        Reply::Accepted
    );
    let row = until_row(&mut client, choosing, |t| t.auto_resume.is_some()).await;
    assert_eq!(row.auto_resume, Some(true));
    send(&mut client, hello(choosing)).await;
    until_status(&mut client, choosing, WireThreadStatus::Idle).await;

    let told: Vec<_> = claude.launches().iter().map(|l| l.auto_resume).collect();
    assert_eq!(told, [Some(true), Some(false), Some(true)]);
    // As JSON: the order of its keys depends on what else is built.
    let settings = serde_json::json!({
        "autoContinueAtUsageLimit": false,
        "autoCompactEnabled": true,
    });
    assert!(claude.launches()[1].args().iter().any(|arg| {
        serde_json::from_str::<serde_json::Value>(&arg.to_string_lossy()).ok()
            == Some(settings.clone())
    }));
}

/// A daemon that stops while a turn waits for the limit leaves the turn
/// running; the next start reopens the session with
/// `CLAUDE_CODE_RESUME_INTERRUPTED_TURN=1`, and the turn goes on.
#[tokio::test]
async fn a_restart_while_a_turn_waits_for_the_limit_takes_the_turn_up_again() {
    let claude = FakeClaude::playing([
        Recorded::new("synthetic", "usage-limit-resume", 0).held_at_kill(),
        Recorded::new("synthetic", "usage-limit-resume", 1),
    ]);
    let mut daemon = TestDaemon::start_on_disk_with_claude(claude.clone()).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    send(&mut client, hello(id)).await;
    until_status(&mut client, id, waiting()).await;

    let began = std::time::Instant::now();
    daemon.restart().await;
    assert!(
        began.elapsed() < Duration::from_secs(5),
        "stopping took the whole grace period: {:?}",
        began.elapsed()
    );

    // The turn goes on by itself at the start, perhaps before a client
    // could watch it: follow the log.
    until_logged(&daemon, |events| !turn_ends(events).is_empty()).await;
    let events = daemon.events();
    assert_eq!(turn_ends(&events), [TurnOutcome::Completed]);
    let ended_wait = events
        .iter()
        .position(|e| matches!(e, Event::UsageLimitWaitEnded { turn: 1, .. }));
    let ended_turn = events
        .iter()
        .position(|e| matches!(e, Event::TurnEnded { turn: 1, .. }));
    assert!(ended_wait < ended_turn, "{events:#?}");
    let launches = claude.launches();
    assert_eq!(launches.len(), 2);
    assert_eq!(launches[1].resume.as_deref(), Some(SESSION));
    assert!(launches[1].resume_interrupted_turn);
    assert_eq!(launches[1].auto_resume, Some(true));
    assert!(!launches[0].resume_interrupted_turn);
}

/// Turned off while a turn waits, Claude is told and the wait stops: the
/// turn ends usage-limited, as it would have without the wait.
#[tokio::test]
async fn turning_auto_resume_off_for_a_waiting_thread_ends_its_turn_limited() {
    let claude = FakeClaude::playing([Recorded::new("synthetic", "usage-limit-turn-off", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    send(&mut client, hello(id)).await;
    until_status(&mut client, id, waiting()).await;

    assert_eq!(
        send(&mut client, set_auto_resume(id, Some(false))).await,
        Reply::Accepted
    );
    until_status(
        &mut client,
        id,
        WireThreadStatus::UsageLimited {
            resets_at_ms: Some(RESETS_AT_MS),
        },
    )
    .await;
    assert_eq!(
        turn_ends(&daemon.events()),
        [TurnOutcome::UsageLimited {
            resets_at: Some(Timestamp::from_millis(RESETS_AT_MS)),
        }]
    );
}

/// The setting turned off reaches a waiting turn of a thread that follows
/// it, as the thread's own choice does.
#[tokio::test]
async fn turning_the_setting_off_ends_a_waiting_turn_limited() {
    let claude = FakeClaude::playing([Recorded::new("synthetic", "usage-limit-turn-off", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    send(&mut client, hello(id)).await;
    until_status(&mut client, id, waiting()).await;

    std::fs::write(
        daemon.settings_file(),
        r#"{ "providers": { "claude": { "autoResume": false } } }"#,
    )
    .unwrap();
    until_status(
        &mut client,
        id,
        WireThreadStatus::UsageLimited {
            resets_at_ms: Some(RESETS_AT_MS),
        },
    )
    .await;
}

/// A session reopened to go on with a turn whose `claude` has not taken
/// the turn up yet (and may never) still stops: the turn ends there.
#[tokio::test]
async fn a_turn_claude_has_not_taken_up_again_still_stops() {
    let claude = FakeClaude::playing([
        Recorded::new("synthetic", "usage-limit-resume", 0).held_at_kill(),
        // A claude that answers `initialize` and does nothing more.
        Recorded::new("synthetic", "get-usage", 0),
    ]);
    let mut daemon = TestDaemon::start_on_disk_with_claude(claude.clone()).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    send(&mut client, hello(id)).await;
    until_status(&mut client, id, waiting()).await;
    daemon.restart().await;

    let mut client = connect(&daemon).await;
    let reopened = async {
        while claude.launches().len() < 2 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), reopened)
        .await
        .unwrap();
    assert_eq!(
        send(&mut client, WireCommand::StopTurn { thread_id: id }).await,
        Reply::Accepted
    );
    until_logged(&daemon, |events| !turn_ends(events).is_empty()).await;
    assert_eq!(turn_ends(&daemon.events()), [TurnOutcome::Interrupted]);
}

/// Turned off for a turn reopened after a restart that `claude` has not
/// taken up yet, the turn ends usage-limited there, keeping its reset.
#[tokio::test]
async fn turning_auto_resume_off_before_a_reopened_turn_goes_on_ends_it_limited() {
    let claude = FakeClaude::playing([
        Recorded::new("synthetic", "usage-limit-resume", 0).held_at_kill(),
        // A claude that answers `initialize` and does nothing more.
        Recorded::new("synthetic", "get-usage", 0),
    ]);
    let mut daemon = TestDaemon::start_on_disk_with_claude(claude.clone()).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    send(&mut client, hello(id)).await;
    until_status(&mut client, id, waiting()).await;
    daemon.restart().await;

    let mut client = connect(&daemon).await;
    let reopened = async {
        while claude.launches().len() < 2 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), reopened)
        .await
        .unwrap();
    assert_eq!(
        send(&mut client, set_auto_resume(id, Some(false))).await,
        Reply::Accepted
    );
    until_logged(&daemon, |events| !turn_ends(events).is_empty()).await;
    assert_eq!(
        turn_ends(&daemon.events()),
        [TurnOutcome::UsageLimited {
            resets_at: Some(Timestamp::from_millis(RESETS_AT_MS)),
        }]
    );
}
