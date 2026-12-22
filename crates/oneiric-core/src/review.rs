//! Child threads: a thread may be started for another, its [`Parent`],
//! which it names from its creation. Today only a review is one: it reads
//! its parent's changes and reports what it found once. How a review
//! stands ([`ReviewState`]) is worked out from its own thread.

use crate::{ChangesSource, Thread, ThreadId, Timestamp, TurnOutcome};

/// The thread another was started for. Fixed when that one is created.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parent {
    pub thread_id: ThreadId,
    pub role: ChildRole,
}

/// What a child thread does for its parent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChildRole {
    /// Reviews the parent's changes from `source`, and reports once.
    Review { source: ChangesSource },
}

/// How a review stands; worked out, never stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewState {
    /// A turn of it runs, and it has not reported.
    Running,
    /// Its findings went to its parent, whatever it does afterwards.
    Reported,
    /// Its last turn failed, or completed with no findings.
    Failed { message: String },
    /// Its last turn was stopped: by the user, or by the daemon stopping.
    Stopped { by_user: bool },
    /// A plan's usage limit stopped its last turn; it resets at
    /// `resets_at`, if the provider said when.
    UsageLimited { resets_at: Option<Timestamp> },
}

impl Thread {
    /// How the review this thread is stands; `None` if it is none.
    pub fn review_state(&self) -> Option<ReviewState> {
        let Parent {
            role: ChildRole::Review { .. },
            ..
        } = self.parent.as_ref()?;
        if self.reported {
            return Some(ReviewState::Reported);
        }
        if self.turn.is_some() {
            return Some(ReviewState::Running);
        }
        Some(match &self.last_outcome {
            // Its first turn is started with it.
            None => ReviewState::Running,
            Some(TurnOutcome::Completed) => ReviewState::Failed {
                message: "It ended without findings.".into(),
            },
            Some(TurnOutcome::Failed { message }) => ReviewState::Failed {
                message: message.clone(),
            },
            // A turn the daemon's stop cut off offers a retry; one the
            // user stopped does not.
            Some(TurnOutcome::Interrupted) => ReviewState::Stopped {
                by_user: !self.retryable.contains_key(&self.turns),
            },
            Some(TurnOutcome::UsageLimited { resets_at }) => ReviewState::UsageLimited {
                resets_at: *resets_at,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Event, MessageOrigin, State};

    const REVIEW: ThreadId = ThreadId::new(2);

    fn at(ms: u64) -> Timestamp {
        Timestamp::from_millis(ms)
    }

    /// A thread started for `parent` (or for none), running its first turn.
    fn running(parent: Option<Parent>) -> State {
        let mut state = State::default();
        for event in [
            Event::ThreadCreated {
                thread_id: REVIEW,
                project_id: None,
                title: "Review: Add export".into(),
                created_at: at(1),
                parent,
            },
            Event::TurnStarted {
                thread_id: REVIEW,
                turn: 1,
                text: Some("Review it".into()),
                origin: MessageOrigin::Brief,
                started_at: at(1),
            },
        ] {
            state.apply(&event);
        }
        state
    }

    fn review() -> State {
        running(Some(Parent {
            thread_id: ThreadId::new(1),
            role: ChildRole::Review {
                source: ChangesSource::Uncommitted,
            },
        }))
    }

    /// How `state`'s review stands once its turn ends with `outcome`.
    fn ended(mut state: State, outcome: TurnOutcome) -> Option<ReviewState> {
        state.apply(&Event::TurnEnded {
            thread_id: REVIEW,
            turn: 1,
            outcome,
            reply: None,
            usage: None,
            ended_at: at(2),
        });
        state.threads[&REVIEW].review_state()
    }

    #[test]
    fn a_review_stands_as_its_last_turn_does_until_it_reports() {
        assert_eq!(
            review().threads[&REVIEW].review_state(),
            Some(ReviewState::Running)
        );
        assert_eq!(
            ended(review(), TurnOutcome::Completed),
            Some(ReviewState::Failed {
                message: "It ended without findings.".into()
            })
        );
        let failed = TurnOutcome::Failed {
            message: "claude exited".into(),
        };
        assert_eq!(
            ended(review(), failed),
            Some(ReviewState::Failed {
                message: "claude exited".into()
            })
        );
        let limited = TurnOutcome::UsageLimited {
            resets_at: Some(at(9)),
        };
        assert_eq!(
            ended(review(), limited),
            Some(ReviewState::UsageLimited {
                resets_at: Some(at(9))
            })
        );
    }

    #[test]
    fn a_stopped_review_says_whether_the_user_stopped_it() {
        assert_eq!(
            ended(review(), TurnOutcome::Interrupted),
            Some(ReviewState::Stopped { by_user: false })
        );
        let mut stopped = review();
        stopped.apply(&Event::TurnStopRequested {
            thread_id: REVIEW,
            turn: 1,
        });
        assert_eq!(
            ended(stopped, TurnOutcome::Interrupted),
            Some(ReviewState::Stopped { by_user: true })
        );
    }

    #[test]
    fn a_review_that_reported_stays_reported() {
        let mut thread = review().threads[&REVIEW].clone();
        thread.reported = true;
        assert_eq!(thread.review_state(), Some(ReviewState::Reported));
    }

    #[test]
    fn a_thread_started_for_no_other_is_no_review() {
        assert_eq!(running(None).threads[&REVIEW].review_state(), None);
    }
}
