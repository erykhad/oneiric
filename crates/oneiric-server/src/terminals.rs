//! The daemon's terminals (ADR 0020): each thread's shells and scripts,
//! their screens, and what every program of a thread is told.
//!
//! [`Terminals`] owns them all, through `oneiric-pty`, whether or not a
//! client looks. They are observed, not recorded: nothing here is an event,
//! and no decision reads it. What a terminal showed is kept in a file per
//! thread in the state directory's `terminals`, so it can be shown again
//! after a restart; a file that cannot be read is worth no more than its
//! scrollback, and is dropped.
//!
//! A thread's terminals end with it: closed for good when it is deleted
//! (before its worktree is removed, which Windows refuses while a shell is
//! in it), and closed but kept when it is archived, to open again with it.
//! They run on when a client looks away or goes.

use std::collections::HashMap;
use std::net::{Ipv4Addr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use oneiric_core::{TerminalPlace, ThreadId, WorkingFolder};
use oneiric_engine::EngineHandle;
use oneiric_protocol::settings::{TerminalFolder, TerminalSettings};
use oneiric_protocol::terminal::{
    WireBlock, WireBlockState, WireOpenTerminal, WireScript, WireTerminal, WireTerminalKind,
    WireTerminalState,
};
use oneiric_pty::shell::{self, ShellKind};
use oneiric_pty::{
    Block, BlockState, EnvSources, Launch, Pty, PtyEvent, Restored, Screen, Size, environment,
};
use oneiric_settings::Loaded;
use tokio::sync::{broadcast, watch};

mod connection;
mod saved;
mod scripts;

pub(crate) use connection::{Following, changed};

/// How many changes a client may fall behind before it gets its terminals'
/// screens again instead.
const LIVE_CAPACITY: usize = 256;
/// How often what terminals show is written down while it changes.
const SAVE_EVERY: Duration = Duration::from_secs(15);
/// A shell that ends sooner than this did not start as it should: its
/// terminal stays, to show why. One the user ended closes its terminal.
const SHORT_LIFE: Duration = Duration::from_secs(2);
/// How long a terminal whose shell ended is still kept for a restart,
/// though it no longer shows: a system that shuts down ends every shell,
/// often before it tells the daemon, and those were not ended by the user.
const LEAVING: Duration = Duration::from_secs(10);
/// Where threads' ports start, and how many each has.
const FIRST_PORT: u16 = 20_000;
const PORTS_EACH: u16 = 10;
/// How many threads' ports there are before they start over.
const PORT_BLOCKS: u16 = 2_000;

/// The daemon's terminals. Clones share them.
#[derive(Clone)]
pub struct Terminals {
    inner: Arc<Inner>,
}

struct Inner {
    /// Where what they showed is kept.
    dir: PathBuf,
    /// Where the scripts shells start with are.
    shell_scripts: PathBuf,
    settings: watch::Receiver<Loaded>,
    /// Asked where a thread works; none until [`Terminals::follow`].
    engine: Mutex<Option<EngineHandle>>,
    threads: Mutex<HashMap<ThreadId, Vec<Terminal>>>,
    /// The first of each thread's ports, once it was asked for.
    ports: Mutex<HashMap<ThreadId, u16>>,
    changes: broadcast::Sender<Change>,
    next: AtomicU64,
}

/// What happened to a thread's terminals.
#[derive(Debug, Clone)]
pub(crate) struct Change {
    pub thread_id: ThreadId,
    pub what: What,
}

#[derive(Debug, Clone)]
pub(crate) enum What {
    /// The list, or something in it, changed ([`Terminals::list`]).
    List,
    /// A terminal shows something else altogether ([`Terminals::screen`]).
    Screen { id: u64 },
    /// A terminal wrote `text`, its `seq`-th output.
    Output {
        id: u64,
        seq: u64,
        text: String,
        blocks: Vec<WireBlock>,
        bell: bool,
    },
}

/// What a terminal shows, for a client that starts to look.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Shown {
    /// Its last output that is in `text`.
    pub seq: u64,
    pub size: Size,
    pub text: String,
    pub blocks: Vec<WireBlock>,
}

/// Why something was not done, for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// The request makes no sense now.
    Rejected(String),
    /// The machine did not do it.
    Failed(String),
}

struct Terminal {
    id: u64,
    tab: u64,
    kind: WireTerminalKind,
    /// What it runs, to run it again.
    launch: Launch,
    live: Arc<Mutex<Live>>,
    pty: Option<Pty>,
    /// When its shell ended, closing it: it does not show any more.
    left: Option<Instant>,
}

