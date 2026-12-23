//! The Pull requests panel end to end (ADR 0023): a real daemon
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
    WireActivity, WireCheckState, WireDetailField, WireGithubRepository, WireLineKind,
    WireMergeBlock, WireMergeMethod, WirePullRequestAction, WirePullRequestChanges,
    WirePullRequestList, WirePullRequestView,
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
        setup: Default::default(),
        title: "t".into(),
        project_id: Some(ProjectId::new(project)),
        model: None,
        issue: None,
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
        setup: Default::default(),
        title: "t".into(),
        project_id: ProjectId::new(1),
        model: None,
        start: None,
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
        .watch_pull_requests(Some(thread), None, false)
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
        .watch_pull_requests(Some(thread), None, false)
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
        .watch_pull_requests(Some(thread), Some(75), false)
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
        pull.merging.blocked,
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
    client.watch_pull_requests(None, None, false).await.unwrap();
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
        .watch_pull_requests(Some(thread), Some(75), false)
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
        .watch_pull_requests(Some(thread), Some(999), false)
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

/// #75's one file, as the REST API lists it.
const FILES: &str = r#"[{"filename":"src/export.ts","status":"modified","additions":1,"deletions":1,"patch":"@@ -9,2 +9,2 @@ router\n one\n-two\n+2"}]"#;

async fn changes_of(client: &mut Client<()>, thread: ThreadId) -> WirePullRequestChanges {
    until(client, |message| match message {
        ServerMessage::PullRequestChanges {
            thread_id,
            number: 75,
            changes,
        } if thread_id == thread => Some(*changes),
        _ => None,
    })
    .await
}

/// The diffs come to a client that asks for them, and are read again only
/// when it refreshes or a branch moves: else they stay the same.
#[tokio::test]
async fn a_pull_requests_diffs_come_when_asked_for_and_once() {
    let folder = tempfile::tempdir().unwrap();
    let ours = repository(folder.path(), "ours", REMOTE, BRANCH);
    let gh = recorded_gh();
    gh.set_files_answer(FILES);
    let daemon = TestDaemon::start_with_github(gh.clone()).await;
    let mut client = connect(&daemon).await;
    let thread = thread_in(&mut client, &ours, 1).await;
    client
        .watch_pull_requests(Some(thread), Some(75), false)
        .await
        .unwrap();
    view_of(&mut client, thread, 75).await;
    view_of(&mut client, thread, 75).await;
    assert_eq!(gh.file_reads(), 0, "nobody asked");

    client
        .watch_pull_requests(Some(thread), Some(75), true)
        .await
        .unwrap();
    let changes = changes_of(&mut client, thread).await;
    assert_eq!(changes.problem, None);
    assert!(changes.head_oid.starts_with("1b8ae58"));
    let hunk = &changes.files[0].hunks[0];
    let lines: Vec<(WireLineKind, Option<u32>, Option<u32>)> = hunk
        .lines
        .iter()
        .map(|line| (line.kind, line.old, line.new))
        .collect();
    assert_eq!(
        lines,
        [
            (WireLineKind::Context, Some(9), Some(9)),
            (WireLineKind::Deleted, Some(10), None),
            (WireLineKind::Added, None, Some(10)),
        ]
    );
    for _ in 0..3 {
        view_of(&mut client, thread, 75).await;
    }
    assert_eq!(gh.file_reads(), 1);

    // Closed and opened again, they come again without being read.
    client
        .watch_pull_requests(Some(thread), None, false)
        .await
        .unwrap();
    client
        .watch_pull_requests(Some(thread), Some(75), true)
        .await
        .unwrap();
    changes_of(&mut client, thread).await;
    assert_eq!(gh.file_reads(), 1);
    client.refresh_pull_requests().await.unwrap();
    changes_of(&mut client, thread).await;
    assert_eq!(gh.file_reads(), 2);

    // Refreshed from another tab, they are read once theirs shows again.
    client
        .watch_pull_requests(Some(thread), Some(75), false)
        .await
        .unwrap();
    client.refresh_pull_requests().await.unwrap();
    view_of(&mut client, thread, 75).await;
    view_of(&mut client, thread, 75).await;
    assert_eq!(gh.file_reads(), 2);
    client
        .watch_pull_requests(Some(thread), Some(75), true)
        .await
        .unwrap();
    changes_of(&mut client, thread).await;
    assert_eq!(gh.file_reads(), 3);

    // The branch it is based on was pushed to.
    let mut answer: serde_json::Value = serde_json::from_str(recorded::OVERVIEW_75).unwrap();
    answer["data"]["repository"]["pullRequest"]["baseRef"] =
        serde_json::json!({ "target": { "oid": "moved" } });
    gh.set_overview_answer("erykhad", "oneiric", 75, &answer.to_string());
    changes_of(&mut client, thread).await;
    assert_eq!(gh.file_reads(), 4);
}

