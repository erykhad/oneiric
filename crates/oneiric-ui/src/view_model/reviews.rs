//! Reviews of the selected thread's changes (ADR 0024), as rows of its
//! subagents pane. A review is a thread of its own whose row names its
//! parent: the daemon says what it reads and how it stands
//! ([`WireParent`](oneiric_protocol::WireParent)), and this words it, as
//! the pane words a task.

use oneiric_protocol::git::WireChangesSource;
use oneiric_protocol::{ThreadId, WireChildRole, WireReviewState, WireThreadStatus};

use super::changes::source_label;
use super::subagents::TaskRowState;
use super::workspace::runs_turn;
use super::{RowStatus, ThreadRow, Tone};

/// The Changes panel's button that starts a review.
pub const REVIEW_LABEL: &str = "Review";

/// The Changes panel's Review button: what it does, or why it waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewButton {
    pub enabled: bool,
    pub tooltip: &'static str,
}

/// What a review's row shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewRow {
    /// The review's own thread, which a click opens.
    pub thread_id: ThreadId,
    pub title: String,
    pub state: TaskRowState,
    /// A turn of it runs (waiting for the user or a limit counts).
    pub running: bool,
    /// How it stands, and what it reads.
    pub meta: Vec<(String, Option<Tone>)>,
    pub created_at_ms: u64,
}

/// What the review `thread` is reads, and how it stands; `None` for a
/// thread that is no review.
pub(super) fn of(thread: &ThreadRow) -> Option<(ThreadId, &WireChangesSource, &WireReviewState)> {
    let parent = thread.parent.as_ref()?;
    let WireChildRole::Review { source, review } = &parent.role;
    Some((parent.thread_id, source, review))
}

impl ReviewRow {
    /// The row for the review `thread` is, as of `now_ms`.
    pub(super) fn new(thread: &ThreadRow, now_ms: u64) -> Option<Self> {
        let (_, source, review) = of(thread)?;
        // What it does now says more than how it ended before: a review
        // that has reported can be written to, and then ask for something.
        let status = |status| {
            RowStatus::of(status, now_ms).map(|status| {
                let status = status.asking(&thread.approvals);
                (status.label, Some(status.tone))
            })
        };
        let now = status(thread.status).filter(|_| runs_turn(thread.status));
        let running = now.is_some() || *review == WireReviewState::Running;
        let mut problem = None;
        let (stands, state) = match (now, review) {
            (Some(now), _) => {
                let state = match thread.status {
                    WireThreadStatus::Running => TaskRowState::Running,
                    _ => TaskRowState::Waiting,
                };
                (now, state)
            }
            (None, WireReviewState::Running) => (
                ("Running".to_owned(), Some(Tone::Accent)),
                TaskRowState::Running,
            ),
            (None, WireReviewState::Reported) => (
                ("Findings sent".to_owned(), Some(Tone::Success)),
                TaskRowState::Done,
            ),
            (None, WireReviewState::Failed { message }) => {
                problem = message.lines().next().map(|line| (line.to_owned(), None));
                (
                    ("Failed".to_owned(), Some(Tone::Error)),
                    TaskRowState::Failed,
                )
            }
            (None, WireReviewState::Stopped { .. }) => {
                (("Stopped".to_owned(), None), TaskRowState::Stopped)
            }
            (None, &WireReviewState::UsageLimited { resets_at_ms }) => {
                let limited = status(WireThreadStatus::UsageLimited { resets_at_ms })?;
                (limited, TaskRowState::Waiting)
            }
        };
        let mut meta = vec![stands, (reads(source), None)];
        meta.extend(problem);
        Some(Self {
            thread_id: thread.id,
            title: thread.title.clone(),
            state,
            running,
            meta,
            created_at_ms: thread.created_at_ms,
        })
    }
}

/// What a review reads: "Uncommitted changes", "Since main".
fn reads(source: &WireChangesSource) -> String {
    match source {
        WireChangesSource::Uncommitted => "Uncommitted changes".to_owned(),
        source => source_label(source),
    }
}
