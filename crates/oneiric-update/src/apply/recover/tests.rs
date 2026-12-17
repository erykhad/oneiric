//! `recover` against the apply tests' fake host: updates left pending,
//! fences left up, and trials still running when it starts.

use oneiric_install::trial::COMMIT_FILE;

use super::*;
use crate::apply::RECOVER_MIN_TRIAL_WAIT;
use crate::apply::tests::{
    Fixture, fence_goes_while_waiting, hold_lock, interrupted_during_trial, other_root,
    remove_fence_by_hand, v,
};
use crate::journal::{last_update, pending};

#[test]
fn recovery_rolls_back_an_uncommitted_trial() {
    let mut f = Fixture::new();
    interrupted_during_trial(&mut f, true, false);
    let record = f.recover(Duration::from_secs(90)).unwrap().finished();
    assert!(matches!(record.phase, Phase::RolledBack { .. }));
    assert_eq!(f.current(), v("0.1.0"));
    assert_eq!(f.events(), 1);
    assert_eq!(pending(&f.root).unwrap(), None);
    assert_eq!(last_update(&f.root).unwrap(), Some(record));
}

#[test]
fn recovery_keeps_a_committed_update() {
    let mut f = Fixture::new();
    interrupted_during_trial(&mut f, true, true);
    let record = f.recover(Duration::from_secs(90)).unwrap().finished();
    assert_eq!(record.phase, Phase::Committed);
    assert_eq!(f.current(), v("0.2.0"));
    assert_eq!(f.events(), 2);
}

#[test]
fn recovery_waits_for_a_live_trial_instead_of_restoring_under_it() {
    let mut f = Fixture::new();
    interrupted_during_trial(&mut f, false, false);
    f.host.foreign_exits.insert(777, false);
    // The live trial holds the database lock.
    let _trial = hold_lock(&f.state_dir.join("state.sqlite.lock"));
    assert!(matches!(
        f.recover(Duration::from_secs(90)),
        Err(ApplyError::StateBusy(_))
    ));
    assert!(pending(&f.root).unwrap().is_some());
    assert_eq!(f.events(), 2, "nothing restored under a live daemon");
}

#[test]
fn recovery_with_nothing_pending_does_nothing() {
    let mut f = Fixture::new();
    assert_eq!(
        f.recover(Duration::from_secs(1)).unwrap(),
        Recovered::Nothing
    );
}

#[test]
fn recovery_never_repeats_a_finished_rollback() {
    let mut f = Fixture::new();
    interrupted_during_trial(&mut f, false, false);
    // The updater restored, recorded the rollback as final, restarted the
    // old daemon, then died before moving the record. The user works on.
    let mut record = pending(&f.root).unwrap().unwrap();
    record.phase = Phase::RolledBack {
        reason: "trial failed".into(),
    };
    f.leave_pending(&record);
    assert_eq!(f.events(), 2);

    let recovered = f.recover(Duration::from_secs(1)).unwrap().finished();

    assert!(matches!(recovered.phase, Phase::RolledBack { .. }));
    assert_eq!(f.events(), 2, "recover restored the snapshot again");
    assert_eq!(pending(&f.root).unwrap(), None);
}

#[test]
fn recovery_refuses_while_another_updater_runs() {
    let mut f = Fixture::new();
    interrupted_during_trial(&mut f, false, false);
    let _held = hold_lock(&f.root.updates_dir().join("update.lock"));
    assert!(matches!(
        f.recover(Duration::from_secs(1)),
        Err(ApplyError::Busy)
    ));
    assert_eq!(f.events(), 2);
}

#[test]
fn recovery_does_not_trust_an_exited_pid_while_the_state_is_held() {
    let mut f = Fixture::new();
    interrupted_during_trial(&mut f, false, false);
    // The trial's PID was reused (or never recorded), so waiting for it
    // proves nothing; the trial still holds the state.
    f.host.foreign_exits.insert(777, true);
    let _trial = hold_lock(&f.state_dir.join("state.sqlite.lock"));
    assert!(matches!(
        f.recover(Duration::from_secs(2)),
        Err(ApplyError::StateBusy(_))
    ));
    assert_eq!(f.events(), 2, "restored under a live trial");
}

