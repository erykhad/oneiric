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
//!    id left behind is trusted.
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

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use oneiric_install::custody::{
    self, CustodyError, DbLock, Fence, RealTime, Role, UpdateFence, Wait,
};
pub use oneiric_install::{COMMIT_FILE, READY_FILE, Ready};
use oneiric_store::StoreError;
use semver::Version;
use serde::{Deserialize, Serialize};

use self::plan::{Because, Ending, Found, Locked};
use crate::check::is_plain_file_name;
use crate::layout::{DAEMON, InstallRoot, LayoutError, Pointer, write_atomic};

/// Room a snapshot (and later the restore copy) needs beyond the database's
/// own size, so an update never fills a disk to the last byte.
pub const SPACE_MARGIN: u64 = 64 * 1024 * 1024;

/// How the updater starts, watches and stops processes, tells time (its
/// [`Wait`] clock, which waits for the database lock too) and measures
/// free space.
pub trait Host: Wait {
    type Child;
    /// Wait for a process this updater did not start. `true` if it exited.
    fn wait_for_exit(&mut self, pid: u32, timeout: Duration) -> io::Result<bool>;
    /// Start `oneiricd`. It must write its own log to `log` and inherit
    /// nothing from the updater.
    fn spawn_daemon(
        &mut self,
        program: &Path,
        args: &[OsString],
        log: &Path,
    ) -> io::Result<Self::Child>;
    fn pid(&self, child: &Self::Child) -> u32;
    fn has_exited(&mut self, child: &mut Self::Child) -> io::Result<bool>;
    /// Kill a child this updater started, and wait until it is gone.
    fn kill(&mut self, child: Self::Child) -> io::Result<()>;
    /// Leave a child running after the updater exits.
    fn detach(&mut self, child: Self::Child);
    /// Bytes free for this user on the volume holding `dir`, and which
    /// volume that is; `None` where the platform cannot tell.
    fn available_space(&self, dir: &Path) -> io::Result<Option<FreeSpace>>;
    /// Bytes the database at `db` occupies (main file and WAL), as
    /// [`oneiric_store::footprint`] measures them.
    fn state_footprint(&self, db: &Path) -> u64;
}

/// Free space on one volume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FreeSpace {
    pub bytes: u64,
    /// The volume's root (e.g. `C:\`); two directories with the same one
    /// share their free space.
    pub volume: PathBuf,
}

/// Real processes through `oneiric-process`, the real clock and disk.
#[derive(Debug, Default)]
pub struct SystemHost;

impl Host for SystemHost {
    type Child = oneiric_process::Child;

    fn wait_for_exit(&mut self, pid: u32, timeout: Duration) -> io::Result<bool> {
        oneiric_process::wait_for_exit(pid, timeout)
    }

    fn spawn_daemon(
        &mut self,
        program: &Path,
        args: &[OsString],
        log: &Path,
    ) -> io::Result<Self::Child> {
        let dir = program.parent().unwrap_or(program);
        let child = oneiric_process::Spawn::daemon(program)
            .args(args)
            .arg("--log-file")
            .arg(log)
            .current_dir(dir)
            .start()?;
        if child.stayed_in_callers_job() {
            eprintln!(
                "oneiric-updater: warning: {} (pid {}) runs inside this updater's job object, \
                 which does not allow breakaway; it stops if that job is closed with \
                 kill-on-close",
                program.display(),
                child.pid()
            );
        }
        Ok(child)
    }

    fn pid(&self, child: &Self::Child) -> u32 {
        child.pid()
    }

    fn has_exited(&mut self, child: &mut Self::Child) -> io::Result<bool> {
        child.has_exited()
    }

    fn kill(&mut self, child: Self::Child) -> io::Result<()> {
        child.kill()
    }

    fn detach(&mut self, child: Self::Child) {
        child.detach();
    }

    fn available_space(&self, dir: &Path) -> io::Result<Option<FreeSpace>> {
        crate::disk::available_space(dir)
    }

    fn state_footprint(&self, db: &Path) -> u64 {
        oneiric_store::footprint(db)
    }
}

impl Wait for SystemHost {
    fn now(&self) -> Instant {
        RealTime.now()
    }

    fn sleep(&mut self, duration: Duration) {
        RealTime.sleep(duration);
    }
}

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
    /// The daemon's `--listen`, if not the default.
    pub listen: Option<String>,
    /// How long to wait for the old daemon to exit and release the state.
    pub exit_timeout: Duration,
    /// How long the trial has to report ready; `None` for
    /// [`default_ready_timeout`] of the database's size.
    pub ready_timeout: Option<Duration>,
}

