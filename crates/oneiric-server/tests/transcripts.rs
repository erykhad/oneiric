//! Transcripts end to end (ADR 0011): a real daemon in-process, a client
//! speaking the protocol, and a fake `claude` playing the 2.1.352
//! recordings; what each turn shows is kept in the log and served to
//! clients a page at a time, and the subagents and background commands
//! its turns start are listed, each subagent with its own conversation.

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used)]

use std::time::Duration;

use oneiric_client::{Client, Incoming, Reply, Resume};
use oneiric_core::{Event, ItemKind, TaskKind, TaskStatus, ToolKind, ToolStatus, TranscriptItem};
use oneiric_protocol::transcript::{
    WireApprovalOutcome, WireEntry, WireStreaming, WireTask, WireTaskKind, WireTaskStatus,
    WireToolKind, WireToolStatus, WireTurn, WireTurnOutcome,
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

/// Send `text` to thread `id` and wait for its turn to run and end.
async fn run_turn(client: &mut Client<()>, id: ThreadId, text: &str) {
    let command = WireCommand::SendMessage {
        attachments: Vec::new(),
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
        ItemKind::TaskStarted(task) if task.kind == TaskKind::Subagent && !task.background
    )));
    assert!(main.iter().any(|i| matches!(
        &i.kind,
        ItemKind::TaskEnded(task) if task.status == TaskStatus::Completed
    )));
    assert!(main.iter().any(|i| matches!(
        &i.kind,
        ItemKind::ToolResult(result) if result.status == ToolStatus::Succeeded && result.id == call.id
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
        attachments: Vec::new(),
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
                return *thread;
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
        attachments: Vec::new(),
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
        asked_by: None,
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

/// The next message for thread `id` that `pick` takes, skipping the rest.
async fn next_for<T>(
    client: &mut Client<()>,
    mut pick: impl FnMut(ServerMessage) -> Option<T>,
) -> T {
    let wait = async {
        loop {
            if let Incoming::Message(message) = client.next_message().await.unwrap()
                && let Some(found) = pick(message)
            {
                return found;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), wait)
        .await
        .unwrap_or_else(|_| panic!("the message never came"))
}

/// Follow thread `id`'s transcript and wait for its tasks, which come
/// after its page.
async fn watch_tasks(client: &mut Client<()>, id: ThreadId) -> (u64, Vec<WireTask>) {
    client.watch_transcript(Some(id)).await.unwrap();
    next_for(client, |message| match message {
        ServerMessage::Tasks {
            thread_id,
            seq,
            tasks,
        } if thread_id == id => Some((seq, tasks)),
        _ => None,
    })
    .await
}

/// The ids of `turn`'s tool calls of `kind`.
fn calls_of_kind(turn: &WireTurn, kind: WireToolKind) -> Vec<String> {
    turn.entries
        .iter()
        .filter_map(|entry| match entry {
            WireEntry::Tool(call) if call.tool_kind == kind => Some(call.id.clone()),
            _ => None,
        })
        .collect()
}

/// Follow subagent `task_id` of thread `id` and wait for its conversation.
async fn watch_subagent(
    client: &mut Client<()>,
    id: ThreadId,
    task_id: &str,
) -> (Option<String>, Vec<WireEntry>) {
    client
        .watch_subagent(id, Some(task_id.into()))
        .await
        .unwrap();
    next_for(client, |message| match message {
        ServerMessage::SubagentTranscript {
            thread_id,
            prompt,
            entries,
            ..
        } if thread_id == id => Some((prompt, entries)),
        _ => None,
    })
    .await
}

#[tokio::test]
async fn a_subagent_is_listed_with_how_it_went_and_opens_to_its_own_conversation() {
    let claude = FakeClaude::playing([Recorded::new(VERSION, "subagent", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    run_turn(&mut client, id, "count the files with a subagent").await;

    let (_, tasks) = watch_tasks(&mut client, id).await;
    assert_eq!(tasks.len(), 1);
    let task = &tasks[0];
    assert_eq!(task.kind, WireTaskKind::Subagent);
    assert_eq!(task.description, "Count project files");
    assert_eq!(task.agent_type.as_deref(), Some("general-purpose"));
    assert_eq!(task.model.as_deref(), Some("Haiku 5.5"));
    assert_eq!(task.status, Some(WireTaskStatus::Completed));
    assert_eq!(
        (task.tool_uses, task.tokens, task.duration_ms),
        (1, Some(14_091), Some(2_311))
    );
    assert!(!task.background);
    assert!(task.started_at_ms.is_some() && task.activity.is_none());

    let (prompt, entries) = watch_subagent(&mut client, id, &task.task_id).await;
    assert!(prompt.unwrap().starts_with("In the directory"));
    assert!(matches!(
        &entries[0],
        WireEntry::Tool(call) if call.tool_kind == WireToolKind::Search
            && call.status == Some(WireToolStatus::Succeeded)
    ));
    // `claude` sent no last reply of the subagent's: its summary is what it
    // reported.
    assert_eq!(entries.last(), Some(&WireEntry::Text { text: "2".into() }));
    // The thread's own conversation keeps none of it, only the call that
    // started it, which the task names.
    let (_, turns) = watch(&mut client, id).await;
    assert_eq!(
        calls_of_kind(&turns[0], WireToolKind::Agent),
        [task.tool_call.clone().unwrap()]
    );
    assert!(
        !turns[0]
            .entries
            .iter()
            .any(|e| matches!(e, WireEntry::Tool(c) if c.tool_kind == WireToolKind::Search))
    );
}

#[tokio::test]
async fn a_background_command_is_listed_with_its_status_only() {
    let claude = FakeClaude::playing([Recorded::new("synthetic", "background-command", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    run_turn(&mut client, id, "sleep in the background").await;

    let (_, tasks) = watch_tasks(&mut client, id).await;
    assert_eq!(tasks.len(), 1);
    let task = &tasks[0];
    assert_eq!(
        (task.kind, task.background, task.status, task.duration_ms),
        (
            WireTaskKind::Command,
            true,
            Some(WireTaskStatus::Completed),
            Some(3_014)
        )
    );
    assert_eq!(task.description, "Sleep, then say done");
    let (_, turns) = watch(&mut client, id).await;
    assert_eq!(
        calls_of_kind(&turns[0], WireToolKind::Command),
        [task.tool_call.clone().unwrap()]
    );
    let (_, entries) = watch_subagent(&mut client, id, &task.task_id).await;
    assert!(entries.is_empty());
}

/// A workflow is a task of its own kind: its name, how it went and how
/// long it ran. Its agents are no tasks, and it has no conversation.
#[tokio::test]
async fn a_workflow_is_listed_with_its_name_and_how_it_went() {
    let claude = FakeClaude::playing([Recorded::new(VERSION, "workflow", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    let (_, tasks) = watch_tasks(&mut client, id).await;
    assert!(tasks.is_empty());
    let command = WireCommand::SendMessage {
        thread_id: id,
        text: "run a workflow of two agents".into(),
        attachments: Vec::new(),
    };
    client.send_command(command, ()).await.unwrap();
    // It asks to start, then one of its agents asks to write.
    let mut changes = Vec::new();
    let mut answered = Vec::new();
    let wait = async {
        loop {
            match client.next_message().await.unwrap() {
                Incoming::Message(ServerMessage::ThreadUpserted { thread, .. }) => {
                    for approval in thread.approvals {
                        if !answered.contains(&approval.request_id) {
                            answered.push(approval.request_id.clone());
                            let allow = WireCommand::ResolveApproval {
                                thread_id: id,
                                request_id: approval.request_id,
                                decision: WireApprovalDecision::Allow,
                            };
                            client.send_command(allow, ()).await.unwrap();
                        }
                    }
                    if answered.len() == 2 && thread.status == WireThreadStatus::Idle {
                        return;
                    }
                }
                Incoming::Message(ServerMessage::TaskChanged { task, .. }) => changes.push(task),
                _ => {}
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), wait)
        .await
        .unwrap_or_else(|_| panic!("the workflow's turn never ended"));

    let states: Vec<_> = changes.iter().map(|task| task.status).collect();
    assert_eq!(states, [None, Some(WireTaskStatus::Completed)]);
    let (_, tasks) = watch_tasks(&mut client, id).await;
    let [task] = &tasks[..] else {
        panic!("{tasks:?}")
    };
    assert_eq!(
        (task.kind, task.workflow_name.as_deref(), task.background),
        (WireTaskKind::Workflow, Some("red-blue"), true)
    );
    assert_eq!(task.duration_ms, Some(3_074));
    assert_eq!((task.tool_uses, task.model.as_deref()), (0, None));
    assert!(items(&daemon.events()).iter().any(|item| matches!(
        &item.kind,
        ItemKind::TaskEnded(ended) if ended.summary.as_deref().is_some_and(
            |summary| summary.starts_with("Dynamic workflow") && summary.ends_with("completed")
        )
    )));
    let (_, entries) = watch_subagent(&mut client, id, &task.task_id).await;
    assert!(entries.is_empty());
}

/// A client stops one task, of each kind: it is told so only once `claude`
/// says the task ended, and the turn completes.
#[tokio::test]
async fn a_task_a_client_stops_ends_alone() {
    for name in [
        "stop-subagent",
        "stop-subagent-idle",
        "stop-subagent-foreground",
        "stop-background-command",
    ] {
        let claude = FakeClaude::playing([Recorded::new(VERSION, name, 0)]);
        let daemon = TestDaemon::start_on_disk_with_claude(claude).await;
        let mut client = connect(&daemon).await;
        let id = create_thread(&mut client).await;
        watch_tasks(&mut client, id).await;
        let command = WireCommand::SendMessage {
            thread_id: id,
            text: "start it".into(),
            attachments: Vec::new(),
        };
        client.send_command(command, ()).await.unwrap();
        let mut task_after = async |ended: bool| {
            next_for(&mut client, |message| match message {
                ServerMessage::TaskChanged { task, .. } if task.status.is_some() == ended => {
                    Some(task)
                }
                _ => None,
            })
            .await
        };
        let running = task_after(false).await;
        let mut other = connect(&daemon).await;
        let stop = WireCommand::StopTask {
            thread_id: id,
            task_id: running.task_id.clone(),
        };
        assert_eq!(send(&mut other, stop).await, Reply::Accepted, "{name}");
        let ended = task_after(true).await;
        assert_eq!(
            (ended.task_id, ended.status),
            (running.task_id, Some(WireTaskStatus::Stopped)),
            "{name}"
        );
        let ending = async {
            loop {
                let (_, turns) = watch(&mut other, id).await;
                assert_eq!(turns.len(), 1, "{name}");
                if let Some(ending) = turns[0].header.ending.clone() {
                    return ending;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        let ending = tokio::time::timeout(Duration::from_secs(10), ending)
            .await
            .unwrap_or_else(|_| panic!("{name}: the turn never ended"));
        assert_eq!(ending.outcome, WireTurnOutcome::Completed, "{name}");
    }
}

#[tokio::test]
async fn a_running_subagent_is_followed_as_it_goes() {
    let claude = FakeClaude::playing([Recorded::new(VERSION, "subagent-background", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude).await;
    let mut client = connect(&daemon).await;
    let id = create_thread(&mut client).await;
    let (tasks_seq, tasks) = watch_tasks(&mut client, id).await;
    assert!(tasks.is_empty());

    let command = WireCommand::SendMessage {
        attachments: Vec::new(),
        thread_id: id,
        text: "count in the background".into(),
    };
    client.send_command(command, ()).await.unwrap();
    // It starts running.
    let started = next_for(&mut client, |message| match message {
        ServerMessage::TaskChanged {
            thread_id,
            seq,
            task,
        } if thread_id == id => {
            assert!(seq > tasks_seq);
            Some(task)
        }
        _ => None,
    })
    .await;
    assert_eq!(started.status, None);
    assert!(started.background);

    // Open it while it runs: its conversation so far, then what it adds.
    client
        .watch_subagent(id, Some(started.task_id.clone()))
        .await
        .unwrap();
    let mut entries = Vec::new();
    let mut ended = None;
    let mut seen_running_activity = false;
    // The task's end and the subagent's entries reach the connection by
    // two listeners, so the end can come before its last entries (or
    // before the transcript answers the watch): read on until both the
    // end and the subagent's last reply have come.
    let last = WireEntry::Text { text: "2".into() };
    let done = |entries: &Vec<WireEntry>, ended: &Option<WireTask>| {
        ended.is_some() && entries.last() == Some(&last)
    };
    let wait = async {
        loop {
            match client.next_message().await.unwrap() {
                Incoming::Message(ServerMessage::SubagentTranscript {
                    entries: so_far, ..
                }) => {
                    entries = so_far;
                    if done(&entries, &ended) {
                        return;
                    }
                }
                Incoming::Message(ServerMessage::SubagentChanged { entry, .. }) => {
                    let index = entry.index as usize;
                    if index < entries.len() {
                        entries[index] = entry.entry;
                    } else {
                        assert_eq!(index, entries.len());
                        entries.push(entry.entry);
                    }
                    if done(&entries, &ended) {
                        return;
                    }
                }
                Incoming::Message(ServerMessage::TaskChanged { task, .. }) => {
                    seen_running_activity |= task.status.is_none() && task.activity.is_some();
                    if task.status.is_some() {
                        ended = Some(*task);
                        if done(&entries, &ended) {
                            return;
                        }
                    }
                }
                _ => {}
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), wait)
        .await
        .unwrap_or_else(|_| panic!("the subagent never ended, or its last reply never came"));
    let ended = ended.unwrap();
    assert_eq!(ended.status, Some(WireTaskStatus::Completed));
    assert_eq!(ended.tool_uses, 2);
    assert!(seen_running_activity);
    let calls: Vec<_> = entries
        .iter()
        .filter_map(|e| match e {
            WireEntry::Tool(call) => Some(call.tool_kind),
            _ => None,
        })
        .collect();
    assert_eq!(calls, [WireToolKind::Search, WireToolKind::Command]);
    assert_eq!(entries.last(), Some(&WireEntry::Text { text: "2".into() }));
}
