//! The event log: [`Store`] appends events in one transaction, reads them
//! back in order, and folds them into the projection. Every SQL statement
//! that touches the log is here.

use std::path::Path;

use oneiric_core::{Event, State, Timestamp};
use rusqlite::{Connection, params};

use crate::{SCHEMA_VERSION, StoreError, encoding};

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

/// Helpers for other crates' tests, behind the `test-support` feature.
#[cfg(feature = "test-support")]
pub mod testing {
    use std::path::Path;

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

/// Events and directories the crate's unit tests share.
#[cfg(test)]
pub(crate) mod fixtures {
    use oneiric_core::{Event, ThreadId, Timestamp};

    use super::new_log_id;

    /// A thread in no project, created at 10 ms.
    pub(crate) fn created(id: u64) -> Event {
        Event::ThreadCreated {
            thread_id: ThreadId::new(id),
            project_id: None,
            title: format!("thread {id}"),
            created_at: Timestamp::from_millis(10),
        }
    }

    /// A new, empty directory of its own under the system's temp dir.
    pub(crate) fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "oneiric-store-{name}-{}-{}",
            std::process::id(),
            new_log_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
}

#[cfg(test)]
mod tests {
    use oneiric_core::ThreadId;

    use super::fixtures::{created, temp_dir};
    use super::*;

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
