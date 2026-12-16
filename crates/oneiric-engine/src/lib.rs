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
//! Clients read the log through a resume stream ([`EngineHandle::open_stream`]),
//! which decides where each client starts and yields every event once.

mod resume;

pub use resume::{Opened, ResumeStream};

use std::time::{SystemTime, UNIX_EPOCH};

use oneiric_core::{Command, DecideContext, DecideError, Event, State, ThreadId, Timestamp};
use oneiric_store::{Store, StoreError, StoredEvent};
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

impl From<StoredEvent> for CommittedEvent {
    fn from(stored: StoredEvent) -> Self {
        Self {
            seq: stored.seq,
            event: stored.event,
        }
    }
}

enum Request {
    Execute {
        command: Command,
        reply: oneshot::Sender<Result<Vec<CommittedEvent>, EngineError>>,
    },
    ReadAfter {
        after: u64,
        limit: usize,
        reply: oneshot::Sender<Result<Vec<CommittedEvent>, EngineError>>,
    },
    LatestSeq {
        reply: oneshot::Sender<Result<u64, EngineError>>,
    },
}

/// Cheap, cloneable handle to the engine thread.
#[derive(Clone)]
pub struct EngineHandle {
    requests: mpsc::Sender<Request>,
    events: broadcast::Sender<CommittedEvent>,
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

    pub(crate) async fn read_after(
        &self,
        after: u64,
        limit: usize,
    ) -> Result<Vec<CommittedEvent>, EngineError> {
        let (reply, rx) = oneshot::channel();
        self.call(
            Request::ReadAfter {
                after,
                limit,
                reply,
            },
            rx,
        )
        .await?
    }

    pub(crate) async fn latest_seq(&self) -> Result<u64, EngineError> {
        let (reply, rx) = oneshot::channel();
        self.call(Request::LatestSeq { reply }, rx).await?
    }

    /// Live events committed after this call.
    pub(crate) fn subscribe(&self) -> broadcast::Receiver<CommittedEvent> {
        self.events.subscribe()
    }

    async fn call<T>(&self, request: Request, rx: oneshot::Receiver<T>) -> Result<T, EngineError> {
        self.requests
            .send(request)
            .await
            .map_err(|_| EngineError::Stopped)?;
        rx.await.map_err(|_| EngineError::Stopped)
    }
}

/// How many live events a stream may fall behind before it catches up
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
    let state = store.load_state()?;
    let log_id: std::sync::Arc<str> = store.log_id().into();
    let (requests, mut rx) = mpsc::channel::<Request>(256);
    let (events, _) = broadcast::channel(live_capacity);
    let publisher = events.clone();

    std::thread::Builder::new()
        .name("oneiric-engine".into())
        .spawn(move || {
            let mut actor = Actor {
                store,
                state,
                clock,
                events: publisher,
            };
            while let Some(request) = rx.blocking_recv() {
                actor.handle(request);
            }
            tracing::debug!("engine thread stopped");
        })
        .map_err(|_| EngineError::Stopped)?;

    Ok(EngineHandle {
        requests,
        events,
        log_id,
    })
}

struct Actor<C> {
    store: Store,
    state: State,
    clock: C,
    events: broadcast::Sender<CommittedEvent>,
}

impl<C: Clock> Actor<C> {
    fn handle(&mut self, request: Request) {
        // A dropped reply means the caller gave up; there is nothing to do.
        match request {
            Request::Execute { command, reply } => {
                let _ = reply.send(self.execute(&command));
            }
            Request::ReadAfter {
                after,
                limit,
                reply,
            } => {
                let result = self
                    .store
                    .read_after(after, limit)
                    .map(|events| events.into_iter().map(CommittedEvent::from).collect())
                    .map_err(EngineError::from);
                let _ = reply.send(result);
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
            // No subscribers is fine; they read the backlog when they connect.
            let _ = self.events.send(item.clone());
        }
        Ok(committed)
    }

    fn next_thread_id(&self) -> ThreadId {
        let max = self
            .state
            .threads
            .keys()
            .next_back()
            .map_or(0, |id| id.get());
        ThreadId::new(max + 1)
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
            .execute(Command::CreateThread { title: "a".into() })
            .await
            .unwrap();
        let second = engine
            .execute(Command::CreateThread { title: "b".into() })
            .await
            .unwrap();
        assert_eq!(first[0].seq, 1);
        assert_eq!(
            second[0].event,
            Event::ThreadCreated {
                thread_id: ThreadId::new(2),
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
            .execute(Command::CreateThread { title: " ".into() })
            .await;
        assert!(matches!(
            result,
            Err(EngineError::Rejected(DecideError::EmptyTitle))
        ));
        assert_eq!(engine.latest_seq().await.unwrap(), 0);
    }

    #[tokio::test]
    async fn a_stream_receives_committed_events() {
        let engine = engine();
        let (_, mut stream) = engine.open_stream(None, None).await.unwrap();
        engine
            .execute(Command::CreateThread { title: "x".into() })
            .await
            .unwrap();
        assert_eq!(stream.next().await.unwrap().unwrap().seq, 1);
    }
}
