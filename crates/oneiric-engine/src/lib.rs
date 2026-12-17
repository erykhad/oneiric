//! The orchestrator. One thread owns the store and the projection; commands
//! arrive on a channel and are handled strictly in order:
//!
//! 1. [`oneiric_core::decide`] turns the command into events (no IO),
//! 2. the store commits them in one transaction,
//! 3. the projection applies them and subscribers are notified.
//!
//! Side effects (provider turns, git, terminals) will run from an outbox after
//! commit and feed their results back as commands; they never run inside a
//! decision or a transaction.
//!
//! The actor runs on a dedicated OS thread because SQLite calls block.
//!
//! Clients see the projection through a resume stream
//! ([`EngineHandle::open_stream`]): a snapshot of every project and thread,
//! then each one as it changes. It decides where each client starts and
//! sends each change once.

mod resume;

pub use resume::{Change, Opened, ResumeStream};

use std::time::{SystemTime, UNIX_EPOCH};

use std::collections::HashMap;

use oneiric_core::{
    Command, DecideContext, DecideError, Event, Project, ProjectId, State, Subject, Thread,
    ThreadId, Timestamp,
};
use oneiric_store::{Store, StoreError};
use tokio::sync::{broadcast, mpsc, oneshot};

/// Source of time for the engine; tests use a fixed clock.
pub trait Clock: Send + 'static {
    fn now(&self) -> Timestamp;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
            .unwrap_or(0);
        Timestamp::from_millis(millis)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("command rejected: {0}")]
    Rejected(#[from] DecideError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("engine has stopped")]
    Stopped,
}

/// An event with its position in the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommittedEvent {
    pub seq: u64,
    pub event: Event,
}

enum Request {
    Execute {
        command: Command,
        reply: oneshot::Sender<Result<Vec<CommittedEvent>, EngineError>>,
    },
    CatchUp {
        after: u64,
        reply: oneshot::Sender<Result<CaughtUp, EngineError>>,
    },
    LatestSeq {
        reply: oneshot::Sender<Result<u64, EngineError>>,
    },
}

/// What a client that last saw some point in the log needs, computed on
/// the engine thread so it matches the projection exactly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CaughtUp {
    /// The log's last event: everything up to it is covered.
    pub latest: u64,
    /// A snapshot, or each project and thread changed since, in ascending
    /// order of the event that last changed it.
    pub changes: Vec<Change>,
}

/// Cheap, cloneable handle to the engine thread.
#[derive(Clone)]
pub struct EngineHandle {
    requests: mpsc::Sender<Request>,
    changes: broadcast::Sender<Change>,
    log_id: std::sync::Arc<str>,
}

impl EngineHandle {
    /// Identity of the event log; sequence numbers only mean something with it.
    pub fn log_id(&self) -> &str {
        &self.log_id
    }

    pub async fn execute(&self, command: Command) -> Result<Vec<CommittedEvent>, EngineError> {
        let (reply, rx) = oneshot::channel();
        self.call(Request::Execute { command, reply }, rx).await?
    }

    pub(crate) async fn catch_up(&self, after: u64) -> Result<CaughtUp, EngineError> {
        let (reply, rx) = oneshot::channel();
        self.call(Request::CatchUp { after, reply }, rx).await?
    }

