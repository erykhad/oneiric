//! Which version is staged (`updates\\staged.json`): the last one unpacked
//! whole, with the SHA-256 of the archive it came from, as the signed
//! manifest gave it.
//!
//! The record is written only after the version is in place, and removed
//! before its directory is replaced, so it never names a version that is not
//! wholly there because of a crash. A version no record names is simply
//! staged again.

use std::io;

use semver::Version;
use serde::{Deserialize, Serialize};

use crate::layout::{InstallRoot, LayoutError, write_atomic};

const STAGED_FILE: &str = "staged.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Staged {
    pub version: Version,
    /// The archive's, in lower-case hex.
    pub sha256: String,
}

/// The staged version, if there is one with every program in place. A
/// record that cannot be read names none.
pub fn read(root: &InstallRoot) -> Option<Staged> {
    let bytes = std::fs::read(root.updates_dir().join(STAGED_FILE)).ok()?;
    let staged: Staged = serde_json::from_slice(&bytes).ok()?;
    root.check_complete(&staged.version).ok()?;
    Some(staged)
}

/// The staged version if it is newer than `current`: what an update can
/// switch to.
pub fn newer_than(root: &InstallRoot, current: &Version) -> Option<Version> {
    read(root)
        .map(|staged| staged.version)
        .filter(|version| version > current)
}

pub(crate) fn record(
    root: &InstallRoot,
    version: &Version,
    sha256: &str,
) -> Result<(), LayoutError> {
    let staged = Staged {
        version: version.clone(),
        sha256: sha256.to_owned(),
    };
    let json = serde_json::to_vec_pretty(&staged).unwrap_or_default();
    write_atomic(&root.updates_dir().join(STAGED_FILE), &json)
}

pub(crate) fn forget(root: &InstallRoot) -> Result<(), LayoutError> {
    let path = root.updates_dir().join(STAGED_FILE);
    match std::fs::remove_file(&path) {
        Err(source) if source.kind() != io::ErrorKind::NotFound => Err(LayoutError::Io {
            action: "removing",
            path,
            source,
        }),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::DAEMON;
    use crate::layout::testing::install_fake_version;

    #[test]
    fn only_a_whole_version_newer_than_the_current_one_is_offered() {
        let dir = tempfile::tempdir().unwrap();
        let root = InstallRoot::new(dir.path());
        let v = |text: &str| -> Version { text.parse().unwrap() };
        std::fs::create_dir_all(root.updates_dir()).unwrap();
        assert_eq!(read(&root), None);
        install_fake_version(&root, "0.2.0");
        record(&root, &v("0.2.0"), "abc").unwrap();
        assert_eq!(newer_than(&root, &v("0.1.0")), Some(v("0.2.0")));
        assert_eq!(newer_than(&root, &v("0.2.0")), None);
        std::fs::remove_file(root.program(&v("0.2.0"), DAEMON)).unwrap();
        assert_eq!(newer_than(&root, &v("0.1.0")), None, "a program is missing");
        forget(&root).unwrap();
        forget(&root).unwrap();
        install_fake_version(&root, "0.2.0");
        assert_eq!(read(&root), None);
    }
}
