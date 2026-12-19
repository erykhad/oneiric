//! Transcripts end to end (ADR 0011): a real daemon in-process, a client
//! speaking the protocol, and a fake `claude` playing the 2.1.352
//! recordings; what each turn shows is kept in the log and served to
//! clients a page at a time.

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used)]

use std::time::Duration;

use oneiric_client::{Client, Incoming, Reply, Resume};
use oneiric_core::{Event, ItemKind, TaskStatus, ToolKind, ToolStatus, TranscriptItem};
use oneiric_protocol::transcript::{
    WireApprovalOutcome, WireEntry, WireStreaming, WireToolKind, WireToolStatus, WireTurn,
    WireTurnOutcome,
};
use oneiric_protocol::{
    ServerMessage, ThreadId, WireApprovalDecision, WireCommand, WireThread, WireThreadStatus,
};
use oneiric_server::test_support::{FakeClaude, Recorded, TestDaemon};

const VERSION: &str = "2.1.352";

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

/// Send `command` and wait for its reply, skipping everything else.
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

/// Send `text` to thread `id` and wait for its turn to run and end.
async fn run_turn(client: &mut Client<()>, id: ThreadId, text: &str) {
    let command = WireCommand::SendMessage {
        thread_id: id,
        text: text.into(),
    };
    assert_eq!(send(client, command).await, Reply::Accepted);
    let mut seen_running = false;
    let wait = async {
        loop {
            if let Incoming::Message(ServerMessage::ThreadUpserted { thread, .. }) =
                client.next_message().await.unwrap()
                && thread.thread_id == id
            {
                match thread.status {
                    WireThreadStatus::Running => seen_running = true,
                    WireThreadStatus::Idle if seen_running => return,
                    _ => {}
                }
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), wait)
        .await
        .unwrap_or_else(|_| panic!("thread {id:?}'s turn never ended"));
}

/// The transcript items the log holds, in order.
fn items(events: &[Event]) -> Vec<TranscriptItem> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::TranscriptRecorded { item, .. } => Some(item.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_turns_reply_tool_calls_and_subagent_are_kept_in_the_log() {
    let claude = FakeClaude::playing([Recorded::new(VERSION, "subagent", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    run_turn(&mut client, id, "count the files with a subagent").await;

    let items = items(&daemon.events());
    let main: Vec<_> = items.iter().filter(|i| i.parent.is_none()).collect();
    let ItemKind::ToolCall(call) = &main[0].kind else {
        panic!("{main:?}")
    };
    assert_eq!(
        (call.kind, call.target.as_str()),
        (ToolKind::Agent, "Count project files")
    );
    assert!(main.iter().any(|i| matches!(
        &i.kind,
        ItemKind::TaskStarted(task) if task.agent && !task.background
    )));
    assert!(main.iter().any(|i| matches!(
        &i.kind,
        ItemKind::TaskEnded(task) if task.status == TaskStatus::Completed
    )));
    assert!(main.iter().any(|i| matches!(
        &i.kind,
        ItemKind::ToolResult { status: ToolStatus::Succeeded, id, .. } if *id == call.id
    )));
    assert_eq!(
        main.last().map(|i| &i.kind),
        Some(&ItemKind::Text { text: "2".into() })
    );
    // The subagent's own tool call is kept, apart.
    assert!(
        items
            .iter()
            .any(|i| i.parent.as_deref() == Some(call.id.as_str())
                && matches!(&i.kind, ItemKind::ToolCall(c) if c.kind == ToolKind::Search))
    );
}

/// Follow thread `id`'s transcript and wait for its newest page.
async fn watch(client: &mut Client<()>, id: ThreadId) -> (u64, Vec<WireTurn>) {
    client.watch_transcript(Some(id)).await.unwrap();
    let wait = async {
        loop {
            if let Incoming::Message(ServerMessage::TranscriptPage {
                thread_id,
                before: None,
                seq,
                turns,
                ..
            }) = client.next_message().await.unwrap()
                && thread_id == id
            {
                return (seq, turns);
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), wait)
        .await
        .unwrap_or_else(|_| panic!("the page never came"))
}

#[tokio::test]
async fn a_watched_thread_gets_its_turns_as_a_page() {
    let claude = FakeClaude::playing([Recorded::new(VERSION, "plain-turn", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    run_turn(&mut client, id, "Reply with exactly the word: hello").await;

    let (_, turns) = watch(&mut client, id).await;
    assert_eq!(turns.len(), 1);
    let turn = &turns[0];
    assert_eq!(
        turn.header.prompt.as_deref(),
        Some("Reply with exactly the word: hello")
    );
    assert_eq!(
        turn.entries,
        [WireEntry::Text {
            text: "hello".into()
        }]
    );
    let ending = turn.header.ending.as_ref().unwrap();
    assert_eq!(ending.outcome, WireTurnOutcome::Completed);
    assert_eq!(ending.usage.unwrap().output_tokens, 4);
}

#[tokio::test]
async fn a_running_turn_streams_then_changes_in_place() {
    let claude = FakeClaude::playing([Recorded::new(VERSION, "plain-turn", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    let (page_seq, turns) = watch(&mut client, id).await;
    assert!(turns.is_empty());

    let command = WireCommand::SendMessage {
        thread_id: id,
        text: "hi".into(),
    };
    client.send_command(command, ()).await.unwrap();
    let mut streamed = Vec::new();
    let mut entries = Vec::new();
    let wait = async {
        loop {
            match client.next_message().await.unwrap() {
                Incoming::Message(ServerMessage::TranscriptStreaming {
                    thread_id,
                    streaming,
                    ..
                }) if thread_id == id => streamed.push(streaming),
                Incoming::Message(ServerMessage::TranscriptChanged {
                    thread_id,
                    seq,
                    change,
                }) if thread_id == id => {
                    assert!(seq > page_seq);
                    if let Some(at) = change.entry {
                        entries.push((at.index, at.entry));
                    }
                    if change.turn.ending.is_some() {
                        return;
                    }
                }
                _ => {}
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), wait)
        .await
        .unwrap_or_else(|_| panic!("the turn never ended"));
    assert_eq!(
        streamed,
        [
            Some(WireStreaming {
                thinking: false,
                text: "hello".into()
            }),
            None
        ]
    );
    assert_eq!(
        entries,
        [(
            0,
            WireEntry::Text {
                text: "hello".into()
            }
        )]
    );
}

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

#[tokio::test]
async fn a_denied_approval_shows_as_answered_and_its_tool_as_denied() {
    let claude = FakeClaude::playing([Recorded::new(VERSION, "tool-denied", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    let command = WireCommand::SendMessage {
        thread_id: id,
        text: "Use the Edit tool".into(),
    };
    assert_eq!(send(&mut client, command).await, Reply::Accepted);
    let row = until_asked(&mut client, id).await;
    let request_id = row.approvals[0].request_id.clone();
    let deny = WireCommand::ResolveApproval {
        thread_id: id,
        request_id: request_id.clone(),
        decision: WireApprovalDecision::Deny,
    };
    assert_eq!(send(&mut client, deny).await, Reply::Accepted);
    let ended = async {
        loop {
            if let Incoming::Message(ServerMessage::ThreadUpserted { thread, .. }) =
                client.next_message().await.unwrap()
                && thread.thread_id == id
                && thread.status == WireThreadStatus::Idle
            {
                return;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), ended)
        .await
        .unwrap();

    let (_, turns) = watch(&mut client, id).await;
    let entries = &turns[0].entries;
    assert!(entries.iter().any(|entry| matches!(
        entry,
        WireEntry::Tool(call) if call.tool_kind == WireToolKind::Edit
            && call.target == "README.md"
            && call.status == Some(WireToolStatus::Denied)
    )));
    assert!(entries.contains(&WireEntry::Approval {
        request_id,
        tool: "Edit".into(),
        subject: row.approvals[0].subject.clone(),
        tool_call: row.approvals[0].tool_call.clone(),
        request: Default::default(),
        outcome: Some(WireApprovalOutcome::Denied),
    }));
    assert!(entries.contains(&WireEntry::Thinking {
        text: None,
        duration_ms: entries.iter().find_map(|e| match e {
            WireEntry::Thinking { duration_ms, .. } => *duration_ms,
            _ => None,
        }),
    }));
}
