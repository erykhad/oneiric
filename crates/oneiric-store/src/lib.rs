//! Durable event log in a single SQLite file (WAL mode, one writer).
//!
//! Today the store keeps the event log (projects and threads alike) and
//! rebuilds the projection by folding it on open. Persisted projections,
//! command receipts and the outbox join it in the same transaction as they
//! are needed.
//!
//! Modules: `event_log` is the event log ([`Store`]), `file` the database
//! file's lifecycle under the database lock (snapshot, restore, remove),
//! and `encoding` the on-disk event format, pinned by a test.

mod encoding;
mod error;
mod event_log;
mod file;

pub use error::StoreError;
pub use event_log::{Store, StoredEvent};
pub use file::{footprint, remove, restore, snapshot};

/// The schema this build writes, kept in SQLite's `user_version`. Bump it with
/// every migration. A database from a newer build is refused rather than
/// misread; the updater restores a snapshot instead of migrating down.
pub const SCHEMA_VERSION: u32 = 1;

#[cfg(feature = "test-support")]
pub use event_log::testing;