/// The durable record of one update, in `updates\pending.json` while it runs
/// and `updates\last-update.json` once it has finished.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateRecord {
    pub id: String,
    pub from: Version,
    /// The previous version before this update, to put back on rollback.
    #[serde(default)]
    pub from_previous: Option<Version>,
    pub to: Version,
    pub state_db: PathBuf,
    #[serde(default)]
    pub snapshot: Snapshot,
    pub phase: Phase,
    /// A random token for this run of the update. The `commit` file the
    /// updater writes holds it, so `recover` never trusts a commit file
    /// that an earlier run (of a reused id) left behind.
    #[serde(default)]
    pub run: String,
}

/// What this update's copy of the database is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Snapshot {
    /// None taken yet: a rollback must leave the database alone.
    #[default]
    NotTaken,
    /// There was no database before the update: a rollback removes the one
    /// the trial created.
    NoDatabase,
    /// A complete copy, checked before it was recorded.
    Taken { path: PathBuf },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum Phase {
    WaitingForOldDaemon,
    Snapshotted,
    Trial {
        pid: u32,
    },
    Committed,
    /// Something failed after the old daemon stopped; state was restored.
    /// Recorded before the old daemon is started again, so recovery never
    /// restores twice.
    RolledBack {
        reason: String,
    },
    /// Nothing was changed.
    Aborted {
        reason: String,
    },
    /// Given up without restoring the snapshot: the database was kept as it
    /// was, because a daemon other than the trial may have used it since,
    /// or because the user asked (`recover --abandon`).
    Abandoned {
        reason: String,
    },
}

impl Phase {
    pub fn is_final(&self) -> bool {
        matches!(
            self,
            Self::Committed
                | Self::RolledBack { .. }
                | Self::Aborted { .. }
                | Self::Abandoned { .. }
        )
    }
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

fn io_err(action: &'static str, path: &Path) -> impl FnOnce(io::Error) -> ApplyError + use<> {
    let path = path.to_owned();
    move |source| ApplyError::Io {
        action,
        path,
        source,
    }
}

/// Paths the updater keeps under `updates\`.
#[derive(Debug, Clone)]
pub struct UpdatePaths {
    updates: PathBuf,
    pending: PathBuf,
}

impl UpdatePaths {
    pub fn new(root: &InstallRoot) -> Self {
        Self {
            updates: root.updates_dir(),
            pending: root.pending_record_path(),
        }
    }

    /// Held by `apply` and `recover` for their whole run.
    pub fn lock(&self) -> PathBuf {
        self.updates.join("update.lock")
    }

    pub fn pending(&self) -> PathBuf {
        self.pending.clone()
    }

    pub fn last(&self) -> PathBuf {
        self.updates.join("last-update.json")
    }

    pub fn snapshots(&self) -> PathBuf {
        self.updates.join("snapshots")
    }

    pub fn snapshot(&self, id: &str) -> PathBuf {
        self.snapshots().join(format!("{id}.sqlite"))
    }

    pub fn trials(&self) -> PathBuf {
        self.updates.join("trials")
    }

    pub fn trial_dir(&self, id: &str) -> PathBuf {
        self.trials().join(id)
    }

