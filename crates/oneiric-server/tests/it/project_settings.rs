//! Projects' settings end to end (ADR 0028): what the settings file
//! overrides for a project's folder reaches what runs in the project's
//! threads (their `claude`, a new worktree's setup script), as it starts
//! and while it runs, and nothing else.

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::time::Duration;

use oneiric_client::{Client, Incoming, Reply, Resume};
use oneiric_core::{Event, TurnOutcome};
use oneiric_process::{Spawn, resolve_program};
use oneiric_protocol::{ProjectId, ServerMessage, ThreadId, WireCommand};
use oneiric_server::test_support::{FakeClaude, PermissionMode, Recorded, TestDaemon};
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

/// Send `command` and wait for its reply, skipping rows.
async fn send(client: &mut Client<()>, command: WireCommand) -> Reply {
    client.send_command(command, ()).await.unwrap();
    loop {
        if let Incoming::Reply((), reply) = client.next_message().await.unwrap() {
            return reply;
        }
    }
}

/// Make `root` [`PROJECT`].
async fn project(client: &mut Client<()>, root: &Path) {
    let project = WireCommand::CreateProject {
        root: root.to_str().unwrap().to_owned(),
        name: None,
    };
    assert_eq!(send(client, project).await, Reply::Accepted);
}

async fn thread(client: &mut Client<()>, project_id: Option<ProjectId>) -> ThreadId {
    let thread = WireCommand::CreateThread {
        setup: Default::default(),
        issue: None,
        model: None,
        title: "t".into(),
        project_id,
    };
    match send(client, thread).await {
        Reply::Created(id) => id,
        reply => panic!("expected the created thread, got {reply:?}"),
    }
}

async fn say(client: &mut Client<()>, thread_id: ThreadId, text: &str) {
    let message = WireCommand::SendMessage {
        attachments: Vec::new(),
        thread_id,
        text: text.into(),
    };
    assert_eq!(send(client, message).await, Reply::Accepted);
}

