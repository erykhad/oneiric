//! The orchestrator. One thread owns the store and the projection; commands
//! arrive on a channel and are handled strictly in order:
//!
//! 1. [`oneiric_core::decide`] turns the command into events (no IO),
//! 2. the store commits them in one transaction,
//! 3. the projection applies them and subscribers are notified,
//! 4. the effects the decision asked for, committed in the same
//!    transaction (the outbox), start ([`Executor`]).
//!
//! Effects (provider turns, git, terminals) never run inside a decision or
//! a transaction. What they find out comes back as commands, decided and
//! committed like any other; an effect's result is committed in the same
//! transaction that takes it out of the outbox. Effects a previous run left
//! unfinished are reported interrupted when the engine starts, and a
//! stopping engine tells running effects and waits a grace period for
//! their results (ADR 0009).
//!
//! The actor runs on a dedicated OS thread because SQLite calls block; the
//! effects run on the runtime that started the engine.
//!
//! Clients see the projection through a resume stream
//! ([`EngineHandle::open_stream`]): a snapshot of every project and thread,
//! then each one as it changes. It decides where each client starts and
//! sends each change once.
//!
//! A thread's transcript is read a page of turns at a time
//! ([`EngineHandle::transcript`]), and each change to a turn is published
//! as its events are committed ([`EngineHandle::transcript_changes`]).
//! Its tasks (subagents, background commands) are read whole
//! ([`EngineHandle::tasks`]), a subagent's conversation likewise
//! ([`EngineHandle::subagent`]), and each change to either is published
//! as it is committed ([`EngineHandle::task_changes`]).
//!
//! Modules: `actor` is the engine thread, `effects` runs effects,
//! `history` remembers where in the log each row last changed, `resume`
//! turns that into each client's stream, `transcripts` reads and follows
//! threads' transcripts, `tasks` their tasks, and `clock` is where time
//! comes from.

mod actor;
mod clock;
mod effects;
mod history;
mod resume;
mod tasks;
mod transcripts;

pub use clock::{Clock, SystemClock};
pub use effects::{EffectContext, EffectFuture, Executor, NoExecutor};
pub use resume::{Change, Opened, ResumeStream};
pub use tasks::{SubagentPage, TaskChange, TaskList};
pub use transcripts::{PAGE_TURNS, TranscriptChange, TranscriptPage, TurnHeader};

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use actor::{Actor, CaughtUp, Request};
use effects::Worker;
use oneiric_core::{Command, DecideError, Event, ThreadId, WorkingFolder};
use oneiric_store::{Store, StoreError};
use tokio::sync::{broadcast, mpsc, oneshot};

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("command rejected: {0}")]
    Rejected(#[from] DecideError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("engine has stopped")]
    Stopped,
}

/// Why the engine did not start.
#[derive(Debug, thiserror::Error)]
pub enum SpawnError {
    #[error("could not load the event log: {0}")]
    Load(#[from] StoreError),
    #[error("the engine must be started from inside a Tokio runtime, which runs its effects")]
    NoRuntime,
    /// The engine thread, or the runtime it runs on, could not be built.
    #[error("could not start the engine thread or its runtime: {0}")]
    Thread(std::io::Error),
}

/// An event with its position in the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommittedEvent {
    pub seq: u64,
    pub event: Event,
}

/// Cheap, cloneable handle to the engine thread.
#[derive(Clone)]
pub struct EngineHandle {
    requests: mpsc::Sender<Request>,
    changes: broadcast::Sender<Change>,
    transcripts: broadcast::Sender<TranscriptChange>,
    tasks: broadcast::Sender<TaskChange>,
    log_id: Arc<str>,
}

impl EngineHandle {
    /// Identity of the event log; sequence numbers only mean something with it.
    pub fn log_id(&self) -> &str {
        &self.log_id
    }

    pub async fn execute(&self, command: Command) -> Result<Vec<CommittedEvent>, EngineError> {
        let (reply, rx) = oneshot::channel();
        let command = Box::new(command);
        self.call(Request::Execute { command, reply }, rx).await?
    }

    pub(crate) async fn catch_up(&self, after: u64) -> Result<CaughtUp, EngineError> {
        let (reply, rx) = oneshot::channel();
        self.call(Request::CatchUp { after, reply }, rx).await?
    }

