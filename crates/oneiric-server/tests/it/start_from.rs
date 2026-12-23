//! What a thread's worktree starts from, end to end (ADR 0022): a real
//! daemon in-process, a client speaking the protocol, the user's real
//! `git` fetching from a bare `origin` in a temporary folder, and a fake
//! `gh` (`oneiric_github::testing::FakeGh`) answering for GitHub. The
//! project's `origin` is configured as `https://github.com/acme/web`,
//! which `url.<base>.insteadOf` sends to the bare repository, so git
//! fetches locally while `gh` is asked about `acme/web`.

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use oneiric_client::{Client, Incoming, Reply, Resume};
use oneiric_process::{Spawn, resolve_program};
use oneiric_protocol::start::{WireIssueRef, WireStartFrom, WireStartKind, WireStartPoint};
use oneiric_protocol::{
    ProjectId, ServerMessage, ThreadId, WireCommand, WireThread, WireWorktreeStatus,
};
use oneiric_server::test_support::{FakeGh, IssueText, OpenPull, TestDaemon};

const GITHUB_URL: &str = "https://github.com/acme/web.git";

async fn connect(daemon: &TestDaemon) -> Client<()> {
    let (mut client, _) = Client::connect(&daemon.url(), "test", Resume::FromStart)
        .await
        .unwrap();
    match client.next_message().await.unwrap() {
        Incoming::Message(ServerMessage::Snapshot { .. }) => client,
        other => panic!("expected the snapshot, got {other:?}"),
    }
}

/// Wait for the reply to the request just sent, skipping everything else.
async fn reply(client: &mut Client<()>) -> Reply {
    loop {
        if let Incoming::Reply((), reply) = client.next_message().await.unwrap() {
            return reply;
        }
    }
}

async fn send(client: &mut Client<()>, command: WireCommand) -> Reply {
    client.send_command(command, ()).await.unwrap();
    reply(client).await
}

fn git_out(dir: &Path, args: &[&str]) -> String {
    let finished = Spawn::background(resolve_program("git").unwrap())
        .current_dir(dir)
        .args(args.iter().copied())
        .run()
        .unwrap();
    assert!(finished.success(), "git {args:?}: {finished:?}");
    String::from_utf8(finished.stdout)
        .unwrap()
        .trim()
        .to_owned()
}

fn git(dir: &Path, args: &[&str]) {
    git_out(dir, args);
}

fn commit(dir: &Path, file: &str, message: &str) {
    std::fs::write(dir.join(file), message).unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", message]);
}

