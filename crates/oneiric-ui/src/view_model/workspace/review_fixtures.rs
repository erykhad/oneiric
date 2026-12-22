//! Reviews, ready made for the gallery and tests: each state of
//! [`REVIEW_FIXTURES`].

use oneiric_protocol::git::WireChangesSource;
use oneiric_protocol::transcript::{
    WireEntry, WireTurn, WireTurnEnding, WireTurnHeader, WireTurnOutcome,
};
use oneiric_protocol::{
    ProjectId, ThreadId, WireChildRole, WireMessageOrigin, WireParent, WireQueuedMessage,
    WireReviewState, WireThread, WireThreadStatus,
};

use super::fixtures::{fixture_approval, fixture_named_tasks};
use super::{RightPanel, WorkspaceModel};
use crate::view_model::changes::fixture_status;
use crate::view_model::transcript::Key;

/// A thread's reviews among its subagents, in every state; the Changes
/// panel's Review button waiting for a turn; a review's own thread, its
/// brief folded and open; and what a review found in the thread it reviewed,
/// and in that thread's queue.
pub const REVIEW_FIXTURES: [&str; 6] = [
    "reviews-list",
    "review-waits",
    "review-thread",
    "review-brief",
    "review-findings",
    "review-findings-queued",
];

const PARENT: ThreadId = ThreadId::new(4);
const REVIEW: ThreadId = ThreadId::new(9);
const TITLE: &str = "Rate-limit /api/export";
const REVIEW_TITLE: &str = "Review: Rate-limit /api/export";

const FINDINGS: &str = "Two findings, the serious one first.\n\n\
    1. `src/server/middleware/rateLimit.ts:31`: the key has no org, so one busy org \
    uses up the limit of every other. It happens whenever `req.org` is missing, as on \
    `/api/export/:id`.\n\
    2. `src/server/routes/export.test.ts`: nothing tests the 11th request, which is \
    what the limit is for.";

const BRIEF: &str = "Review changes another agent made in this repository. You did not write \
    them. Report what you find: do not edit files and do not commit.\n\n\
    The thread is \"Rate-limit /api/export\". What its user asked for, oldest first:\n\n\
    > Rate-limit /api/export: 10 requests per minute per org.\n\n\
    The change: everything not committed yet.\n\
    \x20 git diff 1a2b3c4 9f8e7d6\n\
    \x20 git show 9f8e7d6:<path>    a whole file as the change has it\n\
    This is fixed. The files in the folder may move on while you read.\n\n\
    2 files:\n\
    \x20 A src/server/middleware/rateLimit.ts  +48 -0\n\
    \x20 M src/server/routes/export.ts  +6 -2";

fn text(text: &str) -> WireEntry {
    WireEntry::Text { text: text.into() }
}

/// Turn `turn`, sent `prompt` by `origin` a minute and a half before
/// `now`, still running unless it `took` as long.
fn turn(
    turn: u64,
    (origin, prompt): (WireMessageOrigin, &str),
    now: u64,
    took: Option<u64>,
    entries: Vec<WireEntry>,
) -> WireTurn {
    let started_at_ms = now.saturating_sub(90_000);
    WireTurn {
        header: WireTurnHeader {
            turn,
            prompt: Some(prompt.into()),
            origin,
            started_at_ms,
            ending: took.map(|took| WireTurnEnding {
                outcome: WireTurnOutcome::Completed,
                ended_at_ms: started_at_ms + took,
                usage: None,
            }),
        },
        entries,
    }
}

fn from_review() -> WireMessageOrigin {
    WireMessageOrigin::Review {
        thread_id: REVIEW,
        title: REVIEW_TITLE.into(),
    }
}

/// The review `id` of [`PARENT`], started `minutes` before `now`.
fn review(
    id: u64,
    minutes: u64,
    now: u64,
    source: WireChangesSource,
    review: WireReviewState,
    status: WireThreadStatus,
) -> WireThread {
    WireThread {
        thread_id: ThreadId::new(id),
        project_id: Some(ProjectId::new(1)),
        title: REVIEW_TITLE.into(),
        created_at_ms: now.saturating_sub(minutes * 60_000),
        status,
        parent: Some(Box::new(WireParent {
            thread_id: PARENT,
            role: WireChildRole::Review { source, review },
        })),
        ..WireThread::default()
    }
}