    pub(crate) async fn latest_seq(&self) -> Result<u64, EngineError> {
        let (reply, rx) = oneshot::channel();
        self.call(Request::LatestSeq { reply }, rx).await?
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

/// Events read from the store at once while loading the projection.
const LOAD_BATCH: usize = 1_000;

/// How many live changes a stream may fall behind before it catches up
/// from the store instead.
const LIVE_CAPACITY: usize = 1_024;

/// Start the engine thread. It stops when every handle is dropped.
pub fn spawn(store: Store, clock: impl Clock) -> Result<EngineHandle, EngineError> {
    spawn_with_capacity(store, clock, LIVE_CAPACITY)
}

fn spawn_with_capacity(
    store: Store,
    clock: impl Clock,
    live_capacity: usize,
) -> Result<EngineHandle, EngineError> {
    let (state, history) = load(&store)?;
    let log_id: std::sync::Arc<str> = store.log_id().into();
    let (requests, mut rx) = mpsc::channel::<Request>(256);
    let (changes, _) = broadcast::channel(live_capacity);
    let publisher = changes.clone();

    std::thread::Builder::new()
        .name("oneiric-engine".into())
        .spawn(move || {
            let mut actor = Actor {
                store,
                state,
                history,
                clock,
                changes: publisher,
            };
            while let Some(request) = rx.blocking_recv() {
                actor.handle(request);
            }
            tracing::debug!("engine thread stopped");
        })
        .map_err(|_| EngineError::Stopped)?;

    Ok(EngineHandle {
        requests,
        changes,
        log_id,
    })
}

/// Fold the whole log into the projection and its [`History`].
fn load(store: &Store) -> Result<(State, History), EngineError> {
    let mut state = State::default();
    let mut history = History::default();
    let mut after = 0;
    loop {
        let batch = store.read_after(after, LOAD_BATCH)?;
        let Some(last) = batch.last() else {
            return Ok((state, history));
        };
        after = last.seq;
        for stored in &batch {
            state.apply(&stored.event);
            history.record(stored.event.subject(), stored.seq);
        }
    }
}

/// Where in the log each project and thread changed: the thread order (most
/// recent first) and what a resuming client missed.
#[derive(Debug, Default)]
struct History {
    /// The event that last changed each project and thread.
    last: HashMap<Subject, u64>,
    /// The event that created each project.
    created: HashMap<ProjectId, u64>,
}

impl History {
    fn record(&mut self, subject: Subject, seq: u64) {
        self.last.insert(subject, seq);
        if let Subject::Project(id) = subject {
            self.created.entry(id).or_insert(seq);
        }
    }

    fn last(&self, subject: Subject) -> Option<u64> {
        self.last.get(&subject).copied()
    }

    /// Whether rows sent in the order of their last change would mislead a
    /// client that last saw `after`. They would if a project the client has
    /// never seen changed again after it was created: it would then arrive
    /// after threads in it, or after projects created later, which a client
    /// adds after it. Otherwise each new project arrives in creation order
    /// and before its threads, and known projects keep their place.
    fn reorders_after(&self, after: u64) -> bool {
        self.created.iter().any(|(id, created)| {
            *created > after && self.last(Subject::Project(*id)) > Some(*created)
        })
    }
}

/// The id after the highest one in use (ids start at 1).
fn next_id(highest: Option<u64>) -> u64 {
    highest.map_or(1, |id| id + 1)
}

struct Actor<C> {
    store: Store,
    state: State,
    history: History,
    clock: C,
    changes: broadcast::Sender<Change>,
}

impl<C: Clock> Actor<C> {
    fn handle(&mut self, request: Request) {
        // A dropped reply means the caller gave up; there is nothing to do.
        match request {
            Request::Execute { command, reply } => {
                let _ = reply.send(self.execute(&command));
            }
            Request::CatchUp { after, reply } => {
                let _ = reply.send(self.catch_up(after));
            }
            Request::LatestSeq { reply } => {
                let _ = reply.send(self.store.latest_seq().map_err(EngineError::from));
            }
        }
    }

    fn execute(&mut self, command: &Command) -> Result<Vec<CommittedEvent>, EngineError> {
        let now = self.clock.now();
        let ctx = DecideContext {
            now,
            next_thread_id: self.next_thread_id(),
            next_project_id: self.next_project_id(),
        };
        let events = oneiric_core::decide(&self.state, command, ctx)?;
        let seqs = self.store.append(now, &events)?;
        let committed: Vec<CommittedEvent> = seqs
            .into_iter()
            .zip(events)
            .map(|(seq, event)| CommittedEvent { seq, event })
            .collect();
        for item in &committed {
            self.state.apply(&item.event);
            let subject = item.event.subject();
            self.history.record(subject, item.seq);
            if let Some(change) = self.upserted(item.seq, subject) {
                // No subscribers is fine; they catch up when they connect.
                let _ = self.changes.send(change);
            }
        }
        Ok(committed)
    }

    /// `subject` as it is now, as the change made by the event at `seq`.
    fn upserted(&self, seq: u64, subject: Subject) -> Option<Change> {
        match subject {
            Subject::Project(id) => {
                let project = self.state.projects.get(&id)?.clone();
                Some(Change::ProjectUpserted { seq, project })
            }
            Subject::Thread(id) => {
                let thread = self.state.threads.get(&id)?.clone();
                Some(Change::ThreadUpserted { seq, thread })
            }
        }
    }

    /// What a client that last saw `after` needs: from the start (`0`), a
    /// snapshot; otherwise each project and thread changed since, once, as
    /// it is now, oldest change first, unless that would be as many as the
    /// snapshot holds or would arrive in an order that misleads the client
    /// ([`History::reorders_after`]). Rows never go back in `seq`, so a
    /// client that resumes from the highest it saw misses nothing.
    fn catch_up(&self, after: u64) -> Result<CaughtUp, EngineError> {
        let latest = self.store.latest_seq()?;
        let mut changed: Vec<(u64, Subject)> = self
            .history
            .last
            .iter()
            .filter(|(_, seq)| **seq > after)
            .map(|(subject, seq)| (*seq, *subject))
            .collect();
        let total = self.state.projects.len() + self.state.threads.len();
        let changes = if after == 0 || changed.len() >= total || self.history.reorders_after(after)
        {
            vec![self.snapshot(latest)]
        } else {
            changed.sort_unstable();
            changed
                .into_iter()
                .filter_map(|(seq, subject)| self.upserted(seq, subject))
                .collect()
        };
        Ok(CaughtUp { latest, changes })
    }

    /// Every project, in creation order, and every thread, most recently
    /// changed first, as of the event at `seq`.
    fn snapshot(&self, seq: u64) -> Change {
        let mut threads: Vec<&Thread> = self.state.threads.values().collect();
        threads
            .sort_by_key(|thread| std::cmp::Reverse(self.history.last(Subject::Thread(thread.id))));
        Change::Snapshot {
            seq,
            projects: self
                .state
                .projects
                .values()
                .cloned()
                .collect::<Vec<Project>>(),
            threads: threads.into_iter().cloned().collect(),
        }
    }

    fn next_thread_id(&self) -> ThreadId {
        let highest = self.state.threads.keys().next_back();
        ThreadId::new(next_id(highest.map(|id| id.get())))
    }

    fn next_project_id(&self) -> ProjectId {
        let highest = self.state.projects.keys().next_back();
        ProjectId::new(next_id(highest.map(|id| id.get())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) struct FixedClock;

    impl Clock for FixedClock {
        fn now(&self) -> Timestamp {
            Timestamp::from_millis(42)
        }
    }

    fn engine() -> EngineHandle {
        spawn(Store::open_in_memory().unwrap(), FixedClock).unwrap()
    }

    #[tokio::test]
    async fn executes_commands_and_allocates_thread_ids() {
        let engine = engine();
        let first = engine
            .execute(Command::CreateThread {
                title: "a".into(),
                project_id: None,
            })
            .await
            .unwrap();
        let second = engine
            .execute(Command::CreateThread {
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
            }
        );
        assert_eq!(engine.latest_seq().await.unwrap(), 2);
    }

    #[tokio::test]
    async fn rejected_commands_commit_nothing() {
        let engine = engine();
        let result = engine
            .execute(Command::CreateThread {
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
