//! The release manifest: one signed JSON document per channel per release.
//!
//! It is fetched from
//! `https://github.com/erykhad/oneiric/releases/latest/download/manifest-<channel>.json`
//! together with `<same>.minisig`. Its bytes are verified before they are
//! parsed, so every field here is covered by the release signature. Later
//! fields are added additively; unknown fields are ignored. A change old
//! clients must not misread bumps [`MANIFEST_SCHEMA`].

use std::time::SystemTime;

use semver::Version;
use serde::{Deserialize, Serialize};

/// The manifest format this build understands.
pub const MANIFEST_SCHEMA: u32 = 1;

/// Where clients fetch the manifest for `channel`.
pub fn manifest_url(channel: &str) -> String {
    format!("https://github.com/erykhad/oneiric/releases/latest/download/manifest-{channel}.json")
}

/// The detached minisign signature that goes with a manifest URL.
pub fn signature_url(manifest_url: &str) -> String {
    format!("{manifest_url}.minisig")
}

/// The platform string used in [`FileEntry::target`], e.g. `windows-x86_64`.
pub fn current_target() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub schema: u32,
    pub channel: String,
    pub version: Version,
    #[serde(with = "rfc3339")]
    pub released_at: SystemTime,
    /// After this instant the manifest is refused, so a stale feed (a freeze
    /// attack, or a release pipeline that stopped) is noticed.
    #[serde(with = "rfc3339")]
    pub expires_at: SystemTime,
    /// Installs older than this must reinstall; the updater refuses them.
    pub min_upgrade_from: Version,
    /// `oneiric_protocol::PROTOCOL_VERSION` of this release.
    pub protocol_version: u32,
    /// `oneiric_store::SCHEMA_VERSION` of this release.
    pub db_schema_version: u32,
    /// Fraction of installs, in `[0, 1]`, offered this release.
    pub rollout: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes_url: Option<String>,
    pub files: Vec<FileEntry>,
}

/// One downloadable archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    /// Plain file name, also used for the local download.
    pub name: String,
    /// Platform it is for, as in [`current_target`].
    pub target: String,
    pub url: String,
    pub size: u64,
    /// Lowercase hex SHA-256 of the file.
    pub sha256: String,
}

impl Manifest {
    /// The archive for `target`, if this release has one.
    pub fn file_for(&self, target: &str) -> Option<&FileEntry> {
        self.files.iter().find(|file| file.target == target)
    }

    pub fn to_json(&self) -> String {
        // A Manifest holds only strings, numbers and lists; encoding cannot fail.
        serde_json::to_string_pretty(self).unwrap_or_default() + "\n"
    }
}

/// RFC 3339 timestamps in UTC with second precision, e.g. `2026-12-15T12:00:00Z`.
pub mod rfc3339 {
    use std::time::SystemTime;

    use serde::{Deserialize, Deserializer, Serializer};

    /// Format `time` to the second, in UTC.
    pub fn format(time: SystemTime) -> String {
        jiff::Timestamp::try_from(time)
            .and_then(|ts| jiff::Timestamp::from_second(ts.as_second()))
            .map_or_else(|_| "(out of range)".to_owned(), |ts| ts.to_string())
    }

    pub fn parse(text: &str) -> Result<SystemTime, jiff::Error> {
        text.parse::<jiff::Timestamp>()
            .and_then(SystemTime::try_from)
    }

    pub(super) fn serialize<S: Serializer>(time: &SystemTime, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&format(*time))
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<SystemTime, D::Error> {
        let text = String::deserialize(d)?;
        parse(&text).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn the_manifest_round_trips_through_json() {
        let manifest = Manifest {
            schema: MANIFEST_SCHEMA,
            channel: "stable".into(),
            version: Version::new(0, 2, 0),
            released_at: SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000),
            expires_at: SystemTime::UNIX_EPOCH + Duration::from_secs(1_802_592_000),
            min_upgrade_from: Version::new(0, 1, 0),
            protocol_version: 1,
            db_schema_version: 1,
            rollout: 0.5,
            notes_url: None,
            files: vec![FileEntry {
                name: "oneiric-0.2.0-windows-x86_64.zip".into(),
                target: "windows-x86_64".into(),
                url: "https://example.invalid/a.zip".into(),
                size: 3,
                sha256: "ab".repeat(32),
            }],
        };
        let json = manifest.to_json();
        assert!(
            json.contains("\"released_at\": \"2027-01-15T08:00:00Z\""),
            "{json}"
        );
        let back: Manifest = serde_json::from_str(&json).unwrap();
        assert_eq!(back, manifest);
    }

    #[test]
    fn timestamps_are_written_to_the_second_in_utc() {
        let time = SystemTime::UNIX_EPOCH + Duration::from_millis(1_800_000_000_750);
        assert_eq!(rfc3339::format(time), "2027-01-15T08:00:00Z");
        assert_eq!(
            rfc3339::parse("2027-01-15T09:00:00+01:00").unwrap(),
            SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000)
        );
        assert!(rfc3339::parse("2027-01-15 08:00").is_err());
    }

    #[test]
    fn unknown_fields_from_newer_releases_are_ignored() {
        let json = r#"{"schema":1,"channel":"stable","version":"1.0.0",
            "released_at":"2026-12-15T00:00:00Z","expires_at":"2027-01-15T00:00:00Z",
            "min_upgrade_from":"0.1.0","protocol_version":1,"db_schema_version":1,
            "rollout":1.0,"files":[],"something_new":{"x":1}}"#;
        let manifest: Manifest = serde_json::from_str(json).unwrap();
        assert_eq!(manifest.version, Version::new(1, 0, 0));
    }

    #[test]
    fn the_default_url_uses_the_latest_release_redirect() {
        assert_eq!(
            manifest_url("stable"),
            "https://github.com/erykhad/oneiric/releases/latest/download/manifest-stable.json"
        );
        assert_eq!(
            signature_url("https://x/m.json"),
            "https://x/m.json.minisig"
        );
    }
}
