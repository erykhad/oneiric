//! `git.autoFetch` and `git.fallbackBranchName` end to end (ADR 0031): a
//! real daemon in-process, a client speaking the protocol, and the user's
//! real `git` with a bare `origin` in a temporary folder. A second of the
//! interval lasts [`FAKE_FETCH_SECOND`] there.
//!
//! [`FAKE_FETCH_SECOND`]: oneiric_server::test_support::FAKE_FETCH_SECOND

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use oneiric_client::{Client, Incoming, Reply, Resume};
use oneiric_core::Event;
use oneiric_process::{Spawn, resolve_program};
use oneiric_protocol::git::{WireGitAction, WireGitStatus, WireRepoStatus};
use oneiric_protocol::start::{WireStartFrom, WireStartKind};
use oneiric_protocol::{ProjectId, ServerMessage, ThreadId, WireCommand};
use oneiric_server::test_support::TestDaemon;
use serde_json::{Value, json};

const PROJECT: ProjectId = ProjectId::new(1);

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

/// The first message `pick` takes, within a minute.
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
    tokio::time::timeout(Duration::from_secs(60), wait)
        .await
        .unwrap_or_else(|_| panic!("it never came"))
}

/// The next status of `thread`'s repository that satisfies `done`.
async fn until_status(
    client: &mut Client<()>,
    thread: ThreadId,
    done: impl Fn(&WireRepoStatus) -> bool,
) -> WireRepoStatus {
    until(client, |message| match message {
        ServerMessage::GitStatus {
            thread_id,
            status: WireGitStatus::Repository(repo),
        } if thread_id == thread && done(&repo) => Some(repo),
        _ => None,
    })
    .await
}

