//! The event log and its outbox: [`Store`] commits a decision's events and
//! effects in one transaction, reads events back in order, folds them into
//! the projection, reads one thread's events backwards (its transcript),
//! and lists the effects not yet finished. Every SQL
//! statement that touches the log or the outbox is here.

use std::fmt;
use std::path::Path;

use oneiric_core::{Decision, Effect, Event, State, Subject, ThreadId, Timestamp};
use rusqlite::{Connection, Transaction, params};

use crate::{SCHEMA_VERSION, StoreError, encoding};

/// An event as committed, with its position in the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredEvent {
    pub seq: u64,
    pub recorded_at: Timestamp,
    pub event: Event,
}

/// An effect's place in the outbox, assigned when it is committed and
/// never used again, so a stale id cannot finish a later effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EffectId(u64);

impl EffectId {
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for EffectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "effect-{}", self.0)
    }
}

/// An effect that was committed and has not been finished.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingEffect {
    pub id: EffectId,
    pub effect: Effect,
}

/// Where one commit put its events and effects, in the decision's order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Committed {
    pub seqs: Vec<u64>,
    pub effects: Vec<EffectId>,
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
    payload     TEXT    NOT NULL,
    -- The thread the event is about, or NULL (schema 8), so a thread's
    -- transcript is read without the rest of the log.
    thread_id   INTEGER
);
-- Effects committed and not yet finished (schema 2). A row is deleted in
-- the transaction that commits the effect's result.
CREATE TABLE IF NOT EXISTS outbox (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    recorded_at INTEGER NOT NULL,
    payload     TEXT    NOT NULL
);
";

const INSERT_EVENT: &str =
    "INSERT INTO events (recorded_at, payload, thread_id) VALUES (?1, ?2, ?3)";

