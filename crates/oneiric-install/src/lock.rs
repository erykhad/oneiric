//! The database lock: who uses a state database now.

use std::io;
use std::path::{Path, PathBuf};

use crate::fs::sidecar;

#[derive(Debug, thiserror::Error)]
pub enum LockError {
    #[error("database {} is in use by another process (a running oneiricd or updater)", .0.display())]
    Locked(PathBuf),
    #[error("{action} {}: {source}", path.display())]
    Io {
        action: &'static str,
        path: PathBuf,
        source: io::Error,
    },
}

fn io_err(action: &'static str, path: &Path) -> impl FnOnce(io::Error) -> LockError + use<> {
    let path = path.to_owned();
    move |source| LockError::Io {
        action,
        path,
        source,
    }
}

/// The exclusive claim on one database file. Only its holder may open the
/// database for writing, snapshot it, restore it or remove it (and, see
/// [`crate::custody`], raise an update fence or lift one that is not its
/// own).
///
/// It is an OS file lock (`LockFileEx` on Windows, `flock` elsewhere) on
/// `<db>.lock`, so it is released when its holder exits or is killed. The
/// lock file is never deleted. On Windows it is opened without delete
/// sharing, so nobody can delete it while it is held (a deleted file would
/// let a second holder lock a new one). Unix cannot prevent the unlink;
/// there a lock is refused if its file lost its path before it was locked,
/// and deleting a held lock file by hand remains a known gap.
#[derive(Debug)]
pub struct DbLock {
    db: PathBuf,
    _file: std::fs::File,
}

impl DbLock {
    /// `state.sqlite.lock` next to `state.sqlite`.
    pub fn lock_path(db: &Path) -> PathBuf {
        sidecar(db, ".lock")
    }

    /// Take the lock, or fail with [`LockError::Locked`] at once if
    /// another holder has it. The database's directory must exist.
    ///
    /// This checks no fence: a daemon takes custody through
    /// [`crate::custody::admit`].
    pub fn try_acquire(db: &Path) -> Result<Self, LockError> {
        let path = Self::lock_path(db);
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        // The standard library lets others delete an open file on Windows;
        // a deleted lock file would let a second daemon lock a new one.
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_SHARE_READ: u32 = 0x1;
            const FILE_SHARE_WRITE: u32 = 0x2;
            options.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
        }
        let file = options.open(&path).map_err(io_err("opening", &path))?;
        match file.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(LockError::Locked(db.to_owned()));
            }
            Err(std::fs::TryLockError::Error(err)) => return Err(io_err("locking", &path)(err)),
        }
        // Unix cannot stop the file from being unlinked: a lock on a file
        // that no longer has this path guards nothing. Refuse it; whoever
        // holds the old inode still runs.
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let held = file.metadata().map_err(io_err("inspecting", &path))?;
            match std::fs::metadata(&path) {
                Ok(now) if now.dev() == held.dev() && now.ino() == held.ino() => {}
                _ => return Err(LockError::Locked(db.to_owned())),
            }
        }
        Ok(Self {
            db: db.to_owned(),
            _file: file,
        })
    }

    /// The database this lock guards.
    pub fn db(&self) -> &Path {
        &self.db
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_holder_gets_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("state.sqlite");
        let first = DbLock::try_acquire(&db).unwrap();
        assert!(matches!(
            DbLock::try_acquire(&db),
            Err(LockError::Locked(_))
        ));
        drop(first);
        DbLock::try_acquire(&db).unwrap();
    }

    /// Deleting the lock file (by hand, a cleaner, an uninstaller) must not
    /// let a second holder in. Windows can refuse the delete; Unix cannot
    /// (see [`DbLock`]).
    #[cfg(windows)]
    #[test]
    fn a_held_lock_file_cannot_be_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("state.sqlite");
        let held = DbLock::try_acquire(&db).unwrap();
        assert!(
            std::fs::remove_file(DbLock::lock_path(&db)).is_err(),
            "the held lock file was deleted"
        );
        assert!(
            matches!(DbLock::try_acquire(&db), Err(LockError::Locked(_))),
            "a second holder got the lock after its file was deleted"
        );
        drop(held);
        DbLock::try_acquire(&db).unwrap();
    }
}
