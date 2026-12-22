//! What terminals showed, on disk: a JSON file per thread, written whole.

use std::io;
use std::path::{Path, PathBuf};

use oneiric_core::ThreadId;
use oneiric_protocol::terminal::{WireBlock, WireTerminalKind};
use serde::{Deserialize, Serialize};

/// A terminal, as it was.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Kept {
    pub id: u64,
    pub tab: u64,
    pub kind: WireTerminalKind,
    /// The program it ran, and whether that is the agent's shell. Files
    /// from before these were kept have neither.
    #[serde(default)]
    pub shell: Option<String>,
    #[serde(default)]
    pub agents_shell: bool,
    pub folder: String,
    pub cols: u16,
    pub rows: u16,
    /// What it showed, as text that draws it.
    pub text: String,
    pub blocks: Vec<WireBlock>,
}

#[derive(Debug, Serialize, Deserialize)]
struct File {
    terminals: Vec<Kept>,
}

fn path(dir: &Path, thread_id: ThreadId) -> PathBuf {
    dir.join(format!("thread-{}.json", thread_id.get()))
}

pub(super) fn write(dir: &Path, thread_id: ThreadId, terminals: &[Kept]) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let file = File {
        terminals: terminals.to_vec(),
    };
    let json = serde_json::to_vec(&file).map_err(io::Error::other)?;
    oneiric_install::write_atomic(&path(dir, thread_id), &json)
}

/// What was written for `thread_id`; none if nothing was, or it cannot be
/// read (it is only what a terminal showed).
pub(super) fn read(dir: &Path, thread_id: ThreadId) -> Vec<Kept> {
    let path = path(dir, thread_id);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Vec::new(),
        Err(err) => {
            tracing::warn!(%thread_id, %err, "a thread's terminals cannot be read");
            return Vec::new();
        }
    };
    match serde_json::from_slice::<File>(&bytes) {
        Ok(file) => file.terminals,
        Err(err) => {
            tracing::warn!(%thread_id, %err, "a thread's terminals cannot be read");
            Vec::new()
        }
    }
}

pub(super) fn remove(dir: &Path, thread_id: ThreadId) {
    if let Err(err) = std::fs::remove_file(path(dir, thread_id))
        && err.kind() != io::ErrorKind::NotFound
    {
        tracing::warn!(%thread_id, %err, "a thread's terminals were not removed");
    }
}

/// The threads something was written for.
pub(super) fn threads(dir: &Path) -> Vec<ThreadId> {
    let Ok(files) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    files
        .flatten()
        .filter_map(|file| {
            let name = file.file_name();
            let id = name.to_str()?.strip_prefix("thread-")?;
            Some(ThreadId::new(id.strip_suffix(".json")?.parse().ok()?))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use oneiric_protocol::terminal::WireBlockState;

    use super::*;

    #[test]
    fn terminals_are_read_as_they_were_written() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().join("terminals");
        let thread = ThreadId::new(7);
        assert_eq!(read(&dir, thread), []);
        assert_eq!(threads(&dir), []);
        let kept = Kept {
            id: 3,
            tab: 3,
            kind: WireTerminalKind::Shell,
            shell: Some("/bin/bash".into()),
            agents_shell: true,
            folder: "/work".into(),
            cols: 80,
            rows: 24,
            text: "\u{1b}[1m$ ls\r\n".into(),
            blocks: vec![WireBlock {
                id: 1,
                command: Some("ls".into()),
                state: WireBlockState::Running,
            }],
        };
        write(&dir, thread, std::slice::from_ref(&kept)).unwrap();
        assert_eq!(read(&dir, thread), [kept]);
        assert_eq!(threads(&dir), [thread]);
        std::fs::write(path(&dir, thread), "{").unwrap();
        assert_eq!(read(&dir, thread), []);
        remove(&dir, thread);
        remove(&dir, thread);
        assert_eq!(threads(&dir), []);
    }
}
