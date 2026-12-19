//! A thread's own worktree end to end: a real daemon in-process, a client
//! speaking the protocol, the user's real `git` making the worktree of a
//! repository in a temporary folder (`oneiric_server::DaemonExecutor`),
//! and a fake `claude` playing the 2.1.352 recordings in it.

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use oneiric_client::{Client, Incoming, Reply, Resume};
use oneiric_process::{Spawn, resolve_program};
use oneiric_protocol::{
    ProjectId, ServerMessage, ThreadId, WireCommand, WireThread, WireThreadStatus,
    WireWorktreeStatus,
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

/// Send `command` and wait for its reply, skipping rows.
async fn send(client: &mut Client<()>, command: WireCommand) -> Reply {
    client.send_command(command, ()).await.unwrap();
    loop {
        if let Incoming::Reply((), reply) = client.next_message().await.unwrap() {
            return reply;
        }
    }
}

fn git(dir: &Path, args: &[&str]) {
    let finished = Spawn::background(resolve_program("git").unwrap())
        .current_dir(dir)
        .args(args.iter().copied())
        .run()
        .unwrap();
    assert!(finished.success(), "git {args:?}: {finished:?}");
}

/// A repository with one commit on `main` and an ignored `.env` that its
/// `.worktreeinclude` names, at `<folder>/app`.
fn repository(folder: &Path) -> PathBuf {
    let root = folder.join("app");
    std::fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["config", "user.email", "test@example.com"]);
    git(&root, &["config", "user.name", "Test"]);
    std::fs::write(root.join("README.md"), "hello").unwrap();
    std::fs::write(root.join(".gitignore"), ".env\n").unwrap();
    std::fs::write(root.join(".worktreeinclude"), ".env\n").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "first"]);
    std::fs::write(root.join(".env"), "KEY=1").unwrap();
    root
}

/// Make `root` project 1 and start thread `title` in a worktree of it.
async fn thread_in_worktree(client: &mut Client<()>, root: &Path) -> ThreadId {
    let project = WireCommand::CreateProject {
        root: root.to_str().unwrap().to_owned(),
        name: None,
    };
    assert_eq!(send(client, project).await, Reply::Accepted);
    let thread = WireCommand::CreateThreadInWorktree {
        title: "t".into(),
        project_id: ProjectId::new(1),
    };
    match send(client, thread).await {
        Reply::Created(id) => id,
        reply => panic!("expected the created thread, got {reply:?}"),
    }
}

/// Wait (up to 30 s) for thread `id`'s row to satisfy `done`, and return it.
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
                return thread;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(30), wait)
        .await
        .unwrap_or_else(|_| panic!("thread {id:?} never got there"))
}

fn ready_path(thread: &WireThread) -> Option<&str> {
    match &thread.worktree.as_ref()?.status {
        WireWorktreeStatus::Ready { path } => Some(path),
        _ => None,
    }
}

/// A message sent while the worktree is made waits, then runs there: the
/// worktree is on its own branch, outside the repository, with `.env`
/// copied in, and `claude` starts in it.
#[tokio::test]
async fn a_thread_in_a_worktree_runs_its_turns_there() {
    let folder = tempfile::tempdir().unwrap();
    let root = repository(folder.path());
    let claude = FakeClaude::playing([Recorded::new(VERSION, "plain-turn", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude.clone()).await;
    let mut client = connect(&daemon).await;
    let id = thread_in_worktree(&mut client, &root).await;
    let hello = WireCommand::SendMessage {
        thread_id: id,
        text: "Reply with exactly the word: hello".into(),
    };
    assert_eq!(send(&mut client, hello).await, Reply::Accepted);

    let row = until_row(&mut client, id, |row| ready_path(row).is_some()).await;
    let worktree = row.worktree.as_ref().unwrap();
    assert_eq!(worktree.branch, format!("oneiric/thread-{}", id.get()));
    let path = PathBuf::from(ready_path(&row).unwrap());
    assert!(
        !path.starts_with(&root),
        "{} is inside the repository",
        path.display()
    );
    assert_eq!(
        std::fs::read_to_string(path.join("README.md")).unwrap(),
        "hello"
    );
    assert_eq!(std::fs::read_to_string(path.join(".env")).unwrap(), "KEY=1");

    until_row(&mut client, id, |row| {
        row.status == WireThreadStatus::Idle && row.queue.is_empty()
    })
    .await;
    let launches = claude.launches();
    assert_eq!(launches.len(), 1);
    assert_eq!(launches[0].cwd.as_deref(), Some(path.as_path()));
}

/// A folder that is not a repository gets no worktree: the row says why,
/// and the thread takes no message.
#[tokio::test]
async fn a_worktree_of_a_folder_that_is_not_a_repository_fails_on_the_row() {
    let folder = tempfile::tempdir().unwrap();
    let daemon = TestDaemon::start().await;
    let mut client = connect(&daemon).await;
    let id = thread_in_worktree(&mut client, folder.path()).await;
    let row = until_row(&mut client, id, |row| {
        matches!(
            row.worktree.as_ref().map(|worktree| &worktree.status),
            Some(WireWorktreeStatus::Failed { .. })
        )
    })
    .await;
    let Some(WireWorktreeStatus::Failed { message }) = row.worktree.map(|worktree| worktree.status)
    else {
        unreachable!()
    };
    assert!(message.contains("not a git repository"), "{message}");
    let hello = WireCommand::SendMessage {
        thread_id: id,
        text: "hi".into(),
    };
    assert!(matches!(send(&mut client, hello).await, Reply::Rejected(_)));
}
