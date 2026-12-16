//! The update journal: the records of the update in progress
//! (`updates\pending.json`) and of the last one finished
//! (`updates\last-update.json`), the paths an update keeps under
//! `updates\`, and the updater lock that guards them.
//!
//! [`Journal::open`] takes the updater lock, and the journal it returns is
//! the way to read the version pointer and the records for a decision and
//! to write the records, so nothing decides from a pointer or a record
//! another `apply`, `recover`, `activate` or staging run is changing. The
//! free functions [`pending`] and [`last_update`] read without the lock,
//! for reports only.
//!
//! The journal also answers whose an update fence is ([`fence_owner`]):
//! an update records itself as pending before it fences and lifts its
//! fence before it clears the record, so the record of the install root
//! that set a fence decides exactly whether it is still needed.

use std::io;
use std::path::{Path, PathBuf};

use oneiric_install::custody::{self, CustodyError, DbLock, Fence};
use oneiric_install::fs::remove_file_if_present;
use oneiric_install::run::RunToken;
use semver::Version;
use serde::{Deserialize, Serialize};

use crate::layout::{InstallRoot, LayoutError, Pointer, write_atomic};

/// Why the journal could not be read or written. `apply` reports these as
/// its own errors, with the same messages.
#[derive(Debug, thiserror::Error)]
pub enum JournalError {
    #[error("another oneiric-updater is running in this install root")]
    Busy,
    #[error("{} is not a valid update record: {source}", path.display())]
    BadRecord {
        path: PathBuf,
        source: serde_json::Error,
    },
    #[error("could not encode the update record: {0}")]
    Encode(serde_json::Error),
    #[error(
        "the state is fenced by update {update} of the install at {}, which is still in progress there; run `oneiric-updater recover --root {}`",
        root.display(),
        root.display()
    )]
    FencedByPending { update: String, root: PathBuf },
    #[error(transparent)]
    Custody(#[from] CustodyError),
    #[error(transparent)]
    Layout(#[from] LayoutError),
    #[error("{action} {}: {source}", path.display())]
    Io {
        action: &'static str,
        path: PathBuf,
        source: io::Error,
    },
}

fn io_err(action: &'static str, path: &Path) -> impl FnOnce(io::Error) -> JournalError + use<> {
    let path = path.to_owned();
    move |source| JournalError::Io {
        action,
        path,
        source,
    }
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
    pub run: RunToken,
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

    /// The updater lock, held by a [`Journal`].
    pub fn lock(&self) -> PathBuf {
        self.updates.join("update.lock")
    }

    /// The record of the update in progress.
    pub fn pending(&self) -> PathBuf {
        self.updates.join("pending.json")
    }

    /// The record of the last update finished.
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

    pub fn logs(&self) -> PathBuf {
        self.updates.join("logs")
    }

    pub fn log(&self, version: &Version) -> PathBuf {
        self.logs().join(format!("oneiricd-{version}.log"))
    }
}

/// An install root's update state, held exclusively: the updater lock
/// (`updates\update.lock`, an OS file lock released if the holder dies),
/// and through it the version pointer and the update records. `apply`,
/// `recover`, `activate`, the installer's checks and staging each hold one
/// while they run, so one of them runs at a time per install root.
#[derive(Debug)]
pub struct Journal<'a> {
    root: &'a InstallRoot,
    paths: UpdatePaths,
    _lock: std::fs::File,
}

