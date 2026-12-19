//! Turns end to end: a real daemon in-process, a client speaking the
//! protocol, and a fake `claude` playing the 2.1.352 recordings, through
//! the executor that runs `RunTurn` (`oneiric_server::ClaudeExecutor`).

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used)]

use std::time::Duration;

use oneiric_client::{Client, Incoming, Reply, Resume};
use oneiric_core::{ApprovalOutcome, Event, TurnOutcome};
use oneiric_protocol::{
    ServerMessage, ThreadId, WireApproval, WireApprovalDecision, WireCommand, WireThread,
    WireThreadStatus,
};
use oneiric_server::test_support::{FakeClaude, Recorded, TestDaemon};

const VERSION: &str = "2.1.352";
/// The provider session every 2.1.352 recording has, once scrubbed.
const SESSION: &str = "00000000-0000-0000-0000-000000000003";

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
        title: "t".into(),
        project_id: None,
    };
    match send(client, command).await {
        Reply::Created(id) => id,
        reply => panic!("expected the created thread, got {reply:?}"),
    }
}

fn message(thread_id: ThreadId, text: &str) -> WireCommand {
    WireCommand::SendMessage {
        thread_id,
        text: text.into(),
    }
}

/// Wait (up to 10 s) for thread `id`'s row to say `status`.
async fn until_status(client: &mut Client<()>, id: ThreadId, status: WireThreadStatus) {
    let wait = async {
        loop {
            if let Incoming::Message(ServerMessage::ThreadUpserted { thread, .. }) =
                client.next_message().await.unwrap()
                && thread.thread_id == id
                && thread.status == status
            {
                return;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), wait)
        .await
        .unwrap_or_else(|_| panic!("thread {id:?} never became {status:?}"));
}

/// The turns that ended in `events`: outcome and reply.
fn turn_ends(events: &[Event]) -> Vec<(TurnOutcome, Option<String>)> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::TurnEnded { outcome, reply, .. } => Some((outcome.clone(), reply.clone())),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_message_runs_a_turn_on_claude_and_the_thread_goes_back_to_idle() {
    let claude = FakeClaude::playing([Recorded::new(VERSION, "plain-turn", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude.clone()).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;

    let reply = send(
        &mut client,
        message(id, "Reply with exactly the word: hello"),
    )
    .await;
    assert_eq!(reply, Reply::Accepted);
    until_status(&mut client, id, WireThreadStatus::Running).await;
    until_status(&mut client, id, WireThreadStatus::Idle).await;

    let events = daemon.events();
    assert!(events.contains(&Event::ProviderSessionStarted {
        thread_id: oneiric_core::ThreadId::new(id.get()),
        session_id: SESSION.into(),
    }));
    let ends = turn_ends(&events);
    assert_eq!(ends, [(TurnOutcome::Completed, Some("hello".into()))]);
    let Event::TurnEnded { usage, .. } = events.last().unwrap() else {
        panic!("the log does not end with the turn's end");
    };
    assert_eq!(usage.unwrap().output_tokens, 4);
    // A thread in no project runs in the home folder, a new one resuming
    // nothing.
    let launches = claude.launches();
    assert_eq!(launches.len(), 1);
    assert_eq!(launches[0].cwd, None);
    assert_eq!(launches[0].resume, None);
}

#[tokio::test]
async fn a_message_while_a_turn_runs_is_rejected() {
    // interrupt.jsonl's turn runs `sleep 60` until it is interrupted.
    let claude = FakeClaude::playing([Recorded::new(VERSION, "interrupt", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    send(
        &mut client,
        message(id, "Run this exact Bash command and nothing else: sleep 60"),
    )
    .await;
    let again = send(&mut client, message(id, "and again")).await;
    assert!(
        matches!(&again, Reply::Rejected(reason) if reason.contains("still running a turn")),
        "{again:?}"
    );
    let empty = send(&mut client, message(id, "  ")).await;
    assert_eq!(empty, Reply::Rejected("message must not be empty".into()));
}

/// Wait (up to 10 s) for thread `id`'s row to need approval; the row.
async fn until_asked(client: &mut Client<()>, id: ThreadId) -> WireThread {
    let wait = async {
        loop {
            if let Incoming::Message(ServerMessage::ThreadUpserted { thread, .. }) =
                client.next_message().await.unwrap()
                && thread.thread_id == id
                && thread.status == WireThreadStatus::NeedsApproval
            {
                return thread;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), wait)
        .await
        .unwrap_or_else(|_| panic!("thread {id:?} never needed approval"))
}

fn resolve(thread_id: ThreadId, request_id: &str, decision: WireApprovalDecision) -> WireCommand {
    WireCommand::ResolveApproval {
        thread_id,
        request_id: request_id.into(),
        decision,
    }
}

/// How each approval in `events` ended: request id and outcome.
fn approvals_resolved(events: &[Event]) -> Vec<(String, ApprovalOutcome)> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::ApprovalResolved {
                request_id,
                outcome,
                ..
            } => Some((request_id.clone(), *outcome)),
            _ => None,
        })
        .collect()
}

/// tool-allowed.jsonl's request to write `hello.txt`, once scrubbed.
const WRITE_REQUEST: &str = "00000000-0000-0000-0000-000000000032";

#[tokio::test]
async fn a_tool_call_waits_for_approval_and_once_allowed_the_turn_finishes() {
    let claude = FakeClaude::playing([Recorded::new(VERSION, "tool-allowed", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    send(&mut client, message(id, "Write hi to hello.txt")).await;

    let row = until_asked(&mut client, id).await;
    assert_eq!(
        row.approvals,
        [WireApproval {
            request_id: WRITE_REQUEST.into(),
            tool: "Write".into(),
            subject: "<project>\\hello.txt".into(),
            description: Some("hello.txt".into()),
            requested_at_ms: row.approvals[0].requested_at_ms,
        }]
    );
    let reply = send(
        &mut client,
        resolve(id, WRITE_REQUEST, WireApprovalDecision::Allow),
    )
    .await;
    assert_eq!(reply, Reply::Accepted);
    until_status(&mut client, id, WireThreadStatus::Idle).await;

    let events = daemon.events();
    assert_eq!(
        approvals_resolved(&events),
        [(WRITE_REQUEST.into(), ApprovalOutcome::Allowed)]
    );
    assert_eq!(
        turn_ends(&events),
        [(TurnOutcome::Completed, Some("done".into()))]
    );
    // Answered once: again, there is nothing waiting.
    let again = send(
        &mut client,
        resolve(id, WRITE_REQUEST, WireApprovalDecision::Deny),
    )
    .await;
    assert!(
        matches!(&again, Reply::Rejected(reason) if reason.contains("has no approval")),
        "{again:?}"
    );
}

#[tokio::test]
async fn stopping_a_turn_interrupts_claude_and_the_thread_goes_back_to_idle() {
    // interrupt.jsonl's turn runs `sleep 60` until the host interrupts it.
    let claude = FakeClaude::playing([Recorded::new(VERSION, "interrupt", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude.clone()).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    send(
        &mut client,
        message(id, "Run this exact Bash command and nothing else: sleep 60"),
    )
    .await;
    until_status(&mut client, id, WireThreadStatus::Running).await;
    let stop = WireCommand::StopTurn { thread_id: id };
    assert_eq!(send(&mut client, stop.clone()).await, Reply::Accepted);
    until_status(&mut client, id, WireThreadStatus::Idle).await;

    let events = daemon.events();
    let thread_id = oneiric_core::ThreadId::new(id.get());
    assert!(events.contains(&Event::TurnStopRequested { thread_id, turn: 1 }));
    assert_eq!(turn_ends(&events)[..1], [(TurnOutcome::Interrupted, None)]);
    // The process stays for the next message; a stop with nothing running
    // changes nothing.
    assert_eq!(claude.launches().len(), 1);
    assert_eq!(send(&mut client, stop).await, Reply::Accepted);
    assert_eq!(daemon.events().len(), events.len());
}

#[tokio::test]
async fn a_denied_tool_call_is_recorded_and_the_turn_still_ends() {
    let claude = FakeClaude::playing([Recorded::new(VERSION, "tool-denied", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    send(
        &mut client,
        message(id, "Use the Edit tool to change the heading"),
    )
    .await;
    let row = until_asked(&mut client, id).await;
    assert_eq!(row.approvals[0].tool, "Edit");
    let request_id = row.approvals[0].request_id.clone();
    let reply = send(
        &mut client,
        resolve(id, &request_id, WireApprovalDecision::Deny),
    )
    .await;
    assert_eq!(reply, Reply::Accepted);
    until_status(&mut client, id, WireThreadStatus::Idle).await;
    let events = daemon.events();
    assert_eq!(
        approvals_resolved(&events),
        [(request_id, ApprovalOutcome::Denied)]
    );
    assert_eq!(
        turn_ends(&events),
        [(TurnOutcome::Completed, Some("denied".into()))]
    );
}

#[tokio::test]
async fn an_approval_still_waiting_when_claude_exits_is_cancelled_with_the_turn() {
    // tool-allowed cut at its request, then claude dies (synthetic).
    let claude = FakeClaude::playing([Recorded::new("synthetic", "approval-exit", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    send(&mut client, message(id, "Write hi to hello.txt")).await;
    until_status(&mut client, id, WireThreadStatus::Running).await;
    // The turn failed, and its row says so.
    until_status(&mut client, id, WireThreadStatus::Failed).await;

    let events = daemon.events();
    assert_eq!(
        approvals_resolved(&events),
        [(WRITE_REQUEST.into(), ApprovalOutcome::Cancelled)]
    );
    let ends = turn_ends(&events);
    assert!(
        matches!(&ends[..], [(TurnOutcome::Failed { message }, None)] if message.starts_with("claude exited")),
        "{ends:?}"
    );
    // Nothing is left to answer.
    let late = send(
        &mut client,
        resolve(id, WRITE_REQUEST, WireApprovalDecision::Allow),
    )
    .await;
    assert!(matches!(late, Reply::Rejected(_)), "{late:?}");
}

#[tokio::test]
async fn a_question_claude_asks_is_declined_at_once_until_it_can_be_shown() {
    let claude = FakeClaude::playing([Recorded::new(VERSION, "ask-user-question", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    send(&mut client, message(id, "Ask me which language I prefer")).await;
    until_status(&mut client, id, WireThreadStatus::Running).await;
    until_status(&mut client, id, WireThreadStatus::Idle).await;
    let events = daemon.events();
    assert!(events.iter().any(|event| matches!(
        event,
        Event::ToolCallDenied { tool, reason, .. }
            if tool == "AskUserQuestion" && reason.starts_with("oneiric can't show this")
    )));
    assert!(approvals_resolved(&events).is_empty());
}

#[tokio::test]
async fn a_restart_interrupts_the_running_turn_and_the_next_message_resumes_the_session() {
    let claude = FakeClaude::playing([
        // A turn that runs until it is interrupted, then the session
        // resumed in a new process.
        Recorded::new(VERSION, "interrupt", 0),
        Recorded::new(VERSION, "resume", 1),
    ]);
    let mut daemon = TestDaemon::start_on_disk_with_claude(claude.clone()).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    send(
        &mut client,
        message(id, "Run this exact Bash command and nothing else: sleep 60"),
    )
    .await;
    until_status(&mut client, id, WireThreadStatus::Running).await;
    // Until claude has named its session.
    let wait_for_session = async {
        while !daemon
            .events()
            .iter()
            .any(|e| matches!(e, Event::ProviderSessionStarted { .. }))
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), wait_for_session)
        .await
        .unwrap();

    let began = std::time::Instant::now();
    daemon.restart().await;
    assert!(
        began.elapsed() < Duration::from_secs(5),
        "the turn took the whole grace period to stop: {:?}",
        began.elapsed()
    );
    assert_eq!(
        turn_ends(&daemon.events()),
        [(TurnOutcome::Interrupted, None)]
    );

    // Not run again: the thread is idle until the next message, which
    // reopens the session.
    let mut client = connect(&daemon).await;
    assert_eq!(claude.launches().len(), 1);
    let reply = send(
        &mut client,
        message(id, "What was the code word? Reply with only the word."),
    )
    .await;
    assert_eq!(reply, Reply::Accepted);
    until_status(&mut client, id, WireThreadStatus::Running).await;
    until_status(&mut client, id, WireThreadStatus::Idle).await;
    let launches = claude.launches();
    assert_eq!(launches.len(), 2);
    assert_eq!(launches[1].resume.as_deref(), Some(SESSION));
    assert_eq!(
        turn_ends(&daemon.events()).last(),
        Some(&(TurnOutcome::Completed, Some("pineapple".into())))
    );
}

#[tokio::test]
async fn a_later_message_goes_to_the_running_claude() {
    // Both turns in one process.
    let claude = FakeClaude::playing([Recorded::new(VERSION, "two-turns", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude.clone()).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    for word in ["one", "two"] {
        let text = format!("Reply with exactly the word: {word}");
        assert_eq!(send(&mut client, message(id, &text)).await, Reply::Accepted);
        until_status(&mut client, id, WireThreadStatus::Running).await;
        until_status(&mut client, id, WireThreadStatus::Idle).await;
    }
    assert_eq!(claude.launches().len(), 1);
    let replies: Vec<_> = turn_ends(&daemon.events())
        .into_iter()
        .map(|(_, reply)| reply)
        .collect();
    assert_eq!(replies, [Some("one".into()), Some("two".into())]);
}

#[tokio::test]
async fn a_claude_that_cannot_start_fails_the_turn_instead_of_leaving_it_running() {
    // Nothing to play: every launch fails.
    let claude = FakeClaude::playing([]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    send(&mut client, message(id, "hello")).await;
    until_status(&mut client, id, WireThreadStatus::Running).await;
    // Its row says so until the next turn.
    until_status(&mut client, id, WireThreadStatus::Failed).await;
    let ends = turn_ends(&daemon.events());
    assert!(
        matches!(&ends[..], [(TurnOutcome::Failed { message }, None)] if message.starts_with("claude could not start")),
        "{ends:?}"
    );
}
