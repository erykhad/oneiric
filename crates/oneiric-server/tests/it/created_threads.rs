//! Threads an agent creates (ADR 0026), end to end: a real daemon
//! in-process, a client speaking the protocol, and a fake `claude` playing
//! the 2.1.352 recordings, whose `create-threads` calls oneiric's own tool
//! for two threads and goes on once it is answered.

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use oneiric_client::{Client, Incoming, Reply, Resume};
use oneiric_core::Event;
use oneiric_process::{Spawn, resolve_program};
use oneiric_protocol::transcript::{WireEntry, WireToolKind, WireTurn};
use oneiric_protocol::{
    ProjectId, ServerMessage, ThreadId, WireApprovalDecision, WireCommand, WireCreatedBy,
    WireRequestKind, WireThread, WireThreadStatus, WireWorktreeStatus,
};
use oneiric_server::test_support::{FakeClaude, PermissionMode, Recorded, TestDaemon};
use serde_json::Value;

const VERSION: &str = "2.1.352";
const MAIN: ThreadId = ThreadId::new(1);

/// `create-threads` asks for "Greeting" and "Farewell", then says "done";
/// `plain-turn` says "hello"; `interrupt` works until it is interrupted.
fn plays(scenario: &str) -> Recorded {
    Recorded::new(VERSION, scenario, 0)
}

async fn connect(daemon: &TestDaemon) -> (Client<()>, Vec<WireThread>) {
    let (mut client, _) = Client::connect(&daemon.url(), "test", Resume::FromStart)
        .await
        .unwrap();
    match client.next_message().await.unwrap() {
        Incoming::Message(ServerMessage::Snapshot { threads, .. }) => (client, threads),
        other => panic!("expected the snapshot, got {other:?}"),
    }
}

async fn send(client: &mut Client<()>, command: WireCommand) -> Reply {
    client.send_command(command, ()).await.unwrap();
    loop {
        if let Incoming::Reply((), reply) = client.next_message().await.unwrap() {
            return reply;
        }
    }
}

/// Start [`MAIN`] in no project with a first message.
async fn start(client: &mut Client<()>) {
    let create = WireCommand::CreateThread {
        setup: Default::default(),
        issue: None,
        model: Some("haiku".into()),
        title: "Main".into(),
        project_id: None,
    };
    assert_eq!(send(client, create).await, Reply::Created(MAIN));
    let message = WireCommand::SendMessage {
        attachments: Vec::new(),
        thread_id: MAIN,
        text: "create two threads".into(),
    };
    assert_eq!(send(client, message).await, Reply::Accepted);
}

