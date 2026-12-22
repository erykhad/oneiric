//! What a client sees of the projection: a resume stream.
//!
//! [`EngineHandle::open_stream`] decides where a client starts (its resume
//! point, if it names this log and does not run past its end; otherwise
//! the beginning, with a reset), and the [`ResumeStream`] it returns yields
//! what the client needs from there, each change once:
//!
//! - from the beginning, a snapshot: every project in creation order and
//!   every thread, most recently changed first ([`Change::Snapshot`]);
//! - from a resume point, each project and thread changed since, once, as
//!   it is now, in the order of the event that last changed it
//!   ([`Change::ProjectUpserted`], [`Change::ThreadUpserted`], or, for one
//!   deleted since, [`Change::ProjectRemoved`], [`Change::ThreadRemoved`]),
//!   or the snapshot when that would be as large;
//! - then each project and thread as it changes, live.
//!
//! It subscribes to live changes before catching up, so nothing falls in
//! between, and skips live changes the catch-up already covered. A stream
//! that falls too far behind the live changes catches up again. A client
//! that tracks the highest `seq` it received can always resume from it:
//! everything up to that point reached it.

use std::collections::VecDeque;

use oneiric_core::{Project, ProjectId, Thread, ThreadId};
use tokio::sync::broadcast;

use crate::actor::CaughtUp;
use crate::{EngineError, EngineHandle};

/// What a client is told when its stream opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opened {
    /// Identity of the log; sequence numbers only mean something with it.
    pub log_id: String,
    /// The last event committed when the stream opened.
    pub latest_seq: u64,
    /// The client's resume point did not belong to this log: it must
    /// discard what it had; a snapshot follows.
    pub reset: bool,
}

/// One thing a client must show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// Every project, in creation order, and every thread, most recently
    /// changed first, as of the event at `seq`: it replaces what the client
    /// shows.
    Snapshot {
        seq: u64,
        projects: Vec<Project>,
        threads: Vec<Thread>,
    },
    /// One project as it is after the event at `seq`, its latest change.
    /// Projects keep their creation order.
    ProjectUpserted { seq: u64, project: Project },
    /// One thread as it is after the event at `seq`, its latest change: it
    /// moves to the top of the threads.
    /// Boxed: a thread is much the largest row.
    ThreadUpserted { seq: u64, thread: Box<Thread> },
    /// The project was deleted by the event at `seq`; its threads were
    /// removed before it.
    ProjectRemoved { seq: u64, project_id: ProjectId },
    /// The thread was deleted by the event at `seq`.
    ThreadRemoved { seq: u64, thread_id: ThreadId },
}

impl Change {
    /// The event this change is as of.
    pub fn seq(&self) -> u64 {
        match self {
            Self::Snapshot { seq, .. }
            | Self::ProjectUpserted { seq, .. }
            | Self::ThreadUpserted { seq, .. }
            | Self::ProjectRemoved { seq, .. }
            | Self::ThreadRemoved { seq, .. } => *seq,
        }
    }
}

/// Where to start for a client, and whether it must reset.
///
/// Returns `(after, reset)`: `None` streams live changes only; `Some(0)`
/// a snapshot first; `Some(n)` what changed after `n`. A resume point
/// is trusted only if it names this log and does not run past its end;
/// anything else (wiped state, lost commits, another daemon) resets the
/// client and starts from the beginning.
fn start_point(
    resume_after: Option<u64>,
    client_log_id: Option<&str>,
    log_id: &str,
    latest_seq: u64,
) -> (Option<u64>, bool) {
    match resume_after {
        None => (None, false),
        Some(0) => (Some(0), false),
        Some(seq) if client_log_id == Some(log_id) && seq <= latest_seq => (Some(seq), false),
        Some(_) => (Some(0), true),
    }
}

