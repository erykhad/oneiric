//! Switching to a staged version, with a trial daemon and rollback.
//!
//! Modelled on T3 Code's server updates. The updater runs out of process
//! (from the new version's directory) after the daemon has decided to update
//! and handed it its own PID:
//!
//! 1. Take the updater lock (`updates\update.lock`): one `apply` or
//!    `recover` at a time per install root. Everything the run decides
//!    from (the pointer, the records) is read under it.
//! 2. Clear what an earlier run of the same id left (its trial directory
//!    and snapshot), then record the pending update durably
//!    (`updates\pending.json`) with a fresh run token. The id of the last
//!    committed update is refused: its trial directory and snapshot are kept
//!    as a manual backup until the next update. Only that one is checked; an
//!    older committed id may be used again, because the next commit pruned
//!    what it left, and the run token means nothing an earlier run of the
//!    id left behind is trusted. Once it is recorded, tell the daemon so
//!    ([`ApplyRequest::report`]): it exits only then, so a daemon never
//!    stops for an update that nothing will finish.
//! 3. Wait for the old daemon (the PID it passed in) to exit, then take the
//!    database lock ([`DbLock`]). Every `oneiricd` holds that
//!    lock for its whole life, so holding it proves no daemon uses the
//!    state, whatever PIDs say. If it cannot be taken, nothing changes.
//! 4. Fence the database for this run: from now on only this update's
//!    trial may start on it. A fence no update owns any more is lifted
//!    first; the fence of an update still pending (in this install root or
//!    another on the same state) is left alone and the update aborts. Only
//!    then check there is room and snapshot SQLite, and record that. Any
//!    failure here aborts: nothing was changed, the fence comes down, and
//!    the old daemon is started again.
//! 5. Release the lock and start the new `oneiricd` as this update's trial
//!    (`--trial-dir`, `--update-id`): it takes the lock, migrates, proves
//!    the state takes an append, loads the event log, binds, writes
//!    `ready.json`, then holds at an activation gate until `commit`
//!    appears, so no client can change state before the update is
//!    committed. It has [`default_ready_timeout`] (which grows with the
//!    database) to get ready unless the request names a limit.
//! 6. On ready: switch the pointer, write `commit` (holding the run
//!    token), record the commit, lift the fence, prune.
//! 7. On any failure: kill the trial (a process this updater started) and
//!    take the lock again. If the state is still fenced for this run, put
//!    the pointer back, restore the snapshot, record the rollback as final,
//!    lift the fence and start the previous version again. If the fence is
//!    gone (deleted while this waited for the lock), another daemon may
//!    have used the state: the database is kept, the pointer put back, the
//!    update recorded as abandoned, nothing lifted, and the previous
//!    version started again. If any of that fails, the update stays pending
//!    (and, until its final phase is recorded, fenced) for `recover`, and
//!    nothing is started.
//!
//! A fence (`state.sqlite.updating`) names the update, its run token and
//! the install root that set it. It is this run's if the token matches; an
//! update's still pending if the root that set it has that run pending;
//! otherwise (it names no update, being empty or torn, or its root no
//! longer has the run pending) nobody's. An update records itself as
//! pending before it fences and lifts its fence before it clears the
//! record, so the record decides exactly. An update lifts only its own
//! run's fence; a fence nobody owns is lifted only under the database lock
//! (by `apply` before it fences, by `recover`, by `activate`); a pending
//! update's fence is never replaced or lifted by anyone else. A restore
//! happens only while the lock is held and the fence is still this run's,
//! checked after the lock was taken.
//!
//! A fence is lifted only after the update's final phase is recorded, so
//! a fence is never left without a record that says what to do with it.
//!
//! A snapshot belongs to one run of one update: it is taken fresh every
//! time and is discarded once the update is rolled back or aborted, so a
//! retry of the same update id can never restore a stale copy. After a
//! commit it is kept (until the next update) as a manual backup only.
//!
//! The process, clock and disk-space boundaries are behind [`Host`] so every
//! path is tested without real processes; [`SystemHost`] is the real one.
//! Who may use the state (the database lock, the fence, admission) is
//! [`oneiric_install::custody`]; this module decides whose a fence is.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use oneiric_install::custody::{self, CustodyError, DbLock, Fence, Fencing, Role, UpdateFence};
use oneiric_install::launch::{self, DaemonLaunch, TrialLaunch};
use oneiric_install::run::RunToken;
use oneiric_install::trial::{Ready, TrialDir};
use oneiric_install::updater::ApplyReport;
use oneiric_store::StoreError;
use semver::Version;

