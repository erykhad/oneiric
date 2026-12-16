//! Durable event log in a single SQLite file (WAL mode, one writer).
//!
//! Today the store keeps the event log and rebuilds the projection by folding
//! it on open. Persisted projections, command receipts and the outbox join it
//! in the same transaction as they are needed.

use std::io::Write;
use std::path::{Path, PathBuf};

mod encoding;

use oneiric_core::{Event, State, Timestamp};
use rusqlite::{Connection, OpenFlags, params};
use serde::{Deserialize, Serialize};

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
    #[error("database {} is in use by another process (a running oneiricd or updater)", .0.display())]
    Locked(PathBuf),
    #[error("{} is already fenced by {found}", db.display())]
    Fenced { db: PathBuf, found: Fence },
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
                let payload = encoding::encode(event).map_err(StoreError::Encode)?;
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
            let event =
                encoding::decode(&payload).map_err(|source| StoreError::Payload { seq, source })?;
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

/// The exclusive claim on one database file. Only its holder may open the
/// database for writing, snapshot it, restore it or remove it.
///
/// `oneiricd` takes it at startup and holds it for its whole life; the
/// updater takes it before it snapshots or restores. Holding it therefore
/// also proves that no daemon is using the database, whatever PIDs say.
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

    /// Take the lock, or fail with [`StoreError::Locked`] at once if
    /// another holder has it. The database's directory must exist.
    pub fn try_acquire(db: &Path) -> Result<Self, StoreError> {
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
                return Err(StoreError::Locked(db.to_owned()));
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
                _ => return Err(StoreError::Locked(db.to_owned())),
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

    /// Bytes the database occupies now: the main file plus its WAL.
    pub fn footprint(&self) -> u64 {
        footprint(&self.db)
    }

    /// Copy the database into a new, self-contained file at `dest` with
    /// `VACUUM INTO`. Committed writes still in the WAL are included.
    /// Nothing is migrated, and `dest` must not exist.
    ///
    /// The copy is written to `<dest>.partial`, flushed to disk and checked
    /// with `PRAGMA quick_check` before it is renamed to `dest`, so `dest`
    /// either does not exist or is a complete, readable database. A failed
    /// attempt leaves nothing behind.
    pub fn snapshot(&self, dest: &Path) -> Result<(), StoreError> {
        if dest.exists() {
            return Err(StoreError::SnapshotExists(dest.to_owned()));
        }
        if !self.db.is_file() {
            return Err(StoreError::Missing(self.db.clone()));
        }
        let partial = sidecar(dest, ".partial");
        remove_file_if_present(&partial)?;
        let result = self.write_snapshot(&partial, dest);
        if result.is_err() {
            let _ = std::fs::remove_file(&partial);
        }
        result
    }

    fn write_snapshot(&self, partial: &Path, dest: &Path) -> Result<(), StoreError> {
        let partial_text = partial.to_str().ok_or_else(|| StoreError::Io {
            action: "snapshot to",
            path: partial.to_owned(),
            source: std::io::Error::new(std::io::ErrorKind::InvalidInput, "path is not UTF-8"),
        })?;
        {
            #[allow(clippy::disallowed_methods)] // a raw open: no schema init on a snapshot source
            let conn = Connection::open_with_flags(
                &self.db,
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

    /// Replace the database with the snapshot at `snapshot`, which is kept.
    ///
    /// The snapshot is first copied next to the database and flushed; only
    /// then are the WAL and shared-memory files removed (so none of their
    /// frames are replayed over the restored file) and the copy renamed
    /// into place. If the copy fails, the database is untouched.
    pub fn restore(&self, snapshot: &Path) -> Result<(), StoreError> {
        if !snapshot.is_file() {
            return Err(StoreError::Missing(snapshot.to_owned()));
        }
        let staging = sidecar(&self.db, "-restore");
        remove_file_if_present(&staging)?;
        if let Err(err) = std::fs::copy(snapshot, &staging) {
            let _ = std::fs::remove_file(&staging);
            return Err(io_err("copying snapshot to", &staging)(err));
        }
        sync_file(&staging)?;
        for suffix in ["-wal", "-shm"] {
            remove_file_if_present(&sidecar(&self.db, suffix))?;
        }
        std::fs::rename(&staging, &self.db).map_err(io_err("replacing", &self.db))?;
        sync_parent(&self.db);
        Ok(())
    }

    /// Delete the database with its WAL and shared-memory files, for
    /// rolling back to "there was no database". Missing files are not an
    /// error.
    pub fn remove(&self) -> Result<(), StoreError> {
        for path in [
            self.db.clone(),
            sidecar(&self.db, "-wal"),
            sidecar(&self.db, "-shm"),
        ] {
            remove_file_if_present(&path)?;
        }
        Ok(())
    }

    /// Fence the database for `fence`'s update: until the fence is lifted
    /// ([`lift_update_fence_if`]), a daemon that is not that update's
    /// trial refuses to start on it.
    ///
    /// A fence already there is never replaced unless it is this very one
    /// ([`StoreError::Fenced`]): it may belong to an update that still
    /// needs it. The fence is written to a temporary file, flushed and
    /// renamed into place, so a crash never leaves a torn one.
    pub fn fence_for_update(&self, fence: &UpdateFence) -> Result<(), StoreError> {
        let wanted = Fence::Update(fence.clone());
        match update_fence(&self.db)? {
            Some(found) if found != wanted => {
                return Err(StoreError::Fenced {
                    db: self.db.clone(),
                    found,
                });
            }
            _ => {}
        }
        let path = fence_path(&self.db);
        let json = serde_json::to_vec(fence).map_err(StoreError::Encode)?;
        let dir = path.parent().unwrap_or(Path::new("."));
        let mut tmp = tempfile::NamedTempFile::new_in(dir)
            .map_err(io_err("creating a temporary file in", dir))?;
        tmp.write_all(&json)
            .and_then(|()| tmp.as_file().sync_all())
            .map_err(io_err("writing", tmp.path()))?;
        tmp.persist(&path)
            .map_err(|err| io_err("writing", &path)(err.error))?;
        sync_parent(&path);
        Ok(())
    }
}

/// What an update fence (`state.sqlite.updating`) says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fence {
    /// Set by an update with [`DbLock::fence_for_update`].
    Update(UpdateFence),
    /// A fence file that names no update: empty or unreadable (torn by a
    /// crash, or written by hand). It still keeps normal daemons out and
    /// admits no trial.
    Unowned,
}

impl Fence {
    /// The update the fence names, if it names one.
    pub fn update_id(&self) -> Option<&str> {
        match self {
            Self::Update(fence) => Some(&fence.update_id),
            Self::Unowned => None,
        }
    }
}

impl std::fmt::Display for Fence {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Update(fence) => write!(
                f,
                "update {} of the install at {}",
                fence.update_id,
                fence.root.display()
            ),
            Self::Unowned => f.write_str("a fence that names no update"),
        }
    }
}

