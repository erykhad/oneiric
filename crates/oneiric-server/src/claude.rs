//! The Claude provider's executor: runs [`Effect::RunTurn`] on a thread's
//! `claude` ([`oneiric_provider_claude::Run`]) and turns what it does into
//! the commands the engine decides (ADR 0008, ADR 0009).
//!
//! It lives here because only `oneiric-server` may depend on the engine
//! (`deny.toml`); the adapter (`oneiric-provider-claude`) knows nothing of
//! the engine or the core, and this module is the one mapping between
//! them, as `wire` is for the protocol.
//!
//! One `claude` per active thread. The effect that finds no process for
//! its thread starts one and owns it: it writes the message, reports what
//! `claude` does for this turn and for every later one it is handed, and
//! ends when the process stops. A later turn's effect is handed to that
//! process (the executor routes it, as ADR 0009's "Ordering" has it) and
//! ends at once. A process stops when it has been idle for
//! [`IDLE_STOP_AFTER`], when it exits, or when the daemon stops; the next
//! message starts a new one, resuming the thread's provider session.
//!
//! A tool approval `claude` asks for is recorded (`RequestApproval`) and
//! held by the process; the user's answer comes back as
//! [`Effect::AnswerApproval`], which the executor routes to that process
//! the same way, and which answers `claude` only then. A request that
//! cannot be recorded is denied at once, so `claude` never waits for an
//! answer nobody can give.
//!
//! [`Effect::StopTurn`] is routed the same way: the request to interrupt
//! a turn goes to the effect that owns the thread's process, which asks
//! `claude` to interrupt it (once `claude` has begun it), and the turn
//! ends as `claude` reports it (its pending approvals cancelled with it).
//!
//! [`Effect::StopTask`] is routed the same way too: `claude` is asked to
//! stop that one task, which ends as `claude` reports it, while the turn
//! goes on. With no process running there is no task to stop, and one
//! `claude` refuses to stop is logged and stays as it is.
//!
//! A thread's own model, effort and permission mode are told to its
//! `claude` before a turn's message when they are not what it runs with,
//! and a mode picked while it runs at once ([`Effect::ApplyPermissionMode`]).
//! `claude` bypasses permissions only when it was started for it, so a turn
//! in that mode restarts one that was not, in the same session (ADR 0025).
//! What was attached to a message is read as it is sent ([`attachments`]).
//!
//! Auto-resume after a usage limit is Claude's own wait (ADR 0012): a
//! thread's `claude` starts with `autoContinueAtUsageLimit` as the
//! thread's choice says, else the user's setting, and is told again
//! (`apply_flag_settings`) when either changes while it runs
//! ([`Effect::ApplyAutoResume`], or the settings). Turned off while a turn
//! waits, the turn stops waiting and ends usage-limited. A daemon that
//! stops while a turn waits leaves the turn running, for the next start to
//! take up again ([`Effect::ResumeTurn`]: the session reopened with
//! `CLAUDE_CODE_RESUME_INTERRUPTED_TURN=1`, which re-runs the turn).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use oneiric_core::{
    AlwaysAllow, ApprovalDecision, ApprovalRequest, Asker, Command, ContextUse, Effect, Event,
    NewThread, NewThreads, ProjectRoot, Question, QuestionOption, RequestKind, ThreadId, Timestamp,
    TurnOutcome, TurnUsage, UserMessage, WorkingFolder,
};
use oneiric_engine::{CommittedEvent, EffectContext, EffectFuture, Executor, NoExecutor};
use oneiric_git::Git;
use oneiric_github::Gh;
use oneiric_provider_claude::{
    ApprovalAnswer, AskKind, ClaudeConfig, DEFAULT_MODEL, GivenAnswer, Launcher, Outcome,
    PermissionMode, Run, RunEvent, RunOptions, StartError, ThreadsAsked, ToolApproval, TurnEnd,
};
use oneiric_settings::Loaded;
use serde_json::Map;
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use crate::attachments::{self, Composed};
use crate::terminals::Terminals;
use crate::transcript::{self, LiveStreaming, StreamingFeed};

/// How long a thread's `claude` may be idle (no turn, no background task)
/// before it is stopped. A person reading a reply and writing the next
/// message is usually back within minutes, and the process holds a few
/// hundred MB; resuming one costs a couple of seconds (start, `initialize`,
/// reading the session back). Ten minutes keeps a conversation's process
/// warm without keeping every thread touched today alive.
pub const IDLE_STOP_AFTER: Duration = Duration::from_secs(10 * 60);

/// How long a stopping daemon waits for an interrupted turn to end before
/// it closes `claude`'s input (ADR 0009: 5 s to end the turn, then 5 s to
/// exit, within the engine's 10 s).
const TURN_END_GRACE: Duration = Duration::from_secs(5);

/// How many of `claude`'s last stderr lines a failure quotes.
const STDERR_LINES: usize = 5;

/// Runs [`Effect::RunTurn`] on the user's `claude` (or, in tests, a fake).
/// Cheap to clone: clones share the threads' processes.
#[derive(Clone)]
pub struct ClaudeExecutor {
    inner: Arc<Inner>,
}

struct Inner {
    launcher: Box<dyn Launcher>,
    /// The daemon's settings: the model, permission mode and auto-resume a
    /// thread's `claude` starts with, read as each one starts, and the
    /// setup script a created thread's worktree runs, all as they are for
    /// the thread's project.
    settings: watch::Receiver<Loaded>,
    idle_after: Duration,
    /// Where what a turn streams goes, to the connections watching it.
    streaming: StreamingFeed,
    /// The user's `gh`, which reads the issues and pull requests attached
    /// to messages; unset, they are only named.
    gh: OnceLock<Arc<dyn Gh>>,
    threads: Mutex<HashMap<ThreadId, Slot>>,
    next_process: AtomicU64,
    /// Where the variables a thread's programs get come from.
    terminals: Mutex<Option<Terminals>>,
}

/// A thread's process, as far as routing goes.
struct Slot {
    /// Which process it is, so one that ended removes only itself.
    process: u64,
    state: SlotState,
}

enum SlotState {
    /// Running: messages and answers for the thread go here.
    Live(mpsc::UnboundedSender<Inbox>),
    /// Stopping after it went idle: a new process for the thread waits
    /// for it to have exited.
    Stopping(watch::Receiver<bool>),
}

/// What reaches a thread's process.
enum Inbox {
    /// A turn's message.
    Turn(Message),
    /// The user's answer to an approval it holds.
    Answer {
        request_id: String,
        answer: ApprovalAnswer,
    },
    /// Interrupt turn number `turn`, if it is the one running.
    Stop { turn: u64 },
    /// Stop this task alone.
    StopTask(String),
    /// The thread was deleted: stop the process, reporting nothing more.
    End,
    /// The thread's choice of auto-resume is now this (`None`: the
    /// setting).
    AutoResume(Option<bool>),
    /// The thread's own permission mode is now this.
    Mode(PermissionMode),
}

/// A turn handed to a thread's process.
struct Message {
    turn: u64,
    /// What to send; `None` for a turn `claude` re-runs by itself (a
    /// session reopened to go on with an interrupted turn).
    message: Option<UserMessage>,
    /// Where the thread works, for what the message has attached.
    folder: Option<PathBuf>,
    /// The thread's choice of auto-resume when the turn was asked for.
    auto_resume: Option<bool>,
    /// The thread's own model when the turn was asked for (`None`: the
    /// setting).
    model: Option<String>,
    /// The thread's own permission mode when the turn was asked for
    /// (`None`: the setting `claude` started with).
    permission_mode: Option<PermissionMode>,
    /// How hard the thread's model thinks (`None`: as `claude` has it).
    effort: Option<String>,
}

impl ClaudeExecutor {
    /// Threads' `claude`s start with every setting at its default, whatever
    /// the settings say: for tests. The daemon uses
    /// [`Self::with_settings`].
    pub fn new(launcher: impl Launcher) -> Self {
        Self::with_idle_stop(launcher, IDLE_STOP_AFTER)
    }

    /// Threads' `claude`s start as `settings` have it for their project as
    /// each starts, and the threads agents create run its setup script.
    pub fn with_settings(launcher: impl Launcher, settings: &crate::DaemonSettings) -> Self {
        Self::build(launcher, IDLE_STOP_AFTER, settings.changes.clone())
    }

    /// [`Self::new`], stopping idle processes after `idle_after`.
    pub fn with_idle_stop(launcher: impl Launcher, idle_after: Duration) -> Self {
        // With its sender gone, it never changes.
        let defaults = watch::channel(Loaded::default()).1;
        Self::build(launcher, idle_after, defaults)
    }