/// The part of a terminal its output changes.
struct Live {
    screen: Screen,
    seq: u64,
    /// Which start of its program this is, so an end of an earlier one
    /// changes nothing.
    run: u64,
    started: Instant,
    /// Its program ended, with this exit code if known.
    exited: Option<Option<i32>>,
    /// To type once the shell waits for a command.
    typed: Option<String>,
    /// The shell marks its prompts, so it is known when it waits.
    marks: bool,
    /// It changed since it was last written down.
    unsaved: bool,
}

/// What a terminal is started for.
struct Purpose {
    kind: WireTerminalKind,
    folder: PathBuf,
    typed: Option<String>,
    /// The shell the agent runs its commands in, not the user's.
    agents_shell: bool,
}

impl Terminals {
    /// Terminals started as `settings` say, which keep what they show in
    /// `state_dir`.
    pub fn new(state_dir: &Path, settings: watch::Receiver<Loaded>) -> Self {
        // Ids are never used again, across restarts too: a client may hold
        // on to one.
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(1, |now| now.as_millis());
        Self {
            inner: Arc::new(Inner {
                dir: state_dir.join("terminals"),
                shell_scripts: state_dir.join("shell-integration"),
                settings,
                engine: Mutex::default(),
                threads: Mutex::default(),
                ports: Mutex::default(),
                changes: broadcast::channel(LIVE_CAPACITY).0,
                next: AtomicU64::new(u64::try_from(now).unwrap_or(1)),
            }),
        }
    }

