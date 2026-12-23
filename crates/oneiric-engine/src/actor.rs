//! The engine thread: it owns the store, the projection and the running
//! effects, and handles [`Request`]s and what effects send strictly in
//! order. Deciding, committing and publishing a command, starting the
//! effects it asked for, committing their results, and catching a client
//! up all happen here, so what a client is sent always matches the
//! projection.

use std::collections::BTreeSet;
use std::time::Duration;

use oneiric_core::{
    Command, DecideContext, Decision, Project, ProjectId, ProjectRoot, State, Subject, Thread,
    ThreadId, Timestamp, WorkingFolder,
};
use oneiric_store::{EffectId, Store, StoreError};
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::effects::{Internal, Lost, Worker};
use crate::history::History;
use crate::tasks::{SubagentPage, TaskChange, TaskList, Tasks};
use crate::transcripts::{self, TranscriptChange, TranscriptPage, Transcripts};
use crate::{Change, Clock, CommittedEvent, EngineError};

pub(crate) enum Request {
    Execute {
        // Boxed: a command is far larger than any other request.
        command: Box<Command>,
        reply: oneshot::Sender<Result<Vec<CommittedEvent>, EngineError>>,
    },
    CatchUp {
        after: u64,
        reply: oneshot::Sender<Result<CaughtUp, EngineError>>,
    },
    LatestSeq {
        reply: oneshot::Sender<Result<u64, EngineError>>,
    },
    Transcript {
        thread_id: ThreadId,
        before: Option<u64>,
        reply: oneshot::Sender<Result<TranscriptPage, EngineError>>,
    },
    Tasks {
        thread_id: ThreadId,
        reply: oneshot::Sender<Result<TaskList, EngineError>>,
    },
    Subagent {
        thread_id: ThreadId,
        task_id: String,
        reply: oneshot::Sender<Result<Option<SubagentPage>, EngineError>>,
    },
    WorkingFolder {
        thread_id: ThreadId,
        reply: oneshot::Sender<Option<WorkingFolder>>,
    },
    TerminalPlace {
        thread_id: ThreadId,
        reply: oneshot::Sender<Result<oneiric_core::TerminalPlace, oneiric_core::DecideError>>,
    },
    GitFolder {
        thread_id: ThreadId,
        reply: oneshot::Sender<Result<WorkingFolder, oneiric_core::DecideError>>,
    },
    WorkingThreads {
        reply: oneshot::Sender<BTreeSet<ThreadId>>,
    },
    ProjectFolders {
        reply: oneshot::Sender<Vec<(ThreadId, WorkingFolder)>>,
    },
    ProjectRoot {
        project_id: ProjectId,
        reply: oneshot::Sender<Option<ProjectRoot>>,
    },
    ProjectRootOf {
        thread_id: ThreadId,
        reply: oneshot::Sender<Option<ProjectRoot>>,
    },
    ProjectRoots {
        reply: oneshot::Sender<Vec<(ProjectId, ProjectRoot)>>,
    },
    /// Stop the engine (see [`crate::EngineHandle::shutdown`]); `reply`
    /// is answered once it has stopped and closed the store.
    Shutdown { reply: oneshot::Sender<()> },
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

/// Fold the whole log into the projection, its [`History`] and the
/// threads' tasks.
fn load(store: &Store, tasks: &mut Tasks) -> Result<(State, History), StoreError> {
    let mut state = State::default();
    let mut history = History::default();
    let mut after = 0;
    loop {
        let batch = store.read_after(after, LOAD_BATCH)?;
        let Some(last) = batch.last() else {
            tasks.loaded();
            return Ok((state, history));
        };
        after = last.seq;
        for stored in &batch {
            state.apply(&stored.event);
            history.record(stored.event.subject(), stored.seq);
            tasks.learn(stored.seq, &stored.event);
        }
    }
}

pub(crate) struct Actor<C> {
    store: Store,
    state: State,
    history: History,
    clock: C,
    changes: broadcast::Sender<Change>,
    transcripts: Transcripts,
    tasks: Tasks,
    worker: Worker,
    /// How long a stopping engine waits for its effects' results.
    grace: Duration,
}

impl<C: Clock> Actor<C> {
    /// An actor over `store`, its projection folded from the whole log,
    /// publishing each change on `changes` and running effects with
    /// `worker`.
    pub(crate) fn new(
        store: Store,
        clock: C,
        changes: broadcast::Sender<Change>,
        transcript_changes: broadcast::Sender<TranscriptChange>,
        task_changes: broadcast::Sender<TaskChange>,
        worker: Worker,
        grace: Duration,
    ) -> Result<Self, StoreError> {
        let mut tasks = Tasks::new(task_changes);
        let (state, history) = load(&store, &mut tasks)?;
        Ok(Self {
            store,
            state,
            history,
            clock,
            changes,
            transcripts: Transcripts::new(transcript_changes),
            tasks,
            worker,
            grace,
        })
    }