    fn build(
        launcher: impl Launcher,
        idle_after: Duration,
        settings: watch::Receiver<Loaded>,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                launcher: Box::new(launcher),
                settings,
                idle_after,
                streaming: StreamingFeed::default(),
                gh: OnceLock::new(),
                threads: Mutex::default(),
                next_process: AtomicU64::new(1),
                terminals: Mutex::default(),
            }),
        }
    }

    /// Give threads' `claude`s, and the commands they run, the variables
    /// `terminals` gives everything else that runs in the thread
    /// ([`Terminals::variables`]).
    pub(crate) fn share_variables(&self, terminals: Terminals) {
        *self
            .inner
            .terminals
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(terminals);
    }
}

impl ClaudeExecutor {
    /// Read the issues and pull requests attached to messages through `gh`
    /// (the first given stays).
    pub(crate) fn reading_github(self, gh: Arc<dyn Gh>) -> Self {
        let _ = self.inner.gh.set(gh);
        self
    }

    /// What threads' turns stream as they run, for the connections that
    /// watch them.
    pub fn streaming(&self) -> StreamingFeed {
        self.inner.streaming.clone()
    }
}

impl Executor for ClaudeExecutor {
    fn run(&self, effect: &Effect, ctx: EffectContext) -> EffectFuture {
        match effect {
            Effect::RunTurn {
                thread_id,
                turn,
                message,
                folder,
                resume,
                auto_resume,
                permission_mode,
                model,
                effort,
            } => {
                let message = Message {
                    turn: *turn,
                    message: Some(message.clone()),
                    folder: cwd_of(folder),
                    auto_resume: *auto_resume,
                    model: model.clone(),
                    permission_mode: permission_mode.map(mode_for),
                    effort: effort.clone(),
                };
                let options = RunOptions {
                    cwd: cwd_of(folder),
                    resume: resume.clone(),
                    settings: Map::new(),
                    ..RunOptions::default()
                };
                self.run_turn(*thread_id, message, options, ctx)
            }
            Effect::ResumeTurn {
                thread_id,
                turn,
                folder,
                session,
                auto_resume,
                permission_mode,
                model,
                effort,
            } => {
                let message = Message {
                    turn: *turn,
                    message: None,
                    folder: cwd_of(folder),
                    auto_resume: *auto_resume,
                    model: model.clone(),
                    permission_mode: permission_mode.map(mode_for),
                    effort: effort.clone(),
                };
                let options = RunOptions {
                    cwd: cwd_of(folder),
                    resume: Some(session.clone()),
                    resume_interrupted_turn: true,
                    settings: Map::new(),
                    ..RunOptions::default()
                };
                self.run_turn(*thread_id, message, options, ctx)
            }
            Effect::ApplyAutoResume {
                thread_id,
                auto_resume,
            } => {
                // To the process, if one runs; the next one starts with it.
                if let Some(SlotState::Live(inbox)) =
                    self.inner.lock().get(thread_id).map(|slot| &slot.state)
                {
                    let _ = inbox.send(Inbox::AutoResume(*auto_resume));
                }
                Box::pin(async { None })
            }
            Effect::ApplyPermissionMode { thread_id, mode } => {
                // To the process, if one runs; the next one starts in it.
                if let Some(SlotState::Live(inbox)) =
                    self.inner.lock().get(thread_id).map(|slot| &slot.state)
                {
                    let _ = inbox.send(Inbox::Mode(mode_for(*mode)));
                }
                Box::pin(async { None })
            }
            Effect::AnswerApproval {
                thread_id,
                request_id,
                decision,
                ..
            } => {
                let answer = Inbox::Answer {
                    request_id: request_id.clone(),
                    answer: answer_for(decision),
                };
                // To the process that asked, if it still runs; if not, the
                // request went with it, and its turn ended with it.
                if let Some(SlotState::Live(inbox)) =
                    self.inner.lock().get(thread_id).map(|slot| &slot.state)
                    && inbox.send(answer).is_err()
                {
                    tracing::debug!(thread = %thread_id, %request_id, "claude ended before its answer");
                }
                Box::pin(async { None })
            }
            Effect::StopTurn { thread_id, turn } => self.stop_turn(*thread_id, *turn),
            Effect::StopTask { thread_id, task_id } => {
                // To the process that runs it; with none, no task runs.
                if let Some(SlotState::Live(inbox)) =
                    self.inner.lock().get(thread_id).map(|slot| &slot.state)
                {
                    // Gone already, its tasks went with it.
                    let _ = inbox.send(Inbox::StopTask(task_id.clone()));
                }
                Box::pin(async { None })
            }
            Effect::EndRun { thread_id } => self.end_run(*thread_id),
            // Not a turn: the daemon's executor runs it.
            Effect::CreateWorktree { .. }
            | Effect::ReadIssue { .. }
            | Effect::RemoveWorktree { .. }
            | Effect::RunGitAction { .. }
            | Effect::SnapshotTurn { .. }
            | Effect::DropSnapshots { .. } => NoExecutor.run(effect, ctx),
        }
    }
}

impl ClaudeExecutor {
    /// Hand `message` to the thread's process, or start one for it.
    fn run_turn(
        &self,
        thread_id: ThreadId,
        message: Message,
        options: RunOptions,
        ctx: EffectContext,
    ) -> EffectFuture {
        // Called on the engine thread in commit order, and an idle process
        // retires under this lock only with nothing waiting for it: a
        // message either reaches a live process or starts a new one.
        let mut threads = self.inner.lock();
        let previous = match threads.get(&thread_id).map(|slot| &slot.state) {
            // A turn to re-run by itself, with a process running for the
            // thread already (asked twice): that process has it.
            Some(SlotState::Live(_)) if message.message.is_none() => {
                return Box::pin(async { None });
            }
            Some(SlotState::Live(inbox)) => match inbox.send(Inbox::Turn(message)) {
                Ok(()) => return Box::pin(async { None }),
                // Its process ended without removing itself (its task was
                // dropped): start anew.
                Err(mpsc::error::SendError(Inbox::Turn(message))) => {
                    return self.start(&mut threads, thread_id, message, options, None, ctx);
                }
                // A turn was sent, so a turn comes back.
                Err(mpsc::error::SendError(
                    Inbox::Answer { .. }
                    | Inbox::Stop { .. }
                    | Inbox::StopTask(_)
                    | Inbox::End
                    | Inbox::AutoResume(_)
                    | Inbox::Mode(_),
                )) => {
                    return Box::pin(async { None });
                }
            },
            Some(SlotState::Stopping(stopped)) => Some(stopped.clone()),
            None => None,
        };
        self.start(&mut threads, thread_id, message, options, previous, ctx)
    }

    /// Hand the end of a deleted thread's process to it; with none
    /// running (or one already stopping), there is nothing to do.
    fn end_run(&self, thread_id: ThreadId) -> EffectFuture {
        if let Some(SlotState::Live(inbox)) =
            self.inner.lock().get(&thread_id).map(|slot| &slot.state)
        {
            // Gone already, it needs no telling.
            let _ = inbox.send(Inbox::End);
        }
        Box::pin(async { None })
    }

    /// Hand the request to stop turn `turn` to the thread's process. With
    /// no process running (none started, or it is stopping after it went
    /// idle), nothing runs the turn: it ends interrupted (refused, and so
    /// harmless, if it has ended already).
    fn stop_turn(&self, thread_id: ThreadId, turn: u64) -> EffectFuture {
        let threads = self.inner.lock();
        if let Some(SlotState::Live(inbox)) = threads.get(&thread_id).map(|slot| &slot.state)
            && inbox.send(Inbox::Stop { turn }).is_ok()
        {
            return Box::pin(async { None });
        }
        let ended = Command::EndTurn {
            thread_id,
            turn,
            outcome: TurnOutcome::Interrupted,
            reply: None,
            usage: None,
            model: None,
        };
        Box::pin(async move { Some(ended) })
    }
}

impl ClaudeExecutor {
    /// Register a new process for `thread_id` with `first` waiting for it,
    /// and the future that starts and owns it. `options` hold what the
    /// effect says of it; the rest comes from the settings as it starts.
    fn start(
        &self,
        threads: &mut HashMap<ThreadId, Slot>,
        thread_id: ThreadId,
        first: Message,
        options: RunOptions,
        previous: Option<watch::Receiver<bool>>,
        ctx: EffectContext,
    ) -> EffectFuture {
        let process = self.inner.next_process.fetch_add(1, Ordering::Relaxed);
        let (inbox, messages) = mpsc::unbounded_channel();
        // The receiver is alive: this cannot fail.
        let _ = inbox.send(Inbox::Turn(first));
        threads.insert(
            thread_id,
            Slot {
                process,
                state: SlotState::Live(inbox),
            },
        );
        let owner = Owner {
            settings: Some(self.inner.settings.clone()),
            project: None,
            inner: Arc::clone(&self.inner),
            thread_id,
            process,
            ctx,
            current: None,
            stop_wanted: None,
            thinking_since: None,
            streamed_at: None,
            auto_resume: None,
            told_auto_resume: true,
            told_auto_compact: true,
            told_model: None,
            told_effort: None,
            told_mode: None,
            may_bypass: false,
            session: options.resume.clone(),
            folder: options.cwd.clone(),
            reopened: false,
        };
        Box::pin(owner.own(messages, previous, options))
    }
}

