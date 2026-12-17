//! The database file as a whole, for the updater: how much room it takes,
//! a checked snapshot of it, restoring one, and removing it. Each is done
//! under the database lock ([`DbLock`]), so no daemon writes meanwhile.

use std::path::Path;

use oneiric_install::fs::{sidecar, sync_parent};
use oneiric_install::lock::DbLock;
use rusqlite::{Connection, OpenFlags, params};

use crate::StoreError;
use crate::error::io_err;

/// Bytes the database at `db` occupies now: the main file plus its WAL
/// (missing files count as empty). Under the database lock ([`DbLock`])
/// nothing changes it; without, this is a moment's reading.
pub fn footprint(db: &Path) -> u64 {
    [db.to_owned(), sidecar(db, "-wal")]
        .iter()
        .filter_map(|path| std::fs::metadata(path).ok())
        .map(|meta| meta.len())
        .sum()
}

/// Copy the database `lock` guards into a new, self-contained file at
/// `dest` with `VACUUM INTO`. Committed writes still in the WAL are
/// included. Nothing is migrated, and `dest` must not exist.
///
/// The copy is written to `<dest>.partial`, flushed to disk and checked
/// with `PRAGMA quick_check` before it is renamed to `dest`, so `dest`
/// either does not exist or is a complete, readable database. A failed
/// attempt leaves nothing behind.
pub fn snapshot(lock: &DbLock, dest: &Path) -> Result<(), StoreError> {
    let db = lock.db();
    if dest.exists() {
        return Err(StoreError::SnapshotExists(dest.to_owned()));
    }
    if !db.is_file() {
        return Err(StoreError::Missing(db.to_owned()));
    }
    let partial = sidecar(dest, ".partial");
    remove_file_if_present(&partial)?;
    let result = write_snapshot(db, &partial, dest);
    if result.is_err() {
        let _ = std::fs::remove_file(&partial);
    }
    result
}

