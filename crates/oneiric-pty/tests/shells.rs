//! Real shells on a real pseudo-terminal, their output taken in by a
//! screen as the daemon does.

// Tests may panic: that is how they fail.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use oneiric_pty::shell::{self, ShellKind, Start};
use oneiric_pty::{
    Block, BlockState, EnvSources, Launch, Pty, PtyEvent, Runs, Screen, Size, environment,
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
        Self::start_with(program, start, folder, Vec::new())
    }

    /// With variables of the user's.
    fn start_with(
        program: &Path,
        start: Start,
        folder: &Path,
        users: Vec<(String, String)>,
    ) -> Self {
        let mut env = environment(&EnvSources::default());
        env.extend(users);
        let env = start.environment(env);
        let (sender, events) = mpsc::channel();
        let size = Size { cols: 80, rows: 24 };
        let launch = Launch {
            program: program.to_owned(),
            args: start.args,
            folder: folder.to_owned(),
            env,
            without: Vec::new(),
            watched: true,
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

    /// What was drawn, without colours, moves and titles: a shell colours
    /// what is typed as it reads it.
    fn plain(&self) -> String {
        let mut plain = String::new();
        let mut chars = self.drawn.chars();
        while let Some(c) = chars.next() {
            if c != '\x1b' {
                plain.push(c);
                continue;
            }
            let ends: fn(&char) -> bool = match chars.next() {
                Some('[') => |c| ('@'..='~').contains(c),
                Some(']') => |c| matches!(c, '\x07' | '\x1b'),
                _ => continue,
            };
            // A title may end in two characters.
            if chars.by_ref().find(ends) == Some('\x1b') {
                chars.next();
            }
        }
        plain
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
        // Not by the prompt's own id: a prompt drawn again before anything
        // ran at it is another.
        let ended = |terminal: &Self| {
            let blocks = terminal.screen.blocks();
            let ended = |block: &&Block| matches!(block.state, BlockState::Finished { .. });
            let mut since = blocks.iter().filter(|block| block.id >= id);
            since.find(ended).cloned()
        };
        self.until(command, |terminal| {
            terminal.at_a_prompt() && ended(terminal).is_some()
        });
        ended(self).unwrap()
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
        // MSYS2's, where it installs them.
        found.push("C:/msys64/usr/bin/zsh.exe".into());
        found.push("C:/msys64/usr/bin/fish.exe".into());
    } else {
        // macOS's bash, 3.2, is too old to be marked.
        if !cfg!(target_os = "macos") {
            found.push("/bin/bash".into());
        }
        found.push("/bin/zsh".into());
        for folder in ["/usr/bin", "/usr/local/bin", "/opt/homebrew/bin"] {
            found.push(Path::new(folder).join("fish"));
        }
    }
    found.extend(more_shells());
    found.retain(|shell| shell.exists());
    found
}

/// Shells to test besides, wherever they are: a list as `PATH` is.
fn more_shells() -> Vec<PathBuf> {
    std::env::var_os("ONEIRIC_TEST_SHELLS")
        .map(|shells| std::env::split_paths(&shells).collect())
        .unwrap_or_default()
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
        assert!(terminal.plain().contains("a;b\\c"), "{program:?}");
        let failing = match kind {
            ShellKind::PowerShell => "cmd /c exit 3",
            ShellKind::Fish => "function three; return 3; end; three",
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
        let shown = terminal.screen.folder().unwrap();
        let shown = Path::new(shown)
            .canonicalize()
            .unwrap_or_else(|err| panic!("{program:?} is in {shown:?}: {err}"));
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
        terminal.until("what was typed", |terminal| {
            terminal.plain().contains("thi")
        });
        // Long enough for a line that was run to show what it printed.
        std::thread::sleep(Duration::from_secs(1));
        while let Ok(PtyEvent::Output(bytes)) = terminal.events.try_recv() {
            let fed = terminal.screen.feed(&bytes);
            terminal.drawn.push_str(&fed.text);
        }
        assert!(terminal.at_a_prompt(), "{program:?}: {:?}", terminal.drawn);
        assert!(
            !terminal.plain().contains("first"),
            "{program:?}: {:?}",
            terminal.drawn
        );
        terminal.pty.write("\r");
        terminal.until("the last line's output", |terminal| {
            terminal.plain().contains("third")
        });
        let plain = terminal.plain();
        let at = |text: &str| plain.find(text).unwrap();
        assert!(at("first") < at("second") && at("second") < at("third"));
    }
}

/// zsh reads the user's files as if nothing came before them, and is marked
/// from its first prompt whatever they do to it: many themes set the prompt
/// again each time.
#[test]
fn a_zsh_with_a_theme_is_marked_and_reads_the_users_files() {
    let scripts = tempfile::tempdir().unwrap();
    shell::write_scripts(scripts.path()).unwrap();
    let home = tempfile::tempdir().unwrap();
    let write = |file, text| std::fs::write(home.path().join(file), text).unwrap();
    write(".zshenv", "seen=env\n");
    write(
        ".zshrc",
        "seen=$seen-rc\ntheme() { PROMPT=\"theme $? > \" }\nprecmd_functions+=(theme)\n\
         line() { (( ++lines )) }\nzle -N zle-line-init line\n",
    );
    for program in shells() {
        if ShellKind::of(&program) != ShellKind::Zsh {
            continue;
        }
        let start = ShellKind::Zsh.interactive(&[], scripts.path());
        let users = home.path().to_string_lossy().replace('\\', "/");
        let users = vec![("ZDOTDIR".to_owned(), users)];
        let mut terminal = Terminal::start_with(&program, start, scripts.path(), users);
        for (command, code) in [
            ("echo $seen ${ZDOTDIR:t}", 0),
            ("(exit 4)", 4),
            ("echo lines-$lines", 0),
        ] {
            let ran = terminal.run(command);
            assert_eq!(ran.command.as_deref(), Some(command));
            assert_eq!(
                ran.state,
                BlockState::Finished {
                    exit_code: Some(code)
                }
            );
        }
        terminal.until("how it went", |terminal| {
            terminal.plain().contains("theme 4 >")
        });
        let folder = home.path().file_name().unwrap().to_string_lossy();
        let plain = terminal.plain();
        assert!(plain.contains(&format!("env-rc {folder}")), "{plain:?}");
        // The user's own line editor hook ran at every prompt.
        assert!(plain.contains("lines-3"), "{plain:?}");
    }
}

/// A plugin may take over what runs as zsh's line editor starts, at the
/// first prompt, which is when the marks of that prompt are made up for: it
/// still runs at every prompt, and so does what it wraps.
#[test]
fn what_hooks_zshs_line_editor_later_stays() {
    let scripts = tempfile::tempdir().unwrap();
    shell::write_scripts(scripts.path()).unwrap();
    let own = "own() { (( ++owns )) }\nzle -N zle-line-init own\n";
    let wraps = "later() { (( once++ )) && return\n\
                 zle -A zle-line-init saved; zle -N zle-line-init mine }\n\
                 mine() { (( ++lines )); zle saved }\nprecmd_functions+=(later)\n";
    let hooks = "autoload -Uz add-zle-hook-widget\nmine() { (( ++lines )) }\n\
                 later() { (( once++ )) || add-zle-hook-widget line-init mine }\n\
                 precmd_functions+=(later)\n";
    for program in shells() {
        if ShellKind::of(&program) != ShellKind::Zsh {
            continue;
        }
        for (rc, counted) in [(format!("{own}{wraps}"), "3-3"), (hooks.to_owned(), "3-")] {
            let home = tempfile::tempdir().unwrap();
            std::fs::write(home.path().join(".zshrc"), &rc).unwrap();
            let start = ShellKind::Zsh.interactive(&[], scripts.path());
            let users = home.path().to_string_lossy().replace('\\', "/");
            let users = vec![("ZDOTDIR".to_owned(), users)];
            let mut terminal = Terminal::start_with(&program, start, scripts.path(), users);
            terminal.run("true");
            terminal.run("true");
            terminal.run("echo counted $lines-$owns.");
            let expected = format!("counted {counted}");
            assert!(
                terminal.plain().contains(&expected),
                "{rc}: {:?}",
                terminal.plain()
            );
        }
    }
}

/// fish's prompt is the user's own: it sees how the last command went, and
/// can be wrapped as a virtual environment does.
#[test]
fn fishs_prompt_is_left_as_it_is() {
    let scripts = tempfile::tempdir().unwrap();
    shell::write_scripts(scripts.path()).unwrap();
    let home = tempfile::tempdir().unwrap();
    let config = home.path().join("fish");
    std::fs::create_dir(&config).unwrap();
    let prompt = "function fish_prompt\n  set -l went $status $pipestatus\n  \
                  echo -n \"went $went > \"\nend\n";
    std::fs::write(config.join("config.fish"), prompt).unwrap();
    for program in shells() {
        if ShellKind::of(&program) != ShellKind::Fish {
            continue;
        }
        let start = ShellKind::Fish.interactive(&[], scripts.path());
        let folder = home.path().to_string_lossy().replace('\\', "/");
        let users =
            ["XDG_CONFIG_HOME", "XDG_DATA_HOME"].map(|name| (name.to_owned(), folder.clone()));
        let mut terminal = Terminal::start_with(&program, start, scripts.path(), users.into());
        terminal.run("true | false");
        terminal.until("how it went", |terminal| {
            terminal.plain().contains("went 1 0 1 >")
        });
        let venv = "functions -c fish_prompt _old_fish_prompt; \
                    function fish_prompt; echo -n '(venv) '; _old_fish_prompt; end";
        let ran = terminal.run(venv);
        assert_eq!(ran.command.as_deref(), Some(venv));
        let ran = terminal.run("true");
        assert_eq!(ran.state, BlockState::Finished { exit_code: Some(0) });
        let plain = terminal.plain();
        assert!(plain.contains("(venv) went"), "{plain:?}");
        assert!(!plain.contains("call stack"), "{plain:?}");
        let ours = terminal.run("functions fish_prompt | string match -q '*oneiric*'");
        assert_eq!(ours.state, BlockState::Finished { exit_code: Some(1) });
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
        // From the shell's own folder: it is not on every PATH.
        (
            "C:/Program Files/Git/usr/bin/dash.exe",
            "/usr/bin/sleep 100",
        )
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
        while (terminal.pty.runs() != Runs::Nothing) != runs {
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
        terminal.pty.runs() == Runs::Nothing,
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