/// Marks reach GitHub in the order they were made, however quickly.
#[tokio::test]
async fn a_files_viewed_marks_are_made_in_order() {
    let folder = tempfile::tempdir().unwrap();
    let ours = repository(folder.path(), "ours", REMOTE, BRANCH);
    let gh = recorded_gh();
    let daemon = TestDaemon::start_with_github(gh.clone()).await;
    let mut client = connect(&daemon).await;
    let thread = thread_in(&mut client, &ours, 1).await;
    let marks = [true, false, true, false, true, false];
    for viewed in marks {
        let repository = WireGithubRepository {
            owner: "erykhad".into(),
            name: "oneiric".into(),
        };
        let mark = WirePullRequestAction::MarkViewed {
            path: "src/export.ts".into(),
            viewed,
        };
        client
            .act_on_pull_request(thread, repository, 75, mark, ())
            .await
            .unwrap();
    }
    for _ in marks {
        assert_eq!(reply(&mut client).await, Reply::Accepted);
    }
    let made: Vec<bool> = gh
        .actions()
        .iter()
        .map(|(_, input)| input.contains("markFileAsViewed(") && !input.contains("unmark"))
        .collect();
    assert_eq!(made, marks);
}

/// What a detail can be set to is read when asked, and setting it names
/// what was picked.
#[tokio::test]
async fn a_detail_is_picked_from_what_github_offers() {
    let folder = tempfile::tempdir().unwrap();
    let ours = repository(folder.path(), "ours", REMOTE, BRANCH);
    let gh = recorded_gh();
    gh.set_options_answer(
        r#"{"data":{"repository":{
            "labels":{"totalCount":1,"nodes":[{"id":"L1","name":"bug","color":"d73a4a","description":null}]},
            "pullRequest":{"id":"PR_75","body":""}}}}"#,
    );
    let daemon = TestDaemon::start_with_github(gh.clone()).await;
    let mut client = connect(&daemon).await;
    let thread = thread_in(&mut client, &ours, 1).await;
    let repository = WireGithubRepository {
        owner: "erykhad".into(),
        name: "oneiric".into(),
    };
    client
        .read_pull_request_options(thread, repository, 75, WireDetailField::Labels, ())
        .await
        .unwrap();
    let Reply::PullRequestOptions(options) = reply(&mut client).await else {
        panic!("expected the options");
    };
    let named: Vec<(&str, bool)> = options
        .options
        .iter()
        .map(|option| (option.name.as_str(), option.chosen))
        .collect();
    assert_eq!(named, [("bug", false)]);

    let set = WirePullRequestAction::SetDetails {
        field: WireDetailField::Labels,
        add: vec!["L1".into()],
        remove: Vec::new(),
    };
    assert_eq!(act(&mut client, thread, set).await, Reply::Accepted);
    let (args, input) = gh.actions().remove(0);
    assert_eq!(args.join(" "), "api graphql --input -");
    assert!(input.contains("addLabelsToLabelable"), "{input}");
    assert!(input.contains(r#""labelIds":["L1"]"#), "{input}");
}

async fn reply(client: &mut Client<()>) -> Reply {
    loop {
        if let Incoming::Reply((), reply) = client.next_message().await.unwrap() {
            return reply;
        }
    }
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
    reply(client).await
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

/// A thread whose branch goes to a fork can still open a pull request of
/// the repository `origin` points at, as the sidebar lists them: the
/// number is that repository's, and so is what is done to it.
#[tokio::test]
async fn a_pull_request_of_origin_opens_whatever_the_branch_is_pushed_to() {
    let folder = tempfile::tempdir().unwrap();
    let root = repository(folder.path(), "ours", REMOTE, "eng-412");
    let fork = "https://github.com/octocat/oneiric";
    git(&root, &["remote", "add", "fork", fork]);
    git(&root, &["config", "branch.eng-412.remote", "fork"]);
    let merge = "refs/heads/eng-412";
    git(&root, &["config", "branch.eng-412.merge", merge]);
    let gh = recorded_gh();
    let daemon = TestDaemon::start_with_github(gh.clone()).await;
    let mut client = connect(&daemon).await;
    let thread = thread_in(&mut client, &root, 1).await;

    client
        .watch_pull_requests(Some(thread), Some(75), false)
        .await
        .unwrap();
    let theirs = view_of(&mut client, thread, 75).await;
    assert_eq!(theirs.pull_request, None, "the fork has none");

    client
        .watch_pull_request_of_origin(thread, 75, false)
        .await
        .unwrap();
    let view = view_of(&mut client, thread, 75).await;
    let repository = view.pull_request.unwrap().repository;
    assert_eq!(repository.owner, "erykhad");

    let cancel = || WirePullRequestAction::CancelMergeWhenReady;
    client
        .act_on_pull_request(thread, repository, 75, cancel(), ())
        .await
        .unwrap();
    assert_eq!(reply(&mut client).await, Reply::Accepted);
    let elsewhere = WireGithubRepository {
        owner: "acme".into(),
        name: "web".into(),
    };
    client
        .act_on_pull_request(thread, elsewhere, 75, cancel(), ())
        .await
        .unwrap();
    assert!(matches!(reply(&mut client).await, Reply::Rejected(_)));
    assert_eq!(gh.actions().len(), 1);
}
