//! Deciding whether a fetched manifest offers this install an update.
//!
//! Pure: bytes, a key, the current version and the time in; a decision out.

use std::time::SystemTime;

use semver::Version;
use sha2::{Digest, Sha256};

use crate::manifest::{FileEntry, MANIFEST_SCHEMA, Manifest};
use crate::trust::TrustedKey;

/// What the caller knows about this install.
#[derive(Debug, Clone)]
pub struct Policy<'a> {
    pub channel: &'a str,
    pub current: &'a Version,
    /// Platform string, see [`crate::manifest::current_target`].
    pub target: &'a str,
    /// Stable random id of this install, for rollout bucketing.
    pub install_id: &'a str,
    pub now: SystemTime,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// The manifest names the version already running.
    UpToDate,
    /// A newer version exists but this install is outside its rollout so far.
    NotInRollout { version: Version },
    /// Download `file` to update to `manifest.version`.
    Available {
        manifest: Box<Manifest>,
        file: FileEntry,
    },
}

/// Why a manifest was refused. Every variant means "do not update".
#[derive(Debug, thiserror::Error)]
pub enum Rejection {
    #[error("manifest signature is not valid: {0}")]
    BadSignature(String),
    #[error("manifest is not valid JSON for schema {MANIFEST_SCHEMA}: {0}")]
    Malformed(serde_json::Error),
    #[error("manifest schema {0} is not supported by this build")]
    UnsupportedSchema(u32),
    #[error("manifest is for channel {found:?}, expected {expected:?}")]
    WrongChannel { expected: String, found: String },
    #[error("manifest expired at {}", crate::manifest::rfc3339::format(*expires_at))]
    Expired { expires_at: SystemTime },
    #[error("the stable channel never offers a prerelease, but the manifest offers {0}")]
    PrereleaseOnStable(Version),
    #[error("manifest offers {offered}, older than the running {current}")]
    Downgrade { current: Version, offered: Version },
    #[error(
        "{current} is too old to update to {offered}; it needs {min} or later. Reinstall instead"
    )]
    TooOldToUpgrade {
        current: Version,
        offered: Version,
        min: Version,
    },
    #[error("manifest rollout {0} is not a fraction between 0 and 1")]
    InvalidRollout(f64),
    #[error("manifest file entry {name:?} is invalid: {reason}")]
    InvalidFile { name: String, reason: &'static str },
    #[error("release {version} has no file for {target}")]
    NoFileForTarget { version: Version, target: String },
}

/// Verify `manifest_bytes` against `signature` and decide what to do.
pub fn check(
    manifest_bytes: &[u8],
    signature: &str,
    key: &TrustedKey,
    policy: &Policy<'_>,
) -> Result<Outcome, Rejection> {
    key.verify(manifest_bytes, signature)
        .map_err(Rejection::BadSignature)?;
    // Only signed bytes are parsed.
    let schema: SchemaProbe =
        serde_json::from_slice(manifest_bytes).map_err(Rejection::Malformed)?;
    if schema.schema != MANIFEST_SCHEMA {
        return Err(Rejection::UnsupportedSchema(schema.schema));
    }
    let manifest: Manifest =
        serde_json::from_slice(manifest_bytes).map_err(Rejection::Malformed)?;
    if manifest.channel != policy.channel {
        return Err(Rejection::WrongChannel {
            expected: policy.channel.to_owned(),
            found: manifest.channel,
        });
    }
    if policy.now >= manifest.expires_at {
        return Err(Rejection::Expired {
            expires_at: manifest.expires_at,
        });
    }
    if manifest.version < *policy.current {
        return Err(Rejection::Downgrade {
            current: policy.current.clone(),
            offered: manifest.version,
        });
    }
    if manifest.version == *policy.current {
        return Ok(Outcome::UpToDate);
    }
    // A prerelease tag is never published as stable; refuse one that is.
    if policy.channel == "stable" && !manifest.version.pre.is_empty() {
        return Err(Rejection::PrereleaseOnStable(manifest.version));
    }
    if *policy.current < manifest.min_upgrade_from {
        return Err(Rejection::TooOldToUpgrade {
            current: policy.current.clone(),
            offered: manifest.version,
            min: manifest.min_upgrade_from,
        });
    }
    if !(0.0..=1.0).contains(&manifest.rollout) {
        return Err(Rejection::InvalidRollout(manifest.rollout));
    }
    for file in &manifest.files {
        validate_file(file)?;
    }
    let Some(file) = manifest.file_for(policy.target).cloned() else {
        return Err(Rejection::NoFileForTarget {
            version: manifest.version,
            target: policy.target.to_owned(),
        });
    };
    if !in_rollout(policy.install_id, &manifest.version, manifest.rollout) {
        return Ok(Outcome::NotInRollout {
            version: manifest.version,
        });
    }
    Ok(Outcome::Available {
        manifest: Box::new(manifest),
        file,
    })
}

#[derive(serde::Deserialize)]
struct SchemaProbe {
    schema: u32,
}

