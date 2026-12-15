//! Switching to a staged version, with a trial daemon and rollback.
//!
//! Modelled on T3 Code's server updates. The updater runs out of process
//! (from the new version's directory) after the daemon has decided to update
//! and handed it its own PID:
//!
//! 1. Record the pending update durably (`updates\pending.json`).
//! 2. Wait for the old daemon (the PID it passed in) to exit.
//! 3. Snapshot the SQLite state once per update id, never overwriting it.
//! 4. Start the new `oneiricd` as a trial (`--trial-dir`): it migrates, binds,
//!    writes `ready.json`, then holds at an activation gate until `commit`
//!    appears, so no client can change state before the update is committed.
//! 5. On ready: switch the pointer, write `commit`, record success, prune.
//! 6. On any failure: kill the trial (a process this updater started),
//!    restore the snapshot, start the previous version again, record why.
//!
//! The process and clock boundaries are behind [`Host`] so every path is
//! tested without real processes; [`SystemHost`] is the real one.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use semver::Version;
use serde::{Deserialize, Serialize};

use crate::check::is_plain_file_name;
use crate::layout::{DAEMON, InstallRoot, LayoutError, Pointer, write_atomic};

/// How the updater starts, watches and stops processes, and tells time.
pub trait Host {
    type Child;
    /// Wait for a process this updater did not start. `true` if it exited.
    fn wait_for_exit(&mut self, pid: u32, timeout: Duration) -> io::Result<bool>;
    fn spawn_daemon(
        &mut self,
        program: &Path,
        args: &[OsString],
        log: &Path,
    ) -> io::Result<Self::Child>;
    fn pid(&self, child: &Self::Child) -> u32;
    fn has_exited(&mut self, child: &mut Self::Child) -> io::Result<bool>;
    /// Kill a child this updater started.
    fn kill(&mut self, child: Self::Child) -> io::Result<()>;
    /// Leave a child running after the updater exits.
    fn detach(&mut self, child: Self::Child);
    fn now(&self) -> Instant;
    fn sleep(&mut self, duration: Duration);
}

/// Real processes through `oneiric-process`, the real clock.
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
        oneiric_process::Spawn::background(program)
            .args(args)
            .current_dir(dir)
            .output(oneiric_process::Output::AppendTo(log.to_owned()))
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
}

/// The file the trial daemon writes once it has migrated and bound.
pub const READY_FILE: &str = "ready.json";
/// The file the updater writes to release the trial daemon's gate.
pub const COMMIT_FILE: &str = "commit";

/// What the trial daemon writes to [`READY_FILE`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ready {
    pub pid: u32,
    pub listen: String,
}