    /// Follow `engine`'s threads for as long as it runs: close what
    /// archived and deleted ones had open, and write down what terminals
    /// show as it changes.
    pub(crate) fn follow(&self, engine: EngineHandle) {
        *lock(&self.inner.engine) = Some(engine.clone());
        let terminals = self.clone();
        tokio::spawn(async move {
            terminals.forget_deleted(&engine).await;
            let Ok((_, mut threads)) = engine.open_stream(None, None).await else {
                return;
            };
            let mut save = tokio::time::interval(SAVE_EVERY);
            save.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    change = threads.next() => match change {
                        Ok(Some(change)) => terminals.thread_changed(&engine, change).await,
                        // The engine stopped.
                        Ok(None) | Err(_) => return,
                    },
                    _ = save.tick() => {
                        let terminals = terminals.clone();
                        let _ = tokio::task::spawn_blocking(move || terminals.save()).await;
                    }
                }
            }
        });
    }

    async fn thread_changed(&self, engine: &EngineHandle, change: oneiric_engine::Change) {
        use oneiric_engine::Change;
        match change {
            Change::ThreadRemoved { thread_id, .. } => self.forget(thread_id),
            // Threads hide one by one, or all with their project.
            Change::ThreadUpserted { thread, .. } if thread.archived_at.is_some() => {
                self.put_away(thread.id);
            }
            Change::ProjectUpserted { project, .. } if project.archived_at.is_some() => {
                let open: Vec<ThreadId> = lock(&self.inner.threads).keys().copied().collect();
                for thread_id in open {
                    let place = engine.terminal_place(thread_id).await;
                    if matches!(
                        place,
                        Ok(Err(oneiric_core::DecideError::ArchivedTerminals(_)))
                    ) {
                        self.put_away(thread_id);
                    }
                }
            }
            _ => {}
        }
    }

    /// Drop the files of threads deleted while nobody followed them.
    async fn forget_deleted(&self, engine: &EngineHandle) {
        for thread_id in saved::threads(&self.inner.dir) {
            if matches!(engine.working_folder(thread_id).await, Ok(None)) {
                self.forget(thread_id);
            }
        }
    }

    /// Close `thread_id`'s terminals and forget them: it was deleted.
    pub(crate) fn forget(&self, thread_id: ThreadId) {
        let closed = lock(&self.inner.threads).remove(&thread_id);
        lock(&self.inner.ports).remove(&thread_id);
        saved::remove(&self.inner.dir, thread_id);
        if closed.is_some() {
            self.tell(thread_id, What::List);
        }
    }

    /// Close `thread_id`'s terminals, to open again when the thread is
    /// looked at again: it was archived.
    fn put_away(&self, thread_id: ThreadId) {
        let mut threads = lock(&self.inner.threads);
        if let Some(terminals) = threads.get_mut(&thread_id) {
            terminals.retain(|terminal| !terminal.is_gone());
            self.save_thread(thread_id, terminals, true);
        }
        let closed = threads.remove(&thread_id);
        drop(threads);
        if closed.is_some() {
            self.tell(thread_id, What::List);
        }
    }

    /// Write down what every terminal shows, and close them all: the
    /// daemon stops.
    pub fn shut_down(&self) {
        let mut threads = lock(&self.inner.threads);
        for (thread_id, terminals) in threads.iter_mut() {
            terminals.retain(|terminal| !terminal.is_gone());
            self.save_thread(*thread_id, terminals, true);
        }
        threads.clear();
        // Let go of the engine, which holds on to this through its
        // executor.
        lock(&self.inner.engine).take();
    }

    /// Every change to any thread's terminals, from this call on.
    fn changes(&self) -> broadcast::Receiver<Change> {
        self.inner.changes.subscribe()
    }

    fn tell(&self, thread_id: ThreadId, what: What) {
        // With no client there is nobody to tell.
        let _ = self.inner.changes.send(Change { thread_id, what });
    }

    fn settings(&self) -> TerminalSettings {
        self.inner.settings.borrow().settings.terminal.clone()
    }

    /// Open `thread_id`'s terminals: those kept from before a restart (or
    /// from before it was archived), and a terminal thread's own. Does
    /// nothing if they are open. Blocks.
    fn open_thread(&self, thread_id: ThreadId, place: &TerminalPlace) {
        // Held throughout, so two clients do not open them twice.
        let mut threads = lock(&self.inner.threads);
        if threads.contains_key(&thread_id) {
            return;
        }
        let mut terminals = Vec::new();
        let kept = match self.settings().restore {
            true => saved::read(&self.inner.dir, thread_id),
            false => Vec::new(),
        };
        for kept in kept {
            let again = !matches!(kept.kind, WireTerminalKind::Command { .. });
            // The folder it was in may be gone, or no longer its own.
            let folder = Some(PathBuf::from(&kept.folder))
                .filter(|folder| folder.is_dir())
                .unwrap_or_else(|| self.start_folder(place));
            let purpose = Purpose {
                typed: match &kept.kind {
                    WireTerminalKind::Agent { command } => run_line(command),
                    _ => None,
                },
                kind: kept.kind,
                folder,
                agents_shell: false,
            };
            let (launch, marks) = match self.launch(thread_id, place, &purpose) {
                Ok(launch) => launch,
                Err(why) => {
                    tracing::warn!(%thread_id, ?why, "a kept terminal cannot open again");
                    continue;
                }
            };
            let size = Size::new(kept.cols, kept.rows);
            let restored = Restored {
                text: kept.text,
                blocks: kept.blocks.into_iter().map(block_from_wire).collect(),
            };
            let screen = Screen::restored(size, self.scrollback(), restored);
            let mut terminal = Terminal::new(kept.id, kept.tab, purpose, launch, marks, screen);
            if again {
                if let Err(err) = self.run(thread_id, &mut terminal) {
                    tracing::warn!(%thread_id, %err, "a kept terminal's shell did not start");
                }
            } else {
                lock(&terminal.live).exited = Some(None);
            }
            terminals.push(terminal);
        }
        if let Some(command) = &place.command
            && !terminals
                .iter()
                .any(|terminal| matches!(terminal.kind, WireTerminalKind::Agent { .. }))
        {
            let purpose = Purpose {
                kind: WireTerminalKind::Agent {
                    command: command.clone(),
                },
                folder: self.start_folder(place),
                typed: run_line(command),
                agents_shell: false,
            };
            match self.start(thread_id, place, purpose, Size::default(), None) {
                Ok(terminal) => terminals.insert(0, terminal),
                Err(why) => tracing::warn!(%thread_id, ?why, "a thread's terminal did not open"),
            }
        }
        threads.insert(thread_id, terminals);
    }

    /// Open a terminal in `thread_id`, or, for a script whose terminal is
    /// still there, run it there again. Its id. Blocks.
    fn open(
        &self,
        thread_id: ThreadId,
        place: &TerminalPlace,
        what: WireOpenTerminal,
        beside: Option<u64>,
        size: Size,
    ) -> Result<u64, Refusal> {
        self.open_thread(thread_id, place);
        let purpose = match what {
            WireOpenTerminal::Shell { typed } => Purpose {
                kind: WireTerminalKind::Shell,
                folder: self.start_folder(place),
                typed,
                agents_shell: false,
            },
            WireOpenTerminal::Script { name } => {
                let script = self
                    .scripts(place)?
                    .into_iter()
                    .find(|script| script.name == name)
                    .ok_or_else(|| {
                        Refusal::Rejected(format!("{} has no script {name:?}", scripts::FILE_NAME))
                    })?;
                if let Some(id) = self.run_again(thread_id, place, &script)? {
                    return Ok(id);
                }
                Purpose {
                    kind: WireTerminalKind::Command {
                        name: script.name,
                        command: script.command,
                    },
                    folder: folder_of(&place.folder),
                    typed: None,
                    agents_shell: false,
                }
            }
            WireOpenTerminal::AgentCommand { command } => Purpose {
                kind: WireTerminalKind::Command {
                    name: command.clone(),
                    command,
                },
                folder: folder_of(&place.folder),
                typed: None,
                agents_shell: true,
            },
        };
        let terminal = self.start(thread_id, place, purpose, size, beside)?;
        let id = terminal.id;
        let mut threads = lock(&self.inner.threads);
        let terminals = threads.entry(thread_id).or_default();
        // After the last one of its tab, so a tab's stay together.
        let at = terminals
            .iter()
            .rposition(|other| other.tab == terminal.tab)
            .map_or(terminals.len(), |last| last + 1);
        terminals.insert(at, terminal);
        self.save_thread(thread_id, terminals, true);
        drop(threads);
        self.tell(thread_id, What::List);
        self.tell(thread_id, What::Screen { id });
        Ok(id)
    }

    /// Run `script` in the terminal it last ran in, if that is there: it
    /// is started again unless it still runs. Its id.
    fn run_again(
        &self,
        thread_id: ThreadId,
        place: &TerminalPlace,
        script: &WireScript,
    ) -> Result<Option<u64>, Refusal> {
        let found = lock(&self.inner.threads)
            .get(&thread_id)
            .and_then(|terminals| {
                terminals.iter().find(|terminal| {
                    matches!(&terminal.kind, WireTerminalKind::Command { name, .. } if *name == script.name)
                })
            })
            .map(|terminal| (terminal.id, lock(&terminal.live).exited.is_some()));
        let Some((id, ended)) = found else {
            return Ok(None);
        };
        if ended {
            // As the file and the settings have it now.
            let purpose = Purpose {
                kind: WireTerminalKind::Command {
                    name: script.name.clone(),
                    command: script.command.clone(),
                },
                folder: folder_of(&place.folder),
                typed: None,
                agents_shell: false,
            };
            let (launch, _) = self.launch(thread_id, place, &purpose)?;
            self.restart_with(id, Some((purpose.kind, launch)))?;
        }
        Ok(Some(id))
    }

    /// Run what terminal `id` ran again, on an empty screen, if it ended.
    /// Blocks.
    fn restart(&self, id: u64) {
        if let Err(why) = self.restart_with(id, None) {
            tracing::warn!(terminal = id, ?why, "a terminal did not start again");
        }
    }

    fn restart_with(
        &self,
        id: u64,
        with: Option<(WireTerminalKind, Launch)>,
    ) -> Result<(), Refusal> {
        let mut threads = lock(&self.inner.threads);
        let Some((thread_id, terminal)) = find(&mut threads, id) else {
            return Ok(());
        };
        {
            let mut live = lock(&terminal.live);
            if live.exited.is_none() {
                return Ok(());
            }
            live.screen = Screen::new(live.screen.size(), self.scrollback());
            live.exited = None;
            live.typed = match &terminal.kind {
                WireTerminalKind::Agent { command } => run_line(command),
                _ => None,
            };
        }
        if let Some((kind, launch)) = with {
            terminal.kind = kind;
            terminal.launch = launch;
        }
        let started = self.run(thread_id, terminal);
        if started.is_err() {
            lock(&terminal.live).exited = Some(None);
        }
        drop(threads);
        self.tell(thread_id, What::Screen { id });
        self.tell(thread_id, What::List);
        started.map_err(|err| Refusal::Failed(err.to_string()))
    }

    /// End terminal `id` and forget it.
    fn close(&self, id: u64) {
        let mut threads = lock(&self.inner.threads);
        let Some(thread_id) = find(&mut threads, id).map(|(thread_id, _)| thread_id) else {
            return;
        };
        if let Some(terminals) = threads.get_mut(&thread_id) {
            terminals.retain(|terminal| terminal.id != id);
            self.save_thread(thread_id, terminals, true);
        }
        drop(threads);
        self.tell(thread_id, What::List);
    }

    /// Type `text` into terminal `id`.
    fn input(&self, id: u64, text: String) {
        if let Some((_, terminal)) = find(&mut lock(&self.inner.threads), id)
            && let Some(pty) = &terminal.pty
        {
            pty.write(text);
        }
    }

    /// Terminal `id` is shown at `size` now.
    fn resize(&self, id: u64, size: Size) {
        let mut threads = lock(&self.inner.threads);
        let Some((_, terminal)) = find(&mut threads, id) else {
            return;
        };
        let mut live = lock(&terminal.live);
        if live.screen.size() == size {
            return;
        }
        live.screen.resize(size);
        if let Some(pty) = &terminal.pty
            && let Err(err) = pty.resize(size)
        {
            tracing::debug!(terminal = id, %err, "a terminal could not be resized");
        }
    }

    /// `thread_id`'s terminals, as they now are.
    fn list(&self, thread_id: ThreadId) -> Vec<WireTerminal> {
        lock(&self.inner.threads)
            .get(&thread_id)
            .into_iter()
            .flatten()
            .filter(|terminal| terminal.left.is_none())
            .map(Terminal::row)
            .collect()
    }

    /// What terminal `id` shows now.
    fn screen(&self, id: u64) -> Option<Shown> {
        let live = {
            let mut threads = lock(&self.inner.threads);
            Arc::clone(&find(&mut threads, id)?.1.live)
        };
        let mut live = lock(&live);
        Some(Shown {
            seq: live.seq,
            size: live.screen.size(),
            text: live.screen.snapshot(),
            blocks: live.screen.blocks().iter().map(block).collect(),
        })
    }

    /// The scripts a thread at `place` can run.
    fn scripts(&self, place: &TerminalPlace) -> Result<Vec<WireScript>, Refusal> {
        match scripts_file(place) {
            Some(file) => scripts::read(&file).map_err(Refusal::Rejected),
            None => Ok(Vec::new()),
        }
    }

    /// Make sure the file `place`'s scripts are in is there. Its path.
    fn edit_scripts(&self, place: &TerminalPlace) -> Result<PathBuf, Refusal> {
        let file = scripts_file(place).ok_or_else(|| {
            Refusal::Rejected("a thread in no project has no scripts; open a project first".into())
        })?;
        scripts::ensure(&file)
            .map(|()| file)
            .map_err(|err| Refusal::Failed(format!("creating {}: {err}", scripts::FILE_NAME)))
    }

    /// Start a new terminal for `purpose`.
    fn start(
        &self,
        thread_id: ThreadId,
        place: &TerminalPlace,
        purpose: Purpose,
        size: Size,
        beside: Option<u64>,
    ) -> Result<Terminal, Refusal> {
        let (launch, marks) = self.launch(thread_id, place, &purpose)?;
        let id = self.inner.next.fetch_add(1, Ordering::Relaxed);
        let tab = beside
            .and_then(|beside| {
                let threads = lock(&self.inner.threads);
                let terminals = threads.get(&thread_id)?;
                Some(terminals.iter().find(|other| other.id == beside)?.tab)
            })
            .unwrap_or(id);
        let screen = Screen::new(size, self.scrollback());
        let mut terminal = Terminal::new(id, tab, purpose, launch, marks, screen);
        self.run(thread_id, &mut terminal).map_err(|err| {
            let shell = terminal.launch.program.display();
            Refusal::Failed(format!("{shell} did not start: {err}"))
        })?;
        Ok(terminal)
    }

    /// How to start what `purpose` is for in `thread_id`, and whether it
    /// marks its prompts.
    fn launch(
        &self,
        thread_id: ThreadId,
        place: &TerminalPlace,
        purpose: &Purpose,
    ) -> Result<(Launch, bool), Refusal> {
        if !purpose.folder.is_dir() {
            return Err(Refusal::Rejected(format!(
                "the folder {} is not there",
                purpose.folder.display()
            )));
        }
        let settings = self.settings();
        let program = match purpose.agents_shell.then(agents_shell).flatten() {
            Some(program) => program,
            None => users_shell(&settings)?,
        };
        let kind = ShellKind::of(&program);
        let start = match &purpose.kind {
            WireTerminalKind::Command { command, .. } => kind.running(command),
            WireTerminalKind::Shell | WireTerminalKind::Agent { .. } => {
                if let Err(err) = shell::write_scripts(&self.inner.shell_scripts) {
                    tracing::warn!(%err, "shells will not mark their commands");
                }
                let args = match settings.arguments.is_empty() {
                    true => shell::default_args(kind),
                    false => settings.arguments,
                };
                kind.interactive(&args, &self.inner.shell_scripts)
            }
        };
        let mut env = environment(&EnvSources {
            own: self.own_variables(thread_id, place),
            user: settings.env,
            dotenv: place
                .project
                .as_ref()
                .filter(|_| settings.load_dot_env)
                .map(|root| Path::new(root.as_str()).join(".env")),
            venv_in: settings.activate_venv.then(|| purpose.folder.clone()),
        });
        env.extend(start.env);
        let marks = start.marks;
        let launch = Launch {
            program,
            args: start.args,
            folder: purpose.folder.clone(),
            env,
            without: oneiric_provider_claude::hosted_session_env()
                .iter()
                .map(|name| (*name).to_owned())
                .collect(),
        };
        Ok((launch, marks))
    }

    /// Run `terminal`'s program on its screen.
    fn run(&self, thread_id: ThreadId, terminal: &mut Terminal) -> std::io::Result<()> {
        let id = terminal.id;
        let (run, size) = {
            let mut live = lock(&terminal.live);
            live.run += 1;
            live.started = Instant::now();
            (live.run, live.screen.size())
        };
        // Weak: a terminal's own thread must not keep every other alive.
        let inner = Arc::downgrade(&self.inner);
        let live = Arc::downgrade(&terminal.live);
        let pty = Pty::start(&terminal.launch, size, move |event| {
            let (Some(inner), Some(live)) = (inner.upgrade(), live.upgrade()) else {
                return Vec::new();
            };
            let terminals = Terminals { inner };
            match event {
                PtyEvent::Output(bytes) => terminals.wrote(thread_id, id, run, &live, &bytes),
                PtyEvent::Exited(code) => {
                    terminals.exited(thread_id, id, run, &live, code);
                    Vec::new()
                }
            }
        })?;
        terminal.pty = Some(pty);
        Ok(())
    }

    /// Terminal `id` wrote `bytes`: what to type in reply.
    fn wrote(
        &self,
        thread_id: ThreadId,
        id: u64,
        run: u64,
        live: &Mutex<Live>,
        bytes: &[u8],
    ) -> Vec<String> {
        let mut live = lock(live);
        if live.run != run {
            return Vec::new();
        }
        let fed = live.screen.feed(bytes);
        live.seq += 1;
        live.unsaved = true;
        let mut replies = fed.replies;
        // One that does not mark its prompt is taken to be at it once it
        // writes anything.
        let waits = match live.marks {
            true => fed.blocks.iter().any(|b| b.state == BlockState::Prompt),
            false => !fed.text.trim().is_empty(),
        };
        if waits && let Some(typed) = live.typed.take() {
            replies.push(typed);
        }
        let listed = fed.about || !fed.blocks.is_empty();
        // Told under the lock, so outputs are told in order.
        self.tell(
            thread_id,
            What::Output {
                id,
                seq: live.seq,
                text: fed.text,
                blocks: fed.blocks.iter().map(block).collect(),
                bell: fed.bell,
            },
        );
        drop(live);
        if listed {
            self.tell(thread_id, What::List);
        }
        replies
    }

    /// Terminal `id`'s program ended.
    fn exited(
        &self,
        thread_id: ThreadId,
        id: u64,
        run: u64,
        live: &Mutex<Live>,
        code: Option<u32>,
    ) {
        let lived = {
            let mut live = lock(live);
            if live.run != run {
                return;
            }
            // Windows' codes are unsigned; people know them signed.
            live.exited = Some(code.map(u32::cast_signed));
            live.unsaved = true;
            live.started.elapsed()
        };
        let mut threads = lock(&self.inner.threads);
        if let Some((_, terminal)) = find(&mut threads, id)
            && terminal.kind == WireTerminalKind::Shell
            && lived >= SHORT_LIFE
        {
            terminal.left = Some(Instant::now());
        }
        drop(threads);
        self.tell(thread_id, What::List);
    }

    fn scrollback(&self) -> usize {
        usize::try_from(self.settings().scrollback).unwrap_or(usize::MAX)
    }

    /// Where the settings have a shell in `place` start.
    fn start_folder(&self, place: &TerminalPlace) -> PathBuf {
        match (self.settings().start_in, &place.project) {
            (TerminalFolder::Project, Some(root)) => PathBuf::from(root.as_str()),
            (TerminalFolder::Home, _) => home(),
            _ => folder_of(&place.folder),
        }
    }

    /// The variables of every program that runs in `thread_id`: the user's
    /// (from the settings) and oneiric's own. None if the thread is gone.
    pub(crate) async fn variables(&self, thread_id: ThreadId) -> Vec<(String, String)> {
        let engine = lock(&self.inner.engine).clone();
        let Some(engine) = engine else {
            return Vec::new();
        };
        let Ok(Ok(place)) = engine.terminal_place(thread_id).await else {
            return Vec::new();
        };
        let mut env = environment(&EnvSources {
            own: self.own_variables(thread_id, &place),
            user: self.settings().env,
            ..EnvSources::default()
        });
        // An agent runs its commands on no terminal.
        env.retain(|(name, _)| !matches!(name.as_str(), "TERM" | "COLORTERM" | "TERM_PROGRAM"));
        env
    }

    /// `ONEIRIC_WORKTREE`, `ONEIRIC_ROOT` and `ONEIRIC_PORT`.
    fn own_variables(&self, thread_id: ThreadId, place: &TerminalPlace) -> Vec<(String, String)> {
        let folder = folder_of(&place.folder);
        let root = place
            .project
            .as_ref()
            .map_or_else(|| folder.clone(), |root| PathBuf::from(root.as_str()));
        [
            ("ONEIRIC_WORKTREE", folder.to_string_lossy().into_owned()),
            ("ONEIRIC_ROOT", root.to_string_lossy().into_owned()),
            ("ONEIRIC_PORT", self.port_of(thread_id).to_string()),
        ]
        .map(|(name, value)| (name.to_owned(), value))
        .into()
    }

    /// The first of the ten ports that are `thread_id`'s: the same ones
    /// after a restart, unless something else took one meanwhile.
    fn port_of(&self, thread_id: ThreadId) -> u16 {
        let mut ports = lock(&self.inner.ports);
        if let Some(port) = ports.get(&thread_id) {
            return *port;
        }
        let first = u16::try_from(thread_id.get() % u64::from(PORT_BLOCKS)).unwrap_or(0);
        let port_of = |block: u16| FIRST_PORT + (block % PORT_BLOCKS) * PORTS_EACH;
        let port = (0..PORT_BLOCKS)
            .map(|step| port_of(first + step))
            .find(|port| !ports.values().any(|taken| taken == port) && free(*port))
            .unwrap_or_else(|| port_of(first));
        ports.insert(thread_id, port);
        port
    }

    /// Write down what changed since the last time.
    fn save(&self) {
        // One thread at a time, so terminals wait for no more than one.
        let open: Vec<ThreadId> = lock(&self.inner.threads).keys().copied().collect();
        for thread_id in open {
            if let Some(terminals) = lock(&self.inner.threads).get_mut(&thread_id) {
                let count = terminals.len();
                terminals.retain(|terminal| !terminal.is_gone());
                self.save_thread(thread_id, terminals, terminals.len() != count);
            }
        }
    }

    /// Write down what `thread_id`'s `terminals` show, if that changed or
    /// the list did (`listed`).
    fn save_thread(&self, thread_id: ThreadId, terminals: &[Terminal], listed: bool) {
        if !self.settings().restore || terminals.is_empty() {
            saved::remove(&self.inner.dir, thread_id);
            return;
        }
        let mut changed = false;
        for terminal in terminals {
            changed |= std::mem::take(&mut lock(&terminal.live).unsaved);
        }
        if !changed && !listed {
            return;
        }
        let kept: Vec<saved::Kept> = terminals.iter().map(Terminal::keep).collect();
        if let Err(err) = saved::write(&self.inner.dir, thread_id, &kept) {
            tracing::warn!(%thread_id, %err, "what a thread's terminals show was not kept");
        }
    }
}