    /// A page of `thread_id`'s turns: the newest ones before `before` (a
    /// page's `earlier`), or the newest of all with `None`. A thread that
    /// does not exist has no turns.
    pub async fn transcript(
        &self,
        thread_id: ThreadId,
        before: Option<u64>,
    ) -> Result<TranscriptPage, EngineError> {
        let (reply, rx) = oneshot::channel();
        self.call(
            Request::Transcript {
                thread_id,
                before,
                reply,
            },
            rx,
        )
        .await?
    }

    /// Every change to any thread's transcript, from this call on. A
    /// receiver that falls behind misses changes (`Lagged`), and should
    /// read the page again.
    pub fn transcript_changes(&self) -> broadcast::Receiver<TranscriptChange> {
        self.transcripts.subscribe()
    }

    /// `thread_id`'s tasks: the subagents, background commands and
    /// workflows its turns started, each as it stands. A thread that does
    /// not exist has none.
    pub async fn tasks(&self, thread_id: ThreadId) -> Result<TaskList, EngineError> {
        let (reply, rx) = oneshot::channel();
        self.call(Request::Tasks { thread_id, reply }, rx).await?
    }

    /// Task `task_id` of `thread_id`, with its subagent's conversation (a
    /// command's has no entries); `None` if the thread has no such task.
    pub async fn subagent(
        &self,
        thread_id: ThreadId,
        task_id: String,
    ) -> Result<Option<SubagentPage>, EngineError> {
        let (reply, rx) = oneshot::channel();
        self.call(
            Request::Subagent {
                thread_id,
                task_id,
                reply,
            },
            rx,
        )
        .await?
    }

    /// Every change to any thread's tasks and their subagents'
    /// conversations, from this call on. A receiver that falls behind
    /// misses changes (`Lagged`), and should read them again.
    pub fn task_changes(&self) -> broadcast::Receiver<TaskChange> {
        self.tasks.subscribe()
    }

    /// Where `thread_id`'s provider runs (its worktree once ready, its
    /// project's root, or the home folder), as the projection now says;
    /// `None` for a thread that does not exist.
    pub async fn working_folder(
        &self,
        thread_id: ThreadId,
    ) -> Result<Option<WorkingFolder>, EngineError> {
        let (reply, rx) = oneshot::channel();
        self.call(Request::WorkingFolder { thread_id, reply }, rx)
            .await
    }

    /// Where `thread_id`'s terminals open, or why they cannot now, as
    /// [`oneiric_core::State::terminal_place`] says of the projection.
    pub async fn terminal_place(
        &self,
        thread_id: ThreadId,
    ) -> Result<Result<oneiric_core::TerminalPlace, DecideError>, EngineError> {
        let (reply, rx) = oneshot::channel();
        self.call(Request::TerminalPlace { thread_id, reply }, rx)
            .await
    }

    /// The folder git may change for `thread_id` now, or why not, as
    /// [`oneiric_core::git_folder`] says of the projection: what staging
    /// asks before it runs.
    pub async fn git_folder(
        &self,
        thread_id: ThreadId,
    ) -> Result<Result<WorkingFolder, DecideError>, EngineError> {
        let (reply, rx) = oneshot::channel();
        self.call(Request::GitFolder { thread_id, reply }, rx).await
    }

    /// The threads that stopping the engine would interrupt: those doing
    /// something ([`oneiric_core::State::working_threads`]), and those with
    /// a background task running.
    pub async fn working_threads(&self) -> Result<BTreeSet<ThreadId>, EngineError> {
        let (reply, rx) = oneshot::channel();
        self.call(Request::WorkingThreads { reply }, rx).await
    }

    /// The working folder of each thread in a project that neither it
    /// nor its project is archived ([`oneiric_core::State::project_folders`]),
    /// as the projection now says: what the daemon looks up pull requests
    /// for (ADR 0020).
    pub async fn project_folders(&self) -> Result<Vec<(ThreadId, WorkingFolder)>, EngineError> {
        let (reply, rx) = oneshot::channel();
        self.call(Request::ProjectFolders { reply }, rx).await
    }

    /// The folder of project `project_id`, archived or not, as the
    /// projection now says; `None` for a project that does not exist.
    pub async fn project_root(
        &self,
        project_id: oneiric_core::ProjectId,
    ) -> Result<Option<oneiric_core::ProjectRoot>, EngineError> {
        let (reply, rx) = oneshot::channel();
        self.call(Request::ProjectRoot { project_id, reply }, rx)
            .await
    }

    /// The folder of the project `thread_id` is in, as the projection now
    /// says; `None` for a thread in none, or that does not exist.
    pub async fn project_root_of(
        &self,
        thread_id: ThreadId,
    ) -> Result<Option<oneiric_core::ProjectRoot>, EngineError> {
        let (reply, rx) = oneshot::channel();
        self.call(Request::ProjectRootOf { thread_id, reply }, rx)
            .await
    }