    pub fn log(&self, version: &Version) -> PathBuf {
        self.updates
            .join("logs")
            .join(format!("oneiricd-{version}.log"))
    }
}

/// The exclusive right to change this install root's update state, held by
/// `apply` and `recover` (and `activate`) while they run. An OS file lock:
/// released if the holder dies.
#[derive(Debug)]
pub struct UpdaterLock {
    _file: std::fs::File,
}

impl UpdaterLock {
    /// Take the lock or fail with [`ApplyError::Busy`] at once.
    pub fn acquire(root: &InstallRoot) -> Result<Self, ApplyError> {
        let paths = UpdatePaths::new(root);
        std::fs::create_dir_all(&paths.updates).map_err(io_err("creating", &paths.updates))?;
        let path = paths.lock();
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(io_err("opening", &path))?;
        match file.try_lock() {
            Ok(()) => Ok(Self { _file: file }),
            Err(std::fs::TryLockError::WouldBlock) => Err(ApplyError::Busy),
            Err(std::fs::TryLockError::Error(err)) => Err(io_err("locking", &path)(err)),
        }
    }
}

/// The record of the update in progress, if any.
pub fn pending(root: &InstallRoot) -> Result<Option<UpdateRecord>, ApplyError> {
    read_record(&UpdatePaths::new(root).pending())
}

/// The record of the last finished update, if any. The daemon reads it to
/// report the result and to avoid retrying a version that rolled back.
pub fn last_update(root: &InstallRoot) -> Result<Option<UpdateRecord>, ApplyError> {
    read_record(&UpdatePaths::new(root).last())
}

fn read_record(path: &Path) -> Result<Option<UpdateRecord>, ApplyError> {
    match std::fs::read(path) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(|source| ApplyError::BadRecord {
                    path: path.to_owned(),
                    source,
                })
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(io_err("reading", path)(err)),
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
    for path in [root.path(), request.state_dir.as_path()] {
        if !path.is_absolute() {
            return Err(ApplyError::RelativePath(path.to_owned()));
        }
    }
    // Everything below is decided under the lock, so nothing it reads
    // (the pointer, the records) can change underneath.
    let lock = UpdaterLock::acquire(root)?;
    let pointer = root.read_pointer()?.ok_or(ApplyError::NotInstalled)?;
    if pointer.current == request.to {
        return Err(ApplyError::AlreadyCurrent(request.to.clone()));
    }
    root.check_complete(&request.to)?;
    let paths = UpdatePaths::new(root);
    // Only an update that has not changed anything yet may start again.
    if let Some(record) = read_record(&paths.pending())?
        && (record.id != request.update_id || record.phase != Phase::WaitingForOldDaemon)
    {
        return Err(ApplyError::InFlight(record.id));
    }
    // A committed update's trial directory and snapshot are its own.
    if let Some(last) = read_record(&paths.last())?
        && last.id == request.update_id
        && last.phase == Phase::Committed
    {
        return Err(ApplyError::IdUsed(last.id));
    }
    for dir in [
        paths.snapshots(),
        paths.trials(),
        paths.updates.join("logs"),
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
            state_db: request.state_dir.join("state.sqlite"),
            snapshot: Snapshot::NotTaken,
            phase: Phase::WaitingForOldDaemon,
            run: crate::layout::random_id(),
        },
        trial: None,
        ready_timeout: Duration::ZERO,
        _lock: lock,
    };
    run.save()?;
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
    _lock: UpdaterLock,
}