fn write_snapshot(db: &Path, partial: &Path, dest: &Path) -> Result<(), StoreError> {
    let partial_text = partial.to_str().ok_or_else(|| StoreError::Io {
        action: "snapshot to",
        path: partial.to_owned(),
        source: std::io::Error::new(std::io::ErrorKind::InvalidInput, "path is not UTF-8"),
    })?;
    {
        #[allow(clippy::disallowed_methods)] // a raw open: no schema init on a snapshot source
        let conn = Connection::open_with_flags(
            db,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.execute("VACUUM INTO ?1", params![partial_text])?;
    }
    sync_file(partial)?;
    quick_check(partial)?;
    std::fs::rename(partial, dest).map_err(io_err("renaming into", dest))?;
    sync_parent(dest);
    Ok(())
}

/// Replace the database `lock` guards with the snapshot at `snapshot`,
/// which is kept.
///
/// The snapshot is first copied next to the database and flushed; only
/// then are the WAL and shared-memory files removed (so none of their
/// frames are replayed over the restored file) and the copy renamed into
/// place. If the copy fails, the database is untouched.
pub fn restore(lock: &DbLock, snapshot: &Path) -> Result<(), StoreError> {
    let db = lock.db();
    if !snapshot.is_file() {
        return Err(StoreError::Missing(snapshot.to_owned()));
    }
    let staging = sidecar(db, "-restore");
    remove_file_if_present(&staging)?;
    if let Err(err) = std::fs::copy(snapshot, &staging) {
        let _ = std::fs::remove_file(&staging);
        return Err(io_err("copying snapshot to", &staging)(err));
    }
    sync_file(&staging)?;
    for suffix in ["-wal", "-shm"] {
        remove_file_if_present(&sidecar(db, suffix))?;
    }
    std::fs::rename(&staging, db).map_err(io_err("replacing", db))?;
    sync_parent(db);
    Ok(())
}

/// Delete the database `lock` guards with its WAL and shared-memory files,
/// for rolling back to "there was no database". Missing files are not an
/// error.
pub fn remove(lock: &DbLock) -> Result<(), StoreError> {
    let db = lock.db();
    for path in [db.to_owned(), sidecar(db, "-wal"), sidecar(db, "-shm")] {
        remove_file_if_present(&path)?;
    }
    Ok(())
}

fn remove_file_if_present(path: &Path) -> Result<(), StoreError> {
    oneiric_install::fs::remove_file_if_present(path).map_err(io_err("removing", path))
}

/// Flush a file to disk. Windows flushes only handles opened for writing.
fn sync_file(path: &Path) -> Result<(), StoreError> {
    std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .and_then(|file| file.sync_all())
        .map_err(io_err("syncing", path))
}

/// Fail unless `path` is a database SQLite reads without complaint.
fn quick_check(path: &Path) -> Result<(), StoreError> {
    #[allow(clippy::disallowed_methods)] // a raw, read-only open of a snapshot
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let verdict: String = conn.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
    if verdict == "ok" {
        Ok(())
    } else {
        Err(StoreError::Corrupt {
            path: path.to_owned(),
            detail: verdict,
        })
    }
}

#[cfg(test)]
mod tests {
    use oneiric_core::{Event, Timestamp};

    use super::*;
    use crate::Store;
    use crate::event_log::fixtures::{created, temp_dir};

    #[test]
    fn restoring_a_snapshot_discards_later_writes() {
        let dir = temp_dir("restore");
        let path = dir.join("state.sqlite");
        let snapshot_path = dir.join("snapshot.sqlite");
        let log_id = {
            let mut store = Store::open(&path).unwrap();
            store
                .append(Timestamp::from_millis(1), &[created(1)])
                .unwrap();
            store.log_id().to_owned()
        };
        snapshot(&DbLock::try_acquire(&path).unwrap(), &snapshot_path).unwrap();
        {
            let mut store = Store::open(&path).unwrap();
            store
                .append(Timestamp::from_millis(2), &[created(2)])
                .unwrap();
        }
        restore(&DbLock::try_acquire(&path).unwrap(), &snapshot_path).unwrap();
        assert!(!sidecar(&path, "-wal").exists());
        assert!(!sidecar(&path, "-shm").exists());
        let store = Store::open(&path).unwrap();
        assert_eq!(store.latest_seq().unwrap(), 1);
        assert_eq!(store.log_id(), log_id);
        assert!(snapshot_path.exists(), "restore keeps the snapshot");
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_snapshot_includes_writes_still_in_the_wal() {
        let dir = temp_dir("wal");
        let path = dir.join("state.sqlite");
        let snapshot_path = dir.join("snapshot.sqlite");
        let mut store = Store::open(&path).unwrap();
        store
            .append(Timestamp::from_millis(1), &[created(1), created(2)])
            .unwrap();
        // The writer is still open, so the events have not been checkpointed.
        snapshot(&DbLock::try_acquire(&path).unwrap(), &snapshot_path).unwrap();
        drop(store);
        restore(&DbLock::try_acquire(&path).unwrap(), &snapshot_path).unwrap();
        assert_eq!(Store::open(&path).unwrap().latest_seq().unwrap(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_snapshot_never_overwrites_an_existing_file() {
        let dir = temp_dir("overwrite");
        let path = dir.join("state.sqlite");
        let snapshot_path = dir.join("snapshot.sqlite");
        drop(Store::open(&path).unwrap());
        std::fs::write(&snapshot_path, b"earlier snapshot").unwrap();
        assert!(matches!(
            snapshot(&DbLock::try_acquire(&path).unwrap(), &snapshot_path),
            Err(StoreError::SnapshotExists(_))
        ));
        assert_eq!(std::fs::read(&snapshot_path).unwrap(), b"earlier snapshot");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn removing_a_database_deletes_its_sidecars() {
        let dir = temp_dir("remove");
        let path = dir.join("state.sqlite");
        let store = Store::open(&path).unwrap();
        drop(store);
        std::fs::write(sidecar(&path, "-wal"), b"x").unwrap();
        remove(&DbLock::try_acquire(&path).unwrap()).unwrap();
        assert!(!path.exists());
        assert!(!sidecar(&path, "-wal").exists());
        remove(&DbLock::try_acquire(&path).unwrap()).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn snapshotting_a_missing_database_fails_without_creating_it() {
        let dir = temp_dir("missing");
        let path = dir.join("state.sqlite");
        assert!(
            snapshot(
                &DbLock::try_acquire(&path).unwrap(),
                &dir.join("snapshot.sqlite")
            )
            .is_err()
        );
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_snapshot_that_fails_leaves_no_file_behind() {
        let dir = temp_dir("partial");
        let path = dir.join("state.sqlite");
        let snapshot_path = dir.join("snapshot.sqlite");
        {
            let mut store = Store::open(&path).unwrap();
            for batch in 0..50u64 {
                let events: Vec<Event> = (0..20).map(|i| created(batch * 20 + i)).collect();
                store.append(Timestamp::from_millis(1), &events).unwrap();
            }
        }
        // Corrupt pages after the header: VACUUM INTO fails part way.
        let mut bytes = std::fs::read(&path).unwrap();
        assert!(bytes.len() > 16 * 1024, "{}", bytes.len());
        for byte in &mut bytes[8 * 1024..] {
            *byte = 0xA5;
        }
        std::fs::write(&path, &bytes).unwrap();

        assert!(snapshot(&DbLock::try_acquire(&path).unwrap(), &snapshot_path).is_err());
        assert!(!snapshot_path.exists(), "a failed snapshot left a file");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_restore_keeps_the_write_ahead_log() {
        let dir = temp_dir("restore-fails");
        let path = dir.join("state.sqlite");
        let snapshot_path = dir.join("snapshot.sqlite");
        drop(Store::open(&path).unwrap());
        snapshot(&DbLock::try_acquire(&path).unwrap(), &snapshot_path).unwrap();
        // Committed frames a killed daemon left in the WAL.
        std::fs::write(sidecar(&path, "-wal"), b"frames").unwrap();
        // The copy cannot be written: something occupies its path.
        std::fs::create_dir_all(sidecar(&path, "-restore")).unwrap();
        std::fs::write(sidecar(&path, "-restore").join("x"), b"x").unwrap();

        assert!(restore(&DbLock::try_acquire(&path).unwrap(), &snapshot_path).is_err());
        assert_eq!(std::fs::read(sidecar(&path, "-wal")).unwrap(), b"frames");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_leftover_partial_snapshot_is_replaced_not_trusted() {
        let dir = temp_dir("leftover");
        let path = dir.join("state.sqlite");
        let snapshot_path = dir.join("snapshot.sqlite");
        {
            let mut store = Store::open(&path).unwrap();
            store
                .append(Timestamp::from_millis(1), &[created(1)])
                .unwrap();
        }
        std::fs::write(sidecar(&snapshot_path, ".partial"), b"half a copy").unwrap();
        let lock = DbLock::try_acquire(&path).unwrap();
        snapshot(&lock, &snapshot_path).unwrap();
        assert!(!sidecar(&snapshot_path, ".partial").exists());
        quick_check(&snapshot_path).unwrap();
        drop(lock);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
