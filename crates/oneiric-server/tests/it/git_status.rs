//! A thread's git status end to end: a real daemon in-process, a client
//! speaking the protocol, the user's real `git` reading a repository in a
//! temporary folder, and a fake `claude` playing the 2.1.352 recordings.

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use oneiric_client::{Client, Incoming, Reply, Resume};
use oneiric_process::{Spawn, resolve_program};
use oneiric_protocol::git::{WireChangeKind, WireGitStatus, WireRepoStatus};
use oneiric_protocol::{ProjectId, ServerMessage, ThreadId, WireCommand};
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

fn git(dir: &Path, args: &[&str]) {
    let finished = Spawn::background(resolve_program("git").unwrap())
        .current_dir(dir)
        .args(args.iter().copied())
        .run()
        .unwrap();
    assert!(finished.success(), "git {args:?}: {finished:?}");
}

/// A repository with one commit on `main` (`README.md`, and a `.gitignore`
/// that ignores `.env`), at `<folder>/app`.
fn repository(folder: &Path) -> PathBuf {
    let root = folder.join("app");
    std::fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["config", "user.email", "test@example.com"]);
    git(&root, &["config", "user.name", "Test"]);
    git(&root, &["config", "core.autocrlf", "false"]);
    std::fs::write(root.join("README.md"), "hello\n").unwrap();
    std::fs::write(root.join(".gitignore"), ".env\n").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "first"]);
    std::fs::write(root.join(".env"), "KEY=1").unwrap();
    root
}

/// Make `root` project 1 and start a thread in it, in a worktree of its
/// own or not.
async fn thread_in(client: &mut Client<()>, root: &Path, worktree: bool) -> ThreadId {
    let project = WireCommand::CreateProject {
        root: root.to_str().unwrap().to_owned(),
        name: None,
    };
    assert_eq!(send(client, project).await, Reply::Accepted);
    let thread = if worktree {
        WireCommand::CreateThreadInWorktree {
            setup: Default::default(),
            model: None,
            title: "t".into(),
            project_id: ProjectId::new(1),
            start: None,
        }
    } else {
        WireCommand::CreateThread {
            setup: Default::default(),
            issue: None,
            model: None,
            title: "t".into(),
            project_id: Some(ProjectId::new(1)),
        }
    };
    match send(client, thread).await {
        Reply::Created(id) => id,
        reply => panic!("expected the created thread, got {reply:?}"),
    }
}

/// Wait (up to 30 s) for a git status of thread `id` that satisfies
/// `done`, and return it.
async fn until_status(
    client: &mut Client<()>,
    id: ThreadId,
    done: impl Fn(&WireGitStatus) -> bool,
) -> WireGitStatus {
    let wait = async {
        loop {
            if let Incoming::Message(ServerMessage::GitStatus { thread_id, status }) =
                client.next_message().await.unwrap()
                && thread_id == id
                && done(&status)
            {
                return status;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(30), wait)
        .await
        .unwrap_or_else(|_| panic!("thread {id:?}'s git status never got there"))
}

fn repo_of(status: &WireGitStatus) -> Option<&WireRepoStatus> {
    match status {
        WireGitStatus::Repository(repo) => Some(repo),
        _ => None,
    }
}

fn has_file(status: &WireGitStatus, path: &str) -> bool {
    repo_of(status).is_some_and(|repo| repo.files.iter().any(|file| file.path == path))
}

/// Following a thread sends its folder's status; it is read again once a
/// turn ends, and when the client asks.
#[tokio::test]
async fn a_followed_threads_status_comes_on_follow_after_a_turn_and_when_asked() {
    let folder = tempfile::tempdir().unwrap();
    let root = repository(folder.path());
    std::fs::write(root.join("README.md"), "hello\nworld\n").unwrap();
    let claude = FakeClaude::playing([Recorded::new(VERSION, "plain-turn", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude).await;
    let mut client = connect(&daemon).await;
    let id = thread_in(&mut client, &root, false).await;

    client.watch_transcript(Some(id)).await.unwrap();
    let status = until_status(&mut client, id, |_| true).await;
    let repo = repo_of(&status).unwrap();
    assert_eq!(repo.branch.as_deref(), Some("main"));
    assert_eq!(repo.upstream, None);
    assert_eq!(repo.files.len(), 1, "{:?}", repo.files);
    let readme = &repo.files[0];
    assert_eq!(readme.path, "README.md");
    assert_eq!(readme.kind, WireChangeKind::Modified);
    assert_eq!((readme.added, readme.removed), (Some(1), Some(0)));

    // What the agent (or anyone) changes shows once the turn has ended.
    std::fs::write(root.join("notes.md"), "a\nb\n").unwrap();
    let hello = WireCommand::SendMessage {
        attachments: Vec::new(),
        thread_id: id,
        text: "Reply with exactly the word: hello".into(),
    };
    assert_eq!(send(&mut client, hello).await, Reply::Accepted);
    let status = until_status(&mut client, id, |status| has_file(status, "notes.md")).await;
    let notes = repo_of(&status)
        .unwrap()
        .files
        .iter()
        .find(|file| file.path == "notes.md")
        .unwrap()
        .clone();
    assert_eq!(notes.kind, WireChangeKind::Untracked);
    assert_eq!(notes.added, Some(2));

    std::fs::remove_file(root.join("notes.md")).unwrap();
    client.refresh_git_status().await.unwrap();
    until_status(&mut client, id, |status| {
        repo_of(status).is_some_and(|repo| repo.files.len() == 1)
    })
    .await;
}

/// A thread in its own worktree shows the worktree's status, on its own
/// branch, once the worktree is ready.
#[tokio::test]
async fn a_thread_in_a_worktree_shows_the_worktrees_status() {
    let folder = tempfile::tempdir().unwrap();
    let root = repository(folder.path());
    std::fs::write(root.join("README.md"), "changed in the checkout\n").unwrap();
    let daemon = TestDaemon::start_on_disk().await;
    let mut client = connect(&daemon).await;
    let id = thread_in(&mut client, &root, true).await;
    client.watch_transcript(Some(id)).await.unwrap();
    let branch = format!("oneiric/thread-{}", id.get());
    let status = until_status(&mut client, id, |status| {
        repo_of(status).is_some_and(|repo| repo.branch.as_deref() == Some(branch.as_str()))
    })
    .await;
    assert_eq!(
        repo_of(&status).unwrap().files,
        [],
        "the checkout's change is not the worktree's"
    );
}

/// A thread in no project has no status to show; a project folder in no
/// repository says so.
#[tokio::test]
async fn a_thread_with_no_repository_says_why() {
    let daemon = TestDaemon::start().await;
    let mut client = connect(&daemon).await;
    let projectless = WireCommand::CreateThread {
        setup: Default::default(),
        issue: None,
        model: None,
        title: "t".into(),
        project_id: None,
    };
    let Reply::Created(id) = send(&mut client, projectless).await else {
        panic!("expected the created thread");
    };
    client.watch_transcript(Some(id)).await.unwrap();
    assert_eq!(
        until_status(&mut client, id, |_| true).await,
        WireGitStatus::NoProject
    );

    let plain = tempfile::tempdir().unwrap();
    let id = thread_in(&mut client, plain.path(), false).await;
    client.watch_transcript(Some(id)).await.unwrap();
    assert_eq!(
        until_status(&mut client, id, |_| true).await,
        WireGitStatus::NotARepository
    );
}