impl EngineHandle {
    /// Open a stream for a client that last saw `resume_after` in the log
    /// `client_log_id` (see [`start_point`] for what is trusted).
    pub async fn open_stream(
        &self,
        resume_after: Option<u64>,
        client_log_id: Option<&str>,
    ) -> Result<(Opened, ResumeStream), EngineError> {
        // Subscribe before catching up, so no change falls in between.
        let live = self.subscribe();
        let latest_seq = self.latest_seq().await?;
        let log_id = self.log_id().to_owned();
        let (catch_up_after, reset) = start_point(resume_after, client_log_id, &log_id, latest_seq);
        let stream = ResumeStream {
            engine: self.clone(),
            live,
            last_sent: latest_seq,
            pending: VecDeque::new(),
            catch_up_after,
        };
        Ok((
            Opened {
                log_id,
                latest_seq,
                reset,
            },
            stream,
        ))
    }
}

/// What a client needs, from its start point on, each change once.
pub struct ResumeStream {
    engine: EngineHandle,
    live: broadcast::Receiver<Change>,
    /// The last event covered: live changes up to it are skipped.
    last_sent: u64,
    /// Caught up, not yet yielded.
    pending: VecDeque<Change>,
    /// Catch up from here before yielding live changes.
    catch_up_after: Option<u64>,
}

