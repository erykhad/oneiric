//! [`recover`]: finishing an update that an earlier updater process left in
//! flight, and lifting a fence that no update owns any more. What to do is
//! decided by `plan`; this module carries it out.

use std::path::{Path, PathBuf};
use std::time::Duration;

use oneiric_install::custody::{self, CustodyError, DbLock, Fence, Fencing};

use super::plan::{self, AbandonReason, Ending, Found, LockedEnding, UnderLock};
use super::{
    ApplyError, Host, committed_by_this_run, default_trial_wait, discard_snapshot, lock_state,
    put_pointer_back, restore_state, unfinished,
};
use crate::journal::{
    FenceOwner, Journal, Phase, Snapshot, UpdateRecord, fence_on, orphaned_fence, still_fenced,
};
use crate::layout::{InstallRoot, Pointer};

/// Finish an update that an earlier updater process left in flight (it
/// crashed or was killed). Safe to run when nothing is pending.
///
/// - Nothing pending: a fence on `options.state_db` that no update owns
///   any more only blocks the daemon; it is lifted once the database lock
///   shows no daemon is using the state. The fence of an update still
///   pending in another install root is refused
///   ([`ApplyError::FencedByPending`]).
/// - A final phase (the rollback or abort was already recorded) only lifts
///   this run's fence and moves the record to `last-update.json`; nothing
///   is restored again.
/// - If this run's trial was released (its commit file holds this run's
///   token), the update stands.
/// - If the updater died before it fenced the state, nothing was changed.
/// - If the state is not fenced for this run, a daemon other than the
///   trial may have used it since: restoring the snapshot would throw that
///   work away, so the update is abandoned and the database kept.
/// - Otherwise the trial, if one was started, is not ours to kill: it gives
///   up on its own when no commit arrives. This waits up to
///   `options.trial_timeout` (by default [`default_trial_wait`] of the
///   database's size, as long as a trial can live) for the database lock,
///   which proves no daemon is using the state (a PID could have been
///   reused), and checks the fence again: if it is no longer this run's (deleted while this
///   waited), the update is abandoned and the database kept. Else it puts
///   the pointer and the database back ([`ApplyError::StateBusy`] if the
///   lock stays taken). With `options.abandon` it keeps the database
///   instead, for when the snapshot is gone.
///
/// Last, it lifts this run's fence, or a fence that names no update (torn
/// by a crash) if it can hold the database lock; any other fence stays.
///
/// Starting the daemon again is left to whoever normally starts it.
pub fn recover<H: Host>(
    root: &InstallRoot,
    host: &mut H,
    options: &RecoverOptions,
) -> Result<Recovered, ApplyError> {
    let journal = Journal::open(root)?;
    let paths = journal.paths().clone();
    let Some(mut record) = journal.pending()? else {
        return clear_stale_fence(host, options.state_db.as_deref());
    };
    let fenced = matches!(
        fence_on(&record.state_db, Some(&record))?,
        Some((_, FenceOwner::ThisRun))
    );
    let found = Found {
        phase: &record.phase,
        committed_by_this_run: committed_by_this_run(&paths, &record),
        fenced_for_this_run: fenced,
    };
    // Held, when taken, until the fence is down.
    let mut state_lock = None;
    match plan::recover(found) {
        Ending::AlreadyFinal {
            discard_snapshot: true,
        } => discard_snapshot(&paths, &record.id)?,
        Ending::AlreadyFinal {
            discard_snapshot: false,
        } => {}
        Ending::Commit => {
            root.write_pointer(&Pointer {
                current: record.to.clone(),
                previous: Some(record.from.clone()),
            })?;
            record.phase = Phase::Committed;
        }
        Ending::Abort {
            put_pointer_back: put_back,
            reason,
        } => {
            if put_back {
                put_pointer_back(root, &record)?;
            }
            discard_snapshot(&paths, &record.id)?;
            record.snapshot = Snapshot::NotTaken;
            record.phase = Phase::Aborted {
                reason: reason.into(),
            };
        }
        Ending::Abandon { reason } => {
            put_pointer_back(root, &record)?;
            record.phase = Phase::Abandoned {
                reason: reason.into(),
            };
        }
        Ending::TakeLock => {
            // Restoring, or abandoning, under a live daemon would corrupt
            // state.
            let wait = options
                .trial_timeout
                .unwrap_or_else(|| default_trial_wait(host.state_footprint(&record.state_db)));
            let lock = lock_state(host, &record.state_db, wait)
                .map_err(|_| ApplyError::StateBusy(record.state_db.clone()))?;
            put_pointer_back(root, &record)?;
            // Decided again under the lock: the fence may have gone while
            // this waited (deleted by hand), and a normal daemon may have
            // used the state since. Restoring would throw that work away.
            let found = UnderLock {
                still_fenced: still_fenced(&record),
                abandon_asked: options.abandon,
            };
            match plan::under_lock(found) {
                LockedEnding::Abandon(AbandonReason::FenceGone) => {
                    record.phase = Phase::Abandoned {
                        reason: plan::RECOVER_FENCE_GONE.into(),
                    };
                }
                LockedEnding::Abandon(AbandonReason::Asked) => {
                    record.phase = Phase::Abandoned {
                        reason: plan::RECOVER_ABANDON_ASKED.into(),
                    };
                }
                LockedEnding::Restore => {
                    if let Err(err) = restore_state(&lock, &record.snapshot) {
                        return Err(ApplyError::RollbackIncomplete {
                            id: record.id,
                            reason: format!(
                                "restoring state failed: {err} (if the snapshot is gone, \
                                 `oneiric-updater recover --abandon` keeps the database as it is)"
                            ),
                        });
                    }
                    record.phase = Phase::RolledBack {
                        reason: plan::RECOVER_ROLLED_BACK.into(),
                    };
                    discard_snapshot(&paths, &record.id)?;
                }
            }
            state_lock = Some(lock);
        }
    }
    // Final before the fence comes down. Only this run's fence is lifted
    // (another update's is not this record's: with nothing pending, a
    // later `recover` lifts it once no update owns it), and a fence that
    // names no update (torn by a crash) while the database lock is held.
    journal.save(&record)?;
    lift_finished_fence(&record, state_lock.as_ref())?;
    drop(state_lock);
    journal.finish(&record)?;
    Ok(Recovered::Finished(Box::new(record)))
}