    /// Report what the last run left unfinished, then handle `requests`
    /// and what effects send on `internal`, in order, until every request
    /// sender is dropped or [`Request::Shutdown`] arrives; then stop the
    /// effects and close the store.
    pub(crate) async fn run(
        mut self,
        mut requests: mpsc::Receiver<Request>,
        mut internal: mpsc::Receiver<Internal>,
    ) {
        self.recover();
        let mut shutdowns = Vec::new();
        loop {
            tokio::select! {
                request = requests.recv() => match request {
                    None => break,
                    Some(Request::Shutdown { reply }) => {
                        shutdowns.push(reply);
                        break;
                    }
                    Some(request) => self.handle(request),
                },
                Some(message) = internal.recv() => self.handle_internal(message),
                lost = self.worker.next_lost() => self.lost(lost),
            }
        }
        self.stop_effects(&mut requests, &mut shutdowns, &mut internal)
            .await;
        // Close the store before saying so.
        drop(self);
        tracing::debug!("engine thread stopped");
        for reply in shutdowns {
            let _ = reply.send(());
        }
    }

    fn handle(&mut self, request: Request) {
        // A dropped reply means the caller gave up; there is nothing to do.
        match request {
            Request::Execute { command, reply } => {
                let _ = reply.send(self.execute(&command, None));
            }
            Request::CatchUp { after, reply } => {
                let _ = reply.send(self.catch_up(after));
            }
            Request::LatestSeq { reply } => {
                let _ = reply.send(self.store.latest_seq().map_err(EngineError::from));
            }
            Request::Transcript {
                thread_id,
                before,
                reply,
            } => {
                let page = transcripts::page(&self.store, thread_id, before);
                let _ = reply.send(page.map_err(EngineError::from));
            }
            Request::Tasks { thread_id, reply } => {
                let list = self
                    .store
                    .latest_seq()
                    .map(|seq| self.tasks.list(thread_id, seq));
                let _ = reply.send(list.map_err(EngineError::from));
            }
            Request::Subagent {
                thread_id,
                task_id,
                reply,
            } => {
                let page = self.tasks.subagent(&self.store, thread_id, &task_id);
                let _ = reply.send(page.map_err(EngineError::from));
            }
            Request::WorkingFolder { thread_id, reply } => {
                let _ = reply.send(self.state.working_folder(thread_id));
            }
            Request::TerminalPlace { thread_id, reply } => {
                let _ = reply.send(self.state.terminal_place(thread_id));
            }
            Request::GitFolder { thread_id, reply } => {
                let _ = reply.send(oneiric_core::git_folder(&self.state, thread_id));
            }
            Request::WorkingThreads { reply } => {
                let mut working: BTreeSet<ThreadId> =
                    self.state.working_threads().into_iter().collect();
                working.extend(self.tasks.running());
                let _ = reply.send(working);
            }
            Request::ProjectFolders { reply } => {
                let _ = reply.send(self.state.project_folders());
            }
            Request::ProjectRoot { project_id, reply } => {
                let root = self.state.projects.get(&project_id);
                let _ = reply.send(root.map(|project| project.root.clone()));
            }
            Request::ProjectRootOf { thread_id, reply } => {
                let _ = reply.send(self.state.project_root_of(thread_id).cloned());
            }
            Request::ProjectRoots { reply } => {
                let projects = self.state.projects.values();
                let roots = projects.map(|project| (project.id, project.root.clone()));
                let _ = reply.send(roots.collect());
            }
            // `run` stops on it before handing requests here.
            Request::Shutdown { .. } => {}
        }
    }

