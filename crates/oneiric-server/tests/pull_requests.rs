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
use oneiric_protocol::github::WireChecks;
use oneiric_protocol::pull_requests::{
    WireActivity, WireCheckState, WireGithubRepository, WireMergeBlock, WireMergeMethod,
    WirePullRequestAction, WirePullRequestList, WirePullRequestView,
};
use oneiric_protocol::{ProjectId, ServerMessage, ThreadId, WireCommand, WireWorktreeStatus};
use oneiric_server::test_support::{FAKE_GITHUB_INTERVAL, FakeGh, TestDaemon, recorded};

/// The newest branch the recorded answers are for (the other is
/// `t3/git-button`), in the repository they are from.
const BRANCH: &str = "t3/pr-panel";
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

fn numbers(list: &WirePullRequestList) -> Vec<(u64, bool)> {
    list.pull_requests
        .iter()
        .map(|listed| (listed.pull_request.number, listed.checked_out))
        .collect()
}

fn recorded_gh() -> FakeGh {
    let gh = FakeGh::signed_in("erykhad");
    gh.set_branch_answer("erykhad", "oneiric", BRANCH, recorded::THREAD_PULL_REQUESTS);
    gh.set_overview_answer("erykhad", "oneiric", 75, recorded::OVERVIEW_75);
    gh
}

/// A thread in a worktree of its own shows the pull requests of every
/// branch that has worked there, and nobody else's: not the project
/// checkout's branch, nor the one its pull request is stacked on.
#[tokio::test]
async fn a_worktree_threads_pull_requests_are_its_own_branches() {
    let folder = tempfile::tempdir().unwrap();
    let root = repository(folder.path(), "app", REMOTE, "someone-elses");
    let gh = recorded_gh();
    let daemon = TestDaemon::start_with_github(gh.clone()).await;
    let mut client = connect(&daemon).await;
    let project = WireCommand::CreateProject {
        root: root.to_str().unwrap().to_owned(),
        name: None,
    };
    assert_eq!(send(&mut client, project).await, Reply::Accepted);
    let thread = WireCommand::CreateThreadInWorktree {
        title: "t".into(),
        project_id: ProjectId::new(1),
    };
    let Reply::Created(thread) = send(&mut client, thread).await else {
        panic!("expected the created thread");
    };
    let worktree = until(&mut client, |message| match message {
        ServerMessage::ThreadUpserted { thread: row, .. } if row.thread_id == thread => {
            match row.worktree?.status {
                WireWorktreeStatus::Ready { path } => Some(PathBuf::from(path)),
                _ => None,
            }
        }
        _ => None,
    })
    .await;
    // Its agent named the branch, then started a second one on it.
    git(&worktree, &["branch", "-m", "t3/git-button"]);
    git(&worktree, &["switch", "-q", "-c", BRANCH]);

    client
        .watch_pull_requests(Some(thread), None)
        .await
        .unwrap();
    let list = list_of(&mut client, thread).await;
    assert_eq!(numbers(&list), [(75, true), (68, false)]);
    let first = format!("oneiric/thread-{}", thread.get());
    assert_eq!(
        gh.panel_branches(),
        [BRANCH, "t3/git-button", first.as_str()]
    );
}

