//! Unpacking a verified release archive into `versions\<version>\`.

use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use semver::Version;

use crate::apply::ApplyError;
use crate::journal::{Journal, JournalError};
use crate::layout::{InstallRoot, LayoutError};

/// No release comes near this; an archive that unpacks to more is refused
/// while it is being extracted (a zip bomb, or a corrupt size field).
pub const MAX_EXTRACTED_BYTES: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum StageError {
    #[error(
        "version {0} is the current or previous version; staging would touch files that may be running"
    )]
    InUse(Version),
    #[error("version {0} is the target of the update in progress; it is not replaced")]
    PendingUpdate(Version),
    #[error("the archive unpacks to more than {0} bytes")]
    TooLarge(u64),
    #[error(transparent)]
    Update(#[from] ApplyError),
    #[error("archive entry {0:?} is not a plain relative path")]
    UnsafeEntry(String),
    #[error("archive entry {0:?} is a symlink, which releases never contain")]
    Symlink(String),
    #[error("reading the archive: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("{action} {}: {source}", path.display())]
    Io {
        action: &'static str,
        path: PathBuf,
        source: io::Error,
    },
    #[error(transparent)]
    Layout(#[from] LayoutError),
}

impl From<JournalError> for StageError {
    fn from(err: JournalError) -> Self {
        Self::Update(err.into())
    }
}

fn io_err(action: &'static str, path: &Path) -> impl FnOnce(io::Error) -> StageError + use<> {
    let path = path.to_owned();
    move |source| StageError::Io {
        action,
        path,
        source,
    }
}

/// Unpack `archive` (already verified against the signed manifest) into
/// `versions\<version>\`. The archive is extracted into a staging directory
/// and checked to hold every program before it replaces anything, so a
/// crash or a bad archive never leaves a half-written version that looks
/// installed. Returns the version directory.
///
/// Refused for the current and previous versions (their programs may be
/// running) and for the target of an update in progress; holds the updater
/// lock, so it never runs alongside `apply` or `recover`.
pub fn unpack(
    root: &InstallRoot,
    version: &Version,
    archive: &Path,
) -> Result<PathBuf, StageError> {
    unpack_limited(root, version, archive, MAX_EXTRACTED_BYTES)
}

fn unpack_limited(
    root: &InstallRoot,
    version: &Version,
    archive: &Path,
    limit: u64,
) -> Result<PathBuf, StageError> {
    // Read the pointer only under the lock: an `apply` or `activate`
    // running now may be about to change it.
    let journal = Journal::open(root)?;
    if let Some(pointer) = journal.pointer()?
        && (pointer.current == *version || pointer.previous.as_ref() == Some(version))
    {
        return Err(StageError::InUse(version.clone()));
    }
    if let Some(record) = journal.pending()?
        && record.to == *version
    {
        return Err(StageError::PendingUpdate(version.clone()));
    }
    let versions = root.versions_dir();
    std::fs::create_dir_all(&versions).map_err(io_err("creating", &versions))?;
    let staging = versions.join(format!(".staging-{version}"));
    remove_dir_if_present(&staging)?;
    std::fs::create_dir(&staging).map_err(io_err("creating", &staging))?;
    let result = extract(archive, &staging, limit)
        .and_then(|()| Ok(crate::layout::check_programs(&staging, version)?));
    if let Err(err) = result {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(err);
    }
    let dest = root.version_dir(version);
    // A leftover copy from an earlier, failed attempt is replaced.
    remove_dir_if_present(&dest)?;
    std::fs::rename(&staging, &dest).map_err(io_err("renaming into", &dest))?;
    Ok(dest)
}

fn extract(archive: &Path, dest: &Path, limit: u64) -> Result<(), StageError> {
    let file = File::open(archive).map_err(io_err("opening", archive))?;
    let mut zip = zip::ZipArchive::new(file)?;
    let mut written = 0u64;
    for index in 0..zip.len() {
        let mut entry = zip.by_index(index)?;
        let name = entry.name()?.into_owned();
        if entry.is_symlink() {
            return Err(StageError::Symlink(name));
        }
        let Some(relative) = entry.enclosed_name() else {
            return Err(StageError::UnsafeEntry(name));
        };
        let path = dest.join(relative);
        if entry.is_dir() {
            std::fs::create_dir_all(&path).map_err(io_err("creating", &path))?;
            continue;
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(io_err("creating", parent))?;
        }
        let mut out = File::create(&path).map_err(io_err("creating", &path))?;
        // Count what is really written, not what the archive claims.
        let remaining = limit - written;
        let copied = io::copy(&mut (&mut entry).take(remaining + 1), &mut out)
            .map_err(io_err("writing", &path))?;
        if copied > remaining {
            return Err(StageError::TooLarge(limit));
        }
        written += copied;
        out.sync_all().map_err(io_err("syncing", &path))?;
    }
    Ok(())
}

fn remove_dir_if_present(path: &Path) -> Result<(), StageError> {
    match std::fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(io_err("removing", path)(err)),
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use std::io::Write;

    use super::*;
    use crate::layout::{REQUIRED_PROGRAMS, exe};

    /// Write a zip with the given (name, contents) entries.
    pub(crate) fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let mut zip = zip::ZipWriter::new(File::create(path).unwrap());
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, data) in entries {
            zip.start_file(*name, options).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
    }

    /// A release archive with every required program, as fake contents.
    pub(crate) fn release_zip(path: &Path, version: &str) {
        let names: Vec<String> = REQUIRED_PROGRAMS.iter().map(|n| exe(n)).collect();
        let contents: Vec<String> = names.iter().map(|n| format!("{n} {version}")).collect();
        let entries: Vec<(&str, &[u8])> = names
            .iter()
            .zip(&contents)
            .map(|(n, c)| (n.as_str(), c.as_bytes()))
            .collect();
        write_zip(path, &entries);
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{release_zip, write_zip};
    use super::*;
    use crate::layout::testing::install_fake_version;
    use crate::layout::{APP, DAEMON, REQUIRED_PROGRAMS, exe};

    fn v(text: &str) -> Version {
        text.parse().unwrap()
    }

    #[test]
    fn a_release_is_unpacked_next_to_the_running_version() {
        let dir = tempfile::tempdir().unwrap();
        let root = InstallRoot::new(dir.path().join("root"));
        install_fake_version(&root, "0.1.0");
        root.activate(&v("0.1.0")).unwrap();
        let running = std::fs::read(root.program(&v("0.1.0"), APP)).unwrap();
        let archive = dir.path().join("r.zip");
        release_zip(&archive, "0.2.0");

        let staged = unpack(&root, &v("0.2.0"), &archive).unwrap();

        assert_eq!(staged, root.version_dir(&v("0.2.0")));
        root.check_complete(&v("0.2.0")).unwrap();
        assert_eq!(
            std::fs::read_to_string(root.program(&v("0.2.0"), DAEMON)).unwrap(),
            format!("{} 0.2.0", exe(DAEMON))
        );
        assert_eq!(
            std::fs::read(root.program(&v("0.1.0"), APP)).unwrap(),
            running
        );
        assert_eq!(root.read_pointer().unwrap().unwrap().current, v("0.1.0"));
    }

    #[test]
    fn the_running_version_is_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let root = InstallRoot::new(dir.path().join("root"));
        install_fake_version(&root, "0.1.0");
        root.activate(&v("0.1.0")).unwrap();
        let archive = dir.path().join("r.zip");
        release_zip(&archive, "0.1.0");
        assert!(matches!(
            unpack(&root, &v("0.1.0"), &archive),
            Err(StageError::InUse(_))
        ));
    }

    #[test]
    fn path_traversal_entries_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let root = InstallRoot::new(dir.path().join("root"));
        let archive = dir.path().join("evil.zip");
        write_zip(&archive, &[("../../escaped.txt", b"x")]);
        assert!(matches!(
            unpack(&root, &v("0.2.0"), &archive),
            Err(StageError::UnsafeEntry(_))
        ));
        assert!(!dir.path().join("escaped.txt").exists());
        assert_eq!(root.installed_versions().unwrap(), Vec::<Version>::new());
    }

    #[test]
    fn an_archive_missing_a_program_is_not_left_installed() {
        let dir = tempfile::tempdir().unwrap();
        let root = InstallRoot::new(dir.path().join("root"));
        let archive = dir.path().join("partial.zip");
        write_zip(&archive, &[(&exe(APP), b"app only")]);
        assert!(matches!(
            unpack(&root, &v("0.2.0"), &archive),
            Err(StageError::Layout(LayoutError::Incomplete { .. }))
        ));
        assert!(!root.version_dir(&v("0.2.0")).exists());
    }

    #[test]
    fn a_leftover_copy_of_the_same_version_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let root = InstallRoot::new(dir.path().join("root"));
        install_fake_version(&root, "0.2.0");
        std::fs::write(root.version_dir(&v("0.2.0")).join("stale.txt"), b"x").unwrap();
        let archive = dir.path().join("r.zip");
        release_zip(&archive, "0.2.0");
        unpack(&root, &v("0.2.0"), &archive).unwrap();
        assert!(!root.version_dir(&v("0.2.0")).join("stale.txt").exists());
    }

    #[test]
    fn a_version_a_pending_update_targets_is_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let root = InstallRoot::new(dir.path().join("root"));
        install_fake_version(&root, "0.1.0");
        root.activate(&v("0.1.0")).unwrap();
        install_fake_version(&root, "0.2.0");
        let record = crate::journal::UpdateRecord {
            id: "u1".into(),
            from: v("0.1.0"),
            from_previous: None,
            to: v("0.2.0"),
            state_db: "x".into(),
            snapshot: crate::journal::Snapshot::NotTaken,
            phase: crate::journal::Phase::Trial { pid: 7 },
            run: "r1".into(),
        };
        crate::journal::testing::leave_pending(&root, &record).unwrap();
        let before = std::fs::read(root.program(&v("0.2.0"), DAEMON)).unwrap();
        let archive = dir.path().join("r.zip");
        release_zip(&archive, "0.2.0-other");

        assert!(matches!(
            unpack(&root, &v("0.2.0"), &archive),
            Err(StageError::PendingUpdate(_))
        ));
        assert_eq!(
            std::fs::read(root.program(&v("0.2.0"), DAEMON)).unwrap(),
            before
        );
    }

    /// Re-review finding 9: the pointer is read only under the updater
    /// lock; while another updater runs (and may switch it), staging
    /// decides nothing from it.
    #[test]
    fn staging_reads_the_pointer_only_under_the_updater_lock() {
        let dir = tempfile::tempdir().unwrap();
        let root = InstallRoot::new(dir.path().join("root"));
        install_fake_version(&root, "0.1.0");
        root.activate(&v("0.1.0")).unwrap();
        let _other = crate::journal::Journal::open(&root).unwrap();
        let archive = dir.path().join("r.zip");
        release_zip(&archive, "0.1.0");
        assert!(matches!(
            unpack(&root, &v("0.1.0"), &archive),
            Err(StageError::Update(ApplyError::Busy))
        ));
    }

    #[test]
    fn an_archive_that_unpacks_too_large_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let root = InstallRoot::new(dir.path().join("root"));
        let archive = dir.path().join("big.zip");
        release_zip(&archive, "0.2.0");
        let total: u64 = REQUIRED_PROGRAMS
            .iter()
            .map(|n| format!("{} 0.2.0", exe(n)).len() as u64)
            .sum();
        assert!(matches!(
            unpack_limited(&root, &v("0.2.0"), &archive, total - 1),
            Err(StageError::TooLarge(_))
        ));
        assert!(!root.version_dir(&v("0.2.0")).exists());
        unpack_limited(&root, &v("0.2.0"), &archive, total).unwrap();
    }

    #[test]
    fn an_incomplete_archive_never_replaces_an_existing_copy() {
        let dir = tempfile::tempdir().unwrap();
        let root = InstallRoot::new(dir.path().join("root"));
        install_fake_version(&root, "0.2.0");
        let archive = dir.path().join("partial.zip");
        write_zip(&archive, &[(&exe(APP), b"app only")]);
        assert!(matches!(
            unpack(&root, &v("0.2.0"), &archive),
            Err(StageError::Layout(LayoutError::Incomplete { .. }))
        ));
        root.check_complete(&v("0.2.0")).unwrap();
    }
}