fn validate_file(file: &FileEntry) -> Result<(), Rejection> {
    let invalid = |reason| Rejection::InvalidFile {
        name: file.name.clone(),
        reason,
    };
    if !is_plain_file_name(&file.name) {
        return Err(invalid("name must be a plain file name"));
    }
    if file.sha256.len() != 64
        || !file
            .sha256
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(invalid("sha256 must be 64 lowercase hex digits"));
    }
    if file.size == 0 {
        return Err(invalid("size must not be zero"));
    }
    Ok(())
}

/// A name safe to use as a single path component on every platform.
pub(crate) fn is_plain_file_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'+'))
}

/// Where this install falls in `[0, 1)` for `version`. Hashing the version
/// too means a different set of installs goes first in each release.
pub fn rollout_bucket(install_id: &str, version: &Version) -> f64 {
    let digest = Sha256::new()
        .chain_update(install_id.as_bytes())
        .chain_update(b"\n")
        .chain_update(version.to_string().as_bytes())
        .finalize();
    let mut first = [0u8; 8];
    first.copy_from_slice(&digest[..8]);
    // The top 53 bits fit an f64 exactly.
    (u64::from_be_bytes(first) >> 11) as f64 / (1u64 << 53) as f64
}

pub fn in_rollout(install_id: &str, version: &Version, rollout: f64) -> bool {
    rollout_bucket(install_id, version) < rollout
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::trust::test_key;

    const NOW: u64 = 1_800_000_000;

    fn at(secs: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(secs)
    }

    fn manifest(version: &str) -> Manifest {
        Manifest {
            schema: MANIFEST_SCHEMA,
            channel: "stable".into(),
            version: version.parse().unwrap(),
            released_at: at(NOW - 3_600),
            expires_at: at(NOW + 86_400),
            min_upgrade_from: Version::new(0, 1, 0),
            protocol_version: 1,
            db_schema_version: 1,
            rollout: 1.0,
            notes_url: None,
            files: vec![FileEntry {
                name: format!("oneiric-{version}-windows-x86_64.zip"),
                target: "windows-x86_64".into(),
                url: "https://example.invalid/a.zip".into(),
                size: 10,
                sha256: "0".repeat(64),
            }],
        }
    }

    fn run(manifest: &Manifest, current: &str) -> Result<Outcome, Rejection> {
        let bytes = manifest.to_json().into_bytes();
        run_signed(&bytes, &test_key::sign(&bytes), current)
    }

    fn run_signed(bytes: &[u8], signature: &str, current: &str) -> Result<Outcome, Rejection> {
        let current: Version = current.parse().unwrap();
        check(
            bytes,
            signature,
            &test_key::trusted(),
            &Policy {
                channel: "stable",
                current: &current,
                target: "windows-x86_64",
                install_id: "install-1",
                now: at(NOW),
            },
        )
    }

    #[test]
    fn a_newer_signed_release_is_available() {
        let m = manifest("0.2.0");
        match run(&m, "0.1.0").unwrap() {
            Outcome::Available { manifest, file } => {
                assert_eq!(manifest.version, Version::new(0, 2, 0));
                assert_eq!(file.target, "windows-x86_64");
            }
            other => panic!("expected Available, got {other:?}"),
        }
    }

    #[test]
    fn the_same_version_is_up_to_date() {
        assert_eq!(run(&manifest("0.2.0"), "0.2.0").unwrap(), Outcome::UpToDate);
    }

    #[test]
    fn a_tampered_manifest_is_rejected() {
        let bytes = manifest("0.2.0").to_json().into_bytes();
        let signature = test_key::sign(&bytes);
        let tampered = String::from_utf8(bytes).unwrap().replace("0.2.0", "0.2.1");
        assert!(matches!(
            run_signed(tampered.as_bytes(), &signature, "0.1.0"),
            Err(Rejection::BadSignature(_))
        ));
    }

    #[test]
    fn a_manifest_signed_by_another_key_is_rejected() {
        let bytes = manifest("0.2.0").to_json().into_bytes();
        let signature = test_key::sign_with_other_key(&bytes);
        assert!(matches!(
            run_signed(&bytes, &signature, "0.1.0"),
            Err(Rejection::BadSignature(_))
        ));
    }

    #[test]
    fn an_expired_manifest_is_rejected() {
        let mut m = manifest("0.2.0");
        m.expires_at = at(NOW);
        assert!(matches!(run(&m, "0.1.0"), Err(Rejection::Expired { .. })));
        // Even when it names the running version: a stale feed is an error.
        assert!(matches!(run(&m, "0.2.0"), Err(Rejection::Expired { .. })));
    }

    #[test]
    fn a_manifest_for_another_channel_is_rejected() {
        let mut m = manifest("0.2.0");
        m.channel = "nightly".into();
        assert!(matches!(
            run(&m, "0.1.0"),
            Err(Rejection::WrongChannel { found, .. }) if found == "nightly"
        ));
    }

    #[test]
    fn a_prerelease_is_never_offered_on_stable() {
        assert!(matches!(
            run(&manifest("0.3.0-rc.1"), "0.2.0"),
            Err(Rejection::PrereleaseOnStable(_))
        ));
    }

    #[test]
    fn an_older_release_is_a_downgrade() {
        assert!(matches!(
            run(&manifest("0.1.0"), "0.2.0"),
            Err(Rejection::Downgrade { .. })
        ));
        // A prerelease sorts before its release.
        assert!(matches!(
            run(&manifest("0.2.0-rc.1"), "0.2.0"),
            Err(Rejection::Downgrade { .. })
        ));
    }

    #[test]
    fn installs_below_min_upgrade_from_are_refused() {
        let mut m = manifest("0.5.0");
        m.min_upgrade_from = Version::new(0, 3, 0);
        assert!(matches!(
            run(&m, "0.2.9"),
            Err(Rejection::TooOldToUpgrade { .. })
        ));
        assert!(matches!(run(&m, "0.3.0"), Ok(Outcome::Available { .. })));
    }

    #[test]
    fn an_unknown_schema_is_rejected() {
        let mut m = manifest("0.2.0");
        m.schema = MANIFEST_SCHEMA + 1;
        assert!(matches!(
            run(&m, "0.1.0"),
            Err(Rejection::UnsupportedSchema(2))
        ));
    }

    #[test]
    fn signed_bytes_that_are_not_a_manifest_are_rejected() {
        let bytes = b"{\"schema\":1}";
        assert!(matches!(
            run_signed(bytes, &test_key::sign(bytes), "0.1.0"),
            Err(Rejection::Malformed(_))
        ));
    }

    #[test]
    fn a_release_without_a_file_for_this_platform_is_rejected() {
        let mut m = manifest("0.2.0");
        m.files[0].target = "macos-aarch64".into();
        assert!(matches!(
            run(&m, "0.1.0"),
            Err(Rejection::NoFileForTarget { .. })
        ));
    }

    #[test]
    fn file_names_with_paths_are_rejected() {
        for name in ["../evil.zip", "a\\b.zip", "a/b.zip", ".hidden", ""] {
            let mut m = manifest("0.2.0");
            m.files[0].name = name.into();
            assert!(
                matches!(run(&m, "0.1.0"), Err(Rejection::InvalidFile { .. })),
                "{name:?} accepted"
            );
        }
    }

    #[test]
    fn malformed_hashes_are_rejected() {
        for hash in ["abc".to_owned(), "G".repeat(64), "A".repeat(64)] {
            let mut m = manifest("0.2.0");
            m.files[0].sha256 = hash.clone();
            assert!(
                matches!(run(&m, "0.1.0"), Err(Rejection::InvalidFile { .. })),
                "{hash} accepted"
            );
        }
    }

    #[test]
    fn rollout_outside_zero_to_one_is_rejected() {
        // NaN cannot be written in JSON at all, so it never parses.
        for rollout in [-0.1, 1.5] {
            let mut m = manifest("0.2.0");
            m.rollout = rollout;
            assert!(matches!(
                run(&m, "0.1.0"),
                Err(Rejection::InvalidRollout(_))
            ));
        }
    }

    #[test]
    fn zero_rollout_offers_nobody_the_update() {
        let mut m = manifest("0.2.0");
        m.rollout = 0.0;
        assert_eq!(
            run(&m, "0.1.0").unwrap(),
            Outcome::NotInRollout {
                version: Version::new(0, 2, 0)
            }
        );
    }

    #[test]
    fn rollout_buckets_are_stable_and_spread_evenly() {
        let v = Version::new(1, 2, 3);
        assert_eq!(rollout_bucket("abc", &v), rollout_bucket("abc", &v));
        let ids: Vec<String> = (0..10_000).map(|i| format!("install-{i}")).collect();
        let quarter = ids.iter().filter(|id| in_rollout(id, &v, 0.25)).count();
        assert!(
            (2_200..=2_800).contains(&quarter),
            "{quarter} of 10000 at 25%"
        );
        assert!(ids.iter().all(|id| in_rollout(id, &v, 1.0)));
        assert!(ids.iter().all(|id| !in_rollout(id, &v, 0.0)));
    }

    #[test]
    fn widening_a_rollout_keeps_everyone_already_in_it() {
        let v = Version::new(1, 2, 3);
        for i in 0..1_000 {
            let id = format!("install-{i}");
            if in_rollout(&id, &v, 0.1) {
                assert!(in_rollout(&id, &v, 0.5));
            }
        }
    }

    #[test]
    fn each_release_picks_a_different_first_group() {
        let a = Version::new(1, 0, 0);
        let b = Version::new(1, 1, 0);
        let differing = (0..1_000)
            .map(|i| format!("install-{i}"))
            .filter(|id| in_rollout(id, &a, 0.5) != in_rollout(id, &b, 0.5))
            .count();
        assert!(differing > 300, "only {differing} installs changed group");
    }
}
