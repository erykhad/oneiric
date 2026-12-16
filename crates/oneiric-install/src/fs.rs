//! Small file-system helpers the daemon's state files and the updater's
//! records share.

use std::io;
use std::path::{Path, PathBuf};

/// `path` plus a suffix, e.g. `state.sqlite-wal` or `state.sqlite.lock`.
pub fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Remove `path`; a file that is not there is not an error.
pub fn remove_file_if_present(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

/// Make a rename durable. On Unix that needs an fsync of the directory; on
/// Windows NTFS journals the rename itself and a directory cannot be opened
/// for flushing without extra flags, so this is a no-op there.
pub fn sync_parent(path: &Path) {
    #[cfg(unix)]
    if let Some(dir) = path.parent()
        && let Ok(dir) = std::fs::File::open(dir)
    {
        let _ = dir.sync_all();
    }
    #[cfg(not(unix))]
    let _ = path;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sidecar_appends_to_the_file_name() {
        assert_eq!(
            sidecar(Path::new("state.sqlite"), "-wal"),
            Path::new("state.sqlite-wal")
        );
    }

    #[test]
    fn removing_a_missing_file_is_fine() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f");
        remove_file_if_present(&path).unwrap();
        std::fs::write(&path, b"x").unwrap();
        remove_file_if_present(&path).unwrap();
        assert!(!path.exists());
    }
}
