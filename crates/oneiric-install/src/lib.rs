//! What `oneiricd`, the updater and the desktop app share about an
//! installed oneiric.
//!
//! The daemon needs a few facts from the update design (who may use the
//! state and when, in [`custody`]; where an installed build keeps its
//! state; the trial handshake, in [`trial`]; how to write a file atomically)
//! but none of the updater's network, archive or signature code. They live
//! here so `oneiric-server` does not depend on `oneiric-update`. The
//! desktop app takes its own directory from here too, by the daemon's rule
//! ([`default_local_config_dir`]). How the daemon runs the updater, and what
//! the updater answers, is in [`updater`].

pub mod custody;
pub mod fs;
pub mod launch;
pub mod lock;
pub mod run;
pub mod trial;
pub mod updater;

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The pointer file in an install root, naming the current version.
pub const POINTER_FILE: &str = "version.json";

/// The install root an executable belongs to, if it is laid out as one:
/// the launcher sits in the root next to [`POINTER_FILE`], every other
/// program in `<root>\versions\<version>\`.
pub fn install_root_of(exe: &Path) -> Option<PathBuf> {
    let dir = exe.parent()?;
    if dir.join(POINTER_FILE).is_file() {
        return Some(dir.to_owned());
    }
    let versions = dir.parent()?;
    let root = versions.parent()?;
    (versions.file_name()? == "versions" && root.join(POINTER_FILE).is_file())
        .then(|| root.to_owned())
}

/// Where a program is installed: its install root, and the version whose
/// directory it runs from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub root: PathBuf,
    pub version: String,
}

impl Installed {
    /// The install `exe` belongs to, if it runs from a version directory
    /// (`<root>\versions\<version>\`) of one.
    pub fn of(exe: &Path) -> Option<Self> {
        let root = install_root_of(exe)?;
        let dir = exe.parent()?;
        let version = dir.file_name()?.to_str()?.to_owned();
        (updater::version_dir(&root, &version) == dir).then_some(Self { root, version })
    }

    /// The one the running program belongs to; `None` for a development
    /// build.
    pub fn running() -> Option<Self> {
        Self::of(&std::env::current_exe().ok()?)
    }

    /// The version the install's pointer names now: another one than
    /// [`Self::version`] once an update has gone through. A moment's
    /// reading; what switches it is the updater, under its lock.
    pub fn current_version(&self) -> Option<String> {
        #[derive(serde::Deserialize)]
        struct Pointer {
            current: String,
        }
        let bytes = std::fs::read(self.root.join(POINTER_FILE)).ok()?;
        let pointer: Pointer = serde_json::from_slice(&bytes).ok()?;
        Some(pointer.current)
    }
}

/// Where an installed build keeps the daemon's state: a per-user data
/// directory outside the install root, so uninstalling keeps it.
///
/// - Windows: `%LOCALAPPDATA%\oneiric\state` (the Local AppData known
///   folder, as the OS reports it)
/// - macOS: `~/Library/Application Support/oneiric/state`
/// - elsewhere: `$XDG_DATA_HOME/oneiric/state` or
///   `~/.local/share/oneiric/state`
///
/// `None` if the system names no such directory. Callers that need another
/// one (tests, a second install) take it explicitly, as `--state-dir`.
pub fn per_user_state_dir() -> Option<PathBuf> {
    dirs::data_local_dir().map(|base| base.join("oneiric").join("state"))
}

/// Where an installed build keeps the daemon's `settings.json`: the per-user
/// config directory, apart from the state (see `docs/adr/0006-settings.md`).
///
/// - Windows: `%APPDATA%\oneiric` (the Roaming AppData known folder)
/// - macOS: `~/Library/Application Support/oneiric`
/// - elsewhere: `$XDG_CONFIG_HOME/oneiric` or `~/.config/oneiric`
///
/// `None` if the system names no such directory.
pub fn per_user_config_dir() -> Option<PathBuf> {
    dirs::config_dir().map(|base| base.join("oneiric"))
}

/// Where an installed desktop app keeps its client preferences: the
/// per-user config directory that stays on this machine, since they belong
/// to the device (see `docs/adr/0006-settings.md`).
///
/// - Windows: `%LOCALAPPDATA%\oneiric` (Local AppData: a roaming profile
///   does not carry it to other machines)
/// - macOS: `~/Library/Application Support/oneiric`
/// - elsewhere: `$XDG_CONFIG_HOME/oneiric` or `~/.config/oneiric`
///
/// `None` if the system names no such directory.
pub fn per_user_local_config_dir() -> Option<PathBuf> {
    dirs::config_local_dir().map(|base| base.join("oneiric"))
}

