//! Terminals end to end (ADR 0027): a real daemon in-process, a client
//! speaking the protocol, and this machine's real shell: typing into one,
//! a second client that looks later, scripts, a restart, a terminal
//! thread, and what goes with a deleted or archived thread.

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use oneiric_client::{Client, Incoming, Reply, Resume};
use oneiric_protocol::terminal::{
    TerminalId, WireBlock, WireBlockState, WireOpenTerminal, WireScript, WireTerminal,
    WireTerminalKind, WireTerminalState,
};
use oneiric_protocol::{ProjectId, ServerMessage, ThreadId, WireCommand};
use oneiric_server::test_support::TestDaemon;

/// How long anything may take: a shell starts in seconds on a busy
/// machine.
const PATIENCE: Duration = Duration::from_secs(60);
const SHELL: WireOpenTerminal = WireOpenTerminal::Shell { typed: None };

/// A client, and what it knows of the terminals it follows.
struct Viewer {
    client: Client<()>,
    terminals: Vec<WireTerminal>,
    /// What each drew, sequences and all.
    drawn: HashMap<TerminalId, String>,
    blocks: HashMap<TerminalId, Vec<WireBlock>>,
    scripts: Option<(Vec<WireScript>, Option<String>)>,
}

impl Viewer {
    async fn connect(daemon: &TestDaemon) -> Self {
        let (client, _) = Client::connect(&daemon.url(), "test", Resume::FromStart)
            .await
            .unwrap();
        Self {
            client,
            terminals: Vec::new(),
            drawn: HashMap::new(),
            blocks: HashMap::new(),
            scripts: None,
        }
    }

    /// Take the next message in; the reply, if it is one.
    async fn next(&mut self) -> Option<Reply> {
        match self.client.next_message().await.unwrap() {
            Incoming::Reply((), reply) => return Some(reply),
            Incoming::Message(ServerMessage::Terminals { terminals, .. }) => {
                self.terminals = terminals;
            }
            Incoming::Message(ServerMessage::TerminalScreen {
                terminal_id,
                text,
                blocks,
                ..
            }) => {
                self.drawn.insert(terminal_id, text);
                self.blocks.insert(terminal_id, blocks);
            }
            Incoming::Message(ServerMessage::TerminalOutput {
                terminal_id,
                text,
                blocks,
                ..
            }) => {
                self.drawn.entry(terminal_id).or_default().push_str(&text);
                let known = self.blocks.entry(terminal_id).or_default();
                for block in blocks {
                    known.retain(|old| old.id != block.id);
                    known.push(block);
                }
            }
            Incoming::Message(ServerMessage::Scripts {
                scripts, problem, ..
            }) => self.scripts = Some((scripts, problem)),
            Incoming::Message(_) => {}
        }
        None
    }

    async fn reply(&mut self) -> Reply {
        let wait = async {
            loop {
                if let Some(reply) = self.next().await {
                    return reply;
                }
            }
        };
        tokio::time::timeout(PATIENCE, wait).await.expect("a reply")
    }

    async fn send(&mut self, command: WireCommand) -> Reply {
        self.client.send_command(command, ()).await.unwrap();
        self.reply().await
    }

