//! Durable event log in a single SQLite file (WAL mode, one writer).
//!
//! Today the store keeps the event log and rebuilds the projection by folding
//! it on open. Persisted projections, command receipts and the outbox join it
//! in the same transaction as they are needed.

use std::path::{Path, PathBuf};

use oneiric_core::{Event, State, Timestamp};
use oneiric_install::custody::DbLock;
use rusqlite::{Connection, OpenFlags, params};

/// The schema this build writes, kept in SQLite's `user_version`. Bump it with
/// every migration. A database from a newer build is refused rather than
/// misread; the updater restores a snapshot instead of migrating down.
pub const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("corrupt event payload at seq {seq}: {source}")]
    Payload { seq: u64, source: serde_json::Error },
    #[error("could not encode event: {0}")]
    Encode(serde_json::Error),
    #[error("database schema {found} is newer than this build supports ({supported})")]
    NewerSchema { found: u32, supported: u32 },
    #[error("snapshot {} already exists; snapshots are never overwritten", .0.display())]
    SnapshotExists(PathBuf),
    #[error("database {} does not exist", .0.display())]
    Missing(PathBuf),
    #[error("{} failed its integrity check: {detail}", path.display())]
    Corrupt { path: PathBuf, detail: String },
    #[error("{action} {}: {source}", path.display())]
    Io {
        action: &'static str,
        path: PathBuf,
        source: std::io::Error,
    },
}

/// An event as committed, with its position in the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredEvent {
    pub seq: u64,
    pub recorded_at: Timestamp,
    pub event: Event,
}

pub struct Store {
    conn: Connection,
    log_id: String,
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS events (
    seq         INTEGER PRIMARY KEY AUTOINCREMENT,
    recorded_at INTEGER NOT NULL,
    payload     TEXT    NOT NULL
);
";

const INSERT_EVENT: &str = "INSERT INTO events (recorded_at, payload) VALUES (?1, ?2)";

impl Store {
    /// Open or create the database at `path`.
    #[allow(clippy::disallowed_methods)] // this is the one sanctioned place
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self, StoreError> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self, StoreError> {
        let found: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if found > SCHEMA_VERSION {
            return Err(StoreError::NewerSchema {
                found,
                supported: SCHEMA_VERSION,
            });
        }
        conn.execute_batch(SCHEMA)?;
        if found < SCHEMA_VERSION {
            conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        conn.execute(
            "INSERT OR IGNORE INTO meta (key, value) VALUES ('log_id', ?1)",
            params![new_log_id()],
        )?;
        let log_id = conn.query_row("SELECT value FROM meta WHERE key = 'log_id'", [], |row| {
            row.get(0)
        })?;
        Ok(Self { conn, log_id })
    }

    /// Identifies this event log. Assigned when the database is created and
    /// never changed, so a sequence number is meaningful only with its log id.
    pub fn log_id(&self) -> &str {
        &self.log_id
    }

    /// The schema version recorded in the database.
    pub fn schema_version(&self) -> Result<u32, StoreError> {
        Ok(self
            .conn
            .pragma_query_value(None, "user_version", |row| row.get(0))?)
    }

    /// Append events atomically; returns their sequence numbers in order.
    pub fn append(
        &mut self,
        recorded_at: Timestamp,
        events: &[Event],
    ) -> Result<Vec<u64>, StoreError> {
        let tx = self.conn.transaction()?;
        let mut seqs = Vec::with_capacity(events.len());
        {
            let mut insert = tx.prepare_cached(INSERT_EVENT)?;
            for event in events {
                let payload = serde_json::to_string(event).map_err(StoreError::Encode)?;
                insert.execute(params![to_i64(recorded_at.as_millis()), payload])?;
                seqs.push(to_u64(tx.last_insert_rowid()));
            }
        }
        tx.commit()?;
        Ok(seqs)
    }

    /// Prove the database takes an append, changing nothing: insert a row
    /// into the event log with the statement [`Store::append`] uses, in a
    /// transaction that is rolled back. A migration that leaves reads
    /// working but breaks appends (a trigger, a constraint, a read-only
    /// file) fails here rather than on the first command.
    pub fn probe_write(&mut self) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        tx.prepare_cached(INSERT_EVENT)?
            .execute(params![0_i64, "{\"write_probe\":true}"])?;
        tx.rollback()?;
        Ok(())
    }