/// Indexes events by thread; created once the column exists (schema 8).
const THREAD_INDEX: &str = "CREATE INDEX IF NOT EXISTS events_by_thread ON events (thread_id, seq)";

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
        if found < 8 {
            add_thread_ids(&conn)?;
        }
        conn.execute_batch(THREAD_INDEX)?;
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

    /// Append events atomically, with no effect; returns their sequence
    /// numbers in order.
    pub fn append(
        &mut self,
        recorded_at: Timestamp,
        events: &[Event],
    ) -> Result<Vec<u64>, StoreError> {
        let decision = Decision::from(events.to_vec());
        Ok(self.commit(recorded_at, &decision, None)?.seqs)
    }

    /// Commit a decision in one transaction: append its events, put its
    /// effects in the outbox, and, if it is the result of the effect
    /// `finishes`, take that effect out. All of it or nothing is
    /// committed, so an effect is pending if and only if the events it
    /// came with were committed and its result was not. Finishing an
    /// effect that is not pending fails with
    /// [`StoreError::EffectNotPending`] and commits nothing.
    pub fn commit(
        &mut self,
        recorded_at: Timestamp,
        decision: &Decision,
        finishes: Option<EffectId>,
    ) -> Result<Committed, StoreError> {
        let at = to_i64(recorded_at.as_millis());
        let tx = self.conn.transaction()?;
        if let Some(id) = finishes {
            finish(&tx, id)?;
        }
        let mut seqs = Vec::with_capacity(decision.events.len());
        {
            let mut insert = tx.prepare_cached(INSERT_EVENT)?;
            for event in &decision.events {
                let payload = encoding::encode(event).map_err(StoreError::Encode)?;
                insert.execute(params![at, payload, thread_of(event)])?;
                seqs.push(to_u64(tx.last_insert_rowid()));
            }
        }
        let mut effects = Vec::with_capacity(decision.effects.len());
        {
            let mut insert =
                tx.prepare_cached("INSERT INTO outbox (recorded_at, payload) VALUES (?1, ?2)")?;
            for effect in &decision.effects {
                let payload = encoding::encode_effect(effect).map_err(StoreError::Encode)?;
                insert.execute(params![at, payload])?;
                effects.push(EffectId(to_u64(tx.last_insert_rowid())));
            }
        }
        tx.commit()?;
        Ok(Committed { seqs, effects })
    }

    /// Every effect committed and not finished, oldest first, each
    /// decoded on its own: a row this build cannot read is a
    /// [`StoreError::EffectPayload`] in its place and does not hide the
    /// others. Only failing to read the table at all is an error for the
    /// whole call.
    pub fn pending_effects(&self) -> Result<Vec<Result<PendingEffect, StoreError>>, StoreError> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT id, payload FROM outbox ORDER BY id")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, payload) = row?;
            let id = EffectId(to_u64(id));
            out.push(
                encoding::decode_effect(&payload)
                    .map(|effect| PendingEffect { id, effect })
                    .map_err(|source| StoreError::EffectPayload { id, source }),
            );
        }
        Ok(out)
    }

    /// Prove the database takes an append, changing nothing: insert a row
    /// into the event log with the statement [`Store::append`] uses, in a
    /// transaction that is rolled back. A migration that leaves reads
    /// working but breaks appends (a trigger, a constraint, a read-only
    /// file) fails here rather than on the first command.
    pub fn probe_write(&mut self) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        tx.prepare_cached(INSERT_EVENT)?.execute(params![
            0_i64,
            "{\"write_probe\":true}",
            None::<i64>
        ])?;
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
        rows.map(|row| {
            let (seq, recorded_at, payload) = row?;
            stored(seq, recorded_at, &payload)
        })
        .collect()
    }

    /// Thread `thread_id`'s events with `seq < before` (every one, with
    /// `None`), newest first, at most `limit` of them: a thread's
    /// transcript, read backwards a page at a time.
    pub fn thread_events_before(
        &self,
        thread_id: ThreadId,
        before: Option<u64>,
        limit: usize,
    ) -> Result<Vec<StoredEvent>, StoreError> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT seq, recorded_at, payload FROM events \
             WHERE thread_id = ?1 AND seq < ?2 ORDER BY seq DESC LIMIT ?3",
        )?;
        let before = before.map_or(i64::MAX, to_i64);
        let rows = stmt.query_map(
            params![to_i64(thread_id.get()), before, to_i64(limit as u64)],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )?;
        rows.map(|row| {
            let (seq, recorded_at, payload) = row?;
            stored(seq, recorded_at, &payload)
        })
        .collect()
    }

    /// Thread `thread_id`'s events with `seq > after`, oldest first, at
    /// most `limit` of them: a subagent's conversation, read forwards from
    /// where its task started.
    pub fn thread_events_after(
        &self,
        thread_id: ThreadId,
        after: u64,
        limit: usize,
    ) -> Result<Vec<StoredEvent>, StoreError> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT seq, recorded_at, payload FROM events \
             WHERE thread_id = ?1 AND seq > ?2 ORDER BY seq ASC LIMIT ?3",
        )?;
        let rows = stmt.query_map(
            params![to_i64(thread_id.get()), to_i64(after), to_i64(limit as u64)],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )?;
        rows.map(|row| {
            let (seq, recorded_at, payload) = row?;
            stored(seq, recorded_at, &payload)
        })
        .collect()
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

/// Take the effect `id` out of the outbox, in `tx`.
fn finish(tx: &Transaction<'_>, id: EffectId) -> Result<(), StoreError> {
    let removed = tx
        .prepare_cached("DELETE FROM outbox WHERE id = ?1")?
        .execute(params![to_i64(id.get())])?;
    if removed == 0 {
        return Err(StoreError::EffectNotPending(id));
    }
    Ok(())
}

/// A row of the event log, decoded.
fn stored(seq: i64, recorded_at: i64, payload: &str) -> Result<StoredEvent, StoreError> {
    let seq = to_u64(seq);
    let event = encoding::decode(payload).map_err(|source| StoreError::Payload { seq, source })?;
    Ok(StoredEvent {
        seq,
        recorded_at: Timestamp::from_millis(to_u64(recorded_at)),
        event,
    })
}