/// Write the settings file as `user` with `overrides` for `root`, and wait
/// until the daemon has them.
async fn settings(daemon: &TestDaemon, user: Value, root: &Path, overrides: Value) {
    // As a person may write it: slashes the other way.
    let folder = root.to_str().unwrap().replace('\\', "/");
    let mut file = user;
    file["projects"] = json!({ folder: overrides });
    let expected = oneiric_settings::parse(&file.to_string());
    std::fs::write(daemon.settings_file(), file.to_string()).unwrap();
    let mut client = connect(daemon).await;
    client.watch_settings().await.unwrap();
    let wait = async {
        loop {
            if let Incoming::Message(ServerMessage::Settings { version, .. }) =
                client.next_message().await.unwrap()
                && version == expected.version
            {
                return;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), wait)
        .await
        .unwrap();
}

/// Wait (up to 30 s) until `count` turns have ended, well.
async fn until_turns_ended(daemon: &TestDaemon, count: usize) {
    let ended = || {
        let events = daemon.events().into_iter();
        let ends = events.filter_map(|event| match event {
            Event::TurnEnded { outcome, .. } => Some(outcome),
            _ => None,
        });
        ends.collect::<Vec<_>>()
    };
    let wait = async {
        while ended().len() < count {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(30), wait)
        .await
        .unwrap();
    assert_eq!(ended(), vec![TurnOutcome::Completed; count]);
}

const HELLO: &str = "Reply with exactly the word: hello";

#[tokio::test]
async fn a_threads_claude_starts_as_its_project_has_it() {
    let folder = tempfile::tempdir().unwrap();
    let claude = FakeClaude::playing([
        Recorded::new("2.1.352", "plain-turn", 0),
        Recorded::new("2.1.352", "plain-turn", 0),
    ]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude.clone()).await;
    let mut client = connect(&daemon).await;
    project(&mut client, folder.path()).await;
    settings(
        &daemon,
        json!({
            "providers": { "claude": { "model": "haiku", "permissionMode": "plan" } },
            "terminal": { "env": { "A": "user", "B": "user" } },
        }),
        folder.path(),
        json!({
            "providers": { "claude": { "model": "opus", "autoResume": false } },
            "terminal": { "env": { "B": "project" } },
        }),
    )
    .await;

    let inside = thread(&mut client, Some(PROJECT)).await;
    say(&mut client, inside, HELLO).await;
    until_turns_ended(&daemon, 1).await;
    let outside = thread(&mut client, None).await;
    say(&mut client, outside, HELLO).await;
    until_turns_ended(&daemon, 2).await;

    let launches = claude.launches();
    let started: Vec<_> = launches
        .iter()
        .map(|run| (run.model.as_deref(), run.auto_resume, run.permission_mode))
        .collect();
    assert_eq!(
        started,
        [
            // Its own, but for the mode, which is the user's.
            (Some("opus"), Some(false), PermissionMode::Plan),
            (Some("haiku"), Some(true), PermissionMode::Plan),
        ]
    );
    let variable = |run: usize, name: &str| {
        let variables = &launches[run].variables;
        let found = variables.iter().rfind(|(found, _)| found == name);
        found.map(|(_, value)| value.clone())
    };
    assert_eq!(variable(0, "A").as_deref(), Some("user"));
    assert_eq!(variable(0, "B").as_deref(), Some("project"));
    assert_eq!(variable(1, "B").as_deref(), Some("user"));
}

/// As the user's own setting does, a project's reaches a `claude` that
/// already runs.
#[tokio::test]
async fn a_projects_changed_model_reaches_a_running_claude() {
    let folder = tempfile::tempdir().unwrap();
    let claude = FakeClaude::playing([Recorded::new("synthetic", "set-model-when-idle", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude.clone()).await;
    let mut client = connect(&daemon).await;
    project(&mut client, folder.path()).await;
    let id = thread(&mut client, Some(PROJECT)).await;
    say(&mut client, id, "Reply with exactly the word: one").await;
    until_turns_ended(&daemon, 1).await;
    settings(
        &daemon,
        json!({ "providers": { "claude": { "model": "haiku" } } }),
        folder.path(),
        json!({ "providers": { "claude": { "model": "sonnet" } } }),
    )
    .await;
    // The recording goes on only once it is sent `set_model` with sonnet.
    say(&mut client, id, "Reply with exactly the word: two").await;
    until_turns_ended(&daemon, 2).await;
    assert_eq!(claude.launches().len(), 1);
}

/// Auto-compact is Claude's own, told as it starts and, once it changes, to
/// a `claude` that already runs, each project's as its settings say.
#[tokio::test]
async fn auto_compact_is_told_at_start_and_as_it_changes() {
    let folder = tempfile::tempdir().unwrap();
    let claude = FakeClaude::playing([Recorded::new("synthetic", "set-model-when-idle", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude.clone()).await;
    let mut client = connect(&daemon).await;
    project(&mut client, folder.path()).await;
    let id = thread(&mut client, Some(PROJECT)).await;
    say(&mut client, id, "Reply with exactly the word: one").await;
    until_turns_ended(&daemon, 1).await;
    assert_eq!(claude.launches()[0].auto_compact, Some(true));

    settings(
        &daemon,
        json!({}),
        folder.path(),
        json!({ "providers": { "claude": { "autoCompact": false } } }),
    )
    .await;
    let told =
        json!({ "subtype": "apply_flag_settings", "settings": { "autoCompactEnabled": false } });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !claude.written().iter().any(|line| line["request"] == told) {
        assert!(std::time::Instant::now() < deadline, "claude was not told");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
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

/// The setup script is the project's for a worktree the user asks for and
/// for the threads `claude` creates from there.
#[tokio::test]
async fn a_new_worktree_runs_its_projects_setup_script() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "test@example.com"]);
    git(root, &["config", "user.name", "Test"]);
    git(root, &["commit", "-q", "--allow-empty", "-m", "first"]);
    let claude = FakeClaude::playing([
        Recorded::new("2.1.352", "create-threads", 0),
        Recorded::new("2.1.352", "plain-turn", 0),
        Recorded::new("2.1.352", "plain-turn", 0),
    ]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude).await;
    let mut client = connect(&daemon).await;
    project(&mut client, root).await;
    settings(
        &daemon,
        json!({ "git": { "setupScript": "echo user" } }),
        root,
        json!({ "git": { "setupScript": "echo project" } }),
    )
    .await;
    let create = WireCommand::CreateThreadInWorktree {
        setup: Default::default(),
        model: None,
        title: "t".into(),
        project_id: PROJECT,
        start: None,
    };
    let Reply::Created(id) = send(&mut client, create).await else {
        panic!("the thread was not created");
    };
    say(&mut client, id, "create two threads").await;
    until_turns_ended(&daemon, 3).await;
    let scripts: Vec<Option<String>> = daemon
        .events()
        .into_iter()
        .filter_map(|event| match event {
            Event::WorktreeRequested { setup_script, .. } => Some(setup_script),
            _ => None,
        })
        .collect();
    assert_eq!(scripts, vec![Some("echo project".to_owned()); 3]);
}
