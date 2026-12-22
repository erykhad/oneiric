//! Threads' pull requests end to end (ADR 0020): a real daemon in-process,
//! a client speaking the protocol, the user's real `git` reading
//! repositories in temporary folders, and a fake `gh` answering as the
//! real one does (`oneiric_github::testing::FakeGh`), so GitHub is never
//! called.

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use oneiric_client::{Client, Incoming, Reply, Resume};
use oneiric_process::{Spawn, resolve_program};
use oneiric_protocol::github::{
    WireChecks, WireGhCli, WireGhSignIn, WireGithub, WirePullRequestState,
};
use oneiric_protocol::{ProjectId, ServerMessage, ThreadId, WireCommand};
use oneiric_server::test_support::{
    Checks, FAKE_GITHUB_INTERVAL, FakeGh, PrState, PullRequest, TestDaemon,
};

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

/// A repository at `<folder>/<name>` with one commit on `main`, `origin`
/// at `remote`, and `branch` checked out.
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

/// Make `root` project `project` and start a thread in it.
async fn thread_in(client: &mut Client<()>, root: &Path, project: u64) -> ThreadId {
    let command = WireCommand::CreateProject {
        root: root.to_str().unwrap().to_owned(),
        name: None,
    };
    assert_eq!(send(client, command).await, Reply::Accepted);
    let thread = WireCommand::CreateThread {
        setup: Default::default(),
        issue: None,
        model: None,
        title: "t".into(),
        project_id: Some(ProjectId::new(project)),
    };
    match send(client, thread).await {
        Reply::Created(id) => id,
        reply => panic!("expected the created thread, got {reply:?}"),
    }
}

