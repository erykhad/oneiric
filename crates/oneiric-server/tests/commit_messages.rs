//! Drafting a commit message end to end (ADR 0016): a real daemon
//! in-process, a client speaking the protocol, the user's real `git`
//! reading a repository in a temporary folder, and a fake `claude`
//! printing what a draft's `claude` prints (never a real model call).

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use oneiric_client::{Client, Incoming, Reply, Resume};
use oneiric_process::{Spawn, resolve_program};
use oneiric_protocol::{ProjectId, ServerMessage, ThreadId, WireCommand, WireWorktreeStatus};
use oneiric_server::test_support::{
    FakeClaude, NOT_LOGGED_IN_OUTPUT, Recorded, TestDaemon, draft_output,
};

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

async fn draft(client: &mut Client<()>, thread: ThreadId) -> Reply {
    client.draft_commit_message(thread, ()).await.unwrap();
    reply(client).await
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
    std::fs::write(root.join("README.md"), "hello\n").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "first"]);
    root
}

/// Make `root` project 1.
async fn project(client: &mut Client<()>, root: &Path) {
    let project = WireCommand::CreateProject {
        root: root.to_str().unwrap().to_owned(),
        name: None,
    };
    assert_eq!(send(client, project).await, Reply::Accepted);
}

async fn created(client: &mut Client<()>, command: WireCommand) -> ThreadId {
    match send(client, command).await {
        Reply::Created(id) => id,
        reply => panic!("expected the created thread, got {reply:?}"),
    }
}

fn same_folder(a: &Path, b: &Path) -> bool {
    std::fs::canonicalize(a).unwrap() == std::fs::canonicalize(b).unwrap()
}

fn claude() -> FakeClaude {
    FakeClaude::playing([Recorded::new(VERSION, "plain-turn", 0)])
}

/// A thread in a project gets a message for what changed in the project's
/// folder: staged, unstaged and new files reach the fake `claude`, which
/// runs there, and its reply comes back split into subject and body.
#[tokio::test]
async fn a_threads_changes_are_drafted_into_a_commit_message() {
    let folder = tempfile::tempdir().unwrap();
    let root = repository(folder.path());
    std::fs::write(root.join("README.md"), "hello\nworld\n").unwrap();
    std::fs::write(root.join("notes.md"), "new\n").unwrap();
    let claude = claude().drafting(draft_output(
        "Greet the world in the README\n\nSo readers know whom it greets.",
    ));
    let daemon = TestDaemon::start_on_disk_with_claude(claude.clone()).await;
    let mut client = connect(&daemon).await;
    project(&mut client, &root).await;
    let thread = WireCommand::CreateThread {
        setup: Default::default(),
        issue: None,
        model: None,
        title: "t".into(),
        project_id: Some(ProjectId::new(1)),
    };
    let id = created(&mut client, thread).await;

    assert_eq!(
        draft(&mut client, id).await,
        Reply::CommitMessageDraft {
            subject: "Greet the world in the README".into(),
            body: "So readers know whom it greets.".into(),
        }
    );
    let drafts = claude.drafts();
    assert_eq!(drafts.len(), 1);
    assert!(same_folder(&drafts[0].cwd, &root));
    let prompt = &drafts[0].prompt;
    assert!(prompt.contains("README.md"), "{prompt}");
    assert!(prompt.contains("+world"), "{prompt}");
    assert!(prompt.contains("New files:\nnotes.md"), "{prompt}");
    assert!(
        daemon.events().len() == 2,
        "drafting commits nothing: {:?}",
        daemon.events()
    );
}