    async fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let deadline = tokio::time::Instant::now() + PATIENCE;
        while !done(self) {
            let next = tokio::time::timeout_at(deadline, self.next()).await;
            assert!(
                next.is_ok(),
                "waited in vain for {what}: {:#?} {:?} {:?}",
                self.terminals,
                self.blocks,
                self.drawn
            );
        }
    }

    async fn project(&mut self, root: &Path) {
        let project = WireCommand::CreateProject {
            root: root.to_str().unwrap().to_owned(),
            name: None,
        };
        assert_eq!(self.send(project).await, Reply::Accepted);
    }

    async fn thread(&mut self) -> ThreadId {
        let thread = WireCommand::CreateThread {
            title: "t".into(),
            project_id: Some(ProjectId::new(1)),
            model: None,
            issue: None,
            setup: Default::default(),
        };
        self.created(thread).await
    }

    async fn created(&mut self, thread: WireCommand) -> ThreadId {
        match self.send(thread).await {
            Reply::Created(id) => id,
            reply => panic!("expected the created thread, got {reply:?}"),
        }
    }

    async fn watch(&mut self, thread: ThreadId) {
        self.client.watch_terminals(Some(thread)).await.unwrap();
    }

    async fn open(&mut self, thread: ThreadId, what: WireOpenTerminal) -> Reply {
        let size = (100, 30);
        self.client
            .open_terminal(thread, what, None, size, ())
            .await
            .unwrap();
        self.reply().await
    }

    async fn opened(&mut self, thread: ThreadId, what: WireOpenTerminal) -> TerminalId {
        match self.open(thread, what).await {
            Reply::TerminalOpened(id) => id,
            reply => panic!("expected a terminal, got {reply:?}"),
        }
    }

    /// Close `id`, if `ask` only if nothing runs in it; whether it closed.
    async fn close(&mut self, id: TerminalId, ask: bool) -> bool {
        let ids = vec![id];
        self.client
            .close_terminals(ids.clone(), ask, ())
            .await
            .unwrap();
        match self.reply().await {
            Reply::TerminalsClosed {
                terminal_ids,
                running,
            } => {
                assert_eq!(terminal_ids, ids);
                running.is_empty()
            }
            other => panic!("{other:?}"),
        }
    }

    fn terminal(&self, id: TerminalId) -> Option<&WireTerminal> {
        self.terminals.iter().find(|t| t.terminal_id == id)
    }

    fn at_a_prompt(&self, id: TerminalId) -> bool {
        self.blocks
            .get(&id)
            .and_then(|blocks| blocks.last())
            .is_some_and(|block| block.state == WireBlockState::Prompt)
    }

    fn ran(&self, id: TerminalId, command: &str) -> Option<WireBlockState> {
        let blocks = self.blocks.get(&id)?;
        let block = blocks
            .iter()
            .find(|block| block.command.as_deref() == Some(command))?;
        Some(block.state)
    }

    /// Run `command` in `id` and wait until it went well.
    async fn run(&mut self, id: TerminalId, command: &str) {
        self.until("a prompt", |viewer| viewer.at_a_prompt(id))
            .await;
        self.client
            .terminal_input(id, format!("{command}\r"))
            .await
            .unwrap();
        self.until(command, |viewer| {
            viewer.ran(id, command) == Some(WireBlockState::Finished { exit_code: Some(0) })
        })
        .await;
    }
}

/// A shell the user ends closes its terminal. One that ends as the daemon
/// does, when the whole machine stops, comes back.
#[tokio::test]
async fn a_shell_that_ends_closes_its_terminal_but_not_for_a_restart() {
    let mut daemon = daemon().await;
    let root = tempfile::tempdir().unwrap();
    let mut viewer = Viewer::connect(&daemon).await;
    viewer.project(root.path()).await;
    let thread = viewer.thread().await;
    viewer.watch(thread).await;
    let id = viewer.opened(thread, SHELL).await;
    viewer.run(id, "echo before").await;
    // Older than a shell that failed to start.
    tokio::time::sleep(Duration::from_secs(3)).await;
    viewer
        .client
        .terminal_input(id, "exit\r".into())
        .await
        .unwrap();
    viewer
        .until("the close", |viewer| viewer.terminals.is_empty())
        .await;
    daemon.restart().await;
    let mut viewer = Viewer::connect(&daemon).await;
    viewer.watch(thread).await;
    viewer
        .until("the terminal", |viewer| {
            viewer
                .drawn
                .get(&id)
                .is_some_and(|drawn| drawn.contains("before"))
        })
        .await;
}

/// A daemon whose shells start without the user's own profile, on disk so
/// it can restart.
async fn daemon() -> TestDaemon {
    let daemon = TestDaemon::start_on_disk().await;
    let (shell, arguments) = shell();
    settings(
        &daemon,
        serde_json::json!({
            "shell": "withArguments",
            "program": shell,
            "arguments": arguments,
            "env": { "GREETING": "port $ONEIRIC_PORT" },
        }),
    )
    .await;
    daemon
}