impl Terminal {
    fn new(
        id: u64,
        tab: u64,
        purpose: Purpose,
        launch: Launch,
        marks: bool,
        screen: Screen,
    ) -> Self {
        Self {
            id,
            tab,
            kind: purpose.kind,
            launch,
            live: Arc::new(Mutex::new(Live {
                screen,
                seq: 0,
                run: 0,
                started: Instant::now(),
                exited: None,
                typed: purpose.typed,
                marks,
                unsaved: true,
            })),
            pty: None,
            left: None,
        }
    }

    /// Its shell ended long enough ago to be sure that the user did it.
    fn is_gone(&self) -> bool {
        self.left.is_some_and(|left| left.elapsed() >= LEAVING)
    }

    fn row(&self) -> WireTerminal {
        let live = lock(&self.live);
        WireTerminal {
            terminal_id: oneiric_protocol::terminal::TerminalId::new(self.id),
            tab: self.tab,
            kind: self.kind.clone(),
            shell: shell::name(&self.launch.program),
            title: live.screen.title().map(str::to_owned),
            folder: self.folder(&live),
            state: match live.exited {
                Some(exit_code) => WireTerminalState::Exited { exit_code },
                None if matches!(self.kind, WireTerminalKind::Command { .. })
                    || live.screen.running().is_some() =>
                {
                    WireTerminalState::Running
                }
                None => WireTerminalState::Idle,
            },
            port: live.screen.port().filter(|_| live.exited.is_none()),
        }
    }

