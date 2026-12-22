//! A thread's commits end to end (ADR 0019): a real daemon in-process, a
//! client speaking the protocol, the user's real `git` in a repository in
//! a temporary folder with a bare remote, and the thread in a worktree of
//! its own. The commits come with the git status (ADR 0015), at the same
//! moments, local apart from remote.

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use oneiric_client::{Client, Incoming, Reply, Resume};
use oneiric_process::{Spawn, resolve_program};
use oneiric_protocol::git::{
    WireBranchCommits, WireCommitAuthor, WireGitAction, WireGitStatus, WireHistoryCommit,
};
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

/// Send `command` and wait for its reply, skipping everything else.
async fn send(client: &mut Client<()>, command: WireCommand) -> Reply {
    client.send_command(command, ()).await.unwrap();
    loop {
        if let Incoming::Reply((), reply) = client.next_message().await.unwrap() {
            return reply;
        }
    }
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

/// A repository with one commit on `main`, pushed to a bare `origin` at
/// `<folder>/origin.git`, at `<folder>/app`.
fn repository(folder: &Path) -> PathBuf {
    let root = folder.join("app");
    std::fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["config", "user.email", "test@example.com"]);
    git(&root, &["config", "user.name", "Test"]);
    git(&root, &["config", "core.autocrlf", "false"]);
    std::fs::write(root.join("README.md"), "hello\n").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "first"]);
    let origin = folder.join("origin.git");
    git(folder, &["init", "-q", "--bare", origin.to_str().unwrap()]);
    git(
        &root,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git(&root, &["push", "-q", "-u", "origin", "main"]);
    root
}

/// Wait (up to 60 s, as for a git action) for thread `id`'s commits to
/// satisfy `done`.
async fn until_commits(
    client: &mut Client<()>,
    id: ThreadId,
    done: impl Fn(&WireBranchCommits) -> bool,
) -> WireBranchCommits {
    let wait = async {
        loop {
            if let Incoming::Message(ServerMessage::GitStatus {
                thread_id,
                status: WireGitStatus::Repository(repo),
            }) = client.next_message().await.unwrap()
                && thread_id == id
                && let Some(commits) = repo.commits
                && done(&commits)
            {
                return *commits;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(60), wait)
        .await
        .unwrap_or_else(|_| panic!("thread {id:?}'s commits never got there"))
}

/// The worktree of `root` on `branch`.
fn worktree_on(root: &Path, branch: &str) -> PathBuf {
    let list = git(root, &["worktree", "list", "--porcelain"]);
    let mut path = None;
    for line in list.lines() {
        if let Some(found) = line.strip_prefix("worktree ") {
            path = Some(PathBuf::from(found));
        } else if line == format!("branch refs/heads/{branch}") {
            return path.unwrap();
        }
    }
    panic!("no worktree on {branch} in {list}");
}

/// A thread in its own worktree lists its commits, newest first, the ones
/// not pushed apart from the remote's, each with who made it: Claude's
/// (signed with Claude Code's trailer) and the user's, made by the git
/// button, which is read again once the button is done; once pushed,
/// they are the remote's.
#[tokio::test]
async fn a_threads_commits_say_who_made_each_and_follow_the_git_button() {
    let folder = tempfile::tempdir().unwrap();
    let root = repository(folder.path());
    let daemon = TestDaemon::start_on_disk().await;
    let mut client = connect(&daemon).await;
    let project = WireCommand::CreateProject {
        root: root.to_str().unwrap().to_owned(),
        name: None,
    };
    assert_eq!(send(&mut client, project).await, Reply::Accepted);
    let thread = WireCommand::CreateThreadInWorktree {
        setup: Default::default(),
        model: None,
        start: None,
        title: "t".into(),
        project_id: ProjectId::new(1),
    };
    let Reply::Created(id) = send(&mut client, thread).await else {
        panic!("expected the created thread");
    };
    client.watch_transcript(Some(id)).await.unwrap();
    let start = until_commits(&mut client, id, |_| true).await;
    assert_eq!(start.local, []);
    assert_eq!(subjects(&start.remote), ["first"]);

    // What the agent commits in a turn carries Claude Code's trailer.
    let worktree = worktree_on(&root, &format!("oneiric/thread-{}", id.get()));
    std::fs::write(worktree.join("limiter.rs"), "a\nb\nc\n").unwrap();
    git(&worktree, &["add", "."]);
    git(
        &worktree,
        &[
            "commit",
            "-q",
            "-m",
            "Add a limiter",
            "-m",
            "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>",
        ],
    );
    // The user's change, committed with the git button.
    std::fs::write(worktree.join("README.md"), "hello\nworld\n").unwrap();
    let commit = WireCommand::RunGitAction {
        thread_id: id,
        action: WireGitAction::Commit,
        message: Some("Greet the world".into()),
        new_branch: false,
    };
    assert_eq!(send(&mut client, commit).await, Reply::Accepted);

    let commits = until_commits(&mut client, id, |commits| commits.local.len() == 2).await;
    let listed: Vec<(&str, &WireCommitAuthor)> = commits
        .local
        .iter()
        .map(|commit| (commit.subject.as_str(), &commit.author))
        .collect();
    assert_eq!(
        listed,
        [
            ("Greet the world", &WireCommitAuthor::You),
            ("Add a limiter", &WireCommitAuthor::Claude),
        ]
    );
    assert_eq!(subjects(&commits.remote), ["first"]);
    assert!(!commits.more);
    assert_eq!(commits.user_name.as_deref(), Some("Test"));
    let head = git(&worktree, &["rev-parse", "HEAD"]);
    assert_eq!(commits.local[0].sha, head.trim());
    assert!(head.starts_with(&commits.local[0].short_sha));

    // The commit shows as soon as git made it; the action ends after that.
    let ended = async {
        let is_end = |event: &oneiric_core::Event| {
            matches!(event, oneiric_core::Event::GitActionEnded { .. })
        };
        while !daemon.events().iter().any(is_end) {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(10), ended)
        .await
        .expect("the commit never ended");

    // Pushed with the git button, they move to the remote's.
    let push = WireCommand::RunGitAction {
        thread_id: id,
        action: WireGitAction::Push,
        message: None,
        new_branch: false,
    };
    assert_eq!(send(&mut client, push).await, Reply::Accepted);
    let pushed = until_commits(&mut client, id, |commits| commits.local.is_empty()).await;
    assert_eq!(
        subjects(&pushed.remote),
        ["Greet the world", "Add a limiter", "first"]
    );
}

fn subjects(commits: &[WireHistoryCommit]) -> Vec<&str> {
    commits
        .iter()
        .map(|commit| commit.subject.as_str())
        .collect()
}
