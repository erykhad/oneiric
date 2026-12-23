//! The daemon's terminals (ADR 0027): each thread's shells and scripts,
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
//!
//! Locks are taken in this order, and none is held while a program starts,
//! a screen is drawn or a file is written but the ones made for that:
//! a thread's in [`Inner::opening`], [`Inner::saving`],
//! [`Inner::threads`], a terminal's [`Live`], [`Inner::channels`].

use std::collections::{BTreeSet, HashMap};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use oneiric_core::{DecideError, ProjectRoot, TerminalPlace, ThreadId, WorkingFolder};
use oneiric_engine::EngineHandle;
use oneiric_protocol::settings::{TerminalFolder, TerminalSettings, TerminalShell};
use oneiric_protocol::terminal::{
    WireBlock, WireBlockState, WireOpenTerminal, WireScript, WireTerminal, WireTerminalKind,
    WireTerminalState,
};
use oneiric_pty::shell::{self, ShellKind};
use oneiric_pty::{
    Block, BlockState, EnvSources, Launch, Pty, PtyEvent, Restored, Runs, Screen, Size,
    environment, find_venv,
};
use oneiric_settings::Loaded;
use tokio::sync::{Notify, broadcast, watch};

mod connection;
mod files;
mod saved;
mod scripts;

pub(crate) use connection::{Following, changed};

/// How many changes a client may fall behind before it gets its terminals'
/// screens again instead.
const LIVE_CAPACITY: usize = 1024;
/// How often what terminals show is written down while it changes.
const SAVE_EVERY: Duration = Duration::from_secs(15);
/// How long after something happened in a shell that does not mark its
/// commands it is looked at for whether one runs: it takes a moment to start.
const LOOK_AFTER: Duration = Duration::from_millis(500);
/// How long a shell that is to mark its prompts has for the first, unless
/// it still runs something as it starts: its user's own files may keep it
/// from ever doing so.
const MARKS_WITHIN: Duration = Duration::from_secs(10);
/// A shell that ends sooner than this did not start as it should: its
/// terminal stays, to show why. One the user ended closes its terminal.
const SHORT_LIFE: Duration = Duration::from_secs(2);
/// How long a terminal whose shell ended is still kept for a restart,
/// though it no longer shows: a system that shuts down ends every shell,
/// often before it tells the daemon, and those were not ended by the user.
const LEAVING: Duration = Duration::from_secs(10);
/// How long a shell asked to clear its screen has for it: what it scrolls
/// away as it does is not kept.
const CLEARING: Duration = Duration::from_secs(1);
/// What has a shell clear its screen and draw its prompt again (Ctrl+L).
const CLEAR_KEY: &str = "\x0c";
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
    /// Held while a thread's terminals are first opened, or put away, so
    /// that happens once at a time.
    opening: Mutex<HashMap<ThreadId, Arc<Mutex<()>>>>,
    /// Held while one thread's are written down, so an older look never
    /// replaces a newer.
    saving: Mutex<()>,
    threads: Mutex<HashMap<ThreadId, Vec<Terminal>>>,
    /// The first of each thread's ports, once it was asked for.
    ports: Mutex<HashMap<ThreadId, u16>>,
    /// Where what happens to the terminals of a thread someone follows is
    /// told.
    channels: Mutex<HashMap<ThreadId, broadcast::Sender<What>>>,
    /// Something happened in a shell that does not mark its commands
    /// ([`Terminals::look`]).
    stirred: Notify,
    next: AtomicU64,
}

/// What happened to a thread's terminals.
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
    pub scrollback: usize,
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

impl Refusal {
    fn why(&self) -> &str {
        match self {
            Self::Rejected(why) | Self::Failed(why) => why,
        }
    }
}

struct Terminal {
    about: About,
    pty: Option<Arc<Pty>>,
    /// When its shell ended, closing it: it does not show any more.
    left: Option<Instant>,
}

/// What a terminal is, to look at without holding on to every other.
#[derive(Clone)]
struct About {
    id: u64,
    tab: u64,
    kind: WireTerminalKind,
    /// The program it runs, and where that started.
    program: PathBuf,
    folder: PathBuf,
    /// It runs in the shell the agent runs its commands in.
    agents_shell: bool,
    live: Arc<Mutex<Live>>,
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
    shell: ShellKind,
    /// The shell marks its prompts, so it is known when it waits.
    marks: bool,
    /// It did so: what it runs is known from its marks alone.
    marked: bool,
    /// The system is set to tell what it runs, until it says so itself
    /// ([`Pty::says_what_it_runs`]).
    watched: bool,
    /// Something happened in it since it was looked at, and it marked
    /// nothing ([`Terminals::look`]).
    stirred: bool,
    /// It runs a program, as far as the system says, and marked nothing.
    busy: bool,
    /// To type once the shell waits for a command.
    typed: Option<Typed>,
    /// Something was typed at the prompt that waits.
    line: bool,
    /// What scrolls away until then was cleared.
    clearing: Option<Instant>,
    /// It changed since it was last written down.
    unsaved: bool,
}

/// What is typed into a shell for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Typed {
    text: String,
    /// It is run, not left at the prompt.
    run: bool,
}

/// What a terminal is started for.
struct Purpose {
    kind: WireTerminalKind,
    folder: PathBuf,
    typed: Option<Typed>,
    /// The shell the agent runs its commands in, not the user's.
    agents_shell: bool,
}

