//! What the installer may do: switch the pointer to the version it just
//! copied, but never to an older version, never while an update is in
//! flight, and never under a running daemon. A fence that no update owns
//! any more (see [`crate::apply::recover`]) is lifted on the way.
//!
//! The installer's path has no snapshot and no trial: the new version's
//! daemon migrates the database the first time it starts. That is the
//! remaining gap between installing over an existing install and updating
//! in place (see `docs/adr/0004-self-built-updater.md`).

use std::path::{Path, PathBuf};

use oneiric_install::custody::{CustodyError, Fence, Fencing};
use oneiric_install::lock::{DbLock, LockError};
use semver::Version;

use crate::apply::ApplyError;
use crate::journal::{Journal, JournalError, orphaned_fence};
use crate::layout::{InstallRoot, LayoutError, Pointer};

/// Why the installer must not switch versions now.
#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    #[error("{current} is installed, which is newer than {offered}; uninstall it first to go back")]
    Downgrade { current: Version, offered: Version },
    #[error(
        "oneiric is running (its daemon holds {}); quit oneiric and run setup again",
        .0.display()
    )]
    Running(PathBuf),
    #[error("update {0} is in progress; let it finish (or run `oneiric-updater recover`) first")]
    UpdateInFlight(String),
    #[error("another oneiric-updater is running; try again when it has finished")]
    Busy,
    #[error(transparent)]
    Layout(#[from] LayoutError),
    #[error(transparent)]
    Custody(CustodyError),
    #[error(transparent)]
    Apply(ApplyError),
}

impl From<JournalError> for InstallError {
    fn from(err: JournalError) -> Self {
        ApplyError::from(err).into()
    }
}

impl From<ApplyError> for InstallError {
    fn from(err: ApplyError) -> Self {
        match err {
            ApplyError::Busy => Self::Busy,
            other => Self::Apply(other),
        }
    }
}

/// Check, changing nothing, that installing `version` is allowed. `state_db`
/// is the installed daemon's database; a held lock on it means a daemon is
/// running. Returns the fence on it, if no update owns that fence any
/// more: activating will lift it. An update still pending in another
/// install root on the same state refuses the install.
pub fn preinstall_check(
    root: &InstallRoot,
    version: &Version,
    state_db: Option<&Path>,
) -> Result<Option<Fence>, InstallError> {
    let journal = Journal::open(root)?;
    refuse_downgrade(&journal, version)?;
    if let Some(record) = journal.pending()? {
        return Err(InstallError::UpdateInFlight(record.id));
    }
    let daemon = lock_daemon_state(state_db)?;
    match &daemon {
        Some(lock) => Ok(orphaned_fence(lock)?),
        None => Ok(None),
    }
}

/// What [`activate_installed`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Activated {
    pub pointer: Pointer,
    /// Versions pruned.
    pub removed: Vec<Version>,
    /// The leftover fence that was lifted, if one was.
    pub cleared_fence: Option<Fence>,
}

/// Make the installed `version` current (the old current becomes previous)
/// and prune older versions, holding the updater lock and the daemon's
/// database lock while the pointer changes. A fence on the database that
/// no update owns any more (it names no update, or the install root that
/// set it no longer has its update pending) is lifted: it would keep the
/// daemon from starting. The fence of an update still pending in another
/// install root on the same state refuses the install instead.
pub fn activate_installed(
    root: &InstallRoot,
    version: &Version,
    state_db: Option<&Path>,
) -> Result<Activated, InstallError> {
    let journal = Journal::open(root)?;
    if let Some(record) = journal.pending()? {
        return Err(InstallError::UpdateInFlight(record.id));
    }
    refuse_downgrade(&journal, version)?;
    let daemon = lock_daemon_state(state_db)?;
    let mut cleared_fence = None;
    if let Some(lock) = &daemon
        && let Some(fence) = orphaned_fence(lock)?
    {
        lock.lift(&fence).map_err(InstallError::Custody)?;
        cleared_fence = Some(fence);
    }
    let pointer = root.activate(version)?;
    let removed = journal.prune(&[])?;
    Ok(Activated {
        pointer,
        removed,
        cleared_fence,
    })
}

