//! Running effects: the [`Executor`] interface that real executors (a
//! provider supervisor, later) implement, the [`EffectContext`] each effect
//! gets, and the engine's internal `Worker`, which starts each committed
//! effect and keeps track of the running ones.
//!
//! The engine thread starts an effect right after the commit that asked
//! for it, by calling [`Executor::run`] there, in commit order, and runs
//! the future it returns as a task on the daemon's runtime. Whatever the
//! effect finds out comes back as commands: [`EffectContext::report`] while
//! it runs, decided and committed like any client's, and the future's
//! output when it ends, committed in the same transaction that takes the
//! effect out of the outbox.

use std::collections::HashMap;
use std::panic::{self, AssertUnwindSafe};
use std::pin::Pin;
use std::sync::Arc;

use oneiric_core::{Command, Effect};
use oneiric_store::EffectId;
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::{self, JoinSet};

use crate::{CommittedEvent, EngineError};

/// What an effect's task resolves to: the command that records its
/// result, or `None` when there is nothing to record.
pub type EffectFuture = Pin<Box<dyn Future<Output = Option<Command>> + Send>>;

/// Runs effects. The engine owns this interface; real executors plug in
/// when [`crate::spawn`] starts the engine.
pub trait Executor: Send + Sync + 'static {
    /// Start `effect`. Called on the engine thread, for one effect at a
    /// time, in the order the effects were committed, so it must not block:
    /// do what has to happen in commit order (registering the effect,
    /// say) here and the rest in the returned future, which runs as a task
    /// of its own.
    ///
    /// The future's output is the effect's result, committed in the same
    /// transaction that finishes the effect; until that commit the effect
    /// stays pending, and a daemon that stops before it reports the effect
    /// interrupted ([`Effect::interrupted`]) when it starts again. When
    /// `ctx` says the engine is stopping, end soon and return what records
    /// the interruption (`effect.interrupted()`, or a command of the
    /// executor's own that says more); the engine waits a grace period for
    /// it and then drops the future.
    ///
    /// `run` is called with the daemon's runtime entered (the one that
    /// started the engine), so `tokio::spawn`, `Handle::current()` and IO
    /// set up in it (a child process, a socket) belong to that runtime,
    /// and the returned future runs there too. A `run` that panics is
    /// caught: the effect is reported interrupted and the engine goes on,
    /// calling the same executor for later effects, so an executor must
    /// stay usable after a `run` that panicked part way.
    /// Once the engine is stopping it starts no effect: one asked for then
    /// stays pending, and the next start reports it interrupted.
    ///
    /// An executor that keeps an [`crate::EngineHandle`] (to submit
    /// commands of its own) keeps the engine running after every client's
    /// handle is dropped; stop it with [`crate::EngineHandle::shutdown`].
    fn run(&self, effect: &Effect, ctx: EffectContext) -> EffectFuture;
}

/// The executor of a daemon that runs no effects: a release build has
/// none yet ([`Effect`]). One that arrives anyway is logged and reported
/// interrupted, since nothing ran it.
pub struct NoExecutor;

impl Executor for NoExecutor {
    fn run(&self, effect: &Effect, _ctx: EffectContext) -> EffectFuture {
        tracing::error!(?effect, "no executor runs this effect");
        let interrupted = effect.interrupted();
        Box::pin(async move { Some(interrupted) })
    }
}

/// What a running effect can do besides return its result: report what it
/// finds out, and learn that the engine is stopping.
#[derive(Clone)]
pub struct EffectContext {
    internal: mpsc::Sender<Internal>,
    stopping: watch::Receiver<bool>,
}

impl EffectContext {
    /// Submit `command` through the engine, as a client's command is:
    /// decided, committed and published, in the order this effect reports
    /// them. It does not finish the effect.
    pub async fn report(&self, command: Command) -> Result<Vec<CommittedEvent>, EngineError> {
        let (reply, rx) = oneshot::channel();
        self.internal
            .send(Internal::Report { command, reply })
            .await
            .map_err(|_| EngineError::Stopped)?;
        rx.await.map_err(|_| EngineError::Stopped)?
    }

    /// Completes once the engine is stopping (at once if it is already).
    pub async fn stopping(&self) {
        let mut stopping = self.stopping.clone();
        // A dropped sender means the engine is gone: that is stopping too.
        let _ = stopping.wait_for(|stopping| *stopping).await;
    }

    pub fn is_stopping(&self) -> bool {
        *self.stopping.borrow()
    }
}

