//! Durable event log in a single SQLite file (WAL mode, one writer).
//!
//! Today the store keeps the event log and rebuilds the projection by folding
//! it on open. Persisted projections, command receipts and the outbox join it
//! in the same transaction as they are needed.

use std::path::Path;

use oneiric_core::{Event, State, Timestamp};
use rusqlite::{Connection, params};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("corrupt event payload at seq {seq}: {source}")]
    Payload { seq: u64, source: serde_json::Error },
    #[error("could not encode event: {0}")]
    Encode(serde_json::Error),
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
        conn.execute_batch(SCHEMA)?;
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
}