#[derive(Debug, Clone)]
pub struct ApplyRequest {
    /// Names the snapshot and the records. A retry reuses it.
    pub update_id: String,
    pub to: Version,
    /// The running daemon, which passed its own PID. `None` if no daemon is
    /// running; then none is restarted on rollback.
    pub old_daemon_pid: Option<u32>,
    /// The daemon's `--state-dir`; the database is `state.sqlite` in it.
    pub state_dir: PathBuf,
    /// The daemon's `--listen`, if not the default.
    pub listen: Option<String>,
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
    /// `None` until taken, and when there was no database to copy.
    pub snapshot: Option<PathBuf>,
    pub phase: Phase,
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
    RolledBack {
        reason: String,
    },
    /// Nothing was changed (the old daemon did not stop).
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
    Aborted {
        reason: String,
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
    #[error(transparent)]
    Layout(#[from] LayoutError),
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
/// `Err` means nothing was changed (or a record could not be written).
/// Failures after the old daemon stopped are rolled back and reported as
/// [`ApplyOutcome::RolledBack`].
pub fn apply<H: Host>(
    root: &InstallRoot,
    host: &mut H,
    request: &ApplyRequest,
) -> Result<ApplyOutcome, ApplyError> {
    if !is_plain_file_name(&request.update_id) {
        return Err(ApplyError::BadId(request.update_id.clone()));
    }
    let pointer = root.read_pointer()?.ok_or(ApplyError::NotInstalled)?;
    if pointer.current == request.to {
        return Err(ApplyError::AlreadyCurrent(request.to.clone()));
    }
    root.check_complete(&request.to)?;
    let paths = UpdatePaths::new(root);
    if let Some(record) = read_record(&paths.pending())?
        && record.id != request.update_id
    {
        return Err(ApplyError::InFlight(record.id));
    }
    for dir in [
        paths.snapshots(),
        paths.trials(),
        paths.updates.join("logs"),
    ] {
        std::fs::create_dir_all(&dir).map_err(io_err("creating", &dir))?;
    }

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
            snapshot: None,
            phase: Phase::WaitingForOldDaemon,
        },
        old_pointer: pointer,
        trial: None,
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
}

impl<H: Host> Run<'_, H> {
    fn execute(&mut self) -> Result<ApplyOutcome, ApplyError> {
        if let Some(pid) = self.request.old_daemon_pid {
            let exited = self.host.wait_for_exit(pid, self.request.exit_timeout);
            let reason = match exited {
                Ok(true) => None,
                Ok(false) => Some(format!(
                    "the running daemon (pid {pid}) did not exit within {:?}",
                    self.request.exit_timeout
                )),
                Err(err) => Some(format!("could not wait for daemon pid {pid}: {err}")),
            };
            if let Some(reason) = reason {
                self.finish(Phase::Aborted {
                    reason: reason.clone(),
                })?;
                return Ok(ApplyOutcome::Aborted { reason });
            }
        }

        if let Err(reason) = self.take_snapshot() {
            return self.roll_back(reason);
        }
        self.record.phase = Phase::Snapshotted;
        self.save()?;

        let ready = match self.start_trial() {
            Ok(ready) => ready,
            Err(reason) => return self.roll_back(reason),
        };
        if let Err(reason) = self.commit() {
            return self.roll_back(reason);
        }
        self.record.phase = Phase::Committed;
        self.finish(Phase::Committed)?;
        if let Some(child) = self.trial.take() {
            self.host.detach(child);
        }
        self.clean_up_after_commit();
        Ok(ApplyOutcome::Committed {
            daemon_pid: ready.pid,
        })
    }

    /// Copy the database once per update id. A retry keeps the first copy:
    /// by then the database may already hold a failed trial's changes.
    fn take_snapshot(&mut self) -> Result<(), String> {
        let snapshot = self.paths.snapshot(&self.record.id);
        if snapshot.exists() {
            self.record.snapshot = Some(snapshot);
            return Ok(());
        }
        if !self.record.state_db.exists() {
            self.record.snapshot = None;
            return Ok(());
        }
        oneiric_store::snapshot(&self.record.state_db, &snapshot)
            .map_err(|err| format!("snapshot failed: {err}"))?;
        self.record.snapshot = Some(snapshot);
        Ok(())
    }

    fn daemon_args(&self) -> Vec<OsString> {
        let mut args: Vec<OsString> =
            vec!["--state-dir".into(), self.request.state_dir.clone().into()];
        if let Some(listen) = &self.request.listen {
            args.push("--listen".into());
            args.push(listen.into());
        }
        args
    }

    fn start_trial(&mut self) -> Result<Ready, String> {
        let trial_dir = self.paths.trial_dir(&self.record.id);
        let _ = std::fs::remove_dir_all(&trial_dir);
        std::fs::create_dir_all(&trial_dir)
            .map_err(|err| format!("creating {}: {err}", trial_dir.display()))?;
        let mut args = self.daemon_args();
        args.push("--trial-dir".into());
        args.push(trial_dir.clone().into());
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

    fn roll_back(&mut self, reason: String) -> Result<ApplyOutcome, ApplyError> {
        let mut reason = reason;
        if let Some(child) = self.trial.take()
            && let Err(err) = self.host.kill(child)
        {
            reason.push_str(&format!("; killing the trial failed: {err}"));
        }
        let restored = match &self.record.snapshot {
            Some(snapshot) => oneiric_store::restore(snapshot, &self.record.state_db),
            None => oneiric_store::remove(&self.record.state_db),
        };
        if let Err(err) = restored {
            reason.push_str(&format!("; restoring state failed: {err}"));
        }
        let mut restarted_pid = None;
        if self.request.old_daemon_pid.is_some() {
            let program = self.root.program(&self.record.from, DAEMON);
            let args = self.daemon_args();
            let log = self.paths.log(&self.record.from);
            match self.host.spawn_daemon(&program, &args, &log) {
                Ok(child) => {
                    restarted_pid = Some(self.host.pid(&child));
                    self.host.detach(child);
                }
                Err(err) => {
                    reason.push_str(&format!("; restarting {} failed: {err}", self.record.from))
                }
            }
        }
        self.finish(Phase::RolledBack {
            reason: reason.clone(),
        })?;
        Ok(ApplyOutcome::RolledBack {
            reason,
            restarted_pid,
        })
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
    /// snapshot stay.
    fn clean_up_after_commit(&self) {
        let _ = self.root.prune(&[]);
        let keep_snapshot = self.paths.snapshot(&self.record.id);
        remove_entries_except(&self.paths.snapshots(), &keep_snapshot);
        remove_entries_except(&self.paths.trials(), &self.paths.trial_dir(&self.record.id));
    }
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
/// The trial daemon, if one was started, is not ours to kill: it gives up
/// on its own when no commit arrives, so this waits up to `trial_timeout`
/// for it to exit. Then, if the gate was released, the update stands;
/// otherwise the pointer and the database go back to the old version.
/// Starting the daemon again is left to whoever normally starts it.
pub fn recover<H: Host>(
    root: &InstallRoot,
    host: &mut H,
    trial_timeout: Duration,
) -> Result<Option<UpdateRecord>, ApplyError> {
    let paths = UpdatePaths::new(root);
    let Some(mut record) = read_record(&paths.pending())? else {
        return Ok(None);
    };
    let committed = paths.trial_dir(&record.id).join(COMMIT_FILE).exists();
    let phase = match (&record.phase, committed) {
        (_, true) => {
            root.write_pointer(&Pointer {
                current: record.to.clone(),
                previous: Some(record.from.clone()),
            })?;
            Phase::Committed
        }
        (Phase::WaitingForOldDaemon, false) => Phase::Aborted {
            reason: "the updater stopped before changing anything".into(),
        },
        (phase, false) => {
            let mut reason = String::from("the updater stopped mid-update");
            if let Phase::Trial { pid } = phase {
                match host.wait_for_exit(*pid, trial_timeout) {
                    Ok(true) => {}
                    Ok(false) => {
                        // Restoring under a live daemon would corrupt state.
                        return Err(ApplyError::InFlight(record.id));
                    }
                    Err(err) => reason.push_str(&format!("; waiting for the trial: {err}")),
                }
            }
            if let Some(pointer) = root.read_pointer()?
                && pointer.current == record.to
            {
                root.write_pointer(&Pointer {
                    current: record.from.clone(),
                    previous: record.from_previous.clone(),
                })?;
            }
            let restored = match &record.snapshot {
                Some(snapshot) => oneiric_store::restore(snapshot, &record.state_db),
                None if matches!(record.phase, Phase::Snapshotted | Phase::Trial { .. }) => {
                    oneiric_store::remove(&record.state_db)
                }
                None => Ok(()),
            };
            if let Err(err) = restored {
                reason.push_str(&format!("; restoring state failed: {err}"));
            }
            Phase::RolledBack { reason }
        }
    };
    record.phase = phase;
    finish_record(&paths, &record)?;
    Ok(Some(record))
}

#[cfg(test)]
mod tests;
