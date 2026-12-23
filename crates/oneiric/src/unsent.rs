//! What the user wrote and has not sent, on disk while the app starts again
//! in a new version (ADR 0030).
//!
//! Each window that restarts writes a file of its own in the app's local
//! config directory, named after its process, so two windows never take each
//! other's. A window that opens takes one that is there and no other window
//! has taken: it holds a lock on it until the words are back in their
//! fields, and then deletes it. If the daemon does not come back, or the app
//! is closed first, the lock ends with the process and the next window has
//! them.

use std::fs::{File, TryLockError};
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};

use oneiric_ui::view_model::unsent::Unsent;

const PREFIX: &str = "unsent-";
const SUFFIX: &str = ".json";

/// This process's file, and the one it took.
#[derive(Debug)]
pub struct UnsentFile {
    path: PathBuf,
    /// Until it is put back.
    taken: Option<Taken>,
}

/// A file a window left for the next one.
#[derive(Debug)]
struct Taken {
    path: PathBuf,
    unsent: Unsent,
    /// Locked, so no other window takes it.
    _file: File,
}

impl Taken {
    /// Take the file at `path`; `None` if another window has it.
    fn take(path: PathBuf) -> io::Result<Option<Self>> {
        let mut file = File::options().read(true).write(true).open(&path)?;
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(err)) => return Err(err),
        }
        // Put back and deleted by another window since it was opened here.
        if !path.try_exists()? {
            return Ok(None);
        }
        let mut text = String::new();
        file.read_to_string(&mut text)?;
        let unsent = serde_json::from_str(&text)?;
        Ok(Some(Self {
            path,
            unsent,
            _file: file,
        }))
    }
}

impl UnsentFile {
    /// Take what a window that was closed to start this one left in `dir`,
    /// if one did. Never fails: a file that cannot be used is logged and
    /// left alone.
    pub fn take(dir: &Path) -> Self {
        let path = dir.join(format!("{PREFIX}{}{SUFFIX}", std::process::id()));
        let taken = left_in(dir).into_iter().find_map(|left| {
            Taken::take(left.clone()).unwrap_or_else(|err| {
                tracing::warn!(path = %left.display(), "unsent text not taken: {err}");
                None
            })
        });
        Self { path, taken }
    }

    /// Have `put_back` put back what was taken, once, and delete its file.
    pub fn restore(&mut self, put_back: impl FnOnce(Unsent)) {
        let Some(taken) = self.taken.take() else {
            return;
        };
        put_back(taken.unsent);
        // Deleted while it is locked, so no window takes it in between.
        delete(&taken.path);
    }

    /// Write `unsent` for the window that starts next.
    pub fn keep(&self, unsent: &Unsent) -> io::Result<()> {
        // Nothing was put back yet, so nothing newer is known.
        if self.taken.is_some() {
            return Ok(());
        }
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        oneiric_install::write_atomic(&self.path, &serde_json::to_vec(unsent)?)
    }

    /// Delete what [`Self::keep`] wrote: no window starts to take it.
    pub fn forget(&self) {
        delete(&self.path);
    }
}

fn delete(path: &Path) {
    match std::fs::remove_file(path) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => {
            tracing::warn!(path = %path.display(), "unsent text not deleted: {err}");
        }
        _ => {}
    }
}

/// The files windows left in `dir`, the oldest first.
fn left_in(dir: &Path) -> Vec<PathBuf> {
    let mut left: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with(PREFIX) && name.ends_with(SUFFIX)
        })
        .map(|entry| {
            let written = entry.metadata().and_then(|metadata| metadata.modified());
            (written.ok(), entry.path())
        })
        .collect();
    left.sort();
    left.into_iter().map(|(_, path)| path).collect()
}

#[cfg(test)]
mod tests {
    use oneiric_ui::view_model::unsent::UnsentDraft;

    use super::*;

    fn draft(text: &str) -> Unsent {
        Unsent {
            draft: UnsentDraft {
                text: text.to_owned(),
                ..UnsentDraft::default()
            },
            ..Unsent::default()
        }
    }

    /// Leave `text` in `dir` as another process would.
    fn leave(dir: &Path, name: &str, text: &str) {
        let other = UnsentFile {
            path: dir.join(name),
            taken: None,
        };
        other.keep(&draft(text)).unwrap();
    }

    /// What `file` puts back, if it took anything.
    fn restored(file: &mut UnsentFile) -> Option<Unsent> {
        let mut unsent = None;
        file.restore(|taken| unsent = Some(taken));
        unsent
    }

    #[test]
    fn with_nothing_left_there_is_nothing_to_put_back() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("oneiric");
        assert_eq!(restored(&mut UnsentFile::take(&missing)), None);
        let file = UnsentFile::take(&missing);
        file.keep(&draft("a")).unwrap();
        assert_eq!(left_in(&missing).len(), 1, "its directory is made");
    }

    /// It stays on disk until it is put back, for the next window if this
    /// one closes first.
    #[test]
    fn it_is_deleted_only_once_it_is_put_back() {
        let dir = tempfile::tempdir().unwrap();
        leave(dir.path(), "unsent-1.json", "half a thought");
        drop(UnsentFile::take(dir.path()));
        let mut file = UnsentFile::take(dir.path());
        file.keep(&Unsent::default()).unwrap();
        file.forget();
        assert_eq!(left_in(dir.path()).len(), 1);
        assert_eq!(restored(&mut file), Some(draft("half a thought")));
        assert_eq!(restored(&mut file), None);
        assert!(left_in(dir.path()).is_empty());
    }

    /// Two windows restarted, and both new ones wait for the daemon: each
    /// has the words of one, and a third none.
    #[test]
    fn a_file_is_taken_by_one_window() {
        let dir = tempfile::tempdir().unwrap();
        leave(dir.path(), "unsent-1.json", "one");
        leave(dir.path(), "unsent-2.json", "two");
        let mut windows = [(); 3].map(|()| UnsentFile::take(dir.path()));
        let mut texts = windows
            .each_mut()
            .map(|file| restored(file).map(|unsent| unsent.draft.text));
        texts.sort();
        assert_eq!(texts, [None, Some("one".into()), Some("two".into())]);
        assert!(left_in(dir.path()).is_empty());
    }

    /// One that cannot be read does not hide the next, and is left alone.
    #[test]
    fn a_broken_file_is_passed_over() {
        let dir = tempfile::tempdir().unwrap();
        let broken = dir.path().join("unsent-1.json");
        std::fs::write(&broken, "{").unwrap();
        leave(dir.path(), "unsent-2.json", "two");
        let mut file = UnsentFile::take(dir.path());
        assert_eq!(restored(&mut file), Some(draft("two")));
        assert_eq!(std::fs::read_to_string(&broken).unwrap(), "{");
    }
}
