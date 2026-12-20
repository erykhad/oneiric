//! The Pull requests panel end to end (ADR 0022): a real daemon
//! in-process, a client following one thread's pull requests over the
//! protocol, the user's real `git` reading repositories in temporary
//! folders, and a fake `gh` answering with answers recorded from GitHub
//! (`oneiric_github::testing::FakeGh`), so GitHub is never called.

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use oneiric_client::{Client, Incoming, Reply, Resume};
use oneiric_process::{Spawn, resolve_program};
use oneiric_protocol::github::{WireChecks, WirePullRequestState};
use oneiric_protocol::pull_requests::{
    WireActivity, WireCheckState, WirePullRequestList, WirePullRequestView,
};
use oneiric_protocol::{ProjectId, ServerMessage, ThreadId, WireCommand};
use oneiric_server::test_support::{
    FAKE_GITHUB_INTERVAL, FakeGh, PrState, PullRequest, TestDaemon, recorded,
};

/// The branch the recorded answers are for, in the repository they are
/// from.
const BRANCH: &str = "t3/github-foundation";
const REMOTE: &str = "https://github.com/erykhad/oneiric";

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

/// A repository at `<folder>/<name>` with one commit, `origin` at
/// `remote`, and `branch` checked out.
fn repository(folder: &Path, name: &str, remote: &str, branch: &str) -> PathBuf {
    let root = folder.join(name);
    std::fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["config", "user.email", "test@example.com"]);
    git(&root, &["config", "user.name", "Test"]);
    std::fs::write(root.join("README.md"), "hello\n").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "first"]);
    git(&root, &["remote", "add", "origin", remote]);
    git(&root, &["switch", "-q", "-c", branch]);
    root
}

async fn thread_in(client: &mut Client<()>, root: &Path, project: u64) -> ThreadId {
    let command = WireCommand::CreateProject {
        root: root.to_str().unwrap().to_owned(),
        name: None,
    };
    assert_eq!(send(client, command).await, Reply::Accepted);
    let thread = WireCommand::CreateThread {
        title: "t".into(),
        project_id: Some(ProjectId::new(project)),
    };
    match send(client, thread).await {
        Reply::Created(id) => id,
        reply => panic!("expected the created thread, got {reply:?}"),
    }
}