fn shell() -> (&'static str, &'static [&'static str]) {
    if cfg!(windows) {
        ("powershell.exe", &["-NoProfile"])
    } else {
        ("bash", &[])
    }
}

/// How the shell writes the variable `name`.
fn variable(name: &str) -> String {
    if cfg!(windows) {
        format!("$env:{name}")
    } else {
        format!("${name}")
    }
}

/// Set the daemon's `terminal` settings, and wait until it has them.
async fn settings(daemon: &TestDaemon, terminal: serde_json::Value) {
    let file = serde_json::json!({ "terminal": terminal }).to_string();
    std::fs::write(daemon.settings_file(), file).unwrap();
    let mut viewer = Viewer::connect(daemon).await;
    viewer.client.watch_settings().await.unwrap();
    let wait = async {
        loop {
            if let Incoming::Message(ServerMessage::Settings { settings, .. }) =
                viewer.client.next_message().await.unwrap()
                && serde_json::to_value(&settings.terminal)
                    .unwrap()
                    .get("program")
                    == terminal.get("program")
            {
                return;
            }
        }
    };
    tokio::time::timeout(PATIENCE, wait)
        .await
        .expect("the settings");
}

#[tokio::test]
async fn a_shell_runs_in_the_threads_folder_for_every_client_that_looks() {
    let daemon = daemon().await;
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join(".env"), "FROM_DOTENV=dotted\n").unwrap();
    let mut viewer = Viewer::connect(&daemon).await;
    viewer.project(root.path()).await;
    let thread = viewer.thread().await;
    viewer.watch(thread).await;
    let id = viewer.opened(thread, SHELL).await;
    viewer
        .until("the list", |viewer| viewer.terminal(id).is_some())
        .await;
    viewer.run(id, "cd .").await;
    let command = format!(
        "echo \"{} {}\"",
        variable("GREETING"),
        variable("FROM_DOTENV")
    );
    viewer.run(id, &command).await;
    // Whichever ten are free: another test may hold some for a moment.
    let port = |drawn: &str| {
        let (_, port) = drawn.rsplit_once("port ")?;
        let (port, _) = port.split_once(" dotted")?;
        port.parse::<u16>().ok()
    };
    let drawn = &viewer.drawn[&id];
    let first = port(drawn).unwrap_or_else(|| panic!("no port in {drawn:?}"));
    assert!((20_000..40_000).contains(&first) && first.is_multiple_of(10));
    viewer
        .until("the prompt in the list", |viewer| {
            viewer.terminal(id).unwrap().state == WireTerminalState::Idle
        })
        .await;
    let terminal = viewer.terminal(id).unwrap();
    assert_eq!(terminal.kind, WireTerminalKind::Shell);
    assert_eq!(
        Path::new(&terminal.folder).canonicalize().unwrap(),
        root.path().canonicalize().unwrap()
    );

    // One that looks later is shown what is there, and what follows.
    let mut late = Viewer::connect(&daemon).await;
    late.watch(thread).await;
    late.until("the screen", |late| {
        late.drawn
            .get(&id)
            .is_some_and(|drawn| port(drawn) == Some(first))
    })
    .await;
    assert_eq!(late.blocks[&id], viewer.blocks[&id]);
    late.run(id, "echo both").await;
    viewer
        .until("the other's command", |viewer| {
            viewer.ran(id, "echo both").is_some()
        })
        .await;

    // Beside it, in the same tab; and what is typed there waits for Enter.
    let typed = WireOpenTerminal::Shell {
        typed: Some("echo typed".into()),
    };
    viewer
        .client
        .open_terminal(thread, typed, Some(id), (80, 24), ())
        .await
        .unwrap();
    let Reply::TerminalOpened(beside) = viewer.reply().await else {
        panic!("expected a terminal");
    };
    viewer
        .until("what was typed", |viewer| {
            viewer
                .drawn
                .get(&beside)
                .is_some_and(|drawn| drawn.contains("typed"))
        })
        .await;
    let tabs: Vec<u64> = viewer.terminals.iter().map(|t| t.tab).collect();
    assert_eq!(tabs[0], tabs[1]);
    assert_eq!(viewer.ran(beside, "echo typed"), None);
    viewer.close(beside, false).await;
    viewer
        .until("the close", |viewer| viewer.terminals.len() == 1)
        .await;
}