/// How a terminal's program is started.
struct Start {
    launch: Launch,
    shell: ShellKind,
    marks: bool,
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
                opening: Mutex::default(),
                saving: Mutex::default(),
                threads: Mutex::default(),
                ports: Mutex::default(),
                channels: Mutex::default(),
                stirred: Notify::new(),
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
            let looks = async {
                loop {
                    terminals.inner.stirred.notified().await;
                    tokio::time::sleep(LOOK_AFTER).await;
                    terminals.away(Self::look).await;
                }
            };
            tokio::pin!(looks);
            loop {
                tokio::select! {
                    () = &mut looks => return,
                    change = threads.next() => match change {
                        Ok(Some(change)) => terminals.thread_changed(&engine, change).await,
                        // The engine stopped.
                        Ok(None) | Err(_) => return,
                    },
                    _ = save.tick() => terminals.away(|terminals| terminals.save()).await,
                }
            }
        });
    }

    /// Run `work`, which waits for files or programs, off the async
    /// threads.
    async fn away(&self, work: impl FnOnce(&Self) + Send + 'static) {
        let terminals = self.clone();
        if let Err(err) = tokio::task::spawn_blocking(move || work(&terminals)).await {
            tracing::error!(%err, "work on terminals did not finish");
        }
    }

    async fn thread_changed(&self, engine: &EngineHandle, change: oneiric_engine::Change) {
        use oneiric_engine::Change;
        match change {
            Change::ThreadRemoved { thread_id, .. } => self.forget(thread_id).await,
            // Threads hide one by one, or all with their project.
            Change::ThreadUpserted { thread, .. } if thread.archived_at.is_some() => {
                self.settle(engine, thread.id).await;
            }
            Change::ProjectUpserted { project, .. } if project.archived_at.is_some() => {
                let open: Vec<ThreadId> = lock(&self.inner.threads).keys().copied().collect();
                for thread_id in open {
                    self.settle(engine, thread_id).await;
                }
            }
            _ => {}
        }
    }

    /// Close `thread_id`'s terminals if they can be open no more: forget
    /// them if it was deleted, keep them for later if it was archived.
    /// Whether they can be open.
    async fn settle(&self, engine: &EngineHandle, thread_id: ThreadId) -> bool {
        match engine.terminal_place(thread_id).await {
            Ok(Err(DecideError::UnknownThread(_))) => self.forget(thread_id).await,
            Ok(Err(_)) => {
                self.away(move |terminals| terminals.put_away(thread_id))
                    .await;
            }
            // With no engine there is nobody left to close them for but
            // the daemon, as it stops.
            Ok(Ok(_)) | Err(_) => return true,
        }
        false
    }

    /// Drop the files of threads deleted while nobody followed them.
    async fn forget_deleted(&self, engine: &EngineHandle) {
        for thread_id in saved::threads(&self.inner.dir) {
            if matches!(engine.working_folder(thread_id).await, Ok(None)) {
                self.forget(thread_id).await;
            }
        }
    }

    /// Close `thread_id`'s terminals and forget them: it was deleted.
    pub(crate) async fn forget(&self, thread_id: ThreadId) {
        self.away(move |terminals| {
            let opening = terminals.opening(thread_id);
            let _opening = lock(&opening);
            let _saving = lock(&terminals.inner.saving);
            let closed = lock(&terminals.inner.threads).remove(&thread_id);
            lock(&terminals.inner.ports).remove(&thread_id);
            lock(&terminals.inner.opening).remove(&thread_id);
            saved::remove(&terminals.inner.dir, thread_id);
            if closed.is_some() {
                terminals.listed(thread_id);
            }
        })
        .await;
    }

    /// Close `thread_id`'s terminals, to open again when the thread is
    /// looked at again: it was archived.
    fn put_away(&self, thread_id: ThreadId) {
        let opening = self.opening(thread_id);
        let _opening = lock(&opening);
        self.save_thread(thread_id, true);
        if lock(&self.inner.threads).remove(&thread_id).is_some() {
            self.listed(thread_id);
        }
    }

    /// Write down what every terminal shows, and close them all: the
    /// daemon stops.
    pub fn shut_down(&self) {
        let open: Vec<ThreadId> = lock(&self.inner.threads).keys().copied().collect();
        for thread_id in open {
            self.save_thread(thread_id, true);
        }
        lock(&self.inner.threads).clear();
        // Let go of the engine, which holds on to this through its
        // executor.
        lock(&self.inner.engine).take();
    }

    /// Held while `thread_id`'s terminals are opened or put away.
    fn opening(&self, thread_id: ThreadId) -> Arc<Mutex<()>> {
        Arc::clone(lock(&self.inner.opening).entry(thread_id).or_default())
    }

    /// Every change to `thread_id`'s terminals, from this call on.
    fn changes(&self, thread_id: ThreadId) -> broadcast::Receiver<What> {
        lock(&self.inner.channels)
            .entry(thread_id)
            .or_insert_with(|| broadcast::channel(LIVE_CAPACITY).0)
            .subscribe()
    }

    fn tell(&self, thread_id: ThreadId, what: What) {
        let mut channels = lock(&self.inner.channels);
        // With no client there is nobody to tell.
        if channels
            .get(&thread_id)
            .is_some_and(|channel| channel.send(what).is_err())
        {
            channels.remove(&thread_id);
        }
    }

    /// `thread_id` has more or fewer terminals: tell of it.
    fn listed(&self, thread_id: ThreadId) {
        self.tell(thread_id, What::List);
    }

    /// The user's settings, for what no project overrides.
    fn settings(&self) -> TerminalSettings {
        self.inner.settings.borrow().settings.terminal.clone()
    }

    /// The settings of a thread at `place`, as its project has them.
    fn settings_at(&self, place: &TerminalPlace) -> TerminalSettings {
        let project = place.project.as_ref().map(ProjectRoot::as_str);
        let loaded = self.inner.settings.borrow();
        loaded.settings_for(project).terminal.clone()
    }

    /// Open `thread_id`'s terminals: those kept from before a restart (or
    /// from before it was archived), and a terminal thread's own. Does
    /// nothing if they are open. Blocks.
    fn open_thread(&self, thread_id: ThreadId, place: &TerminalPlace) {
        // Held throughout, so two clients do not open them twice.
        let opening = self.opening(thread_id);
        let _opening = lock(&opening);
        if lock(&self.inner.threads).contains_key(&thread_id) {
            return;
        }
        let kept = match self.settings().restore {
            true => saved::read(&self.inner.dir, thread_id),
            false => Vec::new(),
        };
        let mut terminals: Vec<Terminal> = kept
            .into_iter()
            .map(|kept| self.open_kept(thread_id, place, kept))
            .collect();
        if let Some(command) = &place.command
            && !terminals
                .iter()
                .any(|terminal| matches!(terminal.about.kind, WireTerminalKind::Agent { .. }))
        {
            let purpose = Purpose {
                kind: WireTerminalKind::Agent {
                    command: command.clone(),
                },
                folder: self.start_folder(place),
                typed: run_line(command),
                agents_shell: false,
            };
            let id = self.inner.next.fetch_add(1, Ordering::Relaxed);
            let screen = Screen::new(Size::default(), self.scrollback());
            let terminal = self.start_or_say(thread_id, place, (id, id), purpose, screen);
            terminals.insert(0, terminal);
        }
        lock(&self.inner.threads).insert(thread_id, terminals);
        self.listed(thread_id);
    }

    /// A terminal as `kept` has it: a new shell under what it showed, or a
    /// command that ended.
    fn open_kept(&self, thread_id: ThreadId, place: &TerminalPlace, kept: saved::Kept) -> Terminal {
        let size = Size::new(kept.cols, kept.rows);
        let restored = Restored {
            text: kept.text,
            blocks: kept.blocks.into_iter().map(block_from_wire).collect(),
        };
        let screen = Screen::restored(size, self.scrollback(), restored);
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
            agents_shell: kept.agents_shell,
        };
        let names = (kept.id, kept.tab);
        if matches!(purpose.kind, WireTerminalKind::Command { .. }) {
            // It ran, and does not run again by itself.
            let program = PathBuf::from(kept.shell.unwrap_or_default());
            return Terminal::ended(names, purpose, program, screen);
        }
        self.start_or_say(thread_id, place, names, purpose, screen)
    }

    /// Start a terminal, or have it say why its shell did not start: it can
    /// be started again once that is put right.
    fn start_or_say(
        &self,
        thread_id: ThreadId,
        place: &TerminalPlace,
        names: (u64, u64),
        purpose: Purpose,
        screen: Screen,
    ) -> Terminal {
        let start = match self.start_of(thread_id, place, &purpose) {
            Ok(start) => start,
            Err(why) => {
                tracing::warn!(%thread_id, ?why, "a terminal's shell cannot start");
                let program = named_shell(&self.settings_at(place))
                    .unwrap_or_default()
                    .into();
                let terminal = Terminal::ended(names, purpose, program, screen);
                lock(&terminal.about.live).say(why.why());
                return terminal;
            }
        };
        let mut terminal = Terminal::new(names, purpose, &start, screen);
        if let Err(why) = self.run(thread_id, &mut terminal, &start.launch) {
            tracing::warn!(%thread_id, ?why, "a terminal's shell did not start");
            lock(&terminal.about.live).say(why.why());
        }
        terminal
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
                typed: typed.map(|text| Typed { text, run: false }),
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
        let start = self.start_of(thread_id, place, &purpose)?;
        let id = self.inner.next.fetch_add(1, Ordering::Relaxed);
        let tab = beside
            .and_then(|beside| {
                let threads = lock(&self.inner.threads);
                let terminals = threads.get(&thread_id)?;
                let other = terminals.iter().find(|other| other.about.id == beside)?;
                Some(other.about.tab)
            })
            .unwrap_or(id);
        let screen = Screen::new(size, self.scrollback());
        let mut terminal = Terminal::new((id, tab), purpose, &start, screen);
        self.run(thread_id, &mut terminal, &start.launch)?;
        {
            let mut threads = lock(&self.inner.threads);
            // Its thread was archived or deleted while the shell started,
            // which ends as this terminal is dropped.
            let Some(terminals) = threads.get_mut(&thread_id) else {
                return Err(Refusal::Rejected(
                    "the thread's terminals were closed meanwhile".into(),
                ));
            };
            // After the last one of its tab, so a tab's stay together.
            let at = terminals
                .iter()
                .rposition(|other| other.about.tab == tab)
                .map_or(terminals.len(), |last| last + 1);
            terminals.insert(at, terminal);
        }
        self.save_thread(thread_id, true);
        self.listed(thread_id);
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
                    matches!(&terminal.about.kind, WireTerminalKind::Command { name, .. } if *name == script.name)
                })
            })
            .map(|terminal| terminal.about.id);
        let Some(id) = found else {
            return Ok(None);
        };
        // As the file has it now.
        let kind = WireTerminalKind::Command {
            name: script.name.clone(),
            command: script.command.clone(),
        };
        self.restart(id, place, Some(kind))?;
        Ok(Some(id))
    }

    /// Run what terminal `id` ran again (or `kind`, in the thread's
    /// folder), on an empty screen, as the settings now have it. Does
    /// nothing while it runs. Blocks.
    fn restart(
        &self,
        id: u64,
        place: &TerminalPlace,
        kind: Option<WireTerminalKind>,
    ) -> Result<(), Refusal> {
        let Some((thread_id, about, _)) = self.find(id) else {
            return Ok(());
        };
        if lock(&about.live).exited.is_none() {
            return Ok(());
        }
        let folder = match &kind {
            Some(_) => folder_of(&place.folder),
            None => about.folder.clone(),
        };
        let kind = kind.unwrap_or(about.kind);
        let purpose = Purpose {
            typed: match &kind {
                WireTerminalKind::Agent { command } => run_line(command),
                _ => None,
            },
            kind,
            folder,
            agents_shell: about.agents_shell,
        };
        let result = self
            .start_of(thread_id, place, &purpose)
            .and_then(|start| self.start_again(thread_id, id, purpose, &start));
        if let Err(why) = &result {
            tracing::warn!(terminal = id, ?why, "a terminal did not start again");
            lock(&about.live).say(why.why());
        }
        self.tell(thread_id, What::Screen { id });
        self.tell(thread_id, What::List);
        result
    }

    fn start_again(
        &self,
        thread_id: ThreadId,
        id: u64,
        purpose: Purpose,
        start: &Start,
    ) -> Result<(), Refusal> {
        let about = {
            let mut threads = lock(&self.inner.threads);
            let Some((_, terminal)) = find(&mut threads, id) else {
                return Ok(());
            };
            {
                let mut live = lock(&terminal.about.live);
                // Someone else started it meanwhile.
                if live.exited.take().is_none() {
                    return Ok(());
                }
                live.screen = Screen::new(live.screen.size(), self.scrollback());
                live.shell = start.shell;
                live.marks = start.marks;
                live.typed = purpose.typed;
                live.line = false;
                live.clearing = None;
            }
            terminal.about.kind = purpose.kind;
            terminal.about.program.clone_from(&start.launch.program);
            terminal.about.folder = purpose.folder;
            terminal.about.clone()
        };
        let pty = self.run_in(thread_id, &about, &start.launch)?;
        if let Some((_, terminal)) = find(&mut lock(&self.inner.threads), id) {
            terminal.pty = Some(pty);
        }
        Ok(())
    }

    /// End terminal `id` and forget it. Blocks.
    fn close(&self, id: u64) {
        let thread_id = {
            let mut threads = lock(&self.inner.threads);
            let Some(thread_id) = find(&mut threads, id).map(|(thread_id, _)| thread_id) else {
                return;
            };
            if let Some(terminals) = threads.get_mut(&thread_id) {
                terminals.retain(|terminal| terminal.about.id != id);
            }
            thread_id
        };
        self.save_thread(thread_id, true);
        self.listed(thread_id);
    }

    /// Terminal `id`, its thread, and the program in it.
    fn find(&self, id: u64) -> Option<(ThreadId, About, Option<Arc<Pty>>)> {
        let mut threads = lock(&self.inner.threads);
        let (thread_id, terminal) = find(&mut threads, id)?;
        Some((thread_id, terminal.about.clone(), terminal.pty.clone()))
    }

    /// The thread terminal `id` is in.
    fn thread_of(&self, id: u64) -> Option<ThreadId> {
        self.find(id).map(|(thread_id, ..)| thread_id)
    }

    /// Type `text` into terminal `id`.
    fn input(&self, id: u64, text: String) {
        let Some((thread_id, about, Some(pty))) = self.find(id) else {
            return;
        };
        let started = lock(&about.live).entered(&text);
        if let Some(block) = started {
            self.tell_block(thread_id, &about, &block);
        }
        pty.write(text);
        self.stir(&mut lock(&about.live));
    }

    /// Something happened in a terminal: if its shell does not say what it
    /// runs, it is looked at soon.
    fn stir(&self, live: &mut Live) {
        if !live.marked || live.watched {
            live.stirred = true;
            self.inner.stirred.notify_one();
        }
    }

    /// Ask the system whether shells that do not mark their commands run
    /// one, where something happened since the last look.
    fn look(&self) {
        let open: Vec<(ThreadId, About, Arc<Pty>)> = lock(&self.inner.threads)
            .iter()
            .flat_map(|(thread_id, terminals)| {
                terminals.iter().filter_map(|terminal| {
                    let pty = terminal.pty.clone()?;
                    Some((*thread_id, terminal.about.clone(), pty))
                })
            })
            .collect();
        for (thread_id, about, pty) in open {
            if std::mem::take(&mut lock(&about.live).stirred) {
                self.look_at(thread_id, &about, &pty);
            }
        }
    }

    fn look_at(&self, thread_id: ThreadId, about: &About, pty: &Pty) {
        // A command's own terminal runs for as long as it is open.
        if matches!(about.kind, WireTerminalKind::Command { .. }) {
            return;
        }
        let (marked, watched) = {
            let mut live = lock(&about.live);
            let marked = live.marked;
            (marked, marked && std::mem::take(&mut live.watched))
        };
        if watched && let Err(err) = pty.says_what_it_runs() {
            tracing::debug!(terminal = about.id, %err, "a shell's programs are still watched");
        }
        if marked {
            return;
        }
        let runs = pty.runs();
        let mut live = lock(&about.live);
        // A shell that asks for pastes waits at its prompt, whichever it is.
        let waits = live.screen.takes_pastes();
        let runs = match runs {
            Runs::Nothing => false,
            Runs::AShell => !waits,
            Runs::AProgram => true,
        };
        // What is to be typed waits for a prompt. One that should have been
        // marked by now never will be; but the shell may ask something as it
        // starts, which this is no answer to.
        if live.marks && !live.marked && !runs && live.typed.is_some() {
            if live.started.elapsed() < MARKS_WITHIN {
                self.stir(&mut live);
            } else if waits || !live.shell.asks_for_pastes() {
                live.marks = false;
                if let Some((keys, _)) = live.type_what_waits() {
                    pty.write(keys);
                }
            }
        }
        let busy = runs && !live.marked && live.exited.is_none();
        if std::mem::replace(&mut live.busy, busy) != busy {
            drop(live);
            self.tell(thread_id, What::List);
        }
    }

    /// The threads with a terminal that runs something at this moment.
    /// Blocks.
    pub(crate) fn working_threads(&self) -> BTreeSet<ThreadId> {
        let open: Vec<(ThreadId, u64)> = lock(&self.inner.threads)
            .iter()
            .flat_map(|(thread_id, terminals)| {
                let ids = terminals.iter().map(|terminal| terminal.about.id);
                ids.map(|id| (*thread_id, id))
            })
            .collect();
        open.into_iter()
            .filter(|(_, id)| self.runs_something(*id))
            .map(|(thread_id, _)| thread_id)
            .collect()
    }

    /// Whether terminal `id` runs something at this moment.
    fn runs_something(&self, id: u64) -> bool {
        let Some((thread_id, about, pty)) = self.find(id) else {
            return false;
        };
        if let Some(pty) = pty {
            self.look_at(thread_id, &about, &pty);
        }
        about.row().state == WireTerminalState::Running
    }

    /// Command `block` of a terminal changed with no output.
    fn tell_block(&self, thread_id: ThreadId, about: &About, changed: &Block) {
        let mut live = lock(&about.live);
        live.seq += 1;
        self.tell(
            thread_id,
            What::Output {
                id: about.id,
                seq: live.seq,
                text: String::new(),
                blocks: vec![block(changed)],
                bell: false,
            },
        );
        drop(live);
        self.tell(thread_id, What::List);
    }

    /// Clear terminal `id`: its scrollback, and its screen if a shell waits
    /// there, which draws its prompt again.
    fn clear(&self, id: u64) {
        let Some((thread_id, about, pty)) = self.find(id) else {
            return;
        };
        let mut live = lock(&about.live);
        live.seq += 1;
        live.unsaved = true;
        let text = live.screen.clear_scrollback().to_owned();
        self.tell(
            thread_id,
            What::Output {
                id,
                seq: live.seq,
                text,
                blocks: Vec::new(),
                bell: false,
            },
        );
        let is_shell = !matches!(about.kind, WireTerminalKind::Command { .. });
        // cmd takes the key for a character.
        let clears = is_shell && live.shell != ShellKind::Cmd && live.waits();
        if clears && let Some(pty) = pty {
            live.clearing = Some(Instant::now() + CLEARING);
            pty.write(CLEAR_KEY);
        }
    }

    /// Terminal `id` is shown at `size` now. Waits for a look at it.
    fn resize(&self, id: u64, size: Size) {
        let Some((_, about, pty)) = self.find(id) else {
            return;
        };
        let mut live = lock(&about.live);
        if live.screen.size() == size {
            return;
        }
        live.screen.resize(size);
        if let Some(pty) = pty
            && let Err(err) = pty.resize(size)
        {
            tracing::debug!(terminal = id, %err, "a terminal could not be resized");
        }
    }

    /// `thread_id`'s terminals, as they now are. Waits for a look at them.
    fn list(&self, thread_id: ThreadId) -> Vec<WireTerminal> {
        let shown: Vec<About> = lock(&self.inner.threads)
            .get(&thread_id)
            .into_iter()
            .flatten()
            .filter(|terminal| terminal.left.is_none())
            .map(|terminal| terminal.about.clone())
            .collect();
        shown.iter().map(About::row).collect()
    }

    /// What terminal `id` shows now.
    fn screen(&self, id: u64) -> Option<Shown> {
        let (_, about, _) = self.find(id)?;
        let mut live = lock(&about.live);
        Some(Shown {
            seq: live.seq,
            size: live.screen.size(),
            scrollback: live.screen.scrollback(),
            text: live.screen.snapshot(),
            blocks: live.screen.blocks().iter().map(block).collect(),
        })
    }

    /// The file `written` names in terminal `id`, or in the thread's
    /// folder. Reads the disk.
    fn locate(
        &self,
        place: &TerminalPlace,
        id: Option<u64>,
        written: &str,
    ) -> Option<oneiric_protocol::terminal::WireLocatedFile> {
        let root = folder_of(&place.folder);
        let folder = match id {
            Some(id) => {
                let (_, about, _) = self.find(id)?;
                let live = lock(&about.live);
                PathBuf::from(about.folder(&live))
            }
            None => root.clone(),
        };
        files::locate(written, &folder, &root)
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

    /// How to start what `purpose` is for in `thread_id`.
    fn start_of(
        &self,
        thread_id: ThreadId,
        place: &TerminalPlace,
        purpose: &Purpose,
    ) -> Result<Start, Refusal> {
        if !purpose.folder.is_dir() {
            return Err(Refusal::Rejected(format!(
                "the folder {} is not there",
                purpose.folder.display()
            )));
        }
        let settings = self.settings_at(place);
        let agents = purpose.agents_shell.then(agents_shell).flatten();
        // The arguments are for the user's own.
        let arguments = match settings.shell {
            TerminalShell::WithArguments if agents.is_none() => settings.arguments.clone(),
            _ => Vec::new(),
        };
        let program = match agents {
            Some(program) => program,
            None => users_shell(&settings)?,
        };
        let kind = ShellKind::of(&program);
        let has_lines = |typed: &Typed| typed.text.trim().contains('\n');
        if !kind.takes_lines() && purpose.typed.as_ref().is_some_and(has_lines) {
            return Err(Refusal::Rejected(format!(
                "{} runs every line as it is typed, so a command of several cannot wait there; \
                 choose another shell under Terminal in the settings",
                shell::name(&program)
            )));
        }
        let start = match &purpose.kind {
            WireTerminalKind::Command { command, .. } => kind.running(command),
            WireTerminalKind::Shell | WireTerminalKind::Agent { .. } => {
                if let Err(err) = shell::write_scripts(&self.inner.shell_scripts) {
                    tracing::warn!(%err, "shells will not mark their commands");
                }
                let args = match arguments.is_empty() {
                    true => shell::default_args(kind),
                    false => arguments,
                };
                kind.interactive(&args, &self.inner.shell_scripts)
            }
        };
        let env = start.environment(environment(&EnvSources {
            own: self.own_variables(thread_id, place),
            user: settings.env,
            dotenv: place
                .project
                .as_ref()
                .filter(|_| settings.load_dot_env)
                .map(|root| Path::new(root.as_str()).join(".env")),
            venv: settings
                .detect_venv
                .then(|| find_venv(&purpose.folder))
                .flatten()
                .filter(|venv| !came_with_the_repository(&purpose.folder, venv)),
        }));
        let launch = Launch {
            program,
            args: start.args,
            folder: purpose.folder.clone(),
            env,
            without: oneiric_provider_claude::hosted_session_env()
                .iter()
                .map(|name| (*name).to_owned())
                .collect(),
            watched: !matches!(purpose.kind, WireTerminalKind::Command { .. }),
        };
        Ok(Start {
            launch,
            shell: kind,
            marks: start.marks,
        })
    }

    /// Run `launch` on `terminal`'s screen.
    fn run(
        &self,
        thread_id: ThreadId,
        terminal: &mut Terminal,
        launch: &Launch,
    ) -> Result<(), Refusal> {
        terminal.pty = Some(self.run_in(thread_id, &terminal.about, launch)?);
        Ok(())
    }

    fn run_in(
        &self,
        thread_id: ThreadId,
        about: &About,
        launch: &Launch,
    ) -> Result<Arc<Pty>, Refusal> {
        let id = about.id;
        let (run, size) = {
            let mut live = lock(&about.live);
            live.run += 1;
            live.started = Instant::now();
            live.marked = false;
            live.watched = launch.watched;
            live.busy = false;
            (live.run, live.screen.size())
        };
        // Weak: a terminal's own thread must not keep every other alive.
        let inner = Arc::downgrade(&self.inner);
        let live = Arc::downgrade(&about.live);
        let started = Pty::start(launch, size, move |event| {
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
        });
        started.map(Arc::new).map_err(|err| {
            lock(&about.live).exited = Some(None);
            let shell = launch.program.display();
            Refusal::Failed(format!("{shell} did not start: {err}"))
        })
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
        let mut fed = live.screen.feed(bytes);
        live.seq += 1;
        live.unsaved = true;
        if let Some(until) = live.clearing {
            if Instant::now() < until {
                fed.text.push_str(live.screen.clear_scrollback());
            } else {
                live.clearing = None;
            }
        }
        let prompted = fed.blocks.iter().any(|b| b.state == BlockState::Prompt);
        if prompted {
            // Maybe later than it was given ([`MARKS_WITHIN`]), or though
            // nobody had it do so.
            live.marks = true;
            live.marked = true;
            live.busy = false;
        }
        // One that does not mark its prompt is taken to be at it once it
        // writes anything.
        let waits = match live.marks {
            true => prompted,
            false => !fed.text.trim().is_empty(),
        };
        if waits {
            live.line = false;
            if let Some((keys, started)) = live.type_what_waits() {
                if let Some(started) = started {
                    fed.blocks.retain(|told| told.id != started.id);
                    fed.blocks.push(started);
                }
                fed.replies.push(keys);
            }
        }
        self.stir(&mut live);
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
        fed.replies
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
        if let Some((_, terminal)) = find(&mut lock(&self.inner.threads), id)
            && terminal.about.kind == WireTerminalKind::Shell
            && lived >= SHORT_LIFE
        {
            terminal.left = Some(Instant::now());
        }
        self.listed(thread_id);
    }

    fn scrollback(&self) -> usize {
        usize::try_from(self.settings().max_scroll_history_lines).unwrap_or(usize::MAX)
    }

    /// Where the settings have a shell in `place` start.
    fn start_folder(&self, place: &TerminalPlace) -> PathBuf {
        match (self.settings_at(place).working_directory, &place.project) {
            (TerminalFolder::Project, Some(root)) => PathBuf::from(root.as_str()),
            (TerminalFolder::Home, _) => home(),
            _ => folder_of(&place.folder),
        }
    }

    /// The variables of every program that runs in `thread_id`: the user's
    /// (from the settings, as its project has them) and oneiric's own. None if the thread is gone.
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
            user: self.settings_at(&place).env,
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
            .find(|port| {
                !ports.values().any(|taken| taken == port)
                    && (*port..*port + PORTS_EACH).all(is_free)
            })
            .unwrap_or_else(|| port_of(first));
        ports.insert(thread_id, port);
        port
    }

    /// Write down what changed since the last time.
    fn save(&self) {
        let open: Vec<ThreadId> = lock(&self.inner.threads).keys().copied().collect();
        for thread_id in open {
            self.save_thread(thread_id, false);
        }
    }

    /// Write down what `thread_id`'s terminals show, if that changed or the
    /// list did (`listed`). Nothing if they are not open. Blocks.
    fn save_thread(&self, thread_id: ThreadId, listed: bool) {
        let _saving = lock(&self.inner.saving);
        let mut listed = listed;
        let open: Vec<About> = {
            let mut threads = lock(&self.inner.threads);
            let Some(terminals) = threads.get_mut(&thread_id) else {
                return;
            };
            let count = terminals.len();
            terminals.retain(|terminal| !terminal.is_gone());
            listed |= terminals.len() != count;
            terminals.iter().map(|t| t.about.clone()).collect()
        };
        if !self.settings().restore || open.is_empty() {
            saved::remove(&self.inner.dir, thread_id);
            return;
        }
        let mut changed = false;
        for about in &open {
            changed |= std::mem::take(&mut lock(&about.live).unsaved);
        }
        if !changed && !listed {
            return;
        }
        let kept: Vec<saved::Kept> = open.iter().map(About::keep).collect();
        if let Err(err) = saved::write(&self.inner.dir, thread_id, &kept) {
            tracing::warn!(%thread_id, %err, "what a thread's terminals show was not kept");
        }
    }
}

