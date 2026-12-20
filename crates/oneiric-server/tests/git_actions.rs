//! The git button end to end (ADR 0017): a real daemon in-process, a
//! client speaking the protocol, the user's real `git` committing,
//! pushing, pulling and merging locally (ADR 0018) in repositories in a
//! temporary folder, and a fake `claude` drafting the messages (never a
//! real model call).

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use oneiric_client::{Client, Incoming, Reply, Resume};
use oneiric_process::{Spawn, resolve_program};
use oneiric_protocol::git::{
    WireGitAction, WireGitRun, WireGitRunState, WireGitStep, WireMergeStrategy,
};
use oneiric_protocol::{
    ProjectId, ServerMessage, ThreadId, WireCommand, WireThread, WireWorktreeStatus,
};
use oneiric_server::test_support::{FakeClaude, Recorded, TestDaemon, draft_output};

const VERSION: &str = "2.1.352";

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

/// Wait (up to 120 s: a merge runs some twenty git commands, which take
/// most of a second each where a virus scanner looks at every one) for
/// thread `id`'s git action to end, and return it.
async fn ended(client: &mut Client<()>, id: ThreadId) -> WireGitRun {
    let wait = async {
        loop {
            if let Incoming::Message(ServerMessage::ThreadUpserted { thread, .. }) =
                client.next_message().await.unwrap()
                && thread.thread_id == id
                && let Some(run) = ended_run(&thread)
            {
                return run;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(120), wait)
        .await
        .expect("the git action never ended")
}

fn ended_run(thread: &WireThread) -> Option<WireGitRun> {
    let run = thread.git.as_deref()?;
    (run.outcome != WireGitRunState::Running).then(|| run.clone())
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

/// A repository at `<folder>/app` with one commit on `main`, pushed to a
/// bare `<folder>/origin.git` it tracks.
fn repository_with_origin(folder: &Path) -> PathBuf {
    let root = folder.join("app");
    std::fs::create_dir_all(&root).unwrap();
    git(
        folder,
        &["init", "-q", "--bare", "-b", "main", "origin.git"],
    );
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["config", "user.email", "test@example.com"]);
    git(&root, &["config", "user.name", "Test"]);
    std::fs::write(root.join("README.md"), "hello\n").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "first"]);
    let origin = folder.join("origin.git");
    git(
        &root,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git(&root, &["push", "-q", "-u", "origin", "main"]);
    root
}

/// Project 1 at `root`, and a thread in it.
async fn thread_in(client: &mut Client<()>, root: &Path) -> ThreadId {
    let project = WireCommand::CreateProject {
        root: root.to_str().unwrap().to_owned(),
        name: None,
    };
    assert_eq!(send(client, project).await, Reply::Accepted);
    let thread = WireCommand::CreateThread {
        title: "t".into(),
        project_id: Some(ProjectId::new(1)),
    };
    match send(client, thread).await {
        Reply::Created(id) => id,
        reply => panic!("expected the created thread, got {reply:?}"),
    }
}

fn claude(message: &str) -> FakeClaude {
    FakeClaude::playing([Recorded::new(VERSION, "plain-turn", 0)]).drafting(draft_output(message))
}

fn run_git(thread: ThreadId, action: WireGitAction, new_branch: bool) -> WireCommand {
    WireCommand::RunGitAction {
        thread_id: thread,
        action,
        message: None,
        new_branch,
    }
}

/// One click commits every change with a drafted message and pushes it;
/// the row says what was done.
#[tokio::test]
async fn commit_and_push_drafts_the_message_commits_everything_and_pushes() {
    let folder = tempfile::tempdir().unwrap();
    let root = repository_with_origin(folder.path());
    std::fs::write(root.join("README.md"), "hello\nworld\n").unwrap();
    std::fs::write(root.join("notes.md"), "new\n").unwrap();
    let daemon = TestDaemon::start_on_disk_with_claude(claude(
        "Greet the world\n\nSo readers know whom it greets.",
    ))
    .await;
    let mut client = connect(&daemon).await;
    let thread = thread_in(&mut client, &root).await;

    let reply = send(
        &mut client,
        run_git(thread, WireGitAction::CommitAndPush, false),
    )
    .await;
    assert_eq!(reply, Reply::Accepted);
    let run = ended(&mut client, thread).await;
    assert_eq!(run.outcome, WireGitRunState::Succeeded, "{run:?}");
    assert!(matches!(
        &run.steps[..],
        [
            WireGitStep::Committed { subject, .. },
            WireGitStep::Pushed { remote, branch },
        ] if subject == "Greet the world" && remote == "origin" && branch == "main"
    ));
    assert!(
        git(&root, &["status", "--porcelain"]).is_empty(),
        "everything committed"
    );
    let origin = folder.path().join("origin.git");
    assert_eq!(
        git(&origin, &["log", "-1", "--format=%s%n%b", "main"]).trim(),
        "Greet the world\nSo readers know whom it greets."
    );
}

/// From the default branch, the changes can go to a branch of the
/// thread's own, which is pushed as a new branch; `main` stays put.
#[tokio::test]
async fn a_commit_can_move_the_changes_to_the_threads_own_branch() {
    let folder = tempfile::tempdir().unwrap();
    let root = repository_with_origin(folder.path());
    std::fs::write(root.join("README.md"), "changed\n").unwrap();
    let daemon = TestDaemon::start_on_disk_with_claude(claude("Change the readme")).await;
    let mut client = connect(&daemon).await;
    let thread = thread_in(&mut client, &root).await;

    let reply = send(
        &mut client,
        run_git(thread, WireGitAction::CommitAndPush, true),
    )
    .await;
    assert_eq!(reply, Reply::Accepted);
    let run = ended(&mut client, thread).await;
    assert_eq!(run.outcome, WireGitRunState::Succeeded, "{run:?}");
    let branch = format!("oneiric/thread-{}", thread.get());
    assert_eq!(git(&root, &["branch", "--show-current"]).trim(), branch);
    assert_eq!(
        git(&root, &["log", "-1", "--format=%s", "main"]).trim(),
        "first"
    );
    let origin = folder.path().join("origin.git");
    assert_eq!(
        git(&origin, &["log", "-1", "--format=%s", &branch]).trim(),
        "Change the readme"
    );
}

/// What git refuses ends the action failed, in git's words, and the next
/// action may run.
#[tokio::test]
async fn a_refused_push_ends_failed_with_what_git_said() {
    let folder = tempfile::tempdir().unwrap();
    let root = repository_with_origin(folder.path());
    git(&root, &["remote", "remove", "origin"]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude("x")).await;
    let mut client = connect(&daemon).await;
    let thread = thread_in(&mut client, &root).await;

    send(&mut client, run_git(thread, WireGitAction::Push, false)).await;
    let run = ended(&mut client, thread).await;
    assert_eq!(
        run.outcome,
        WireGitRunState::Failed {
            message: "This repository has no remote to push to.".into()
        }
    );
    // Nothing to commit is refused by git too, not by the daemon.
    send(&mut client, run_git(thread, WireGitAction::Commit, false)).await;
    let run = ended(&mut client, thread).await;
    assert!(
        matches!(&run.outcome, WireGitRunState::Failed { message } if message.contains("nothing to commit")),
        "{run:?}"
    );
}

#[tokio::test]
async fn a_thread_in_no_project_has_nothing_to_run_git_in() {
    let daemon = TestDaemon::start().await;
    let mut client = connect(&daemon).await;
    let thread = match send(
        &mut client,
        WireCommand::CreateThread {
            title: "t".into(),
            project_id: None,
        },
    )
    .await
    {
        Reply::Created(id) => id,
        reply => panic!("{reply:?}"),
    };
    assert!(matches!(
        send(&mut client, run_git(thread, WireGitAction::Commit, false)).await,
        Reply::Rejected(reason) if reason.contains("no project")
    ));
}

// Merging locally (ADR 0018).

/// Project 1 at `root`, and a thread in a worktree of its own, once ready:
/// the thread and its worktree's folder.
async fn thread_in_worktree(client: &mut Client<()>, root: &Path) -> (ThreadId, PathBuf) {
    let project = WireCommand::CreateProject {
        root: root.to_str().unwrap().to_owned(),
        name: None,
    };
    assert_eq!(send(client, project).await, Reply::Accepted);
    let thread = WireCommand::CreateThreadInWorktree {
        title: "t".into(),
        project_id: ProjectId::new(1),
    };
    let Reply::Created(id) = send(client, thread).await else {
        panic!("no thread");
    };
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
    (id, path)
}

fn merge(thread: ThreadId, strategy: WireMergeStrategy, message: Option<&str>) -> WireCommand {
    WireCommand::RunGitAction {
        thread_id: thread,
        action: WireGitAction::Merge {
            strategy,
            push: true,
            remove_worktree: true,
        },
        message: message.map(str::to_owned),
        new_branch: false,
    }
}

/// Board 4's default: the thread's commits are squashed into one on main,
/// with a message drafted from them; main moves in the project's folder
/// and is pushed; the worktree goes, its branch stays, and the thread
/// takes no more messages.
#[tokio::test]
async fn a_squash_merge_lands_on_main_pushes_it_and_removes_the_worktree() {
    let folder = tempfile::tempdir().unwrap();
    let root = repository_with_origin(folder.path());
    let claude = claude("Add the thread's notes\n\nTwo files.");
    let daemon = TestDaemon::start_on_disk_with_claude(claude.clone()).await;
    let mut client = connect(&daemon).await;
    let (thread, worktree) = thread_in_worktree(&mut client, &root).await;
    for name in ["a.md", "b.md"] {
        std::fs::write(worktree.join(name), "note\n").unwrap();
        git(&worktree, &["add", "."]);
        git(&worktree, &["commit", "-q", "-m", &format!("Add {name}")]);
    }

    let reply = send(&mut client, merge(thread, WireMergeStrategy::Squash, None)).await;
    assert_eq!(reply, Reply::Accepted);
    let run = ended(&mut client, thread).await;
    assert_eq!(run.outcome, WireGitRunState::Succeeded, "{run:?}");
    assert!(
        matches!(
            &run.steps[..],
            [
                WireGitStep::Merged { into, commits: 1, .. },
                WireGitStep::Pushed { remote, branch },
                WireGitStep::WorktreeRemoved,
            ] if into == "main" && remote == "origin" && branch == "main"
        ),
        "{run:?}"
    );
    assert_eq!(
        git(&root, &["log", "--format=%s", "main"])
            .lines()
            .collect::<Vec<_>>(),
        ["Add the thread's notes", "first"]
    );
    assert!(root.join("b.md").exists(), "the project's folder moved on");
    let origin = folder.path().join("origin.git");
    assert_eq!(
        git(&origin, &["log", "-1", "--format=%s", "main"]).trim(),
        "Add the thread's notes"
    );
    assert!(
        claude.drafts()[0].prompt.contains("Add b.md"),
        "drafted from the commits"
    );
    assert!(!worktree.exists(), "the worktree is gone");
    let branch = format!("oneiric/thread-{}", thread.get());
    assert_eq!(
        git(&root, &["branch", "--list", &branch])
            .trim()
            .trim_start_matches("+ "),
        branch,
        "the branch is kept"
    );
    let message = WireCommand::SendMessage {
        thread_id: thread,
        text: "more".into(),
    };
    assert!(matches!(
        send(&mut client, message).await,
        Reply::Rejected(reason) if reason.contains("removed")
    ));
}

/// A conflict stops the merge before anything changes, naming the files;
/// the worktree stays. Resolving it is a later slice (board 9).
#[tokio::test]
async fn a_conflicting_merge_changes_nothing_and_says_where() {
    let folder = tempfile::tempdir().unwrap();
    let root = repository_with_origin(folder.path());
    let daemon = TestDaemon::start_on_disk_with_claude(claude("x")).await;
    let mut client = connect(&daemon).await;
    let (thread, worktree) = thread_in_worktree(&mut client, &root).await;
    std::fs::write(worktree.join("README.md"), "thread\n").unwrap();
    git(&worktree, &["commit", "-q", "-am", "Thread's readme"]);
    std::fs::write(root.join("README.md"), "main\n").unwrap();
    git(&root, &["commit", "-q", "-am", "Main's readme"]);

    send(
        &mut client,
        merge(thread, WireMergeStrategy::MergeCommit, Some("Merge it")),
    )
    .await;
    let run = ended(&mut client, thread).await;
    assert!(
        matches!(&run.outcome, WireGitRunState::Failed { message } if message.contains("README.md")),
        "{run:?}"
    );
    assert!(run.steps.is_empty());
    assert_eq!(
        git(&root, &["log", "-1", "--format=%s", "main"]).trim(),
        "Main's readme"
    );
    assert!(worktree.exists());
}

/// Only a thread in a worktree of its own merges: one in the project's
/// own folder is on the default branch already.
#[tokio::test]
async fn a_thread_in_the_projects_folder_cannot_merge() {
    let folder = tempfile::tempdir().unwrap();
    let root = repository_with_origin(folder.path());
    let daemon = TestDaemon::start_on_disk_with_claude(claude("x")).await;
    let mut client = connect(&daemon).await;
    let thread = thread_in(&mut client, &root).await;
    assert!(matches!(
        send(&mut client, merge(thread, WireMergeStrategy::Squash, None)).await,
        Reply::Rejected(reason) if reason.contains("worktree")
    ));
}