/// The shell, its variables and its folder are the project's own
/// (ADR 0028).
#[tokio::test]
async fn a_shell_starts_as_its_project_has_it() {
    let daemon = TestDaemon::start_on_disk().await;
    let root = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join(".env"), "DOTTED=dotted\n").unwrap();
    let (shell, arguments) = shell();
    let file = serde_json::json!({
        "terminal": {
            "shell": "program",
            "program": home.path().join("no-such-shell"),
            "workingDirectory": "home",
            "env": { "KEPT": "users", "WON": "users" },
        },
        "projects": { root.path().to_str().unwrap(): { "terminal": {
            "shell": "withArguments",
            "program": shell,
            "arguments": arguments,
            "workingDirectory": "project",
            "loadDotEnv": false,
            "env": { "WON": "projects" },
        } } },
    });
    std::fs::write(daemon.settings_file(), file.to_string()).unwrap();
    daemon
        .until_settings(|settings| settings.terminal.program.is_some())
        .await;
    let mut viewer = Viewer::connect(&daemon).await;
    viewer.project(root.path()).await;
    let thread = viewer.thread().await;
    viewer.watch(thread).await;
    let id = viewer.opened(thread, SHELL).await;
    let command = format!(
        "echo \"<{} {}{}>\"",
        variable("KEPT"),
        variable("WON"),
        variable("DOTTED")
    );
    viewer.run(id, &command).await;
    let drawn = &viewer.drawn[&id];
    assert!(drawn.contains("<users projects>"), "{drawn:?}");
    assert_eq!(
        Path::new(&viewer.terminal(id).unwrap().folder)
            .canonicalize()
            .unwrap(),
        root.path().canonicalize().unwrap()
    );
}

