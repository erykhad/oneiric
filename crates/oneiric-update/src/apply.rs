//! Switching to a staged version, with a trial daemon and rollback.
//!
//! Modelled on T3 Code's server updates. The updater runs out of process
//! (from the new version's directory) after the daemon has decided to update
//! and handed it its own PID:
//!
//! 1. Take the updater lock (`updates\update.lock`): one `apply` or
//!    `recover` at a time per install root.
//! 2. Record the pending update durably (`updates\pending.json`).
//! 3. Wait for the old daemon (the PID it passed in) to exit, then take the
//!    database lock ([`oneiric_store::DbLock`]). Every `oneiricd` holds that
//!    lock for its whole life, so holding it proves no daemon uses the
//!    state, whatever PIDs say. If it cannot be taken, nothing changes.
//! 4. Check there is room, then snapshot SQLite. Any failure here aborts:
//!    nothing was changed, and the old daemon is started again.
//! 5. Fence the database for this update (a daemon that is not the trial
//!    refuses to start on it), release the lock, and start the new
//!    `oneiricd` as a trial (`--trial-dir`): it takes the lock, migrates,
//!    binds, writes `ready.json`, then holds at an activation gate until
//!    `commit` appears, so no client can change state before the update is
//!    committed.
//! 6. On ready: switch the pointer, write `commit`, record success, lift the
//!    fence, prune.
//! 7. On any failure: kill the trial (a process this updater started), take
//!    the lock again, restore the snapshot, record the rollback as final,
//!    lift the fence, start the previous version again.
//!
//! A snapshot belongs to one run of one update: it is taken fresh every
//! time and is discarded once the update is rolled back or aborted, so a
//! retry of the same update id can never restore a stale copy. After a
//! commit it is kept (until the next update) as a manual backup only.
//!
//! The process, clock and disk-space boundaries are behind [`Host`] so every
//! path is tested without real processes; [`SystemHost`] is the real one.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub use oneiric_install::{COMMIT_FILE, READY_FILE, Ready};
use oneiric_store::{DbLock, StoreError};
use semver::Version;
use serde::{Deserialize, Serialize};

use crate::check::is_plain_file_name;
use crate::layout::{DAEMON, InstallRoot, LayoutError, Pointer, write_atomic};

/// Room a snapshot (and later the restore copy) needs beyond the database's
/// own size, so an update never fills a disk to the last byte.
pub const SPACE_MARGIN: u64 = 64 * 1024 * 1024;

/// How the updater starts, watches and stops processes, tells time and
/// measures free space.
pub trait Host {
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
    fn now(&self) -> Instant;
    fn sleep(&mut self, duration: Duration);
    /// Bytes free for this user on the volume holding `dir`; `None` where
    /// the platform cannot tell.
    fn available_space(&self, dir: &Path) -> io::Result<Option<u64>>;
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
        oneiric_process::Spawn::daemon(program)
            .args(args)
            .arg("--log-file")
            .arg(log)
            .current_dir(dir)
            .start()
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

    fn now(&self) -> Instant {
        Instant::now()
    }

    fn sleep(&mut self, duration: Duration) {
        std::thread::sleep(duration);
    }

