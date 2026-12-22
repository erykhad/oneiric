//! The git button end to end (ADR 0017): a real daemon in-process, a
//! client speaking the protocol, the user's real `git` committing,
//! pushing and pulling in repositories in a temporary folder, and a fake
//! `claude` drafting the messages (never a real model call).

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use oneiric_client::{Client, Incoming, Reply, Resume};
use oneiric_process::{Spawn, resolve_program};
use oneiric_protocol::git::{
    WireGitAction, WireGitRun, WireGitRunState, WireGitStatus, WireGitStep, WireRepoStatus,
    WireStaging,
};
use oneiric_protocol::{ProjectId, ServerMessage, ThreadId, WireCommand, WireThread};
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

/// Wait (up to 60 s) for thread `id`'s git action to end, and return it.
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
    tokio::time::timeout(Duration::from_secs(60), wait)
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

/// With nothing staged, one click commits every tracked change (Zed's
/// "Commit Tracked") with a drafted message and pushes it; a new file
/// waits to be staged; the row says what was done.
#[tokio::test]
async fn commit_and_push_drafts_the_message_commits_the_tracked_changes_and_pushes() {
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
    assert_eq!(
        git(&root, &["status", "--porcelain"]),
        "?? notes.md\n",
        "the tracked change committed, the new file left"
    );
    let origin = folder.path().join("origin.git");
    assert_eq!(
        git(&origin, &["log", "-1", "--format=%s%n%b", "main"]).trim(),
        "Greet the world\nSo readers know whom it greets."
    );
}

/// Wait (up to 30 s) for a git status of thread `id` that `wanted` says
/// is the one.
async fn status_where(
    client: &mut Client<()>,
    id: ThreadId,
    wanted: impl Fn(&WireRepoStatus) -> bool,
) -> WireRepoStatus {
    let wait = async {
        loop {
            if let Incoming::Message(ServerMessage::GitStatus {
                thread_id,
                status: WireGitStatus::Repository(repo),
            }) = client.next_message().await.unwrap()
                && thread_id == id
                && wanted(&repo)
            {
                return repo;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(30), wait)
        .await
        .expect("no such status came")
}

fn staging_of(repo: &WireRepoStatus, path: &str) -> Option<WireStaging> {
    repo.files
        .iter()
        .find(|file| file.path == path)
        .map(|file| file.staging)
}

/// Zed's checkboxes: staging a file sends the status that shows it, and a
/// commit then holds what is staged and nothing else.
#[tokio::test]
async fn a_staged_file_is_committed_alone() {
    let folder = tempfile::tempdir().unwrap();
    let root = repository_with_origin(folder.path());
    std::fs::write(root.join("README.md"), "hello\nworld\n").unwrap();
    std::fs::write(root.join("notes.md"), "new\n").unwrap();
    let daemon = TestDaemon::start_on_disk_with_claude(claude("Add notes")).await;
    let mut client = connect(&daemon).await;
    let thread = thread_in(&mut client, &root).await;
    client.watch_transcript(Some(thread)).await.unwrap();
    status_where(&mut client, thread, |repo| repo.files.len() == 2).await;

    client
        .stage_files(thread, vec!["notes.md".into()], true)
        .await
        .unwrap();
    let staged = status_where(&mut client, thread, |repo| {
        staging_of(repo, "notes.md") == Some(WireStaging::Staged)
    })
    .await;
    assert_eq!(
        staging_of(&staged, "README.md"),
        Some(WireStaging::Unstaged)
    );

    let reply = send(&mut client, run_git(thread, WireGitAction::Commit, false)).await;
    assert_eq!(reply, Reply::Accepted);
    let run = ended(&mut client, thread).await;
    assert_eq!(run.outcome, WireGitRunState::Succeeded, "{run:?}");
    assert_eq!(git(&root, &["status", "--porcelain"]), " M README.md\n");

    client
        .stage_files(thread, vec!["README.md".into()], true)
        .await
        .unwrap();
    status_where(&mut client, thread, |repo| {
        staging_of(repo, "README.md") == Some(WireStaging::Staged)
    })
    .await;
    client
        .stage_files(thread, vec!["README.md".into()], false)
        .await
        .unwrap();
    status_where(&mut client, thread, |repo| {
        staging_of(repo, "README.md") == Some(WireStaging::Unstaged)
    })
    .await;
}

/// Zed's Uncommit: the last commit is undone, its changes left staged,
/// and the conversation's row says which commit it was.
#[tokio::test]
async fn uncommit_undoes_the_last_commit_and_keeps_its_changes_staged() {
    let folder = tempfile::tempdir().unwrap();
    let root = repository_with_origin(folder.path());
    std::fs::write(root.join("README.md"), "hello\nworld\n").unwrap();
    let daemon = TestDaemon::start_on_disk_with_claude(claude("Greet the world")).await;
    let mut client = connect(&daemon).await;
    let thread = thread_in(&mut client, &root).await;
    let reply = send(&mut client, run_git(thread, WireGitAction::Commit, false)).await;
    assert_eq!(reply, Reply::Accepted);
    assert_eq!(
        ended(&mut client, thread).await.outcome,
        WireGitRunState::Succeeded
    );

    let reply = send(&mut client, run_git(thread, WireGitAction::Uncommit, false)).await;
    assert_eq!(reply, Reply::Accepted);
    let run = ended(&mut client, thread).await;
    assert_eq!(run.outcome, WireGitRunState::Succeeded, "{run:?}");
    assert!(matches!(
        &run.steps[..],
        [WireGitStep::Uncommitted { subject, .. }] if subject == "Greet the world"
    ));
    assert_eq!(git(&root, &["log", "-1", "--format=%s"]).trim(), "first");
    assert_eq!(git(&root, &["status", "--porcelain"]), "M  README.md\n");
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
            setup: Default::default(),
            issue: None,
            model: None,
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