/// Where a development build keeps its state and config: `.dev`, relative
/// to the working directory, so it never reads or writes a real user's
/// files.
pub const DEV_DIR: &str = ".dev";

/// Whether the running executable belongs to an install root.
pub fn running_installed() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|exe| install_root_of(&exe))
        .is_some()
}

/// The state directory when none is given: [`per_user_state_dir`] for an
/// installed build, [`DEV_DIR`] for a development build.
pub fn default_state_dir() -> PathBuf {
    installed_or_dev(per_user_state_dir)
}

/// The config directory when none is given: [`per_user_config_dir`] for an
/// installed build, [`DEV_DIR`] for a development build. The daemon keeps
/// `settings.json` there and the desktop app its own preferences.
pub fn default_config_dir() -> PathBuf {
    installed_or_dev(per_user_config_dir)
}

/// The desktop app's directory for its client preferences when none is
/// given: [`per_user_local_config_dir`] for an installed build, [`DEV_DIR`]
/// for a development build.
pub fn default_local_config_dir() -> PathBuf {
    installed_or_dev(per_user_local_config_dir)
}

fn installed_or_dev(per_user: fn() -> Option<PathBuf>) -> PathBuf {
    running_installed()
        .then(per_user)
        .flatten()
        .unwrap_or_else(|| PathBuf::from(DEV_DIR))
}

/// Write `bytes` to `path` so readers see the old or the new contents, never
/// a mix: write a sibling temp file, flush it to disk, rename it over `path`.
/// Retries briefly, because on Windows a reader holding the file open makes
/// the rename fail with a sharing violation.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let mut file = std::fs::File::create(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    let mut attempt = 0;
    loop {
        match std::fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
            Err(_) if attempt < 20 => {
                attempt += 1;
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(err) => return Err(err),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A test binary runs from `target`, which is no install root.
    #[test]
    fn a_development_build_keeps_everything_in_the_dev_directory() {
        assert!(!running_installed());
        assert_eq!(default_state_dir(), PathBuf::from(DEV_DIR));
        assert_eq!(default_config_dir(), PathBuf::from(DEV_DIR));
        assert_eq!(default_local_config_dir(), PathBuf::from(DEV_DIR));
    }

    #[test]
    fn a_program_in_a_version_directory_belongs_to_its_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("oneiric");
        let version = root.join("versions").join("0.2.0");
        std::fs::create_dir_all(&version).unwrap();
        std::fs::write(root.join(POINTER_FILE), b"{}").unwrap();
        assert_eq!(
            install_root_of(&version.join("oneiricd.exe")),
            Some(root.clone())
        );
        assert_eq!(
            install_root_of(&root.join("oneiric-launcher.exe")),
            Some(root)
        );
    }

    #[test]
    fn an_installed_program_knows_its_version_and_the_current_one() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("oneiric");
        let version = root.join("versions").join("0.1.0");
        std::fs::create_dir_all(&version).unwrap();
        std::fs::write(
            root.join(POINTER_FILE),
            br#"{"current":"0.2.0","previous":"0.1.0"}"#,
        )
        .unwrap();
        let installed = Installed::of(&version.join("oneiric.exe")).unwrap();
        assert_eq!((&installed.root, &*installed.version), (&root, "0.1.0"));
        assert_eq!(installed.current_version().as_deref(), Some("0.2.0"));
        // The launcher belongs to the root, not to a version.
        assert_eq!(Installed::of(&root.join("oneiric-launcher.exe")), None);
        assert_eq!(Installed::running(), None);
    }

    #[test]
    fn a_development_build_belongs_to_no_root() {
        let dir = tempfile::tempdir().unwrap();
        let debug = dir.path().join("target").join("debug");
        std::fs::create_dir_all(&debug).unwrap();
        assert_eq!(install_root_of(&debug.join("oneiricd.exe")), None);
        // A `versions` directory alone is not an install root.
        let fake = dir.path().join("versions").join("x");
        std::fs::create_dir_all(&fake).unwrap();
        assert_eq!(install_root_of(&fake.join("oneiricd.exe")), None);
    }

    #[test]
    fn the_per_user_state_dir_is_an_absolute_oneiric_state_dir() {
        let dir = per_user_state_dir().unwrap();
        assert!(dir.is_absolute(), "{}", dir.display());
        assert!(
            dir.ends_with(Path::new("oneiric").join("state")),
            "{}",
            dir.display()
        );
    }

    #[test]
    fn atomic_writes_replace_the_whole_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.json");
        write_atomic(&path, b"first, and longer").unwrap();
        write_atomic(&path, b"second").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"second");
        assert!(!dir.path().join("f.json.tmp").exists());
    }
}
