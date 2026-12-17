//! The engine thread: it owns the store and the projection and handles
//! [`Request`]s strictly in order. Deciding, committing and publishing a
//! command, and catching a client up, all happen here, so what a client is
//! sent always matches the projection.

use oneiric_core::{Command, DecideContext, Project, ProjectId, State, Subject, Thread, ThreadId};
use oneiric_store::Store;
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::history::History;
use crate::{Change, Clock, CommittedEvent, EngineError};

pub(crate) enum Request {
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

/// Events read from the store at once while loading the projection.
const LOAD_BATCH: usize = 1_000;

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

/// The id after the highest one in use (ids start at 1).
fn next_id(highest: Option<u64>) -> u64 {
    highest.map_or(1, |id| id + 1)
}

pub(crate) struct Actor<C> {
    store: Store,
    state: State,
    history: History,
    clock: C,
    changes: broadcast::Sender<Change>,
}

impl<C: Clock> Actor<C> {
    /// An actor over `store`, its projection folded from the whole log,
    /// publishing each change on `changes`.
    pub(crate) fn new(
        store: Store,
        clock: C,
        changes: broadcast::Sender<Change>,
    ) -> Result<Self, EngineError> {
        let (state, history) = load(&store)?;
        Ok(Self {
            store,
            state,
            history,
            clock,
            changes,
        })
    }

    /// Handle `requests` in order until every sender is dropped.
    pub(crate) fn run(mut self, mut requests: mpsc::Receiver<Request>) {
        while let Some(request) = requests.blocking_recv() {
            self.handle(request);
        }
        tracing::debug!("engine thread stopped");
    }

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
        let mut changed: Vec<(u64, Subject)> = self.history.changed_after(after).collect();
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
