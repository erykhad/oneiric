//! Fetching, verifying and staging a release from a local HTTP server.

// Test helpers outside #[test] fns may panic on setup failure.
#![allow(clippy::unwrap_used)]

use std::time::{Duration, SystemTime};

use crate::common::{TestServer, release_zip, sign, test_key};
use oneiric_update::fetch::{FetchError, Fetcher};
use oneiric_update::layout::{APP, InstallRoot};
use oneiric_update::release::{ReleaseFile, ReleaseInfo, build_manifest};
use oneiric_update::{StageOutcome, StageRequest, UpdateError, fetch_and_stage};
use semver::Version;

const TARGET: &str = "windows-x86_64";
const ZIP_PATH: &str = "/download/v0.2.0/oneiric-0.2.0-windows-x86_64.zip";

fn now() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000)
}

struct Release {
    server: TestServer,
    zip: Vec<u8>,
    manifest: Vec<u8>,
    _dir: tempfile::TempDir,
}

/// Serve a signed 0.2.0 release: manifest at /manifest-stable.json.
fn publish() -> Release {
    let server = TestServer::start();
    let dir = tempfile::tempdir().unwrap();
    let zip_path = dir.path().join("oneiric-0.2.0-windows-x86_64.zip");
    release_zip(&zip_path, "0.2.0");
    let mut manifest = build_manifest(
        &ReleaseInfo {
            channel: "stable".into(),
            version: Version::new(0, 2, 0),
            released_at: now() - Duration::from_secs(60),
            valid_for: Duration::from_secs(86_400),
            min_upgrade_from: Version::new(0, 1, 0),
            rollout: 1.0,
            notes_url: None,
            base_url: "https://placeholder.invalid".into(),
        },
        &[ReleaseFile {
            path: zip_path.clone(),
            target: TARGET.into(),
        }],
    )
    .unwrap();
    // build_manifest insists on https; point the entry at the test server.
    manifest.files[0].url = server.url(ZIP_PATH);
    let manifest = manifest.to_json().into_bytes();
    let zip = std::fs::read(&zip_path).unwrap();
    server.serve("/manifest-stable.json", manifest.clone());
    server.serve("/manifest-stable.json.minisig", sign(&manifest));
    server.serve(ZIP_PATH, zip.clone());
    Release {
        server,
        zip,
        manifest,
        _dir: dir,
    }
}

fn stage(
    release: &Release,
    root: &InstallRoot,
    current: &str,
) -> Result<StageOutcome, UpdateError> {
    let url = release.server.url("/manifest-stable.json");
    fetch_and_stage(
        &Fetcher::allowing_plain_http_for_tests(),
        &test_key(),
        root,
        &StageRequest {
            manifest_url: &url,
            channel: "stable",
            current: &current.parse().unwrap(),
            target: TARGET,
            now: now(),
        },
    )
}

fn root() -> (tempfile::TempDir, InstallRoot) {
    let dir = tempfile::tempdir().unwrap();
    let root = InstallRoot::new(dir.path().join("oneiric"));
    (dir, root)
}

#[test]
fn a_signed_release_is_downloaded_and_staged() {
    let release = publish();
    let (_dir, root) = root();
    let outcome = stage(&release, &root, "0.1.0").unwrap();
    assert_eq!(
        outcome,
        StageOutcome::Staged {
            version: Version::new(0, 2, 0)
        }
    );
    let v = Version::new(0, 2, 0);
    root.check_complete(&v).unwrap();
    assert_eq!(
        std::fs::read_to_string(root.program(&v, APP)).unwrap(),
        format!("{} 0.2.0", oneiric_update::layout::exe(APP))
    );
    // Staging does not activate anything.
    assert_eq!(root.read_pointer().unwrap(), None);
    let downloads = root.updates_dir().join("downloads");
    assert_eq!(std::fs::read_dir(downloads).unwrap().count(), 0);
}

#[test]
fn the_latest_download_redirect_is_followed() {
    let release = publish();
    release.server.redirect(
        "/latest/manifest-stable.json",
        &release.server.url("/manifest-stable.json"),
    );
    release.server.redirect(
        "/latest/manifest-stable.json.minisig",
        &release.server.url("/manifest-stable.json.minisig"),
    );
    let (_dir, root) = root();
    let url = release.server.url("/latest/manifest-stable.json");
    let outcome = fetch_and_stage(
        &Fetcher::allowing_plain_http_for_tests(),
        &test_key(),
        &root,
        &StageRequest {
            manifest_url: &url,
            channel: "stable",
            current: &Version::new(0, 1, 0),
            target: TARGET,
            now: now(),
        },
    )
    .unwrap();
    assert!(matches!(outcome, StageOutcome::Staged { .. }));
}