impl WorkspaceModel {
    /// One of [`REVIEW_FIXTURES`]; `None` for a name that is not one.
    pub fn fixture_reviews(name: &str) -> Option<Self> {
        if !REVIEW_FIXTURES.contains(&name) {
            return None;
        }
        let conversation = match name {
            "review-waits"
            | "reviews-list"
            | "subagent-row-stopping"
            | "subagent-stopping"
            | "approval-subagent" => "conversation-agents",
            _ => "conversation-tools",
        };
        let mut model = Self::fixture_conversation(conversation)?;
        let now = model.now_ms();
        let parent = |status| WireThread {
            thread_id: PARENT,
            project_id: Some(ProjectId::new(1)),
            title: TITLE.into(),
            created_at_ms: now.saturating_sub(30 * 60_000),
            status,
            ..WireThread::default()
        };
        let uncommitted = || WireChangesSource::Uncommitted;
        match name {
            "reviews-list" => {
                let base = || WireChangesSource::Base {
                    branch: "main".into(),
                };
                let idle = WireThreadStatus::Idle;
                use WireReviewState as State;
                let mut asks = review(
                    11,
                    3,
                    now,
                    base(),
                    State::Running,
                    WireThreadStatus::NeedsApproval,
                );
                asks.approvals.push(fixture_approval("r1", None, now));
                for thread in [
                    review(
                        10,
                        1,
                        now,
                        uncommitted(),
                        State::Running,
                        WireThreadStatus::Running,
                    ),
                    asks,
                    review(12, 8, now, uncommitted(), State::Reported, idle),
                    review(
                        13,
                        9,
                        now,
                        WireChangesSource::Commit {
                            sha: "e52aa13".into(),
                        },
                        State::Failed {
                            message: "It ended without findings.".into(),
                        },
                        idle,
                    ),
                    review(
                        14,
                        10,
                        now,
                        WireChangesSource::Turn { turn: 3 },
                        State::Stopped { by_user: true },
                        idle,
                    ),
                    review(
                        15,
                        11,
                        now,
                        base(),
                        State::UsageLimited {
                            resets_at_ms: Some(now + 65 * 60_000 + 30_000),
                        },
                        idle,
                    ),
                ] {
                    model.upsert_thread(&thread);
                }
                model
                    .subagents_mut()
                    .tasks(PARENT, 100, fixture_named_tasks(now));
                model.toggle_panel(RightPanel::Subagents);
            }
            "review-waits" => model.changes_mut().set(PARENT, fixture_status()),
            "review-thread" | "review-brief" => {
                model.upsert_thread(&review(
                    REVIEW.get(),
                    2,
                    now,
                    uncommitted(),
                    WireReviewState::Reported,
                    WireThreadStatus::Idle,
                ));
                model.select_thread(REVIEW);
                model.follow_selected();
                let asked = (WireMessageOrigin::Brief, BRIEF);
                let turns = vec![turn(1, asked, now, Some(74_000), vec![text(FINDINGS)])];
                model.transcript_mut().page(REVIEW, None, 100, turns, None);
                if name == "review-brief" {
                    model.transcript_mut().toggle(Key::brief(1));
                }
                model.changes_mut().set(REVIEW, fixture_status());
            }
            "review-findings" => {
                model.upsert_thread(&review(
                    REVIEW.get(),
                    2,
                    now,
                    uncommitted(),
                    WireReviewState::Reported,
                    WireThreadStatus::Idle,
                ));
                let asked = (
                    WireMessageOrigin::User,
                    "Rate-limit /api/export: 10 requests per minute per org.",
                );
                let turns = vec![
                    turn(
                        1,
                        asked,
                        now,
                        Some(41_000),
                        vec![text("The limiter is in place and its tests pass.")],
                    ),
                    turn(
                        2,
                        (from_review(), FINDINGS),
                        now,
                        Some(18_000),
                        vec![text(
                            "Both are right. I’ve put the org in the key and added a test for \
                             the 11th request.",
                        )],
                    ),
                ];
                model.transcript_mut().page(PARENT, None, 100, turns, None);
                model.changes_mut().set(PARENT, fixture_status());
            }
            "review-findings-queued" => {
                let queued = |message_id, text: &str, origin| WireQueuedMessage {
                    message_id,
                    text: text.into(),
                    origin,
                    sending: false,
                };
                model.upsert_thread(&WireThread {
                    queue: vec![
                        queued(1, FINDINGS, from_review()),
                        queued(2, "Mount it on /api/reports too", WireMessageOrigin::User),
                    ],
                    queue_paused: true,
                    ..parent(WireThreadStatus::Idle)
                });
            }
            _ => {}
        }
        Some(model)
    }
}