/// Finding 1: the updater died after recording the snapshot but before
/// fencing the state (the order a previous build used). Nothing kept a
/// normal daemon off the state, and the user worked on it. Restoring the
/// snapshot now would throw that work away.
#[test]
fn recovery_keeps_work_done_on_a_state_that_was_never_fenced() {
    let mut f = Fixture::new();
    std::fs::create_dir_all(f.paths().snapshots()).unwrap();
    oneiric_store::snapshot(
        &DbLock::try_acquire(&f.db()).unwrap(),
        &f.paths().snapshot("u1"),
    )
    .unwrap();
    let record = UpdateRecord {
        id: "u1".into(),
        from: v("0.1.0"),
        from_previous: None,
        to: v("0.2.0"),
        state_db: f.db(),
        snapshot: Snapshot::Taken {
            path: f.paths().snapshot("u1"),
        },
        phase: Phase::Snapshotted,
        run: "run-1".into(),
    };
    f.leave_pending(&record);
    f.work(2);

    let record = f.recover(Duration::from_secs(1)).unwrap().finished();

    assert_eq!(f.events(), 2, "recover restored over the user's work");
    assert!(matches!(record.phase, Phase::Aborted { .. }), "{record:?}");
    assert_eq!(f.current(), v("0.1.0"));
    assert_eq!(pending(&f.root).unwrap(), None);
}

/// Finding 1, the same for a trial: without this update's fence, a daemon
/// other than the trial may have run, so the database is kept.
#[test]
fn recovery_keeps_the_database_when_the_fence_names_no_update_of_ours() {
    let mut f = Fixture::new();
    interrupted_during_trial(&mut f, true, false);
    remove_fence_by_hand(&f.db());
    f.work(4);

    let record = f.recover(Duration::from_secs(1)).unwrap().finished();

    assert_eq!(f.events(), 3);
    assert!(
        matches!(record.phase, Phase::Abandoned { .. }),
        "{record:?}"
    );
    assert_eq!(
        f.current(),
        v("0.1.0"),
        "the uncommitted version stays current"
    );
}

#[test]
fn recovery_lifts_a_fence_raised_before_the_snapshot_was_recorded() {
    let mut f = Fixture::new();
    let record = UpdateRecord {
        id: "u1".into(),
        from: v("0.1.0"),
        from_previous: None,
        to: v("0.2.0"),
        state_db: f.db(),
        snapshot: Snapshot::NotTaken,
        phase: Phase::WaitingForOldDaemon,
        run: "run-1".into(),
    };
    std::fs::create_dir_all(f.root.updates_dir()).unwrap();
    f.leave_pending(&record);
    f.fence_by("u1", "run-1");

    let record = f.recover(Duration::from_secs(1)).unwrap().finished();

    assert!(matches!(record.phase, Phase::Aborted { .. }), "{record:?}");
    assert_eq!(f.fence(), None);
    assert_eq!(f.events(), 1);
}

/// Finding 2: a fence that no pending update owns (its updater died after
/// recording the commit, or uninstall removed the records) blocked the
/// daemon for good, and `recover` said "no update in progress".
#[test]
fn recovery_clears_a_fence_no_update_owns() {
    let mut f = Fixture::new();
    f.fence_by("u-crashed", "run-crashed");

    assert_eq!(
        f.recover(Duration::from_secs(1)).unwrap(),
        Recovered::ClearedFence {
            update_id: Some("u-crashed".into())
        }
    );
    assert_eq!(f.fence(), None);
    assert_eq!(f.events(), 1);
}

#[test]
fn recovery_leaves_a_stale_fence_alone_while_a_daemon_holds_the_state() {
    let mut f = Fixture::new();
    f.fence_by("u-crashed", "run-crashed");
    let _daemon = DbLock::try_acquire(&f.db()).unwrap();
    assert!(matches!(
        f.recover(Duration::from_secs(1)),
        Err(ApplyError::StateBusy(_))
    ));
    assert_eq!(f.fence().as_deref(), Some("u-crashed"));
}