/// A bare `origin` with `main` and the pull request branch `fix-csv`, the
/// project `app` cloned from it (its `origin` named by its GitHub URL),
/// and a commit pushed to `origin/main` after the clone.
fn repositories(folder: &Path) -> PathBuf {
    let origin = folder.join("origin.git");
    git(
        folder,
        &["init", "-q", "--bare", "-b", "main", "origin.git"],
    );
    let seed = folder.join("seed");
    std::fs::create_dir_all(&seed).unwrap();
    git(&seed, &["init", "-q", "-b", "main"]);
    git(&seed, &["config", "user.email", "test@example.com"]);
    git(&seed, &["config", "user.name", "Test"]);
    commit(&seed, "README.md", "first");
    git(
        &seed,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git(&seed, &["push", "-q", "origin", "main"]);
    git(&seed, &["switch", "-q", "-c", "fix-csv"]);
    commit(&seed, "fix.txt", "fix the csv export");
    git(&seed, &["push", "-q", "origin", "fix-csv"]);
    git(&seed, &["switch", "-q", "main"]);
    git(folder, &["clone", "-q", origin.to_str().unwrap(), "app"]);
    let app = folder.join("app");
    git(&app, &["config", "user.email", "test@example.com"]);
    git(&app, &["config", "user.name", "Test"]);
    git(&app, &["remote", "set-url", "origin", GITHUB_URL]);
    let instead = format!("url.{}.insteadOf", origin.to_str().unwrap());
    git(&app, &["config", &instead, GITHUB_URL]);
    commit(&seed, "later.txt", "later on main");
    git(&seed, &["push", "-q", "origin", "main"]);
    app
}

fn github() -> FakeGh {
    let gh = FakeGh::signed_in("octocat");
    gh.add_issue(
        "acme",
        "web",
        IssueText {
            number: 418,
            title: "CSV export breaks on emoji".into(),
            url: "https://github.com/acme/web/issues/418".into(),
            body: "Exports with 🎉 in a name fail.".into(),
        },
    );
    gh.add_open_pull(
        "acme",
        "web",
        OpenPull {
            number: 131,
            title: "Fix the CSV export".into(),
            url: "https://github.com/acme/web/pull/131".into(),
            branch: "fix-csv".into(),
            from_fork: false,
        },
    );
    gh
}

async fn project(client: &mut Client<()>, root: &Path) {
    let command = WireCommand::CreateProject {
        root: root.to_str().unwrap().to_owned(),
        name: None,
    };
    assert_eq!(send(client, command).await, Reply::Accepted);
}

async fn start(client: &mut Client<()>, start: WireStartFrom) -> ThreadId {
    let command = WireCommand::CreateThreadInWorktree {
        setup: Default::default(),
        model: None,
        title: "t".into(),
        project_id: ProjectId::new(1),
        start: Some(start),
    };
    match send(client, command).await {
        Reply::Created(id) => id,
        reply => panic!("expected the created thread, got {reply:?}"),
    }
}

async fn find(client: &mut Client<()>, kind: WireStartKind, query: &str) -> Reply {
    client
        .find_start_points(ProjectId::new(1), kind, query, ())
        .await
        .unwrap();
    reply(client).await
}

/// Wait (up to 60 s) for thread `id`'s worktree to be ready or fail.
async fn until_made(client: &mut Client<()>, id: ThreadId) -> WireThread {
    until_row(client, id, |_| true).await
}

/// Wait (up to 60 s) for thread `id`'s worktree to be ready or fail, and
/// its row to satisfy `done`.
async fn until_row(
    client: &mut Client<()>,
    id: ThreadId,
    done: impl Fn(&WireThread) -> bool,
) -> WireThread {
    let wait = async {
        loop {
            if let Incoming::Message(ServerMessage::ThreadUpserted { thread, .. }) =
                client.next_message().await.unwrap()
                && thread.thread_id == id
                && thread.worktree.as_ref().is_some_and(|worktree| {
                    !matches!(worktree.status, WireWorktreeStatus::Creating)
                })
                && done(&thread)
            {
                return *thread;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(60), wait)
        .await
        .unwrap_or_else(|_| panic!("thread {id:?}'s worktree was never made"))
}

fn ready_path(thread: &WireThread) -> PathBuf {
    match &thread.worktree.as_ref().unwrap().status {
        WireWorktreeStatus::Ready { path } => PathBuf::from(path),
        other => panic!("expected the worktree ready, got {other:?}"),
    }
}

/// An issue is found by its title and names its branch; a thread started
/// from it works on that branch from origin's latest `main`, fetched,
/// with the issue drafted as its first message.
#[tokio::test]
async fn a_thread_starts_from_an_issue_on_origins_latest_default_branch() {
    let folder = tempfile::tempdir().unwrap();
    let app = repositories(folder.path());
    let daemon = TestDaemon::start_with_github(github()).await;
    let mut client = connect(&daemon).await;
    project(&mut client, &app).await;

    assert_eq!(
        find(&mut client, WireStartKind::Issue, "csv").await,
        Reply::StartPoints {
            no_repository: false,
            base: Some("origin/main".into()),
            points: vec![WireStartPoint::Issue {
                number: 418,
                title: "CSV export breaks on emoji".into(),
                branch: "418-csv-export-breaks-on-emoji".into(),
            }],
        }
    );

    let issue = WireStartFrom::Issue {
        base: None,
        number: 418,
        title: "CSV export breaks on emoji".into(),
        seed: true,
    };
    let id = start(&mut client, issue).await;
    // The seed is its own event, right after the worktree's.
    let row = until_row(&mut client, id, |row| row.seed.is_some()).await;
    let path = ready_path(&row);
    assert_eq!(
        row.worktree.as_ref().unwrap().branch,
        "418-csv-export-breaks-on-emoji"
    );
    assert_eq!(
        git_out(&path, &["log", "-1", "--format=%s"]),
        "later on main",
        "from origin's latest, fetched"
    );
    assert_eq!(
        row.seed.as_deref(),
        Some(
            "Issue #418: CSV export breaks on emoji\n\
             https://github.com/acme/web/issues/418\n\n\
             Exports with 🎉 in a name fail."
        )
    );
}

/// A thread starts on a branch of its own from another base branch than
/// the default, as `origin` has it now; an issue's branch does too.
#[tokio::test]
async fn a_new_branch_starts_from_the_base_branch_picked() {
    let folder = tempfile::tempdir().unwrap();
    let app = repositories(folder.path());
    let daemon = TestDaemon::start_with_github(github()).await;
    let mut client = connect(&daemon).await;
    project(&mut client, &app).await;

    let base = WireStartFrom::BaseBranch {
        name: "fix-csv".into(),
    };
    let id = start(&mut client, base).await;
    let row = until_made(&mut client, id).await;
    let path = ready_path(&row);
    assert_eq!(
        row.worktree.as_ref().unwrap().branch,
        format!("oneiric/thread-{}", id.get()),
        "its own branch, not the base"
    );
    assert_eq!(
        git_out(&path, &["log", "-1", "--format=%s"]),
        "fix the csv export"
    );

    let issue = WireStartFrom::Issue {
        number: 418,
        title: "CSV export breaks on emoji".into(),
        seed: true,
        base: Some("fix-csv".into()),
    };
    let id = start(&mut client, issue).await;
    let row = until_made(&mut client, id).await;
    assert_eq!(
        git_out(&ready_path(&row), &["log", "-1", "--format=%s"]),
        "fix the csv export"
    );
}

/// A thread in the project's own checkout can start from an issue too: it
/// is read into the row's seed, with no worktree made.
#[tokio::test]
async fn an_issue_goes_before_the_first_message_in_the_projects_own_checkout() {
    let folder = tempfile::tempdir().unwrap();
    let app = repositories(folder.path());
    let daemon = TestDaemon::start_with_github(github()).await;
    let mut client = connect(&daemon).await;
    project(&mut client, &app).await;

    let command = WireCommand::CreateThread {
        setup: Default::default(),
        title: "CSV export breaks on emoji".into(),
        project_id: Some(ProjectId::new(1)),
        model: None,
        issue: Some(WireIssueRef {
            number: 418,
            title: "CSV export breaks on emoji".into(),
        }),
    };
    let Reply::Created(id) = send(&mut client, command).await else {
        panic!("the thread was not created");
    };
    let read = async {
        loop {
            if let Incoming::Message(ServerMessage::ThreadUpserted { thread, .. }) =
                client.next_message().await.unwrap()
                && thread.thread_id == id
                && thread.seed.is_some()
            {
                return *thread;
            }
        }
    };
    let row = tokio::time::timeout(Duration::from_secs(30), read)
        .await
        .expect("the issue is read");
    assert!(
        row.seed
            .as_deref()
            .unwrap()
            .ends_with("Exports with 🎉 in a name fail."),
        "{row:?}"
    );
    assert_eq!(row.worktree, None);
}

/// A pull request's worktree checks out its head branch tracking
/// origin's, so a push updates it; deleting the thread leaves the branch.
#[tokio::test]
async fn a_thread_starts_from_a_pull_requests_head_and_leaves_it_when_deleted() {
    let folder = tempfile::tempdir().unwrap();
    let app = repositories(folder.path());
    let gh = github();
    let daemon = TestDaemon::start_with_github(gh.clone()).await;
    let mut client = connect(&daemon).await;
    project(&mut client, &app).await;

    assert_eq!(
        find(&mut client, WireStartKind::PullRequest, "").await,
        Reply::StartPoints {
            no_repository: false,
            base: Some("origin/main".into()),
            points: vec![WireStartPoint::PullRequest {
                number: 131,
                title: "Fix the CSV export".into(),
                branch: "fix-csv".into(),
                from_fork: false,
            }],
        }
    );
    assert!(
        gh.lists()
            .iter()
            .any(|args| args.windows(2).any(|pair| pair == ["--repo", "acme/web"])),
        "{:?}",
        gh.lists()
    );

    let pull = WireStartFrom::PullRequest {
        number: 131,
        branch: "fix-csv".into(),
    };
    let id = start(&mut client, pull).await;
    let row = until_made(&mut client, id).await;
    let path = ready_path(&row);
    assert_eq!(row.seed, None);
    assert_eq!(
        git_out(&path, &["log", "-1", "--format=%s"]),
        "fix the csv export"
    );
    assert_eq!(
        git_out(&path, &["rev-parse", "--abbrev-ref", "@{upstream}"]),
        "origin/fix-csv"
    );

    let delete = WireCommand::DeleteThread { thread_id: id };
    assert_eq!(send(&mut client, delete).await, Reply::Accepted);
    let gone = async {
        while path.exists() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(30), gone)
        .await
        .expect("the worktree is removed");
    assert_eq!(
        git_out(&app, &["branch", "--list", "fix-csv"]),
        "fix-csv",
        "the pull request's branch stays"
    );
}

/// Branches are the project's own and origin's others; an unknown
/// project is refused.
#[tokio::test]
async fn branches_are_listed_and_an_unknown_project_is_refused() {
    let folder = tempfile::tempdir().unwrap();
    let app = repositories(folder.path());
    let daemon = TestDaemon::start_with_github(github()).await;
    let mut client = connect(&daemon).await;
    project(&mut client, &app).await;

    let Reply::StartPoints { points, .. } = find(&mut client, WireStartKind::Branch, "").await
    else {
        panic!("expected start points");
    };
    // Each with the commit it is at.
    let branch = |wanted: &str| {
        points.iter().find_map(|point| match point {
            WireStartPoint::Branch {
                name,
                local,
                commit,
            } if name == wanted => Some((*local, commit.clone().unwrap())),
            _ => None,
        })
    };
    let (local, commit) = branch("main").unwrap();
    assert!(local);
    assert!(!commit.author.is_empty() && commit.committed_at_ms > 0);
    assert!(!branch("fix-csv").unwrap().0, "only origin has it");

    client
        .find_start_points(ProjectId::new(9), WireStartKind::Branch, "", ())
        .await
        .unwrap();
    assert_eq!(
        reply(&mut client).await,
        Reply::Rejected("There is no such project.".into())
    );
}

/// A project whose folder has no git says so, for the client to offer no
/// worktree and no issue.
#[tokio::test]
async fn a_project_with_no_git_has_nothing_to_start_from() {
    let folder = tempfile::tempdir().unwrap();
    let daemon = TestDaemon::start_with_github(github()).await;
    let mut client = connect(&daemon).await;
    project(&mut client, folder.path()).await;
    for kind in [WireStartKind::Branch, WireStartKind::Issue] {
        assert_eq!(
            find(&mut client, kind, "").await,
            Reply::StartPoints {
                no_repository: true,
                base: None,
                points: Vec::new(),
            }
        );
    }
}

/// An issue's branch that is there already is the user's: the thread's
/// worktree fails, and deleting the thread leaves the branch.
#[tokio::test]
async fn an_issues_branch_that_was_there_is_refused_and_never_deleted() {
    let folder = tempfile::tempdir().unwrap();
    let app = repositories(folder.path());
    git(&app, &["branch", "418-csv-export-breaks-on-emoji"]);
    let daemon = TestDaemon::start_with_github(github()).await;
    let mut client = connect(&daemon).await;
    project(&mut client, &app).await;
    let issue = WireStartFrom::Issue {
        number: 418,
        title: "CSV export breaks on emoji".into(),
        seed: true,
        base: None,
    };
    let id = start(&mut client, issue).await;
    let row = until_made(&mut client, id).await;
    assert!(
        matches!(&row.worktree.as_ref().unwrap().status, WireWorktreeStatus::Failed { message, .. }
            if message.contains("already exists")),
        "{row:?}"
    );
    let delete = WireCommand::DeleteThread { thread_id: id };
    assert_eq!(send(&mut client, delete).await, Reply::Accepted);
    // Fetching for another worktree gives the removal time to run.
    let other = start(&mut client, WireStartFrom::DefaultBranch).await;
    until_made(&mut client, other).await;
    assert_eq!(
        git_out(&app, &["branch", "--list", "418-*"]),
        "418-csv-export-breaks-on-emoji"
    );
}

/// With no `origin`, a new branch starts from what is checked out, and the
/// client is told so.
#[tokio::test]
async fn with_no_origin_the_default_base_is_what_is_checked_out() {
    let folder = tempfile::tempdir().unwrap();
    let app = repositories(folder.path());
    git(&app, &["remote", "remove", "origin"]);
    git(&app, &["switch", "-q", "-c", "mine"]);
    commit(&app, "mine.txt", "my work");
    let daemon = TestDaemon::start_with_github(github()).await;
    let mut client = connect(&daemon).await;
    project(&mut client, &app).await;
    let Reply::StartPoints { base, .. } = find(&mut client, WireStartKind::Branch, "").await else {
        panic!("expected start points");
    };
    assert_eq!(base.as_deref(), Some("mine"));
    let id = start(&mut client, WireStartFrom::DefaultBranch).await;
    let row = until_made(&mut client, id).await;
    assert_eq!(
        git_out(&ready_path(&row), &["log", "-1", "--format=%s"]),
        "my work"
    );
}
