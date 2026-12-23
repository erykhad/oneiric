//! Turns end to end: a real daemon in-process, a client speaking the
//! protocol, and a fake `claude` playing the 2.1.352 recordings, through
//! the executor that runs `RunTurn` (`oneiric_server::ClaudeExecutor`).

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used)]

use std::time::Duration;

use oneiric_client::{Client, Incoming, Reply, Resume};
use oneiric_core::{ApprovalOutcome, Event, ItemKind, TranscriptItem, TurnOutcome};
use oneiric_protocol::{
    ServerMessage, ThreadId, WireAlwaysAllow, WireAnswer, WireApproval, WireApprovalDecision,
    WireAsker, WireCommand, WirePermissionMode, WireRequestKind, WireThread, WireThreadStatus,
};
use oneiric_server::test_support::{FakeClaude, PermissionMode, Recorded, TestDaemon};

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

fn message(thread_id: ThreadId, text: &str) -> WireCommand {
    WireCommand::SendMessage {
        attachments: Vec::new(),
        thread_id,
        text: text.into(),
    }
}

/// Wait (up to 10 s) for thread `id`'s row to say `status`, and return it.
async fn until_status(
    client: &mut Client<()>,
    id: ThreadId,
    status: WireThreadStatus,
) -> WireThread {
    let wait = async {
        loop {
            if let Incoming::Message(ServerMessage::ThreadUpserted { thread, .. }) =
                client.next_message().await.unwrap()
                && thread.thread_id == id
                && thread.status == status
            {
                return *thread;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), wait)
        .await
        .unwrap_or_else(|_| panic!("thread {id:?} never became {status:?}"))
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

/// The thread's own model starts `claude`, and one chosen later reaches
/// the running process before the next turn's message.
#[tokio::test]
async fn a_threads_own_model_starts_claude_and_a_later_choice_switches_it() {
    let claude = FakeClaude::playing([Recorded::new("synthetic", "set-model-when-idle", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude.clone()).await;
    let mut client = connect(&daemon).await;
    let command = WireCommand::CreateThread {
        setup: Default::default(),
        title: "t".into(),
        project_id: None,
        model: Some("haiku".into()),
        issue: None,
    };
    let Reply::Created(id) = send(&mut client, command).await else {
        panic!("the thread was not created");
    };
    let one = message(id, "Reply with exactly the word: one");
    assert_eq!(send(&mut client, one).await, Reply::Accepted);
    until_status(&mut client, id, WireThreadStatus::Running).await;
    until_status(&mut client, id, WireThreadStatus::Idle).await;

    let choose = WireCommand::SetThreadModel {
        thread_id: id,
        model: Some("sonnet".into()),
    };
    assert_eq!(send(&mut client, choose).await, Reply::Accepted);
    let two = message(id, "Reply with exactly the word: two");
    assert_eq!(send(&mut client, two).await, Reply::Accepted);
    until_logged(&daemon, |events| turn_ends(events).len() == 2).await;

    assert_eq!(
        turn_ends(&daemon.events()),
        [
            (TurnOutcome::Completed, Some("one".into())),
            (TurnOutcome::Completed, Some("two".into())),
        ]
    );
    let launches = claude.launches();
    assert_eq!(launches.len(), 1, "one process ran both");
    assert_eq!(launches[0].model.as_deref(), Some("haiku"));
}

/// A thread with no model of its own follows the setting with its next
/// message, on the `claude` it has running too.
#[tokio::test]
async fn a_changed_model_setting_reaches_a_running_claude() {
    let claude = FakeClaude::playing([Recorded::new("synthetic", "set-model-when-idle", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude.clone()).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    let one = message(id, "Reply with exactly the word: one");
    assert_eq!(send(&mut client, one).await, Reply::Accepted);
    until_logged(&daemon, |events| turn_ends(events).len() == 1).await;

    std::fs::write(
        daemon.settings_file(),
        r#"{ "providers": { "claude": { "model": "sonnet" } } }"#,
    )
    .unwrap();
    daemon
        .until_claude_config(|config| config.model.as_deref() == Some("sonnet"))
        .await;
    let two = message(id, "Reply with exactly the word: two");
    assert_eq!(send(&mut client, two).await, Reply::Accepted);
    // The recording goes on only once it is sent `set_model`.
    until_logged(&daemon, |events| turn_ends(events).len() == 2).await;
    assert_eq!(
        turn_ends(&daemon.events())[1],
        (TurnOutcome::Completed, Some("two".into()))
    );
    assert_eq!(claude.launches().len(), 1);
}

/// A model `claude` refuses fails the turn: it never runs on another one
/// than the user chose.
#[tokio::test]
async fn a_model_claude_refuses_fails_the_turn() {
    let claude = FakeClaude::playing([Recorded::new("synthetic", "set-model-refused", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude.clone()).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    let one = message(id, "Reply with exactly the word: one");
    assert_eq!(send(&mut client, one).await, Reply::Accepted);
    until_logged(&daemon, |events| turn_ends(events).len() == 1).await;

    let choose = WireCommand::SetThreadModel {
        thread_id: id,
        model: Some("no-such-model".into()),
    };
    assert_eq!(send(&mut client, choose).await, Reply::Accepted);
    let two = message(id, "Reply with exactly the word: two");
    assert_eq!(send(&mut client, two).await, Reply::Accepted);
    until_logged(&daemon, |events| turn_ends(events).len() == 2).await;
    let (outcome, reply) = turn_ends(&daemon.events()).remove(1);
    assert!(
        matches!(&outcome, TurnOutcome::Failed { message } if message.contains("no-such-model")),
        "{outcome:?}"
    );
    assert_eq!(reply, None);
}

/// Choosing Claude's own pick for a thread overrides the setting: `claude`
/// starts with no model named.
#[tokio::test]
async fn claudes_own_pick_names_no_model() {
    let claude = FakeClaude::playing([Recorded::new(VERSION, "plain-turn", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude.clone()).await;
    let mut client = connect(&daemon).await;
    let command = WireCommand::CreateThread {
        setup: Default::default(),
        title: "t".into(),
        project_id: None,
        model: Some("default".into()),
        issue: None,
    };
    let Reply::Created(id) = send(&mut client, command).await else {
        panic!("the thread was not created");
    };
    let hello = message(id, "Reply with exactly the word: hello");
    assert_eq!(send(&mut client, hello).await, Reply::Accepted);
    until_logged(&daemon, |events| turn_ends(events).len() == 1).await;
    assert_eq!(claude.launches()[0].model, None);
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

/// Wait (up to 10 s) for thread `id`'s row to have `queued` queued
/// messages (their texts), paused or not, and return it.
async fn until_queue(
    client: &mut Client<()>,
    id: ThreadId,
    queued: &[&str],
    paused: bool,
) -> WireThread {
    let wait = async {
        loop {
            if let Incoming::Message(ServerMessage::ThreadUpserted { thread, .. }) =
                client.next_message().await.unwrap()
                && thread.thread_id == id
                && thread
                    .queue
                    .iter()
                    .map(|m| m.text.as_str())
                    .eq(queued.iter().copied())
                && thread.queue_paused == paused
            {
                return *thread;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), wait)
        .await
        .unwrap_or_else(|_| panic!("thread {id:?} never had the queue {queued:?}"))
}

/// Thread `id`'s row as a client connecting now gets it.
async fn daemon_row(daemon: &TestDaemon, id: ThreadId) -> WireThread {
    let (mut client, _) = Client::<()>::connect(&daemon.url(), "test", Resume::FromStart)
        .await
        .unwrap();
    match client.next_message().await.unwrap() {
        Incoming::Message(ServerMessage::Snapshot { threads, .. }) => threads
            .into_iter()
            .find(|thread| thread.thread_id == id)
            .unwrap(),
        other => panic!("expected the snapshot, got {other:?}"),
    }
}

/// The texts of the turns that started in `events`.
fn turn_texts(events: &[Event]) -> Vec<Option<String>> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::TurnStarted { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

const SLEEP: &str = "Run this exact Bash command and nothing else: sleep 60";

#[tokio::test]
async fn a_message_while_a_turn_runs_is_queued() {
    // interrupt.jsonl's turn runs `sleep 60` until it is interrupted.
    let claude = FakeClaude::playing([Recorded::new(VERSION, "interrupt", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    send(&mut client, message(id, SLEEP)).await;
    let again = send(&mut client, message(id, "and again")).await;
    assert_eq!(again, Reply::Accepted);
    let row = until_queue(&mut client, id, &["and again"], false).await;
    assert_eq!(row.status, WireThreadStatus::Running);
    let empty = send(&mut client, message(id, "  ")).await;
    assert_eq!(empty, Reply::Rejected("message must not be empty".into()));
}

/// Stopping one task is asked of the thread's `claude` and touches nothing
/// else: the turn runs on. It is not judged whether there is such a task.
#[tokio::test]
async fn stopping_one_task_leaves_the_turn_running() {
    let claude = FakeClaude::playing([Recorded::new(VERSION, "interrupt", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    let stop = |thread_id| WireCommand::StopTask {
        thread_id,
        task_id: "bmw9dtyuy".into(),
    };
    send(&mut client, message(id, SLEEP)).await;
    until_status(&mut client, id, WireThreadStatus::Running).await;
    let logged = daemon.events().len();
    assert_eq!(send(&mut client, stop(id)).await, Reply::Accepted);

    let asked = oneiric_core::Effect::StopTask {
        thread_id: oneiric_core::ThreadId::new(id.get()),
        task_id: "bmw9dtyuy".into(),
    };
    assert_eq!(
        daemon.effects().iter().filter(|e| **e == asked).count(),
        1,
        "{:#?}",
        daemon.effects()
    );
    let after = daemon.events().split_off(logged);
    assert!(
        !after.iter().any(|event| matches!(
            event,
            Event::TurnStopRequested { .. } | Event::TurnEnded { .. }
        )),
        "{after:#?}"
    );
    assert_eq!(
        daemon_row(&daemon, id).await.status,
        WireThreadStatus::Running
    );
    assert_eq!(
        send(&mut client, stop(ThreadId::new(9))).await,
        Reply::Rejected("thread-9 does not exist".into())
    );
}

/// Send Now stops the running turn and sends that message as soon as it
/// has ended, and nothing else; when that turn completes, the queue goes
/// on with the next message.
#[tokio::test]
async fn send_now_steers_the_turn_and_the_queue_goes_on_when_it_completes() {
    // steer.jsonl: interrupt.jsonl's turn, interrupted, then one more turn
    // in the same process (its reply is "two"); a third turn never ends.
    let claude = FakeClaude::playing([Recorded::new("synthetic", "steer", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude.clone()).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    send(&mut client, message(id, SLEEP)).await;
    until_status(&mut client, id, WireThreadStatus::Running).await;
    send(&mut client, message(id, "Reply with exactly the word: two")).await;
    send(&mut client, message(id, "then this")).await;
    let row = until_queue(
        &mut client,
        id,
        &["Reply with exactly the word: two", "then this"],
        false,
    )
    .await;

    let now = WireCommand::SendQueuedMessageNow {
        thread_id: id,
        message_id: row.queue[0].message_id,
    };
    assert_eq!(send(&mut client, now).await, Reply::Accepted);
    until_logged(&daemon, |events| turn_texts(events).len() == 3).await;

    let events = daemon.events();
    assert_eq!(
        turn_texts(&events),
        [
            Some(SLEEP.into()),
            Some("Reply with exactly the word: two".into()),
            Some("then this".into()),
        ]
    );
    assert_eq!(
        turn_ends(&events),
        [
            (TurnOutcome::Interrupted, None),
            (TurnOutcome::Completed, Some("two".into())),
        ]
    );
    // The last row the commit that sent it brings: running, queue empty.
    until_status(&mut client, id, WireThreadStatus::Running).await;
    let row = daemon_row(&daemon, id).await;
    assert_eq!(row.queue, []);
    assert_eq!(claude.launches().len(), 1);
}

/// A stop pauses the queue: the turn ends and nothing more is sent until
/// the user sends something (here, Send Now on the queued message).
#[tokio::test]
async fn a_stop_pauses_the_queue_until_the_user_sends_again() {
    let claude = FakeClaude::playing([Recorded::new("synthetic", "steer", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    send(&mut client, message(id, SLEEP)).await;
    until_status(&mut client, id, WireThreadStatus::Running).await;
    send(&mut client, message(id, "Reply with exactly the word: two")).await;
    let stop = WireCommand::StopTurn { thread_id: id };
    assert_eq!(send(&mut client, stop).await, Reply::Accepted);
    let row = until_queue(&mut client, id, &["Reply with exactly the word: two"], true).await;
    let queued = row.queue[0].message_id;
    // The user stopped it: its end is nothing to tell them of.
    let stopped = until_status(&mut client, id, WireThreadStatus::Idle).await;
    assert_eq!(stopped.ended_turn, None);
    assert_eq!(turn_texts(&daemon.events()).len(), 1);

    let now = WireCommand::SendQueuedMessageNow {
        thread_id: id,
        message_id: queued,
    };
    assert_eq!(send(&mut client, now).await, Reply::Accepted);
    until_status(&mut client, id, WireThreadStatus::Running).await;
    let ended = until_status(&mut client, id, WireThreadStatus::Idle).await;
    assert_eq!(ended.ended_turn, Some(2));
    assert_eq!(
        turn_ends(&daemon.events()),
        [
            (TurnOutcome::Interrupted, None),
            (TurnOutcome::Completed, Some("two".into())),
        ]
    );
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
                return *thread;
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
            } => Some((request_id.clone(), outcome.clone())),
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
            asked_by: None,
            request_id: WRITE_REQUEST.into(),
            tool: "Write".into(),
            subject: "<project>\\hello.txt".into(),
            description: Some("hello.txt".into()),
            tool_call: Some("toolu_000000000000000000000002".into()),
            kind: Default::default(),
            // Claude suggests accepting edits for the session.
            always: Some(WireAlwaysAllow::AcceptEdits),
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

/// The subagent of the 2.1.352 `subagent-approval*` recordings.
fn hello_subagent() -> WireAsker {
    WireAsker {
        agent_id: "00000000000000002".into(),
        agent_type: Some("general-purpose".into()),
        description: Some("Create hello.txt file".into()),
        workflow: None,
    }
}

#[tokio::test]
async fn a_subagents_approval_says_which_subagent_asks() {
    let claude = FakeClaude::playing([Recorded::new(VERSION, "subagent-approval", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    send(&mut client, message(id, "Have a subagent write hello.txt")).await;

    let row = until_asked(&mut client, id).await;
    assert_eq!(row.approvals.len(), 1);
    assert_eq!(row.approvals[0].tool, "Write");
    assert_eq!(row.approvals[0].asked_by, Some(hello_subagent()));
    let request_id = row.approvals[0].request_id.clone();
    let allow = resolve(id, &request_id, WireApprovalDecision::Allow);
    assert_eq!(send(&mut client, allow).await, Reply::Accepted);
    until_status(&mut client, id, WireThreadStatus::Idle).await;
    assert_eq!(
        turn_ends(&daemon.events()),
        [(TurnOutcome::Completed, Some("done".into()))]
    );
}

/// A background subagent asks after `claude` wrote the turn's `result`.
/// `claude` reports no idle in between, so the thread's turn still runs:
/// the request joins it, waits, and is answered.
#[tokio::test]
async fn a_background_subagent_that_asks_after_the_result_is_answered() {
    let claude = FakeClaude::playing([Recorded::new(VERSION, "subagent-approval-background", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    send(
        &mut client,
        message(id, "Write hello.txt in the background"),
    )
    .await;

    let row = until_asked(&mut client, id).await;
    assert_eq!(row.approvals.len(), 1);
    assert_eq!(row.approvals[0].asked_by, Some(hello_subagent()));
    // The reply `claude` ended on is in, and nothing was answered for the
    // user.
    let events = daemon.events();
    assert!(events.iter().any(|event| matches!(
        event,
        Event::TranscriptRecorded { item: TranscriptItem { parent: None, kind: ItemKind::Text { text }, .. }, .. }
            if text.starts_with("Launched the background agent")
    )));
    assert_eq!(approvals_resolved(&events), []);
    assert_eq!(turn_ends(&events), []);

    let request_id = row.approvals[0].request_id.clone();
    let allow = resolve(id, &request_id, WireApprovalDecision::Allow);
    assert_eq!(send(&mut client, allow).await, Reply::Accepted);
    until_status(&mut client, id, WireThreadStatus::Idle).await;
    let events = daemon.events();
    assert_eq!(
        approvals_resolved(&events),
        [(request_id, ApprovalOutcome::Allowed)]
    );
    assert_eq!(
        turn_ends(&events),
        [(TurnOutcome::Completed, Some("done".into()))]
    );
}

/// The Workflow call is the thread's own agent asking; what one of the
/// workflow's agents asks names that agent and its workflow.
#[tokio::test]
async fn a_workflows_agent_that_asks_is_named_with_its_workflow() {
    let claude = FakeClaude::playing([Recorded::new(VERSION, "workflow", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    send(&mut client, message(id, "Run a workflow of two agents")).await;

    let mut asked = Vec::new();
    for _ in 0..2 {
        let row = until_asked(&mut client, id).await;
        let [approval] = &row.approvals[..] else {
            panic!("{row:?}")
        };
        asked.push((approval.tool.clone(), approval.asked_by.clone()));
        let allow = resolve(id, &approval.request_id, WireApprovalDecision::Allow);
        assert_eq!(send(&mut client, allow).await, Reply::Accepted);
    }
    until_status(&mut client, id, WireThreadStatus::Idle).await;
    assert_eq!(
        asked,
        [
            ("Workflow".into(), None),
            (
                "Write".into(),
                Some(WireAsker {
                    agent_id: "00000000000000004".into(),
                    agent_type: None,
                    description: Some("blue".into()),
                    workflow: Some("red-blue".into()),
                })
            ),
        ]
    );
}

/// "Always allow" on an edit gives Claude its own suggestion (accept edits
/// for the session), and the thread keeps accepting edits: its next
/// `claude`, after a restart, starts in that mode.
#[tokio::test]
async fn always_allowing_an_edit_keeps_the_thread_accepting_edits_after_a_restart() {
    let claude = FakeClaude::playing([
        Recorded::new(VERSION, "tool-allowed", 0),
        Recorded::new(VERSION, "plain-turn", 0),
    ]);
    let mut daemon = TestDaemon::start_on_disk_with_claude(claude.clone()).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    send(&mut client, message(id, "Write hi to hello.txt")).await;
    let row = until_asked(&mut client, id).await;
    assert_eq!(row.approvals[0].always, Some(WireAlwaysAllow::AcceptEdits));
    assert_eq!(
        send(
            &mut client,
            resolve(id, WRITE_REQUEST, WireApprovalDecision::AllowAlways),
        )
        .await,
        Reply::Accepted
    );
    until_status(&mut client, id, WireThreadStatus::Idle).await;
    assert_eq!(
        approvals_resolved(&daemon.events()),
        [(WRITE_REQUEST.into(), ApprovalOutcome::AllowedAlways)]
    );
    assert_eq!(
        daemon_row(&daemon, id).await.permission_mode,
        Some(WirePermissionMode::AcceptEdits)
    );

    daemon.restart().await;
    let mut client = connect(&daemon).await;
    send(
        &mut client,
        message(id, "Reply with exactly the word: hello"),
    )
    .await;
    until_status(&mut client, id, WireThreadStatus::Running).await;
    until_status(&mut client, id, WireThreadStatus::Idle).await;
    let launches = claude.launches();
    assert_eq!(launches.len(), 2);
    assert_eq!(launches[0].permission_mode, PermissionMode::Default);
    assert_eq!(launches[1].permission_mode, PermissionMode::AcceptEdits);
}

/// Always allowing an edit has Claude accept edits by itself, so going back
/// to Supervised is told to it, though that is the mode it started in.
#[tokio::test]
async fn supervised_after_always_allowing_edits_reaches_claude() {
    let claude = FakeClaude::playing([Recorded::new(VERSION, "tool-allowed", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude.clone()).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    send(&mut client, message(id, "Write hi to hello.txt")).await;
    until_asked(&mut client, id).await;
    let always = resolve(id, WRITE_REQUEST, WireApprovalDecision::AllowAlways);
    assert_eq!(send(&mut client, always).await, Reply::Accepted);
    until_status(&mut client, id, WireThreadStatus::Idle).await;
    let told = |claude: &FakeClaude| {
        claude
            .written()
            .iter()
            .filter(|line| {
                line["request"]["subtype"] == "set_permission_mode"
                    && line["request"]["mode"] == "default"
            })
            .count()
    };
    let before = told(&claude);
    let supervised = WireCommand::SetPermissionMode {
        thread_id: id,
        mode: WirePermissionMode::Default,
    };
    assert_eq!(send(&mut client, supervised).await, Reply::Accepted);
    let wait = async {
        while told(&claude) == before {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), wait)
        .await
        .expect("claude was not told to ask again");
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

/// Claude's question waits for the user's answers, which go back to it;
/// the turn then finishes with what it made of them.
#[tokio::test]
async fn a_question_claude_asks_waits_for_the_users_answers() {
    let claude = FakeClaude::playing([Recorded::new(VERSION, "ask-user-question", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    send(&mut client, message(id, "Ask me which language I prefer")).await;
    let row = until_asked(&mut client, id).await;
    let asked = &row.approvals[0];
    let WireRequestKind::Question { questions } = &asked.kind else {
        panic!("not a question: {asked:?}");
    };
    assert_eq!(questions[0].question, "Which language do you prefer?");
    assert_eq!(questions[0].options.len(), 2);
    // An answer that does not fit is refused, and the question still waits.
    let allow = send(
        &mut client,
        resolve(id, &asked.request_id, WireApprovalDecision::Allow),
    )
    .await;
    assert!(matches!(allow, Reply::Rejected(_)), "{allow:?}");
    let answers = vec![WireAnswer {
        chosen: vec!["Rust".into()],
        other: None,
    }];
    let reply = send(
        &mut client,
        resolve(
            id,
            &asked.request_id,
            WireApprovalDecision::Answer { answers },
        ),
    )
    .await;
    assert_eq!(reply, Reply::Accepted);
    until_status(&mut client, id, WireThreadStatus::Idle).await;
    let events = daemon.events();
    assert_eq!(
        approvals_resolved(&events),
        [(
            asked.request_id.clone(),
            ApprovalOutcome::Answered {
                answers: vec![oneiric_core::Answer {
                    chosen: vec!["Rust".into()],
                    other: None,
                }]
            }
        )]
    );
    assert_eq!(
        turn_ends(&events),
        [(TurnOutcome::Completed, Some("Rust".into()))]
    );
}

/// Claude's plan waits to be accepted; accepted, Claude goes on (here
/// asking to run a command, which is allowed) and the turn finishes.
#[tokio::test]
async fn an_accepted_plan_lets_claude_go_on() {
    let claude = FakeClaude::playing([Recorded::new(VERSION, "plan-mode", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    send(&mut client, message(id, "Plan adding a function")).await;
    let row = until_asked(&mut client, id).await;
    let plan = &row.approvals[0];
    assert!(
        matches!(&plan.kind, WireRequestKind::Plan { plan } if plan.contains("pub fn add")),
        "{plan:?}"
    );
    let approve = WireApprovalDecision::ApprovePlan {
        mode: WirePermissionMode::AcceptEdits,
    };
    assert_eq!(
        send(&mut client, resolve(id, &plan.request_id, approve)).await,
        Reply::Accepted
    );
    // Then the command it asks to run.
    let command = loop {
        let row = until_asked(&mut client, id).await;
        if let Some(asked) = row
            .approvals
            .iter()
            .find(|asked| asked.request_id != plan.request_id)
        {
            break asked.clone();
        }
    };
    assert_eq!(command.kind, WireRequestKind::Tool);
    send(
        &mut client,
        resolve(id, &command.request_id, WireApprovalDecision::Allow),
    )
    .await;
    until_status(&mut client, id, WireThreadStatus::Idle).await;
    let events = daemon.events();
    assert_eq!(
        approvals_resolved(&events)[0],
        (
            plan.request_id.clone(),
            ApprovalOutcome::PlanApproved {
                mode: oneiric_core::PermissionMode::AcceptEdits
            }
        )
    );
    assert!(matches!(
        &turn_ends(&events)[..],
        [(TurnOutcome::Completed, _)]
    ));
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

/// Retry sends a failed turn's message again, as a new turn; the daemon
/// looks the message up, and the row lists the turns that offer it.
#[tokio::test]
async fn retrying_a_failed_turn_sends_its_message_again() {
    // Nothing to play: every launch fails.
    let claude = FakeClaude::playing([]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    send(&mut client, message(id, "hello")).await;
    until_status(&mut client, id, WireThreadStatus::Failed).await;
    assert_eq!(daemon_row(&daemon, id).await.retry_turns, [1]);

    let retry = |turn| WireCommand::RetryTurn {
        thread_id: id,
        turn,
    };
    assert_eq!(send(&mut client, retry(1)).await, Reply::Accepted);
    until_logged(&daemon, |events| turn_ends(events).len() == 2).await;
    assert_eq!(
        turn_texts(&daemon.events()),
        [Some("hello".into()), Some("hello".into())]
    );
    // Turn 1 was retried; turn 2 failed in its turn and offers it now.
    assert_eq!(daemon_row(&daemon, id).await.retry_turns, [2]);
    assert!(matches!(
        send(&mut client, retry(1)).await,
        Reply::Rejected(reason) if reason.contains("cannot be retried")
    ));
}

/// Archiving a thread that runs a turn hides it at once and clears its
/// queue; the turn goes on (here until it is stopped), and the thread is
/// fully archived when it ends.
#[tokio::test]
async fn archiving_a_running_thread_hides_it_at_once_and_its_turn_goes_on() {
    let claude = FakeClaude::playing([Recorded::new("synthetic", "steer", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    send(&mut client, message(id, SLEEP)).await;
    until_status(&mut client, id, WireThreadStatus::Running).await;
    send(&mut client, message(id, "Reply with exactly the word: two")).await;
    let archive = WireCommand::ArchiveThread { thread_id: id };
    assert_eq!(send(&mut client, archive).await, Reply::Accepted);
    let row = daemon_row(&daemon, id).await;
    assert!(row.archived_at_ms.is_some());
    assert_eq!(row.queue, []);
    assert_eq!(row.status, WireThreadStatus::Running);
    let refused = send(&mut client, message(id, "more")).await;
    assert!(
        matches!(&refused, Reply::Rejected(reason) if reason.contains("finishing its turn")),
        "{refused:?}"
    );

    let stop = WireCommand::StopTurn { thread_id: id };
    assert_eq!(send(&mut client, stop).await, Reply::Accepted);
    until_logged(&daemon, |events| !turn_ends(events).is_empty()).await;
    let row = daemon_row(&daemon, id).await;
    assert!(row.archived_at_ms.is_some());
    assert_eq!(row.status, WireThreadStatus::Idle);
    let events = daemon.events();
    assert_eq!(turn_texts(&events), [Some(SLEEP.into())]);
    assert_eq!(turn_ends(&events), [(TurnOutcome::Interrupted, None)]);
}

/// Archiving a thread whose turn waits for an approval cancels the
/// approval (claude is told no) and stops the turn: nobody can answer it.
#[tokio::test]
async fn archiving_a_thread_waiting_for_an_approval_stops_its_turn() {
    let claude = FakeClaude::playing([Recorded::new(VERSION, "tool-allowed", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    send(&mut client, message(id, "Write hi to hello.txt")).await;
    until_asked(&mut client, id).await;
    let archive = WireCommand::ArchiveThread { thread_id: id };
    assert_eq!(send(&mut client, archive).await, Reply::Accepted);
    until_logged(&daemon, |events| !turn_ends(events).is_empty()).await;

    let events = daemon.events();
    assert_eq!(
        approvals_resolved(&events),
        [(WRITE_REQUEST.into(), ApprovalOutcome::Cancelled)]
    );
    assert!(events.contains(&Event::TurnStopRequested {
        thread_id: oneiric_core::ThreadId::new(id.get()),
        turn: 1,
    }));
    let row = daemon_row(&daemon, id).await;
    assert!(row.archived_at_ms.is_some());
    assert_eq!(row.approvals, []);
}

/// Deleting a thread whose turn runs takes its row at once; its claude is
/// stopped, and nothing it was doing comes back.
#[tokio::test]
async fn deleting_a_running_thread_stops_its_claude() {
    let claude = FakeClaude::playing([Recorded::new(VERSION, "interrupt", 0)]);
    let mut daemon = TestDaemon::start_on_disk_with_claude(claude.clone()).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    send(&mut client, message(id, SLEEP)).await;
    until_status(&mut client, id, WireThreadStatus::Running).await;
    let delete = WireCommand::DeleteThread { thread_id: id };
    assert_eq!(send(&mut client, delete).await, Reply::Accepted);
    let removed = async {
        loop {
            if let Incoming::Message(ServerMessage::ThreadRemoved { thread_id, .. }) =
                client.next_message().await.unwrap()
                && thread_id == id
            {
                return;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), removed)
        .await
        .unwrap();
    // The process is gone without the grace period a running turn gets
    // at shutdown, and the log ends with the delete.
    let began = std::time::Instant::now();
    daemon.restart().await;
    assert!(
        began.elapsed() < Duration::from_secs(5),
        "{:?}",
        began.elapsed()
    );
    assert!(matches!(
        daemon.events().last(),
        Some(Event::ThreadDeleted { .. })
    ));
    assert_eq!(claude.launches().len(), 1);
}

/// A thread's `claude` starts with the model and permission mode the
/// daemon's settings give, read as it starts.
#[tokio::test]
async fn a_thread_starts_with_the_model_and_mode_the_settings_give() {
    let claude = FakeClaude::playing([Recorded::new(VERSION, "plain-turn", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude.clone()).await;
    let mut client = connect(&daemon).await;
    std::fs::write(
        daemon.settings_file(),
        r#"{ "providers": { "claude": { "model": "haiku", "permissionMode": "acceptEdits" } } }"#,
    )
    .unwrap();
    daemon
        .until_claude_config(|config| config.permission_mode == PermissionMode::AcceptEdits)
        .await;

    let id = create_thread(&mut client).await;
    let reply = send(
        &mut client,
        message(id, "Reply with exactly the word: hello"),
    )
    .await;
    assert_eq!(reply, Reply::Accepted);
    until_status(&mut client, id, WireThreadStatus::Running).await;
    until_status(&mut client, id, WireThreadStatus::Idle).await;

    let launches = claude.launches();
    assert_eq!(launches.len(), 1);
    assert_eq!(launches[0].model.as_deref(), Some("haiku"));
    assert_eq!(launches[0].permission_mode, PermissionMode::AcceptEdits);
    let args: Vec<String> = launches[0]
        .args()
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    assert!(!args.contains(&"--allow-dangerously-skip-permissions".to_owned()));
}