#[test]
fn an_archive_that_does_not_match_the_manifest_is_not_staged() {
    let release = publish();
    let mut tampered = release.zip.clone();
    let last = tampered.len() - 1;
    tampered[last] ^= 0xff;
    release.server.serve(ZIP_PATH, tampered);
    let (_dir, root) = root();
    let err = stage(&release, &root, "0.1.0").unwrap_err();
    assert!(
        matches!(err, UpdateError::Fetch(FetchError::HashMismatch { .. })),
        "{err}"
    );
    assert!(root.installed_versions().unwrap().is_empty());
    let downloads = root.updates_dir().join("downloads");
    assert_eq!(std::fs::read_dir(downloads).unwrap().count(), 0);
}

#[test]
fn a_bad_signature_stops_before_any_download() {
    let release = publish();
    let mut other = release.manifest.clone();
    other.extend_from_slice(b" ");
    release
        .server
        .serve("/manifest-stable.json.minisig", sign(&other));
    let (_dir, root) = root();
    let err = stage(&release, &root, "0.1.0").unwrap_err();
    assert!(matches!(err, UpdateError::Rejected(_)), "{err}");
    assert_eq!(release.server.hits(ZIP_PATH), 0);
}

#[test]
fn an_up_to_date_install_downloads_nothing() {
    let release = publish();
    let (_dir, root) = root();
    assert_eq!(
        stage(&release, &root, "0.2.0").unwrap(),
        StageOutcome::UpToDate
    );
    assert_eq!(release.server.hits(ZIP_PATH), 0);
}

#[test]
fn the_default_fetcher_refuses_plain_http() {
    let release = publish();
    let err = Fetcher::new()
        .get_small(&release.server.url("/manifest-stable.json"), 1024)
        .unwrap_err();
    assert!(matches!(err, FetchError::Http { .. }), "{err}");
    assert_eq!(release.server.hits("/manifest-stable.json"), 0);
}

/// The daemon checks every hour: what is staged is not downloaded again.
#[test]
fn a_version_staged_from_the_same_archive_is_not_downloaded_again() {
    let release = publish();
    let (_dir, root) = root();
    let staged = StageOutcome::Staged {
        version: Version::new(0, 2, 0),
    };
    assert_eq!(stage(&release, &root, "0.1.0").unwrap(), staged);
    assert_eq!(stage(&release, &root, "0.1.0").unwrap(), staged);
    assert_eq!(release.server.hits(ZIP_PATH), 1);

    // One a program is missing from is.
    std::fs::remove_file(root.program(&Version::new(0, 2, 0), APP)).unwrap();
    assert_eq!(stage(&release, &root, "0.1.0").unwrap(), staged);
    assert_eq!(release.server.hits(ZIP_PATH), 2);
    root.check_complete(&Version::new(0, 2, 0)).unwrap();
}

/// What is on disk must have come from the archive the signed manifest
/// names now, not just carry its version.
#[test]
fn a_version_staged_from_another_archive_is_downloaded_again() {
    let release = publish();
    let (_dir, root) = root();
    stage(&release, &root, "0.1.0").unwrap();
    let record = root.updates_dir().join("staged.json");
    let text = std::fs::read_to_string(&record).unwrap();
    let sha = &text[text.find("sha256").unwrap() + 10..][..64];
    std::fs::write(&record, text.replace(sha, &"0".repeat(64))).unwrap();
    stage(&release, &root, "0.1.0").unwrap();
    assert_eq!(release.server.hits(ZIP_PATH), 2);
}

#[test]
fn one_download_runs_at_a_time_per_install_root() {
    let release = publish();
    let (_dir, root) = root();
    std::fs::create_dir_all(root.updates_dir()).unwrap();
    let other = std::fs::File::create(root.updates_dir().join("download.lock")).unwrap();
    other.try_lock().unwrap();
    let err = stage(&release, &root, "0.1.0").unwrap_err();
    assert!(matches!(err, UpdateError::Downloading), "{err}");
    assert_eq!(release.server.hits(ZIP_PATH), 0);
    drop(other);
    stage(&release, &root, "0.1.0").unwrap();
}