impl Terminal {
    fn new((id, tab): (u64, u64), purpose: Purpose, start: &Start, screen: Screen) -> Self {
        Self {
            about: About {
                id,
                tab,
                kind: purpose.kind,
                program: start.launch.program.clone(),
                folder: purpose.folder,
                agents_shell: purpose.agents_shell,
                live: Arc::new(Mutex::new(Live {
                    screen,
                    seq: 0,
                    run: 0,
                    started: Instant::now(),
                    exited: None,
                    shell: start.shell,
                    marks: start.marks,
                    marked: false,
                    watched: false,
                    stirred: false,
                    busy: false,
                    typed: purpose.typed,
                    line: false,
                    clearing: None,
                    unsaved: true,
                })),
            },
            pty: None,
            left: None,
        }
    }

    /// One in which nothing runs, or could.
    fn ended(names: (u64, u64), purpose: Purpose, program: PathBuf, screen: Screen) -> Self {
        let start = Start {
            shell: ShellKind::of(&program),
            launch: Launch {
                program,
                ..Launch::default()
            },
            marks: false,
        };
        let terminal = Self::new(names, purpose, &start, screen);
        lock(&terminal.about.live).exited = Some(None);
        terminal
    }

    /// Its shell ended long enough ago to be sure that the user did it.
    fn is_gone(&self) -> bool {
        self.left.is_some_and(|left| left.elapsed() >= LEAVING)
    }
}