use self::plan::{LockedEnding, UnderLock};
use crate::check::is_plain_file_name;
use crate::journal::{
    FenceOwner, Journal, JournalError, Phase, Snapshot, UpdatePaths, UpdateRecord, fence_owner,
    still_fenced,
};
use crate::layout::{DAEMON, InstallRoot, LayoutError, Pointer};

mod budget;
mod host;
mod plan;
mod recover;

pub use self::budget::{
    READY_TIMEOUT_BASE, RECOVER_MIN_TRIAL_WAIT, RECOVER_WAIT_MARGIN, SPACE_MARGIN,
    default_ready_timeout, default_trial_wait, space_needed,
};
pub use self::host::{FreeSpace, Host, SystemHost};
pub use self::recover::{RecoverOptions, Recovered, recover};

/// How long a daemon that was told the update is recorded has to exit, at
/// least: it is on its way out, and nothing but this update starts one
/// again.
const TOLD_EXIT_TIMEOUT: Duration = Duration::from_secs(10 * 60);

#[derive(Debug, Clone)]
pub struct ApplyRequest {
    /// Names the snapshot, the trial directory and the records.
    pub update_id: String,
    pub to: Version,
    /// The running daemon, which passed its own PID. `None` if no daemon is
    /// running; then none is restarted on rollback.
    pub old_daemon_pid: Option<u32>,
    /// The daemon's `--state-dir`, as an absolute path (daemons run with
    /// their version directory as working directory, so a relative path
    /// would name another database). The database is `state.sqlite` in it.
    pub state_dir: PathBuf,
    /// The daemon's `--config-dir`, if not the default, as an absolute
    /// path for the same reason.
    pub config_dir: Option<PathBuf>,
    /// The daemon's `--listen`, if not the default.
    pub listen: Option<String>,
    /// How long to wait for the old daemon to exit and release the state;
    /// one that is told through `report` gets ten minutes to exit at least.
    pub exit_timeout: Duration,
    /// How long the trial has to report ready; `None` for
    /// [`default_ready_timeout`] of the database's size.
    pub ready_timeout: Option<Duration>,
    /// Where to write [`ApplyReport::Recorded`] once the update is durably
    /// pending, for the daemon that waits for it before it exits. An
    /// absolute path.
    pub report: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyOutcome {
    Committed {
        daemon_pid: u32,
    },
    RolledBack {
        reason: String,
        restarted_pid: Option<u32>,
    },
    /// Nothing was changed. If the old daemon had already stopped, it was
    /// started again.
    Aborted {
        reason: String,
        restarted_pid: Option<u32>,
    },
    /// The update failed, but its fence was gone by the time the rollback
    /// had the database, so another daemon may have used it since: the
    /// database was kept as it was (not restored), the previous version
    /// made current again and, if one was running, started again.
    Abandoned {
        reason: String,
        restarted_pid: Option<u32>,
    },
}

/// Refusals before anything was changed, and failures to keep records.
#[derive(Debug, thiserror::Error)]
pub enum ApplyError {
    #[error("update id {0:?} must be a plain name")]
    BadId(String),
    #[error(
        "nothing is installed in this root (no {})",
        crate::layout::POINTER_FILE
    )]
    NotInstalled,
    #[error("{0} is already the current version")]
    AlreadyCurrent(Version),
    #[error("update {0} is still in progress; run `oneiric-updater recover` first")]
    InFlight(String),
    #[error("another oneiric-updater is running in this install root")]
    Busy,
    #[error("{} must be an absolute path", .0.display())]
    RelativePath(PathBuf),
    #[error(
        "update {id} could not be rolled back yet ({reason}); it stays pending: run `oneiric-updater recover`"
    )]
    RollbackIncomplete { id: String, reason: String },
    /// The update's final phase is recorded (with `committed`, the new
    /// version is current and its daemon runs), but its fence or records
    /// could not be cleared.
    #[error(
        "update {id} is recorded as {}, but {reason}; it stays pending: run `oneiric-updater recover`",
        if *committed { "committed (the new version runs)" } else { "finished" }
    )]
    Unfinished {
        id: String,
        committed: bool,
        reason: String,
    },
    #[error(
        "update id {0} was already used by the last committed update; give this update a new id"
    )]
    IdUsed(String),
    #[error(
        "a daemon still holds {} (an update's trial gives up on its own once no commit arrives); quit oneiric if it runs, then run `oneiric-updater recover` again",
        .0.display()
    )]
    StateBusy(PathBuf),
    #[error(
        "the state is fenced by update {update} of the install at {}, which is still in progress there; run `oneiric-updater recover --root {}`",
        root.display(),
        root.display()
    )]
    FencedByPending { update: String, root: PathBuf },
    #[error(transparent)]
    Layout(#[from] LayoutError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Custody(#[from] CustodyError),
    #[error("could not encode the update record: {0}")]
    Encode(serde_json::Error),
    #[error("{} is not a valid update record: {source}", path.display())]
    BadRecord {
        path: PathBuf,
        source: serde_json::Error,
    },
    #[error("{action} {}: {source}", path.display())]
    Io {
        action: &'static str,
        path: PathBuf,
        source: io::Error,
    },
}

