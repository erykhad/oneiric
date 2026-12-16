//! What a client sees of the log: a resume stream.
//!
//! [`EngineHandle::open_stream`] decides where a client starts (its resume
//! point, if it names this log and does not run past its end; otherwise the
//! whole log, with a reset), and the [`ResumeStream`] it returns yields
//! every committed event after that point exactly once, in order: first the
//! backlog from the store, in batches, then live events. It subscribes to
//! live events before reading the backlog, so nothing falls in between, and
//! skips what it already yielded. A stream that falls too far behind the
//! live events catches up from the store again.

use std::collections::VecDeque;

use tokio::sync::broadcast;

use crate::{CommittedEvent, EngineError, EngineHandle};

/// Upper bound on events read from the store at once.
const CATCH_UP_BATCH: usize = 500;

/// What a client is told when its stream opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opened {
    /// Identity of the log; sequence numbers only mean something with it.
    pub log_id: String,
    /// The last event committed when the stream opened.
    pub latest_seq: u64,
    /// The client's resume point did not belong to this log: it must
    /// discard what it had; the stream starts from the beginning.
    pub reset: bool,
}

/// Where to start streaming for a client, and whether it must reset.
///
/// Returns `(last_sent, reset)`: events after `last_sent` are streamed.
/// `None` asks for live events only, `Some(0)` for the whole log. A resume
/// point is trusted only if it names this log and does not run past its
/// end; anything else (wiped state, lost commits, another daemon) resets
/// the client and streams from the start.
fn start_point(
    resume_after: Option<u64>,
    client_log_id: Option<&str>,
    log_id: &str,
    latest_seq: u64,
) -> (u64, bool) {
    match resume_after {
        None => (latest_seq, false),
        Some(0) => (0, false),
        Some(seq) if client_log_id == Some(log_id) && seq <= latest_seq => (seq, false),
        Some(_) => (0, true),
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
        // Subscribe before reading anything, so no event falls in between.
        let live = self.subscribe();
        let latest_seq = self.latest_seq().await?;
        let log_id = self.log_id().to_owned();
        let (last_sent, reset) = start_point(resume_after, client_log_id, &log_id, latest_seq);
        let stream = ResumeStream {
            engine: self.clone(),
            live,
            last_sent,
            backlog: VecDeque::new(),
            catching_up: true,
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

/// Every committed event after a client's start point, once each, in order.
pub struct ResumeStream {
    engine: EngineHandle,
    live: broadcast::Receiver<CommittedEvent>,
    /// The last sequence number yielded (or the start point).
    last_sent: u64,
    /// Read from the store, not yet yielded.
    backlog: VecDeque<CommittedEvent>,
    /// The store may hold events after `last_sent` not yet read.
    catching_up: bool,
}

impl ResumeStream {
    /// The next event, or `None` once the engine has stopped.
    ///
    /// Cancel-safe: dropping the future before it completes loses nothing,
    /// so it can be raced against a socket in `select!`.
    pub async fn next(&mut self) -> Result<Option<CommittedEvent>, EngineError> {
        loop {
            if let Some(event) = self.backlog.pop_front() {
                if event.seq > self.last_sent {
                    self.last_sent = event.seq;
                    return Ok(Some(event));
                }
                continue;
            }
            if self.catching_up {
                let batch = self
                    .engine
                    .read_after(self.last_sent, CATCH_UP_BATCH)
                    .await?;
                self.catching_up = batch.len() == CATCH_UP_BATCH;
                self.backlog.extend(batch);
                continue;
            }
            match self.live.recv().await {
                Ok(event) if event.seq > self.last_sent => {
                    self.last_sent = event.seq;
                    return Ok(Some(event));
                }
                Ok(_) => {}
                // Fell behind the live events: read what was missed from
                // the store, then carry on live.
                Err(broadcast::error::RecvError::Lagged(_)) => self.catching_up = true,
                Err(broadcast::error::RecvError::Closed) => return Ok(None),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use oneiric_core::{Command, ThreadId};
    use oneiric_store::Store;

    use super::*;
    use crate::tests::FixedClock;

    fn engine_with_capacity(capacity: usize) -> EngineHandle {
        crate::spawn_with_capacity(Store::open_in_memory().unwrap(), FixedClock, capacity).unwrap()
    }

    async fn create(engine: &EngineHandle, n: u64) {
        for i in 0..n {
            engine
                .execute(Command::CreateThread {
                    title: format!("t{i}"),
                })
                .await
                .unwrap();
        }
    }

    async fn seqs(stream: &mut ResumeStream, n: usize) -> Vec<u64> {
        let mut seqs = Vec::new();
        for _ in 0..n {
            seqs.push(stream.next().await.unwrap().unwrap().seq);
        }
        seqs
    }

    #[test]
    fn resume_points_are_trusted_only_within_the_same_log() {
        assert_eq!(start_point(None, None, "log", 7), (7, false));
        assert_eq!(start_point(Some(0), None, "log", 7), (0, false));
        assert_eq!(start_point(Some(3), Some("log"), "log", 7), (3, false));
        assert_eq!(start_point(Some(7), Some("log"), "log", 7), (7, false));
        // Past the end of the log: state was wiped or commits were lost.
        assert_eq!(start_point(Some(8), Some("log"), "log", 7), (0, true));
        // Another log, or no log id at all.
        assert_eq!(start_point(Some(3), Some("other"), "log", 7), (0, true));
        assert_eq!(start_point(Some(3), None, "log", 7), (0, true));
    }

    #[tokio::test]
    async fn a_resume_inside_the_log_streams_what_was_missed_then_live() {
        let engine = engine_with_capacity(16);
        create(&engine, 3).await;
        let log_id = engine.log_id().to_owned();
        let (opened, mut stream) = engine.open_stream(Some(1), Some(&log_id)).await.unwrap();
        assert_eq!((opened.latest_seq, opened.reset), (3, false));
        create(&engine, 1).await;
        assert_eq!(seqs(&mut stream, 3).await, [2, 3, 4]);
    }

    #[tokio::test]
    async fn a_resume_past_the_end_or_from_another_log_resets() {
        let engine = engine_with_capacity(16);
        create(&engine, 2).await;
        let log_id = engine.log_id().to_owned();
        for (seq, log) in [(5, log_id.as_str()), (1, "other")] {
            let (opened, mut stream) = engine.open_stream(Some(seq), Some(log)).await.unwrap();
            assert!(opened.reset, "{seq} in {log}");
            assert_eq!(seqs(&mut stream, 2).await, [1, 2]);
        }
    }

    #[tokio::test]
    async fn a_live_only_stream_skips_the_backlog() {
        let engine = engine_with_capacity(16);
        create(&engine, 2).await;
        let (opened, mut stream) = engine.open_stream(None, None).await.unwrap();
        assert!(!opened.reset);
        create(&engine, 1).await;
        assert_eq!(seqs(&mut stream, 1).await, [3]);
    }

    /// A stream that falls further behind than the live channel holds
    /// reads what it missed from the store: nothing lost, nothing twice.
    #[tokio::test]
    async fn a_stream_that_lags_catches_up_from_the_store() {
        let engine = engine_with_capacity(2);
        let (_, mut stream) = engine.open_stream(Some(0), None).await.unwrap();
        create(&engine, 10).await;
        assert_eq!(seqs(&mut stream, 10).await, (1..=10).collect::<Vec<_>>());
        create(&engine, 1).await;
        let next = stream.next().await.unwrap().unwrap();
        assert_eq!(next.seq, 11);
        assert!(matches!(
            next.event,
            oneiric_core::Event::ThreadCreated { thread_id, .. } if thread_id == ThreadId::new(11)
        ));
    }

    #[tokio::test]
    async fn a_long_backlog_streams_in_batches() {
        let engine = engine_with_capacity(16);
        let total = CATCH_UP_BATCH as u64 + 3;
        create(&engine, total).await;
        let (_, mut stream) = engine.open_stream(Some(0), None).await.unwrap();
        let got = seqs(&mut stream, usize::try_from(total).unwrap()).await;
        assert_eq!(got, (1..=total).collect::<Vec<_>>());
    }
}