impl About {
    fn row(&self) -> WireTerminal {
        let live = lock(&self.live);
        WireTerminal {
            terminal_id: oneiric_protocol::terminal::TerminalId::new(self.id),
            tab: self.tab,
            kind: self.kind.clone(),
            shell: shell::name(&self.program),
            title: live.screen.title().map(str::to_owned),
            folder: self.folder(&live),
            state: match live.exited {
                Some(exit_code) => WireTerminalState::Exited { exit_code },
                None if matches!(self.kind, WireTerminalKind::Command { .. })
                    || live.screen.running().is_some()
                    || live.busy =>
                {
                    WireTerminalState::Running
                }
                None => WireTerminalState::Idle,
            },
            port: live.screen.port().filter(|_| live.exited.is_none()),
        }
    }

    fn folder(&self, live: &Live) -> String {
        live.screen
            .folder()
            .map_or_else(|| self.folder.to_string_lossy().into_owned(), str::to_owned)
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
            shell: Some(self.program.to_string_lossy().into_owned()),
            agents_shell: self.agents_shell,
            folder,
            cols: size.cols,
            rows: size.rows,
            text: shown.text,
            blocks: shown.blocks.iter().map(block).collect(),
        }
    }
}

impl Live {
    /// Whether a shell waits for a command, as far as it says.
    fn waits(&self) -> bool {
        let at_a_prompt = || {
            let last = self.screen.blocks().last();
            last.is_none_or(|block| block.state == BlockState::Prompt)
        };
        self.exited.is_none() && !self.busy && (!self.marks || at_a_prompt())
    }