    fn folder(&self, live: &Live) -> String {
        live.screen.folder().map_or_else(
            || self.launch.folder.to_string_lossy().into_owned(),
            str::to_owned,
        )
    }

    fn keep(&self) -> saved::Kept {
        let mut live = lock(&self.live);
        let folder = self.folder(&live);
        let size = live.screen.size();
        let shown = live.screen.keepsake();
        saved::Kept {
            id: self.id,
            tab: self.tab,
            kind: self.kind.clone(),
            folder,
            cols: size.cols,
            rows: size.rows,
            text: shown.text,
            blocks: shown.blocks.iter().map(block).collect(),
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Terminal `id` and its thread.
fn find(
    threads: &mut HashMap<ThreadId, Vec<Terminal>>,
    id: u64,
) -> Option<(ThreadId, &mut Terminal)> {
    threads.iter_mut().find_map(|(thread_id, terminals)| {
        let terminal = terminals.iter_mut().find(|terminal| terminal.id == id)?;
        Some((*thread_id, terminal))
    })
}

/// `command` as typing it and Enter sends it; nothing for a shell alone.
fn run_line(command: &str) -> Option<String> {
    (!command.trim().is_empty()).then(|| format!("{}\r", command.trim()))
}

fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

fn folder_of(folder: &WorkingFolder) -> PathBuf {
    match folder {
        WorkingFolder::Project(root) => PathBuf::from(root.as_str()),
        WorkingFolder::Worktree(path) => PathBuf::from(path),
        WorkingFolder::Home => home(),
    }
}

/// The file `place`'s scripts are in, if it is in a project.
fn scripts_file(place: &TerminalPlace) -> Option<PathBuf> {
    let project = Path::new(place.project.as_ref()?.as_str());
    Some(scripts::file(&folder_of(&place.folder), project))
}

/// The shell the settings name, or the system's.
fn users_shell(settings: &TerminalSettings) -> Result<PathBuf, Refusal> {
    let find = |name: &str| oneiric_process::resolve_program(name).ok();
    let Some(program) = settings
        .shell
        .as_deref()
        .map(str::trim)
        .filter(|program| !program.is_empty())
    else {
        return Ok(shell::system_default(find));
    };
    oneiric_process::resolve_program(program).map_err(|err| {
        Refusal::Rejected(format!(
            "the shell the settings name cannot be used: {err}; choose another under Terminal in \
             the settings"
        ))
    })
}

/// The shell Claude runs its commands in where that is not the user's: Git
/// Bash on Windows (`CLAUDE_CODE_GIT_BASH_PATH`, or the one that came with
/// the `git` on `PATH`).
fn agents_shell() -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    let told = std::env::var_os("CLAUDE_CODE_GIT_BASH_PATH").map(PathBuf::from);
    let with_git = || {
        let git = oneiric_process::resolve_program("git").ok()?;
        // `Git/cmd/git.exe`, or `Git/mingw64/bin/git.exe`.
        git.ancestors()
            .skip(1)
            .map(|folder| folder.join("bin").join("bash.exe"))
            .find(|bash| bash.is_file())
    };
    told.filter(|bash| bash.is_file()).or_else(with_git)
}

/// Whether nothing listens on `port` and the nine after it.
fn free(port: u16) -> bool {
    (port..port + PORTS_EACH).all(|port| TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok())
}

fn block(block: &Block) -> WireBlock {
    WireBlock {
        id: block.id,
        command: block.command.clone(),
        state: match block.state {
            BlockState::Prompt => WireBlockState::Prompt,
            BlockState::Running => WireBlockState::Running,
            BlockState::Finished { exit_code } => WireBlockState::Finished { exit_code },
        },
    }
}

fn block_from_wire(block: WireBlock) -> Block {
    Block {
        id: block.id,
        command: block.command,
        state: match block.state {
            WireBlockState::Prompt => BlockState::Prompt,
            WireBlockState::Running => BlockState::Running,
            WireBlockState::Finished { exit_code } => BlockState::Finished { exit_code },
        },
    }
}
