//! This app's own preferences: what it keeps on this device apart from the
//! daemon's settings, which only the daemon reads and writes (ADR 0006:
//! appearance belongs to the client). Today that is the theme.
//!
//! They live in [`FILE_NAME`] in the app's config directory
//! ([`default_config_dir`], or `--config-dir`), next to the daemon's
//! `settings.json`. The file is JSON; a key this version does not know is
//! kept when the file is written, so an older app never drops a newer one's
//! preferences. A file that cannot be read or does not parse leaves every
//! preference at its default and is never overwritten: a change is then
//! applied but not kept, and says why.

use std::path::{Path, PathBuf};

use oneiric_ui::view_model::ThemeId;
use serde::{Deserialize, Serialize};

/// The preferences file's name in the config directory.
pub const FILE_NAME: &str = "desktop.json";

/// The config directory when none is given: the per-user one for an
/// installed build, `.dev` for a development build, as `oneiricd` decides
/// for its `settings.json`. A development build so never reads or writes a
/// real user's preferences.
pub fn default_config_dir() -> PathBuf {
    let installed = std::env::current_exe()
        .ok()
        .and_then(|exe| oneiric_install::install_root_of(&exe))
        .is_some();
    if installed && let Some(dir) = oneiric_install::per_user_config_dir() {
        return dir;
    }
    PathBuf::from(".dev")
}

/// Why a change could not be kept.
#[derive(Debug, thiserror::Error)]
pub enum SaveError {
    #[error("{FILE_NAME} could not be read when the app started")]
    Unreadable,
    #[error("{FILE_NAME} is not valid JSON; fix or delete it")]
    Invalid,
    #[error("could not write {FILE_NAME}: {0}")]
    Write(#[from] std::io::Error),
}

/// The file's contents.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
struct File {
    /// A [`ThemeId::id`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    theme: Option<String>,
    /// Keys this version does not know, kept as they are.
    #[serde(flatten)]
    other: serde_json::Map<String, serde_json::Value>,
}

/// What became of reading the file at start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Loaded {
    /// Read (or missing, which is the same as empty).
    Read,
    Unreadable,
    Invalid,
}

/// The preferences as the file holds them.
#[derive(Debug)]
pub struct Preferences {
    path: PathBuf,
    file: File,
    loaded: Loaded,
}

/// A write of the file, to run off the UI thread ([`Save::run`]).
#[derive(Debug)]
#[must_use = "a save does nothing until it runs"]
pub struct Save {
    path: PathBuf,
    bytes: Vec<u8>,
}

impl Save {
    /// Write the file atomically, creating its directory.
    pub fn run(self) -> Result<(), SaveError> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        oneiric_install::write_atomic(&self.path, &self.bytes)?;
        Ok(())
    }
}

impl Preferences {
    /// The preferences in [`FILE_NAME`] in `dir`. Never fails: what cannot
    /// be read is logged and left at its default.
    pub fn load(dir: &Path) -> Self {
        let path = dir.join(FILE_NAME);
        let (file, loaded) = match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<File>(&bytes) {
                Ok(file) => (file, Loaded::Read),
                Err(err) => {
                    tracing::warn!(path = %path.display(), "ignoring {FILE_NAME}: {err}");
                    (File::default(), Loaded::Invalid)
                }
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                (File::default(), Loaded::Read)
            }
            Err(err) => {
                tracing::warn!(path = %path.display(), "cannot read {FILE_NAME}: {err}");
                (File::default(), Loaded::Unreadable)
            }
        };
        if let Some(id) = &file.theme
            && ThemeId::from_id(id).is_none()
        {
            tracing::warn!(
                theme = id,
                "unknown theme in {FILE_NAME}; using the default"
            );
        }
        Self { path, file, loaded }
    }

    /// The theme chosen, or the default when none is (or an unknown one).
    pub fn theme(&self) -> ThemeId {
        self.file
            .theme
            .as_deref()
            .and_then(ThemeId::from_id)
            .unwrap_or_default()
    }

    /// Choose `theme`, returning the write that keeps it. The default is
    /// kept by removing the key, so a later default applies.
    pub fn set_theme(&mut self, theme: ThemeId) -> Result<Save, SaveError> {
        match self.loaded {
            Loaded::Read => {}
            Loaded::Unreadable => return Err(SaveError::Unreadable),
            Loaded::Invalid => return Err(SaveError::Invalid),
        }
        self.file.theme = (theme != ThemeId::default()).then(|| theme.id().to_owned());
        let mut bytes = serde_json::to_vec_pretty(&self.file)
            .map_err(|err| SaveError::Write(std::io::Error::other(err)))?;
        bytes.push(b'\n');
        Ok(Save {
            path: self.path.clone(),
            bytes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written(dir: &Path) -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(dir.join(FILE_NAME)).unwrap()).unwrap()
    }

    #[test]
    fn with_no_file_the_theme_is_the_default() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(Preferences::load(dir.path()).theme(), ThemeId::default());
    }

    #[test]
    fn a_chosen_theme_is_kept_for_the_next_start() {
        let dir = tempfile::tempdir().unwrap();
        let mut preferences = Preferences::load(dir.path());
        preferences
            .set_theme(ThemeId::RosePine)
            .unwrap()
            .run()
            .unwrap();
        assert_eq!(preferences.theme(), ThemeId::RosePine);
        assert_eq!(written(dir.path())["theme"], "rose-pine");
        assert_eq!(Preferences::load(dir.path()).theme(), ThemeId::RosePine);
    }

    #[test]
    fn choosing_the_default_removes_the_key() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(FILE_NAME), r#"{"theme":"graphite"}"#).unwrap();
        let mut preferences = Preferences::load(dir.path());
        preferences
            .set_theme(ThemeId::default())
            .unwrap()
            .run()
            .unwrap();
        assert_eq!(written(dir.path()), serde_json::json!({}));
    }

    #[test]
    fn keys_this_version_does_not_know_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(FILE_NAME),
            r#"{"theme":"graphite","font_size":15}"#,
        )
        .unwrap();
        let mut preferences = Preferences::load(dir.path());
        preferences
            .set_theme(ThemeId::Everforest)
            .unwrap()
            .run()
            .unwrap();
        assert_eq!(
            written(dir.path()),
            serde_json::json!({"theme": "everforest", "font_size": 15})
        );
    }

    #[test]
    fn an_unknown_theme_reads_as_the_default() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(FILE_NAME), r#"{"theme":"solarized"}"#).unwrap();
        assert_eq!(Preferences::load(dir.path()).theme(), ThemeId::default());
    }

    /// A broken file is the person's to fix: it is never overwritten.
    #[test]
    fn a_file_that_does_not_parse_is_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        std::fs::write(&path, "{ theme: ").unwrap();
        let mut preferences = Preferences::load(dir.path());
        assert_eq!(preferences.theme(), ThemeId::default());
        let err = preferences.set_theme(ThemeId::Graphite).unwrap_err();
        assert!(matches!(err, SaveError::Invalid), "{err}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ theme: ");
    }

    #[test]
    fn a_save_creates_the_directory() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("oneiric");
        let mut preferences = Preferences::load(&nested);
        preferences
            .set_theme(ThemeId::TokyoNight)
            .unwrap()
            .run()
            .unwrap();
        assert_eq!(written(&nested)["theme"], "tokyo-night");
    }
}
