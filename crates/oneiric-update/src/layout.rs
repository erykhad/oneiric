//! The per-user install layout.
//!
//! ```text
//! %LOCALAPPDATA%\Programs\oneiric\
//!   oneiric-launcher.exe     what shortcuts start; never replaced by updates
//!   version.json             {"current": "0.2.0", "previous": "0.1.0"}
//!   versions\0.1.0\          oneiric.exe, oneiricd.exe, oneiric-updater.exe
//!   versions\0.2.0\
//!   updates\                 install id, downloads, snapshots, update records
//! ```
//!
//! Versions sit side by side and the pointer file names the current one, so
//! no running file is ever overwritten and no symlink is needed. The previous
//! version is kept for rollback; older ones are pruned.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use semver::Version;
use serde::{Deserialize, Serialize};

pub const POINTER_FILE: &str = "version.json";
pub const DAEMON: &str = "oneiricd";
pub const APP: &str = "oneiric";
pub const UPDATER: &str = "oneiric-updater";
pub const LAUNCHER: &str = "oneiric-launcher";
/// Programs every version directory must contain.
pub const REQUIRED_PROGRAMS: [&str; 3] = [DAEMON, APP, UPDATER];

/// `name` plus the platform's executable suffix (`.exe` on Windows).
pub fn exe(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

#[derive(Debug, thiserror::Error)]
pub enum LayoutError {
    #[error("{action} {}: {source}", path.display())]
    Io {
        action: &'static str,
        path: PathBuf,
        source: io::Error,
    },
    #[error("{} is not a valid pointer file: {source}", path.display())]
    BadPointer {
        path: PathBuf,
        source: serde_json::Error,
    },
    #[error("version {version} is not installed completely: {} is missing", missing.display())]
    Incomplete { version: Version, missing: PathBuf },
    #[error("no installed version can be started (pointer: {pointer:?})")]
    NothingToLaunch { pointer: Option<Pointer> },
}

fn io_err(action: &'static str, path: &Path) -> impl FnOnce(io::Error) -> LayoutError + use<> {
    let path = path.to_owned();
    move |source| LayoutError::Io {
        action,
        path,
        source,
    }
}

/// The contents of `version.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pointer {
    pub current: Version,
    #[serde(default)]
    pub previous: Option<Version>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallRoot {
    root: PathBuf,
}

impl InstallRoot {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// `%LOCALAPPDATA%\Programs\oneiric`, where the installer puts it.
    pub fn per_user_default() -> Option<Self> {
        std::env::var_os("LOCALAPPDATA")
            .map(|base| Self::new(PathBuf::from(base).join("Programs").join("oneiric")))
    }

    /// The root that contains the running executable, if it is laid out as
    /// one (the launcher sits in the root, other programs in
    /// `versions\<v>\`).
    pub fn of_exe(exe: &Path) -> Option<Self> {
        let dir = exe.parent()?;
        if dir.join(POINTER_FILE).is_file() {
            return Some(Self::new(dir));
        }
        let versions = dir.parent()?;
        if versions.file_name()? == "versions" {
            return Some(Self::new(versions.parent()?));
        }
        None
    }

    pub fn path(&self) -> &Path {
        &self.root
    }

    pub fn versions_dir(&self) -> PathBuf {
        self.root.join("versions")
    }

    /// `versions\<version>`. A parsed [`Version`] contains only
    /// `[0-9A-Za-z.+-]`, so it is always a single safe path component.
    pub fn version_dir(&self, version: &Version) -> PathBuf {
        self.versions_dir().join(version.to_string())
    }

    pub fn program(&self, version: &Version, name: &str) -> PathBuf {
        self.version_dir(version).join(exe(name))
    }

    pub fn updates_dir(&self) -> PathBuf {
        self.root.join("updates")
    }

    pub fn pointer_path(&self) -> PathBuf {
        self.root.join(POINTER_FILE)
    }

    pub fn read_pointer(&self) -> Result<Option<Pointer>, LayoutError> {
        let path = self.pointer_path();
        match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(|source| LayoutError::BadPointer { path, source }),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(io_err("reading", &path)(err)),
        }
    }

    pub fn write_pointer(&self, pointer: &Pointer) -> Result<(), LayoutError> {
        let json = serde_json::to_vec_pretty(pointer).unwrap_or_default();
        write_atomic(&self.pointer_path(), &json)
    }

    /// Fail unless every required program of `version` is present.
    pub fn check_complete(&self, version: &Version) -> Result<(), LayoutError> {
        for name in REQUIRED_PROGRAMS {
            let path = self.program(version, name);
            if !path.is_file() {
                return Err(LayoutError::Incomplete {
                    version: version.clone(),
                    missing: path,
                });
            }
        }
        Ok(())
    }

    /// Make `version` current and the old current the previous version.
    /// Activating the current version again changes nothing.
    pub fn activate(&self, version: &Version) -> Result<Pointer, LayoutError> {
        self.check_complete(version)?;
        let old = self.read_pointer()?;
        let pointer = match old {
            Some(old) if old.current == *version => return Ok(old),
            Some(old) => Pointer {
                current: version.clone(),
                previous: Some(old.current),
            },
            None => Pointer {
                current: version.clone(),
                previous: None,
            },
        };
        self.write_pointer(&pointer)?;
        Ok(pointer)
    }

    /// Versions present under `versions\`, oldest first. Directories whose
    /// names are not versions (staging leftovers) are skipped.
    pub fn installed_versions(&self) -> Result<Vec<Version>, LayoutError> {
        let dir = self.versions_dir();
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(io_err("listing", &dir)(err)),
        };
        let mut versions: Vec<Version> = entries
            .filter_map(Result::ok)
            .filter(|entry| entry.path().is_dir())
            .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
            .collect();
        versions.sort();
        Ok(versions)
    }

    /// Delete every version except the current and previous ones and `keep`.
    /// Returns the versions removed.
    ///
    /// Each version is first renamed to `versions\.trash-<v>-<id>`, so it
    /// leaves `versions\` in one step. Windows allows that even while one of
    /// its programs runs; that program's file then stays in the trash
    /// directory until a later prune finds it unlocked. A version whose
    /// directory cannot be renamed at all (a handle that refuses delete
    /// sharing) is left for next time.
    pub fn prune(&self, keep: &[Version]) -> Result<Vec<Version>, LayoutError> {
        self.sweep_trash();
        let pointer = self.read_pointer()?;
        let protected = |v: &Version| {
            keep.contains(v)
                || pointer
                    .as_ref()
                    .is_some_and(|p| p.current == *v || p.previous.as_ref() == Some(v))
        };
        let mut removed = Vec::new();
        for version in self.installed_versions()? {
            if protected(&version) {
                continue;
            }
            let dir = self.version_dir(&version);
            let trash = self
                .versions_dir()
                .join(format!(".trash-{version}-{}", random_id()));
            if std::fs::rename(&dir, &trash).is_err() {
                continue;
            }
            let _ = std::fs::remove_dir_all(&trash);
            removed.push(version);
        }
        Ok(removed)
    }

    /// Finish deleting what earlier prunes could not.
    fn sweep_trash(&self) {
        let Ok(entries) = std::fs::read_dir(self.versions_dir()) else {
            return;
        };
        for entry in entries.filter_map(Result::ok) {
            if entry.file_name().to_string_lossy().starts_with(".trash-") {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }

    /// The program to start for `name`: the current version's, or the
    /// previous version's if the current one is missing it.
    pub fn launch_target(&self, name: &str) -> Result<PathBuf, LayoutError> {
        let pointer = self.read_pointer()?;
        let candidates = pointer
            .iter()
            .flat_map(|p| std::iter::once(&p.current).chain(p.previous.as_ref()));
        for version in candidates {
            let path = self.program(version, name);
            if path.is_file() {
                return Ok(path);
            }
        }
        Err(LayoutError::NothingToLaunch { pointer })
    }

    /// A random id for this install, created on first use. It only feeds
    /// rollout bucketing and never leaves the machine.
    pub fn install_id(&self) -> Result<String, LayoutError> {
        let path = self.updates_dir().join("install-id");
        if let Ok(id) = std::fs::read_to_string(&path) {
            let id = id.trim();
            if !id.is_empty() {
                return Ok(id.to_owned());
            }
        }
        let id = random_id();
        std::fs::create_dir_all(self.updates_dir())
            .map_err(io_err("creating", &self.updates_dir()))?;
        write_atomic(&path, id.as_bytes())?;
        Ok(id)
    }
}

/// Write `bytes` to `path` so readers see the old or the new contents, never
/// a mix: write a sibling temp file, flush it to disk, rename it over `path`.
/// Retries briefly, because on Windows a reader holding the file open makes
/// the rename fail with a sharing violation.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), LayoutError> {
    use std::io::Write;
    let tmp = crate::fetch::with_suffix(path, ".tmp");
    let mut file = std::fs::File::create(&tmp).map_err(io_err("creating", &tmp))?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(io_err("writing", &tmp))?;
    drop(file);
    let mut attempt = 0;
    loop {
        match std::fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
            Err(_) if attempt < 20 => {
                attempt += 1;
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(err) => return Err(io_err("replacing", path)(err)),
        }
    }
}