    /// Events with `seq > after`, oldest first, at most `limit` of them.
    pub fn read_after(&self, after: u64, limit: usize) -> Result<Vec<StoredEvent>, StoreError> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT seq, recorded_at, payload FROM events WHERE seq > ?1 ORDER BY seq LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![to_i64(after), to_i64(limit as u64)], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (seq, recorded_at, payload) = row?;
            let seq = to_u64(seq);
            let event = serde_json::from_str(&payload)
                .map_err(|source| StoreError::Payload { seq, source })?;
            out.push(StoredEvent {
                seq,
                recorded_at: Timestamp::from_millis(to_u64(recorded_at)),
                event,
            });
        }
        Ok(out)
    }

    pub fn latest_seq(&self) -> Result<u64, StoreError> {
        let seq: i64 =
            self.conn
                .query_row("SELECT COALESCE(MAX(seq), 0) FROM events", [], |row| {
                    row.get(0)
                })?;
        Ok(to_u64(seq))
    }

    /// Rebuild the projection by folding the whole log.
    pub fn load_state(&self) -> Result<State, StoreError> {
        let mut state = State::default();
        let mut after = 0;
        loop {
            let batch = self.read_after(after, 1_000)?;
            let Some(last) = batch.last() else {
                return Ok(state);
            };
            after = last.seq;
            for stored in &batch {
                state.apply(&stored.event);
            }
        }
    }
}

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

/// Helpers for other crates' tests, behind the `test-support` feature.
#[cfg(feature = "test-support")]
pub mod testing {
    use super::*;

    /// Append an event whose payload no build can decode, standing in for a
    /// log written by a version whose event format this build cannot read.
    pub fn append_undecodable_event(db: &Path) -> Result<(), StoreError> {
        let store = Store::open(db)?;
        store.conn.execute(
            "INSERT INTO events (recorded_at, payload) VALUES (1, '{\"not\":\"an event\"}')",
            [],
        )?;
        Ok(())
    }

    /// Make every append fail while reads keep working, standing in for a
    /// migration that broke the event log's writes.
    pub fn refuse_appends(db: &Path) -> Result<(), StoreError> {
        let store = Store::open(db)?;
        store.conn.execute_batch(
            "CREATE TRIGGER no_append BEFORE INSERT ON events \
             BEGIN SELECT RAISE(ABORT, 'broken by a migration'); END",
        )?;
        Ok(())
    }
}

fn io_err(action: &'static str, path: &Path) -> impl FnOnce(std::io::Error) -> StoreError + use<> {
    let path = path.to_owned();
    move |source| StoreError::Io {
        action,
        path,
        source,
    }
}

fn remove_file_if_present(path: &Path) -> Result<(), StoreError> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(io_err("removing", path)(err)),
    }
}

/// Flush a file to disk. Windows flushes only handles opened for writing.
fn sync_file(path: &Path) -> Result<(), StoreError> {
    std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .and_then(|file| file.sync_all())
        .map_err(io_err("syncing", path))
}