/// After `recover` recorded `record`'s final phase: lift its run's fence,
/// or a fence that names no update if the database lock is held (or free
/// to take now). Anything else stays.
fn lift_finished_fence(record: &UpdateRecord, held: Option<&DbLock>) -> Result<(), ApplyError> {
    let unfinished = |err: CustodyError| unfinished(record, &err);
    let db = &record.state_db;
    match fence_on(db, Some(record)).map_err(unfinished)? {
        Some((_, FenceOwner::ThisRun)) => {
            custody::lift_own(db, &record.id, &record.run).map_err(unfinished)?;
        }
        Some((Fence::Unowned, _)) => {
            let taken = match held {
                Some(_) => None,
                None => DbLock::try_acquire(db).ok(),
            };
            if let Some(lock) = held.or(taken.as_ref()) {
                lock.lift(&Fence::Unowned).map_err(unfinished)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// How long `recover` waits for the database lock before it lifts a fence
/// no update owns. A daemon that holds it for longer is running (one an
/// update committed whose fence was left behind): the user quits it first.
const STALE_FENCE_PATIENCE: Duration = Duration::from_secs(5);

/// Nothing is pending in this install root: lift a fence on `state_db`
/// that no update owns any more, holding the database lock so no daemon
/// is using the state. Another root's pending update keeps its fence.
fn clear_stale_fence<H: Host>(
    host: &mut H,
    state_db: Option<&Path>,
) -> Result<Recovered, ApplyError> {
    let Some(db) = state_db else {
        return Ok(Recovered::Nothing);
    };
    if custody::read_fence(db)?.is_none() {
        return Ok(Recovered::Nothing);
    }
    let lock = lock_state(host, db, STALE_FENCE_PATIENCE)
        .map_err(|_| ApplyError::StateBusy(db.to_owned()))?;
    let Some(fence) = orphaned_fence(&lock)? else {
        return Ok(Recovered::Nothing);
    };
    lock.lift(&fence)?;
    drop(lock);
    Ok(Recovered::ClearedFence {
        update_id: fence.update_id().map(str::to_owned),
    })
}

/// What `recover` should do besides finishing a pending update.
#[derive(Debug, Clone)]
pub struct RecoverOptions {
    /// How long to wait for a trial to let go of the database; `None` for
    /// [`default_trial_wait`] of the database's size.
    pub trial_timeout: Option<Duration>,
    /// The database to check for a fence no update owns when nothing is
    /// pending (the pending record names its own).
    pub state_db: Option<PathBuf>,
    /// Give a pending update up without restoring its snapshot, keeping
    /// the database as it is (for when the snapshot is gone).
    pub abandon: bool,
}

/// What `recover` found and did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Recovered {
    /// No update was pending and no fence was left behind.
    Nothing,
    /// No update was pending, but this update's fence was still up; it was
    /// lifted.
    ClearedFence { update_id: Option<String> },
    /// A pending update was finished as recorded here.
    Finished(Box<UpdateRecord>),
}

#[cfg(test)]
mod tests;
