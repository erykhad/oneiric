//! Real shells on a real pseudo-terminal, their output taken in by a
//! screen as the daemon does.

// Tests may panic: that is how they fail.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use oneiric_pty::shell::{self, ShellKind, Start};
use oneiric_pty::{
    Block, BlockState, EnvSources, Launch, Pty, PtyEvent, Screen, Size, environment,
};

/// How long a shell may take to answer: starting PowerShell on a busy
/// machine takes seconds.
const PATIENCE: Duration = Duration::from_secs(60);

struct Terminal {
    kind: ShellKind,
    pty: Pty,
    screen: Screen,
    events: mpsc::Receiver<PtyEvent>,
    drawn: String,
    exited: Option<Option<u32>>,
}

impl Terminal {
    fn start(program: &Path, start: Start, folder: &Path) -> Self {
        let mut env = environment(&EnvSources::default());
        env.extend(start.env);
        let (sender, events) = mpsc::channel();
        let size = Size { cols: 80, rows: 24 };
        let launch = Launch {
            program: program.to_owned(),
            args: start.args,
            folder: folder.to_owned(),
            env,
            without: Vec::new(),
        };
        let pty = Pty::start(&launch, size, move |event| {
            let _ = sender.send(event);
            Vec::new()
        })
        .unwrap();
        Self {
            kind: ShellKind::of(program),
            pty,
            screen: Screen::new(size, 1000),
            events,
            drawn: String::new(),
            exited: None,
        }
    }

    /// Take output in, answering what the program asks, until `done`.
    #[track_caller]
    fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + PATIENCE;
        while !done(self) {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.events.recv_timeout(left) {
                Ok(PtyEvent::Output(bytes)) => {
                    let fed = self.screen.feed(&bytes);
                    self.drawn.push_str(&fed.text);
                    for reply in fed.replies {
                        self.pty.write(reply);
                    }
                }
                Ok(PtyEvent::Exited(code)) => self.exited = Some(code),
                Err(_) => panic!(
                    "waited in vain for {what}; blocks {:?}; drew {:?}",
                    self.screen.blocks(),
                    self.drawn
                ),
            }
        }
    }

    fn at_a_prompt(&self) -> bool {
        self.screen
            .blocks()
            .last()
            .is_some_and(|block| block.state == BlockState::Prompt)
    }

    /// Run `command` at the prompt and return its block once it ended.
    #[track_caller]
    fn run(&mut self, command: &str) -> Block {
        self.until("a prompt", Self::at_a_prompt);
        let id = self.screen.blocks().last().unwrap().id;
        // As the daemon does for a shell that does not say it.
        if !self.kind.says_when_it_starts() {
            self.screen.entered();
        }
        self.pty.write(format!("{command}\r"));
        self.until(command, |terminal| {
            terminal.at_a_prompt() && terminal.screen.blocks().last().unwrap().id > id
        });
        let blocks = self.screen.blocks();
        blocks.iter().find(|block| block.id == id).unwrap().clone()
    }
}

fn cmd() -> Option<PathBuf> {
    let windows = std::env::var("SystemRoot").ok()?;
    Some(Path::new(&windows).join("System32/cmd.exe")).filter(|cmd| cmd.exists())
}

/// The shells of this machine that mark their commands and how they went.
fn shells() -> Vec<PathBuf> {
    let mut found = Vec::new();
    if cfg!(windows) {
        let windows = std::env::var("SystemRoot").unwrap();
        found.push(Path::new(&windows).join("System32/WindowsPowerShell/v1.0/powershell.exe"));
        found.push("C:/Program Files/Git/bin/bash.exe".into());
        found.push("C:/Program Files/PowerShell/7/pwsh.exe".into());
    } else {
        found.push("/bin/bash".into());
        found.push("/usr/bin/bash".into());
    }
    // macOS's bash, 3.2, is too old to be marked.
    found.retain(|shell| shell.exists() && !cfg!(target_os = "macos"));
    found
}