/// Make a rename durable. On Unix that needs an fsync of the directory; on
/// Windows NTFS journals the rename itself and a directory cannot be opened
/// for flushing without extra flags, so this is a no-op there.
fn sync_parent(path: &Path) {
    #[cfg(unix)]
    if let Some(dir) = path.parent()
        && let Ok(dir) = std::fs::File::open(dir)
    {
        let _ = dir.sync_all();
    }
    #[cfg(not(unix))]
    let _ = path;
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

/// `state.sqlite` plus a suffix, e.g. `state.sqlite-wal`.
fn sidecar(db: &Path, suffix: &str) -> PathBuf {
    let mut name = db.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// A random (version 4) UUID as 32 lowercase hex digits, from the OS
/// random number generator.
fn new_log_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

// SQLite integers are i64; sequence numbers and timestamps are never negative.
fn to_i64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn to_u64(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use oneiric_core::ThreadId;

    use super::*;

    fn created(id: u64) -> Event {
        Event::ThreadCreated {
            thread_id: ThreadId::new(id),
            title: format!("thread {id}"),
            created_at: Timestamp::from_millis(10),
        }
    }

    #[test]
    fn append_assigns_increasing_sequence_numbers() {
        let mut store = Store::open_in_memory().unwrap();
        let first = store
            .append(Timestamp::from_millis(1), &[created(1)])
            .unwrap();
        let next = store
            .append(Timestamp::from_millis(2), &[created(2), created(3)])
            .unwrap();
        assert_eq!(first, vec![1]);
        assert_eq!(next, vec![2, 3]);
        assert_eq!(store.latest_seq().unwrap(), 3);
    }

    #[test]
    fn each_new_log_gets_its_own_id() {
        let a = Store::open_in_memory().unwrap();
        let b = Store::open_in_memory().unwrap();
        assert_eq!(a.log_id().len(), 32);
        assert_ne!(a.log_id(), b.log_id());
    }

    #[test]
    fn read_after_returns_only_later_events() {
        let mut store = Store::open_in_memory().unwrap();
        store
            .append(
                Timestamp::from_millis(1),
                &[created(1), created(2), created(3)],
            )
            .unwrap();
        let later: Vec<u64> = store
            .read_after(1, 10)
            .unwrap()
            .into_iter()
            .map(|e| e.seq)
            .collect();
        assert_eq!(later, vec![2, 3]);
    }

    #[test]
    fn state_survives_reopening_the_file() {
        let dir = std::env::temp_dir().join(format!("oneiric-store-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.sqlite");
        let _ = std::fs::remove_file(&path);
        {
            let mut store = Store::open(&path).unwrap();
            store
                .append(Timestamp::from_millis(1), &[created(5)])
                .unwrap();
        }
        let original_log_id = Store::open(&path).unwrap().log_id().to_owned();
        let reopened = Store::open(&path).unwrap();
        assert_eq!(
            reopened.log_id(),
            original_log_id,
            "log id must survive reopening"
        );
        let state = reopened.load_state().unwrap();
        assert!(state.threads.contains_key(&ThreadId::new(5)));
        drop(reopened);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "oneiric-store-{name}-{}-{}",
            std::process::id(),
            new_log_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_new_database_records_the_schema_version() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
    }

    #[test]
    fn opening_a_database_from_a_newer_schema_fails() {
        let dir = temp_dir("newer");
        let path = dir.join("state.sqlite");
        drop(Store::open(&path).unwrap());
        {
            #[allow(clippy::disallowed_methods)]
            let conn = Connection::open(&path).unwrap();
            conn.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
                .unwrap();
        }
        match Store::open(&path) {
            Err(StoreError::NewerSchema { found, supported }) => {
                assert_eq!(found, SCHEMA_VERSION + 1);
                assert_eq!(supported, SCHEMA_VERSION);
            }
            other => panic!("expected NewerSchema, got {:?}", other.map(|_| ())),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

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

    fn refuse_appends(store: &Store) {
        store
            .conn
            .execute_batch(
                "CREATE TRIGGER no_append BEFORE INSERT ON events \
                 BEGIN SELECT RAISE(ABORT, 'broken by a migration'); END",
            )
            .unwrap();
    }

    /// Re-check finding 2: a migration can leave reads working and break
    /// every append; the trial must find out before it reports ready.
    #[test]
    fn the_write_probe_fails_when_appends_are_refused() {
        let mut store = Store::open_in_memory().unwrap();
        refuse_appends(&store);
        assert!(store.probe_write().is_err());
    }

    #[test]
    fn the_write_probe_leaves_no_trace() {
        let mut store = Store::open_in_memory().unwrap();
        store.probe_write().unwrap();
        assert_eq!(store.latest_seq().unwrap(), 0);
        let seqs = store
            .append(Timestamp::from_millis(1), &[created(1)])
            .unwrap();
        assert_eq!(seqs, vec![1], "the probe used up a sequence number");
    }
}