/// Finding 3: a commit file an earlier run left must not make `recover`
/// believe an update that never started its trial was committed.
#[test]
fn recovery_does_not_trust_a_commit_file_before_the_trial() {
    let mut f = Fixture::new();
    std::fs::create_dir_all(f.paths().trial_dir("u1")).unwrap();
    std::fs::write(f.paths().trial_dir("u1").join(COMMIT_FILE), b"run-0").unwrap();
    let record = UpdateRecord {
        id: "u1".into(),
        from: v("0.1.0"),
        from_previous: None,
        to: v("0.2.0"),
        state_db: f.db(),
        snapshot: Snapshot::NotTaken,
        phase: Phase::WaitingForOldDaemon,
        run: "run-1".into(),
    };
    f.leave_pending(&record);

    let record = f.recover(Duration::from_secs(1)).unwrap().finished();

    assert!(matches!(record.phase, Phase::Aborted { .. }), "{record:?}");
    assert_eq!(f.current(), v("0.1.0"));
}

#[test]
fn recovery_trusts_only_a_commit_from_this_run() {
    let mut f = Fixture::new();
    interrupted_during_trial(&mut f, false, false);
    std::fs::write(f.paths().trial_dir("u1").join(COMMIT_FILE), b"run-0").unwrap();

    let record = f.recover(Duration::from_secs(1)).unwrap().finished();

    assert!(
        matches!(record.phase, Phase::RolledBack { .. }),
        "{record:?}"
    );
    assert_eq!(f.current(), v("0.1.0"));
    assert_eq!(f.events(), 1);
}

/// Finding 11: when `recover` cannot take the state, it says why, rather
/// than telling the user to run `recover`.
#[test]
fn recovery_that_cannot_take_the_state_says_why() {
    let mut f = Fixture::new();
    interrupted_during_trial(&mut f, false, false);
    let _trial = hold_lock(&DbLock::lock_path(&f.db()));
    let err = f.recover(Duration::from_secs(1)).unwrap_err();
    let text = err.to_string();
    assert!(!text.contains("recover` first"), "{text}");
    assert!(text.contains("still holds"), "{text}");
}

/// Finding 11: with the snapshot gone, a rollback can never finish; the
/// user can give the update up explicitly and keep the database.
#[test]
fn an_update_whose_snapshot_is_gone_can_be_abandoned() {
    let mut f = Fixture::new();
    interrupted_during_trial(&mut f, true, false);
    std::fs::remove_file(f.paths().snapshot("u1")).unwrap();
    assert!(matches!(
        f.recover(Duration::from_secs(1)),
        Err(ApplyError::RollbackIncomplete { .. })
    ));

    let record = f.abandon().unwrap().finished();

    assert!(
        matches!(record.phase, Phase::Abandoned { .. }),
        "{record:?}"
    );
    assert_eq!(f.events(), 2, "the database is kept as it is");
    assert_eq!(f.current(), v("0.1.0"));
    assert_eq!(f.fence(), None);
    assert_eq!(pending(&f.root).unwrap(), None);
}

#[test]
fn abandoning_waits_for_no_daemon_but_needs_the_state() {
    let mut f = Fixture::new();
    interrupted_during_trial(&mut f, false, false);
    let _trial = hold_lock(&DbLock::lock_path(&f.db()));
    assert!(matches!(f.abandon(), Err(ApplyError::StateBusy(_))));
    assert!(pending(&f.root).unwrap().is_some());
}

#[test]
fn recovery_lifts_only_its_own_updates_fence() {
    let mut f = Fixture::new();
    interrupted_during_trial(&mut f, false, false);
    // u1's fence went away, and another update fenced the state.
    remove_fence_by_hand(&f.db());
    f.fence_by("other", "run-other");
    let record = f.recover(Duration::from_secs(1)).unwrap().finished();
    assert!(
        matches!(record.phase, Phase::Abandoned { .. }),
        "{record:?}"
    );
    assert_eq!(f.fence().as_deref(), Some("other"));
    assert_eq!(f.events(), 2);
}

/// Re-check finding 1: `recover` decided from a fence it read before it
/// waited for the database lock. Once it has the lock, the fence must
/// still be this update's, or another daemon may have run: the database
/// is kept, and nothing is restored or lifted.
#[test]
fn recovery_keeps_the_database_when_the_fence_goes_while_it_waits() {
    let mut f = Fixture::new();
    interrupted_during_trial(&mut f, true, false);
    fence_goes_while_waiting(&mut f, None);

    let record = f.recover(Duration::from_secs(90)).unwrap().finished();

    assert_eq!(f.events(), 3, "recover restored over the user's work");
    assert!(
        matches!(record.phase, Phase::Abandoned { .. }),
        "{record:?}"
    );
    assert_eq!(f.current(), v("0.1.0"));
    assert_eq!(pending(&f.root).unwrap(), None);
}