/// 128 random bits in hex. `RandomState` is seeded from the OS RNG, so no
/// dependency is needed for an id that only has to be unique.
pub(crate) fn random_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    let half = || {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos()),
        );
        hasher.finish()
    };
    format!("{:016x}{:016x}", half(), half())
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// Install fake programs for `version` (their contents are just text).
    pub(crate) fn install_fake_version(root: &InstallRoot, version: &str) -> Version {
        let version: Version = version.parse().unwrap();
        let dir = root.version_dir(&version);
        std::fs::create_dir_all(&dir).unwrap();
        for name in REQUIRED_PROGRAMS {
            std::fs::write(dir.join(exe(name)), format!("{name} {version}")).unwrap();
        }
        version
    }
}

#[cfg(test)]
mod tests {
    use super::testing::install_fake_version;
    use super::*;

    fn v(text: &str) -> Version {
        text.parse().unwrap()
    }

    fn root() -> (tempfile::TempDir, InstallRoot) {
        let dir = tempfile::tempdir().unwrap();
        let root = InstallRoot::new(dir.path());
        (dir, root)
    }

    #[test]
    fn a_fresh_root_has_no_pointer() {
        let (_dir, root) = root();
        assert_eq!(root.read_pointer().unwrap(), None);
    }

    #[test]
    fn activating_moves_current_to_previous() {
        let (_dir, root) = root();
        install_fake_version(&root, "0.1.0");
        install_fake_version(&root, "0.2.0");
        root.activate(&v("0.1.0")).unwrap();
        let pointer = root.activate(&v("0.2.0")).unwrap();
        assert_eq!(
            pointer,
            Pointer {
                current: v("0.2.0"),
                previous: Some(v("0.1.0"))
            }
        );
        assert_eq!(root.read_pointer().unwrap(), Some(pointer));
    }