/// Wait (up to 30 s) until the rows a client connecting now gets satisfy
/// `done`, and return them.
async fn until(daemon: &TestDaemon, done: impl Fn(&[WireThread]) -> bool) -> Vec<WireThread> {
    let mut rows = Vec::new();
    for _ in 0..600 {
        rows = connect(daemon).await.1;
        rows.sort_by_key(|row| row.thread_id.get());
        if done(&rows) {
            return rows;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("it never came to that: {rows:#?}");
}

fn idle(rows: &[WireThread], count: usize) -> bool {
    let quiet = |row: &WireThread| row.status == WireThreadStatus::Idle;
    rows.len() == count && rows.iter().all(quiet)
}

/// What the daemon answered `claude`'s calls for threads with: the words.
fn answers(claude: &FakeClaude) -> Vec<String> {
    let result = |line: &Value| {
        let result = &line["response"]["response"]["mcp_response"]["result"];
        result["content"][0]["text"].as_str().map(str::to_owned)
    };
    claude.written().iter().filter_map(result).collect()
}

/// The words of the messages the daemon sent its `claude`s.
fn messages(claude: &FakeClaude) -> Vec<String> {
    let lines = claude.written();
    let user = lines.iter().filter(|line| line["type"] == "user");
    user.filter_map(|line| line["message"]["content"].as_str().map(str::to_owned))
        .collect()
}

async fn turns(client: &mut Client<()>, id: ThreadId) -> Vec<WireTurn> {
    client.watch_transcript(Some(id)).await.unwrap();
    let wait = async {
        loop {
            if let Incoming::Message(ServerMessage::TranscriptPage {
                thread_id, turns, ..
            }) = client.next_message().await.unwrap()
                && thread_id == id
            {
                return turns;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), wait)
        .await
        .unwrap()
}

/// Claude asks for two threads and gets them without anybody being asked:
/// each at work on its task by itself, as its creator would, and nothing
/// of them comes back.
#[tokio::test]
async fn claude_creates_threads_that_work_on_their_own() {
    let claude = FakeClaude::playing([plays("create-threads"), plays("plain-turn")]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude.clone()).await;
    let (mut client, _) = connect(&daemon).await;
    start(&mut client).await;
    let rows = until(&daemon, |rows| idle(rows, 3)).await;

    assert_eq!(rows[0].created_by, None);
    let turn = turns(&mut client, MAIN).await.remove(0);
    let call = turn
        .entries
        .iter()
        .find_map(|entry| match entry {
            WireEntry::Tool(call) if call.tool_kind == WireToolKind::Threads => Some(call),
            _ => None,
        })
        .unwrap();
    assert_eq!(call.target, "Greeting, Farewell");
    for (row, title) in rows[1..].iter().zip(["Greeting", "Farewell"]) {
        assert_eq!(row.title, title);
        assert_eq!(row.model.as_deref(), Some("haiku"));
        assert_eq!(
            row.created_by,
            Some(WireCreatedBy {
                thread_id: MAIN,
                tool_call: Some(call.id.clone()),
            })
        );
    }
    let launches = claude.launches();
    assert_eq!(launches.len(), 3);
    assert!(launches.iter().all(|options| options.creates_threads));
    let mut sent = messages(&claude);
    sent.sort();
    assert_eq!(
        sent,
        [
            "Reply with only the word bye. Nothing else.",
            "Reply with only the word hello. Nothing else.",
            "create two threads"
        ]
    );

    let [answer] = &answers(&claude)[..] else {
        panic!("{:?}", answers(&claude))
    };
    assert!(answer.starts_with("Created 2 threads: \"Greeting\", \"Farewell\"."));
    // The creator had its one turn, whatever the others did since.
    let turns_of_main = daemon
        .events()
        .iter()
        .filter(
            |event| matches!(event, Event::TurnStarted { thread_id, .. } if thread_id.get() == 1),
        )
        .count();
    assert_eq!(turns_of_main, 1);
}

/// Thread 1 creates two, and each of those asks for two more: whichever
/// asks second would make it six at work, so the user is asked, and
/// `claude` waits. Allowed, they are created.
#[tokio::test]
async fn the_user_is_asked_when_they_are_many() {
    let claude = FakeClaude::playing([
        plays("create-threads"),
        plays("create-threads"),
        plays("create-threads"),
        plays("interrupt"),
    ]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude.clone()).await;
    let (mut client, _) = connect(&daemon).await;
    start(&mut client).await;
    let asks = |row: &WireThread| !row.approvals.is_empty();
    let rows = until(&daemon, |rows| rows.len() == 5 && rows.iter().any(asks)).await;
    let waiting = rows.iter().find(|row| asks(row)).unwrap();
    assert_eq!(waiting.status, WireThreadStatus::NeedsApproval);
    let WireRequestKind::Threads { threads } = &waiting.approvals[0].kind else {
        panic!("{:?}", waiting.approvals)
    };
    let titles: Vec<_> = threads.iter().map(|new| new.title.as_str()).collect();
    assert_eq!(titles, ["Greeting", "Farewell"]);
    assert_eq!(answers(&claude).len(), 2, "claude waits");

    let allow = WireCommand::ResolveApproval {
        thread_id: waiting.thread_id,
        request_id: waiting.approvals[0].request_id.clone(),
        decision: WireApprovalDecision::Allow,
    };
    assert_eq!(send(&mut client, allow).await, Reply::Accepted);
    let asker = waiting.thread_id;
    let rows = until(&daemon, |rows| {
        let done = |row: &WireThread| row.thread_id != asker || idle(std::slice::from_ref(row), 1);
        rows.len() == 7 && rows.iter().all(done)
    })
    .await;
    let by_asker = |row: &&WireThread| {
        let by = row.created_by.as_ref();
        by.is_some_and(|by| by.thread_id == asker)
    };
    assert_eq!(rows.iter().filter(by_asker).count(), 2);
    assert_eq!(answers(&claude).len(), 3);
}

/// In plan mode Claude shows its plan first; the threads come once it is
/// approved, in the mode it left plan mode in.
#[tokio::test]
async fn in_plan_mode_the_plan_comes_first() {
    let claude = FakeClaude::playing([plays("create-threads-plan-mode"), plays("plain-turn")]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude.clone()).await;
    let (mut client, _) = connect(&daemon).await;
    start(&mut client).await;
    let rows = until(&daemon, |rows| !rows[0].approvals.is_empty()).await;
    assert_eq!(rows.len(), 1);
    assert!(matches!(
        rows[0].approvals[0].kind,
        WireRequestKind::Plan { .. }
    ));
    let approve = WireCommand::ResolveApproval {
        thread_id: MAIN,
        request_id: rows[0].approvals[0].request_id.clone(),
        decision: WireApprovalDecision::ApprovePlan {
            mode: oneiric_protocol::WirePermissionMode::AcceptEdits,
        },
    };
    assert_eq!(send(&mut client, approve).await, Reply::Accepted);
    until(&daemon, |rows| idle(rows, 3)).await;
    let modes: Vec<_> = claude
        .launches()
        .iter()
        .map(|options| options.permission_mode)
        .collect();
    assert_eq!(modes[1..], [PermissionMode::AcceptEdits; 2]);
}

fn git(dir: &Path, args: &[&str]) -> String {
    let finished = Spawn::background(resolve_program("git").unwrap())
        .current_dir(dir)
        .args(args.iter().copied())
        .run()
        .unwrap();
    assert!(finished.success(), "git {args:?}: {finished:?}");
    String::from_utf8(finished.stdout)
        .unwrap()
        .trim()
        .to_owned()
}

fn worktree(row: &WireThread) -> Option<PathBuf> {
    match &row.worktree.as_ref()?.status {
        WireWorktreeStatus::Ready { path } => Some(PathBuf::from(path)),
        _ => None,
    }
}

/// Its creator works in a worktree and has gone to a branch of its own
/// there: a created thread's worktree starts at the commit it is at.
#[tokio::test]
async fn a_worktree_starts_from_the_commit_its_creator_is_at() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().join("app");
    std::fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["config", "user.email", "test@example.com"]);
    git(&root, &["config", "user.name", "Test"]);
    git(&root, &["commit", "-q", "--allow-empty", "-m", "first"]);

    let claude = FakeClaude::playing([plays("create-threads"), plays("plain-turn")]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude).await;
    let (mut client, _) = connect(&daemon).await;
    let project = WireCommand::CreateProject {
        root: root.to_str().unwrap().to_owned(),
        name: None,
    };
    assert_eq!(send(&mut client, project).await, Reply::Accepted);
    let create = WireCommand::CreateThreadInWorktree {
        title: "Main".into(),
        project_id: ProjectId::new(1),
        start: None,
        model: None,
        setup: Default::default(),
    };
    assert_eq!(send(&mut client, create).await, Reply::Created(MAIN));
    let rows = until(&daemon, |rows| worktree(&rows[0]).is_some()).await;
    let here = worktree(&rows[0]).unwrap();
    git(&here, &["switch", "-q", "-c", "feat/x"]);
    git(&here, &["commit", "-q", "--allow-empty", "-m", "second"]);

    let message = WireCommand::SendMessage {
        attachments: Vec::new(),
        thread_id: MAIN,
        text: "create two threads".into(),
    };
    assert_eq!(send(&mut client, message).await, Reply::Accepted);
    // Claude did not say where: as the user's last thread, in a worktree.
    let rows = until(&daemon, |rows| {
        idle(rows, 3) && rows.iter().all(|row| worktree(row).is_some())
    })
    .await;
    let commit = git(&here, &["rev-parse", "HEAD"]);
    for row in &rows[1..] {
        let path = worktree(row).unwrap();
        assert_eq!(git(&path, &["rev-parse", "HEAD"]), commit);
        assert_eq!(
            git(&path, &["rev-parse", "--abbrev-ref", "HEAD"]),
            format!("oneiric/thread-{}", row.thread_id.get())
        );
    }
}

/// A subagent's call creates a thread of the thread it works for.
#[tokio::test]
async fn a_subagent_creates_one_for_its_thread() {
    let claude = FakeClaude::playing([plays("create-threads-subagent"), plays("plain-turn")]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude).await;
    let (mut client, _) = connect(&daemon).await;
    start(&mut client).await;
    let rows = until(&daemon, |rows| idle(rows, 2)).await;
    assert_eq!(rows[1].title, "Greeting");
    assert_eq!(rows[1].created_by.as_ref().unwrap().thread_id, MAIN);
}