/// What effects send the engine thread.
pub(crate) enum Internal {
    /// A command an effect reported while running.
    Report {
        command: Command,
        reply: oneshot::Sender<Result<Vec<CommittedEvent>, EngineError>>,
    },
    /// The effect `id` ended with this result.
    Finished {
        id: EffectId,
        command: Option<Command>,
    },
}

/// An effect's task that ended without sending its result (it panicked),
/// and the command that records it interrupted.
pub(crate) struct Lost {
    pub id: EffectId,
    pub interrupted: Command,
}

/// The running effects, owned by the engine thread.
pub(crate) struct Worker {
    executor: Arc<dyn Executor>,
    /// Where effects run: the daemon's runtime, not the engine thread,
    /// which blocks on SQLite.
    runtime: Handle,
    tasks: JoinSet<()>,
    /// Each running effect's id, and what records it interrupted.
    running: HashMap<task::Id, (EffectId, Command)>,
    stopping: watch::Sender<bool>,
    internal: mpsc::Sender<Internal>,
}

impl Worker {
    pub(crate) fn new(
        executor: Arc<dyn Executor>,
        runtime: Handle,
        internal: mpsc::Sender<Internal>,
    ) -> Self {
        Self {
            executor,
            runtime,
            tasks: JoinSet::new(),
            running: HashMap::new(),
            stopping: watch::Sender::new(false),
            internal,
        }
    }

    /// Start the committed effect `id`, unless the engine is stopping: an
    /// effect asked for then stays pending, and the next start reports it
    /// interrupted.
    pub(crate) fn start(&mut self, id: EffectId, effect: &Effect) {
        if self.is_stopping() {
            tracing::info!(%id, ?effect, "engine stopping; the effect stays pending for the next start to report");
            return;
        }
        let ctx = EffectContext {
            internal: self.internal.clone(),
            stopping: self.stopping.subscribe(),
        };
        let interrupted = effect.interrupted();
        let run = {
            // Inside the daemon's runtime, so what `run` spawns or sets up
            // (a child process, a socket) lives there, not on the engine
            // thread's runtime, which has only timers.
            let _runtime = self.runtime.enter();
            let executor = &self.executor;
            panic::catch_unwind(AssertUnwindSafe(|| executor.run(effect, ctx)))
        };
        let run = run.unwrap_or_else(|_| {
            tracing::error!(%id, ?effect, "the executor panicked starting the effect");
            let interrupted = interrupted.clone();
            Box::pin(async move { Some(interrupted) })
        });
        let internal = self.internal.clone();
        let task = self.tasks.spawn_on(
            async move {
                let command = run.await;
                // A closed channel means the engine stopped without it:
                // the effect stays pending and is reported at next start.
                let _ = internal.send(Internal::Finished { id, command }).await;
            },
            &self.runtime,
        );
        self.running.insert(task.id(), (id, interrupted));
    }

    /// Wait for the next effect task to end. `Some` when it ended without
    /// sending its result (it panicked or was cancelled); `None` when it
    /// sent it, so the caller can look at [`Worker::is_idle`] again.
    /// Pending forever while none runs.
    pub(crate) async fn next_lost(&mut self) -> Option<Lost> {
        let Some(joined) = self.tasks.join_next_with_id().await else {
            return std::future::pending().await;
        };
        let task = match &joined {
            Ok((task, ())) => *task,
            Err(error) => error.id(),
        };
        let (id, interrupted) = self.running.remove(&task)?;
        let error = joined.err()?;
        tracing::error!(%id, %error, "effect task ended without a result");
        Some(Lost { id, interrupted })
    }

    fn is_stopping(&self) -> bool {
        *self.stopping.borrow()
    }

    pub(crate) fn is_idle(&self) -> bool {
        self.tasks.is_empty()
    }

    /// Tell every effect, running or yet to start, that the engine is
    /// stopping.
    pub(crate) fn stop(&self) {
        self.stopping.send_replace(true);
    }

