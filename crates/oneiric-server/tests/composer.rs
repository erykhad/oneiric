//! What a composer sends and asks for, end to end (ADR 0025): a real
//! daemon in-process, a client speaking the protocol, and a fake `claude`
//! playing recordings, which keeps every line it is written.

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used)]

use std::time::Duration;

use oneiric_client::{Client, Incoming, Reply, Resume};
use oneiric_protocol::composer::{
    WireAttachment, WireCommandOrigin, WireFoundFile, WirePlace, WireThreadSetup, WireUserMessage,
};
use oneiric_protocol::{
    ProjectId, ServerMessage, ThreadId, WireCommand, WirePermissionMode, WireThread,
    WireThreadStatus,
};
use oneiric_server::test_support::{
    CommandOrigin, FakeClaude, PermissionMode, Recorded, SlashCommand, TestDaemon,
};
use serde_json::{Value, json};

const VERSION: &str = "2.1.352";
/// The first bytes of every PNG, in base64 with a few more.
const PNG: &str = "iVBORw0KGgpyZXN0";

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

async fn create(
    client: &mut Client<()>,
    project_id: Option<ProjectId>,
    setup: WireThreadSetup,
) -> ThreadId {
    let command = WireCommand::CreateThread {
        title: String::new(),
        project_id,
        model: None,
        issue: None,
        setup,
    };
    match send(client, command).await {
        Reply::Created(id) => id,
        reply => panic!("expected the created thread, got {reply:?}"),
    }
}