#[tokio::test]
async fn a_script_runs_in_a_terminal_of_its_own_again_and_again() {
    let daemon = daemon().await;
    let root = tempfile::tempdir().unwrap();
    let mut viewer = Viewer::connect(&daemon).await;
    viewer.project(root.path()).await;
    let thread = viewer.thread().await;
    viewer.watch(thread).await;

    // With no file there is nothing to run; editing makes one.
    viewer.client.read_scripts(thread).await.unwrap();
    viewer
        .until("no scripts", |viewer| {
            viewer.scripts == Some((Vec::new(), None))
        })
        .await;
    viewer.client.edit_scripts(thread, ()).await.unwrap();
    let Reply::ScriptsFile(file) = viewer.reply().await else {
        panic!("expected the file");
    };
    assert_eq!(Path::new(&file), root.path().join("oneiric.json"));
    std::fs::write(
        &file,
        r#"{"scripts":{"serve":"echo http://localhost:4321/ ; exit 3"}}"#,
    )
    .unwrap();
    viewer.scripts = None;
    viewer.client.read_scripts(thread).await.unwrap();
    viewer
        .until(
            "the script",
            |viewer| matches!(&viewer.scripts, Some((scripts, None)) if scripts.len() == 1),
        )
        .await;

    let script = |name: &str| WireOpenTerminal::Script { name: name.into() };
    let id = viewer.opened(thread, script("serve")).await;
    let ended = |viewer: &Viewer| {
        viewer.terminal(id).is_some_and(|terminal| {
            terminal.state == WireTerminalState::Exited { exit_code: Some(3) }
        })
    };
    viewer.until("its end", ended).await;
    assert!(viewer.drawn[&id].contains("4321"));
    // It serves nothing once it ended.
    assert_eq!(viewer.terminal(id).unwrap().port, None);

    // Again: the same terminal, from an empty screen, as the file now has
    // it.
    std::fs::write(&file, r#"{"scripts":{"serve":"echo second"}}"#).unwrap();
    assert_eq!(viewer.opened(thread, script("serve")).await, id);
    viewer
        .until("its second end", |viewer| {
            viewer.terminal(id).is_some_and(|terminal| {
                terminal.state == WireTerminalState::Exited { exit_code: Some(0) }
            })
        })
        .await;
    let drawn = &viewer.drawn[&id];
    assert!(
        drawn.contains("second") && !drawn.contains("4321"),
        "{drawn:?}"
    );
    assert_eq!(viewer.terminals.len(), 1);

    let missing = viewer.open(thread, script("build")).await;
    assert!(matches!(&missing, Reply::Rejected(why) if why.contains("build")));
}

#[tokio::test]
async fn terminals_come_back_after_a_restart_and_go_with_their_thread() {
    let mut daemon = daemon().await;
    let root = tempfile::tempdir().unwrap();
    let mut viewer = Viewer::connect(&daemon).await;
    viewer.project(root.path()).await;
    let thread = viewer.thread().await;
    viewer.watch(thread).await;
    let id = viewer.opened(thread, SHELL).await;
    viewer.run(id, "echo kept").await;
    let kept = viewer.blocks[&id].len();
    daemon.restart().await;

    let mut viewer = Viewer::connect(&daemon).await;
    viewer.watch(thread).await;
    viewer
        .until("the terminal", |viewer| viewer.drawn.contains_key(&id))
        .await;
    assert!(viewer.drawn[&id].contains("kept"));
    // A new shell waits under it, its commands numbered on.
    viewer
        .until("a new prompt", |viewer| {
            viewer.blocks[&id].len() > kept && viewer.at_a_prompt(id)
        })
        .await;
    viewer.run(id, "echo alive").await;

    // Archived, its terminals close, and open again with it.
    let archive = WireCommand::ArchiveThread { thread_id: thread };
    assert_eq!(viewer.send(archive).await, Reply::Accepted);
    viewer
        .until("the close", |viewer| viewer.terminals.is_empty())
        .await;
    let refused = viewer.open(thread, SHELL).await;
    assert!(matches!(&refused, Reply::Rejected(why) if why.contains("archived")));
    let unarchive = WireCommand::UnarchiveThread { thread_id: thread };
    viewer.drawn.clear();
    assert_eq!(viewer.send(unarchive).await, Reply::Accepted);
    viewer
        .until("the terminal again", |viewer| {
            viewer
                .drawn
                .get(&id)
                .is_some_and(|drawn| drawn.contains("alive"))
        })
        .await;

    let delete = WireCommand::DeleteThread { thread_id: thread };
    assert_eq!(viewer.send(delete).await, Reply::Accepted);
    viewer
        .until("the end", |viewer| viewer.terminals.is_empty())
        .await;
    let kept = daemon.settings_file().with_file_name("state");
    let files = std::fs::read_dir(kept.join("terminals")).unwrap().count();
    assert_eq!(files, 0);
}

#[tokio::test]
async fn a_terminal_thread_runs_its_command_in_its_shell() {
    let daemon = daemon().await;
    let root = tempfile::tempdir().unwrap();
    let mut viewer = Viewer::connect(&daemon).await;
    viewer.project(root.path()).await;
    let thread = viewer
        .created(WireCommand::CreateTerminalThread {
            title: "agent".into(),
            project_id: Some(ProjectId::new(1)),
            worktree: false,
            start: None,
            command: "echo i-am-the-agent".into(),
        })
        .await;
    // Its terminal opens as soon as someone looks.
    viewer.watch(thread).await;
    viewer
        .until("the agent", |viewer| !viewer.terminals.is_empty())
        .await;
    let id = viewer.terminals[0].terminal_id;
    assert!(matches!(
        viewer.terminals[0].kind,
        WireTerminalKind::Agent { .. }
    ));
    viewer
        .until("its command", |viewer| {
            viewer.ran(id, "echo i-am-the-agent")
                == Some(WireBlockState::Finished { exit_code: Some(0) })
        })
        .await;
    // The shell stays when the command ends.
    viewer.run(id, "echo still-here").await;
    let message = WireCommand::SendMessage {
        thread_id: thread,
        text: "hi".into(),
        attachments: Vec::new(),
    };
    assert!(matches!(viewer.send(message).await, Reply::Rejected(_)));
}

/// A command of several lines waits at the prompt, none of it run.
#[tokio::test]
async fn several_lines_are_typed_for_the_user_to_run() {
    let daemon = daemon().await;
    let root = tempfile::tempdir().unwrap();
    let mut viewer = Viewer::connect(&daemon).await;
    viewer.project(root.path()).await;
    let thread = viewer.thread().await;
    viewer.watch(thread).await;
    let made = |name: &str| root.path().join(name).exists();
    let typed = WireOpenTerminal::Shell {
        typed: Some("mkdir first\nmkdir second".into()),
    };
    let id = viewer.opened(thread, typed).await;
    let shown = |viewer: &Viewer, text: &str| {
        let drawn = viewer.drawn.get(&id);
        drawn.is_some_and(|drawn| drawn.contains(text))
    };
    viewer
        .until("the last line", |viewer| shown(viewer, "second"))
        .await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(!made("first") && !made("second"));
    viewer.client.terminal_input(id, "\r".into()).await.unwrap();
    viewer
        .until("both to run", |viewer| {
            let ran = viewer.blocks[&id]
                .iter()
                .any(|block| block.state == WireBlockState::Finished { exit_code: Some(0) });
            ran && made("first") && made("second")
        })
        .await;
}

/// What was cleared stays cleared, for whoever looks next too; so does what
/// is counted for a client that follows no thread.
#[tokio::test]
async fn a_cleared_terminal_shows_nothing_of_before() {
    let daemon = daemon().await;
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("notes.md"), "").unwrap();
    let mut viewer = Viewer::connect(&daemon).await;
    viewer.project(root.path()).await;
    let thread = viewer.thread().await;
    viewer.watch(thread).await;
    let id = viewer.opened(thread, SHELL).await;
    let many = if cfg!(windows) {
        "1..60 | % { \"old-$_\" }"
    } else {
        "for i in {1..60}; do echo old-$i; done"
    };
    viewer.run(id, many).await;
    viewer
        .until("a prompt", |viewer| viewer.at_a_prompt(id))
        .await;
    viewer.client.clear_terminal(id).await.unwrap();
    // The shell draws its prompt again.
    tokio::time::sleep(Duration::from_secs(2)).await;
    viewer.run(id, "echo new").await;
    let mut late = Viewer::connect(&daemon).await;
    late.watch(thread).await;
    late.until("the screen", |late| late.drawn.contains_key(&id))
        .await;
    let drawn = &late.drawn[&id];
    assert!(
        drawn.contains("new") && !drawn.contains("old-"),
        "{drawn:?}"
    );

    // A file its text names is found where the shell is.
    viewer
        .client
        .locate_file(thread, Some(id), "notes.md".into(), ())
        .await
        .unwrap();
    let Reply::FileLocated(Some(file)) = viewer.reply().await else {
        panic!("expected the file");
    };
    assert!(file.shows && file.in_folder.as_deref() == Some("notes.md"));
    viewer
        .client
        .locate_file(thread, None, "none.md".into(), ())
        .await
        .unwrap();
    assert_eq!(viewer.reply().await, Reply::FileLocated(None));

    viewer.close(id, false).await;
    late.until("the close", |late| late.terminals.is_empty())
        .await;
}