/// Wait (up to 30 s) for a `github` message that satisfies `done`.
async fn until_github(client: &mut Client<()>, done: impl Fn(&WireGithub) -> bool) -> WireGithub {
    let wait = async {
        loop {
            if let Incoming::Message(ServerMessage::Github(github)) =
                client.next_message().await.unwrap()
                && done(&github)
            {
                return github;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(30), wait)
        .await
        .unwrap_or_else(|_| panic!("GitHub never got there"))
}

fn pull(number: u64, state: PrState, checks: Option<Checks>) -> PullRequest {
    PullRequest {
        number,
        title: format!("PR {number}"),
        url: format!("https://github.com/octo/app/pull/{number}"),
        state,
        review: None,
        checks,
        base_branch: "main".into(),
    }
}

#[tokio::test]
async fn every_threads_pull_request_comes_from_one_query_and_follows_github() {
    let folder = tempfile::tempdir().unwrap();
    let app = repository(
        folder.path(),
        "app",
        "git@github.com:octo/app.git",
        "eng-412",
    );
    let site = repository(
        folder.path(),
        "site",
        "https://github.com/octo/site",
        "fix-nav",
    );
    let gh = FakeGh::signed_in("octocat");
    gh.set_pull_request(
        "octo",
        "app",
        "eng-412",
        Some(pull(131, PrState::Open, Some(Checks::Failing))),
    );
    gh.set_pull_request(
        "octo",
        "site",
        "fix-nav",
        Some(pull(126, PrState::Merged, Some(Checks::Passing))),
    );
    let daemon = TestDaemon::start_with_github(gh.clone()).await;
    let mut client = connect(&daemon).await;
    let in_app = thread_in(&mut client, &app, 1).await;
    let in_site = thread_in(&mut client, &site, 2).await;

    client.watch_github().await.unwrap();
    let github = until_github(&mut client, |github| github.pull_requests.len() == 2).await;
    assert_eq!(
        github.cli,
        WireGhCli::Found {
            path: github_path(&github),
            version: Some("2.106.0".into()),
            sign_in: WireGhSignIn::SignedIn {
                login: "octocat".into()
            },
        }
    );
    let of = |github: &WireGithub, id: ThreadId| {
        github
            .pull_requests
            .iter()
            .find(|pull| pull.thread_id == id)
            .map(|pull| pull.pull_request.clone())
            .unwrap()
    };
    let in_app_pull = of(&github, in_app);
    assert_eq!(
        (
            in_app_pull.number,
            in_app_pull.state,
            in_app_pull.checks,
            in_app_pull.head_branch.as_str()
        ),
        (
            131,
            WirePullRequestState::Open,
            Some(WireChecks::Failing),
            "eng-412"
        )
    );
    assert_eq!(of(&github, in_site).state, WirePullRequestState::Merged);
    assert_eq!(gh.queries(), 1, "two repositories, one query");

    // GitHub changes; the next round, a moment later, sees it.
    gh.set_pull_request(
        "octo",
        "app",
        "eng-412",
        Some(pull(131, PrState::Open, Some(Checks::Passing))),
    );
    let github = until_github(&mut client, |github| {
        github.pull_requests.iter().any(|pull| {
            pull.pull_request.checks == Some(WireChecks::Passing) && pull.pull_request.number == 131
        })
    })
    .await;
    assert!(!github.stale);

    // Asked for, a round runs at once, saying so first.
    gh.set_pull_request("octo", "site", "fix-nav", None);
    client.refresh_pull_requests().await.unwrap();
    until_github(&mut client, |github| github.checking).await;
    let github = until_github(&mut client, |github| {
        !github.checking && github.pull_requests.len() == 1
    })
    .await;
    assert_eq!(github.pull_requests[0].thread_id, in_app);
}

/// The path the fake `gh` says it is at.
fn github_path(github: &WireGithub) -> String {
    match &github.cli {
        WireGhCli::Found { path, .. } => path.clone(),
        other => panic!("expected gh to be found, got {other:?}"),
    }
}

#[tokio::test]
async fn nothing_is_asked_of_github_while_nobody_watches() {
    let folder = tempfile::tempdir().unwrap();
    let app = repository(
        folder.path(),
        "app",
        "https://github.com/octo/app",
        "eng-412",
    );
    let gh = FakeGh::signed_in("octocat");
    let daemon = TestDaemon::start_with_github(gh.clone()).await;
    let mut client = connect(&daemon).await;
    thread_in(&mut client, &app, 1).await;
    tokio::time::sleep(FAKE_GITHUB_INTERVAL * 5).await;
    assert_eq!(gh.queries(), 0);

    client.watch_github().await.unwrap();
    until_github(&mut client, |github| github.read_at_ms.is_some()).await;
    drop(client);
    // A round may have been running as the client left (its git calls
    // take a while on a busy machine), and the daemon notices the closed
    // connection on its next read.
    tokio::time::sleep(Duration::from_secs(3)).await;
    let after = gh.queries();
    tokio::time::sleep(FAKE_GITHUB_INTERVAL * 5).await;
    assert_eq!(gh.queries(), after, "no rounds with nobody watching");
}

#[tokio::test]
async fn a_signed_out_gh_says_so_and_queries_nothing() {
    let folder = tempfile::tempdir().unwrap();
    let app = repository(
        folder.path(),
        "app",
        "https://github.com/octo/app",
        "eng-412",
    );
    let gh = FakeGh::signed_out();
    let daemon = TestDaemon::start_with_github(gh.clone()).await;
    let mut client = connect(&daemon).await;
    thread_in(&mut client, &app, 1).await;
    client.watch_github().await.unwrap();
    let github = until_github(&mut client, |github| github.checked_at_ms.is_some()).await;
    assert!(matches!(
        github.cli,
        WireGhCli::Found {
            sign_in: WireGhSignIn::SignedOut,
            ..
        }
    ));
    assert!(github.pull_requests.is_empty());

    // Signing in shows at once when the user checks again.
    gh.set_login(Some("octocat"));
    gh.set_pull_request(
        "octo",
        "app",
        "eng-412",
        Some(pull(7, PrState::Draft, None)),
    );
    client.check_providers().await.unwrap();
    let github = until_github(&mut client, |github| !github.pull_requests.is_empty()).await;
    assert_eq!(
        github.pull_requests[0].pull_request.state,
        WirePullRequestState::Draft
    );
}

/// While `gh` is not signed in, every round asks it again (no GraphQL
/// points), so signing in in a terminal shows without a click.
#[tokio::test]
async fn signing_in_shows_on_the_next_round_without_asking() {
    let folder = tempfile::tempdir().unwrap();
    let app = repository(
        folder.path(),
        "app",
        "https://github.com/octo/app",
        "eng-412",
    );
    let gh = FakeGh::signed_out();
    let daemon = TestDaemon::start_with_github(gh.clone()).await;
    let mut client = connect(&daemon).await;
    thread_in(&mut client, &app, 1).await;
    client.watch_github().await.unwrap();
    until_github(&mut client, |github| github.checked_at_ms.is_some()).await;

    gh.set_login(Some("octocat"));
    gh.set_pull_request("octo", "app", "eng-412", Some(pull(7, PrState::Open, None)));
    let github = until_github(&mut client, |github| !github.pull_requests.is_empty()).await;
    assert!(matches!(
        github.cli,
        WireGhCli::Found {
            sign_in: WireGhSignIn::SignedIn { .. },
            ..
        }
    ));
}

#[tokio::test]
async fn a_failed_query_keeps_the_last_pull_requests_as_stale() {
    let folder = tempfile::tempdir().unwrap();
    let app = repository(
        folder.path(),
        "app",
        "https://github.com/octo/app",
        "eng-412",
    );
    let gh = FakeGh::signed_in("octocat");
    gh.set_pull_request(
        "octo",
        "app",
        "eng-412",
        Some(pull(131, PrState::Open, None)),
    );
    let daemon = TestDaemon::start_with_github(gh.clone()).await;
    let mut client = connect(&daemon).await;
    thread_in(&mut client, &app, 1).await;
    client.watch_github().await.unwrap();
    until_github(&mut client, |github| !github.pull_requests.is_empty()).await;

    gh.set_failing(Some("error connecting to api.github.com"));
    let github = until_github(&mut client, |github| github.stale).await;
    assert_eq!(github.pull_requests.len(), 1);
    assert_eq!(
        github.problem.as_deref(),
        Some("error connecting to api.github.com")
    );
}

#[tokio::test]
async fn without_gh_the_daemon_says_it_is_missing() {
    let daemon = TestDaemon::start().await;
    let mut client = connect(&daemon).await;
    client.watch_github().await.unwrap();
    let github = until_github(&mut client, |github| github.checked_at_ms.is_some()).await;
    assert!(
        matches!(github.cli, WireGhCli::Missing { .. }),
        "{github:?}"
    );
}

/// The user's `git` is checked with `gh`, for the settings window's
/// Source Control section; the tests' machine has one on `PATH`.
#[tokio::test]
async fn the_users_git_is_checked_with_gh() {
    let daemon = TestDaemon::start().await;
    let mut client = connect(&daemon).await;
    client.watch_github().await.unwrap();
    let github = until_github(&mut client, |github| github.checked_at_ms.is_some()).await;
    match &github.git {
        oneiric_protocol::git::WireGitProgram::Found {
            path,
            version: Some(version),
        } => {
            assert!(std::path::Path::new(path).is_absolute(), "{path}");
            assert!(
                version.starts_with(|c: char| c.is_ascii_digit()),
                "{version}"
            );
        }
        other => panic!("git not found: {other:?}"),
    }
}
