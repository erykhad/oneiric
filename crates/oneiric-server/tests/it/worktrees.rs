//! A thread's own worktree end to end: a real daemon in-process, a client
//! speaking the protocol, the user's real `git` making the worktree of a
//! repository in a temporary folder (`oneiric_server::DaemonExecutor`),
//! and a fake `claude` playing the 2.1.352 recordings in it. Deleting the
//! thread removes the worktree and its branch; archiving keeps them. Its
//! setup shows as steps, and a step that failed runs again on retry.

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use oneiric_client::{Client, Incoming, Reply, Resume};
use oneiric_process::{Spawn, resolve_program};
use oneiric_protocol::{
    ProjectId, ServerMessage, ThreadId, WireCommand, WireSetupStepKind, WireSetupStepState,
    WireThread, WireThreadStatus, WireWorktreeSetup, WireWorktreeStatus,
};
use oneiric_server::test_support::{FakeClaude, Recorded, TestDaemon};

const VERSION: &str = "2.1.352";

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

/// Send `command` and wait for its reply, skipping rows.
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

/// A repository with one commit on `main` and an ignored `.env` that its
/// `.worktreeinclude` names, at `<folder>/app`.
fn repository(folder: &Path) -> PathBuf {
    let root = folder.join("app");
    std::fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["config", "user.email", "test@example.com"]);
    git(&root, &["config", "user.name", "Test"]);
    std::fs::write(root.join("README.md"), "hello").unwrap();
    std::fs::write(root.join(".gitignore"), ".env\n").unwrap();
    std::fs::write(root.join(".worktreeinclude"), ".env\n").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "first"]);
    std::fs::write(root.join(".env"), "KEY=1").unwrap();
    root
}

/// Make `root` project 1 and start thread `title` in a worktree of it.
async fn thread_in_worktree(client: &mut Client<()>, root: &Path) -> ThreadId {
    let project = WireCommand::CreateProject {
        root: root.to_str().unwrap().to_owned(),
        name: None,
    };
    assert_eq!(send(client, project).await, Reply::Accepted);
    let thread = WireCommand::CreateThreadInWorktree {
        setup: Default::default(),
        model: None,
        title: "t".into(),
        project_id: ProjectId::new(1),
        start: None,
    };
    match send(client, thread).await {
        Reply::Created(id) => id,
        reply => panic!("expected the created thread, got {reply:?}"),
    }
}

/// Wait (up to 30 s) for thread `id`'s row to satisfy `done`, and return it.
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
                && done(&thread)
            {
                return *thread;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(30), wait)
        .await
        .unwrap_or_else(|_| panic!("thread {id:?} never got there"))
}

fn ready_path(thread: &WireThread) -> Option<&str> {
    match &thread.worktree.as_ref()?.status {
        WireWorktreeStatus::Ready { path } => Some(path),
        _ => None,
    }
}

