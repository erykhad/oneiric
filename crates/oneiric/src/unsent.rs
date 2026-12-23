//! What the user wrote and has not sent, on disk while the app starts again
//! in a new version (ADR 0030).
//!
//! Each window that restarts writes a file of its own in the app's local
//! config directory, named after its process, so two windows never take each
//! other's. A window that opens takes one that is there, keeps it as its own
//! until its words are back in their fields, and then deletes it: if the
//! daemon does not come back, or the app is closed first, the next window
//! has them.

use std::io;
use std::path::{Path, PathBuf};

use oneiric_ui::view_model::unsent::Unsent;

const PREFIX: &str = "unsent-";
const SUFFIX: &str = ".json";

/// This process's file.
#[derive(Debug)]
pub struct UnsentFile {
    path: PathBuf,
    /// What was taken from another window's, until it is put back.
    waiting: Option<Unsent>,
}

impl UnsentFile {
    /// Take what a window that was closed to start this one left in `dir`,
    /// if one did. Never fails: a file that cannot be used is logged and
    /// left alone.
    pub fn take(dir: &Path) -> Self {
        let path = dir.join(format!("{PREFIX}{}{SUFFIX}", std::process::id()));
        let waiting = left_in(dir).into_iter().find_map(|left| {
            let read = std::fs::read(&left)
                .and_then(|bytes| Ok(serde_json::from_slice::<Unsent>(&bytes)?))
                // Another window may take it at the same time: one gets it.
                .and_then(|unsent| std::fs::rename(&left, &path).map(|()| unsent));
            read.inspect_err(|err| {
                tracing::warn!(path = %left.display(), "unsent text not taken: {err}");
            })
            .ok()
        });
        Self { path, waiting }
    }

    /// What is to be put back, once.
    pub fn restore(&mut self) -> Option<Unsent> {
        self.waiting.take()
    }

    /// Write `unsent` for the window that starts next.
    pub fn keep(&self, unsent: &Unsent) -> io::Result<()> {
        // Nothing was put back yet, so nothing newer is known.
        if self.waiting.is_some() {
            return Ok(());
        }
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        oneiric_install::write_atomic(&self.path, &serde_json::to_vec(unsent)?)
    }

    /// Delete the file: this window has it all.
    pub fn forget(&self) {
        match std::fs::remove_file(&self.path) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => {
                tracing::warn!(path = %self.path.display(), "unsent text not deleted: {err}");
            }
            _ => {}
        }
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
            waiting: None,
        };
        other.keep(&draft(text)).unwrap();
    }

    #[test]
    fn with_nothing_left_there_is_nothing_to_put_back() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("oneiric");
        assert_eq!(UnsentFile::take(&missing).restore(), None);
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
        assert_eq!(left_in(dir.path()), std::slice::from_ref(&file.path));
        assert_eq!(file.restore(), Some(draft("half a thought")));
        file.forget();
        file.forget();
        assert_eq!(UnsentFile::take(dir.path()).restore(), None);
    }

    /// Two windows restarted: each new one takes one file.
    #[test]
    fn a_window_takes_one_file_and_leaves_the_others() {
        let dir = tempfile::tempdir().unwrap();
        leave(dir.path(), "unsent-1.json", "one");
        leave(dir.path(), "unsent-2.json", "two");
        let mut taken = Vec::new();
        for _ in 0..2 {
            let mut file = UnsentFile::take(dir.path());
            taken.push(file.restore().unwrap().draft.text);
            file.forget();
        }
        taken.sort();
        assert_eq!(taken, ["one", "two"]);
    }

    /// One that cannot be read does not hide the next, and is left alone.
    #[test]
    fn a_broken_file_is_passed_over() {
        let dir = tempfile::tempdir().unwrap();
        let broken = dir.path().join("unsent-1.json");
        std::fs::write(&broken, "{").unwrap();
        leave(dir.path(), "unsent-2.json", "two");
        assert_eq!(UnsentFile::take(dir.path()).restore(), Some(draft("two")));
        assert_eq!(std::fs::read_to_string(&broken).unwrap(), "{");
    }
}