    fn handle_internal(&mut self, message: Internal) {
        match message {
            Internal::Report { command, reply } => {
                let _ = reply.send(self.execute(&command, None));
            }
            Internal::ProjectRootOf { thread_id, reply } => {
                let _ = reply.send(self.state.project_root_of(thread_id).cloned());
            }
            Internal::Finished { id, command } => self.finish(id, command),
        }
    }

    /// An effect task ended: if it ended without sending its result,
    /// record it interrupted.
    fn lost(&mut self, lost: Option<Lost>) {
        if let Some(lost) = lost {
            self.finish(lost.id, Some(lost.interrupted));
        }
    }

    /// Every effect a previous run committed and did not finish ended
    /// with that run: report each interrupted, in the order they were
    /// committed. None is run again blindly; what the interruption leads
    /// to (asking for the effect again, say) is decided like any command.
    /// A row this build cannot decode cannot be reported (its
    /// interruption depends on what it was), so it stays pending and is
    /// logged, at every start, until a build that can read it reports it
    /// (ADR 0009); the others are reported all the same.
    fn recover(&mut self) {
        let pending = match self.store.pending_effects() {
            Ok(pending) => pending,
            Err(error) => {
                tracing::error!(%error, "could not read the outbox; unfinished effects stay pending");
                return;
            }
        };
        for pending in pending {
            match pending {
                Ok(pending) => {
                    tracing::info!(id = %pending.id, effect = ?pending.effect, "effect interrupted by the last stop");
                    let interrupted = pending.effect.interrupted();
                    self.finish(pending.id, Some(interrupted));
                }
                Err(error) => {
                    tracing::error!(%error, "effect this build cannot read; it stays pending, unreported");
                }
            }
        }
    }

    /// Commit the result of the effect `id`, finishing it. A result that
    /// is rejected finishes it all the same, with nothing else committed;
    /// one that cannot be committed leaves it pending, to be reported
    /// interrupted at the next start.
    fn finish(&mut self, id: EffectId, command: Option<Command>) {
        let result = match &command {
            Some(command) => self.execute(command, Some(id)),
            None => self.commit(self.clock.now(), Decision::default(), Some(id)),
        };
        let error = match result {
            Ok(_) => return,
            Err(EngineError::Rejected(reason)) => {
                tracing::warn!(%id, ?command, %reason, "effect result rejected; finishing the effect without it");
                match self.commit(self.clock.now(), Decision::default(), Some(id)) {
                    Ok(_) => return,
                    Err(error) => error,
                }
            }
            Err(error) => error,
        };
        match error {
            // Finished already (a stale id): there is nothing left to do.
            EngineError::Store(StoreError::EffectNotPending(_)) => {
                tracing::error!(%id, ?command, %error, "effect result for an effect that is not pending; dropped");
            }
            _ => {
                tracing::error!(%id, ?command, %error, "could not finish effect; it stays pending");
            }
        }
    }

    /// Decide `command` and commit it, as the result of the effect
    /// `finishes` if one is given.
    fn execute(
        &mut self,
        command: &Command,
        finishes: Option<EffectId>,
    ) -> Result<Vec<CommittedEvent>, EngineError> {
        let now = self.clock.now();
        let ctx = DecideContext {
            now,
            next_thread_id: self.state.next_thread_id(),
            next_project_id: self.state.next_project_id(),
        };
        let mut decision = oneiric_core::decide(&self.state, command, ctx)?;
        // Turn snapshots (ADR 0018) go first, so a turn's start snapshot
        // is asked for before its provider runs.
        let snapshots = oneiric_core::snapshot_effects(&self.state, &decision);
        decision.effects.splice(0..0, snapshots);
        self.commit(now, decision, finishes)
    }

