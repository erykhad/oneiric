//! A program on a pseudo-terminal: its output as it comes, its input, its
//! size, and its end.

use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};

use crate::Size;

/// How long a terminal whose program has ended waits for the last of its
/// output (something it left behind may hold the terminal open).
const LAST_OUTPUT: Duration = Duration::from_secs(1);

/// The most input that waits for a program and is still answered on top: one
/// that asks and never reads would fill the memory.
const MOST_WAITING: usize = 64 * 1024;

/// What to run on a pseudo-terminal, and where.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Launch {
    pub program: PathBuf,
    pub args: Vec<String>,
    /// The folder it starts in.
    pub folder: PathBuf,
    /// Set over the daemon's own variables.
    pub env: Vec<(String, String)>,
    /// Taken out of the daemon's own variables.
    pub without: Vec<String>,
    /// It is a shell, to ask the system what it runs
    /// ([`Pty::runs`]) until it says so itself
    /// ([`Pty::says_what_it_runs`]).
    pub watched: bool,
}

/// What a shell runs ([`Pty::runs`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Runs {
    Nothing,
    /// Only another shell, which may be one it became and waits at its
    /// prompt, or one that works through a script.
    AShell,
    AProgram,
}

/// What comes from a program on a pseudo-terminal, on threads of its own.
#[derive(Debug, PartialEq, Eq)]
pub enum PtyEvent {
    Output(Vec<u8>),
    /// It ended, with this exit code if it could be read. Nothing follows.
    Exited(Option<u32>),
}

type Master = Arc<Mutex<Option<Box<dyn MasterPty + Send>>>>;
type Killer = Arc<Mutex<Option<Box<dyn ChildKiller + Send + Sync>>>>;

/// A program running on a pseudo-terminal. Dropping it, or
/// [`Pty::close`], ends the program and what it started there.
pub struct Pty {
    input: Input,
    master: Master,
    /// None once the program ended: its process id may be another's then.
    killer: Killer,
    /// The program's process id.
    process: Option<u32>,
    /// What the program is called ([`stem`]).
    #[cfg(windows)]
    name: String,
    /// What it runs, if it is watched.
    #[cfg(windows)]
    programs: Option<oneiric_process::Programs>,
}

/// What is typed, on its way to the program.
#[derive(Clone)]
struct Input {
    typed: mpsc::Sender<Vec<u8>>,
    /// The bytes it has not taken yet.
    waiting: Arc<AtomicUsize>,
}

impl Input {
    fn send(&self, bytes: Vec<u8>) {
        self.waiting.fetch_add(bytes.len(), Ordering::Relaxed);
        let _ = self.typed.send(bytes);
    }

    fn is_full(&self) -> bool {
        self.waiting.load(Ordering::Relaxed) > MOST_WAITING
    }
}