    fn available_space(&self, dir: &Path) -> io::Result<Option<u64>> {
        crate::disk::available_space(dir)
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
    pub ready_timeout: Duration,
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
}

impl Phase {
    pub fn is_final(&self) -> bool {
        matches!(
            self,
            Self::Committed | Self::RolledBack { .. } | Self::Aborted { .. }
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
    #[error(transparent)]
    Layout(#[from] LayoutError),
    #[error(transparent)]
    Store(#[from] StoreError),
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
}

impl UpdatePaths {
    pub fn new(root: &InstallRoot) -> Self {
        Self {
            updates: root.updates_dir(),
        }
    }

    /// Held by `apply` and `recover` for their whole run.
    pub fn lock(&self) -> PathBuf {
        self.updates.join("update.lock")
    }

    pub fn pending(&self) -> PathBuf {
        self.updates.join("pending.json")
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
    let pointer = root.read_pointer()?.ok_or(ApplyError::NotInstalled)?;
    if pointer.current == request.to {
        return Err(ApplyError::AlreadyCurrent(request.to.clone()));
    }
    root.check_complete(&request.to)?;
    let lock = UpdaterLock::acquire(root)?;
    let paths = UpdatePaths::new(root);
    // Only an update that has not changed anything yet may start again.
    if let Some(record) = read_record(&paths.pending())?
        && (record.id != request.update_id || record.phase != Phase::WaitingForOldDaemon)
    {
        return Err(ApplyError::InFlight(record.id));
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

    let mut run = Run {
        root,
        paths,
        host,
        request,
        record: UpdateRecord {
            id: request.update_id.clone(),
            from: pointer.current.clone(),
            from_previous: pointer.previous.clone(),
            to: request.to.clone(),
            state_db: request.state_dir.join("state.sqlite"),
            snapshot: Snapshot::NotTaken,
            phase: Phase::WaitingForOldDaemon,
        },
        old_pointer: pointer,
        trial: None,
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
    old_pointer: Pointer,
    trial: Option<H::Child>,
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
                    return self.abort(reason, false);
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
                return self.abort(notes.join("; "), false);
            }
        };
        let prepared = self
            .check_space(&lock)
            .and_then(|()| self.take_snapshot(&lock));
        if let Err(reason) = prepared {
            drop(lock);
            return self.abort(reason, true);
        }
        self.record.phase = Phase::Snapshotted;
        self.save()?;
        if let Err(err) = lock.fence_for_update(&self.record.id) {
            drop(lock);
            return self.abort(format!("fencing the database: {err}"), true);
        }
        drop(lock);

        let ready = match self.start_trial() {
            Ok(ready) => ready,
            Err(reason) => return self.roll_back(reason),
        };
        if let Err(reason) = self.commit() {
            return self.roll_back(reason);
        }
        self.finish(Phase::Committed)?;
        if let Some(child) = self.trial.take() {
            self.host.detach(child);
        }
        let _ = oneiric_store::lift_update_fence(&self.record.state_db);
        self.clean_up_after_commit();
        Ok(ApplyOutcome::Committed {
            daemon_pid: ready.pid,
        })
    }

    /// Refuse to start if the snapshot, or later the restore copy next to
    /// the database, might not fit.
    fn check_space(&self, lock: &DbLock) -> Result<(), String> {
        let needed = lock.footprint().saturating_add(SPACE_MARGIN);
        let state_dir = &self.request.state_dir;
        for dir in [self.paths.snapshots(), state_dir.clone()] {
            match self.host.available_space(&dir) {
                Ok(Some(free)) if free < needed => {
                    return Err(format!(
                        "not enough free space in {}: {free} bytes free, the snapshot needs {needed}",
                        dir.display()
                    ));
                }
                Ok(_) => {}
                Err(err) => {
                    return Err(format!(
                        "could not measure free space in {}: {err}",
                        dir.display()
                    ));
                }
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
        lock.snapshot(&path)
            .map_err(|err| format!("snapshot failed: {err}"))?;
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
        let deadline = self.host.now() + self.request.ready_timeout;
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
                    "the new daemon (pid {pid}) was not ready within {:?}",
                    self.request.ready_timeout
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
        if let Err(err) = write_atomic(&commit, self.record.id.as_bytes()) {
            let restore = self.root.write_pointer(&self.old_pointer);
            return Err(match restore {
                Ok(()) => format!("releasing the new daemon: {err}"),
                Err(again) => format!(
                    "releasing the new daemon: {err}; restoring the pointer also failed: {again}"
                ),
            });
        }
        Ok(())
    }

    /// Nothing was changed. Record that, then start the old daemon again
    /// if it had stopped for this update.
    fn abort(&mut self, reason: String, restart: bool) -> Result<ApplyOutcome, ApplyError> {
        let mut reason = reason;
        discard_snapshot(&self.paths, &self.record.id)?;
        self.record.snapshot = Snapshot::NotTaken;
        self.record.phase = Phase::Aborted {
            reason: reason.clone(),
        };
        self.save()?;
        let _ = oneiric_store::lift_update_fence(&self.record.state_db);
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

    fn roll_back(&mut self, reason: String) -> Result<ApplyOutcome, ApplyError> {
        let mut reason = reason;
        if let Some(child) = self.trial.take()
            && let Err(err) = self.host.kill(child)
        {
            reason.push_str(&format!("; killing the trial failed: {err}"));
        }
        let lock = lock_state(
            &mut *self.host,
            &self.record.state_db,
            self.request.exit_timeout,
        )
        .map_err(|why| ApplyError::RollbackIncomplete {
            id: self.record.id.clone(),
            reason: format!("{reason}; {why}"),
        })?;
        if let Err(err) = self.restore_old_pointer() {
            reason.push_str(&format!("; {err}"));
        }
        if let Err(err) = restore_state(&lock, &self.record.snapshot) {
            return Err(ApplyError::RollbackIncomplete {
                id: self.record.id.clone(),
                reason: format!("{reason}; restoring state failed: {err}"),
            });
        }
        // Final before anything else runs on the restored state, so a
        // later `recover` never restores it again.
        self.record.phase = Phase::RolledBack {
            reason: reason.clone(),
        };
        self.save()?;
        let _ = oneiric_store::lift_update_fence(&self.record.state_db);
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

    fn restore_old_pointer(&self) -> Result<(), LayoutError> {
        if let Some(pointer) = self.root.read_pointer()?
            && pointer != self.old_pointer
        {
            self.root.write_pointer(&self.old_pointer)?;
        }
        Ok(())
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
    /// longer matter. The new version, the previous one and this update's
    /// snapshot (a manual backup until the next update) stay.
    fn clean_up_after_commit(&self) {
        let _ = self.root.prune(&[]);
        let keep_snapshot = self.paths.snapshot(&self.record.id);
        remove_entries_except(&self.paths.snapshots(), &keep_snapshot);
        remove_entries_except(&self.paths.trials(), &self.paths.trial_dir(&self.record.id));
    }
}

fn daemon_args(state_dir: &Path, listen: Option<&str>) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec!["--state-dir".into(), state_dir.into()];
    if let Some(listen) = listen {
        args.push("--listen".into());
        args.push(listen.into());
    }
    args
}

/// Take the database lock, waiting up to `timeout` for its holder (a
/// daemon that is shutting down, a trial that is giving up) to let go.
fn lock_state<H: Host>(host: &mut H, db: &Path, timeout: Duration) -> Result<DbLock, String> {
    let deadline = host.now() + timeout;
    loop {
        match DbLock::try_acquire(db) {
            Ok(lock) => return Ok(lock),
            Err(StoreError::Locked(_)) if host.now() < deadline => {
                host.sleep(Duration::from_millis(100));
            }
            Err(StoreError::Locked(_)) => {
                return Err(format!(
                    "{} is still in use by a daemon after {timeout:?}",
                    db.display()
                ));
            }
            Err(err) => return Err(format!("locking the state: {err}")),
        }
    }
}

fn restore_state(lock: &DbLock, snapshot: &Snapshot) -> Result<(), StoreError> {
    match snapshot {
        Snapshot::NotTaken => Ok(()),
        Snapshot::NoDatabase => lock.remove(),
        Snapshot::Taken { path } => lock.restore(path),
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
/// - A final phase (the rollback or abort was already recorded) only moves
///   the record to `last-update.json`; nothing is restored again.
/// - If the trial's gate was released, the update stands.
/// - Otherwise the trial, if one was started, is not ours to kill: it gives
///   up on its own when no commit arrives. This waits up to `trial_timeout`
///   for the database lock, which proves no daemon is using the state (a
///   PID could have been reused), then puts the pointer and the database
///   back. If the lock stays taken, it returns [`ApplyError::InFlight`].
///
/// Starting the daemon again is left to whoever normally starts it.
pub fn recover<H: Host>(
    root: &InstallRoot,
    host: &mut H,
    trial_timeout: Duration,
) -> Result<Option<UpdateRecord>, ApplyError> {
    let paths = UpdatePaths::new(root);
    if read_record(&paths.pending())?.is_none() {
        return Ok(None);
    }
    let _lock = UpdaterLock::acquire(root)?;
    let Some(mut record) = read_record(&paths.pending())? else {
        return Ok(None);
    };
    let committed = paths.trial_dir(&record.id).join(COMMIT_FILE).exists();
    if record.phase.is_final() {
        if record.phase != Phase::Committed {
            discard_snapshot(&paths, &record.id)?;
        }
    } else if committed {
        root.write_pointer(&Pointer {
            current: record.to.clone(),
            previous: Some(record.from.clone()),
        })?;
        record.phase = Phase::Committed;
    } else if record.phase == Phase::WaitingForOldDaemon {
        discard_snapshot(&paths, &record.id)?;
        record.snapshot = Snapshot::NotTaken;
        record.phase = Phase::Aborted {
            reason: "the updater stopped before changing anything".into(),
        };
    } else {
        let Ok(lock) = lock_state(host, &record.state_db, trial_timeout) else {
            // Restoring under a live daemon would corrupt state.
            return Err(ApplyError::InFlight(record.id));
        };
        if let Some(pointer) = root.read_pointer()?
            && pointer.current == record.to
        {
            root.write_pointer(&Pointer {
                current: record.from.clone(),
                previous: record.from_previous.clone(),
            })?;
        }
        if let Err(err) = restore_state(&lock, &record.snapshot) {
            return Err(ApplyError::RollbackIncomplete {
                id: record.id,
                reason: format!("restoring state failed: {err}"),
            });
        }
        record.phase = Phase::RolledBack {
            reason: "the updater stopped mid-update".into(),
        };
        save_record(&paths.pending(), &record)?;
        drop(lock);
        discard_snapshot(&paths, &record.id)?;
    }
    let _ = oneiric_store::lift_update_fence(&record.state_db);
    finish_record(&paths, &record)?;
    Ok(Some(record))
}

#[cfg(test)]
mod tests;