#[tokio::test]
async fn a_threads_pull_requests_are_followed_and_one_opens_in_full() {
    let folder = tempfile::tempdir().unwrap();
    let ours = repository(folder.path(), "ours", REMOTE, BRANCH);
    let gh = recorded_gh();
    let daemon = TestDaemon::start_with_github(gh.clone()).await;
    let mut client = connect(&daemon).await;
    let thread = thread_in(&mut client, &ours, 1).await;

    client
        .watch_pull_requests(Some(thread), None)
        .await
        .unwrap();
    let list = list_of(&mut client, thread).await;
    assert_eq!(list.problem, None);
    let repository = list.repository.unwrap();
    assert_eq!(
        (repository.owner.as_str(), repository.name.as_str()),
        ("erykhad", "oneiric")
    );
    // The project's folder is shared, so only the branch checked out is
    // the thread's.
    assert_eq!(gh.panel_branches(), [BRANCH]);
    assert!(list.read_at_ms.is_some());
    assert_eq!(gh.panel_queries(), (1, 0), "one query for the list");

    // Opening #75 reads it alone, in full, with the stack it sits in.
    client
        .watch_pull_requests(Some(thread), Some(75))
        .await
        .unwrap();
    let view = view_of(&mut client, thread, 75).await;
    let pull = view.pull_request.unwrap();
    assert_eq!(
        (pull.number, pull.checks, pull.mergeable),
        (75, Some(WireChecks::Passing), Some(false))
    );
    let stack = pull.stack.unwrap();
    let stacked: Vec<u64> = stack.pull_requests.iter().map(|pull| pull.number).collect();
    assert_eq!((stack.base.as_str(), stacked), ("main", vec![73, 75]));
    assert_eq!(
        pull.merging.unwrap().blocked,
        Some(WireMergeBlock::StackedOn {
            number: 73,
            mergeable: false
        })
    );
    assert_eq!((pull.commit_log.len(), pull.files.len()), (2, 65));
    assert!(
        pull.check_runs
            .iter()
            .all(|check| check.state == WireCheckState::Passed && check.url.is_some())
    );
    assert!(matches!(
        pull.activity.first(),
        Some(WireActivity::Commit(_))
    ));
    assert_eq!(gh.panel_queries().1, 1, "one query for the pull request");

    // It keeps being read while followed, list and pull request alike.
    list_of(&mut client, thread).await;
    view_of(&mut client, thread, 75).await;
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
        .watch_pull_requests(Some(thread), Some(75))
        .await
        .unwrap();
    let list = list_of(&mut client, thread).await;
    assert_eq!(list.repository, None);
    assert!(list.pull_requests.is_empty());
    let view = view_of(&mut client, thread, 75).await;
    assert_eq!(view.pull_request, None);
    assert!(view.problem.is_some());
    assert_eq!(gh.panel_queries(), (0, 0));

    let merge = WirePullRequestAction::CancelMergeWhenReady;
    assert_eq!(
        act(&mut client, thread, merge).await,
        Reply::Rejected("This thread's branch is not on GitHub.".into())
    );
    assert!(gh.actions().is_empty());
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
    assert_eq!(list.pull_requests.len(), 2);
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
    assert_eq!(list.pull_requests.len(), 2, "what was read stays");
}

/// Do `action` to #75 and wait for its reply.
async fn act(client: &mut Client<()>, thread: ThreadId, action: WirePullRequestAction) -> Reply {
    act_in(client, thread, "erykhad", action).await
}

/// Do `action` to #75 of `<owner>/oneiric` and wait for its reply.
async fn act_in(
    client: &mut Client<()>,
    thread: ThreadId,
    owner: &str,
    action: WirePullRequestAction,
) -> Reply {
    let repository = WireGithubRepository {
        owner: owner.into(),
        name: "oneiric".into(),
    };
    client
        .act_on_pull_request(thread, repository, 75, action, ())
        .await
        .unwrap();
    loop {
        if let Incoming::Reply((), reply) = client.next_message().await.unwrap() {
            return reply;
        }
    }
}

/// What the client does to a pull request goes through `gh pr`, and its
/// reply says whether GitHub did it.
#[tokio::test]
async fn a_pull_request_is_commented_on_and_merged_through_gh() {
    let folder = tempfile::tempdir().unwrap();
    let ours = repository(folder.path(), "ours", REMOTE, BRANCH);
    let gh = recorded_gh();
    let daemon = TestDaemon::start_with_github(gh.clone()).await;
    let mut client = connect(&daemon).await;
    let thread = thread_in(&mut client, &ours, 1).await;

    let blank = WirePullRequestAction::Comment { body: " \n".into() };
    assert!(matches!(
        act(&mut client, thread, blank).await,
        Reply::Rejected(_)
    ));
    // Its branch went to another repository since the client read #75.
    let elsewhere = WirePullRequestAction::Comment { body: "Hi".into() };
    assert_eq!(
        act_in(&mut client, thread, "someone", elsewhere).await,
        Reply::Rejected("This thread's branch is no longer in someone/oneiric.".into())
    );
    assert!(gh.actions().is_empty());

    let comment = WirePullRequestAction::Comment {
        body: "Looks good".into(),
    };
    assert_eq!(act(&mut client, thread, comment).await, Reply::Accepted);
    let merge = WirePullRequestAction::Merge {
        method: WireMergeMethod::Squash,
        head_oid: "1b8ae58c".into(),
    };
    assert_eq!(
        act(&mut client, thread, merge.clone()).await,
        Reply::Accepted
    );
    let calls: Vec<(String, String)> = gh
        .actions()
        .into_iter()
        .map(|(args, input)| (args.join(" "), input))
        .collect();
    assert_eq!(
        calls,
        [
            (
                "pr comment 75 --repo erykhad/oneiric --body-file -".to_owned(),
                "Looks good".to_owned()
            ),
            (
                "pr merge 75 --repo erykhad/oneiric --squash --match-head-commit 1b8ae58c"
                    .to_owned(),
                String::new()
            ),
        ]
    );

    gh.set_failing(Some(
        "Head branch was modified. Review and try the merge again.",
    ));
    assert_eq!(
        act(&mut client, thread, merge).await,
        Reply::Failed("Head branch was modified. Review and try the merge again.".into())
    );
}
