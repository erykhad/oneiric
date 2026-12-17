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
//!
//! Modules: `actor` is the engine thread, `history` remembers where in
//! the log each row last changed, `resume` turns that into each client's
//! stream, and `clock` is where time comes from.

mod actor;
mod clock;
mod history;
mod resume;

pub use clock::{Clock, SystemClock};
pub use resume::{Change, Opened, ResumeStream};

use std::sync::Arc;

use actor::{Actor, CaughtUp, Request};
use oneiric_core::{Command, DecideError, Event};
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
    log_id: Arc<str>,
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
    let log_id: Arc<str> = store.log_id().into();
    let (changes, _) = broadcast::channel(live_capacity);
    let actor = Actor::new(store, clock, changes.clone())?;
    let (requests, rx) = mpsc::channel::<Request>(256);

    std::thread::Builder::new()
        .name("oneiric-engine".into())
        .spawn(move || actor.run(rx))
        .map_err(|_| EngineError::Stopped)?;

    Ok(EngineHandle {
        requests,
        changes,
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