    /// Drop the effects still running; returns how many there were.
    pub(crate) fn abort(&mut self) -> usize {
        let left = self.tasks.len();
        self.tasks.abort_all();
        left
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::Duration;

    use oneiric_core::{Decision, Event, ThreadId, Timestamp};
    use oneiric_store::{PendingEffect, Store, StoreError};

    use super::*;
    use crate::tests::FixedClock;
    use crate::{Change, Config, EngineHandle};

    /// An effect the fake executor started: it ends with what the test
    /// sends on `finish`, or with no result if the test drops it.
    struct Started {
        effect: Effect,
        ctx: EffectContext,
        finish: oneshot::Sender<Option<Command>>,
        /// The outbox as `run` found it.
        outbox: Vec<PendingEffect>,
    }

    /// Hands every effect it runs to the test, with the outbox of the
    /// database at `db` as it was when `run` was called.
    struct Fake {
        started: mpsc::UnboundedSender<Started>,
        db: std::path::PathBuf,
    }

    impl Executor for Fake {
        fn run(&self, effect: &Effect, ctx: EffectContext) -> EffectFuture {
            let (finish, finished) = oneshot::channel();
            let _ = self.started.send(Started {
                effect: effect.clone(),
                ctx,
                finish,
                outbox: pending_in(&self.db),
            });
            Box::pin(async move { finished.await.ok().flatten() })
        }
    }

    /// Panics as `run` is called, before any future exists.
    struct PanicsAtStart;

    impl Executor for PanicsAtStart {
        fn run(&self, _effect: &Effect, _ctx: EffectContext) -> EffectFuture {
            panic!("the executor failed to start the effect")
        }
    }

    /// What `run` finds about the runtime it is called in.
    struct Seen {
        /// The runtime current while `run` runs.
        run: tokio::runtime::RuntimeFlavor,
        /// The runtime a task `run` spawned with `tokio::spawn` ran on.
        spawned: tokio::runtime::RuntimeFlavor,
    }

    /// Reports the runtime `run` is called in, and spawns a task there.
    struct Spawns(mpsc::UnboundedSender<Seen>);

    impl Executor for Spawns {
        fn run(&self, _effect: &Effect, _ctx: EffectContext) -> EffectFuture {
            let run = Handle::current().runtime_flavor();
            let seen = self.0.clone();
            tokio::spawn(async move {
                let spawned = Handle::current().runtime_flavor();
                let _ = seen.send(Seen { run, spawned });
            });
            Box::pin(async { None })
        }
    }

    struct Panics;

    impl Executor for Panics {
        fn run(&self, _effect: &Effect, _ctx: EffectContext) -> EffectFuture {
            Box::pin(async { panic!("the effect failed") })
        }
    }

    fn db(dir: &Path) -> std::path::PathBuf {
        dir.join("state.sqlite")
    }

    /// An engine on the database in `dir` whose effects `executor` runs,
    /// waiting at most 200 ms for them when it stops.
    fn engine_with(dir: &Path, executor: impl Executor) -> EngineHandle {
        engine_grace(dir, executor, Duration::from_millis(200))
    }

    /// An engine on the database in `dir` whose effects `executor` runs,
    /// waiting at most `grace` for them when it stops.
    fn engine_grace(dir: &Path, executor: impl Executor, grace: Duration) -> EngineHandle {
        let config = Config {
            grace,
            ..Config::default()
        };
        let store = Store::open(&db(dir)).unwrap();
        crate::spawn_with(store, FixedClock, Arc::new(executor), config).unwrap()
    }

    /// The fake executor on `dir`, and the effects it starts.
    fn fake(dir: &Path) -> (Fake, mpsc::UnboundedReceiver<Started>) {
        let (started, rx) = mpsc::unbounded_channel();
        let fake = Fake {
            started,
            db: db(dir),
        };
        (fake, rx)
    }

    /// An engine on `dir` with the fake executor, and the effects it starts.
    fn engine(dir: &Path) -> (EngineHandle, mpsc::UnboundedReceiver<Started>) {
        let (fake, rx) = fake(dir);
        (engine_with(dir, fake), rx)
    }

    /// The effects in `dir`'s outbox, read beside the engine.
    fn pending(dir: &Path) -> Vec<PendingEffect> {
        pending_in(&db(dir))
    }

    /// The effects in the outbox of the database at `db`.
    fn pending_in(db: &Path) -> Vec<PendingEffect> {
        let rows = Store::open(db).unwrap().pending_effects().unwrap();
        rows.into_iter().map(Result::unwrap).collect()
    }

    /// Thread 1's title in `dir`'s log, read beside the engine.
    fn title(dir: &Path) -> String {
        let state = Store::open(&db(dir)).unwrap().load_state().unwrap();
        state.threads[&ThreadId::new(1)].title.clone()
    }

    fn probe() -> Command {
        Command::Probe {
            thread_id: ThreadId::new(1),
        }
    }

    fn rename(title: &str) -> Command {
        Command::RenameThread {
            thread_id: ThreadId::new(1),
            title: title.into(),
        }
    }

    fn create(title: &str) -> Command {
        Command::CreateThread {
            title: title.into(),
            project_id: None,
        }
    }

    /// Thread 1, and an effect on it, started.
    async fn probing(
        engine: &EngineHandle,
        started: &mut mpsc::UnboundedReceiver<Started>,
    ) -> Started {
        engine
            .execute(Command::CreateThread {
                title: "t".into(),
                project_id: None,
            })
            .await
            .unwrap();
        assert_eq!(engine.execute(probe()).await.unwrap(), vec![]);
        started.recv().await.unwrap()
    }

    #[tokio::test]
    async fn an_effect_starts_after_its_commit_and_its_result_finishes_it() {
        let dir = tempfile::tempdir().unwrap();
        let (engine, mut started) = engine(dir.path());
        let (_, mut stream) = engine.open_stream(None, None).await.unwrap();
        let run = probing(&engine, &mut started).await;
        assert_eq!(
            run.effect,
            Effect::Probe {
                thread_id: ThreadId::new(1)
            }
        );
        assert_eq!(run.outbox.len(), 1, "started before its commit");
        run.finish.send(Some(rename("probed"))).unwrap();
        let mut renamed = None;
        while renamed.is_none() {
            if let Change::ThreadUpserted { thread, .. } = stream.next().await.unwrap().unwrap()
                && thread.title == "probed"
            {
                renamed = Some(thread);
            }
        }
        assert_eq!(pending(dir.path()), vec![], "finished with its result");
    }

    #[tokio::test]
    async fn what_an_effect_reports_is_committed_while_it_runs() {
        let dir = tempfile::tempdir().unwrap();
        let (engine, mut started) = engine(dir.path());
        let run = probing(&engine, &mut started).await;
        let reported = run.ctx.report(rename("working")).await.unwrap();
        assert_eq!(
            reported.iter().map(|c| &c.event).collect::<Vec<_>>(),
            [&Event::ThreadRenamed {
                thread_id: ThreadId::new(1),
                title: "working".into(),
            }]
        );
        assert_eq!(title(dir.path()), "working");
        assert_eq!(pending(dir.path()).len(), 1, "a report does not finish it");
        drop(run.finish);
        engine.shutdown().await;
        assert_eq!(pending(dir.path()), vec![]);
    }

    #[tokio::test]
    async fn a_rejected_result_still_finishes_its_effect() {
        let dir = tempfile::tempdir().unwrap();
        let (engine, mut started) = engine(dir.path());
        let run = probing(&engine, &mut started).await;
        engine
            .execute(Command::DeleteThread {
                thread_id: ThreadId::new(1),
            })
            .await
            .unwrap();
        run.finish.send(Some(rename("too late"))).unwrap();
        engine.shutdown().await;
        assert_eq!(pending(dir.path()), vec![]);
    }

    #[tokio::test]
    async fn an_effect_the_last_run_left_is_reported_interrupted_not_run_again() {
        let dir = tempfile::tempdir().unwrap();
        {
            let mut store = Store::open(&db(dir.path())).unwrap();
            let created = Event::ThreadCreated {
                thread_id: ThreadId::new(1),
                project_id: None,
                title: "t".into(),
                created_at: Timestamp::from_millis(1),
            };
            let asked = Decision {
                events: vec![created],
                effects: vec![Effect::Probe {
                    thread_id: ThreadId::new(1),
                }],
            };
            store
                .commit(Timestamp::from_millis(1), &asked, None)
                .unwrap();
        }
        let (engine, mut started) = engine(dir.path());
        engine.shutdown().await;
        assert!(started.try_recv().is_err(), "it was run again");
        assert_eq!(title(dir.path()), "probe interrupted");
        assert_eq!(pending(dir.path()), vec![]);
    }

    #[tokio::test]
    async fn an_undecodable_effect_stays_pending_and_the_others_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        let bad = oneiric_store::testing::append_undecodable_effect(&db(dir.path())).unwrap();
        {
            let mut store = Store::open(&db(dir.path())).unwrap();
            let asked = Decision {
                events: vec![Event::ThreadCreated {
                    thread_id: ThreadId::new(1),
                    project_id: None,
                    title: "t".into(),
                    created_at: Timestamp::from_millis(1),
                }],
                effects: vec![Effect::Probe {
                    thread_id: ThreadId::new(1),
                }],
            };
            store
                .commit(Timestamp::from_millis(1), &asked, None)
                .unwrap();
        }
        let (engine, mut started) = engine(dir.path());
        engine.shutdown().await;
        assert!(started.try_recv().is_err(), "it was run again");
        assert_eq!(title(dir.path()), "probe interrupted");
        let left = Store::open(&db(dir.path()))
            .unwrap()
            .pending_effects()
            .unwrap();
        let [Err(StoreError::EffectPayload { id, .. })] = &left[..] else {
            panic!("expected only the undecodable effect, got {left:?}");
        };
        assert_eq!(*id, bad);
    }

