//! The Changes tab's other sources end to end (ADR 0018): a real daemon
//! in-process, a client speaking the protocol, the user's real `git` in a
//! temporary repository, and a fake `claude` running a turn: the turn's
//! snapshots, the mode menu's sources, the changes of a branch, a commit
//! and a turn, and the snapshots going with their deleted thread.

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use oneiric_client::{Client, Incoming, Reply, Resume};
use oneiric_process::{Spawn, resolve_program};
use oneiric_protocol::git::{
    WireChangeKind, WireChangeSources, WireChangesSource, WireSourceChanges,
};
use oneiric_protocol::{ProjectId, ServerMessage, ThreadId, WireCommand};
use oneiric_server::test_support::{FakeClaude, Recorded, TestDaemon};

async fn connect(daemon: &TestDaemon) -> Client<()> {
    let (mut client, _) = Client::connect(&daemon.url(), "test", Resume::FromStart)
        .await
        .unwrap();
    match client.next_message().await.unwrap() {
        Incoming::Message(ServerMessage::Snapshot { .. }) => client,
        other => panic!("expected the snapshot, got {other:?}"),
    }
}

async fn send(client: &mut Client<()>, command: WireCommand) -> Reply {
    client.send_command(command, ()).await.unwrap();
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

fn git(dir: &Path, args: &[&str]) -> String {
    let finished = Spawn::background(resolve_program("git").unwrap())
        .current_dir(dir)
        .args(args.iter().copied())
        .run()
        .unwrap();
    assert!(finished.success(), "git {args:?}: {finished:?}");
    String::from_utf8(finished.stdout).unwrap()
}

/// A repository at `<folder>/app` on `feature`, which left `main` with
/// one commit of its own.
fn repository(folder: &Path) -> PathBuf {
    let root = folder.join("app");
    std::fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["config", "user.email", "test@example.com"]);
    git(&root, &["config", "user.name", "Test"]);
    std::fs::write(root.join("README.md"), "hello\n").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "first"]);
    git(&root, &["switch", "-q", "-c", "feature"]);
    std::fs::write(root.join("feature.txt"), "feature\n").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "Add the feature"]);
    root
}

async fn thread_in(client: &mut Client<()>, root: &Path) -> ThreadId {
    let project = WireCommand::CreateProject {
        root: root.to_str().unwrap().to_owned(),
        name: None,
    };
    assert_eq!(send(client, project).await, Reply::Accepted);
    let thread = WireCommand::CreateThread {
        setup: Default::default(),
        issue: None,
        model: None,
        title: "t".into(),
        project_id: Some(ProjectId::new(1)),
    };
    match send(client, thread).await {
        Reply::Created(id) => id,
        reply => panic!("expected the created thread, got {reply:?}"),
    }
}

async fn sources(client: &mut Client<()>, thread: ThreadId) -> WireChangeSources {
    client.read_change_sources(thread).await.unwrap();
    let wait = async {
        loop {
            if let Incoming::Message(ServerMessage::ChangeSources { thread_id, sources }) =
                client.next_message().await.unwrap()
                && thread_id == thread
            {
                return sources;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(30), wait)
        .await
        .expect("no sources")
}

async fn changes(
    client: &mut Client<()>,
    thread: ThreadId,
    source: WireChangesSource,
) -> WireSourceChanges {
    client
        .read_changes(7, thread, source.clone())
        .await
        .unwrap();
    let wait = async {
        loop {
            if let Incoming::Message(ServerMessage::Changes {
                request_id: 7,
                thread_id,
                source: answered,
                changes,
            }) = client.next_message().await.unwrap()
                && thread_id == thread
                && answered == source
            {
                return changes;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(30), wait)
        .await
        .expect("no changes")
}

fn files(changes: &WireSourceChanges) -> Vec<(String, WireChangeKind)> {
    match changes {
        WireSourceChanges::Files { files, .. } => files
            .iter()
            .map(|file| (file.path.clone(), file.kind))
            .collect(),
        WireSourceChanges::Unavailable { message } => panic!("unavailable: {message}"),
    }
}

/// A turn is snapshotted at both ends; the menu offers the branches, the
/// branch's commit and the turn; each source reads its own files; and
/// deleting the thread deletes its snapshots.
#[tokio::test]
async fn each_source_reads_its_own_changes() {
    let folder = tempfile::tempdir().unwrap();
    let root = repository(folder.path());
    let claude = FakeClaude::playing([Recorded::new("2.1.352", "plain-turn", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude).await;
    let mut client = connect(&daemon).await;
    let thread = thread_in(&mut client, &root).await;
    std::fs::write(root.join("wip.txt"), "wip\n").unwrap();

    let sent = WireCommand::SendMessage {
        attachments: Vec::new(),
        thread_id: thread,
        text: "hi".into(),
    };
    assert_eq!(send(&mut client, sent).await, Reply::Accepted);
    // The turn ends, and its end snapshot follows.
    let mut offered = WireChangeSources::default();
    for _ in 0..100 {
        offered = sources(&mut client, thread).await;
        if offered.turns == [1] {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert_eq!(offered.turns, [1], "the turn's snapshots");
    assert_eq!(offered.branches, ["main"], "not the branch checked out");
    let [commit] = &offered.commits[..] else {
        panic!("{:?}", offered.commits);
    };
    assert_eq!(commit.subject, "Add the feature");

    assert_eq!(
        files(&changes(&mut client, thread, WireChangesSource::Turn { turn: 1 }).await),
        [],
        "the fake turn changed nothing; the file written before it is not its"
    );
    assert_eq!(
        files(
            &changes(
                &mut client,
                thread,
                WireChangesSource::Base {
                    branch: "main".into()
                }
            )
            .await
        ),
        [
            ("feature.txt".into(), WireChangeKind::Added),
            ("wip.txt".into(), WireChangeKind::Added),
        ]
    );
    assert_eq!(
        files(
            &changes(
                &mut client,
                thread,
                WireChangesSource::Commit {
                    sha: commit.sha.clone()
                }
            )
            .await
        ),
        [("feature.txt".into(), WireChangeKind::Added)]
    );
    assert!(matches!(
        changes(&mut client, thread, WireChangesSource::Turn { turn: 7 }).await,
        WireSourceChanges::Unavailable { .. }
    ));

    let refs = |root: &Path| git(root, &["for-each-ref", "refs/oneiric/"]);
    assert_eq!(refs(&root).lines().count(), 2, "start and end");
    let delete = WireCommand::DeleteThread { thread_id: thread };
    assert_eq!(send(&mut client, delete).await, Reply::Accepted);
    for _ in 0..100 {
        if refs(&root).is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(refs(&root), "", "gone with the thread");
}
