//! How an update in flight ends: the decisions `apply`'s rollback and
//! `recover` make, with no IO. The callers read what the decisions need
//! (the record's phase, the commit file, the fence) and carry them out.
//!
//! `recover` decides twice. First from what it can see without the
//! database lock ([`recover`]); if that is not enough, it takes the lock,
//! which proves no daemon uses the state, and decides again under it
//! ([`under_lock`]), because the fence may have gone while it waited.
//! `apply`'s rollback always holds the lock and decides only the second
//! time.

use super::Phase;

/// What `recover` knows before it holds the database lock.
#[derive(Debug, Clone, Copy)]
pub(super) struct Found<'a> {
    pub phase: &'a Phase,
    /// The commit file in this run's trial directory holds this run's
    /// token: the updater released the trial.
    pub committed_by_this_run: bool,
    /// The state's fence is this run's.
    pub fenced_for_this_run: bool,
}

/// How `recover` ends the update, before it holds the database lock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Ending {
    /// The final phase is recorded already: nothing is restored again.
    /// Discard the snapshot unless the update committed (it is a manual
    /// backup until the next update) or was abandoned (it is all that is
    /// left of the old state).
    AlreadyFinal { discard_snapshot: bool },
    /// This run released its trial: the update stands. Point at the new
    /// version and record the commit.
    Commit,
    /// Nothing the update did needs undoing: discard the snapshot and
    /// record the update as aborted, putting the pointer back first if
    /// asked.
    Abort {
        put_pointer_back: bool,
        reason: &'static str,
    },
    /// A daemon other than the trial may have used the state since:
    /// restoring would throw that work away. Keep the database, put the
    /// pointer back, record the update as abandoned.
    Abandon { reason: &'static str },
    /// Wait for the database lock, put the pointer back and decide again
    /// with [`under_lock`].
    TakeLock,
}

pub(super) const STOPPED_BEFORE_ANY_CHANGE: &str = "the updater stopped before changing anything";

pub(super) const STOPPED_UNFENCED_BEFORE_TRIAL: &str = "the updater stopped before starting the \
     trial, and the state was not fenced for it; the database was kept";

pub(super) const STOPPED_NO_LONGER_FENCED: &str = "the updater stopped mid-update, and the state \
     was no longer fenced for it, so another daemon may have used it since; the database was \
     kept as it was";

pub(super) fn recover(found: Found<'_>) -> Ending {
    match found.phase {
        phase if phase.is_final() => Ending::AlreadyFinal {
            discard_snapshot: !matches!(phase, Phase::Committed | Phase::Abandoned { .. }),
        },
        Phase::Trial { .. } if found.committed_by_this_run => Ending::Commit,
        Phase::WaitingForOldDaemon => Ending::Abort {
            put_pointer_back: false,
            reason: STOPPED_BEFORE_ANY_CHANGE,
        },
        // An update fences the state before it records a snapshot, and
        // only a state it fenced can be restored: no other daemon can
        // have used it since.
        Phase::Snapshotted if !found.fenced_for_this_run => Ending::Abort {
            put_pointer_back: true,
            reason: STOPPED_UNFENCED_BEFORE_TRIAL,
        },
        _ if !found.fenced_for_this_run => Ending::Abandon {
            reason: STOPPED_NO_LONGER_FENCED,
        },
        _ => Ending::TakeLock,
    }
}

/// Why `recover` abandoned an update whose fence went while it waited for
/// the database lock.
pub(super) const RECOVER_FENCE_GONE: &str = "the updater stopped mid-update, and the state's \
     fence was gone once recover had the database, so another daemon may have used it since; the \
     database was kept as it was";

/// Why `recover --abandon` abandoned an update.
pub(super) const RECOVER_ABANDON_ASKED: &str =
    "abandoned with `recover --abandon`; the database was kept as it was";

/// Why `recover` rolled an update back.
pub(super) const RECOVER_ROLLED_BACK: &str = "the updater stopped mid-update";

/// What apply's rollback adds to its reason when the fence went while it
/// waited for the database lock.
pub(super) const ROLLBACK_FENCE_GONE: &str = "the update's fence was gone once the rollback had \
     the database, so another daemon may have used it since: the database was kept as it was";

/// What the decision under the database lock takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct UnderLock {
    /// Whether the fence, read under the lock, is this run's (a fence that
    /// cannot be read counts: no daemon starts on it and no update fences
    /// over it).
    pub still_fenced: bool,
    /// The user asked to give the update up (`recover --abandon`).
    pub abandon_asked: bool,
}