/// A shell that cannot start after a restart takes nothing with it: what
/// was there still shows, says why, and runs again once that is put right.
/// A command of the agent's runs again in the agent's shell.
#[tokio::test]
async fn a_terminal_outlives_a_shell_that_does_not_start() {
    let mut daemon = daemon().await;
    let root = tempfile::tempdir().unwrap();
    let mut viewer = Viewer::connect(&daemon).await;
    viewer.project(root.path()).await;
    let thread = viewer.thread().await;
    viewer.watch(thread).await;
    let shell = viewer.opened(thread, SHELL).await;
    viewer.run(shell, "echo before").await;
    // Only bash runs this.
    let command = "[[ -n $BASH_VERSION ]] && echo in-bash".to_owned();
    let agents = viewer
        .opened(thread, WireOpenTerminal::AgentCommand { command })
        .await;
    let went_well = |viewer: &Viewer| {
        let done = WireTerminalState::Exited { exit_code: Some(0) };
        viewer.terminal(agents).is_some_and(|row| row.state == done)
            && viewer.drawn[&agents].contains("in-bash")
    };
    viewer.until("the agent's command", went_well).await;
    settings(
        &daemon,
        serde_json::json!({ "shell": "program", "program": "oneiric-no-such-shell" }),
    )
    .await;
    daemon.restart().await;

    let mut viewer = Viewer::connect(&daemon).await;
    viewer.watch(thread).await;
    let says = |viewer: &Viewer, text: &str| {
        let drawn = viewer.drawn.get(&shell);
        drawn.is_some_and(|drawn| drawn.contains(text))
    };
    viewer
        .until("why", |viewer| says(viewer, "oneiric-no-such-shell"))
        .await;
    assert!(says(&viewer, "before"));
    let ended = WireTerminalState::Exited { exit_code: None };
    assert_eq!(viewer.terminal(shell).unwrap().state, ended);

    viewer
        .until("the agent's screen", |viewer| {
            viewer.drawn.contains_key(&agents)
        })
        .await;
    viewer.drawn.insert(agents, String::new());
    viewer.client.restart_terminal(agents).await.unwrap();
    viewer.until("the agent's command again", went_well).await;

    let (program, arguments) = self::shell();
    settings(
        &daemon,
        serde_json::json!({ "shell": "withArguments", "program": program, "arguments": arguments }),
    )
    .await;
    viewer.client.restart_terminal(shell).await.unwrap();
    viewer.run(shell, "echo after").await;
}