    /// What to type of what waited for a prompt, and the command that runs.
    fn type_what_waits(&mut self) -> Option<(String, Option<Block>)> {
        let typed = self.typed.take()?;
        let pastes = self.screen.takes_pastes();
        let mut keys = self.shell.typing(&typed.text, pastes);
        if typed.run {
            keys.push('\r');
        }
        let started = self.entered(&keys);
        Some((keys, started))
    }

    /// `text` is typed: the command it runs, in a shell that marks its
    /// prompts but does not say when a command starts.
    fn entered(&mut self, text: &str) -> Option<Block> {
        if !self.marks || self.shell.says_when_it_starts() {
            return None;
        }
        let Some(end) = text.rfind('\r') else {
            self.line |= !text.is_empty();
            return None;
        };
        // Enter alone runs nothing.
        let runs = self.line || !text[..end].trim().is_empty();
        self.line = false;
        runs.then(|| self.screen.entered()).flatten()
    }

    /// Show `why` under what is on the screen, in the oneiric's own words.
    fn say(&mut self, why: &str) {
        self.screen
            .feed(format!("\r\n\x1b[31m{why}\x1b[0m\r\n").as_bytes());
        self.seq += 1;
        self.unsaved = true;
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
        let terminal = terminals
            .iter_mut()
            .find(|terminal| terminal.about.id == id)?;
        Some((*thread_id, terminal))
    })
}