/// How the update ends once its updater holds the database lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LockedEnding {
    /// Restore the snapshot: the state is still fenced for this run, so no
    /// daemon but its trial has used it.
    Restore,
    /// Keep the database as it is.
    Abandon(AbandonReason),
}

/// Why an update that holds the database lock is abandoned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AbandonReason {
    /// The fence went while the updater waited for the lock (deleted by
    /// hand), so another daemon may have used the state since.
    FenceGone,
    /// The user asked (`recover --abandon`), for when the snapshot is gone.
    Asked,
}

/// Decide under the database lock.
pub(super) fn under_lock(found: UnderLock) -> LockedEnding {
    if !found.still_fenced {
        LockedEnding::Abandon(AbandonReason::FenceGone)
    } else if found.abandon_asked {
        LockedEnding::Abandon(AbandonReason::Asked)
    } else {
        LockedEnding::Restore
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(phase: &Phase, committed: bool, fenced: bool) -> Ending {
        recover(Found {
            phase,
            committed_by_this_run: committed,
            fenced_for_this_run: fenced,
        })
    }

    fn every_phase() -> Vec<Phase> {
        vec![
            Phase::WaitingForOldDaemon,
            Phase::Snapshotted,
            Phase::Trial { pid: 7 },
            Phase::Committed,
            Phase::RolledBack { reason: "r".into() },
            Phase::Aborted { reason: "r".into() },
            Phase::Abandoned { reason: "r".into() },
        ]
    }

    #[test]
    fn a_final_phase_is_never_undone_again() {
        for phase in every_phase().iter().filter(|p| p.is_final()) {
            for (committed, fenced) in [(false, false), (true, true), (false, true)] {
                let keep = matches!(phase, Phase::Committed | Phase::Abandoned { .. });
                assert_eq!(
                    found(phase, committed, fenced),
                    Ending::AlreadyFinal {
                        discard_snapshot: !keep
                    },
                    "{phase:?}"
                );
            }
        }
    }

    #[test]
    fn a_trial_this_run_released_stands() {
        let trial = Phase::Trial { pid: 7 };
        assert_eq!(found(&trial, true, true), Ending::Commit);
        assert_eq!(found(&trial, true, false), Ending::Commit);
    }

    /// A commit file only counts for a trial: before one started, a file
    /// in the trial directory was left by an earlier run.
    #[test]
    fn a_commit_before_the_trial_is_not_trusted() {
        assert_eq!(found(&Phase::Snapshotted, true, true), Ending::TakeLock);
        assert!(matches!(
            found(&Phase::WaitingForOldDaemon, true, true),
            Ending::Abort { .. }
        ));
    }

    #[test]
    fn an_update_that_never_stopped_the_daemon_changed_nothing() {
        for fenced in [false, true] {
            assert_eq!(
                found(&Phase::WaitingForOldDaemon, false, fenced),
                Ending::Abort {
                    put_pointer_back: false,
                    reason: STOPPED_BEFORE_ANY_CHANGE
                }
            );
        }
    }

    #[test]
    fn an_unfenced_state_is_never_restored() {
        assert_eq!(
            found(&Phase::Snapshotted, false, false),
            Ending::Abort {
                put_pointer_back: true,
                reason: STOPPED_UNFENCED_BEFORE_TRIAL
            }
        );
        assert_eq!(
            found(&Phase::Trial { pid: 7 }, false, false),
            Ending::Abandon {
                reason: STOPPED_NO_LONGER_FENCED
            }
        );
    }

    #[test]
    fn a_fenced_update_in_flight_is_decided_under_the_lock() {
        for phase in [Phase::Snapshotted, Phase::Trial { pid: 7 }] {
            assert_eq!(found(&phase, false, true), Ending::TakeLock, "{phase:?}");
        }
    }

    fn locked(still_fenced: bool, abandon_asked: bool) -> LockedEnding {
        under_lock(UnderLock {
            still_fenced,
            abandon_asked,
        })
    }

    #[test]
    fn under_the_lock_only_a_still_fenced_state_is_restored() {
        assert_eq!(locked(true, false), LockedEnding::Restore);
        assert_eq!(
            locked(true, true),
            LockedEnding::Abandon(AbandonReason::Asked)
        );
        for abandon in [false, true] {
            assert_eq!(
                locked(false, abandon),
                LockedEnding::Abandon(AbandonReason::FenceGone)
            );
        }
    }
}