/// Wait (up to 30 s) for the message `pick` takes.
async fn until<T>(client: &mut Client<()>, pick: impl Fn(ServerMessage) -> Option<T>) -> T {
    let wait = async {
        loop {
            if let Incoming::Message(message) = client.next_message().await.unwrap()
                && let Some(found) = pick(message)
            {
                return found;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(30), wait)
        .await
        .unwrap_or_else(|_| panic!("the message never came"))
}

async fn list_of(client: &mut Client<()>, thread: ThreadId) -> WirePullRequestList {
    until(client, |message| match message {
        ServerMessage::PullRequests { thread_id, list } if thread_id == thread => Some(list),
        _ => None,
    })
    .await
}

async fn view_of(client: &mut Client<()>, thread: ThreadId, number: u64) -> WirePullRequestView {
    until(client, |message| match message {
        ServerMessage::PullRequest {
            thread_id,
            number: n,
            view,
        } if thread_id == thread && n == number => Some(*view),
        _ => None,
    })
    .await
}

fn recorded_gh() -> FakeGh {
    let gh = FakeGh::signed_in("erykhad");
    gh.set_branch_answer(
        "erykhad",
        "oneiric",
        BRANCH,
        recorded::BRANCH_GITHUB_FOUNDATION,
    );
    gh.set_overview_answer("erykhad", "oneiric", 68, recorded::OVERVIEW_68);
    gh
}

#[tokio::test]
async fn a_threads_pull_requests_come_as_a_stack_and_one_opens_in_full() {
    let folder = tempfile::tempdir().unwrap();
    let ours = repository(folder.path(), "ours", REMOTE, BRANCH);
    // Another thread works on the branch #73 builds on.
    let below = repository(folder.path(), "below", REMOTE, "t3/git-button");
    let gh = recorded_gh();
    gh.set_pull_request(
        "erykhad",
        "oneiric",
        "t3/git-button",
        Some(PullRequest {
            number: 68,
            title: "Add the git button".into(),
            url: "https://github.com/erykhad/oneiric/pull/68".into(),
            state: PrState::Open,
            review: None,
            checks: None,
            base_branch: "main".into(),
        }),
    );
    let daemon = TestDaemon::start_with_github(gh.clone()).await;
    let mut client = connect(&daemon).await;
    let thread = thread_in(&mut client, &ours, 1).await;
    let thread_below = thread_in(&mut client, &below, 2).await;
    client.watch_github().await.unwrap();
    until(&mut client, |message| match message {
        ServerMessage::Github(github) if !github.pull_requests.is_empty() => Some(()),
        _ => None,
    })
    .await;

    client
        .watch_pull_requests(Some(thread), None)
        .await
        .unwrap();
    let list = list_of(&mut client, thread).await;
    assert_eq!(list.problem, None);
    let branch = list.branch.unwrap();
    assert_eq!(
        (
            branch.owner.as_str(),
            branch.name.as_str(),
            branch.branch.as_str()
        ),
        ("erykhad", "oneiric", BRANCH)
    );
    let stack: Vec<(u32, u64, bool, Option<ThreadId>)> = list
        .stack
        .iter()
        .map(|stacked| {
            (
                stacked.depth,
                stacked.pull_request.number,
                stacked.own,
                stacked.thread_id,
            )
        })
        .collect();
    assert_eq!(
        stack,
        [(0, 68, false, Some(thread_below)), (1, 73, true, None)]
    );
    assert!(list.read_at_ms.is_some());
    assert_eq!(gh.panel_queries(), (1, 0), "one query for the list");

    // Opening #68 reads it alone, in full.
    client
        .watch_pull_requests(Some(thread), Some(68))
        .await
        .unwrap();
    let view = view_of(&mut client, thread, 68).await;
    let pull = view.pull_request.unwrap();
    assert_eq!(
        (pull.number, pull.state, pull.checks, pull.mergeable),
        (
            68,
            WirePullRequestState::Open,
            Some(WireChecks::Passing),
            Some(true)
        )
    );
    assert_eq!(pull.check_runs.len(), 3);
    assert!(
        pull.check_runs
            .iter()
            .all(|check| check.state == WireCheckState::Passed && check.url.is_some())
    );
    assert!(matches!(
        pull.activity.first(),
        Some(WireActivity::Commit { .. })
    ));
    let (lists, overviews) = gh.panel_queries();
    assert_eq!(overviews, 1);
    assert!(lists <= 2, "opening one does not read the list again");

    // It keeps being read while followed, list and pull request alike.
    list_of(&mut client, thread).await;
    view_of(&mut client, thread, 68).await;
    assert!(gh.panel_queries().1 >= 2);

    // Not followed, nothing more is read.
    client.watch_pull_requests(None, None).await.unwrap();
    tokio::time::sleep(FAKE_GITHUB_INTERVAL).await;
    let stopped = gh.panel_queries();
    tokio::time::sleep(FAKE_GITHUB_INTERVAL * 5).await;
    assert_eq!(gh.panel_queries(), stopped);
}

#[tokio::test]
async fn a_branch_not_on_github_asks_github_nothing() {
    let folder = tempfile::tempdir().unwrap();
    let elsewhere = repository(
        folder.path(),
        "elsewhere",
        "https://gitlab.com/octo/app.git",
        "eng-412",
    );
    let gh = recorded_gh();
    let daemon = TestDaemon::start_with_github(gh.clone()).await;
    let mut client = connect(&daemon).await;
    let thread = thread_in(&mut client, &elsewhere, 1).await;
    client
        .watch_pull_requests(Some(thread), Some(68))
        .await
        .unwrap();
    let list = list_of(&mut client, thread).await;
    assert_eq!(list.branch, None);
    assert!(list.stack.is_empty() && list.earlier.is_empty());
    let view = view_of(&mut client, thread, 68).await;
    assert_eq!(view.pull_request, None);
    assert!(view.problem.is_some());
    assert_eq!(gh.panel_queries(), (0, 0));
}

#[tokio::test]
async fn a_failed_read_keeps_what_was_read_and_says_why() {
    let folder = tempfile::tempdir().unwrap();
    let ours = repository(folder.path(), "ours", REMOTE, BRANCH);
    let gh = recorded_gh();
    let daemon = TestDaemon::start_with_github(gh.clone()).await;
    let mut client = connect(&daemon).await;
    let thread = thread_in(&mut client, &ours, 1).await;
    client
        .watch_pull_requests(Some(thread), Some(999))
        .await
        .unwrap();
    let list = list_of(&mut client, thread).await;
    assert_eq!(list.stack.len(), 2);
    let missing = view_of(&mut client, thread, 999).await;
    assert_eq!(missing.pull_request, None);
    assert_eq!(
        missing.problem.as_deref(),
        Some("erykhad/oneiric has no pull request #999.")
    );

    gh.set_failing(Some("error connecting to api.github.com"));
    let list = until(&mut client, |message| match message {
        ServerMessage::PullRequests { list, .. } if list.problem.is_some() => Some(list),
        _ => None,
    })
    .await;
    assert_eq!(
        list.problem.as_deref(),
        Some("error connecting to api.github.com")
    );
    assert_eq!(list.stack.len(), 2, "what was read stays");
}