/// Re-check finding 5: the fence `recover` finds once it has the lock may
/// be another update's; it is not this update's to lift.
#[test]
fn recovery_leaves_a_fence_another_update_set_while_it_waited() {
    let mut f = Fixture::new();
    interrupted_during_trial(&mut f, false, false);
    fence_goes_while_waiting(&mut f, Some(("other", "run-other")));

    let record = f.recover(Duration::from_secs(90)).unwrap().finished();

    assert_eq!(f.events(), 3);
    assert!(
        matches!(record.phase, Phase::Abandoned { .. }),
        "{record:?}"
    );
    assert_eq!(f.fence().as_deref(), Some("other"));
}

/// Re-check finding 1: a fence whose update is still pending in its own
/// install root is not "a fence no update owns" to another root.
#[test]
fn recovery_in_another_root_leaves_a_pending_updates_fence_alone() {
    let mut f = Fixture::new();
    interrupted_during_trial(&mut f, false, false);
    let other = other_root(&f);
    let options = RecoverOptions {
        trial_timeout: Some(Duration::from_secs(1)),
        state_db: Some(f.db()),
        abandon: false,
    };

    let result = recover(&other, &mut f.host, &options);

    assert!(
        matches!(result, Err(ApplyError::FencedByPending { .. })),
        "{result:?}"
    );
    assert_eq!(f.fence().as_deref(), Some("u1"));
}

/// Re-check finding 6: a fence torn by a crash mid-write names no update;
/// one `recover` finishes the update and lifts it.
#[test]
fn one_recovery_clears_a_torn_fence() {
    let mut f = Fixture::new();
    let record = UpdateRecord {
        id: "u1".into(),
        from: v("0.1.0"),
        from_previous: None,
        to: v("0.2.0"),
        state_db: f.db(),
        snapshot: Snapshot::NotTaken,
        phase: Phase::WaitingForOldDaemon,
        run: "run-1".into(),
    };
    std::fs::create_dir_all(f.root.updates_dir()).unwrap();
    f.leave_pending(&record);
    std::fs::write(oneiric_install::custody::fence_path(&f.db()), b"").unwrap();

    let record = f.recover(Duration::from_secs(1)).unwrap().finished();

    assert!(matches!(record.phase, Phase::Aborted { .. }), "{record:?}");
    assert_eq!(f.fence(), None);
}

/// Known gap 2: `recover` waited a fixed 900 s for a trial, but a trial
/// on a large database may live longer (it has 60 s plus 1 s per MiB to
/// get ready, then waits for its commit), so `recover` reported the state
/// busy while a valid trial was still within its deadline.
#[test]
fn recovery_by_default_waits_as_long_as_a_large_trial_may_live() {
    const MIB: u64 = 1024 * 1024;
    let mut f = Fixture::new();
    interrupted_during_trial(&mut f, false, false);
    f.host.footprint = Some(2048 * MIB);
    // The trial holds the database lock for 1500 s, then gives up.
    let trial = std::rc::Rc::new(std::cell::RefCell::new(Some(hold_lock(
        &f.state_dir.join("state.sqlite.lock"),
    ))));
    let held = trial.clone();
    let mut sleeps = 0u32;
    f.host.on_sleep = Some(Box::new(move || {
        sleeps += 1;
        if sleeps == 15_000 {
            held.borrow_mut().take();
        }
    }));

    let record = f.recover_with_default_wait().unwrap().finished();

    assert!(
        matches!(record.phase, Phase::RolledBack { .. }),
        "{record:?}"
    );
    assert!(trial.borrow().is_none());
    assert_eq!(f.events(), 1);
}

#[test]
fn recovery_by_default_waits_at_least_the_minimum_on_a_small_database() {
    let mut f = Fixture::new();
    interrupted_during_trial(&mut f, false, false);
    let _trial = hold_lock(&f.state_dir.join("state.sqlite.lock"));

    assert!(matches!(
        f.recover_with_default_wait(),
        Err(ApplyError::StateBusy(_))
    ));

    assert!(
        f.host.elapsed >= RECOVER_MIN_TRIAL_WAIT,
        "{:?}",
        f.host.elapsed
    );
    assert!(
        f.host.elapsed < RECOVER_MIN_TRIAL_WAIT + Duration::from_secs(1),
        "{:?}",
        f.host.elapsed
    );
}