    #[test]
    fn activating_the_current_version_again_keeps_previous() {
        let (_dir, root) = root();
        install_fake_version(&root, "0.1.0");
        install_fake_version(&root, "0.2.0");
        root.activate(&v("0.1.0")).unwrap();
        root.activate(&v("0.2.0")).unwrap();
        let pointer = root.activate(&v("0.2.0")).unwrap();
        assert_eq!(pointer.previous, Some(v("0.1.0")));
    }

    #[test]
    fn an_incomplete_version_cannot_be_activated() {
        let (_dir, root) = root();
        install_fake_version(&root, "0.1.0");
        std::fs::remove_file(root.program(&v("0.1.0"), DAEMON)).unwrap();
        assert!(matches!(
            root.activate(&v("0.1.0")),
            Err(LayoutError::Incomplete { .. })
        ));
        assert_eq!(root.read_pointer().unwrap(), None);
    }

    #[test]
    fn the_launcher_starts_the_current_version() {
        let (_dir, root) = root();
        install_fake_version(&root, "0.1.0");
        install_fake_version(&root, "0.2.0");
        root.activate(&v("0.1.0")).unwrap();
        root.activate(&v("0.2.0")).unwrap();
        assert_eq!(
            root.launch_target(APP).unwrap(),
            root.program(&v("0.2.0"), APP)
        );
    }

    #[test]
    fn the_launcher_falls_back_to_the_previous_version() {
        let (_dir, root) = root();
        install_fake_version(&root, "0.1.0");
        install_fake_version(&root, "0.2.0");
        root.activate(&v("0.1.0")).unwrap();
        root.activate(&v("0.2.0")).unwrap();
        std::fs::remove_file(root.program(&v("0.2.0"), APP)).unwrap();
        assert_eq!(
            root.launch_target(APP).unwrap(),
            root.program(&v("0.1.0"), APP)
        );
    }

    #[test]
    fn nothing_launches_without_a_pointer() {
        let (_dir, root) = root();
        install_fake_version(&root, "0.1.0");
        assert!(matches!(
            root.launch_target(APP),
            Err(LayoutError::NothingToLaunch { pointer: None })
        ));
    }