#[test]
fn a_shells_commands_are_told_apart_with_how_they_went() {
    let scripts = tempfile::tempdir().unwrap();
    shell::write_scripts(scripts.path()).unwrap();
    let folder = tempfile::tempdir().unwrap();
    for program in shells() {
        let kind = ShellKind::of(&program);
        let mut terminal = Terminal::start(
            &program,
            kind.interactive(&[], scripts.path()),
            folder.path(),
        );
        let finished = |command: &str, exit_code| Block {
            id: 0,
            command: Some(command.into()),
            state: BlockState::Finished { exit_code },
        };
        let without_id = |block| Block { id: 0, ..block };
        let ok = terminal.run("echo 'a;b\\c'");
        assert_eq!(
            without_id(ok),
            finished("echo 'a;b\\c'", Some(0)),
            "{program:?}"
        );
        assert!(terminal.drawn.contains("a;b\\c"), "{program:?}");
        let failing = match kind {
            ShellKind::PowerShell => "cmd /c exit 3",
            _ => "(exit 3)",
        };
        let failed = terminal.run(failing);
        assert_eq!(
            without_id(failed),
            finished(failing, Some(3)),
            "{program:?}"
        );
        let missing = terminal.run("oneiric-no-such-program");
        assert!(
            matches!(missing.state, BlockState::Finished { exit_code: Some(code) } if code != 0),
            "{program:?}: {missing:?}"
        );
        let ok = terminal.run("echo again");
        assert_eq!(without_id(ok), finished("echo again", Some(0)));
        // The shell says where it is, as this system writes it.
        let shown = Path::new(terminal.screen.folder().unwrap())
            .canonicalize()
            .unwrap();
        assert_eq!(shown, folder.path().canonicalize().unwrap(), "{program:?}");
    }
}

#[test]
fn a_command_ends_with_its_own_exit_code() {
    let folder = tempfile::tempdir().unwrap();
    for program in shells().into_iter().chain(cmd()) {
        let kind = ShellKind::of(&program);
        let command = match kind {
            ShellKind::PowerShell => "echo out; cmd /c exit 7",
            ShellKind::Cmd => "echo out& exit 7",
            _ => "echo out; exit 7",
        };
        let mut terminal = Terminal::start(&program, kind.running(command), folder.path());
        terminal.until("the end", |terminal| terminal.exited.is_some());
        assert_eq!(terminal.exited, Some(Some(7)), "{program:?}");
        assert!(terminal.drawn.contains("out"), "{:?}", terminal.drawn);
        let ok = kind.running("echo fine");
        let mut terminal = Terminal::start(&program, ok, folder.path());
        terminal.until("the end", |terminal| terminal.exited.is_some());
        assert_eq!(terminal.exited, Some(Some(0)), "{program:?}");
    }
}

/// What a shell runs reaches it as it was written: quotes, and the signs
/// each reads.
#[test]
fn a_commands_quotes_reach_its_shell() {
    let folder = tempfile::tempdir().unwrap();
    std::fs::create_dir(folder.path().join("a b")).unwrap();
    std::fs::write(folder.path().join("a b").join("inside.txt"), "").unwrap();
    for program in shells().into_iter().chain(cmd()) {
        let kind = ShellKind::of(&program);
        let (command, printed) = match kind {
            ShellKind::Cmd => (
                "dir /b \"a b\" | findstr in && echo \"c  d\" ^& (%OS%)",
                "\"c  d\" & (Windows_NT)",
            ),
            ShellKind::PowerShell => ("(dir \"a b\").Name; echo \"c  d\"", "c  d"),
            _ => ("ls \"a b\" && echo \"c  d\"", "c  d"),
        };
        let mut terminal = Terminal::start(&program, kind.running(command), folder.path());
        terminal.until("the end", |terminal| terminal.exited.is_some());
        let drawn = &terminal.drawn;
        assert_eq!(terminal.exited, Some(Some(0)), "{program:?}: {drawn:?}");
        assert!(drawn.contains("inside.txt"), "{program:?}: {drawn:?}");
        assert!(drawn.contains(printed), "{program:?}: {drawn:?}");
    }
}

/// A command of several lines typed at a prompt waits there whole; Enter
/// then runs it as one.
#[test]
fn several_lines_are_typed_and_not_run() {
    let scripts = tempfile::tempdir().unwrap();
    shell::write_scripts(scripts.path()).unwrap();
    for program in shells() {
        let kind = ShellKind::of(&program);
        let start = kind.interactive(&[], scripts.path());
        let mut terminal = Terminal::start(&program, start, scripts.path());
        terminal.until("a prompt", Terminal::at_a_prompt);
        let pastes = terminal.screen.takes_pastes();
        let quoted = |start: &str, end: &str| match kind {
            ShellKind::PowerShell => format!("echo ('{start}' + '{end}')"),
            _ => format!("echo {start}''{end}"),
        };
        let lines = [
            quoted("fir", "st"),
            quoted("sec", "ond"),
            quoted("thi", "rd"),
        ];
        terminal.pty.write(kind.typing(&lines.join("\n"), pastes));
        terminal.until("what was typed", |terminal| terminal.drawn.contains("thi"));
        // Long enough for a line that was run to show what it printed.
        std::thread::sleep(Duration::from_secs(1));
        while let Ok(PtyEvent::Output(bytes)) = terminal.events.try_recv() {
            let fed = terminal.screen.feed(&bytes);
            terminal.drawn.push_str(&fed.text);
        }
        assert!(terminal.at_a_prompt(), "{program:?}: {:?}", terminal.drawn);
        assert!(!terminal.drawn.contains("first"), "{program:?}");
        terminal.pty.write("\r");
        terminal.until("the last line's output", |terminal| {
            terminal.drawn.contains("third")
        });
        let at = |text: &str| terminal.drawn.find(text).unwrap();
        assert!(at("first") < at("second") && at("second") < at("third"));
    }
}

