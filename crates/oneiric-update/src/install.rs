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

use oneiric_store::{DbLock, StoreError};
use semver::Version;

use crate::apply::{ApplyError, UpdaterLock, pending};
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
    Store(StoreError),
    #[error(transparent)]
    Apply(ApplyError),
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
/// running. Returns the update a fence on it names, if no update owns that
/// fence any more: activating will lift it.
pub fn preinstall_check(
    root: &InstallRoot,
    version: &Version,
    state_db: Option<&Path>,
) -> Result<Option<String>, InstallError> {
    refuse_downgrade(root, version)?;
    let _updater = UpdaterLock::acquire(root)?;
    if let Some(record) = pending(root)? {
        return Err(InstallError::UpdateInFlight(record.id));
    }
    let daemon = lock_daemon_state(state_db)?;
    let stale = match &daemon {
        Some(lock) => oneiric_store::update_fence(lock.db()).map_err(InstallError::Store)?,
        None => None,
    };
    Ok(stale)
}

/// What [`activate_installed`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Activated {
    pub pointer: Pointer,
    /// Versions pruned.
    pub removed: Vec<Version>,
    /// The update whose leftover fence was lifted, if one was.
    pub cleared_fence: Option<String>,
}

/// Make the installed `version` current (the old current becomes previous)
/// and prune older versions, holding the updater lock and the daemon's
/// database lock while the pointer changes. A fence on the database is
/// lifted: with no update pending (checked under the updater lock) and no
/// daemon running (the database lock), no update owns it, and it would
/// keep the daemon from starting.
pub fn activate_installed(
    root: &InstallRoot,
    version: &Version,
    state_db: Option<&Path>,
) -> Result<Activated, InstallError> {
    let _updater = UpdaterLock::acquire(root)?;
    if let Some(record) = pending(root)? {
        return Err(InstallError::UpdateInFlight(record.id));
    }
    refuse_downgrade(root, version)?;
    let daemon = lock_daemon_state(state_db)?;
    let mut cleared_fence = None;
    if let Some(lock) = &daemon
        && let Some(update) = oneiric_store::update_fence(lock.db()).map_err(InstallError::Store)?
    {
        oneiric_store::lift_update_fence(lock.db()).map_err(InstallError::Store)?;
        cleared_fence = Some(update);
    }
    let pointer = root.activate(version)?;
    let removed = root.prune(&[])?;
    Ok(Activated {
        pointer,
        removed,
        cleared_fence,
    })
}

fn refuse_downgrade(root: &InstallRoot, version: &Version) -> Result<(), InstallError> {
    match root.read_pointer()? {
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
        Err(StoreError::Locked(_)) => Err(InstallError::Running(db.to_owned())),
        Err(err) => Err(InstallError::Store(err)),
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
        let paths = crate::apply::UpdatePaths::new(&f.root);
        std::fs::create_dir_all(paths.pending().parent().unwrap()).unwrap();
        std::fs::write(
            paths.pending(),
            br#"{"id":"u9","from":"0.2.0","to":"0.3.0","state_db":"x","phase":{"phase":"snapshotted"}}"#,
        )
        .unwrap();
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
        DbLock::try_acquire(&f.db)
            .unwrap()
            .fence_for_update("u-crashed")
            .unwrap();
        assert_eq!(
            preinstall_check(&f.root, &v("0.3.0"), Some(&f.db)).unwrap(),
            Some("u-crashed".to_owned())
        );
        let activated = activate_installed(&f.root, &v("0.3.0"), Some(&f.db)).unwrap();
        assert_eq!(activated.cleared_fence.as_deref(), Some("u-crashed"));
        assert_eq!(oneiric_store::update_fence(&f.db).unwrap(), None);
    }

    #[test]
    fn a_fence_stays_while_its_update_is_pending() {
        let f = fixture();
        install_fake_version(&f.root, "0.3.0");
        DbLock::try_acquire(&f.db)
            .unwrap()
            .fence_for_update("u9")
            .unwrap();
        let paths = crate::apply::UpdatePaths::new(&f.root);
        std::fs::create_dir_all(paths.pending().parent().unwrap()).unwrap();
        std::fs::write(
            paths.pending(),
            br#"{"id":"u9","from":"0.2.0","to":"0.3.0","state_db":"x","phase":{"phase":"snapshotted"}}"#,
        )
        .unwrap();
        assert!(activate_installed(&f.root, &v("0.3.0"), Some(&f.db)).is_err());
        assert_eq!(
            oneiric_store::update_fence(&f.db).unwrap().as_deref(),
            Some("u9")
        );
    }
}
