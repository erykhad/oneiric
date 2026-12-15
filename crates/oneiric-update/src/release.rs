//! Writing a release manifest (used by the release workflow through
//! `oneiric-updater manifest`). Signing happens elsewhere, with minisign, in a
//! job that never runs code from this repository.

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use semver::Version;

use crate::check::is_plain_file_name;
use crate::fetch::hash_file;
use crate::manifest::{FileEntry, MANIFEST_SCHEMA, Manifest};

#[derive(Debug, Clone)]
pub struct ReleaseInfo {
    pub channel: String,
    pub version: Version,
    pub released_at: SystemTime,
    /// How long clients accept the manifest. A newer release replaces it
    /// before then; if none does, clients stop updating and say why.
    pub valid_for: Duration,
    pub min_upgrade_from: Version,
    pub rollout: f64,
    pub notes_url: Option<String>,
    /// Where the files are downloaded from, e.g.
    /// `https://github.com/erykhad/oneiric/releases/download/v0.2.0`.
    pub base_url: String,
}

#[derive(Debug, Clone)]
pub struct ReleaseFile {
    pub path: PathBuf,
    pub target: String,
}

#[derive(Debug, thiserror::Error)]
pub enum ReleaseError {
    #[error("{0}")]
    Invalid(String),
    #[error("hashing {}: {source}", path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

pub fn build_manifest(info: &ReleaseInfo, files: &[ReleaseFile]) -> Result<Manifest, ReleaseError> {
    let invalid = |msg: String| Err(ReleaseError::Invalid(msg));
    if !info.base_url.starts_with("https://") {
        return invalid(format!("base URL {:?} must be https", info.base_url));
    }
    if !(0.0..=1.0).contains(&info.rollout) {
        return invalid(format!("rollout {} must be between 0 and 1", info.rollout));
    }
    if info.min_upgrade_from > info.version {
        return invalid(format!(
            "min_upgrade_from {} is newer than the release {}",
            info.min_upgrade_from, info.version
        ));
    }
    if info.channel.is_empty() || !info.channel.bytes().all(|b| b.is_ascii_lowercase()) {
        return invalid(format!(
            "channel {:?} must be lowercase letters",
            info.channel
        ));
    }
    let mut entries = Vec::new();
    for file in files {
        let name = file
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| is_plain_file_name(n))
            .ok_or_else(|| {
                ReleaseError::Invalid(format!("{} has no plain file name", file.path.display()))
            })?
            .to_owned();
        if entries.iter().any(|e: &FileEntry| e.target == file.target) {
            return invalid(format!("two files for target {}", file.target));
        }
        let (size, sha256) = hash_file(&file.path).map_err(|source| ReleaseError::Io {
            path: file.path.clone(),
            source,
        })?;
        entries.push(FileEntry {
            url: format!("{}/{name}", info.base_url.trim_end_matches('/')),
            name,
            target: file.target.clone(),
            size,
            sha256,
        });
    }
    if entries.is_empty() {
        return invalid("a release needs at least one file".into());
    }
    Ok(Manifest {
        schema: MANIFEST_SCHEMA,
        channel: info.channel.clone(),
        version: info.version.clone(),
        released_at: info.released_at,
        expires_at: info.released_at + info.valid_for,
        min_upgrade_from: info.min_upgrade_from.clone(),
        protocol_version: oneiric_protocol::PROTOCOL_VERSION,
        db_schema_version: oneiric_store::SCHEMA_VERSION,
        rollout: info.rollout,
        notes_url: info.notes_url.clone(),
        files: entries,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info() -> ReleaseInfo {
        ReleaseInfo {
            channel: "stable".into(),
            version: Version::new(0, 2, 0),
            released_at: SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000),
            valid_for: Duration::from_secs(90 * 86_400),
            min_upgrade_from: Version::new(0, 1, 0),
            rollout: 1.0,
            notes_url: None,
            base_url: "https://github.com/erykhad/oneiric/releases/download/v0.2.0".into(),
        }
    }

    #[test]
    fn the_manifest_pins_each_file_and_this_builds_versions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("oneiric-0.2.0-windows-x86_64.zip");
        std::fs::write(&path, b"hello").unwrap();
        let manifest = build_manifest(
            &info(),
            &[ReleaseFile {
                path,
                target: "windows-x86_64".into(),
            }],
        )
        .unwrap();
        assert_eq!(manifest.files.len(), 1);
        let file = &manifest.files[0];
        assert_eq!(
            file.url,
            "https://github.com/erykhad/oneiric/releases/download/v0.2.0/oneiric-0.2.0-windows-x86_64.zip"
        );
        assert_eq!(file.size, 5);
        assert_eq!(
            file.sha256,
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
        assert_eq!(
            manifest.protocol_version,
            oneiric_protocol::PROTOCOL_VERSION
        );
        assert_eq!(manifest.db_schema_version, oneiric_store::SCHEMA_VERSION);
        assert_eq!(
            manifest.expires_at,
            manifest.released_at + Duration::from_secs(90 * 86_400)
        );
    }

    #[test]
    fn bad_release_inputs_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.zip");
        std::fs::write(&path, b"x").unwrap();
        let file = ReleaseFile {
            path,
            target: "windows-x86_64".into(),
        };
        let mut http = info();
        http.base_url = "http://example.com".into();
        let mut rollout = info();
        rollout.rollout = 2.0;
        let mut min = info();
        min.min_upgrade_from = Version::new(9, 0, 0);
        let mut channel = info();
        channel.channel = "Stable/../x".into();
        for bad in [http, rollout, min, channel] {
            assert!(build_manifest(&bad, std::slice::from_ref(&file)).is_err());
        }
        assert!(build_manifest(&info(), &[]).is_err());
        assert!(build_manifest(&info(), &[file.clone(), file]).is_err());
    }
}