    #[tokio::test]
    async fn stopping_tells_running_effects_and_commits_what_they_return() {
        let dir = tempfile::tempdir().unwrap();
        let (engine, mut started) = engine(dir.path());
        let run = probing(&engine, &mut started).await;
        assert!(!run.ctx.is_stopping());
        tokio::spawn(async move {
            run.ctx.stopping().await;
            let _ = run.finish.send(Some(rename("stopped with the daemon")));
        });
        engine.shutdown().await;
        assert_eq!(title(dir.path()), "stopped with the daemon");
        assert_eq!(pending(dir.path()), vec![]);
        assert!(matches!(
            engine.latest_seq().await,
            Err(EngineError::Stopped)
        ));
    }

    #[tokio::test]
    async fn an_effect_still_running_after_the_grace_period_is_reported_at_the_next_start() {
        let dir = tempfile::tempdir().unwrap();
        let (engine, mut started) = engine(dir.path());
        let run = probing(&engine, &mut started).await;
        engine.shutdown().await;
        assert_eq!(pending(dir.path()).len(), 1);
        assert_eq!(title(dir.path()), "t");
        drop(run);

        let (engine, mut started) = self::engine(dir.path());
        engine.shutdown().await;
        assert!(started.try_recv().is_err());
        assert_eq!(title(dir.path()), "probe interrupted");
        assert_eq!(pending(dir.path()), vec![]);
    }