impl<H: Host> Run<'_, H> {
    fn execute(&mut self) -> Result<ApplyOutcome, ApplyError> {
        let mut notes = Vec::new();
        if let Some(pid) = self.request.old_daemon_pid {
            match self.host.wait_for_exit(pid, self.request.exit_timeout) {
                Ok(true) => {}
                Ok(false) => {
                    let reason = format!(
                        "the running daemon (pid {pid}) did not exit within {:?}",
                        self.request.exit_timeout
                    );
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

    fn daemon_args(&self) -> Vec<OsString> {
        daemon_args(&self.request.state_dir, self.request.listen.as_deref())
    }

    fn start_trial(&mut self) -> Result<Ready, String> {
        let trial_dir = self.paths.trial_dir(&self.record.id);
        let _ = std::fs::remove_dir_all(&trial_dir);
        std::fs::create_dir_all(&trial_dir)
            .map_err(|err| format!("creating {}: {err}", trial_dir.display()))?;
        let mut args = self.daemon_args();
        args.push("--trial-dir".into());
        args.push(trial_dir.clone().into());
        args.push("--update-id".into());
        args.push(self.record.id.clone().into());
        let program = self.root.program(&self.record.to, DAEMON);
        let log = self.paths.log(&self.record.to);
        let child = self
            .host
            .spawn_daemon(&program, &args, &log)
            .map_err(|err| format!("starting {}: {err}", program.display()))?;
        let pid = self.host.pid(&child);
        self.trial = Some(child);
        self.record.phase = Phase::Trial { pid };
        self.save().map_err(|err| err.to_string())?;

        let ready_path = trial_dir.join(READY_FILE);
        let ready_timeout = self.ready_timeout;
        let deadline = self.host.now() + ready_timeout;
        loop {
            if let Some(ready) = read_ready(&ready_path)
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
        let commit = self.paths.trial_dir(&self.record.id).join(COMMIT_FILE);
        if let Err(err) = write_atomic(&commit, self.record.run.as_bytes()) {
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
        match plan::under_lock(still_fenced(&self.record), false) {
            Locked::Abandon(_) => return self.abandon(reason, lock),
            Locked::Restore => {}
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
        let mut reason = format!(
            "{reason}; the update's fence was gone once the rollback had the database, so \
             another daemon may have used it since: the database was kept as it was"
        );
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
        let args = self.daemon_args();
        let log = self.paths.log(&self.record.from);
        match self.host.spawn_daemon(&program, &args, &log) {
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
        save_record(&self.paths.pending(), &self.record)
    }

    /// Record the final phase and move the record out of `pending.json`.
    fn finish(&mut self, phase: Phase) -> Result<(), ApplyError> {
        self.record.phase = phase;
        finish_record(&self.paths, &self.record)
    }

    /// Best effort: drop versions, snapshots and trial directories that no
    /// longer matter. The new version, the previous one, any newer staged
    /// version and this update's snapshot (a manual backup until the next
    /// update) stay.
    fn clean_up_after_commit(&self) {
        let _ = self.root.prune(&[]);
        let keep_snapshot = self.paths.snapshot(&self.record.id);
        remove_entries_except(&self.paths.snapshots(), &keep_snapshot);
        remove_entries_except(&self.paths.trials(), &self.paths.trial_dir(&self.record.id));
    }
}

/// How long a trial always has to report ready, whatever the database's
/// size.
pub const READY_TIMEOUT_BASE: Duration = Duration::from_secs(60);

/// How long a trial has to report ready when the request names no limit,
/// for a database of `footprint` bytes (main file and WAL, measured under
/// the database lock before the snapshot): [`READY_TIMEOUT_BASE`] plus one
/// second per MiB. The trial reports ready only after it has replayed the
/// whole event log, which takes longer the larger the log is. One second
/// per MiB is a generous allowance, so a healthy trial is not cut short,
/// while one that hangs is still rolled back in bounded time.
pub fn default_ready_timeout(footprint: u64) -> Duration {
    const MIB: u64 = 1024 * 1024;
    READY_TIMEOUT_BASE.saturating_add(Duration::from_secs(footprint / MIB))
}

/// The least [`default_trial_wait`] gives, however small the database.
pub const RECOVER_MIN_TRIAL_WAIT: Duration = Duration::from_secs(900);

/// What [`default_trial_wait`] adds to a trial's longest life, for its
/// start-up and the gap between the updater's death and `recover`'s
/// measurement.
pub const RECOVER_WAIT_MARGIN: Duration = Duration::from_secs(60);

/// How long `recover` waits by default for a trial still running on a
/// database of `footprint` bytes (main file and WAL, as
/// [`Host::state_footprint`] measures them) to give up: as long as a
/// healthy trial can live, which is its wait for the database lock
/// ([`oneiric_install::TRIAL_LOCK_PATIENCE`]), the time `apply` gives it
/// to get ready ([`default_ready_timeout`], which grows with the
/// database), and its wait for a commit
/// ([`oneiric_install::TRIAL_COMMIT_TIMEOUT`]), plus
/// [`RECOVER_WAIT_MARGIN`]; at least [`RECOVER_MIN_TRIAL_WAIT`]. A trial
/// that hangs longer than that is not healthy: `recover` then refuses
/// (the state is busy) rather than restore under it.
pub fn default_trial_wait(footprint: u64) -> Duration {
    oneiric_install::TRIAL_LOCK_PATIENCE
        .saturating_add(default_ready_timeout(footprint))
        .saturating_add(oneiric_install::TRIAL_COMMIT_TIMEOUT)
        .saturating_add(RECOVER_WAIT_MARGIN)
        .max(RECOVER_MIN_TRIAL_WAIT)
}

/// Free bytes an update needs for a database of `footprint` bytes: a
/// snapshot in `snapshots\` and, if it rolls back, a staging copy next to
/// the database, each as large as the database, plus [`SPACE_MARGIN`] for
/// the trial's own growth. On one volume both copies count against the
/// same free space; on two, each volume needs room for one copy.
pub fn space_needed(footprint: u64, same_volume: bool) -> u64 {
    let copies = if same_volume { 2 } else { 1 };
    footprint
        .saturating_mul(copies)
        .saturating_add(SPACE_MARGIN)
}

fn daemon_args(state_dir: &Path, listen: Option<&str>) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec!["--state-dir".into(), state_dir.into()];
    if let Some(listen) = listen {
        args.push("--listen".into());
        args.push(listen.into());
    }
    args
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
    !record.run.is_empty()
        && std::fs::read(paths.trial_dir(&record.id).join(COMMIT_FILE))
            .is_ok_and(|token| token == record.run.as_bytes())
}

fn save_record(path: &Path, record: &UpdateRecord) -> Result<(), ApplyError> {
    let json = serde_json::to_vec_pretty(record).unwrap_or_default();
    write_atomic(path, &json).map_err(ApplyError::from)
}

fn finish_record(paths: &UpdatePaths, record: &UpdateRecord) -> Result<(), ApplyError> {
    save_record(&paths.last(), record)?;
    match std::fs::remove_file(paths.pending()) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(io_err("removing", &paths.pending())(err)),
    }
}

fn read_ready(path: &Path) -> Option<Ready> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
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
    let paths = UpdatePaths::new(root);
    let _lock = UpdaterLock::acquire(root)?;
    let Some(mut record) = read_record(&paths.pending())? else {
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
            match plan::under_lock(still_fenced(&record), options.abandon) {
                Locked::Abandon(Because::FenceGone) => {
                    record.phase = Phase::Abandoned {
                        reason: "the updater stopped mid-update, and the state's fence was gone \
                                 once recover had the database, so another daemon may have used \
                                 it since; the database was kept as it was"
                            .into(),
                    };
                }
                Locked::Abandon(Because::Asked) => {
                    record.phase = Phase::Abandoned {
                        reason: "abandoned with `recover --abandon`; the database was kept as it \
                                 was"
                        .into(),
                    };
                }
                Locked::Restore => {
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
                        reason: "the updater stopped mid-update".into(),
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
    save_record(&paths.pending(), &record)?;
    lift_finished_fence(&record, state_lock.as_ref())?;
    drop(state_lock);
    finish_record(&paths, &record)?;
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

/// Whether, with the database lock held, the state is still fenced for
/// `record`'s run, so no daemon but its trial can have used it since the
/// fence went up. A fence that cannot be read counts: a daemon that cannot
/// read the fence refuses to start, and no update can fence over it.
fn still_fenced(record: &UpdateRecord) -> bool {
    matches!(
        fence_on(&record.state_db, Some(record)),
        Ok(Some((_, FenceOwner::ThisRun))) | Err(_)
    )
}

/// Whose a fence on the state is, as far as an updater may act on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FenceOwner {
    /// The run of the update in hand set it.
    ThisRun,
    /// No update needs it any more: it names no update, or the install
    /// root that set it has that run of that update pending no longer (it
    /// finished, a later run of the same id replaced it, or the records
    /// are gone).
    Nobody,
    /// An update still pending in the install root that set it, this one
    /// or another (two install roots can share the per-user state).
    Pending,
}

/// Whose `fence` is, seen from `record` (the update in hand, if any). An
/// update records itself as pending before it fences and lifts its fence
/// before it clears the record, so a fence whose root has its run pending
/// is still needed; one whose root does not is an orphan.
fn fence_owner(fence: &Fence, record: Option<&UpdateRecord>) -> FenceOwner {
    let Fence::Update(fence) = fence else {
        return FenceOwner::Nobody;
    };
    if let Some(record) = record
        && !record.run.is_empty()
        && fence.update_id == record.id
        && fence.run == record.run
    {
        return FenceOwner::ThisRun;
    }
    if !fence.root.is_absolute() {
        return FenceOwner::Nobody;
    }
    match pending(&InstallRoot::new(&fence.root)) {
        Ok(Some(pending)) if pending.id == fence.update_id && pending.run == fence.run => {
            FenceOwner::Pending
        }
        Ok(_) => FenceOwner::Nobody,
        // Cannot tell: assume it is still needed.
        Err(_) => FenceOwner::Pending,
    }
}

/// The fence on `db`, if any, and whose it is.
fn fence_on(
    db: &Path,
    record: Option<&UpdateRecord>,
) -> Result<Option<(Fence, FenceOwner)>, CustodyError> {
    Ok(custody::read_fence(db)?.map(|fence| {
        let owner = fence_owner(&fence, record);
        (fence, owner)
    }))
}

/// With no update pending in this install root and the database lock
/// held: the fence on `db` that no update owns any more, which may be
/// lifted, or [`ApplyError::FencedByPending`] if its update is still
/// pending in the install root that set it.
pub(crate) fn orphaned_fence(lock: &DbLock) -> Result<Option<Fence>, ApplyError> {
    match fence_on(lock.db(), None)? {
        Some((Fence::Update(fence), FenceOwner::Pending)) => Err(ApplyError::FencedByPending {
            update: fence.update_id,
            root: fence.root,
        }),
        found => Ok(found.map(|(fence, _)| fence)),
    }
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

mod plan;

#[cfg(test)]
mod tests;