/// A shell that does not mark its commands (zsh, fish, any other) still
/// shows when it runs one, so closing it can ask.
#[tokio::test]
async fn a_shell_that_marks_nothing_still_shows_that_it_runs_something() {
    // Once it says so, it runs for sure.
    let (shell, long) = if cfg!(windows) {
        let sleeps = "/usr/bin/sh -c \"echo ru''ns; /usr/bin/sleep 100\"";
        ("C:/Program Files/Git/usr/bin/dash.exe", sleeps)
    } else {
        ("/bin/sh", "sh -c \"echo ru''ns; sleep 100\"")
    };
    if !Path::new(shell).exists() {
        return;
    }
    let daemon = TestDaemon::start().await;
    settings(
        &daemon,
        serde_json::json!({ "shell": "withArguments", "program": shell, "arguments": ["-i"] }),
    )
    .await;
    let root = tempfile::tempdir().unwrap();
    let mut viewer = Viewer::connect(&daemon).await;
    viewer.project(root.path()).await;
    let thread = viewer.thread().await;
    viewer.watch(thread).await;
    let id = viewer.opened(thread, SHELL).await;
    let is = |viewer: &Viewer, state| viewer.terminal(id).is_some_and(|t| t.state == state);
    viewer
        .client
        .terminal_input(id, "echo rea''dy\r".into())
        .await
        .unwrap();
    viewer
        .until("a prompt", |viewer| {
            viewer.drawn.get(&id).is_some_and(|d| d.contains("ready"))
        })
        .await;
    assert!(is(&viewer, WireTerminalState::Idle));
    viewer
        .client
        .terminal_input(id, format!("{long}\r"))
        .await
        .unwrap();
    viewer
        .until("the command", |viewer| {
            is(viewer, WireTerminalState::Running)
        })
        .await;
    viewer
        .client
        .terminal_input(id, "\x03".into())
        .await
        .unwrap();
    viewer
        .until("its end", |viewer| is(viewer, WireTerminalState::Idle))
        .await;
    // Closing does not wait for the next look.
    viewer
        .client
        .terminal_input(id, format!("clear; {long}\r"))
        .await
        .unwrap();
    viewer
        .until("the command", |viewer| {
            viewer.drawn[&id].matches("runs").count() == 2
        })
        .await;
    assert!(!viewer.close(id, true).await, "it runs something");
    viewer
        .client
        .terminal_input(id, "\x03".into())
        .await
        .unwrap();
    let closes = async {
        while !viewer.close(id, true).await {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(PATIENCE, closes)
        .await
        .expect("nothing runs in it once it ended");
}

/// What is to be typed waits for the prompt's mark, but not forever: the
/// user's own files may have the shell never write one.
#[tokio::test]
async fn a_shell_kept_from_marking_is_typed_into_all_the_same() {
    let (shell, other) = if cfg!(windows) {
        ("C:/Program Files/Git/bin/bash.exe", "/usr/bin/bash --norc")
    } else {
        ("/bin/bash", "/bin/bash --norc")
    };
    if !Path::new(shell).exists() {
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let becomes = format!("exec {other} -i\n");
    std::fs::write(home.path().join(".bashrc"), becomes).unwrap();
    let daemon = TestDaemon::start().await;
    settings(
        &daemon,
        serde_json::json!({
            "shell": "withArguments",
            "program": shell,
            "arguments": ["-i"],
            "env": { "HOME": home.path().to_str().unwrap() },
        }),
    )
    .await;
    let root = tempfile::tempdir().unwrap();
    let mut viewer = Viewer::connect(&daemon).await;
    viewer.project(root.path()).await;
    let thread = viewer.thread().await;
    viewer.watch(thread).await;
    let typed = Some("echo typed".to_owned());
    let id = viewer
        .opened(thread, WireOpenTerminal::Shell { typed })
        .await;
    viewer
        .until("what was typed", |viewer| {
            viewer
                .drawn
                .get(&id)
                .is_some_and(|drawn| drawn.contains("echo typed"))
        })
        .await;
}

/// A shell that was to mark its commands and was kept from it runs things all
/// the same, which closing its terminal asks about.
#[tokio::test]
async fn a_shell_kept_from_marking_is_not_closed_unasked() {
    let (shell, other) = if cfg!(windows) {
        ("C:/Program Files/Git/bin/bash.exe", "/usr/bin/dash")
    } else {
        ("/bin/bash", "/bin/sh")
    };
    if !Path::new(shell).exists() {
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let becomes = format!("exec {other} -i\n");
    std::fs::write(home.path().join(".bashrc"), becomes).unwrap();
    let daemon = TestDaemon::start().await;
    settings(
        &daemon,
        serde_json::json!({
            "shell": "withArguments",
            "program": shell,
            "arguments": ["-i"],
            "env": { "HOME": home.path().to_str().unwrap() },
        }),
    )
    .await;
    let root = tempfile::tempdir().unwrap();
    let mut viewer = Viewer::connect(&daemon).await;
    viewer.project(root.path()).await;
    let thread = viewer.thread().await;
    viewer.watch(thread).await;
    let id = viewer.opened(thread, SHELL).await;
    let sh = if cfg!(windows) { "/usr/bin/" } else { "" };
    let long = format!("{sh}sh -c \"echo ru''ns; {sh}sleep 100\"\r");
    viewer.client.terminal_input(id, long).await.unwrap();
    viewer
        .until("the command", |viewer| {
            viewer.drawn.get(&id).is_some_and(|d| d.contains("runs"))
        })
        .await;
    assert!(!viewer.close(id, true).await, "it runs something");
}

#[tokio::test]
async fn a_shell_that_is_not_there_says_so() {
    let daemon = TestDaemon::start().await;
    settings(
        &daemon,
        serde_json::json!({ "shell": "program", "program": "oneiric-no-such-shell" }),
    )
    .await;
    let root = tempfile::tempdir().unwrap();
    let mut viewer = Viewer::connect(&daemon).await;
    viewer.project(root.path()).await;
    let thread = viewer.thread().await;
    let refused = viewer.open(thread, SHELL).await;
    assert!(
        matches!(&refused, Reply::Rejected(why) if why.contains("oneiric-no-such-shell")),
        "{refused:?}"
    );
}