impl From<JournalError> for ApplyError {
    fn from(err: JournalError) -> Self {
        match err {
            JournalError::Busy => Self::Busy,
            JournalError::BadRecord { path, source } => Self::BadRecord { path, source },
            JournalError::Encode(err) => Self::Encode(err),
            JournalError::FencedByPending { update, root } => {
                Self::FencedByPending { update, root }
            }
            JournalError::Custody(err) => Self::Custody(err),
            JournalError::Layout(err) => Self::Layout(err),
            JournalError::Io {
                action,
                path,
                source,
            } => Self::Io {
                action,
                path,
                source,
            },
        }
    }
}

fn io_err(action: &'static str, path: &Path) -> impl FnOnce(io::Error) -> ApplyError + use<> {
    let path = path.to_owned();
    move |source| ApplyError::Io {
        action,
        path,
        source,
    }
}

/// Apply the staged version `request.to`. See the module docs for the steps.
///
/// `Err` means nothing was changed, a record could not be written, or a
/// rollback could not finish ([`ApplyError::RollbackIncomplete`]: the
/// update stays pending for `recover`). Failures after the old daemon
/// stopped are rolled back and reported as [`ApplyOutcome::RolledBack`].
pub fn apply<H: Host>(
    root: &InstallRoot,
    host: &mut H,
    request: &ApplyRequest,
) -> Result<ApplyOutcome, ApplyError> {
    if !is_plain_file_name(&request.update_id) {
        return Err(ApplyError::BadId(request.update_id.clone()));
    }
    let report = request.report.as_deref();
    for path in [root.path(), request.state_dir.as_path()]
        .into_iter()
        .chain(report)
    {
        if !path.is_absolute() {
            return Err(ApplyError::RelativePath(path.to_owned()));
        }
    }
    // Everything below is decided under the lock, so nothing it reads
    // (the pointer, the records) can change underneath.
    let journal = Journal::open(root)?;
    let pointer = journal.pointer()?.ok_or(ApplyError::NotInstalled)?;
    if pointer.current == request.to {
        return Err(ApplyError::AlreadyCurrent(request.to.clone()));
    }
    root.check_complete(&request.to)?;
    let paths = journal.paths().clone();
    // Only an update that has not changed anything yet may start again.
    if let Some(record) = journal.pending()?
        && (record.id != request.update_id || record.phase != Phase::WaitingForOldDaemon)
    {
        return Err(ApplyError::InFlight(record.id));
    }
    // A committed update's trial directory and snapshot are its own.
    if let Some(last) = journal.last()?
        && last.id == request.update_id
        && last.phase == Phase::Committed
    {
        return Err(ApplyError::IdUsed(last.id));
    }
    for dir in [
        paths.snapshots(),
        paths.trials(),
        paths.logs(),
        request.state_dir.clone(),
    ] {
        std::fs::create_dir_all(&dir).map_err(io_err("creating", &dir))?;
    }
    // Whatever an earlier, finished run of this id left is stale.
    discard_snapshot(&paths, &request.update_id)?;
    remove_dir_if_present(&paths.trial_dir(&request.update_id))?;

    let mut run = Run {
        root,
        paths,
        host,
        request,
        record: UpdateRecord {
            id: request.update_id.clone(),
            from: pointer.current.clone(),
            from_previous: pointer.previous,
            to: request.to.clone(),
            state_db: launch::state_db(&request.state_dir),
            snapshot: Snapshot::NotTaken,
            phase: Phase::WaitingForOldDaemon,
            run: RunToken::random(),
        },
        trial: None,
        ready_timeout: Duration::ZERO,
        journal,
    };
    run.save()?;
    if let Some(report) = &request.report {
        let recorded = ApplyReport::Recorded {
            update_id: request.update_id.clone(),
        };
        // The daemon would never exit: give up now, nothing changed.
        if let Err(err) = recorded.write(report) {
            return run.abort(format!("telling the daemon: {err}"), None);
        }
    }
    run.execute()
}

