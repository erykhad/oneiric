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
use oneiric_protocol::{ServerMessage, ThreadId, WireCommand, WireThreadStatus};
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