impl<'a> Journal<'a> {
    /// Take the updater lock, or fail with [`JournalError::Busy`] at once.
    pub fn open(root: &'a InstallRoot) -> Result<Self, JournalError> {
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
            Ok(()) => Ok(Self {
                root,
                paths,
                _lock: file,
            }),
            Err(std::fs::TryLockError::WouldBlock) => Err(JournalError::Busy),
            Err(std::fs::TryLockError::Error(err)) => Err(io_err("locking", &path)(err)),
        }
    }

    pub fn root(&self) -> &'a InstallRoot {
        self.root
    }

    pub fn paths(&self) -> &UpdatePaths {
        &self.paths
    }

    /// The version pointer, which nobody else changes while this is held.
    pub fn pointer(&self) -> Result<Option<Pointer>, LayoutError> {
        self.root.read_pointer()
    }

    /// The record of the update in progress, if any.
    pub fn pending(&self) -> Result<Option<UpdateRecord>, JournalError> {
        read_record(&self.paths.pending())
    }

    /// The record of the last update finished, if any.
    pub fn last(&self) -> Result<Option<UpdateRecord>, JournalError> {
        read_record(&self.paths.last())
    }

    /// Record `record` as the update in progress (atomically: a crash
    /// leaves the old record or the new one).
    pub(crate) fn save(&self, record: &UpdateRecord) -> Result<(), JournalError> {
        save_record(&self.paths.pending(), record)
    }

    /// Record `record` (in its final phase) as the last update finished and
    /// clear the record of the update in progress.
    pub(crate) fn finish(&self, record: &UpdateRecord) -> Result<(), JournalError> {
        save_record(&self.paths.last(), record)?;
        let pending = self.paths.pending();
        remove_file_if_present(&pending).map_err(io_err("removing", &pending))
    }

    /// Prune old versions (see [`InstallRoot::prune`]), keeping `keep` and
    /// every version the pending update names. With a pending record that
    /// cannot be read nothing is removed: what is in use is not known.
    pub(crate) fn prune(&self, keep: &[Version]) -> Result<Vec<Version>, LayoutError> {
        let Ok(pending) = self.pending() else {
            return Ok(Vec::new());
        };
        let mut keep = keep.to_vec();
        if let Some(record) = pending {
            keep.extend(
                [Some(record.from), record.from_previous, Some(record.to)]
                    .into_iter()
                    .flatten(),
            );
        }
        self.root.prune(&keep)
    }
}

/// The record of the update in progress, if any, read without the updater
/// lock: a moment's reading, for reports.
pub fn pending(root: &InstallRoot) -> Result<Option<UpdateRecord>, JournalError> {
    read_record(&UpdatePaths::new(root).pending())
}

/// The record of the last finished update, if any, read without the updater
/// lock. The daemon reads it to report the result and to avoid retrying a
/// version that rolled back.
pub fn last_update(root: &InstallRoot) -> Result<Option<UpdateRecord>, JournalError> {
    read_record(&UpdatePaths::new(root).last())
}

fn read_record(path: &Path) -> Result<Option<UpdateRecord>, JournalError> {
    match std::fs::read(path) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(|source| JournalError::BadRecord {
                    path: path.to_owned(),
                    source,
                })
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(io_err("reading", path)(err)),
    }
}

fn save_record(path: &Path, record: &UpdateRecord) -> Result<(), JournalError> {
    let json = serde_json::to_vec_pretty(record).map_err(JournalError::Encode)?;
    Ok(write_atomic(path, &json)?)
}

/// Whether, with the database lock held, the state is still fenced for
/// `record`'s run, so no daemon but its trial can have used it since the
/// fence went up. A fence that cannot be read counts: a daemon that cannot
/// read the fence refuses to start, and no update can fence over it.
pub(crate) fn still_fenced(record: &UpdateRecord) -> bool {
    matches!(
        fence_on(&record.state_db, Some(record)),
        Ok(Some((_, FenceOwner::ThisRun))) | Err(_)
    )
}

/// Whose a fence on the state is, as far as an updater may act on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FenceOwner {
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
pub(crate) fn fence_owner(fence: &Fence, record: Option<&UpdateRecord>) -> FenceOwner {
    let Fence::Update(fence) = fence else {
        return FenceOwner::Nobody;
    };
    if let Some(record) = record
        && fence.is_run(&record.id, &record.run)
    {
        return FenceOwner::ThisRun;
    }
    if !fence.root.is_absolute() {
        return FenceOwner::Nobody;
    }
    match pending(&InstallRoot::new(&fence.root)) {
        Ok(Some(pending)) if fence.is_run(&pending.id, &pending.run) => FenceOwner::Pending,
        Ok(_) => FenceOwner::Nobody,
        // Cannot tell: assume it is still needed.
        Err(_) => FenceOwner::Pending,
    }
}