/// Wait (up to 10 s) for a row of thread `id` that `is` what is wanted.
async fn until(
    client: &mut Client<()>,
    id: ThreadId,
    is: impl Fn(&WireThread) -> bool,
) -> WireThread {
    let wait = async {
        loop {
            if let Incoming::Message(ServerMessage::ThreadUpserted { thread, .. }) =
                client.next_message().await.unwrap()
                && thread.thread_id == id
                && is(&thread)
            {
                return *thread;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), wait)
        .await
        .unwrap()
}

/// The contents of the user messages `claude` was sent.
fn sent(claude: &FakeClaude) -> Vec<Value> {
    claude
        .written()
        .into_iter()
        .filter(|line| line["type"] == "user")
        .map(|line| line["message"]["content"].clone())
        .collect()
}

/// The control requests of kind `subtype` `claude` was sent.
fn asked(claude: &FakeClaude, subtype: &str) -> Vec<Value> {
    claude
        .written()
        .into_iter()
        .map(|line| line["request"].clone())
        .filter(|request| request["subtype"] == subtype)
        .collect()
}

/// A new thread's first message starts its first turn, with what was
/// attached, in the mode and at the effort chosen; the thread is named
/// after it.
#[tokio::test]
async fn a_thread_is_made_with_its_first_message() {
    let claude = FakeClaude::playing([Recorded::new(VERSION, "plain-turn", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude.clone()).await;
    let mut client = connect(&daemon).await;
    client
        .save_image("image/png".into(), PNG.into(), ())
        .await
        .unwrap();
    let Reply::ImageSaved { path } = reply(&mut client).await else {
        panic!("the image was not kept");
    };

    let setup = WireThreadSetup {
        message: Some(WireUserMessage {
            text: "What is in these?".into(),
            attachments: vec![
                WireAttachment::File {
                    path: "notes/a b.md".into(),
                },
                WireAttachment::Image { path },
            ],
        }),
        permission_mode: Some(WirePermissionMode::Plan),
        effort: Some("low".into()),
    };
    let id = create(&mut client, None, setup).await;
    let row = until(&mut client, id, |row| row.context.is_some()).await;
    assert_eq!(row.title, "What is in these?");
    assert_eq!(row.permission_mode, Some(WirePermissionMode::Plan));
    assert_eq!(row.context.unwrap().window, 1_000_000);

    let launch = &claude.launches()[0];
    assert_eq!(launch.permission_mode, PermissionMode::Plan);
    assert_eq!(launch.effort.as_deref(), Some("low"));
    assert_eq!(
        sent(&claude),
        [json!([
            {"type": "text", "text": "What is in these?\n\n@\"notes/a b.md\""},
            {"type": "image", "source": {
                "type": "base64", "media_type": "image/png", "data": PNG,
            }},
        ])]
    );
}

/// A mode picked while a turn runs reaches `claude` at once, and an effort
/// with the next turn.
#[tokio::test]
async fn a_running_claude_is_told_the_mode_at_once_and_the_effort_with_the_next_turn() {
    let claude = FakeClaude::playing([Recorded::new(VERSION, "two-turns", 0)]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude.clone()).await;
    let mut client = connect(&daemon).await;
    let id = create(&mut client, None, first("Reply with exactly the word: one")).await;
    until(&mut client, id, |row| row.context.is_some()).await;

    let mode = WireCommand::SetPermissionMode {
        thread_id: id,
        mode: WirePermissionMode::AcceptEdits,
    };
    assert_eq!(send(&mut client, mode).await, Reply::Accepted);
    let effort = WireCommand::SetThreadEffort {
        thread_id: id,
        effort: Some("max".into()),
    };
    assert_eq!(send(&mut client, effort).await, Reply::Accepted);
    let modes = async {
        while asked(&claude, "set_permission_mode").len() < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), modes)
        .await
        .expect("claude was not told the mode");
    assert_eq!(
        asked(&claude, "set_permission_mode")[1]["mode"],
        "acceptEdits"
    );
    assert_eq!(asked(&claude, "apply_flag_settings"), Vec::<Value>::new());

    let two = WireCommand::SendMessage {
        thread_id: id,
        text: "Reply with exactly the word: two".into(),
        attachments: Vec::new(),
    };
    assert_eq!(send(&mut client, two).await, Reply::Accepted);
    until(&mut client, id, |row| {
        row.status == WireThreadStatus::Running
    })
    .await;
    until(&mut client, id, |row| row.status == WireThreadStatus::Idle).await;
    assert_eq!(
        asked(&claude, "apply_flag_settings")[0]["settings"],
        json!({"effortLevel": "max"})
    );
    // The mode it has already is not told again.
    assert_eq!(asked(&claude, "set_permission_mode").len(), 2);
    assert_eq!(claude.launches().len(), 1, "one process ran both");
}

/// `claude` bypasses permissions only when it was started for it: the next
/// turn starts it again, in the same session.
#[tokio::test]
async fn bypassing_permissions_restarts_claude_in_its_session() {
    let claude = FakeClaude::playing([
        Recorded::new(VERSION, "resume", 0),
        Recorded::new(VERSION, "resume", 1),
    ]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude.clone()).await;
    let mut client = connect(&daemon).await;
    let id = create(
        &mut client,
        None,
        first("Remember the code word 'pineapple'."),
    )
    .await;
    until(&mut client, id, |row| row.context.is_some()).await;
    let bypass = WireCommand::SetPermissionMode {
        thread_id: id,
        mode: WirePermissionMode::BypassPermissions,
    };
    assert_eq!(send(&mut client, bypass).await, Reply::Accepted);
    let next = WireCommand::SendMessage {
        thread_id: id,
        text: "What was the code word?".into(),
        attachments: Vec::new(),
    };
    assert_eq!(send(&mut client, next).await, Reply::Accepted);
    until(&mut client, id, |row| {
        row.status == WireThreadStatus::Running
    })
    .await;
    until(&mut client, id, |row| row.status == WireThreadStatus::Idle).await;

    let launches = claude.launches();
    assert_eq!(launches.len(), 2);
    assert_eq!(
        launches[1].permission_mode,
        PermissionMode::BypassPermissions
    );
    assert_eq!(
        launches[1].resume.as_deref(),
        Some("00000000-0000-0000-0000-000000000003")
    );
}

/// A thread's setup with only a first message.
fn first(text: &str) -> WireThreadSetup {
    WireThreadSetup {
        message: Some(WireUserMessage {
            text: text.into(),
            attachments: Vec::new(),
        }),
        ..WireThreadSetup::default()
    }
}

#[tokio::test]
async fn files_are_found_in_a_projects_folder_and_its_threads() {
    let daemon = TestDaemon::start().await;
    let mut client = connect(&daemon).await;
    let folder = tempfile::tempdir().unwrap();
    std::fs::create_dir(folder.path().join("src")).unwrap();
    std::fs::write(folder.path().join("src/limit.rs"), "").unwrap();
    std::fs::write(folder.path().join("README.md"), "").unwrap();
    let project = WireCommand::CreateProject {
        root: folder.path().to_string_lossy().into_owned(),
        name: None,
    };
    assert_eq!(send(&mut client, project).await, Reply::Accepted);
    let project_id = ProjectId::new(1);
    let command = WireCommand::CreateThread {
        title: "t".into(),
        project_id: Some(project_id),
        model: None,
        issue: None,
        setup: WireThreadSetup::default(),
    };
    let Reply::Created(thread_id) = send(&mut client, command).await else {
        panic!("the thread was not created");
    };
    for place in [
        WirePlace::Project { project_id },
        WirePlace::Thread { thread_id },
    ] {
        client.find_files(place, "LIM", ()).await.unwrap();
        let found = WireFoundFile {
            path: "src/limit.rs".into(),
            folder: false,
        };
        assert_eq!(reply(&mut client).await, Reply::Files(vec![found]));
    }
    let nowhere = WirePlace::Thread {
        thread_id: ThreadId::new(99),
    };
    client.find_files(nowhere, "", ()).await.unwrap();
    assert!(matches!(reply(&mut client).await, Reply::Rejected(_)));
}

#[tokio::test]
async fn the_commands_claude_offers_are_listed() {
    let shout = SlashCommand {
        name: "shout".into(),
        description: "Says it loud.".into(),
        argument_hint: Some("<words>".into()),
        origin: CommandOrigin::Project,
    };
    let claude = FakeClaude::playing([Recorded::new(VERSION, "plain-turn", 0)]).offering([shout]);
    let daemon = TestDaemon::start_on_disk_with_claude(claude).await;
    let mut client = connect(&daemon).await;
    client
        .list_slash_commands(WirePlace::Home, ())
        .await
        .unwrap();
    let Reply::SlashCommands(commands) = reply(&mut client).await else {
        panic!("the commands were not listed");
    };
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0].name, "shout");
    assert_eq!(commands[0].origin, WireCommandOrigin::Project);

    // On a machine without claude, why there are none.
    let daemon = TestDaemon::start().await;
    let mut client = connect(&daemon).await;
    client
        .list_slash_commands(WirePlace::Home, ())
        .await
        .unwrap();
    assert!(matches!(reply(&mut client).await, Reply::Failed(_)));
}

#[tokio::test]
async fn only_an_image_is_kept() {
    let daemon = TestDaemon::start().await;
    let mut client = connect(&daemon).await;
    client
        .save_image("image/png".into(), "aGVsbG8=".into(), ())
        .await
        .unwrap();
    assert!(matches!(reply(&mut client).await, Reply::Rejected(_)));
}