impl ResumeStream {
    /// The next change, or `None` once the engine has stopped.
    ///
    /// Cancel-safe: dropping the future before it completes loses nothing,
    /// so it can be raced against a socket in `select!`.
    pub async fn next(&mut self) -> Result<Option<Change>, EngineError> {
        loop {
            if let Some(change) = self.pending.pop_front() {
                return Ok(Some(change));
            }
            if let Some(after) = self.catch_up_after {
                let CaughtUp { latest, changes } = self.engine.catch_up(after).await?;
                self.catch_up_after = None;
                self.last_sent = latest;
                self.pending.extend(changes);
                continue;
            }
            match self.live.recv().await {
                Ok(change) if change.seq() > self.last_sent => {
                    self.last_sent = change.seq();
                    return Ok(Some(change));
                }
                Ok(_) => {}
                // Fell behind the live changes: catch up on what was
                // missed, then carry on live.
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    self.catch_up_after = Some(self.last_sent);
                }
                Err(broadcast::error::RecvError::Closed) => return Ok(None),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use oneiric_core::{Command, ProjectId, ThreadId};
    use oneiric_store::Store;

    use super::*;
    use crate::tests::FixedClock;

    fn engine_with_capacity(capacity: usize) -> EngineHandle {
        let config = crate::Config {
            live_capacity: capacity,
            ..crate::Config::default()
        };
        let executor = std::sync::Arc::new(crate::NoExecutor);
        crate::spawn_with(
            Store::open_in_memory().unwrap(),
            FixedClock,
            executor,
            config,
        )
        .unwrap()
    }

    async fn create(engine: &EngineHandle, n: u64) {
        for i in 0..n {
            engine
                .execute(Command::CreateThread {
                    setup: Default::default(),
                    issue: None,
                    model: None,
                    title: format!("t{i}"),
                    project_id: None,
                })
                .await
                .unwrap();
        }
    }

    async fn rename(engine: &EngineHandle, id: u64, title: &str) {
        engine
            .execute(Command::RenameThread {
                thread_id: ThreadId::new(id),
                title: title.into(),
            })
            .await
            .unwrap();
    }

    async fn create_project(engine: &EngineHandle, root: &str) {
        let root = if cfg!(windows) {
            format!("C:\\{root}")
        } else {
            format!("/{root}")
        };
        engine
            .execute(Command::CreateProject { root, name: None })
            .await
            .unwrap();
    }

    async fn rename_project(engine: &EngineHandle, id: u64, name: &str) {
        engine
            .execute(Command::RenameProject {
                project_id: ProjectId::new(id),
                name: name.into(),
            })
            .await
            .unwrap();
    }

    async fn create_in(engine: &EngineHandle, project: u64, title: &str) {
        engine
            .execute(Command::CreateThread {
                setup: Default::default(),
                issue: None,
                model: None,
                title: title.into(),
                project_id: Some(ProjectId::new(project)),
            })
            .await
            .unwrap();
    }

    /// Whether the next change is a snapshot as of `seq`.
    async fn snapshot_at(stream: &mut ResumeStream, seq: u64) -> bool {
        matches!(
            stream.next().await.unwrap().unwrap(),
            Change::Snapshot { seq: at, .. } if at == seq
        )
    }

    /// `(seq, thread id, title)` of each thread change, `(seq, project id,
    /// name)` of each project change, or a snapshot's threads (which these
    /// tests check when they have no projects).
    #[derive(Debug, PartialEq, Eq)]
    enum Seen {
        Snapshot(u64, Vec<(u64, String)>),
        Upserted(u64, u64, String),
        Project(u64, u64, String),
        ThreadRemoved(u64, u64),
        ProjectRemoved(u64, u64),
    }

    async fn seen(stream: &mut ResumeStream, n: usize) -> Vec<Seen> {
        let mut seen = Vec::new();
        for _ in 0..n {
            seen.push(match stream.next().await.unwrap().unwrap() {
                Change::Snapshot { seq, threads, .. } => Seen::Snapshot(
                    seq,
                    threads.into_iter().map(|t| (t.id.get(), t.title)).collect(),
                ),
                Change::ThreadUpserted { seq, thread } => {
                    Seen::Upserted(seq, thread.id.get(), thread.title)
                }
                Change::ProjectUpserted { seq, project } => {
                    Seen::Project(seq, project.id.get(), project.name)
                }
                Change::ThreadRemoved { seq, thread_id } => {
                    Seen::ThreadRemoved(seq, thread_id.get())
                }
                Change::ProjectRemoved { seq, project_id } => {
                    Seen::ProjectRemoved(seq, project_id.get())
                }
            });
        }
        seen
    }

    fn up(seq: u64, id: u64, title: &str) -> Seen {
        Seen::Upserted(seq, id, title.into())
    }

    #[test]
    fn resume_points_are_trusted_only_within_the_same_log() {
        assert_eq!(start_point(None, None, "log", 7), (None, false));
        assert_eq!(start_point(Some(0), None, "log", 7), (Some(0), false));
        assert_eq!(
            start_point(Some(3), Some("log"), "log", 7),
            (Some(3), false)
        );
        assert_eq!(
            start_point(Some(7), Some("log"), "log", 7),
            (Some(7), false)
        );
        // Past the end of the log: state was wiped or commits were lost.
        assert_eq!(start_point(Some(8), Some("log"), "log", 7), (Some(0), true));
        // Another log, or no log id at all.
        assert_eq!(
            start_point(Some(3), Some("other"), "log", 7),
            (Some(0), true)
        );
        assert_eq!(start_point(Some(3), None, "log", 7), (Some(0), true));
    }

    #[tokio::test]
    async fn a_fresh_client_gets_the_whole_list_then_live_changes() {
        let engine = engine_with_capacity(16);
        create(&engine, 2).await;
        let (opened, mut stream) = engine.open_stream(Some(0), None).await.unwrap();
        assert_eq!((opened.latest_seq, opened.reset), (2, false));
        assert_eq!(
            seen(&mut stream, 1).await,
            [Seen::Snapshot(2, vec![(2, "t1".into()), (1, "t0".into())])]
        );
        rename(&engine, 1, "renamed").await;
        assert_eq!(seen(&mut stream, 1).await, [up(3, 1, "renamed")]);
    }

    /// Each thread changed since the resume point comes once, as it is now,
    /// in the order of its last change.
    #[tokio::test]
    async fn a_resume_gets_each_changed_thread_once_in_order_of_its_last_change() {
        let engine = engine_with_capacity(16);
        create(&engine, 4).await; // seq 1-4: threads 1-4
        rename(&engine, 2, "a").await; // 5
        rename(&engine, 3, "b").await; // 6
        rename(&engine, 2, "c").await; // 7
        let log_id = engine.log_id().to_owned();
        let (opened, mut stream) = engine.open_stream(Some(4), Some(&log_id)).await.unwrap();
        assert!(!opened.reset);
        assert_eq!(seen(&mut stream, 2).await, [up(6, 3, "b"), up(7, 2, "c")]);
        create(&engine, 1).await;
        assert_eq!(seen(&mut stream, 1).await, [up(8, 5, "t0")]);
    }

    /// The review's case: threads created and changed while a client was
    /// away arrive oldest change first, and a client that moves each one
    /// to the top ends with the list a fresh client gets.
    #[tokio::test]
    async fn a_resumed_client_ends_with_the_fresh_clients_order() {
        let engine = engine_with_capacity(16);
        create(&engine, 4).await; // seq 1-4: threads 1-4
        create(&engine, 2).await; // seq 5-6: threads 5, 6
        rename(&engine, 5, "renamed").await; // seq 7
        let log_id = engine.log_id().to_owned();
        let (_, mut resumed) = engine.open_stream(Some(4), Some(&log_id)).await.unwrap();
        let caught_up = seen(&mut resumed, 2).await;
        assert_eq!(caught_up, [up(6, 6, "t1"), up(7, 5, "renamed")]);
        // A client that had 4 3 2 1 and moves each upsert to the top.
        let mut order = vec![4, 3, 2, 1];
        for change in &caught_up {
            let Seen::Upserted(_, id, _) = change else {
                unreachable!()
            };
            order.retain(|existing| existing != id);
            order.insert(0, *id);
        }
        let (_, mut fresh) = engine.open_stream(Some(0), None).await.unwrap();
        let Seen::Snapshot(7, list) = &seen(&mut fresh, 1).await[0] else {
            panic!("expected the list at seq 7");
        };
        let fresh_order: Vec<u64> = list.iter().map(|(id, _)| *id).collect();
        assert_eq!(order, fresh_order);
        assert_eq!(fresh_order, [5, 6, 4, 3, 2, 1]);
    }

    /// Resuming costs no more than starting fresh: when as many threads
    /// changed as there are, the whole list comes instead.
    #[tokio::test]
    async fn a_resume_that_touches_every_thread_gets_the_list() {
        let engine = engine_with_capacity(16);
        create(&engine, 2).await;
        rename(&engine, 1, "x").await;
        rename(&engine, 2, "y").await;
        let log_id = engine.log_id().to_owned();
        let (_, mut stream) = engine.open_stream(Some(2), Some(&log_id)).await.unwrap();
        assert_eq!(
            seen(&mut stream, 1).await,
            [Seen::Snapshot(4, vec![(2, "y".into()), (1, "x".into())])]
        );
    }

    #[tokio::test]
    async fn a_resume_past_the_end_or_from_another_log_resets_to_the_list() {
        let engine = engine_with_capacity(16);
        create(&engine, 2).await;
        let log_id = engine.log_id().to_owned();
        for (seq, log) in [(5, log_id.as_str()), (1, "other")] {
            let (opened, mut stream) = engine.open_stream(Some(seq), Some(log)).await.unwrap();
            assert!(opened.reset, "{seq} in {log}");
            assert!(matches!(
                seen(&mut stream, 1).await.as_slice(),
                [Seen::Snapshot(2, threads)] if threads.len() == 2
            ));
        }
    }

    #[tokio::test]
    async fn a_live_only_stream_skips_what_came_before() {
        let engine = engine_with_capacity(16);
        create(&engine, 2).await;
        let (opened, mut stream) = engine.open_stream(None, None).await.unwrap();
        assert!(!opened.reset);
        create(&engine, 1).await;
        assert_eq!(seen(&mut stream, 1).await, [up(3, 3, "t0")]);
    }

    /// A stream that falls further behind than the live channel holds
    /// catches up: nothing lost, nothing twice.
    #[tokio::test]
    async fn a_stream_that_lags_catches_up() {
        let engine = engine_with_capacity(2);
        create(&engine, 3).await;
        let (_, mut stream) = engine.open_stream(Some(0), None).await.unwrap();
        assert!(matches!(
            seen(&mut stream, 1).await.as_slice(),
            [Seen::Snapshot(3, _)]
        ));
        // Ten changes to thread 1 overflow the live channel.
        for i in 0..10 {
            rename(&engine, 1, &format!("r{i}")).await;
        }
        assert_eq!(seen(&mut stream, 1).await, [up(13, 1, "r9")]);
        create(&engine, 1).await;
        assert_eq!(seen(&mut stream, 1).await, [up(14, 4, "t0")]);
    }

    /// A snapshot lists projects in creation order, whatever changed last,
    /// and threads most recently changed first.
    #[tokio::test]
    async fn a_snapshot_has_projects_in_creation_order() {
        let engine = engine_with_capacity(16);
        create_project(&engine, "b").await; // seq 1: project 1
        create_project(&engine, "a").await; // seq 2: project 2
        engine
            .execute(Command::RenameProject {
                project_id: ProjectId::new(1),
                name: "renamed".into(),
            })
            .await
            .unwrap(); // seq 3
        create(&engine, 1).await; // seq 4: thread 1
        let (_, mut stream) = engine.open_stream(Some(0), None).await.unwrap();
        let Change::Snapshot {
            seq,
            projects,
            threads,
        } = stream.next().await.unwrap().unwrap()
        else {
            panic!("expected a snapshot");
        };
        assert_eq!(seq, 4);
        let projects: Vec<_> = projects.iter().map(|p| (p.id.get(), &*p.name)).collect();
        assert_eq!(projects, [(1, "renamed"), (2, "a")]);
        assert_eq!(threads.len(), 1);
    }

    /// Projects and threads changed while a client was away arrive in the
    /// order of their last change, each once.
    #[tokio::test]
    async fn a_resume_gets_changed_projects_and_threads_in_order() {
        let engine = engine_with_capacity(16);
        create_project(&engine, "a").await; // seq 1: project 1
        create(&engine, 2).await; // seq 2-3: threads 1, 2
        let log_id = engine.log_id().to_owned();
        create_project(&engine, "b").await; // seq 4: project 2
        rename(&engine, 1, "x").await; // seq 5
        let (_, mut stream) = engine.open_stream(Some(3), Some(&log_id)).await.unwrap();
        assert_eq!(
            seen(&mut stream, 2).await,
            [Seen::Project(4, 2, "b".into()), up(5, 1, "x")]
        );
        create_project(&engine, "c").await;
        assert_eq!(
            seen(&mut stream, 1).await,
            [Seen::Project(6, 3, "c".into())]
        );
    }

    /// The review's first case: a project created while the client was away
    /// and renamed after a thread was started in it would, in order of last
    /// change, arrive after its thread. A snapshot comes instead.
    #[tokio::test]
    async fn a_resume_never_sends_a_thread_before_its_new_project() {
        let engine = engine_with_capacity(16);
        create(&engine, 2).await; // seq 1-2: threads 1, 2
        let log_id = engine.log_id().to_owned();
        create_project(&engine, "a").await; // seq 3: project 1
        create_in(&engine, 1, "in a").await; // seq 4: thread 3
        rename_project(&engine, 1, "renamed").await; // seq 5
        let (_, mut stream) = engine.open_stream(Some(2), Some(&log_id)).await.unwrap();
        assert!(snapshot_at(&mut stream, 5).await);
    }

    /// The review's second case: two projects new to the client, the older
    /// one renamed last, would arrive newest first, and a client adds a new
    /// project after the ones it shows. A snapshot comes instead.
    #[tokio::test]
    async fn a_resume_never_sends_new_projects_out_of_creation_order() {
        let engine = engine_with_capacity(16);
        create(&engine, 2).await; // seq 1-2
        let log_id = engine.log_id().to_owned();
        create_project(&engine, "a").await; // seq 3: project 1
        create_project(&engine, "b").await; // seq 4: project 2
        rename_project(&engine, 1, "renamed").await; // seq 5
        let (_, mut stream) = engine.open_stream(Some(2), Some(&log_id)).await.unwrap();
        assert!(snapshot_at(&mut stream, 5).await);
    }

    /// Without such a project, catch-up stays a row per change: a new
    /// project comes before the threads in it, and a project the client
    /// already has may change after its threads.
    #[tokio::test]
    async fn a_resume_stays_incremental_when_the_order_is_safe() {
        let engine = engine_with_capacity(16);
        create_project(&engine, "old").await; // seq 1: project 1
        create(&engine, 2).await; // seq 2-3: threads 1, 2
        let log_id = engine.log_id().to_owned();
        create_project(&engine, "new").await; // seq 4: project 2
        create_in(&engine, 2, "in new").await; // seq 5: thread 3
        create_in(&engine, 1, "in old").await; // seq 6: thread 4
        rename_project(&engine, 1, "old, renamed").await; // seq 7
        rename(&engine, 3, "in new, renamed").await; // seq 8
        let (_, mut stream) = engine.open_stream(Some(3), Some(&log_id)).await.unwrap();
        assert_eq!(
            seen(&mut stream, 4).await,
            [
                Seen::Project(4, 2, "new".into()),
                up(6, 4, "in old"),
                Seen::Project(7, 1, "old, renamed".into()),
                up(8, 3, "in new, renamed"),
            ]
        );
    }

    async fn delete_thread(engine: &EngineHandle, id: u64) {
        engine
            .execute(Command::DeleteThread {
                thread_id: ThreadId::new(id),
            })
            .await
            .unwrap();
    }

    /// A deleted thread comes as removed, live and to a client that
    /// resumes from before it was deleted; a snapshot leaves it out.
    #[tokio::test]
    async fn a_deleted_thread_comes_as_removed() {
        let engine = engine_with_capacity(16);
        create(&engine, 3).await; // seq 1-3: threads 1-3
        let log_id = engine.log_id().to_owned();
        let (_, mut live) = engine.open_stream(None, None).await.unwrap();
        delete_thread(&engine, 2).await; // 4
        assert_eq!(seen(&mut live, 1).await, [Seen::ThreadRemoved(4, 2)]);

        let (_, mut resumed) = engine.open_stream(Some(3), Some(&log_id)).await.unwrap();
        assert_eq!(seen(&mut resumed, 1).await, [Seen::ThreadRemoved(4, 2)]);
        let (_, mut fresh) = engine.open_stream(Some(0), None).await.unwrap();
        assert_eq!(
            seen(&mut fresh, 1).await,
            [Seen::Snapshot(4, vec![(3, "t2".into()), (1, "t0".into())])]
        );

        // The next thread gets a new id, not the deleted one's.
        delete_thread(&engine, 3).await; // 5
        create(&engine, 1).await; // 6
        assert_eq!(
            seen(&mut live, 2).await,
            [Seen::ThreadRemoved(5, 3), up(6, 4, "t0")]
        );
    }

    /// A deleted project's threads are removed before it, in one commit.
    #[tokio::test]
    async fn a_deleted_project_comes_as_removed_after_its_threads() {
        let engine = engine_with_capacity(16);
        create_project(&engine, "a").await; // seq 1: project 1
        create_project(&engine, "b").await; // 2: project 2
        create_in(&engine, 1, "t").await; // 3: thread 1
        create(&engine, 2).await; // 4-5: threads 2-3, so the resume is not a snapshot
        let log_id = engine.log_id().to_owned();
        let (_, mut live) = engine.open_stream(None, None).await.unwrap();
        engine
            .execute(Command::DeleteProject {
                project_id: ProjectId::new(1),
                thread_ids: vec![ThreadId::new(1)],
            })
            .await
            .unwrap(); // 6, 7
        let removed = [Seen::ThreadRemoved(6, 1), Seen::ProjectRemoved(7, 1)];
        assert_eq!(seen(&mut live, 2).await, removed);
        let (_, mut resumed) = engine.open_stream(Some(5), Some(&log_id)).await.unwrap();
        assert_eq!(seen(&mut resumed, 2).await, removed);
    }
}