    /// Every project's folder, archived or not, as the projection now says.
    pub async fn project_roots(
        &self,
    ) -> Result<Vec<(oneiric_core::ProjectId, oneiric_core::ProjectRoot)>, EngineError> {
        let (reply, rx) = oneshot::channel();
        self.call(Request::ProjectRoots { reply }, rx).await
    }

    pub(crate) async fn latest_seq(&self) -> Result<u64, EngineError> {
        let (reply, rx) = oneshot::channel();
        self.call(Request::LatestSeq { reply }, rx).await?
    }

    /// Stop the engine, even while other handles remain: tell running
    /// effects, commit what they send for up to the grace period, then
    /// close the store. Resolves once the engine has stopped; requests sent
    /// after it fail at once with [`EngineError::Stopped`], also while
    /// effects still run. Dropping every handle stops the engine the same
    /// way, without waiting for it.
    pub async fn shutdown(&self) {
        let (reply, rx) = oneshot::channel();
        if self
            .requests
            .send(Request::Shutdown { reply })
            .await
            .is_ok()
        {
            let _ = rx.await;
        }
    }

    /// Each project and thread as it changes, from this call on.
    pub(crate) fn subscribe(&self) -> broadcast::Receiver<Change> {
        self.changes.subscribe()
    }

    async fn call<T>(&self, request: Request, rx: oneshot::Receiver<T>) -> Result<T, EngineError> {
        self.requests
            .send(request)
            .await
            .map_err(|_| EngineError::Stopped)?;
        rx.await.map_err(|_| EngineError::Stopped)
    }
}

/// How the engine is tuned; tests shorten what would make them slow.
struct Config {
    /// How many live changes a stream may fall behind before it catches
    /// up from the store instead.
    live_capacity: usize,
    /// How long a stopping engine waits for its effects' results: an
    /// agent asked to stop gets 5 s to end its turn and 5 s more to exit
    /// before it is killed.
    grace: Duration,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            live_capacity: 1_024,
            grace: Duration::from_secs(10),
        }
    }
}

/// Start the engine thread, with `executor` running the effects decisions
/// ask for. Call it from inside a Tokio runtime: the effects run there.
/// It stops when every handle is dropped or on
/// [`EngineHandle::shutdown`].
pub fn spawn(
    store: Store,
    clock: impl Clock,
    executor: impl Executor,
) -> Result<EngineHandle, SpawnError> {
    spawn_with(store, clock, Arc::new(executor), Config::default())
}

fn spawn_with(
    store: Store,
    clock: impl Clock,
    executor: Arc<dyn Executor>,
    config: Config,
) -> Result<EngineHandle, SpawnError> {
    let effects_runtime =
        tokio::runtime::Handle::try_current().map_err(|_| SpawnError::NoRuntime)?;
    // The engine thread's own: it waits for requests and effects, and
    // blocks on SQLite, which the daemon's runtime must never do.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .map_err(SpawnError::Thread)?;
    let log_id: Arc<str> = store.log_id().into();
    let (changes, _) = broadcast::channel(config.live_capacity);
    let (transcripts, _) = broadcast::channel(config.live_capacity);
    let (tasks, _) = broadcast::channel(config.live_capacity);
    let (internal, internal_rx) = mpsc::channel(256);
    let worker = Worker::new(executor, effects_runtime, internal);
    let actor = Actor::new(
        store,
        clock,
        changes.clone(),
        transcripts.clone(),
        tasks.clone(),
        worker,
        config.grace,
    )?;
    let (requests, rx) = mpsc::channel::<Request>(256);

    std::thread::Builder::new()
        .name("oneiric-engine".into())
        .spawn(move || runtime.block_on(actor.run(rx, internal_rx)))
        .map_err(SpawnError::Thread)?;

    Ok(EngineHandle {
        requests,
        changes,
        transcripts,
        tasks,
        log_id,
    })
}

#[cfg(test)]
mod tests {
    use oneiric_core::{ThreadId, Timestamp};

    use super::*;

    pub(crate) struct FixedClock;

    impl Clock for FixedClock {
        fn now(&self) -> Timestamp {
            Timestamp::from_millis(42)
        }
    }

    fn engine() -> EngineHandle {
        spawn(Store::open_in_memory().unwrap(), FixedClock, NoExecutor).unwrap()
    }