    #[test]
    fn pruning_keeps_current_previous_and_requested_versions() {
        let (_dir, root) = root();
        for version in ["0.1.0", "0.2.0", "0.3.0", "0.4.0", "0.5.0"] {
            install_fake_version(&root, version);
        }
        root.activate(&v("0.3.0")).unwrap();
        root.activate(&v("0.4.0")).unwrap();
        let removed = root.prune(&[v("0.5.0")]).unwrap();
        assert_eq!(removed, vec![v("0.1.0"), v("0.2.0")]);
        assert_eq!(
            root.installed_versions().unwrap(),
            vec![v("0.3.0"), v("0.4.0"), v("0.5.0")]
        );
    }

    #[test]
    fn pruning_skips_a_version_whose_files_are_open() {
        let (_dir, root) = root();
        install_fake_version(&root, "0.1.0");
        install_fake_version(&root, "0.2.0");
        install_fake_version(&root, "0.3.0");
        root.activate(&v("0.2.0")).unwrap();
        root.activate(&v("0.3.0")).unwrap();
        // A handle that refuses delete sharing (a scanner, an editor) blocks
        // renaming the directory, so the version is skipped this time.
        let held = open_without_delete_sharing(&root.program(&v("0.1.0"), APP));
        let removed = root.prune(&[]).unwrap();
        if cfg!(windows) {
            assert!(removed.is_empty());
            root.check_complete(&v("0.1.0")).unwrap();
        }
        drop(held);
        root.prune(&[]).unwrap();
        assert_eq!(
            root.installed_versions().unwrap(),
            vec![v("0.2.0"), v("0.3.0")]
        );
    }

    /// A running program does not stop its directory from being renamed on
    /// Windows; only its own file stays locked. Pruning moves the version
    /// out of `versions\` at once and deletes the rest on a later prune.
    #[cfg(windows)]
    #[test]
    fn a_version_with_a_running_program_is_removed_once_it_stops() {
        let (_dir, root) = root();
        install_fake_version(&root, "0.1.0");
        install_fake_version(&root, "0.2.0");
        install_fake_version(&root, "0.3.0");
        let old_app = root.program(&v("0.1.0"), APP);
        let system = std::env::var_os("SystemRoot").unwrap();
        std::fs::copy(
            PathBuf::from(system).join("System32").join("PING.EXE"),
            &old_app,
        )
        .unwrap();
        let running = oneiric_process::Spawn::background(&old_app)
            .args(["-n", "30", "127.0.0.1"])
            .start()
            .unwrap();
        root.activate(&v("0.2.0")).unwrap();
        root.activate(&v("0.3.0")).unwrap();

        assert_eq!(root.prune(&[]).unwrap(), vec![v("0.1.0")]);
        assert_eq!(
            root.installed_versions().unwrap(),
            vec![v("0.2.0"), v("0.3.0")]
        );
        let leftovers = || {
            std::fs::read_dir(root.versions_dir())
                .unwrap()
                .filter_map(Result::ok)
                .filter(|e| e.file_name().to_string_lossy().starts_with(".trash-"))
                .count()
        };
        assert_eq!(leftovers(), 1, "the running exe is still on disk");

        running.kill().unwrap();
        root.prune(&[]).unwrap();
        assert_eq!(leftovers(), 0);
    }

    fn open_without_delete_sharing(path: &Path) -> std::fs::File {
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_SHARE_READ: u32 = 1;
            options.share_mode(FILE_SHARE_READ);
        }
        options.open(path).unwrap()
    }

    #[test]
    fn non_version_directories_are_ignored() {
        let (_dir, root) = root();
        install_fake_version(&root, "0.1.0");
        std::fs::create_dir_all(root.versions_dir().join(".staging-0.2.0")).unwrap();
        assert_eq!(root.installed_versions().unwrap(), vec![v("0.1.0")]);
    }

    #[test]
    fn the_install_id_is_created_once() {
        let (_dir, root) = root();
        let id = root.install_id().unwrap();
        assert_eq!(id.len(), 32);
        assert_eq!(root.install_id().unwrap(), id);
    }

    #[test]
    fn the_root_is_found_from_a_versioned_or_launcher_exe() {
        let (_dir, root) = root();
        install_fake_version(&root, "0.1.0");
        root.activate(&v("0.1.0")).unwrap();
        let updater = root.program(&v("0.1.0"), UPDATER);
        assert_eq!(InstallRoot::of_exe(&updater), Some(root.clone()));
        let launcher = root.path().join(exe(LAUNCHER));
        assert_eq!(InstallRoot::of_exe(&launcher), Some(root));
        assert_eq!(InstallRoot::of_exe(Path::new("C:/elsewhere/x.exe")), None);
    }
}