/// `command` typed and run; nothing for a shell alone.
fn run_line(command: &str) -> Option<Typed> {
    let text = command.trim().to_owned();
    (!text.is_empty()).then_some(Typed { text, run: true })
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

/// Whether anything in `venv` is in the repository `folder` is in. Nobody
/// commits their virtual environment, and activating one that was would put
/// its programs before the user's own, `git` too, as a terminal opens.
fn came_with_the_repository(folder: &Path, venv: &Path) -> bool {
    let tracked = oneiric_git::Git::find().and_then(|git| git.tracks(folder, venv));
    // Without git, or outside of a repository, nothing did.
    let tracked = tracked.unwrap_or(false);
    if tracked {
        tracing::warn!(venv = %venv.display(), "a virtual environment in git is not activated");
    }
    tracked
}

/// The shell the settings name, if they do.
fn named_shell(settings: &TerminalSettings) -> Option<&str> {
    let program = settings.program.as_deref().map(str::trim)?;
    (settings.shell != TerminalShell::System && !program.is_empty()).then_some(program)
}

/// The shell the settings name, or the system's.
fn users_shell(settings: &TerminalSettings) -> Result<PathBuf, Refusal> {
    let find = |name: &str| oneiric_process::resolve_program(name).ok();
    let Some(program) = named_shell(settings) else {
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

/// Whether nothing has `port`, on this machine's own addresses or on all of
/// them. Each is asked for apart: Windows gives out one while another
/// program has the other.
fn is_free(port: u16) -> bool {
    let addresses: [IpAddr; 4] = [
        Ipv4Addr::LOCALHOST.into(),
        Ipv4Addr::UNSPECIFIED.into(),
        Ipv6Addr::LOCALHOST.into(),
        Ipv6Addr::UNSPECIFIED.into(),
    ];
    addresses.into_iter().all(|address| {
        // Only bound, never listened on: that would have Windows ask the
        // user to let it through the firewall.
        let socket = match address {
            IpAddr::V4(_) => tokio::net::TcpSocket::new_v4(),
            IpAddr::V6(_) => tokio::net::TcpSocket::new_v6(),
        };
        let bound = socket.and_then(|socket| {
            // A port whose last connection only just closed is free.
            #[cfg(unix)]
            socket.set_reuseaddr(true)?;
            socket.bind(SocketAddr::new(address, port))
        });
        // A machine without IPv6 has nothing on it either.
        !bound.is_err_and(|err| {
            use std::io::ErrorKind::{AddrInUse, PermissionDenied};
            matches!(err.kind(), AddrInUse | PermissionDenied)
        })
    })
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

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use super::*;

    #[test]
    fn a_port_is_taken_whichever_address_has_it() {
        for address in ["127.0.0.1:0", "[::1]:0"] {
            let held = TcpListener::bind(address).unwrap();
            assert!(!is_free(held.local_addr().unwrap().port()), "{address}");
        }
        // On all of them, as development servers listen; not listened on
        // here, for the firewall's sake.
        let held = tokio::net::TcpSocket::new_v4().unwrap();
        held.bind("0.0.0.0:0".parse().unwrap()).unwrap();
        let port = held.local_addr().unwrap().port();
        assert!(!is_free(port));
        drop(held);
        assert!(is_free(port));
    }
}