    #[tokio::test]
    async fn an_effect_that_panics_is_reported_interrupted() {
        let dir = tempfile::tempdir().unwrap();
        let engine = engine_with(dir.path(), Panics);
        engine
            .execute(Command::CreateThread {
                title: "t".into(),
                project_id: None,
            })
            .await
            .unwrap();
        engine.execute(probe()).await.unwrap();
        engine.shutdown().await;
        assert_eq!(title(dir.path()), "probe interrupted");
        assert_eq!(pending(dir.path()), vec![]);
    }

    #[tokio::test]
    async fn without_an_executor_an_effect_is_reported_interrupted() {
        let dir = tempfile::tempdir().unwrap();
        let engine = engine_with(dir.path(), NoExecutor);
        engine
            .execute(Command::CreateThread {
                title: "t".into(),
                project_id: None,
            })
            .await
            .unwrap();
        engine.execute(probe()).await.unwrap();
        engine.shutdown().await;
        assert_eq!(title(dir.path()), "probe interrupted");
    }

    #[tokio::test]
    async fn dropping_every_handle_tells_running_effects_to_stop() {
        let dir = tempfile::tempdir().unwrap();
        let (engine, mut started) = engine(dir.path());
        let run = probing(&engine, &mut started).await;
        drop(engine);
        tokio::time::timeout(Duration::from_secs(5), run.ctx.stopping())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_stopping_engine_waits_only_until_its_effects_have_finished() {
        for _ in 0..20 {
            let dir = tempfile::tempdir().unwrap();
            let (fake, mut started) = fake(dir.path());
            let engine = engine_grace(dir.path(), fake, Duration::from_secs(10));
            let run = probing(&engine, &mut started).await;
            tokio::spawn(async move {
                run.ctx.stopping().await;
                let _ = run.finish.send(Some(rename("stopped")));
            });
            let began = std::time::Instant::now();
            engine.shutdown().await;
            let took = began.elapsed();
            assert_eq!(title(dir.path()), "stopped");
            assert!(took < Duration::from_secs(2), "shutdown took {took:?}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn run_is_called_inside_the_daemon_runtime() {
        let dir = tempfile::tempdir().unwrap();
        let (seen, mut rx) = mpsc::unbounded_channel();
        let engine = engine_with(dir.path(), Spawns(seen));
        engine.execute(create("t")).await.unwrap();
        engine.execute(probe()).await.unwrap();
        let seen = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap();
        // The engine thread's own runtime is a current-thread one.
        assert_eq!(seen.run, tokio::runtime::RuntimeFlavor::MultiThread);
        assert_eq!(seen.spawned, tokio::runtime::RuntimeFlavor::MultiThread);
    }

    #[tokio::test]
    async fn an_executor_that_panics_in_run_leaves_the_engine_working() {
        let dir = tempfile::tempdir().unwrap();
        let engine = engine_with(dir.path(), PanicsAtStart);
        engine.execute(create("t")).await.unwrap();
        engine.execute(probe()).await.unwrap();
        engine.execute(create("after")).await.unwrap();
        engine.shutdown().await;
        assert_eq!(title(dir.path()), "probe interrupted");
        assert_eq!(pending(dir.path()), vec![]);
    }

    #[tokio::test]
    async fn an_effect_asked_for_while_stopping_is_committed_not_started() {
        let dir = tempfile::tempdir().unwrap();
        let (engine, mut started) = engine(dir.path());
        let run = probing(&engine, &mut started).await;
        tokio::spawn(async move {
            run.ctx.stopping().await;
            run.ctx.report(probe()).await.unwrap();
            let _ = run.finish.send(None);
        });
        engine.shutdown().await;
        assert!(started.try_recv().is_err(), "started while stopping");
        assert_eq!(
            pending(dir.path())
                .into_iter()
                .map(|p| p.effect)
                .collect::<Vec<_>>(),
            vec![Effect::Probe {
                thread_id: ThreadId::new(1)
            }]
        );
    }

    #[tokio::test]
    async fn a_result_that_cannot_be_committed_leaves_its_effect_pending() {
        let dir = tempfile::tempdir().unwrap();
        let (engine, mut started) = engine(dir.path());
        let run = probing(&engine, &mut started).await;
        oneiric_store::testing::refuse_appends(&db(dir.path())).unwrap();
        run.finish.send(Some(rename("lost"))).unwrap();
        engine.shutdown().await;
        assert_eq!(pending(dir.path()).len(), 1);
        assert_eq!(title(dir.path()), "t");
    }

    #[tokio::test]
    async fn a_rejected_report_changes_nothing_and_the_effect_runs_on() {
        let dir = tempfile::tempdir().unwrap();
        let (engine, mut started) = engine(dir.path());
        let run = probing(&engine, &mut started).await;
        assert!(matches!(
            run.ctx.report(rename(" ")).await,
            Err(EngineError::Rejected(_))
        ));
        assert_eq!(pending(dir.path()).len(), 1);
        run.finish.send(Some(rename("done"))).unwrap();
        engine.shutdown().await;
        assert_eq!(title(dir.path()), "done");
        assert_eq!(pending(dir.path()), vec![]);
    }

    #[tokio::test]
    async fn effects_start_in_commit_order() {
        let dir = tempfile::tempdir().unwrap();
        let (engine, mut started) = engine(dir.path());
        for _ in 1..=3 {
            engine.execute(create("t")).await.unwrap();
        }
        // Sent together, not one after the other's reply: the engine takes
        // them in arrival order, and must start their effects in that order.
        let probe = |id| {
            engine.execute(Command::Probe {
                thread_id: ThreadId::new(id),
            })
        };
        let (a, b, c) = tokio::join!(probe(1), probe(2), probe(3));
        for result in [a, b, c] {
            result.unwrap();
        }
        let mut order = Vec::new();
        for _ in 1..=3 {
            order.push(started.recv().await.unwrap().effect);
        }
        assert_eq!(
            order,
            (1..=3)
                .map(|id| Effect::Probe {
                    thread_id: ThreadId::new(id)
                })
                .collect::<Vec<_>>()
        );
    }

    #[tokio::test]
    async fn a_result_can_ask_for_a_further_effect() {
        let dir = tempfile::tempdir().unwrap();
        let (engine, mut started) = engine(dir.path());
        let first = probing(&engine, &mut started).await;
        let first_id = first.outbox[0].id;
        first.finish.send(Some(probe())).unwrap();
        let second = started.recv().await.unwrap();
        assert_eq!(
            second.effect,
            Effect::Probe {
                thread_id: ThreadId::new(1)
            }
        );
        let outbox: Vec<EffectId> = second.outbox.iter().map(|p| p.id).collect();
        assert_eq!(outbox.len(), 1);
        assert!(outbox[0] > first_id, "the first is finished");
    }
}