fn refuse_downgrade(journal: &Journal<'_>, version: &Version) -> Result<(), InstallError> {
    match journal.pointer()? {
        Some(pointer) if pointer.current > *version => Err(InstallError::Downgrade {
            current: pointer.current,
            offered: version.clone(),
        }),
        _ => Ok(()),
    }
}

/// The daemon's database lock, if its state directory exists (if it does
/// not, no daemon has ever run there).
fn lock_daemon_state(state_db: Option<&Path>) -> Result<Option<DbLock>, InstallError> {
    let Some(db) = state_db else {
        return Ok(None);
    };
    if !db.parent().is_some_and(Path::is_dir) {
        return Ok(None);
    }
    match DbLock::try_acquire(db) {
        Ok(lock) => Ok(Some(lock)),
        Err(LockError::Locked(_)) => Err(InstallError::Running(db.to_owned())),
        Err(err) => Err(InstallError::Custody(err.into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::testing::install_fake_version;

    fn v(text: &str) -> Version {
        text.parse().unwrap()
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        root: InstallRoot,
        db: PathBuf,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let root = InstallRoot::new(dir.path().join("root"));
        install_fake_version(&root, "0.2.0");
        root.activate(&v("0.2.0")).unwrap();
        let state = dir.path().join("state");
        std::fs::create_dir_all(&state).unwrap();
        Fixture {
            db: state.join("state.sqlite"),
            _dir: dir,
            root,
        }
    }

    /// Record update `id` (run `run`, 0.2.0 to 0.3.0) as in progress in
    /// `root`, as an updater that stopped after its snapshot leaves it.
    fn leave_pending(root: &InstallRoot, id: &str, run: &str) {
        let record = crate::journal::UpdateRecord {
            id: id.into(),
            from: v("0.2.0"),
            from_previous: None,
            to: v("0.3.0"),
            state_db: PathBuf::from("x"),
            snapshot: crate::journal::Snapshot::NotTaken,
            phase: crate::journal::Phase::Snapshotted,
            run: run.into(),
        };
        crate::journal::testing::leave_pending(root, &record).unwrap();
    }

    /// Fence the state as run `run` of update `id` in `f.root` does.
    fn fence(f: &Fixture, id: &str, run: &str) {
        DbLock::try_acquire(&f.db)
            .unwrap()
            .raise(&oneiric_install::custody::UpdateFence {
                update_id: id.into(),
                run: run.into(),
                root: f.root.path().to_owned(),
            })
            .unwrap();
    }

    #[test]
    fn an_older_version_is_refused() {
        let f = fixture();
        install_fake_version(&f.root, "0.1.0");
        assert!(matches!(
            preinstall_check(&f.root, &v("0.1.0"), Some(&f.db)),
            Err(InstallError::Downgrade { .. })
        ));
        assert!(matches!(
            activate_installed(&f.root, &v("0.1.0"), Some(&f.db)),
            Err(InstallError::Downgrade { .. })
        ));
        assert_eq!(f.root.read_pointer().unwrap().unwrap().current, v("0.2.0"));
    }

    #[test]
    fn the_pointer_never_moves_under_a_running_daemon() {
        let f = fixture();
        install_fake_version(&f.root, "0.3.0");
        let _daemon = DbLock::try_acquire(&f.db).unwrap();
        assert!(matches!(
            preinstall_check(&f.root, &v("0.3.0"), Some(&f.db)),
            Err(InstallError::Running(_))
        ));
        assert!(matches!(
            activate_installed(&f.root, &v("0.3.0"), Some(&f.db)),
            Err(InstallError::Running(_))
        ));
        assert_eq!(f.root.read_pointer().unwrap().unwrap().current, v("0.2.0"));
    }

    #[test]
    fn a_newer_or_the_same_version_is_activated() {
        let f = fixture();
        install_fake_version(&f.root, "0.3.0");
        preinstall_check(&f.root, &v("0.2.0"), Some(&f.db)).unwrap();
        preinstall_check(&f.root, &v("0.3.0"), Some(&f.db)).unwrap();
        let pointer = activate_installed(&f.root, &v("0.3.0"), Some(&f.db))
            .unwrap()
            .pointer;
        assert_eq!(pointer.current, v("0.3.0"));
        assert_eq!(pointer.previous, Some(v("0.2.0")));
    }

    /// Known gap 1: setup pruned a version already staged for an update.
    #[test]
    fn activating_keeps_a_newer_staged_version() {
        let f = fixture();
        install_fake_version(&f.root, "0.1.0");
        install_fake_version(&f.root, "0.3.0");
        install_fake_version(&f.root, "0.4.0");
        let activated = activate_installed(&f.root, &v("0.3.0"), Some(&f.db)).unwrap();
        assert_eq!(activated.removed, vec![v("0.1.0")]);
        assert_eq!(
            f.root.installed_versions().unwrap(),
            vec![v("0.2.0"), v("0.3.0"), v("0.4.0")]
        );
    }

    #[test]
    fn a_first_install_needs_no_state() {
        let dir = tempfile::tempdir().unwrap();
        let root = InstallRoot::new(dir.path().join("root"));
        install_fake_version(&root, "0.1.0");
        let db = dir.path().join("never-created").join("state.sqlite");
        preinstall_check(&root, &v("0.1.0"), Some(&db)).unwrap();
        activate_installed(&root, &v("0.1.0"), Some(&db)).unwrap();
        assert!(!db.parent().unwrap().exists());
    }

    #[test]
    fn an_update_in_flight_blocks_the_installer() {
        let f = fixture();
        install_fake_version(&f.root, "0.3.0");
        leave_pending(&f.root, "u9", "run-9");
        assert!(matches!(
            preinstall_check(&f.root, &v("0.3.0"), Some(&f.db)),
            Err(InstallError::UpdateInFlight(id)) if id == "u9"
        ));
        assert!(matches!(
            activate_installed(&f.root, &v("0.3.0"), Some(&f.db)),
            Err(InstallError::UpdateInFlight(_))
        ));
    }

    /// Re-review finding 2: a fence no update owns kept the daemon from
    /// starting for good, and setup said nothing about it.
    #[test]
    fn activating_lifts_a_fence_no_update_owns() {
        let f = fixture();
        install_fake_version(&f.root, "0.3.0");
        fence(&f, "u-crashed", "run-crashed");
        let stale = preinstall_check(&f.root, &v("0.3.0"), Some(&f.db)).unwrap();
        assert_eq!(stale.as_ref().and_then(Fence::update_id), Some("u-crashed"));
        let activated = activate_installed(&f.root, &v("0.3.0"), Some(&f.db)).unwrap();
        assert_eq!(
            activated.cleared_fence.as_ref().and_then(Fence::update_id),
            Some("u-crashed")
        );
        assert_eq!(oneiric_install::custody::read_fence(&f.db).unwrap(), None);
    }

    /// Re-check finding 1: an install root with nothing pending must not
    /// lift the fence of an update still pending in another root that
    /// shares the per-user state.
    #[test]
    fn another_roots_pending_update_keeps_its_fence() {
        let f = fixture();
        install_fake_version(&f.root, "0.3.0");
        let other = InstallRoot::new(f.root.path().with_file_name("other"));
        leave_pending(&other, "u9", "run-9");
        DbLock::try_acquire(&f.db)
            .unwrap()
            .raise(&oneiric_install::custody::UpdateFence {
                update_id: "u9".into(),
                run: "run-9".into(),
                root: other.path().to_owned(),
            })
            .unwrap();
        assert!(matches!(
            preinstall_check(&f.root, &v("0.3.0"), Some(&f.db)),
            Err(InstallError::Apply(ApplyError::FencedByPending { .. }))
        ));
        assert!(matches!(
            activate_installed(&f.root, &v("0.3.0"), Some(&f.db)),
            Err(InstallError::Apply(ApplyError::FencedByPending { .. }))
        ));
        assert_eq!(f.root.read_pointer().unwrap().unwrap().current, v("0.2.0"));
        assert!(
            oneiric_install::custody::read_fence(&f.db)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn a_fence_stays_while_its_update_is_pending() {
        let f = fixture();
        install_fake_version(&f.root, "0.3.0");
        fence(&f, "u9", "run-9");
        leave_pending(&f.root, "u9", "run-9");
        assert!(activate_installed(&f.root, &v("0.3.0"), Some(&f.db)).is_err());
        assert_eq!(
            oneiric_install::custody::read_fence(&f.db)
                .unwrap()
                .as_ref()
                .and_then(Fence::update_id),
            Some("u9")
        );
    }
}