/// The `thread_id` column of `event`'s row.
fn thread_of(event: &Event) -> Option<i64> {
    match event.subject() {
        Subject::Thread(thread_id) => Some(to_i64(thread_id.get())),
        Subject::Project(_) => None,
    }
}

/// Migrate to schema 8: give `events` its `thread_id` column, filled in
/// from each event. A row this build cannot decode keeps `NULL` (loading
/// the log refuses it anyway).
fn add_thread_ids(conn: &Connection) -> Result<(), StoreError> {
    let has_column = conn
        .prepare("SELECT 1 FROM pragma_table_info('events') WHERE name = 'thread_id'")?
        .exists([])?;
    if !has_column {
        conn.execute_batch("ALTER TABLE events ADD COLUMN thread_id INTEGER")?;
    }
    let rows: Vec<(i64, String)> = conn
        .prepare("SELECT seq, payload FROM events WHERE thread_id IS NULL")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    // One transaction: a long log is one commit, not one per event.
    let tx = conn.unchecked_transaction()?;
    {
        let mut update = tx.prepare("UPDATE events SET thread_id = ?1 WHERE seq = ?2")?;
        for (seq, payload) in rows {
            if let Some(thread_id) = encoding::decode(&payload).ok().as_ref().and_then(thread_of) {
                update.execute(params![thread_id, seq])?;
            }
        }
    }
    tx.commit()?;
    Ok(())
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

    /// Put an effect whose payload no build can decode in the outbox,
    /// standing in for a row this build cannot read; returns its id.
    pub fn append_undecodable_effect(db: &Path) -> Result<EffectId, StoreError> {
        let store = Store::open(db)?;
        store.conn.execute(
            "INSERT INTO outbox (recorded_at, payload) VALUES (1, '{\"not\":\"an effect\"}')",
            [],
        )?;
        Ok(EffectId(to_u64(store.conn.last_insert_rowid())))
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
            parent: None,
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
    use oneiric_core::{Decision, Effect, ThreadId, WorkingFolder};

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

    /// A log from a build at 18 opens and reads as it did, and is then at
    /// 19, which that build refuses (the test above).
    #[test]
    fn a_database_from_schema_18_reads_as_it_did() {
        let dir = temp_dir("schema-18");
        let path = dir.join("state.sqlite");
        drop(Store::open(&path).unwrap());
        {
            #[allow(clippy::disallowed_methods)]
            let conn = Connection::open(&path).unwrap();
            conn.pragma_update(None, "user_version", 18).unwrap();
            for payload in [
                r#"{"type":"thread_created","thread_id":1,"title":"Add export","created_at":1}"#,
                r#"{"type":"turn_started","thread_id":1,"turn":1,"text":"add it","started_at":2}"#,
                r#"{"type":"message_queued","thread_id":1,"message_id":1,"text":"and test it"}"#,
                r#"{"type":"approval_requested","thread_id":1,"turn":1,"request_id":"r1","tool":"Bash","subject":"ls","requested_at":3}"#,
            ] {
                conn.execute(
                    "INSERT INTO events (recorded_at, payload, thread_id) VALUES (1, ?1, 1)",
                    params![payload],
                )
                .unwrap();
            }
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(store.schema_version().unwrap(), 19);
        let state = store.load_state().unwrap();
        let thread = &state.threads[&ThreadId::new(1)];
        assert_eq!((&thread.parent, thread.reported), (&None, false));
        assert_eq!(thread.queue[0].origin, oneiric_core::MessageOrigin::User);
        let turn = thread.turn.as_ref().unwrap();
        assert_eq!(turn.origin, oneiric_core::MessageOrigin::User);
        assert_eq!(turn.approvals[0].request.asked_by, None);
        drop(store);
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

    /// An effect on `thread`.
    fn run(thread: u64) -> Effect {
        Effect::RunTurn {
            model: None,
            thread_id: ThreadId::new(thread),
            turn: 1,
            text: "hi".into(),
            folder: WorkingFolder::Home,
            resume: None,
            auto_resume: None,
            permission_mode: None,
        }
    }

    fn decision(events: Vec<Event>, effects: Vec<Effect>) -> Decision {
        Decision { events, effects }
    }

    fn at(millis: u64) -> Timestamp {
        Timestamp::from_millis(millis)
    }

    /// Every pending effect in `store`, each of which must decode.
    fn pending(store: &Store) -> Vec<PendingEffect> {
        let rows = store.pending_effects().unwrap();
        rows.into_iter().map(Result::unwrap).collect()
    }

    #[test]
    fn effects_are_committed_with_their_events_in_order() {
        let mut store = Store::open_in_memory().unwrap();
        let both = decision(vec![created(1)], vec![run(1), run(2)]);
        let committed = store.commit(at(1), &both, None).unwrap();
        assert_eq!(committed.seqs, vec![1]);
        let [first, second] = committed.effects[..] else {
            panic!("expected two effects, got {:?}", committed.effects);
        };
        assert!(first < second);
        assert_eq!(
            pending(&store),
            vec![
                PendingEffect {
                    id: first,
                    effect: run(1),
                },
                PendingEffect {
                    id: second,
                    effect: run(2),
                },
            ]
        );
    }

    #[test]
    fn a_result_finishes_its_effect_in_the_same_transaction() {
        let mut store = Store::open_in_memory().unwrap();
        let asked = store
            .commit(at(1), &decision(vec![], vec![run(1)]), None)
            .unwrap();
        let result = decision(vec![created(2)], vec![]);
        let finished = store
            .commit(at(2), &result, Some(asked.effects[0]))
            .unwrap();
        assert_eq!(finished.seqs, vec![1]);
        assert_eq!(pending(&store), vec![]);
    }

    #[test]
    fn finishing_an_effect_twice_commits_nothing_the_second_time() {
        let mut store = Store::open_in_memory().unwrap();
        let id = store
            .commit(at(1), &decision(vec![], vec![run(1)]), None)
            .unwrap()
            .effects[0];
        store.commit(at(2), &Decision::default(), Some(id)).unwrap();
        let again = decision(vec![created(3)], vec![run(3)]);
        match store.commit(at(3), &again, Some(id)) {
            Err(StoreError::EffectNotPending(not)) => assert_eq!(not, id),
            other => panic!("expected EffectNotPending, got {other:?}"),
        }
        assert_eq!(store.latest_seq().unwrap(), 0);
        assert_eq!(pending(&store), vec![]);
    }

    #[test]
    fn an_effect_exists_only_if_its_events_were_committed() {
        let mut store = Store::open_in_memory().unwrap();
        refuse_appends(&store);
        let refused = decision(vec![created(1)], vec![run(1)]);
        assert!(store.commit(at(1), &refused, None).is_err());
        assert_eq!(pending(&store), vec![]);
    }

    #[test]
    fn an_effect_id_is_never_used_again() {
        let mut store = Store::open_in_memory().unwrap();
        let ask = decision(vec![], vec![run(1)]);
        let first = store.commit(at(1), &ask, None).unwrap().effects[0];
        store
            .commit(at(2), &Decision::default(), Some(first))
            .unwrap();
        let second = store.commit(at(3), &ask, None).unwrap().effects[0];
        assert!(second > first);
    }

    #[test]
    fn pending_effects_survive_reopening_the_file() {
        let dir = temp_dir("pending");
        let path = dir.join("state.sqlite");
        let id = Store::open(&path)
            .unwrap()
            .commit(at(1), &decision(vec![created(1)], vec![run(1)]), None)
            .unwrap()
            .effects[0];
        assert_eq!(
            pending(&Store::open(&path).unwrap()),
            vec![PendingEffect { id, effect: run(1) }]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_undecodable_effect_does_not_hide_the_others() {
        let dir = temp_dir("undecodable-effect");
        let path = dir.join("state.sqlite");
        let bad = testing::append_undecodable_effect(&path).unwrap();
        let good = Store::open(&path)
            .unwrap()
            .commit(at(1), &decision(vec![], vec![run(1)]), None)
            .unwrap()
            .effects[0];
        let rows = Store::open(&path).unwrap().pending_effects().unwrap();
        let [first, second] = &rows[..] else {
            panic!("expected two rows, got {rows:?}");
        };
        assert!(
            matches!(first, Err(StoreError::EffectPayload { id, .. }) if *id == bad),
            "{first:?}"
        );
        assert_eq!(
            second.as_ref().unwrap(),
            &PendingEffect {
                id: good,
                effect: run(1),
            }
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_threads_events_are_read_newest_first_a_page_at_a_time() {
        let mut store = Store::open_in_memory().unwrap();
        let renamed = |id: u64, title: &str| Event::ThreadRenamed {
            thread_id: ThreadId::new(id),
            title: title.into(),
        };
        store
            .append(
                at(1),
                &[
                    created(1),
                    created(2),
                    renamed(1, "a"),
                    renamed(2, "b"),
                    renamed(1, "c"),
                ],
            )
            .unwrap();
        let seqs = |events: Vec<StoredEvent>| events.iter().map(|e| e.seq).collect::<Vec<_>>();
        let thread = ThreadId::new(1);
        assert_eq!(
            seqs(store.thread_events_before(thread, None, 10).unwrap()),
            [5, 3, 1]
        );
        assert_eq!(
            seqs(store.thread_events_before(thread, None, 2).unwrap()),
            [5, 3]
        );
        assert_eq!(
            seqs(store.thread_events_after(thread, 0, 10).unwrap()),
            [1, 3, 5]
        );
        assert_eq!(seqs(store.thread_events_after(thread, 1, 1).unwrap()), [3]);
        assert_eq!(
            seqs(store.thread_events_before(thread, Some(3), 10).unwrap()),
            [1]
        );
        assert_eq!(
            seqs(
                store
                    .thread_events_before(ThreadId::new(9), None, 10)
                    .unwrap()
            ),
            Vec::<u64>::new()
        );
    }

    #[test]
    fn a_database_from_schema_7_learns_each_events_thread() {
        let dir = temp_dir("schema-7");
        let path = dir.join("state.sqlite");
        {
            #[allow(clippy::disallowed_methods)]
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 CREATE TABLE events (
                     seq INTEGER PRIMARY KEY AUTOINCREMENT,
                     recorded_at INTEGER NOT NULL,
                     payload TEXT NOT NULL
                 );
                 PRAGMA user_version = 7;",
            )
            .unwrap();
            for event in [created(1), created(2)] {
                conn.execute(
                    "INSERT INTO events (recorded_at, payload) VALUES (1, ?1)",
                    params![encoding::encode(&event).unwrap()],
                )
                .unwrap();
            }
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
        let found = store
            .thread_events_before(ThreadId::new(2), None, 10)
            .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].event, created(2));
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_database_from_before_the_outbox_takes_effects() {
        let dir = temp_dir("schema-1");
        let path = dir.join("state.sqlite");
        {
            #[allow(clippy::disallowed_methods)]
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 CREATE TABLE events (
                     seq INTEGER PRIMARY KEY AUTOINCREMENT,
                     recorded_at INTEGER NOT NULL,
                     payload TEXT NOT NULL
                 );
                 PRAGMA user_version = 1;",
            )
            .unwrap();
        }
        let mut store = Store::open(&path).unwrap();
        assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
        store
            .commit(at(1), &decision(vec![], vec![run(1)]), None)
            .unwrap();
        assert_eq!(pending(&store).len(), 1);
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