struct Run<'a, H: Host> {
    root: &'a InstallRoot,
    paths: UpdatePaths,
    host: &'a mut H,
    request: &'a ApplyRequest,
    record: UpdateRecord,
    trial: Option<H::Child>,
    /// How long the trial has to report ready, settled once the database
    /// is locked and its size known.
    ready_timeout: Duration,
    /// Held for the whole run.
    journal: Journal<'a>,
}

impl<H: Host> Run<'_, H> {
    fn execute(&mut self) -> Result<ApplyOutcome, ApplyError> {
        let mut notes = Vec::new();
        if let Some(pid) = self.request.old_daemon_pid {
            let timeout = match self.request.report {
                Some(_) => self.request.exit_timeout.max(TOLD_EXIT_TIMEOUT),
                None => self.request.exit_timeout,
            };
            match self.host.wait_for_exit(pid, timeout) {
                Ok(true) => {}
                Ok(false) => {
                    let reason =
                        format!("the running daemon (pid {pid}) did not exit within {timeout:?}");
                    return self.abort(reason, None);
                }
                // Not proof either way; the state lock decides.
                Err(err) => notes.push(format!("could not wait for daemon pid {pid}: {err}")),
            }
        }
        let lock = match lock_state(
            &mut *self.host,
            &self.record.state_db,
            self.request.exit_timeout,
        ) {
            Ok(lock) => lock,
            Err(reason) => {
                notes.push(reason);
                return self.abort(notes.join("; "), None);
            }
        };
        // The fence goes up before anything is recorded about a snapshot:
        // `recover` restores a snapshot only over a state this update
        // fenced, because only then can no other daemon have used it since.
        if let Err(reason) = self.claim_fence(&lock) {
            return self.abort(reason, Some(lock));
        }
        let prepared = self
            .check_space(&lock)
            .and_then(|()| self.take_snapshot(&lock));
        if let Err(reason) = prepared {
            return self.abort(reason, Some(lock));
        }
        self.ready_timeout = self
            .request
            .ready_timeout
            .unwrap_or_else(|| default_ready_timeout(oneiric_store::footprint(lock.db())));
        self.record.phase = Phase::Snapshotted;
        self.save()?;
        drop(lock);

        let ready = match self.start_trial() {
            Ok(ready) => ready,
            Err(reason) => return self.roll_back(reason),
        };
        if let Err(reason) = self.commit() {
            return self.roll_back(reason);
        }
        if let Some(child) = self.trial.take() {
            self.host.detach(child);
        }
        // Final before the fence comes down, so a fence is never left
        // without a record that says what to do with it.
        self.record.phase = Phase::Committed;
        self.save()?;
        self.lift_fence()?;
        self.finish(Phase::Committed)?;
        self.clean_up_after_commit();
        Ok(ApplyOutcome::Committed {
            daemon_pid: ready.pid,
        })
    }

    /// Fence the state for this run, holding the database lock. A fence
    /// no update owns any more is lifted first; the fence of an update
    /// still pending (in this install root or another) is left alone, and
    /// this update does not go ahead.
    fn claim_fence(&self, lock: &DbLock) -> Result<(), String> {
        let found = lock
            .fence()
            .map_err(|err| format!("reading the update fence: {err}"))?;
        if let Some(found) = found {
            match fence_owner(&found, Some(&self.record)) {
                FenceOwner::ThisRun => {}
                FenceOwner::Nobody => {
                    lock.lift(&found)
                        .map_err(|err| format!("lifting a fence no update owns: {err}"))?;
                }
                FenceOwner::Pending => {
                    return Err(format!(
                        "the state is fenced by {found}, which is still in progress there"
                    ));
                }
            }
        }
        let fence = UpdateFence {
            update_id: self.record.id.clone(),
            run: self.record.run.clone(),
            root: self.root.path().to_owned(),
        };
        lock.raise(&fence)
            .map_err(|err| format!("fencing the database: {err}"))
    }

    /// Refuse to start unless the snapshot and, later, the restore's
    /// staging copy next to the database both fit (see [`space_needed`]).
    fn check_space(&self, lock: &DbLock) -> Result<(), String> {
        let snapshots = self.paths.snapshots();
        let state_dir = self.request.state_dir.clone();
        let mut free = Vec::new();
        for dir in [&snapshots, &state_dir] {
            match self.host.available_space(dir) {
                Ok(Some(space)) => free.push(space),
                // The platform cannot tell; nothing to check.
                Ok(None) => return Ok(()),
                Err(err) => {
                    return Err(format!(
                        "could not measure free space in {}: {err}",
                        dir.display()
                    ));
                }
            }
        }
        let [snapshot_space, state_space] = [&free[0], &free[1]];
        let footprint = oneiric_store::footprint(lock.db());
        let checks = if snapshot_space.volume == state_space.volume {
            vec![(&state_dir, state_space, space_needed(footprint, true))]
        } else {
            let needed = space_needed(footprint, false);
            vec![
                (&snapshots, snapshot_space, needed),
                (&state_dir, state_space, needed),
            ]
        };
        for (dir, space, needed) in checks {
            if space.bytes < needed {
                return Err(format!(
                    "not enough free space in {}: {} bytes free, the update needs {needed}",
                    dir.display(),
                    space.bytes
                ));
            }
        }
        Ok(())
    }

    fn take_snapshot(&mut self, lock: &DbLock) -> Result<(), String> {
        if !lock.db().exists() {
            self.record.snapshot = Snapshot::NoDatabase;
            return Ok(());
        }
        let path = self.paths.snapshot(&self.record.id);
        oneiric_store::snapshot(lock, &path).map_err(|err| format!("snapshot failed: {err}"))?;
        self.record.snapshot = Snapshot::Taken { path };
        Ok(())
    }

    /// How to start `version`'s daemon on the request's state, logging to
    /// its log under `updates\logs\`: the trial of this run with `trial`, a
    /// normal daemon without.
    fn launch(&self, version: &Version, trial: Option<TrialLaunch>) -> DaemonLaunch {
        DaemonLaunch {
            state_dir: self.request.state_dir.clone(),
            config_dir: self.request.config_dir.clone(),
            listen: self.request.listen.clone(),
            log_file: Some(self.paths.log(version)),
            trial,
        }
    }

    fn trial_dir(&self) -> TrialDir {
        TrialDir::new(self.paths.trial_dir(&self.record.id))
    }

    fn start_trial(&mut self) -> Result<Ready, String> {
        let trial_dir = self.trial_dir();
        let dir = trial_dir.path();
        let _ = std::fs::remove_dir_all(dir);
        std::fs::create_dir_all(dir).map_err(|err| format!("creating {}: {err}", dir.display()))?;
        let trial = TrialLaunch {
            dir: dir.to_owned(),
            update_id: self.record.id.clone(),
            run: self.record.run.clone(),
        };
        let launch = self.launch(&self.record.to, Some(trial));
        let program = self.root.program(&self.record.to, DAEMON);
        let log = self.paths.log(&self.record.to);
        let child = self
            .host
            .spawn_daemon(&program, &launch)
            .map_err(|err| format!("starting {}: {err}", program.display()))?;
        let pid = self.host.pid(&child);
        self.trial = Some(child);
        self.record.phase = Phase::Trial { pid };
        self.save().map_err(|err| err.to_string())?;

        let ready_timeout = self.ready_timeout;
        let deadline = self.host.now() + ready_timeout;
        loop {
            if let Some(ready) = trial_dir.ready()
                && ready.pid == pid
            {
                return Ok(ready);
            }
            let Some(child) = self.trial.as_mut() else {
                return Err("trial daemon handle lost".into());
            };
            match self.host.has_exited(child) {
                Ok(true) => {
                    return Err(format!(
                        "the new daemon (pid {pid}) exited before it was ready; see {}",
                        log.display()
                    ));
                }
                Ok(false) => {}
                Err(err) => return Err(format!("checking the new daemon: {err}")),
            }
            if self.host.now() >= deadline {
                return Err(format!(
                    "the new daemon (pid {pid}) was not ready within {ready_timeout:?}"
                ));
            }
            self.host.sleep(Duration::from_millis(50));
        }
    }

    /// Point at the new version, then release the trial's gate. If the gate
    /// cannot be released, the pointer is put back.
    fn commit(&mut self) -> Result<(), String> {
        let pointer = Pointer {
            current: self.record.to.clone(),
            previous: Some(self.record.from.clone()),
        };
        self.root
            .write_pointer(&pointer)
            .map_err(|err| format!("switching the version pointer: {err}"))?;
        if let Err(err) = self.trial_dir().commit(&self.record.run) {
            let restore = put_pointer_back(self.root, &self.record);
            return Err(match restore {
                Ok(()) => format!("releasing the new daemon: {err}"),
                Err(again) => format!(
                    "releasing the new daemon: {err}; restoring the pointer also failed: {again}"
                ),
            });
        }
        Ok(())
    }

    /// Nothing was changed. Record that, lift this update's fence, then
    /// start the old daemon again if it had stopped for this update (it had
    /// if `lock`, the database lock, was taken).
    fn abort(&mut self, reason: String, lock: Option<DbLock>) -> Result<ApplyOutcome, ApplyError> {
        let mut reason = reason;
        discard_snapshot(&self.paths, &self.record.id)?;
        self.record.snapshot = Snapshot::NotTaken;
        self.record.phase = Phase::Aborted {
            reason: reason.clone(),
        };
        self.save()?;
        let restart = lock.is_some();
        match &lock {
            // This run's fence, or, with the database lock held, one an
            // earlier, crashed run of the same id left (no record names that
            // run any more): either way, nothing was changed under it. Any
            // other update's fence is not this one's.
            Some(lock) => self.lift_fence_under(lock, |fence, owner| {
                owner == FenceOwner::ThisRun
                    || (owner == FenceOwner::Nobody && fence.update_id() == Some(&*self.record.id))
            })?,
            // Without the lock no fence of this run was raised; only this
            // run's own could be lifted. An orphan waits for the next
            // holder of the lock.
            None => self.lift_fence()?,
        }
        drop(lock);
        let restarted_pid = if restart {
            self.restart_old(&mut reason)
        } else {
            None
        };
        self.finish(Phase::Aborted {
            reason: reason.clone(),
        })?;
        Ok(ApplyOutcome::Aborted {
            reason,
            restarted_pid,
        })
    }

    /// Put everything back. Anything that cannot be put back leaves the
    /// update pending and fenced for `recover`, and starts nothing.
    fn roll_back(&mut self, reason: String) -> Result<ApplyOutcome, ApplyError> {
        let mut reason = reason;
        if let Some(child) = self.trial.take()
            && let Err(err) = self.host.kill(child)
        {
            reason.push_str(&format!("; killing the trial failed: {err}"));
        }
        let incomplete = |id: &str, why: String| ApplyError::RollbackIncomplete {
            id: id.to_owned(),
            reason: why,
        };
        let lock = lock_state(
            &mut *self.host,
            &self.record.state_db,
            self.request.exit_timeout,
        )
        .map_err(|why| incomplete(&self.record.id, format!("{reason}; {why}")))?;
        // The fence may have gone while this waited for the lock (deleted
        // by hand); then another daemon may have used the state since, and
        // restoring the snapshot would throw that work away.
        let found = UnderLock {
            still_fenced: still_fenced(&self.record),
            abandon_asked: false,
        };
        match plan::under_lock(found) {
            LockedEnding::Abandon(_) => return self.abandon(reason, lock),
            LockedEnding::Restore => {}
        }
        if let Err(err) = put_pointer_back(self.root, &self.record) {
            return Err(incomplete(
                &self.record.id,
                format!("{reason}; restoring the version pointer failed: {err}"),
            ));
        }
        if let Err(err) = restore_state(&lock, &self.record.snapshot) {
            return Err(incomplete(
                &self.record.id,
                format!("{reason}; restoring state failed: {err}"),
            ));
        }
        // Final before anything else runs on the restored state, so a
        // later `recover` never restores it again.
        self.record.phase = Phase::RolledBack {
            reason: reason.clone(),
        };
        self.save()?;
        self.lift_fence()?;
        drop(lock);
        let restarted_pid = self.restart_old(&mut reason);
        discard_snapshot(&self.paths, &self.record.id)?;
        self.finish(Phase::RolledBack {
            reason: reason.clone(),
        })?;
        Ok(ApplyOutcome::RolledBack {
            reason,
            restarted_pid,
        })
    }

    /// The rollback found the state no longer fenced for this run once it
    /// had the database: keep the database, put the pointer back, record
    /// the update as abandoned (its snapshot stays, as a manual backup),
    /// and start the old daemon again. Nothing is restored or lifted.
    fn abandon(&mut self, reason: String, lock: DbLock) -> Result<ApplyOutcome, ApplyError> {
        let mut reason = format!("{reason}; {}", plan::ROLLBACK_FENCE_GONE);
        if let Err(err) = put_pointer_back(self.root, &self.record) {
            return Err(ApplyError::RollbackIncomplete {
                id: self.record.id.clone(),
                reason: format!("{reason}; restoring the version pointer failed: {err}"),
            });
        }
        self.record.phase = Phase::Abandoned {
            reason: reason.clone(),
        };
        self.save()?;
        drop(lock);
        let restarted_pid = self.restart_old(&mut reason);
        self.finish(Phase::Abandoned {
            reason: reason.clone(),
        })?;
        Ok(ApplyOutcome::Abandoned {
            reason,
            restarted_pid,
        })
    }

    /// Lift this run's fence once its final phase is recorded. If that
    /// fails, the record stays in `pending.json` and `recover` lifts it.
    fn lift_fence(&self) -> Result<(), ApplyError> {
        let record = &self.record;
        custody::lift_own(&record.state_db, &record.id, &record.run)
            .map(drop)
            .map_err(|err| unfinished(record, &err))
    }

    /// With the database lock held, lift the fence if `lift` says so.
    fn lift_fence_under(
        &self,
        lock: &DbLock,
        lift: impl FnOnce(&Fence, FenceOwner) -> bool,
    ) -> Result<(), ApplyError> {
        let record = &self.record;
        let lifted = match lock.fence() {
            Ok(Some(fence)) if lift(&fence, fence_owner(&fence, Some(record))) => {
                lock.lift(&fence).map(drop)
            }
            Ok(_) => Ok(()),
            Err(err) => Err(err),
        };
        lifted.map_err(|err| unfinished(record, &err))
    }

    /// Start the old version's daemon again, if one was running.
    fn restart_old(&mut self, reason: &mut String) -> Option<u32> {
        self.request.old_daemon_pid?;
        let program = self.root.program(&self.record.from, DAEMON);
        let launch = self.launch(&self.record.from, None);
        match self.host.spawn_daemon(&program, &launch) {
            Ok(child) => {
                let pid = self.host.pid(&child);
                self.host.detach(child);
                Some(pid)
            }
            Err(err) => {
                reason.push_str(&format!("; restarting {} failed: {err}", self.record.from));
                None
            }
        }
    }

    fn save(&self) -> Result<(), ApplyError> {
        Ok(self.journal.save(&self.record)?)
    }

    /// Record the final phase and move the record out of `pending.json`.
    fn finish(&mut self, phase: Phase) -> Result<(), ApplyError> {
        self.record.phase = phase;
        Ok(self.journal.finish(&self.record)?)
    }

    /// Best effort: drop versions, snapshots and trial directories that no
    /// longer matter. The new version, the previous one, any newer staged
    /// version and this update's snapshot (a manual backup until the next
    /// update) stay.
    fn clean_up_after_commit(&self) {
        let _ = self.journal.prune(&[]);
        let keep_snapshot = self.paths.snapshot(&self.record.id);
        remove_entries_except(&self.paths.snapshots(), &keep_snapshot);
        remove_entries_except(&self.paths.trials(), &self.paths.trial_dir(&self.record.id));
    }
}