impl Inner {
    /// The settings for Claude in the threads of the project at `project`
    /// (of none, without one), as they are now.
    fn config(&self, project: Option<&ProjectRoot>) -> ClaudeConfig {
        let project = project.map(ProjectRoot::as_str);
        crate::claude_config_of(self.settings.borrow().settings_for(project))
    }

    /// What a thread's `claude` starts with now for the turn `message`
    /// asks for: what the thread chose itself, else what the settings say
    /// for its `project`.
    fn start_options(&self, project: Option<&ProjectRoot>, message: &Message) -> RunOptions {
        let config = self.config(project);
        // `claude`'s own pick is what it runs with no model named.
        let model = match &message.model {
            Some(model) => Some(model.clone()).filter(|model| model != DEFAULT_MODEL),
            None => config.model,
        };
        RunOptions {
            model,
            effort: message.effort.clone(),
            permission_mode: message.permission_mode.unwrap_or(config.permission_mode),
            auto_resume: Some(message.auto_resume.unwrap_or(config.auto_resume)),
            auto_compact: Some(config.auto_compact),
            creates_threads: true,
            ..RunOptions::default()
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<ThreadId, Slot>> {
        self.threads.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Forget `process`, if it is still the thread's.
    fn forget(&self, thread_id: ThreadId, process: u64) {
        let mut threads = self.lock();
        if threads
            .get(&thread_id)
            .is_some_and(|slot| slot.process == process)
        {
            threads.remove(&thread_id);
        }
    }

    /// Retire idle `process`, unless a message is already waiting for it:
    /// from now on a message for the thread starts a new process, which
    /// waits until the returned sender says this one has exited.
    fn retire(
        &self,
        thread_id: ThreadId,
        process: u64,
        messages: &mpsc::UnboundedReceiver<Inbox>,
    ) -> Option<watch::Sender<bool>> {
        let mut threads = self.lock();
        let slot = threads.get_mut(&thread_id)?;
        if slot.process != process || !messages.is_empty() {
            return None;
        }
        let (stopped, waiting) = watch::channel(false);
        slot.state = SlotState::Stopping(waiting);
        Some(stopped)
    }
}

/// The effect that owns a thread's process.
struct Owner {
    inner: Arc<Inner>,
    thread_id: ThreadId,
    process: u64,
    ctx: EffectContext,
    /// The turn `claude` is running for the thread, if any.
    current: Option<u64>,
    /// A turn the user asked to stop before `claude` had begun it: it is
    /// interrupted as soon as `claude` begins it (an interrupt with no
    /// turn running would stop nothing, and the next turn would be taken
    /// for interrupted).
    stop_wanted: Option<u64>,
    /// When the thought streaming now began, to say how long it took.
    thinking_since: Option<Instant>,
    /// When what streams was last sent on, so it goes at most every
    /// [`STREAMING_EVERY`].
    streamed_at: Option<Instant>,
    /// The settings, followed while the process runs so a change to
    /// auto-resume reaches it; `None` once they no longer change.
    settings: Option<watch::Receiver<Loaded>>,
    /// The folder of the thread's project, whose settings it follows; a
    /// thread stays in its project.
    project: Option<ProjectRoot>,
    /// The thread's own choice of auto-resume (`None`: the setting).
    auto_resume: Option<bool>,
    /// What `claude` was last told of auto-resume.
    told_auto_resume: bool,
    /// What `claude` was last told of auto-compact.
    told_auto_compact: bool,
    /// The model `claude` runs: the one it started with, or was last
    /// switched to; `None` while that is not known (it did not answer a
    /// switch).
    told_model: Option<String>,
    /// How hard its model thinks, as it was started or last told; `None`
    /// while that is not known.
    told_effort: Option<Option<String>>,
    /// The thread's permission mode `claude` was started in or last told.
    /// What `claude` does to it by itself (entering plan mode) is not
    /// here, so a turn does not undo it.
    told_mode: Option<PermissionMode>,
    /// It was started to be able to bypass permissions.
    may_bypass: bool,
    /// The provider session it runs, to start again in.
    session: Option<String>,
    /// The folder it runs in; `None`: the home folder.
    folder: Option<PathBuf>,
    /// The process was reopened to re-run an interrupted turn, which
    /// `claude` has not begun yet.
    reopened: bool,
}

/// How often what a turn streams is sent on, at most: often enough to
/// read as it is written, without a frame for every few characters.
const STREAMING_EVERY: Duration = Duration::from_millis(50);

impl Owner {
    /// Start the process, then run it until it stops. The result ends the
    /// turn it was running, if it could not finish it.
    async fn own(
        mut self,
        mut messages: mpsc::UnboundedReceiver<Inbox>,
        previous: Option<watch::Receiver<bool>>,
        options: RunOptions,
    ) -> Option<Command> {
        if let Some(mut stopped) = previous {
            // A dropped sender means it is gone too.
            let _ = stopped.wait_for(|stopped| *stopped).await;
        }
        // The first is the turn this process was started for; no answer
        // can come before a process has asked anything.
        let Inbox::Turn(first) = messages.recv().await? else {
            return None;
        };
        self.current = Some(first.turn);
        self.auto_resume = first.auto_resume;
        // Without an answer the engine has stopped: started now, it could
        // follow another's settings.
        let Ok(project) = self.ctx.project_root_of(self.thread_id).await else {
            return self.stopped_before_start(&first);
        };
        self.project = project;
        let mut options = RunOptions {
            cwd: options.cwd,
            resume: options.resume,
            resume_interrupted_turn: options.resume_interrupted_turn,
            settings: options.settings,
            ..self.inner.start_options(self.project.as_ref(), &first)
        };
        self.starts_with(&options);
        let terminals = self
            .inner
            .terminals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(terminals) = terminals {
            options.variables = terminals.variables(self.thread_id).await;
        }
        let launched = tokio::select! {
            launched = self.inner.launcher.launch(options.clone()) => launched,
            () = self.ctx.stopping() => return self.stopped_before_start(&first),
        };
        let mut run = match launched {
            Ok(run) => run,
            Err(err) => {
                tracing::warn!(thread = %self.thread_id, %err, "claude did not start");
                self.inner.forget(self.thread_id, self.process);
                return self.end_current(TurnOutcome::Failed {
                    message: start_failure(&err),
                });
            }
        };
        tracing::info!(thread = %self.thread_id, pid = ?run.pid(), "claude started");
        match &first.message {
            Some(message) => {
                let sent = self.composed(message, first.folder.clone()).await;
                if run.send(&sent.text, &sent.images).is_err() {
                    return self.exited(run, &mut messages).await;
                }
            }
            // claude re-runs the interrupted turn by itself.
            None => self.reopened = true,
        }
        let mut idle_since: Option<Instant> = None;
        loop {
            let idle_deadline = idle_since.map(|since| since + self.inner.idle_after);
            tokio::select! {
                () = self.ctx.stopping() => return self.stop(run).await,
                changed = settings_changed(self.settings.as_mut()) => {
                    if !changed {
                        self.settings = None;
                    } else if self.reopened && !self.auto_resume_now() {
                        return self.give_up_reopened(run).await;
                    } else {
                        self.tell_auto_resume(&mut run).await;
                        self.tell_auto_compact(&mut run).await;
                    }
                }
                inbox = messages.recv() => {
                    // The slot holds the sender until this process retires
                    // or ends, so there is always one.
                    match inbox {
                        None => return self.exited(run, &mut messages).await,
                        Some(Inbox::Turn(message)) => {
                            let idle_before = idle_since.take();
                            self.current = Some(message.turn);
                            let Some(sending) = &message.message else { continue };
                            if message.permission_mode == Some(PermissionMode::BypassPermissions)
                                && !self.may_bypass
                            {
                                run.shutdown().await;
                                run = match self.restart(&options, &message).await {
                                    Ok(run) => run,
                                    Err(failed) => return self.end_current(failed),
                                };
                            }
                            if let Err(reason) = self.tell_choices(&mut run, &message).await {
                                // Never on another model, or in another mode,
                                // than the one asked for.
                                let failed = TurnOutcome::Failed { message: reason };
                                if let Some(ended) = self.end_current(failed)
                                    && let Err(err) = self.ctx.report(ended).await
                                {
                                    tracing::warn!(thread = %self.thread_id, %err, "could not record a turn's end");
                                }
                                idle_since = idle_before;
                                continue;
                            }
                            let sent = self.composed(sending, message.folder.clone()).await;
                            if run.send(&sent.text, &sent.images).is_err() {
                                return self.exited(run, &mut messages).await;
                            }
                        }
                        Some(Inbox::AutoResume(auto_resume)) => {
                            self.auto_resume = auto_resume;
                            if self.reopened && !self.auto_resume_now() {
                                return self.give_up_reopened(run).await;
                            }
                            self.tell_auto_resume(&mut run).await;
                        }
                        // Bypass waits for the next turn, which restarts
                        // `claude` for it.
                        Some(Inbox::Mode(mode)) => {
                            if (mode != PermissionMode::BypassPermissions || self.may_bypass)
                                && let Err(reason) = self.tell_mode(&mut run, mode).await
                                && self.current.is_some()
                            {
                                // The turn would go on in a mode the user
                                // has left, perhaps for a stricter one.
                                self.inner.forget(self.thread_id, self.process);
                                run.shutdown().await;
                                return self.end_current(TurnOutcome::Failed { message: reason });
                            }
                        }
                        Some(Inbox::Answer { request_id, answer }) => {
                            // What claude runs in once it takes the answer:
                            // allowing always may have it accept edits from
                            // now on, so it is told the next mode anyway.
                            let mode = match &answer {
                                ApprovalAnswer::ApprovePlan(mode) => Some(*mode),
                                ApprovalAnswer::AllowAlways => None,
                                _ => self.told_mode,
                            };
                            match run.answer(&request_id, answer).await {
                                Ok(true) => self.told_mode = mode,
                                // Withdrawn, or its turn ended: nothing waits.
                                Ok(false) => tracing::debug!(
                                    thread = %self.thread_id, %request_id,
                                    "claude no longer waits for this answer"
                                ),
                                Err(_) => return self.exited(run, &mut messages).await,
                            }
                        }
                        Some(Inbox::Stop { turn }) if self.reopened && self.current == Some(turn) => {
                            // claude has not taken the turn up again, and
                            // may never: end it here, and the process.
                            tracing::info!(thread = %self.thread_id, "stopped before claude went on; stopping claude");
                            self.inner.forget(self.thread_id, self.process);
                            run.shutdown().await;
                            return self.end_current(TurnOutcome::Interrupted);
                        }
                        Some(Inbox::Stop { turn }) => self.stop_turn(&mut run, turn).await,
                        Some(Inbox::StopTask(task_id)) => self.stop_task(&run, &task_id).await,
                        Some(Inbox::End) => {
                            tracing::info!(thread = %self.thread_id, "thread deleted; stopping claude");
                            self.inner.forget(self.thread_id, self.process);
                            run.shutdown().await;
                            return None;
                        }
                    }
                }
                event = run.next_event() => match event {
                    Some(RunEvent::Idle) => {
                        if self.current.is_none() {
                            idle_since = Some(Instant::now());
                        }
                    }
                    Some(RunEvent::TurnStarted) => {
                        self.reopened = false;
                        self.report(&mut run, RunEvent::TurnStarted).await;
                        if self.stop_wanted.is_some() && self.stop_wanted == self.current {
                            self.stop_wanted = None;
                            self.interrupt(&mut run).await;
                        }
                    }
                    Some(event) => self.report(&mut run, event).await,
                    None => return self.exited(run, &mut messages).await,
                },
                () = until(idle_deadline) => {
                    match self.inner.retire(self.thread_id, self.process, &messages) {
                        Some(stopped) => {
                            tracing::info!(thread = %self.thread_id, "claude idle; stopping it");
                            run.shutdown().await;
                            let _ = stopped.send(true);
                            self.inner.forget(self.thread_id, self.process);
                            return None;
                        }
                        // A message came in the meantime: it is next.
                        None => idle_since = None,
                    }
                }
            }
        }
    }

    /// The daemon stops before `claude` was started for `first`.
    fn stopped_before_start(&mut self, first: &Message) -> Option<Command> {
        self.inner.forget(self.thread_id, self.process);
        // A turn being reopened after a wait is left for the next start to
        // take up again, as a waiting one is.
        if first.message.is_none() {
            return Some(Command::EndInterruptedTurn {
                thread_id: self.thread_id,
            });
        }
        self.end_current(TurnOutcome::Interrupted)
    }

    /// `claude` starts with `options`: what it need not be told again.
    fn starts_with(&mut self, options: &RunOptions) {
        self.told_auto_resume = options.auto_resume.unwrap_or(true);
        self.told_auto_compact = options.auto_compact.unwrap_or(true);
        self.told_model = Some(running_model(options.model.as_deref()));
        self.told_effort = Some(options.effort.clone());
        self.told_mode = Some(options.permission_mode);
        self.may_bypass = options.permission_mode == PermissionMode::BypassPermissions;
    }

    /// Tell `claude` the thread's auto-resume as it is now (the thread's
    /// choice, else the setting), if that is not what it was last told.
    /// Turned off while the turn waits for a usage limit, the turn stops
    /// waiting and ends usage-limited.
    async fn tell_auto_resume(&mut self, run: &mut Run) {
        let on = self.auto_resume_now();
        if on == self.told_auto_resume {
            return;
        }
        match tokio::time::timeout(TURN_END_GRACE, run.set_auto_resume(on)).await {
            Ok(Ok(())) => {
                // Only what claude took: a refused change is tried again
                // at the next one.
                self.told_auto_resume = on;
                tracing::info!(thread = %self.thread_id, on, "auto-resume changed");
            }
            Ok(Err(err)) => {
                tracing::warn!(thread = %self.thread_id, on, %err, "claude refused the auto-resume change");
            }
            Err(_) => {
                tracing::warn!(thread = %self.thread_id, on, "claude did not answer the auto-resume change");
            }
        }
    }

    /// Tell `claude` the setting of auto-compact as it is now, if that is
    /// not what it was last told; a change it did not take is tried again
    /// at the next one.
    async fn tell_auto_compact(&mut self, run: &mut Run) {
        let on = self.inner.config(self.project.as_ref()).auto_compact;
        if on == self.told_auto_compact {
            return;
        }
        match tokio::time::timeout(TURN_END_GRACE, run.set_auto_compact(on)).await {
            Ok(Ok(())) => self.told_auto_compact = on,
            Ok(Err(err)) => {
                tracing::warn!(thread = %self.thread_id, on, %err, "claude refused the auto-compact change");
            }
            Err(_) => {
                tracing::warn!(thread = %self.thread_id, on, "claude did not answer the auto-compact change");
            }
        }
    }

    /// `message` as `claude` is given it, what it has attached read.
    async fn composed(&self, message: &UserMessage, folder: Option<PathBuf>) -> Composed {
        attachments::compose(message, folder, self.inner.gh.get().map(AsRef::as_ref)).await
    }

    /// Start `claude` again, in the same session, for `message`'s turn in a
    /// mode the one that just stopped could not take; or, if it does not
    /// start, how its turn ends (its process is then forgotten). `options`
    /// is what the first was started with.
    async fn restart(
        &mut self,
        options: &RunOptions,
        message: &Message,
    ) -> Result<Run, TurnOutcome> {
        tracing::info!(thread = %self.thread_id, "starting claude again to bypass permissions");
        let options = RunOptions {
            resume: self.session.clone(),
            resume_interrupted_turn: false,
            cwd: options.cwd.clone(),
            settings: options.settings.clone(),
            permission_mode: PermissionMode::BypassPermissions,
            ..self.inner.start_options(self.project.as_ref(), message)
        };
        self.starts_with(&options);
        self.inner.launcher.launch(options).await.map_err(|err| {
            tracing::warn!(thread = %self.thread_id, %err, "claude did not start again");
            self.inner.forget(self.thread_id, self.process);
            TurnOutcome::Failed {
                message: start_failure(&err),
            }
        })
    }

    /// Tell `claude` what the thread chose for `message`'s turn, where that
    /// is not what it runs with: its model, how hard it thinks and its
    /// permission mode; or why it did not take one.
    async fn tell_choices(&mut self, run: &mut Run, message: &Message) -> Result<(), String> {
        self.tell_model(run, message.model.clone()).await?;
        self.tell_effort(run, message.effort.clone()).await?;
        match message.permission_mode {
            Some(mode) => self.tell_mode(run, mode).await,
            None => Ok(()),
        }
    }

    /// Have `claude`'s model think as hard as `effort` says, if it does not
    /// already; or why it did not take that.
    async fn tell_effort(&mut self, run: &mut Run, effort: Option<String>) -> Result<(), String> {
        if self.told_effort.as_ref() == Some(&effort) {
            return Ok(());
        }
        let level = effort.as_deref().unwrap_or("its default").to_owned();
        match tokio::time::timeout(TURN_END_GRACE, run.set_effort(effort.as_deref())).await {
            Ok(Ok(())) => {
                tracing::info!(thread = %self.thread_id, %level, "effort changed");
                self.told_effort = Some(effort);
                Ok(())
            }
            Ok(Err(err)) => Err(format!(
                "Claude did not change its effort to {level}: {err}"
            )),
            Err(_) => {
                self.told_effort = None;
                Err(format!(
                    "Claude did not answer the change of its effort to {level}."
                ))
            }
        }
    }

    /// Switch `claude` to permission mode `mode`, if it was not told so
    /// last; or why it did not switch.
    async fn tell_mode(&mut self, run: &mut Run, mode: PermissionMode) -> Result<(), String> {
        if self.told_mode == Some(mode) {
            return Ok(());
        }
        let name = mode.as_str();
        match tokio::time::timeout(TURN_END_GRACE, run.set_permission_mode(mode)).await {
            Ok(Ok(())) => {
                tracing::info!(thread = %self.thread_id, mode = name, "permission mode changed");
                self.told_mode = Some(mode);
                Ok(())
            }
            Ok(Err(err)) => {
                tracing::warn!(thread = %self.thread_id, mode = name, %err, "claude refused the permission mode");
                Err(format!(
                    "Claude did not switch to the permission mode {name}: {err}"
                ))
            }
            Err(_) => {
                self.told_mode = None;
                tracing::warn!(thread = %self.thread_id, mode = name, "claude did not answer the permission mode");
                Err(format!(
                    "Claude did not answer the switch to the permission mode {name}."
                ))
            }
        }
    }

    /// Switch `claude` to the thread's own `model` (`None`: the setting's,
    /// as it is now) before its next turn, if that is not the one it runs;
    /// or why it did not switch.
    async fn tell_model(&mut self, run: &mut Run, model: Option<String>) -> Result<(), String> {
        let model = model.or_else(|| self.inner.config(self.project.as_ref()).model);
        let model = running_model(model.as_deref());
        if self.told_model.as_ref() == Some(&model) {
            return Ok(());
        }
        match tokio::time::timeout(TURN_END_GRACE, run.set_model(&model)).await {
            Ok(Ok(())) => {
                tracing::info!(thread = %self.thread_id, %model, "model changed");
                self.told_model = Some(model);
                Ok(())
            }
            Ok(Err(err)) => Err(format!("Claude did not switch to the model {model}: {err}")),
            Err(_) => {
                // It may still take it: the next turn says which again.
                self.told_model = None;
                Err(format!(
                    "Claude did not answer the switch to the model {model}."
                ))
            }
        }
    }

    /// The thread's auto-resume as it is now: its own choice, else the
    /// setting.
    fn auto_resume_now(&self) -> bool {
        self.auto_resume
            .unwrap_or_else(|| self.inner.config(self.project.as_ref()).auto_resume)
    }

    /// Auto-resume went off for a turn reopened after a wait, which
    /// `claude` has not taken up yet (and may never): the turn ends
    /// usage-limited there, keeping its wait's reset, and that `claude`
    /// is closed.
    async fn give_up_reopened(mut self, run: Run) -> Option<Command> {
        tracing::info!(thread = %self.thread_id, "auto-resume off before claude went on; stopping claude");
        self.inner.forget(self.thread_id, self.process);
        run.shutdown().await;
        self.end_current(TurnOutcome::UsageLimited { resets_at: None })
    }

    /// The user asked to stop turn `turn`: interrupt it if `claude` is
    /// running it, or as soon as `claude` begins it. A request for a turn
    /// this process is not running (it has just ended) changes nothing.
    async fn stop_turn(&mut self, run: &mut Run, turn: u64) {
        if self.current != Some(turn) {
            return;
        }
        if run.in_turn() {
            self.interrupt(run).await;
        } else {
            self.stop_wanted = Some(turn);
        }
    }

    /// Ask `claude` to interrupt its turn, waiting at most
    /// [`TURN_END_GRACE`] for it to take the request; the turn then ends
    /// as `claude` reports it.
    async fn interrupt(&self, run: &mut Run) {
        match tokio::time::timeout(TURN_END_GRACE, run.interrupt()).await {
            Ok(Ok(())) => tracing::info!(thread = %self.thread_id, "claude interrupted the turn"),
            Ok(Err(err)) => {
                tracing::warn!(thread = %self.thread_id, %err, "claude refused the interrupt");
            }
            Err(_) => {
                tracing::warn!(thread = %self.thread_id, "claude did not answer the interrupt")
            }
        }
    }

    /// Ask `claude` to stop task `task_id` alone, waiting at most
    /// [`TURN_END_GRACE`] for it to take the request. Nothing is recorded
    /// here: the task ends when `claude` says so, and one it refuses to
    /// stop (it has just ended, say) stays as it is.
    async fn stop_task(&self, run: &Run, task_id: &str) {
        match tokio::time::timeout(TURN_END_GRACE, run.stop_task(task_id)).await {
            Ok(Ok(())) => {
                tracing::info!(thread = %self.thread_id, %task_id, "claude stopped the task")
            }
            Ok(Err(err)) => {
                tracing::warn!(thread = %self.thread_id, %task_id, %err, "claude did not stop the task");
            }
            Err(_) => {
                tracing::warn!(thread = %self.thread_id, %task_id, "claude did not answer the request to stop the task");
            }
        }
    }

    /// Report what `claude` did, as the command the engine decides.
    async fn report(&mut self, run: &mut Run, event: RunEvent) {
        let thread_id = self.thread_id;
        let command = match event {
            RunEvent::SessionStarted { session_id } => {
                self.session = Some(session_id.clone());
                Command::RecordProviderSession {
                    thread_id,
                    session_id,
                }
            }
            RunEvent::TurnStarted => {
                if self.current.is_some() {
                    return;
                }
                // claude went on by itself: a turn of its own.
                self.current = self.started_by_claude().await;
                return;
            }
            RunEvent::WaitingForUsageLimit { resets_at } => {
                let Some(turn) = self.current else { return };
                Command::WaitForUsageLimit {
                    thread_id,
                    turn,
                    resets_at: resets_at.and_then(from_unix_seconds),
                }
            }
            RunEvent::UsageLimitCleared => {
                let Some(turn) = self.current else { return };
                Command::EndUsageLimitWait { thread_id, turn }
            }
            RunEvent::ApprovalRequested(approval) => {
                self.request_approval(run, approval).await;
                return;
            }
            RunEvent::ThreadsAsked(asked) => {
                self.create_threads(run, asked).await;
                return;
            }
            RunEvent::ApprovalWithdrawn { request_id } => {
                let Some(turn) = self.current else { return };
                Command::WithdrawApproval {
                    thread_id,
                    turn,
                    request_id,
                }
            }
            RunEvent::ToolDenied { tool, reason } => {
                let Some(turn) = self.current else { return };
                Command::RecordToolDenied {
                    thread_id,
                    turn,
                    tool,
                    reason,
                }
            }
            RunEvent::TurnEnded(end) => {
                self.stop_wanted = None;
                // A thought cut short is not timed into the next one.
                self.thinking_since = None;
                self.streamed_at = None;
                let Some(turn) = self.current.take() else {
                    tracing::warn!(thread = %thread_id, "claude ended a turn no one started");
                    return;
                };
                ended(thread_id, turn, end)
            }
            RunEvent::Idle => return,
            RunEvent::Streaming(streaming) => {
                self.stream(streaming);
                return;
            }
            RunEvent::Transcript(piece) => {
                let thinking_ms = match piece.kind {
                    oneiric_provider_claude::PieceKind::Thinking { .. } => {
                        self.thinking_since.take().map(|since| {
                            u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
                        })
                    }
                    _ => None,
                };
                Command::RecordTranscript {
                    thread_id,
                    turn: self.current,
                    item: transcript::item(piece, thinking_ms),
                }
            }
        };
        if let Err(err) = self.ctx.report(command).await {
            tracing::warn!(thread = %thread_id, %err, "could not record what claude did");
        }
    }

    /// Send on what `claude` is writing for the running turn, at most
    /// every [`STREAMING_EVERY`] (its end always), and note when a thought
    /// began.
    fn stream(&mut self, streaming: Option<oneiric_provider_claude::Streaming>) {
        let Some(turn) = self.current else { return };
        let now = Instant::now();
        if streaming.as_ref().is_some_and(|s| s.thinking) && self.thinking_since.is_none() {
            self.thinking_since = Some(now);
        }
        if streaming.is_some()
            && self
                .streamed_at
                .is_some_and(|at| now.duration_since(at) < STREAMING_EVERY)
        {
            return;
        }
        self.streamed_at = streaming.is_some().then_some(now);
        self.inner.streaming.send(LiveStreaming {
            thread_id: self.thread_id,
            turn,
            streaming,
        });
    }

    /// Record that `claude` asks to run a tool call; it waits for the
    /// user's answer, which comes as an [`Effect::AnswerApproval`]. If it
    /// cannot be recorded, no answer would ever come: deny it now.
    async fn request_approval(&mut self, run: &mut Run, approval: ToolApproval) {
        let recorded = match self.current {
            Some(turn) => {
                let command = Command::RequestApproval {
                    thread_id: self.thread_id,
                    turn,
                    request: ApprovalRequest {
                        asked_by: approval.asked_by.map(|asker| Asker {
                            agent_id: asker.agent_id,
                            agent_type: asker.agent_type,
                            description: asker.description,
                            workflow: asker.workflow,
                        }),
                        request_id: approval.request_id.clone(),
                        tool: approval.tool,
                        subject: approval.subject,
                        description: approval.description,
                        tool_call: approval.tool_call,
                        kind: request_kind(approval.kind),
                        always: approval.always.map(|always| match always {
                            oneiric_provider_claude::AlwaysAllow::AcceptEdits => {
                                AlwaysAllow::AcceptEdits
                            }
                            oneiric_provider_claude::AlwaysAllow::Rules { label } => {
                                AlwaysAllow::Rules { label }
                            }
                        }),
                    },
                };
                match self.ctx.report(command).await {
                    Ok(_) => true,
                    Err(err) => {
                        tracing::warn!(thread = %self.thread_id, %err, "could not record claude's approval request");
                        false
                    }
                }
            }
            None => false,
        };
        if !recorded
            && run
                .answer(&approval.request_id, ApprovalAnswer::Deny)
                .await
                .is_err()
        {
            tracing::debug!(thread = %self.thread_id, "claude's input closed before it was answered");
        }
    }

    /// Create the threads `claude` asks for, and tell it so at once; or
    /// why they were not created. When they are many the user is asked,
    /// and `claude` waits for their answer, which comes as an
    /// [`Effect::AnswerApproval`].
    async fn create_threads(&mut self, run: &mut Run, asked: ThreadsAsked) {
        let request_id = asked.request_id;
        // The threads are made in this one's project.
        let project = self.project.as_ref().map(ProjectRoot::as_str);
        let setup_script = crate::setup::script(self.inner.settings.borrow().settings_for(project));
        let worktrees = asked.threads.iter().any(|new| new.worktree != Some(false));
        let commit = match self.folder.clone().filter(|_| worktrees) {
            Some(folder) => commit_at(folder).await,
            None => None,
        };
        let created = match self.current {
            None => Err("no turn runs here".to_owned()),
            Some(turn) => {
                let command = Command::CreateThreads {
                    thread_id: self.thread_id,
                    turn,
                    request_id: request_id.clone(),
                    tool_call: asked.tool_call,
                    asked: NewThreads {
                        threads: asked
                            .threads
                            .into_iter()
                            .map(|new| NewThread {
                                title: new.title,
                                task: new.task,
                                worktree: new.worktree,
                                model: new.model,
                            })
                            .collect(),
                        setup_script,
                        commit,
                        permission_mode: self.told_mode.map(mode_of),
                    },
                };
                self.ctx
                    .report(command)
                    .await
                    .map_err(|err| err.to_string())
            }
        };
        let answered = match created {
            Ok(committed) => {
                let asks = |c: &CommittedEvent| matches!(c.event, Event::ApprovalRequested { .. });
                if committed.iter().any(asks) {
                    return;
                }
                run.answer(&request_id, ApprovalAnswer::Allow).await
            }
            Err(why) => {
                tracing::info!(thread = %self.thread_id, %why, "claude's threads were not created");
                run.refuse_threads(&request_id, &format!("No thread was created: {why}."))
            }
        };
        if answered.is_err() {
            tracing::debug!(thread = %self.thread_id, "claude's input closed before it was answered");
        }
    }

    /// Record a turn `claude` began by itself; its number, if recorded.
    async fn started_by_claude(&self) -> Option<u64> {
        let command = Command::StartProviderTurn {
            thread_id: self.thread_id,
        };
        match self.ctx.report(command).await {
            Ok(committed) => committed.iter().find_map(|c| match c.event {
                Event::TurnStarted { turn, .. } => Some(turn),
                _ => None,
            }),
            Err(err) => {
                tracing::warn!(thread = %self.thread_id, %err, "could not record claude's own turn");
                None
            }
        }
    }

    /// The daemon is stopping: interrupt the running turn and give it
    /// [`TURN_END_GRACE`] to end, then close `claude`'s input, give it its
    /// grace period to exit, and kill what is left of its tree.
    async fn stop(mut self, mut run: Run) -> Option<Command> {
        // A turn waiting for a usage limit (or reopened to go on after
        // one) is left as it is: `claude`'s session keeps it, and the
        // interruption decides to take it up again at the next start.
        if let Some(turn) = self.current
            && (run.waiting_for_usage_limit() || self.reopened)
        {
            tracing::info!(thread = %self.thread_id, turn, "stopping while the turn waits for a usage limit; it goes on at the next start");
            self.inner.forget(self.thread_id, self.process);
            run.shutdown().await;
            return Some(Command::EndInterruptedTurn {
                thread_id: self.thread_id,
            });
        }
        if self.current.is_some() || run.in_turn() {
            let deadline = Instant::now() + TURN_END_GRACE;
            let interrupted = tokio::time::timeout_at(deadline, run.interrupt()).await;
            if !matches!(interrupted, Ok(Ok(()))) {
                tracing::debug!(thread = %self.thread_id, "claude did not take the interrupt");
            }
            while self.current.is_some() {
                tokio::select! {
                    event = run.next_event() => match event {
                        Some(event) => self.report(&mut run, event).await,
                        None => break,
                    },
                    () = tokio::time::sleep_until(deadline) => break,
                }
            }
        }
        // Recorded before the slower part, so it is in even if the engine's
        // grace runs out while claude exits.
        if let Some(command) = self.end_current(TurnOutcome::Interrupted)
            && let Err(err) = self.ctx.report(command).await
        {
            tracing::warn!(thread = %self.thread_id, %err, "could not record the interrupted turn");
        }
        self.inner.forget(self.thread_id, self.process);
        run.shutdown().await;
        None
    }

    /// `claude` exited (its output closed) or stopped taking input: the
    /// turn it was running, if any, failed. So did one handed to it just
    /// before it was forgotten and not yet read (it can exit while idle as
    /// a message arrives): left there, that turn would run until the
    /// daemon restarts, and the thread refuse every message.
    async fn exited(
        mut self,
        run: Run,
        messages: &mut mpsc::UnboundedReceiver<Inbox>,
    ) -> Option<Command> {
        // Forgotten, the slot's sender is dropped: nothing more arrives.
        self.inner.forget(self.thread_id, self.process);
        while self.current.is_none()
            && let Ok(waiting) = messages.try_recv()
        {
            if let Inbox::Turn(message) = waiting {
                self.current = Some(message.turn);
            }
        }
        let stderr = run.stderr_tail();
        tracing::warn!(thread = %self.thread_id, ?stderr, "claude exited");
        run.shutdown().await;
        self.end_current(TurnOutcome::Failed {
            message: with_stderr("claude exited during the turn".to_owned(), &stderr),
        })
    }

    /// The command that ends the running turn with `outcome`, if one runs.
    fn end_current(&mut self, outcome: TurnOutcome) -> Option<Command> {
        let turn = self.current.take()?;
        Some(Command::EndTurn {
            thread_id: self.thread_id,
            turn,
            outcome,
            reply: None,
            usage: None,
            model: None,
        })
    }
}

/// The name of the model a `claude` started or switched with `model` runs:
/// [`DEFAULT_MODEL`], its own pick, when none was named.
fn running_model(model: Option<&str>) -> String {
    model.unwrap_or(DEFAULT_MODEL).to_owned()
}

/// The commit `folder` has checked out, if it is in a repository with one.
async fn commit_at(folder: PathBuf) -> Option<String> {
    let head = tokio::task::spawn_blocking(move || Git::find()?.head(&folder)).await;
    match head {
        Ok(Ok(commit)) => Some(commit),
        // No repository, or an empty one: making a worktree says so.
        Ok(Err(err)) => {
            tracing::debug!(%err, "no commit to start a created thread's worktree from");
            None
        }
        Err(err) => {
            tracing::warn!(%err, "reading a folder's commit failed");
            None
        }
    }
}

/// Where a thread's `claude` runs: its project's root or its worktree, or
/// `None` for the home folder.
fn cwd_of(folder: &WorkingFolder) -> Option<PathBuf> {
    match folder {
        WorkingFolder::Project(root) => Some(PathBuf::from(root.as_str())),
        WorkingFolder::Worktree(path) => Some(PathBuf::from(path)),
        WorkingFolder::Home => None,
    }
}

/// Completes when the settings change (`true`), or when they no longer
/// can (`false`: their sender is gone); never without them.
async fn settings_changed(settings: Option<&mut watch::Receiver<Loaded>>) -> bool {
    match settings {
        Some(settings) => settings.changed().await.is_ok(),
        None => std::future::pending().await,
    }
}

/// Completes at `deadline`, or never without one.
async fn until(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

/// The command for a turn's end.
fn ended(thread_id: ThreadId, turn: u64, end: TurnEnd) -> Command {
    let outcome = match end.outcome {
        Outcome::Completed => TurnOutcome::Completed,
        Outcome::Interrupted => TurnOutcome::Interrupted,
        Outcome::UsageLimited { resets_at } => TurnOutcome::UsageLimited {
            resets_at: resets_at.and_then(from_unix_seconds),
        },
        Outcome::Failed { message } => TurnOutcome::Failed { message },
    };
    Command::EndTurn {
        thread_id,
        turn,
        outcome,
        reply: end.reply,
        model: end.model,
        usage: end.usage.map(|usage| TurnUsage {
            context: usage.context.map(|context| ContextUse {
                tokens: context.tokens,
                window: context.window,
            }),
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            cache_creation_input_tokens: usage.cache_creation_input_tokens,
            cache_read_input_tokens: usage.cache_read_input_tokens,
            cost_micro_usd: usage
                .cost_usd
                .filter(|cost| cost.is_finite() && *cost >= 0.0)
                // Rounded to the nearest millionth; no cost is that large.
                .map(|cost| (cost * 1e6).round() as u64),
        }),
    }
}

/// Unix seconds as a [`Timestamp`]; `None` before the epoch.
fn from_unix_seconds(seconds: i64) -> Option<Timestamp> {
    let seconds = u64::try_from(seconds).ok()?;
    Some(Timestamp::from_millis(seconds.saturating_mul(1_000)))
}

/// Why `claude` did not start, for people.
fn start_failure(err: &StartError) -> String {
    let message = format!("claude could not start: {err}");
    match err {
        StartError::Control { stderr, .. } => with_stderr(message, stderr),
        _ => message,
    }
}

/// `message`, then the last of `stderr`.
fn with_stderr(message: String, stderr: &[String]) -> String {
    let tail = &stderr[stderr.len().saturating_sub(STDERR_LINES)..];
    if tail.is_empty() {
        message
    } else {
        format!("{message}:\n{}", tail.join("\n"))
    }
}

/// The adapter's answer for a decision: an accepted plan leaves plan mode
/// in Claude's mode of that name.
fn answer_for(decision: &ApprovalDecision) -> ApprovalAnswer {
    match decision {
        ApprovalDecision::Allow => ApprovalAnswer::Allow,
        ApprovalDecision::AllowAlways => ApprovalAnswer::AllowAlways,
        ApprovalDecision::Deny => ApprovalAnswer::Deny,
        ApprovalDecision::Answer { answers } => ApprovalAnswer::Answer(
            answers
                .iter()
                .map(|answer| GivenAnswer {
                    chosen: answer.chosen.clone(),
                    other: answer.other.clone(),
                })
                .collect(),
        ),
        ApprovalDecision::ApprovePlan { mode } => ApprovalAnswer::ApprovePlan(mode_for(*mode)),
        ApprovalDecision::KeepPlanning { feedback } => {
            ApprovalAnswer::KeepPlanning(feedback.clone())
        }
    }
}

/// The permission mode Claude names `mode`.
fn mode_of(mode: PermissionMode) -> oneiric_core::PermissionMode {
    match mode {
        PermissionMode::Default => oneiric_core::PermissionMode::Default,
        PermissionMode::AcceptEdits => oneiric_core::PermissionMode::AcceptEdits,
        PermissionMode::Plan => oneiric_core::PermissionMode::Plan,
        PermissionMode::Auto => oneiric_core::PermissionMode::Auto,
        PermissionMode::DontAsk => oneiric_core::PermissionMode::DontAsk,
        PermissionMode::BypassPermissions => oneiric_core::PermissionMode::BypassPermissions,
    }
}

/// Claude's name for a permission mode a thread keeps.
fn mode_for(mode: oneiric_core::PermissionMode) -> PermissionMode {
    match mode {
        oneiric_core::PermissionMode::Default => PermissionMode::Default,
        oneiric_core::PermissionMode::AcceptEdits => PermissionMode::AcceptEdits,
        oneiric_core::PermissionMode::Plan => PermissionMode::Plan,
        oneiric_core::PermissionMode::Auto => PermissionMode::Auto,
        oneiric_core::PermissionMode::DontAsk => PermissionMode::DontAsk,
        oneiric_core::PermissionMode::BypassPermissions => PermissionMode::BypassPermissions,
    }
}

/// What kind of answer the adapter says a request wants, for the core.
fn request_kind(kind: AskKind) -> RequestKind {
    match kind {
        AskKind::Tool => RequestKind::Tool,
        AskKind::Questions(questions) => RequestKind::Question {
            questions: questions
                .into_iter()
                .map(|question| Question {
                    header: question.header,
                    question: question.question,
                    options: question
                        .options
                        .into_iter()
                        .map(|option| QuestionOption {
                            label: option.label,
                            description: option.description,
                        })
                        .collect(),
                    multi_select: question.multi_select,
                })
                .collect(),
        },
        AskKind::Plan(plan) => RequestKind::Plan { plan },
    }
}

#[cfg(test)]
mod tests {
    use oneiric_core::{ApprovalOutcome, Entry, Task, TaskKind, TaskState, TaskStatus, ToolStatus};
    use oneiric_engine::{Change, EngineHandle};
    use oneiric_provider_claude::TurnUsage as ClaudeUsage;
    use oneiric_provider_claude::testing::{FakeClaude, Recorded};
    use oneiric_store::Store;

    use super::*;
    use crate::test_support::FixedClock;

    /// Wait for thread 1 to have ended `turns` turns.
    async fn until_ended(engine: &EngineHandle, turns: u64) {
        let (_, mut stream) = engine.open_stream(Some(0), None).await.unwrap();
        let wait = async {
            loop {
                let ended = match stream.next().await.unwrap().unwrap() {
                    Change::Snapshot { threads, .. } => {
                        threads.iter().any(|t| t.turns == turns && t.turn.is_none())
                    }
                    Change::ThreadUpserted { thread, .. } => {
                        thread.turns == turns && thread.turn.is_none()
                    }
                    _ => false,
                };
                if ended {
                    return;
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(10), wait)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn an_idle_claude_is_stopped_and_the_next_message_resumes_its_session() {
        let claude = FakeClaude::playing([
            Recorded::new("2.1.352", "resume", 0),
            Recorded::new("2.1.352", "resume", 1),
        ]);
        let executor = ClaudeExecutor::with_idle_stop(claude.clone(), Duration::from_millis(50));
        let store = Store::open_in_memory().unwrap();
        let engine = oneiric_engine::spawn(
            store,
            FixedClock(Timestamp::from_millis(1)),
            executor.clone(),
        )
        .unwrap();
        let thread_id = ThreadId::new(1);
        engine
            .execute(Command::CreateThread {
                setup: Default::default(),
                issue: None,
                model: None,
                title: "t".into(),
                project_id: None,
            })
            .await
            .unwrap();
        let send = |text: &str| Command::SendMessage {
            thread_id,
            message: text.into(),
        };
        engine
            .execute(send(
                "Remember the code word 'pineapple'. Reply with exactly: OK",
            ))
            .await
            .unwrap();
        until_ended(&engine, 1).await;
        // Idle for the idle period: stopped, and forgotten.
        let stopped = async {
            while !executor.inner.lock().is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), stopped)
            .await
            .unwrap();
        engine
            .execute(send("What was the code word? Reply with only the word."))
            .await
            .unwrap();
        until_ended(&engine, 2).await;
        let launches = claude.launches();
        assert_eq!(launches.len(), 2);
        assert_eq!(launches[0].resume, None);
        assert_eq!(
            launches[1].resume.as_deref(),
            Some("00000000-0000-0000-0000-000000000003")
        );
        engine.shutdown().await;
    }

    /// Deleting a thread whose turn runs stops its claude: the process is
    /// forgotten (and shut down), with no turn's end reported for it.
    #[tokio::test]
    async fn deleting_a_thread_stops_its_claude() {
        let claude = FakeClaude::playing([Recorded::new("2.1.352", "interrupt", 0)]);
        let executor = ClaudeExecutor::new(claude);
        let store = Store::open_in_memory().unwrap();
        let engine = oneiric_engine::spawn(
            store,
            FixedClock(Timestamp::from_millis(1)),
            executor.clone(),
        )
        .unwrap();
        let thread_id = ThreadId::new(1);
        engine
            .execute(Command::CreateThread {
                setup: Default::default(),
                issue: None,
                model: None,
                title: "t".into(),
                project_id: None,
            })
            .await
            .unwrap();
        engine
            .execute(Command::SendMessage {
                thread_id,
                message: "Run this exact Bash command and nothing else: sleep 60".into(),
            })
            .await
            .unwrap();
        assert!(!executor.inner.lock().is_empty());
        engine
            .execute(Command::DeleteThread { thread_id })
            .await
            .unwrap();
        let stopped = async {
            while !executor.inner.lock().is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), stopped)
            .await
            .unwrap();
        engine.shutdown().await;
    }

    /// [`ClaudeExecutor`], keeping the context the engine gave its last
    /// effect, so a test can run an effect no command asks for yet.
    #[derive(Clone)]
    struct Kept {
        claude: ClaudeExecutor,
        ctx: Arc<Mutex<Option<EffectContext>>>,
    }

    impl Executor for Kept {
        fn run(&self, effect: &Effect, ctx: EffectContext) -> EffectFuture {
            *self.ctx.lock().unwrap() = Some(ctx.clone());
            self.claude.run(effect, ctx)
        }
    }

    impl Kept {
        async fn stop_task(&self, task_id: &str) -> Option<Command> {
            let ctx = self.ctx.lock().unwrap().clone().unwrap();
            let effect = Effect::StopTask {
                thread_id: ThreadId::new(1),
                task_id: task_id.into(),
            };
            self.claude.run(&effect, ctx).await
        }
    }

    /// An engine whose thread 1 runs a turn on `recorded`.
    async fn running(recorded: Recorded) -> (EngineHandle, Kept) {
        let executor = Kept {
            claude: ClaudeExecutor::new(FakeClaude::playing([recorded])),
            ctx: Arc::default(),
        };
        let engine = oneiric_engine::spawn(
            Store::open_in_memory().unwrap(),
            FixedClock(Timestamp::from_millis(1)),
            executor.clone(),
        )
        .unwrap();
        let create = Command::CreateThread {
            setup: Default::default(),
            issue: None,
            model: None,
            title: "t".into(),
            project_id: None,
        };
        engine.execute(create).await.unwrap();
        let send = Command::SendMessage {
            thread_id: ThreadId::new(1),
            message: "go".into(),
        };
        engine.execute(send).await.unwrap();
        (engine, executor)
    }

    /// Wait (up to 10 s) until thread 1 has one task, in `state`.
    async fn until_task(engine: &EngineHandle, state: TaskState) -> Task {
        let wait = async {
            loop {
                let mut tasks = engine.tasks(ThreadId::new(1)).await.unwrap().tasks;
                assert!(tasks.len() <= 1, "{tasks:?}");
                match tasks.pop() {
                    Some(task) if task.state == state => return task,
                    _ => tokio::time::sleep(Duration::from_millis(10)).await,
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(10), wait)
            .await
            .unwrap_or_else(|_| panic!("the task never was {state:?}"))
    }

    /// How the tool calls of `task`'s subagent stand, opened anew; it has
    /// shown nothing after them.
    async fn calls_in(engine: &EngineHandle, task: &Task) -> Vec<Option<ToolStatus>> {
        let page = engine
            .subagent(ThreadId::new(1), task.task_id.clone())
            .await
            .unwrap()
            .unwrap();
        assert!(
            matches!(page.entries.last(), Some(Entry::Tool { .. })),
            "{page:?}"
        );
        page.entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Tool { status, .. } => Some(*status),
                _ => None,
            })
            .collect()
    }

    async fn thread_1(engine: &EngineHandle) -> oneiric_core::Thread {
        let (_, mut stream) = engine.open_stream(Some(0), None).await.unwrap();
        loop {
            match stream.next().await.unwrap().unwrap() {
                Change::Snapshot { mut threads, .. } => return threads.remove(0),
                Change::ThreadUpserted { thread, .. } => return *thread,
                _ => {}
            }
        }
    }

    /// Wait (up to 10 s) until thread 1 has a request to answer; its id.
    async fn until_asked(engine: &EngineHandle) -> String {
        let wait = async {
            loop {
                let turn = thread_1(engine).await.turn;
                match turn.and_then(|turn| turn.approvals.first().cloned()) {
                    Some(approval) => return approval.request.request_id,
                    None => tokio::time::sleep(Duration::from_millis(10)).await,
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(10), wait)
            .await
            .unwrap()
    }

    /// Each kind of task stops alone: it ends as `claude` says, stopped,
    /// and the thread's one turn completes.
    #[tokio::test]
    async fn stopping_a_task_ends_it_alone() {
        for name in [
            "stop-subagent",
            "stop-subagent-idle",
            "stop-subagent-foreground",
            "stop-background-command",
        ] {
            let (engine, executor) = running(Recorded::new("2.1.352", name, 0)).await;
            let task = until_task(&engine, TaskState::Running).await;
            assert_eq!(executor.stop_task(&task.task_id).await, None, "{name}");
            until_ended(&engine, 1).await;
            until_task(&engine, TaskState::Ended(TaskStatus::Stopped)).await;
            let thread = thread_1(&engine).await;
            assert_eq!(
                (thread.turns, thread.last_outcome),
                (1, Some(TurnOutcome::Completed)),
                "{name}"
            );
            if task.kind == TaskKind::Subagent {
                assert_eq!(calls_in(&engine, &task).await, [Some(ToolStatus::Stopped)]);
            }
            engine.shutdown().await;
        }
    }

    /// A subagent stopped while its approval waits: `claude` withdraws the
    /// request, so nobody is asked any more, and then goes on by itself
    /// before it reports idle, which is still the thread's one turn.
    #[tokio::test]
    async fn stopping_a_subagent_that_asks_cancels_what_it_asked() {
        let recorded = Recorded::new("2.1.352", "stop-subagent-asking", 0);
        let (engine, executor) = running(recorded).await;
        until_asked(&engine).await;
        let task = until_task(&engine, TaskState::Running).await;
        executor.stop_task(&task.task_id).await;
        until_task(&engine, TaskState::Ended(TaskStatus::Stopped)).await;
        until_ended(&engine, 1).await;
        assert_eq!(calls_in(&engine, &task).await, [Some(ToolStatus::Stopped)]);

        let page = engine.transcript(ThreadId::new(1), None).await.unwrap();
        let [turn] = &page.turns[..] else {
            panic!("{page:?}")
        };
        let answers: Vec<_> = turn
            .entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Approval { outcome, .. } => Some(outcome.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(answers, [Some(ApprovalOutcome::Cancelled)]);
        assert_eq!(
            turn.entries.last(),
            Some(&Entry::Text {
                text: "noted".into()
            })
        );
        engine.shutdown().await;
    }

    /// One `claude` refuses to stop is left as it is: what it asked still
    /// waits, and once answered it ends as it would have, with the turn.
    #[tokio::test]
    async fn a_task_claude_refuses_to_stop_stays_as_it_is() {
        // It stops no task, so the fake refuses to.
        let recorded = Recorded::new("2.1.352", "subagent-approval-background", 0);
        let (engine, executor) = running(recorded).await;
        let request_id = until_asked(&engine).await;
        let task = until_task(&engine, TaskState::Running).await;
        executor.stop_task(&task.task_id).await;
        // Handled after the stop, as what reaches the process is in order.
        let allow = Command::ResolveApproval {
            thread_id: ThreadId::new(1),
            request_id,
            decision: ApprovalDecision::Allow,
        };
        engine.execute(allow).await.unwrap();
        until_ended(&engine, 1).await;
        until_task(&engine, TaskState::Ended(TaskStatus::Completed)).await;
        assert_eq!(
            thread_1(&engine).await.last_outcome,
            Some(TurnOutcome::Completed)
        );
        engine.shutdown().await;
    }

    /// With no process running for the thread there is no task to stop,
    /// and none is started for it.
    #[tokio::test]
    async fn stopping_a_task_without_a_process_does_nothing() {
        let (engine, executor) = running(Recorded::new("2.1.352", "plain-turn", 0)).await;
        until_ended(&engine, 1).await;
        let without = Kept {
            claude: ClaudeExecutor::new(FakeClaude::playing([])),
            ctx: Arc::clone(&executor.ctx),
        };
        assert_eq!(without.stop_task("a1").await, None);
        assert!(without.claude.inner.lock().is_empty());
        assert_eq!(thread_1(&engine).await.turns, 1);
        engine.shutdown().await;
    }

    #[test]
    fn a_turns_end_carries_its_outcome_reply_and_usage_in_the_cores_units() {
        let end = TurnEnd {
            model: None,
            outcome: Outcome::UsageLimited {
                resets_at: Some(946_684_800),
            },
            reply: Some("You've hit your limit".into()),
            usage: Some(ClaudeUsage {
                context: None,
                input_tokens: 2,
                output_tokens: 4,
                cache_creation_input_tokens: 19_223,
                cache_read_input_tokens: 1,
                cost_usd: Some(0.003_846_8),
            }),
        };
        assert_eq!(
            ended(ThreadId::new(3), 2, end),
            Command::EndTurn {
                model: None,
                thread_id: ThreadId::new(3),
                turn: 2,
                outcome: TurnOutcome::UsageLimited {
                    resets_at: Some(Timestamp::from_millis(946_684_800_000)),
                },
                reply: Some("You've hit your limit".into()),
                usage: Some(TurnUsage {
                    context: None,
                    input_tokens: 2,
                    output_tokens: 4,
                    cache_creation_input_tokens: 19_223,
                    cache_read_input_tokens: 1,
                    cost_micro_usd: Some(3_847),
                }),
            }
        );
    }

    #[test]
    fn a_reset_before_the_epoch_is_not_known() {
        assert_eq!(from_unix_seconds(-1), None);
        assert_eq!(from_unix_seconds(2), Some(Timestamp::from_millis(2_000)));
    }

    #[test]
    fn a_failure_quotes_the_last_of_stderr() {
        let stderr: Vec<String> = (1..=8).map(|n| format!("line {n}")).collect();
        assert_eq!(
            with_stderr("claude exited".into(), &stderr),
            "claude exited:\nline 4\nline 5\nline 6\nline 7\nline 8"
        );
        assert_eq!(with_stderr("claude exited".into(), &[]), "claude exited");
    }
}