/// The fence on `db`, if any, and whose it is.
pub(crate) fn fence_on(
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
/// lifted, or [`JournalError::FencedByPending`] if its update is still
/// pending in the install root that set it.
pub(crate) fn orphaned_fence(lock: &DbLock) -> Result<Option<Fence>, JournalError> {
    match fence_on(lock.db(), None)? {
        Some((Fence::Update(fence), FenceOwner::Pending)) => Err(JournalError::FencedByPending {
            update: fence.update_id,
            root: fence.root,
        }),
        found => Ok(found.map(|(fence, _)| fence)),
    }
}

/// Helpers for tests in this and other crates (behind the `test-support`
/// feature for other crates).
#[cfg(any(test, feature = "test-support"))]
pub mod testing {
    use super::*;

    /// Record `record` as the update in progress in `root`, as an updater
    /// that stopped at `record.phase` left it.
    pub fn leave_pending(root: &InstallRoot, record: &UpdateRecord) -> Result<(), JournalError> {
        Journal::open(root)?.save(record)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::testing::install_fake_version;

    fn v(text: &str) -> Version {
        text.parse().unwrap()
    }

    fn record(from: &str, from_previous: Option<&str>, to: &str) -> UpdateRecord {
        UpdateRecord {
            id: "u1".into(),
            from: v(from),
            from_previous: from_previous.map(v),
            to: v(to),
            state_db: PathBuf::from("state.sqlite"),
            snapshot: Snapshot::NotTaken,
            phase: Phase::Snapshotted,
            run: RunToken::new("r"),
        }
    }

    #[test]
    fn a_record_is_saved_then_finished() {
        let dir = tempfile::tempdir().unwrap();
        let root = InstallRoot::new(dir.path().join("root"));
        let journal = Journal::open(&root).unwrap();
        assert_eq!(journal.pending().unwrap(), None);
        let mut update = record("0.1.0", None, "0.2.0");
        journal.save(&update).unwrap();
        assert_eq!(journal.pending().unwrap(), Some(update.clone()));
        update.phase = Phase::Committed;
        journal.finish(&update).unwrap();
        assert_eq!(journal.pending().unwrap(), None);
        assert_eq!(journal.last().unwrap(), Some(update.clone()));
        assert_eq!(last_update(&root).unwrap(), Some(update));
    }

    #[test]
    fn only_one_journal_is_open_per_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = InstallRoot::new(dir.path().join("root"));
        let held = Journal::open(&root).unwrap();
        assert!(matches!(Journal::open(&root), Err(JournalError::Busy)));
        drop(held);
        Journal::open(&root).unwrap();
    }

    /// Records written before `run` and `from_previous` existed still read.
    #[test]
    fn an_older_record_still_reads() {
        let dir = tempfile::tempdir().unwrap();
        let root = InstallRoot::new(dir.path().join("root"));
        let paths = UpdatePaths::new(&root);
        std::fs::create_dir_all(paths.pending().parent().unwrap()).unwrap();
        std::fs::write(
            paths.pending(),
            br#"{"id":"u9","from":"0.2.0","to":"0.3.0","state_db":"x","phase":{"phase":"snapshotted"}}"#,
        )
        .unwrap();
        let read = pending(&root).unwrap().unwrap();
        assert_eq!((read.id.as_str(), read.run.as_str()), ("u9", ""));
        assert_eq!(read.from_previous, None);
        assert_eq!(read.snapshot, Snapshot::NotTaken);
    }

    #[test]
    fn pruning_keeps_every_version_the_pending_update_names() {
        let dir = tempfile::tempdir().unwrap();
        let root = InstallRoot::new(dir.path().join("root"));
        for version in ["0.1.0", "0.2.0", "0.3.0", "0.4.0", "0.5.0"] {
            install_fake_version(&root, version);
        }
        root.activate(&v("0.4.0")).unwrap();
        root.activate(&v("0.5.0")).unwrap();
        let journal = Journal::open(&root).unwrap();
        journal
            .save(&record("0.2.0", Some("0.1.0"), "0.5.0"))
            .unwrap();
        let removed = journal.prune(&[]).unwrap();
        assert_eq!(removed, vec![v("0.3.0")]);
        assert_eq!(
            root.installed_versions().unwrap(),
            vec![v("0.1.0"), v("0.2.0"), v("0.4.0"), v("0.5.0")]
        );
    }

    #[test]
    fn an_unreadable_pending_record_prunes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let root = InstallRoot::new(dir.path().join("root"));
        for version in ["0.1.0", "0.2.0", "0.3.0"] {
            install_fake_version(&root, version);
        }
        root.activate(&v("0.2.0")).unwrap();
        root.activate(&v("0.3.0")).unwrap();
        let journal = Journal::open(&root).unwrap();
        std::fs::write(journal.paths().pending(), b"{torn").unwrap();
        assert_eq!(journal.prune(&[]).unwrap(), Vec::<Version>::new());
        assert_eq!(root.installed_versions().unwrap().len(), 3);
    }
}