/// A message sent while the worktree is made waits, then runs there: the
/// worktree is on its own branch, outside the repository, with `.env`
/// copied in, and `claude` starts in it.
#[tokio::test]
async fn a_thread_in_a_worktree_runs_its_turns_there() {
    let folder = tempfile::tempdir().unwrap();
    let root = repository(folder.path());
    let claude = FakeClaude::playing([Recorded::new(VERSION, "plain-turn", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude.clone()).await;
    let mut client = connect(&daemon).await;
    let id = thread_in_worktree(&mut client, &root).await;
    let hello = WireCommand::SendMessage {
        attachments: Vec::new(),
        thread_id: id,
        text: "Reply with exactly the word: hello".into(),
    };
    assert_eq!(send(&mut client, hello).await, Reply::Accepted);

    let row = until_row(&mut client, id, |row| ready_path(row).is_some()).await;
    let worktree = row.worktree.as_ref().unwrap();
    assert_eq!(worktree.branch, format!("oneiric/thread-{}", id.get()));
    let path = PathBuf::from(ready_path(&row).unwrap());
    assert!(
        !path.starts_with(&root),
        "{} is inside the repository",
        path.display()
    );
    assert_eq!(
        std::fs::read_to_string(path.join("README.md")).unwrap(),
        "hello"
    );
    assert_eq!(std::fs::read_to_string(path.join(".env")).unwrap(), "KEY=1");

    // The row is idle with nothing queued between the message leaving the
    // queue and its turn starting, too: the turn starts first.
    until_row(&mut client, id, |row| {
        row.status == WireThreadStatus::Running
    })
    .await;
    until_row(&mut client, id, |row| {
        row.status == WireThreadStatus::Idle && row.queue.is_empty()
    })
    .await;
    let launches = claude.launches();
    assert_eq!(launches.len(), 1);
    assert_eq!(launches[0].cwd.as_deref(), Some(path.as_path()));
}

/// A folder that is not a repository gets no worktree: the row says why,
/// and the thread takes no message.
#[tokio::test]
async fn a_worktree_of_a_folder_that_is_not_a_repository_fails_on_the_row() {
    let folder = tempfile::tempdir().unwrap();
    let daemon = TestDaemon::start().await;
    let mut client = connect(&daemon).await;
    let id = thread_in_worktree(&mut client, folder.path()).await;
    let row = until_row(&mut client, id, |row| {
        matches!(
            row.worktree.as_ref().map(|worktree| &worktree.status),
            Some(WireWorktreeStatus::Failed { .. })
        )
    })
    .await;
    let Some(WireWorktreeStatus::Failed { message, .. }) =
        row.worktree.map(|worktree| worktree.status)
    else {
        unreachable!()
    };
    assert!(message.contains("not a git repository"), "{message}");
    let hello = WireCommand::SendMessage {
        attachments: Vec::new(),
        thread_id: id,
        text: "hi".into(),
    };
    assert!(matches!(send(&mut client, hello).await, Reply::Rejected(_)));
}

/// The branches of the repository at `root`.
fn branches(root: &Path) -> String {
    let finished = Spawn::background(resolve_program("git").unwrap())
        .current_dir(root)
        .args(["branch", "--list", "--format=%(refname:short)"])
        .run()
        .unwrap();
    assert!(finished.success(), "{finished:?}");
    String::from_utf8(finished.stdout).unwrap()
}

/// Wait (up to 30 s) until `done` holds: removal reports nothing.
async fn until(done: impl Fn() -> bool) {
    let wait = async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(30), wait)
        .await
        .unwrap_or_else(|_| panic!("it never happened"));
}

/// A thread that ran a turn in its worktree keeps it while archived, and
/// once deleted its worktree (uncommitted change and all) and its branch
/// are gone; the repository's checkout is untouched.
#[tokio::test]
async fn deleting_a_thread_removes_its_worktree_and_archiving_keeps_it() {
    let folder = tempfile::tempdir().unwrap();
    let root = repository(folder.path());
    let claude = FakeClaude::playing([Recorded::new(VERSION, "plain-turn", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude.clone()).await;
    let mut client = connect(&daemon).await;
    let id = thread_in_worktree(&mut client, &root).await;
    let hello = WireCommand::SendMessage {
        attachments: Vec::new(),
        thread_id: id,
        text: "Reply with exactly the word: hello".into(),
    };
    assert_eq!(send(&mut client, hello).await, Reply::Accepted);
    let row = until_row(&mut client, id, |row| {
        ready_path(row).is_some() && row.status == WireThreadStatus::Idle && row.queue.is_empty()
    })
    .await;
    let path = PathBuf::from(ready_path(&row).unwrap());
    let branch = format!("oneiric/thread-{}", id.get());
    std::fs::write(path.join("README.md"), "uncommitted").unwrap();

    let archive = WireCommand::ArchiveThread { thread_id: id };
    assert_eq!(send(&mut client, archive).await, Reply::Accepted);
    // Give a wrongly asked removal the time to run.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        path.join("README.md").exists(),
        "archiving keeps the worktree"
    );
    assert!(branches(&root).contains(&branch));

    let delete = WireCommand::DeleteThread { thread_id: id };
    assert_eq!(send(&mut client, delete).await, Reply::Accepted);
    until(|| !path.exists() && !branches(&root).contains(&branch)).await;
    assert_eq!(
        std::fs::read_to_string(root.join("README.md")).unwrap(),
        "hello"
    );
    assert!(branches(&root).contains("main"));
}

/// A thread deleted while its worktree is still being made: the worktree
/// is removed once making it ends, so nothing is left behind.
#[tokio::test]
async fn a_thread_deleted_while_its_worktree_is_made_leaves_nothing() {
    let folder = tempfile::tempdir().unwrap();
    let root = repository(folder.path());
    let daemon = TestDaemon::start().await;
    let mut client = connect(&daemon).await;
    let id = thread_in_worktree(&mut client, &root).await;
    let delete = WireCommand::DeleteThread { thread_id: id };
    assert_eq!(send(&mut client, delete).await, Reply::Accepted);
    let path = daemon
        .worktrees()
        .join("app")
        .join(format!("thread-{}", id.get()));
    let branch = format!("oneiric/thread-{}", id.get());
    // Made, then removed, or never made: either way, once git has nothing
    // of it listed, the folder and branch are gone for good.
    until(|| {
        let listed = Spawn::background(resolve_program("git").unwrap())
            .current_dir(&root)
            .args(["worktree", "list", "--porcelain"])
            .run()
            .unwrap();
        !String::from_utf8_lossy(&listed.stdout).contains("thread-")
            && !path.exists()
            && !branches(&root).contains(&branch)
    })
    .await;
}

/// Set the setup script new worktrees run, and wait until the daemon has
/// read it.
async fn set_setup_script(daemon: &TestDaemon, script: &str) {
    let file = serde_json::json!({ "git": { "setupScript": script } });
    std::fs::write(daemon.settings_file(), file.to_string()).unwrap();
    daemon
        .until_settings(|settings| settings.git.setup_script.as_deref() == Some(script))
        .await;
}

fn setting_up(thread: &WireThread) -> bool {
    matches!(
        thread.worktree.as_ref().map(|worktree| &worktree.status),
        Some(WireWorktreeStatus::SettingUp { .. })
    )
}

/// The setup script runs in the new worktree after `.env` is copied in,
/// told where the project's folder is; a message sent meanwhile waits for
/// it, then runs in the worktree.
#[tokio::test]
async fn the_setup_script_runs_in_the_new_worktree_before_the_first_turn() {
    let folder = tempfile::tempdir().unwrap();
    let root = repository(folder.path());
    let claude = FakeClaude::playing([Recorded::new(VERSION, "plain-turn", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude.clone()).await;
    let script = if cfg!(windows) {
        "type .env > setup-saw.txt&& echo %ONEIRIC_ROOT_PATH%>> setup-saw.txt"
    } else {
        "cat .env > setup-saw.txt && echo \"$ONEIRIC_ROOT_PATH\" >> setup-saw.txt"
    };
    set_setup_script(&daemon, script).await;
    let mut client = connect(&daemon).await;
    let id = thread_in_worktree(&mut client, &root).await;
    let hello = WireCommand::SendMessage {
        attachments: Vec::new(),
        thread_id: id,
        text: "Reply with exactly the word: hello".into(),
    };
    assert_eq!(send(&mut client, hello).await, Reply::Accepted);

    let row = until_row(&mut client, id, setting_up).await;
    let Some(WireWorktreeStatus::SettingUp { script: shown, .. }) =
        row.worktree.map(|worktree| worktree.status)
    else {
        unreachable!()
    };
    assert_eq!(shown, script);
    let row = until_row(&mut client, id, |row| ready_path(row).is_some()).await;
    assert_eq!(row.worktree.as_ref().unwrap().setup_failure, None);
    let path = PathBuf::from(ready_path(&row).unwrap());
    let saw = std::fs::read_to_string(path.join("setup-saw.txt")).unwrap();
    assert!(saw.contains("KEY=1"), "{saw}");
    assert!(saw.contains(root.to_str().unwrap()), "{saw}");

    // It starts first: the row is idle with nothing queued just before.
    until_row(&mut client, id, |row| {
        row.status == WireThreadStatus::Running
    })
    .await;
    until_row(&mut client, id, |row| {
        row.status == WireThreadStatus::Idle && row.queue.is_empty()
    })
    .await;
    let launches = claude.launches();
    assert_eq!(launches.len(), 1);
    assert_eq!(launches[0].cwd.as_deref(), Some(path.as_path()));
}

/// A setup script that fails leaves a ready worktree with its failure
/// and output on the row; what was sent meanwhile waits, paused, for the
/// user to go on.
#[tokio::test]
async fn a_failed_setup_script_shows_on_the_row_and_holds_the_queue() {
    let folder = tempfile::tempdir().unwrap();
    let root = repository(folder.path());
    let claude = FakeClaude::playing([Recorded::new(VERSION, "plain-turn", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude.clone()).await;
    set_setup_script(&daemon, "echo installing went wrong&& exit 3").await;
    let mut client = connect(&daemon).await;
    let id = thread_in_worktree(&mut client, &root).await;
    let hello = WireCommand::SendMessage {
        attachments: Vec::new(),
        thread_id: id,
        text: "hi".into(),
    };
    assert_eq!(send(&mut client, hello).await, Reply::Accepted);

    let row = until_row(&mut client, id, |row| ready_path(row).is_some()).await;
    let failure = row
        .worktree
        .as_ref()
        .unwrap()
        .setup_failure
        .clone()
        .unwrap();
    assert_eq!(failure.message, "The setup script exited with code 3.");
    assert!(
        failure.output.contains("installing went wrong"),
        "{failure:?}"
    );
    assert_eq!(row.queue.len(), 1);
    assert!(row.queue_paused);
    assert_eq!(row.status, WireThreadStatus::Idle);
    assert!(claude.launches().is_empty());
}

/// A thread deleted while its setup script runs: the script is stopped,
/// and the worktree and branch are removed.
#[tokio::test]
async fn a_thread_deleted_during_its_setup_stops_it_and_leaves_nothing() {
    let folder = tempfile::tempdir().unwrap();
    let root = repository(folder.path());
    let daemon = TestDaemon::start().await;
    let long = if cfg!(windows) {
        "ping -n 120 127.0.0.1"
    } else {
        "sleep 120"
    };
    set_setup_script(&daemon, long).await;
    let mut client = connect(&daemon).await;
    let id = thread_in_worktree(&mut client, &root).await;
    let row = until_row(&mut client, id, setting_up).await;
    let Some(WireWorktreeStatus::SettingUp { path, .. }) =
        row.worktree.map(|worktree| worktree.status)
    else {
        unreachable!()
    };
    let path = PathBuf::from(path);
    assert!(path.exists());
    let branch = format!("oneiric/thread-{}", id.get());

    let begun = std::time::Instant::now();
    let delete = WireCommand::DeleteThread { thread_id: id };
    assert_eq!(send(&mut client, delete).await, Reply::Accepted);
    until(|| !path.exists() && !branches(&root).contains(&branch)).await;
    assert!(
        begun.elapsed() < Duration::from_secs(60),
        "the script was not stopped"
    );
}

fn setup_of(thread: &WireThread) -> Option<&WireWorktreeSetup> {
    thread.worktree.as_ref()?.setup.as_ref()
}

/// Each step of `thread`'s setup, and how it stands.
fn steps(thread: &WireThread) -> Vec<(WireSetupStepKind, WireSetupStepState)> {
    setup_of(thread)
        .map(|setup| {
            setup
                .steps
                .iter()
                .map(|step| (step.step, step.state))
                .collect()
        })
        .unwrap_or_default()
}

/// A setup script that fails shows as the failed last step, with its
/// output; retried once the settings give one that works, it runs again
/// in the same worktree, the steps go, and what waited runs there.
#[tokio::test]
async fn a_failed_setup_script_runs_again_on_retry_and_then_what_waited_runs() {
    use WireSetupStepKind::{CopyFiles, CreateWorktree, RunScript};
    use WireSetupStepState::{Done, Failed, Pending, Running};
    let folder = tempfile::tempdir().unwrap();
    let root = repository(folder.path());
    let claude = FakeClaude::playing([Recorded::new(VERSION, "plain-turn", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude.clone()).await;
    set_setup_script(&daemon, "echo installing went wrong&& exit 3").await;
    let mut client = connect(&daemon).await;
    let id = thread_in_worktree(&mut client, &root).await;
    let first = until_row(&mut client, id, |row| setup_of(row).is_some()).await;
    assert_eq!(
        steps(&first),
        [
            (CreateWorktree, Running),
            (CopyFiles, Pending),
            (RunScript, Pending)
        ]
    );
    let hello = WireCommand::SendMessage {
        attachments: Vec::new(),
        thread_id: id,
        text: "Reply with exactly the word: hello".into(),
    };
    assert_eq!(send(&mut client, hello).await, Reply::Accepted);

    let failed = until_row(&mut client, id, |row| {
        steps(row).last() == Some(&(RunScript, Failed))
    })
    .await;
    let setup = setup_of(&failed).unwrap();
    assert_eq!(
        steps(&failed)[..2],
        [(CreateWorktree, Done), (CopyFiles, Done)]
    );
    let failure = setup.steps[2].failure.clone().unwrap();
    assert_eq!(failure.message, "The setup script exited with code 3.");
    assert!(
        failure.output.contains("installing went wrong"),
        "{failure:?}"
    );
    assert!(setup.can_retry && setup.can_skip);
    let path = PathBuf::from(ready_path(&failed).unwrap());
    assert!(claude.launches().is_empty());

    let fixed = if cfg!(windows) {
        "echo fixed> fixed.txt"
    } else {
        "echo fixed > fixed.txt"
    };
    set_setup_script(&daemon, fixed).await;
    let retry = WireCommand::RetryWorktreeSetup { thread_id: id };
    assert_eq!(send(&mut client, retry).await, Reply::Accepted);
    let done = until_row(&mut client, id, |row| {
        ready_path(row).is_some() && setup_of(row).is_none()
    })
    .await;
    assert_eq!(done.worktree.as_ref().unwrap().setup_failure, None);
    assert_eq!(ready_path(&done), path.to_str());
    assert!(path.join("fixed.txt").exists());
    // It starts first: the row is idle with nothing queued just before.
    until_row(&mut client, id, |row| {
        row.status == WireThreadStatus::Running
    })
    .await;
    until_row(&mut client, id, |row| {
        row.status == WireThreadStatus::Idle && row.queue.is_empty()
    })
    .await;
    let launches = claude.launches();
    assert_eq!(launches.len(), 1);
    assert_eq!(launches[0].cwd.as_deref(), Some(path.as_path()));
}

/// A worktree git could not make (the folder was no repository yet)
/// shows as the failed first step with git's words; once the folder is
/// one, a retry makes it, copies its files in and runs the setup script.
#[tokio::test]
async fn a_worktree_that_could_not_be_made_is_made_on_retry() {
    use WireSetupStepKind::{CopyFiles, CreateWorktree, RunScript};
    use WireSetupStepState::{Failed, Pending};
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().join("app");
    std::fs::create_dir_all(&root).unwrap();
    let daemon = TestDaemon::start().await;
    let script = if cfg!(windows) {
        "echo set up> setup-ran.txt"
    } else {
        "echo set up > setup-ran.txt"
    };
    set_setup_script(&daemon, script).await;
    let mut client = connect(&daemon).await;
    let id = thread_in_worktree(&mut client, &root).await;
    let failed = until_row(&mut client, id, |row| {
        steps(row).first() == Some(&(CreateWorktree, Failed))
    })
    .await;
    assert_eq!(
        steps(&failed),
        [
            (CreateWorktree, Failed),
            (CopyFiles, Pending),
            (RunScript, Pending)
        ]
    );
    let setup = setup_of(&failed).unwrap();
    let message = setup.steps[0].failure.as_ref().unwrap().message.clone();
    assert!(message.contains("not a git repository"), "{message}");
    assert!(setup.can_retry && !setup.can_skip);

    // The folder becomes a repository, then the user retries. A branch
    // left by an earlier attempt (git made it, then failed) is taken up.
    std::fs::remove_dir(&root).unwrap();
    let root = repository(folder.path());
    git(&root, &["branch", &format!("oneiric/thread-{}", id.get())]);
    let retry = WireCommand::RetryWorktreeSetup { thread_id: id };
    assert_eq!(send(&mut client, retry).await, Reply::Accepted);
    let done = until_row(&mut client, id, |row| {
        ready_path(row).is_some() && setup_of(row).is_none()
    })
    .await;
    let path = PathBuf::from(ready_path(&done).unwrap());
    assert!(!path.starts_with(&root));
    assert_eq!(std::fs::read_to_string(path.join(".env")).unwrap(), "KEY=1");
    assert!(path.join("setup-ran.txt").exists());
}