fn git(dir: &Path, args: &[&str]) -> String {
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

fn commit(dir: &Path, subject: &str) {
    git(dir, &["commit", "-q", "--allow-empty", "-m", subject]);
}

/// A bare `origin.git` with `main` and `develop`, `seed`, which pushes to
/// it, and the project `app`, a clone of it.
fn repositories(folder: &Path) -> (PathBuf, PathBuf) {
    git(
        folder,
        &["init", "-q", "--bare", "-b", "main", "origin.git"],
    );
    git(folder, &["init", "-q", "-b", "main", "seed"]);
    let (seed, app) = (folder.join("seed"), folder.join("app"));
    let identity = |dir: &Path| {
        git(dir, &["config", "user.email", "test@example.com"]);
        git(dir, &["config", "user.name", "Test"]);
    };
    identity(&seed);
    commit(&seed, "first");
    git(&seed, &["remote", "add", "origin", "../origin.git"]);
    git(&seed, &["push", "-q", "origin", "main"]);
    git(&seed, &["switch", "-q", "-c", "develop"]);
    commit(&seed, "on develop");
    git(&seed, &["push", "-q", "origin", "develop"]);
    git(&seed, &["switch", "-q", "main"]);
    git(folder, &["clone", "-q", "origin.git", "app"]);
    identity(&app);
    (app, seed)
}

/// Make `root` [`PROJECT`] and start a thread in it, in a worktree from
/// `start` if given.
async fn thread_in(client: &mut Client<()>, root: &Path, start: Option<WireStartFrom>) -> ThreadId {
    let project = WireCommand::CreateProject {
        root: root.to_str().unwrap().to_owned(),
        name: None,
    };
    let made = send(client, project).await;
    assert!(matches!(made, Reply::Accepted | Reply::Rejected(_)));
    let thread = match start {
        Some(start) => WireCommand::CreateThreadInWorktree {
            setup: Default::default(),
            model: None,
            title: "t".into(),
            project_id: PROJECT,
            start: Some(start),
        },
        None => WireCommand::CreateThread {
            setup: Default::default(),
            issue: None,
            model: None,
            title: "t".into(),
            project_id: Some(PROJECT),
        },
    };
    match send(client, thread).await {
        Reply::Created(id) => id,
        reply => panic!("expected the created thread, got {reply:?}"),
    }
}

fn write_settings(daemon: &TestDaemon, settings: &Value) {
    std::fs::write(daemon.settings_file(), settings.to_string()).unwrap();
}

/// What someone else pushes shows without anyone pressing Fetch, once the
/// setting is on, and nothing about it is in the thread's history.
#[tokio::test]
async fn what_others_push_shows_by_itself_once_auto_fetch_is_on() {
    let folder = tempfile::tempdir().unwrap();
    let (app, seed) = repositories(folder.path());
    let daemon = TestDaemon::start_on_disk().await;
    let mut client = connect(&daemon).await;
    let id = thread_in(&mut client, &app, None).await;
    client.watch_transcript(Some(id)).await.unwrap();
    let status = until_status(&mut client, id, |_| true).await;
    assert_eq!(status.upstream.unwrap().behind, 0);

    commit(&seed, "second");
    git(&seed, &["push", "-q", "origin", "main"]);
    write_settings(&daemon, &json!({ "git": { "autoFetch": true } }));
    let behind = |commits: u32| {
        move |status: &WireRepoStatus| {
            let upstream = status.upstream.as_ref();
            upstream.is_some_and(|upstream| upstream.behind == commits)
        }
    };
    until_status(&mut client, id, behind(1)).await;
    // And again, an interval later.
    commit(&seed, "third");
    git(&seed, &["push", "-q", "origin", "main"]);
    until_status(&mut client, id, behind(2)).await;
    let started = |event: &Event| matches!(event, Event::GitActionStarted { .. });
    assert!(!daemon.events().iter().any(started), "no git action");
}

/// While its remote is gone a repository's status still comes, with no
/// word of it; pressing Fetch says what is wrong.
#[tokio::test]
async fn only_the_fetch_button_reports_a_remote_that_is_gone() {
    let folder = tempfile::tempdir().unwrap();
    let (app, _) = repositories(folder.path());
    git(&app, &["remote", "set-url", "origin", "../gone.git"]);
    let daemon = TestDaemon::start_on_disk().await;
    let settings = json!({ "git": { "autoFetch": true, "autoFetchInterval": 15 } });
    write_settings(&daemon, &settings);
    daemon
        .until_settings(|settings| settings.git.auto_fetch)
        .await;
    let mut client = connect(&daemon).await;
    let id = thread_in(&mut client, &app, None).await;
    client.watch_transcript(Some(id)).await.unwrap();
    until_status(&mut client, id, |_| true).await;
    client.refresh_git_status().await.unwrap();
    until_status(&mut client, id, |status| status.has_remote).await;

    let fetch = WireCommand::RunGitAction {
        thread_id: id,
        action: WireGitAction::Fetch,
        message: None,
        new_branch: false,
    };
    assert_eq!(send(&mut client, fetch).await, Reply::Accepted);
    until(&mut client, |message| match message {
        ServerMessage::ThreadUpserted { thread, .. } if thread.git.is_some() => {
            daemon.events().into_iter().find_map(|event| match event {
                Event::GitActionEnded { failure, .. } => failure,
                _ => None,
            })
        }
        _ => None,
    })
    .await;
}

/// Where `origin` names no default branch, the project's fallback is it
/// everywhere: in the status (as soon as the setting changes), among what
/// changes are compared with, and for a new worktree.
#[tokio::test]
async fn the_fallback_is_the_default_branch_everywhere() {
    let folder = tempfile::tempdir().unwrap();
    let (app, _) = repositories(folder.path());
    git(&app, &["remote", "set-head", "origin", "--delete"]);
    // It cannot say either, when it is asked.
    git(
        &folder.path().join("origin.git"),
        &["symbolic-ref", "HEAD", "refs/heads/none"],
    );
    let daemon = TestDaemon::start_on_disk().await;
    let mut client = connect(&daemon).await;
    let id = thread_in(&mut client, &app, None).await;
    client.watch_transcript(Some(id)).await.unwrap();
    let status = until_status(&mut client, id, |_| true).await;
    assert_eq!(status.default_branch.as_deref(), Some("main"));

    let mut projects = serde_json::Map::new();
    projects.insert(
        app.to_str().unwrap().to_owned(),
        json!({ "git": { "fallbackBranchName": "develop" } }),
    );
    write_settings(&daemon, &json!({ "projects": projects }));
    until_status(&mut client, id, |status| {
        status.default_branch.as_deref() == Some("develop")
    })
    .await;

    client.read_change_sources(id).await.unwrap();
    let sources = until(&mut client, |message| match message {
        ServerMessage::ChangeSources { sources, .. } => Some(sources),
        _ => None,
    })
    .await;
    assert_eq!(sources.branches[0], "origin/develop");

    client
        .find_start_points(PROJECT, WireStartKind::Branch, "", ())
        .await
        .unwrap();
    let Reply::StartPoints { base, .. } = reply(&mut client).await else {
        panic!("no start points");
    };
    assert_eq!(base.as_deref(), Some("origin/develop"));

    let from_default = Some(WireStartFrom::DefaultBranch);
    let made = thread_in(&mut client, &app, from_default).await;
    client.watch_transcript(Some(made)).await.unwrap();
    let own = format!("oneiric/thread-{}", made.get());
    let status = until_status(&mut client, made, |status| {
        status.branch.as_deref() == Some(own.as_str())
    })
    .await;
    assert_eq!(status.last_commit.unwrap().subject, "on develop");
}