    /// Commit `decision` (finishing the effect `finishes`, if given), then
    /// apply and publish its events and start its effects.
    fn commit(
        &mut self,
        now: Timestamp,
        decision: Decision,
        finishes: Option<EffectId>,
    ) -> Result<Vec<CommittedEvent>, EngineError> {
        let committed = self.store.commit(now, &decision, finishes)?;
        let events: Vec<CommittedEvent> = committed
            .seqs
            .into_iter()
            .zip(decision.events)
            .map(|(seq, event)| CommittedEvent { seq, event })
            .collect();
        for item in &events {
            self.state.apply(&item.event);
            let subject = item.event.subject();
            self.history.record(subject, item.seq);
            // No subscribers is fine; they catch up when they connect.
            let _ = self.changes.send(self.changed(item.seq, subject));
            self.transcripts
                .committed(&self.store, item.seq, &item.event);
            self.tasks.committed(&self.store, item.seq, &item.event);
        }
        for (id, effect) in committed.effects.iter().zip(&decision.effects) {
            self.worker.start(*id, effect);
        }
        Ok(events)
    }

    /// Tell running effects the engine is stopping and commit what they
    /// send for up to the grace period; drop the ones still running then.
    /// They stay pending, and the next start reports them interrupted.
    ///
    /// Meanwhile every request is refused at once: left waiting, one from
    /// an effect would hold up the engine that waits for that effect.
    /// Others that ask it to shut down are added to `shutdowns`, told once
    /// it has.
    async fn stop_effects(
        &mut self,
        requests: &mut mpsc::Receiver<Request>,
        shutdowns: &mut Vec<oneshot::Sender<()>>,
        internal: &mut mpsc::Receiver<Internal>,
    ) {
        self.worker.stop();
        let deadline = tokio::time::sleep(self.grace);
        tokio::pin!(deadline);
        // `next_lost` resolves each time a task ends, so the loop notices
        // at once when the last one has.
        while !self.worker.is_idle() {
            tokio::select! {
                Some(message) = internal.recv() => self.handle_internal(message),
                // Dropped, its reply says the engine has stopped.
                Some(request) = requests.recv() => {
                    if let Request::Shutdown { reply } = request {
                        shutdowns.push(reply);
                    }
                }
                lost = self.worker.next_lost() => self.lost(lost),
                () = &mut deadline => break,
            }
        }
        // A task sends its result before it ends, so every finished
        // effect's result is queued here. The worker starts nothing now:
        // an effect these results ask for stays pending.
        while let Ok(message) = internal.try_recv() {
            self.handle_internal(message);
        }
        // A result sent between that drain and the abort is lost; its
        // effect stays pending and the next start reports it interrupted
        // (at most once, never twice).
        let left = self.worker.abort();
        if left > 0 {
            tracing::warn!(left, grace = ?self.grace, "effects still running when the engine stopped; the next start reports them interrupted");
        }
    }

    /// `subject` as it is now, as the change made by the event at `seq`:
    /// its row, or that it is gone.
    fn changed(&self, seq: u64, subject: Subject) -> Change {
        match subject {
            Subject::Project(id) => match self.state.projects.get(&id) {
                Some(project) => Change::ProjectUpserted {
                    seq,
                    project: project.clone(),
                },
                None => Change::ProjectRemoved {
                    seq,
                    project_id: id,
                },
            },
            Subject::Thread(id) => match self.state.threads.get(&id) {
                Some(thread) => Change::ThreadUpserted {
                    seq,
                    thread: Box::new(thread.clone()),
                },
                None => Change::ThreadRemoved { seq, thread_id: id },
            },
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
                .map(|(seq, subject)| self.changed(seq, subject))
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
}