/// Which run of which update fenced the database, and where its records
/// are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateFence {
    pub update_id: String,
    /// The run of the update (random per run), so a fence an earlier run
    /// of a reused id left is told apart from this run's.
    pub run: String,
    /// The install root whose updater set the fence; its pending record
    /// says whether the update is still in flight.
    pub root: PathBuf,
}

/// Bytes the database at `db` occupies now: the main file plus its WAL
/// (missing files count as empty). Without the database lock this is a
/// moment's reading; [`DbLock::footprint`] measures the same under it.
pub fn footprint(db: &Path) -> u64 {
    [db.to_owned(), sidecar(db, "-wal")]
        .iter()
        .filter_map(|path| std::fs::metadata(path).ok())
        .map(|meta| meta.len())
        .sum()
}

/// The fence on this database, if any (see [`DbLock::fence_for_update`]).
pub fn update_fence(db: &Path) -> Result<Option<Fence>, StoreError> {
    let path = fence_path(db);
    match std::fs::read(&path) {
        Ok(bytes) => Ok(Some(
            serde_json::from_slice(&bytes).map_or(Fence::Unowned, Fence::Update),
        )),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(io_err("reading", &path)(err)),
    }
}

/// Lift the fence on `db` if `expected` accepts it, and return the fence
/// lifted. The fence is read just before it is removed, so a fence that
/// changed hands (lifted, then set by another update, which takes the
/// database lock to do so) is left alone; callers that need the check and
/// the removal to be one step hold the database lock.
pub fn lift_update_fence_if(
    db: &Path,
    expected: impl FnOnce(&Fence) -> bool,
) -> Result<Option<Fence>, StoreError> {
    match update_fence(db)? {
        Some(fence) if expected(&fence) => {
            remove_file_if_present(&fence_path(db))?;
            Ok(Some(fence))
        }
        _ => Ok(None),
    }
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

/// `state.sqlite.updating`: present while an update has fenced `db`.
pub fn fence_path(db: &Path) -> PathBuf {
    sidecar(db, ".updating")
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
        DbLock::try_acquire(&path)
            .unwrap()
            .snapshot(&snapshot_path)
            .unwrap();
        {
            let mut store = Store::open(&path).unwrap();
            store
                .append(Timestamp::from_millis(2), &[created(2)])
                .unwrap();
        }
        DbLock::try_acquire(&path)
            .unwrap()
            .restore(&snapshot_path)
            .unwrap();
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
        DbLock::try_acquire(&path)
            .unwrap()
            .snapshot(&snapshot_path)
            .unwrap();
        drop(store);
        DbLock::try_acquire(&path)
            .unwrap()
            .restore(&snapshot_path)
            .unwrap();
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
            DbLock::try_acquire(&path).unwrap().snapshot(&snapshot_path),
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
        DbLock::try_acquire(&path).unwrap().remove().unwrap();
        assert!(!path.exists());
        assert!(!sidecar(&path, "-wal").exists());
        DbLock::try_acquire(&path).unwrap().remove().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn snapshotting_a_missing_database_fails_without_creating_it() {
        let dir = temp_dir("missing");
        let path = dir.join("state.sqlite");
        assert!(
            DbLock::try_acquire(&path)
                .unwrap()
                .snapshot(&dir.join("snapshot.sqlite"))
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

        assert!(
            DbLock::try_acquire(&path)
                .unwrap()
                .snapshot(&snapshot_path)
                .is_err()
        );
        assert!(!snapshot_path.exists(), "a failed snapshot left a file");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_restore_keeps_the_write_ahead_log() {
        let dir = temp_dir("restore-fails");
        let path = dir.join("state.sqlite");
        let snapshot_path = dir.join("snapshot.sqlite");
        drop(Store::open(&path).unwrap());
        DbLock::try_acquire(&path)
            .unwrap()
            .snapshot(&snapshot_path)
            .unwrap();
        // Committed frames a killed daemon left in the WAL.
        std::fs::write(sidecar(&path, "-wal"), b"frames").unwrap();
        // The copy cannot be written: something occupies its path.
        std::fs::create_dir_all(sidecar(&path, "-restore")).unwrap();
        std::fs::write(sidecar(&path, "-restore").join("x"), b"x").unwrap();

        assert!(
            DbLock::try_acquire(&path)
                .unwrap()
                .restore(&snapshot_path)
                .is_err()
        );
        assert_eq!(std::fs::read(sidecar(&path, "-wal")).unwrap(), b"frames");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_one_holder_gets_the_lock() {
        let dir = temp_dir("lock");
        let path = dir.join("state.sqlite");
        let first = DbLock::try_acquire(&path).unwrap();
        assert!(matches!(
            DbLock::try_acquire(&path),
            Err(StoreError::Locked(_))
        ));
        drop(first);
        DbLock::try_acquire(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Deleting the lock file (by hand, a cleaner, an uninstaller) must not
    /// let a second holder in. Windows can refuse the delete; Unix cannot
    /// (see [`DbLock`]).
    #[cfg(windows)]
    #[test]
    fn a_held_lock_file_cannot_be_deleted() {
        let dir = temp_dir("lock-delete");
        let path = dir.join("state.sqlite");
        let held = DbLock::try_acquire(&path).unwrap();
        assert!(
            std::fs::remove_file(DbLock::lock_path(&path)).is_err(),
            "the held lock file was deleted"
        );
        assert!(
            matches!(DbLock::try_acquire(&path), Err(StoreError::Locked(_))),
            "a second holder got the lock after its file was deleted"
        );
        drop(held);
        DbLock::try_acquire(&path).unwrap();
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
        lock.snapshot(&snapshot_path).unwrap();
        assert!(!sidecar(&snapshot_path, ".partial").exists());
        quick_check(&snapshot_path).unwrap();
        drop(lock);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn update(id: &str, run: &str) -> UpdateFence {
        UpdateFence {
            update_id: id.into(),
            run: run.into(),
            root: PathBuf::from(r"C:\oneiric"),
        }
    }

    #[test]
    fn an_update_fence_is_set_read_and_lifted() {
        let dir = temp_dir("fence");
        let path = dir.join("state.sqlite");
        assert_eq!(update_fence(&path).unwrap(), None);
        let u1 = update("u1", "r1");
        DbLock::try_acquire(&path)
            .unwrap()
            .fence_for_update(&u1)
            .unwrap();
        let fence = update_fence(&path).unwrap().unwrap();
        assert_eq!(fence, Fence::Update(u1));
        assert_eq!(fence.update_id(), Some("u1"));
        assert_eq!(
            lift_update_fence_if(&path, |found| *found == fence).unwrap(),
            Some(fence)
        );
        assert_eq!(lift_update_fence_if(&path, |_| true).unwrap(), None);
        assert_eq!(update_fence(&path).unwrap(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Re-check finding 1: a fence is never written over another update's;
    /// that update may still need it.
    #[test]
    fn a_fence_is_never_written_over_another_updates() {
        let dir = temp_dir("fence-over");
        let path = dir.join("state.sqlite");
        let lock = DbLock::try_acquire(&path).unwrap();
        lock.fence_for_update(&update("u1", "r1")).unwrap();
        for other in [update("u2", "r2"), update("u1", "r-other")] {
            assert!(matches!(
                lock.fence_for_update(&other),
                Err(StoreError::Fenced { .. })
            ));
        }
        assert_eq!(
            update_fence(&path).unwrap(),
            Some(Fence::Update(update("u1", "r1")))
        );
        // The same run may set its own fence again.
        lock.fence_for_update(&update("u1", "r1")).unwrap();
        drop(lock);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_fence_is_lifted_only_when_it_is_the_one_expected() {
        let dir = temp_dir("fence-if");
        let path = dir.join("state.sqlite");
        DbLock::try_acquire(&path)
            .unwrap()
            .fence_for_update(&update("u1", "r1"))
            .unwrap();
        let lifted = lift_update_fence_if(&path, |found| found.update_id() == Some("u2")).unwrap();
        assert_eq!(lifted, None);
        assert!(update_fence(&path).unwrap().is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Re-check finding 6: a fence torn by a crash mid-write (or written by
    /// hand) names no update, but it is still a fence.
    #[test]
    fn an_empty_or_unreadable_fence_is_unowned() {
        let dir = temp_dir("fence-torn");
        let path = dir.join("state.sqlite");
        for text in ["", "u1", "{\"update_id\":\"u1\"}"] {
            std::fs::write(fence_path(&path), text).unwrap();
            assert_eq!(
                update_fence(&path).unwrap(),
                Some(Fence::Unowned),
                "{text:?}"
            );
        }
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