/// Take the database lock as the updater, waiting up to `timeout` for its
/// holder (a daemon that is shutting down, a trial that is giving up) to
/// let go.
fn lock_state<H: Host>(host: &mut H, db: &Path, timeout: Duration) -> Result<DbLock, String> {
    match custody::admit(db, Role::Updater { patience: timeout }, host) {
        Ok(lock) => Ok(lock),
        Err(CustodyError::Locked(_)) => Err(format!(
            "{} is still in use by a daemon after {timeout:?}",
            db.display()
        )),
        Err(err) => Err(format!("locking the state: {err}")),
    }
}

fn restore_state(lock: &DbLock, snapshot: &Snapshot) -> Result<(), StoreError> {
    match snapshot {
        Snapshot::NotTaken => Ok(()),
        Snapshot::NoDatabase => oneiric_store::remove(lock),
        Snapshot::Taken { path } => oneiric_store::restore(lock, path),
    }
}

/// Point back at the versions `record`'s update started from, if the
/// pointer still names the update's target; a pointer someone else changed
/// since is left alone. (While an update holds the updater lock, nobody
/// else changes it.)
fn put_pointer_back(root: &InstallRoot, record: &UpdateRecord) -> Result<(), LayoutError> {
    if let Some(pointer) = root.read_pointer()?
        && pointer.current == record.to
    {
        root.write_pointer(&Pointer {
            current: record.from.clone(),
            previous: record.from_previous.clone(),
        })?;
    }
    Ok(())
}

