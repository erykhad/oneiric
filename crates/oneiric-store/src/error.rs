//! [`StoreError`]: everything that can go wrong in the event log or with the
//! database file.

use std::path::{Path, PathBuf};

use crate::EffectId;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("corrupt event payload at seq {seq}: {source}")]
    Payload { seq: u64, source: serde_json::Error },
    #[error("corrupt effect payload for {id}: {source}")]
    EffectPayload {
        id: EffectId,
        source: serde_json::Error,
    },
    #[error("could not encode event or effect: {0}")]
    Encode(serde_json::Error),
    #[error("{0} is not pending: it was finished already, or never committed")]
    EffectNotPending(EffectId),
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

pub(crate) fn io_err(
    action: &'static str,
    path: &Path,
) -> impl FnOnce(std::io::Error) -> StoreError + use<> {
    let path = path.to_owned();
    move |source| StoreError::Io {
        action,
        path,
        source,
    }
}