    #[tokio::test]
    async fn executes_commands_and_allocates_thread_ids() {
        let engine = engine();
        let first = engine
            .execute(Command::CreateThread {
                setup: Default::default(),
                issue: None,
                model: None,
                title: "a".into(),
                project_id: None,
            })
            .await
            .unwrap();
        let second = engine
            .execute(Command::CreateThread {
                setup: Default::default(),
                issue: None,
                model: None,
                title: "b".into(),
                project_id: None,
            })
            .await
            .unwrap();
        assert_eq!(first[0].seq, 1);
        assert_eq!(
            second[0].event,
            Event::ThreadCreated {
                thread_id: ThreadId::new(2),
                project_id: None,
                title: "b".into(),
                created_at: Timestamp::from_millis(42),
                created_by: None,
            }
        );
        assert_eq!(engine.latest_seq().await.unwrap(), 2);
    }

    #[tokio::test]
    async fn a_threads_working_folder_comes_from_the_projection() {
        let engine = engine();
        engine
            .execute(Command::CreateThread {
                setup: Default::default(),
                issue: None,
                model: None,
                title: "a".into(),
                project_id: None,
            })
            .await
            .unwrap();
        assert_eq!(
            engine.working_folder(ThreadId::new(1)).await.unwrap(),
            Some(WorkingFolder::Home)
        );
        assert_eq!(engine.working_folder(ThreadId::new(2)).await.unwrap(), None);
    }

    #[tokio::test]
    async fn the_folders_of_threads_in_projects_come_from_the_projection() {
        let engine = engine();
        let root = std::env::temp_dir().to_string_lossy().into_owned();
        engine
            .execute(Command::CreateProject { root, name: None })
            .await
            .unwrap();
        for project_id in [Some(oneiric_core::ProjectId::new(1)), None] {
            engine
                .execute(Command::CreateThread {
                    setup: Default::default(),
                    issue: None,
                    model: None,
                    title: "a".into(),
                    project_id,
                })
                .await
                .unwrap();
        }
        let folders = engine.project_folders().await.unwrap();
        assert!(
            matches!(&folders[..], [(id, WorkingFolder::Project(_))] if *id == ThreadId::new(1)),
            "{folders:?}"
        );
    }

    #[tokio::test]
    async fn a_projects_folder_comes_from_the_projection() {
        let engine = engine();
        let root = std::env::temp_dir().to_string_lossy().into_owned();
        engine
            .execute(Command::CreateProject {
                root: root.clone(),
                name: None,
            })
            .await
            .unwrap();
        let project = oneiric_core::ProjectId::new(1);
        let found = engine.project_root(project).await.unwrap().unwrap();
        assert_eq!(
            std::path::Path::new(found.as_str()),
            std::path::Path::new(&root).components().as_path()
        );
        let missing = oneiric_core::ProjectId::new(2);
        assert_eq!(engine.project_root(missing).await.unwrap(), None);
        // Every project's, and that of a thread's project.
        let all = engine.project_roots().await.unwrap();
        assert_eq!(all, [(project, found.clone())]);
        for (thread, project_id, expected) in [(1, Some(project), Some(found)), (2, None, None)] {
            engine
                .execute(Command::CreateThread {
                    setup: Default::default(),
                    issue: None,
                    model: None,
                    title: "t".into(),
                    project_id,
                })
                .await
                .unwrap();
            let thread = ThreadId::new(thread);
            assert_eq!(engine.project_root_of(thread).await.unwrap(), expected);
        }
        let missing = engine.project_root_of(ThreadId::new(3)).await.unwrap();
        assert_eq!(missing, None);
    }

    #[tokio::test]
    async fn rejected_commands_commit_nothing() {
        let engine = engine();
        let result = engine
            .execute(Command::CreateThread {
                setup: Default::default(),
                issue: None,
                model: None,
                title: " ".into(),
                project_id: None,
            })
            .await;
        assert!(matches!(
            result,
            Err(EngineError::Rejected(DecideError::EmptyTitle))
        ));
        assert_eq!(engine.latest_seq().await.unwrap(), 0);
    }

    #[tokio::test]
    async fn a_stream_receives_committed_changes() {
        let engine = engine();
        let (_, mut stream) = engine.open_stream(None, None).await.unwrap();
        engine
            .execute(Command::CreateThread {
                setup: Default::default(),
                issue: None,
                model: None,
                title: "x".into(),
                project_id: None,
            })
            .await
            .unwrap();
        assert!(matches!(
            stream.next().await.unwrap().unwrap(),
            Change::ThreadUpserted { seq: 1, .. }
        ));
    }
}