/// The record's final phase is recorded, but its fence could not be lifted.
fn unfinished(record: &UpdateRecord, err: &CustodyError) -> ApplyError {
    ApplyError::Unfinished {
        id: record.id.clone(),
        committed: record.phase == Phase::Committed,
        reason: format!("its update fence could not be lifted: {err}"),
    }
}

/// Remove this update's snapshot and any partial copy of it.
fn discard_snapshot(paths: &UpdatePaths, id: &str) -> Result<(), ApplyError> {
    let snapshot = paths.snapshot(id);
    let mut partial = snapshot.as_os_str().to_owned();
    partial.push(".partial");
    for path in [snapshot, PathBuf::from(partial)] {
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(io_err("removing", &path)(err)),
        }
    }
    Ok(())
}

fn remove_dir_if_present(path: &Path) -> Result<(), ApplyError> {
    match std::fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(io_err("removing", path)(err)),
    }
}

/// Whether this run of the update released its trial: the commit file
/// exists and holds this run's token (a file a run of a reused id left
/// behind holds another).
fn committed_by_this_run(paths: &UpdatePaths, record: &UpdateRecord) -> bool {
    TrialDir::new(paths.trial_dir(&record.id)).is_committed(&record.run)
}

fn remove_entries_except(dir: &Path, keep: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if path == keep {
            continue;
        }
        let _ = if path.is_dir() {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
    }
}

#[cfg(test)]
mod tests;
