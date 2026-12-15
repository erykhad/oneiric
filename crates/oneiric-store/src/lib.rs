//! Durable event log in a single SQLite file (WAL mode, one writer).
//!
//! Today the store keeps the event log and rebuilds the projection by folding
//! it on open. Persisted projections, command receipts and the outbox join it
//! in the same transaction as they are needed.

use std::path::{Path, PathBuf};

use oneiric_core::{Event, State, Timestamp};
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
            let mut insert =
                tx.prepare_cached("INSERT INTO events (recorded_at, payload) VALUES (?1, ?2)")?;
            for event in events {
                let payload = serde_json::to_string(event).map_err(StoreError::Encode)?;
                insert.execute(params![to_i64(recorded_at.as_millis()), payload])?;
                seqs.push(to_u64(tx.last_insert_rowid()));
            }
        }
        tx.commit()?;
        Ok(seqs)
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

/// Copy the database at `db` into a new, self-contained file at `dest` with
/// `VACUUM INTO`. Committed writes still in the WAL are included. Nothing is
/// migrated, and `dest` must not exist: one snapshot per update, never
/// overwritten, so a retried update cannot replace the good copy.
pub fn snapshot(db: &Path, dest: &Path) -> Result<(), StoreError> {
    if dest.exists() {
        return Err(StoreError::SnapshotExists(dest.to_owned()));
    }
    if !db.is_file() {
        return Err(StoreError::Missing(db.to_owned()));
    }
    #[allow(clippy::disallowed_methods)] // a raw open: no schema init on a snapshot source
    let conn = Connection::open_with_flags(
        db,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let dest_text = dest.to_str().ok_or_else(|| StoreError::Io {
        action: "snapshot to",
        path: dest.to_owned(),
        source: std::io::Error::new(std::io::ErrorKind::InvalidInput, "path is not UTF-8"),
    })?;
    conn.execute("VACUUM INTO ?1", params![dest_text])?;
    Ok(())
}

/// Replace the database at `db` with the snapshot at `snapshot`. No process
/// may have `db` open. The WAL and shared-memory files are removed first so
/// none of their frames are replayed over the restored file. The snapshot is
/// kept.
pub fn restore(snapshot: &Path, db: &Path) -> Result<(), StoreError> {
    let io = |action, path: &Path| {
        let path = path.to_owned();
        move |source| StoreError::Io {
            action,
            path,
            source,
        }
    };
    if !snapshot.is_file() {
        return Err(StoreError::Missing(snapshot.to_owned()));
    }
    for suffix in ["-wal", "-shm"] {
        let side = sidecar(db, suffix);
        match std::fs::remove_file(&side) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(io("removing", &side)(err)),
        }
    }
    let staging = sidecar(db, "-restore");
    std::fs::copy(snapshot, &staging).map_err(io("copying snapshot to", &staging))?;
    // Windows flushes only handles opened for writing.
    std::fs::OpenOptions::new()
        .write(true)
        .open(&staging)
        .and_then(|file| file.sync_all())
        .map_err(io("syncing", &staging))?;
    std::fs::rename(&staging, db).map_err(io("replacing", db))?;
    Ok(())
}

/// Delete the database at `db` with its WAL and shared-memory files, for
/// rolling back to "no database yet". No process may have it open. Missing
/// files are not an error.
pub fn remove(db: &Path) -> Result<(), StoreError> {
    for path in [db.to_owned(), sidecar(db, "-wal"), sidecar(db, "-shm")] {
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(source) => {
                return Err(StoreError::Io {
                    action: "removing",
                    path,
                    source,
                });
            }
        }
    }
    Ok(())
}

/// `state.sqlite` plus a suffix, e.g. `state.sqlite-wal`.
fn sidecar(db: &Path, suffix: &str) -> PathBuf {
    let mut name = db.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// A random 128-bit id in hex. `RandomState` is seeded from the OS, so no extra
/// dependency is needed for an identifier that only has to be unique.
fn new_log_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    let half = || {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos()),
        );
        hasher.finish()
    };
    format!("{:016x}{:016x}", half(), half())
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
        snapshot(&path, &snapshot_path).unwrap();
        {
            let mut store = Store::open(&path).unwrap();
            store
                .append(Timestamp::from_millis(2), &[created(2)])
                .unwrap();
        }
        restore(&snapshot_path, &path).unwrap();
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
        snapshot(&path, &snapshot_path).unwrap();
        drop(store);
        restore(&snapshot_path, &path).unwrap();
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
            snapshot(&path, &snapshot_path),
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
        remove(&path).unwrap();
        assert!(!path.exists());
        assert!(!sidecar(&path, "-wal").exists());
        remove(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn snapshotting_a_missing_database_fails_without_creating_it() {
        let dir = temp_dir("missing");
        let path = dir.join("state.sqlite");
        assert!(snapshot(&path, &dir.join("snapshot.sqlite")).is_err());
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