/// Once a thread's worktree is ready, what changed there is described,
/// not the project's checkout.
#[tokio::test]
async fn a_thread_in_a_worktree_drafts_from_its_worktree() {
    let folder = tempfile::tempdir().unwrap();
    let root = repository(folder.path());
    std::fs::write(root.join("checkout-only.txt"), "not the thread's\n").unwrap();
    let claude = claude().drafting(draft_output("Add a thread file"));
    let daemon = TestDaemon::start_on_disk_with_claude(claude.clone()).await;
    let mut client = connect(&daemon).await;
    project(&mut client, &root).await;
    let thread = WireCommand::CreateThreadInWorktree {
        setup: Default::default(),
        model: None,
        title: "t".into(),
        project_id: ProjectId::new(1),
        start: None,
    };
    let id = created(&mut client, thread).await;
    let path = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Incoming::Message(ServerMessage::ThreadUpserted { thread, .. }) =
                client.next_message().await.unwrap()
                && thread.thread_id == id
                && let Some(WireWorktreeStatus::Ready { path }) =
                    thread.worktree.map(|worktree| worktree.status)
            {
                return PathBuf::from(path);
            }
        }
    })
    .await
    .expect("the worktree was never ready");
    std::fs::write(path.join("thread.txt"), "the thread's\n").unwrap();

    assert_eq!(
        draft(&mut client, id).await,
        Reply::CommitMessageDraft {
            subject: "Add a thread file".into(),
            body: String::new(),
        }
    );
    let drafts = claude.drafts();
    assert!(same_folder(&drafts[0].cwd, &path));
    assert!(drafts[0].prompt.contains("thread.txt"), "{drafts:?}");
    assert!(!drafts[0].prompt.contains("checkout-only"), "{drafts:?}");
}

/// No draft without something to describe, or where git or `claude`
/// cannot make one; each says why.
#[tokio::test]
async fn a_draft_that_cannot_be_made_says_why() {
    let folder = tempfile::tempdir().unwrap();
    let root = repository(folder.path());
    let claude = claude().drafting(NOT_LOGGED_IN_OUTPUT);
    let daemon = TestDaemon::start_on_disk_with_claude(claude.clone()).await;
    let mut client = connect(&daemon).await;
    project(&mut client, &root).await;
    let in_project = created(
        &mut client,
        WireCommand::CreateThread {
            setup: Default::default(),
            issue: None,
            model: None,
            title: "t".into(),
            project_id: Some(ProjectId::new(1)),
        },
    )
    .await;
    let projectless = created(
        &mut client,
        WireCommand::CreateThread {
            setup: Default::default(),
            issue: None,
            model: None,
            title: "u".into(),
            project_id: None,
        },
    )
    .await;

    assert_eq!(
        draft(&mut client, in_project).await,
        Reply::Rejected("There is nothing to commit.".into())
    );
    assert!(
        matches!(draft(&mut client, projectless).await, Reply::Rejected(reason) if reason.contains("no project"))
    );
    assert_eq!(
        draft(&mut client, ThreadId::new(99)).await,
        Reply::Rejected("There is no such thread.".into())
    );
    assert!(claude.drafts().is_empty(), "claude is not asked for those");

    std::fs::write(root.join("README.md"), "changed\n").unwrap();
    let signed_out = draft(&mut client, in_project).await;
    assert!(
        matches!(&signed_out, Reply::Failed(reason) if reason.contains("not signed in") && reason.contains("/login")),
        "{signed_out:?}"
    );
}

/// A daemon with no `claude` says so.
#[tokio::test]
async fn without_claude_there_is_no_draft() {
    let folder = tempfile::tempdir().unwrap();
    let root = repository(folder.path());
    std::fs::write(root.join("README.md"), "changed\n").unwrap();
    let daemon = TestDaemon::start().await;
    let mut client = connect(&daemon).await;
    project(&mut client, &root).await;
    let id = created(
        &mut client,
        WireCommand::CreateThread {
            setup: Default::default(),
            issue: None,
            model: None,
            title: "t".into(),
            project_id: Some(ProjectId::new(1)),
        },
    )
    .await;
    let drafted = draft(&mut client, id).await;
    assert!(
        matches!(&drafted, Reply::Failed(reason) if reason.contains("not installed")),
        "{drafted:?}"
    );
}