/// The history may leave a command out; it is still told by its own name.
#[test]
fn a_command_the_history_leaves_out_has_its_name() {
    let scripts = tempfile::tempdir().unwrap();
    shell::write_scripts(scripts.path()).unwrap();
    for program in shells() {
        if ShellKind::of(&program) != ShellKind::Bash {
            continue;
        }
        let start = ShellKind::Bash.interactive(&[], scripts.path());
        let mut terminal = Terminal::start(&program, start, scripts.path());
        terminal.run("HISTCONTROL=ignoreboth");
        for command in ["echo first", " echo second", "echo first", "echo first"] {
            let ran = terminal.run(command);
            assert_eq!(ran.command.as_deref(), Some(command.trim()));
        }
    }
}

/// cmd says only that it waits: what runs is known by what was entered.
#[test]
fn cmds_commands_are_known_by_what_was_typed() {
    let Some(program) = cmd() else {
        return;
    };
    let folder = tempfile::tempdir().unwrap();
    let start = ShellKind::Cmd.interactive(&[], folder.path());
    let mut terminal = Terminal::start(&program, start, folder.path());
    let ran = terminal.run("echo out");
    assert_eq!(ran.command.as_deref(), Some("echo out"));
    assert_eq!(ran.state, BlockState::Finished { exit_code: None });
}

/// A shell oneiric does not know marks nothing; the system still says
/// whether it runs something.
#[test]
fn what_an_unknown_shell_runs_is_seen() {
    let (program, long) = if cfg!(windows) {
        let ping = "/c/Windows/System32/ping.exe -n 100 127.0.0.1";
        ("C:/Program Files/Git/usr/bin/dash.exe", ping)
    } else {
        ("/bin/sh", "sleep 100")
    };
    let program = Path::new(program);
    if !program.exists() {
        return;
    }
    let kind = ShellKind::of(program);
    assert_eq!(kind, ShellKind::Other);
    let folder = tempfile::tempdir().unwrap();
    let args = ["-i".to_owned()];
    let start = kind.interactive(&args, folder.path());
    let mut terminal = Terminal::start(program, start, folder.path());
    terminal.pty.write("echo rea''dy\r");
    terminal.until("a prompt", |terminal| terminal.drawn.contains("ready"));
    let until = |terminal: &Terminal, runs| {
        let deadline = Instant::now() + PATIENCE;
        while terminal.pty.runs_a_program() != runs {
            assert!(Instant::now() < deadline, "it never was {runs}");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    until(&terminal, false);
    terminal.pty.write(format!("{long}\r"));
    until(&terminal, true);
    // Ctrl+C
    terminal.pty.write("\x03");
    until(&terminal, false);
    terminal.pty.close();
    assert!(
        !terminal.pty.runs_a_program(),
        "nothing runs once it closed"
    );
}

/// Closing a terminal ends what its shell started, not only the shell: the
/// folder it ran in can be removed, which Windows refuses while a process
/// is in it.
#[test]
fn closing_a_terminal_ends_what_runs_in_it() {
    let Some(program) = shells().into_iter().next() else {
        return;
    };
    let kind = ShellKind::of(&program);
    let folder = tempfile::tempdir().unwrap();
    let beat = folder.path().join("beat");
    // A grandchild that keeps writing for as long as it lives.
    let command = match kind {
        ShellKind::PowerShell => {
            "powershell -NoProfile -Command { while (1) { Add-Content beat x; Start-Sleep -Milliseconds 50 } }"
        }
        _ => "sh -c 'while :; do echo x >> beat; sleep 0.05; done'; true",
    };
    let mut terminal = Terminal::start(&program, kind.running(command), folder.path());
    let written = || std::fs::metadata(&beat).map_or(0, |beat| beat.len());
    let deadline = Instant::now() + PATIENCE;
    while written() == 0 {
        assert!(Instant::now() < deadline, "it never started");
        let _ = terminal
            .events
            .recv_timeout(Duration::from_millis(50))
            .map(|event| match event {
                PtyEvent::Output(bytes) => {
                    for reply in terminal.screen.feed(&bytes).replies {
                        terminal.pty.write(reply);
                    }
                }
                PtyEvent::Exited(code) => panic!("it ended: {code:?}"),
            });
    }
    terminal.pty.close();
    terminal.until("the end", |terminal| terminal.exited.is_some());
    // The grandchild may outlive the shell by a moment.
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let before = written();
        std::thread::sleep(Duration::from_millis(500));
        if written() == before {
            break;
        }
        assert!(Instant::now() < deadline, "it still runs");
    }
}
