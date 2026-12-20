//! Reading a changed file's diff end to end (ADR 0018): a real daemon
//! in-process, a client speaking the protocol, and the user's real `git`
//! reading a repository in a temporary folder.

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use oneiric_client::{Client, Incoming, Reply, Resume};
use oneiric_process::{Spawn, resolve_program};
use oneiric_protocol::git::{WireChangeKind, WireDiffContent, WireFileDiff, WireLineKind};
use oneiric_protocol::{ProjectId, ServerMessage, ThreadId, WireCommand};
use oneiric_server::test_support::TestDaemon;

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

/// Wait (up to 30 s) for the reply to what was sent last, skipping rows.
async fn reply(client: &mut Client<()>) -> Reply {
    let wait = async {
        loop {
            if let Incoming::Reply((), reply) = client.next_message().await.unwrap() {
                return reply;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(30), wait)
        .await
        .expect("no reply")
}

async fn send(client: &mut Client<()>, command: WireCommand) -> Reply {
    client.send_command(command, ()).await.unwrap();
    reply(client).await
}

async fn read(client: &mut Client<()>, thread: ThreadId, path: &str) -> Reply {
    client
        .read_file_diff(thread, path.to_owned(), None, ())
        .await
        .unwrap();
    reply(client).await
}

fn diff_of(reply: Reply) -> WireFileDiff {
    match reply {
        Reply::FileDiff(diff) => *diff,
        other => panic!("expected a diff, got {other:?}"),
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

/// A repository with one commit on `main`, at `<folder>/app`.
fn repository(folder: &Path) -> PathBuf {
    let root = folder.join("app");
    std::fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["config", "user.email", "test@example.com"]);
    git(&root, &["config", "user.name", "Test"]);
    git(&root, &["config", "core.autocrlf", "false"]);
    std::fs::write(root.join("README.md"), "hello\nthere\n").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "first"]);
    root
}

/// A thread in the project at `root`, with the client that made it.
async fn thread_in(daemon: &TestDaemon, root: &Path) -> (Client<()>, ThreadId) {
    let mut client = connect(daemon).await;
    let project = WireCommand::CreateProject {
        root: root.to_str().unwrap().to_owned(),
        name: None,
    };
    assert_eq!(send(&mut client, project).await, Reply::Accepted);
    let thread = WireCommand::CreateThread {
        title: "t".into(),
        project_id: Some(ProjectId::new(1)),
    };
    match send(&mut client, thread).await {
        Reply::Created(id) => (client, id),
        reply => panic!("expected the created thread, got {reply:?}"),
    }
}

/// A modified file comes back as hunks of numbered lines, an untracked
/// one as every line added; nothing is committed for either.
#[tokio::test]
async fn a_threads_changed_files_come_back_as_numbered_lines() {
    let folder = tempfile::tempdir().unwrap();
    let root = repository(folder.path());
    std::fs::write(root.join("README.md"), "hello\nworld\n").unwrap();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src").join("new.rs"), "fn main() {}\n").unwrap();
    let daemon = TestDaemon::start_on_disk().await;
    let (mut client, id) = thread_in(&daemon, &root).await;

    let diff = diff_of(read(&mut client, id, "README.md").await);
    assert_eq!(diff.path, "README.md");
    assert_eq!(diff.kind, WireChangeKind::Modified);
    let WireDiffContent::Text { hunks, truncated } = &diff.content else {
        panic!("{diff:?}");
    };
    assert!(!truncated);
    let lines: Vec<_> = hunks[0]
        .lines
        .iter()
        .map(|line| (line.kind, line.old, line.new, line.text.as_str()))
        .collect();
    assert_eq!(
        lines,
        [
            (WireLineKind::Context, Some(1), Some(1), "hello"),
            (WireLineKind::Removed, Some(2), None, "there"),
            (WireLineKind::Added, None, Some(2), "world"),
        ]
    );

    let new = diff_of(read(&mut client, id, "src/new.rs").await);
    assert_eq!(new.kind, WireChangeKind::Untracked);
    let WireDiffContent::Text { hunks, .. } = &new.content else {
        panic!("{new:?}");
    };
    assert_eq!(hunks[0].lines[0].text, "fn main() {}");
    assert_eq!(hunks[0].lines[0].new, Some(1));
    assert_eq!(daemon.events().len(), 2, "reading commits nothing");
}

/// No diff for a thread that does not exist, one in no project or a path
/// outside the repository; each says why.
#[tokio::test]
async fn a_diff_that_cannot_be_read_says_why() {
    let folder = tempfile::tempdir().unwrap();
    let root = repository(folder.path());
    let daemon = TestDaemon::start_on_disk().await;
    let (mut client, id) = thread_in(&daemon, &root).await;

    assert!(matches!(
        read(&mut client, id, "../outside.txt").await,
        Reply::Rejected(reason) if reason.contains("not a path inside")
    ));
    assert!(matches!(
        read(&mut client, ThreadId::new(99), "README.md").await,
        Reply::Rejected(reason) if reason.contains("no such thread")
    ));
    let projectless = WireCommand::CreateThread {
        title: "home".into(),
        project_id: None,
    };
    let Reply::Created(home) = send(&mut client, projectless).await else {
        panic!("no thread");
    };
    assert!(matches!(
        read(&mut client, home, "README.md").await,
        Reply::Rejected(reason) if reason.contains("no project")
    ));
}