impl Pty {
    /// Start `launch` on a terminal of `size`, telling `on_event` of its
    /// output and its end. What it returns is typed in reply.
    pub fn start(
        launch: &Launch,
        size: Size,
        on_event: impl FnMut(PtyEvent) -> Vec<String> + Send + 'static,
    ) -> io::Result<Self> {
        let pair = native_pty_system()
            .openpty(pty_size(size))
            .map_err(io::Error::other)?;
        let mut command = CommandBuilder::new(as_the_system_writes(&launch.program));
        command.args(&launch.args);
        command.cwd(&launch.folder);
        for name in &launch.without {
            command.env_remove(name);
        }
        for (name, value) in &launch.env {
            command.env(name, value);
        }
        let mut output = pair.master.try_clone_reader().map_err(io::Error::other)?;
        let mut writer = pair.master.take_writer().map_err(io::Error::other)?;
        let mut child = pair
            .slave
            .spawn_command(command)
            .map_err(io::Error::other)?;
        // Held on, it would keep the terminal open after the program ends.
        drop(pair.slave);
        let killer: Killer = Arc::new(Mutex::new(Some(child.clone_killer())));
        let process = child.process_id();
        #[cfg(windows)]
        let programs = process
            .filter(|_| launch.watched)
            .and_then(|process| oneiric_process::Programs::of(process).ok());
        let master: Master = Arc::new(Mutex::new(Some(pair.master)));

        let (sender, typed) = mpsc::channel::<Vec<u8>>();
        let waiting = Arc::new(AtomicUsize::new(0));
        let input = Input {
            typed: sender,
            waiting: Arc::clone(&waiting),
        };
        // Of its own: a program that does not read its input blocks it.
        thread("pty-input", move || {
            while let Ok(bytes) = typed.recv() {
                let written = writer.write_all(&bytes).and_then(|()| writer.flush());
                waiting.fetch_sub(bytes.len(), Ordering::Relaxed);
                if written.is_err() {
                    return;
                }
            }
        })?;

        let on_event = Arc::new(Mutex::new(on_event));
        let (ended, output_ended) = mpsc::channel::<()>();
        let events = Arc::clone(&on_event);
        let reply = input.clone();
        thread("pty-output", move || {
            // Dropped as the output ends, whatever ends it.
            let _ended = ended;
            let mut buffer = vec![0; 64 * 1024];
            loop {
                match output.read(&mut buffer) {
                    Ok(0) => return,
                    Ok(read) => {
                        for text in tell(&events, PtyEvent::Output(buffer[..read].to_vec())) {
                            if !reply.is_full() {
                                reply.send(text.into_bytes());
                            }
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                    // How a terminal nobody holds any more reads on Unix.
                    Err(_) => return,
                }
            }
        })?;

        let waited = Arc::clone(&master);
        let ended_killer = Arc::clone(&killer);
        thread("pty-wait", move || {
            let code = child.wait().ok().map(|status| status.exit_code());
            drop(take(&ended_killer));
            // Windows ends the output only once the console is closed.
            drop(take(&waited));
            let _ = output_ended.recv_timeout(LAST_OUTPUT);
            tell(&on_event, PtyEvent::Exited(code));
        })?;

        Ok(Self {
            input,
            master,
            killer,
            process,
            #[cfg(windows)]
            name: stem(&launch.program.to_string_lossy()),
            #[cfg(windows)]
            programs,
        })
    }

    /// What the program, a shell, runs now, for one that does not say so
    /// itself. Asks the system.
    ///
    /// On Unix that is whether the terminal's foreground is another's, so
    /// what runs in the background does not count. Windows has no
    /// foreground: there it is what was started from the shell and still
    /// runs, if it is [`Launch::watched`].
    pub fn runs(&self) -> Runs {
        let Some(process) = self.process else {
            return Runs::Nothing;
        };
        // Held, so the id is the program's for as long as it is asked about.
        let master = self.master.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(master) = &*master else {
            return Runs::Nothing;
        };
        #[cfg(unix)]
        let runs = {
            let front = master
                .process_group_leader()
                .and_then(|group| u32::try_from(group).ok());
            match front.is_some_and(|group| group != 0 && group != process) {
                true => Runs::AProgram,
                false => Runs::Nothing,
            }
        };
        #[cfg(windows)]
        let runs = {
            let _ = (master, process);
            let names = self.programs.as_ref().map(oneiric_process::Programs::names);
            let names = names.and_then(Result::ok).unwrap_or_default();
            // A shell may start itself again to run a program, and what draws
            // a console is none.
            names
                .iter()
                .map(|name| stem(name))
                .filter(|name| *name != self.name && name != "conhost")
                .map(|name| match SHELLS.contains(&name.as_str()) {
                    true => Runs::AShell,
                    false => Runs::AProgram,
                })
                .max()
                .unwrap_or(Runs::Nothing)
        };
        runs
    }

    /// The program, a shell, marks its commands: the system is not asked any
    /// more, and what it runs may leave the job that told of it.
    pub fn says_what_it_runs(&self) -> io::Result<()> {
        #[cfg(windows)]
        if let Some(programs) = &self.programs {
            programs.let_go()?;
        }
        Ok(())
    }

    /// Type `bytes` into it. Nothing happens once it has ended.
    pub fn write(&self, bytes: impl Into<Vec<u8>>) {
        self.input.send(bytes.into());
    }

    pub fn resize(&self, size: Size) -> io::Result<()> {
        match &*self.master.lock().unwrap_or_else(PoisonError::into_inner) {
            Some(master) => master.resize(pty_size(size)).map_err(io::Error::other),
            None => Ok(()),
        }
    }

    /// End the program and everything it started that is still on its
    /// terminal. [`PtyEvent::Exited`] follows. Returns at once.
    pub fn close(&self) {
        let master = take(&self.master);
        let killer = take(&self.killer);
        if master.is_none() && killer.is_none() {
            return;
        }
        // Off this thread: closing a console may wait for its programs,
        // and hanging up gives the shell a moment before killing it. If no
        // thread can be started, both are dropped here, which closes the
        // terminal all the same.
        let _ = thread("pty-close", move || {
            drop(master);
            if let Some(mut killer) = killer {
                let _ = killer.kill();
            }
        });
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        self.close();
    }
}

/// `program` with Windows' own slashes there: cmd takes the end of
/// `C:/Windows/System32/cmd.exe` for its `/c`.
fn as_the_system_writes(program: &Path) -> PathBuf {
    if cfg!(windows) {
        program.components().collect()
    } else {
        program.to_owned()
    }
}

#[cfg(windows)]
const SHELLS: [&str; 10] = [
    "ash",
    "bash",
    "cmd",
    "dash",
    "fish",
    "nu",
    "powershell",
    "pwsh",
    "sh",
    "zsh",
];

/// The name of a program's file, as Windows compares it.
#[cfg(windows)]
fn stem(program: &str) -> String {
    Path::new(program)
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase()
}

fn take<T>(held: &Mutex<Option<T>>) -> Option<T> {
    held.lock().unwrap_or_else(PoisonError::into_inner).take()
}

fn tell(on_event: &Mutex<impl FnMut(PtyEvent) -> Vec<String>>, event: PtyEvent) -> Vec<String> {
    (on_event.lock().unwrap_or_else(PoisonError::into_inner))(event)
}

fn thread(name: &str, run: impl FnOnce() + Send + 'static) -> io::Result<()> {
    std::thread::Builder::new()
        .name(name.into())
        .spawn(run)
        .map(drop)
}

fn pty_size(size: Size) -> PtySize {
    PtySize {
        rows: size.rows,
        cols: size.cols,
        pixel_width: 0,
        pixel_height: 0,
    }
}
