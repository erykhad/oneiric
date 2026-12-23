//! This app's client preferences: what it keeps on this device apart from
//! the daemon's settings, which only the daemon reads and writes (ADR 0006:
//! appearance belongs to the client): the theme, how terminals look and
//! behave (ADR 0027), and what the title bar and the git panel show.
//!
//! They live in [`FILE_NAME`] in the app's local config directory
//! (`oneiric_install::default_local_config_dir`: `%LOCALAPPDATA%\oneiric`
//! when installed, so a roaming profile does not carry them to another
//! machine, and `.dev` in a development build). The file is JSON. A file
//! that cannot be read or does not parse
//! leaves every preference at its default and is never overwritten: a
//! change is then applied but not kept, and says why.

use std::path::{Path, PathBuf};

use oneiric_ui::view_model::ThemeId;
use oneiric_ui::view_model::git_panel::GitPanelPreferences;
use oneiric_ui::view_model::preferences::PreferenceGroup;
use oneiric_ui::view_model::terminal_preferences::TerminalPreferences;
use oneiric_ui::view_model::title_bar::TitleBarPreferences;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The preferences file's name in the local config directory.
pub const FILE_NAME: &str = "desktop.json";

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

/// What [`FILE_NAME`] holds.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
struct PreferencesFile {
    /// A [`ThemeId::id`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    theme: Option<String>,
    /// What of [`TerminalPreferences`] is not at its default, by name.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    terminal: Map<String, Value>,
    /// The same of [`TitleBarPreferences`] and [`GitPanelPreferences`].
    #[serde(default, rename = "titleBar", skip_serializing_if = "Map::is_empty")]
    title_bar: Map<String, Value>,
    #[serde(default, rename = "gitPanel", skip_serializing_if = "Map::is_empty")]
    git_panel: Map<String, Value>,
}

/// Say in the log what of `kept`, a file's preferences of group `T`, cannot
/// be used.
fn check<T: PreferenceGroup>(kept: &Map<String, Value>) {
    let (_, unusable) = T::from_changed(kept);
    if !unusable.is_empty() {
        tracing::warn!(
            ?unusable,
            "unusable preferences {}* in {FILE_NAME}; using their defaults",
            T::PREFIX
        );
    }
}

/// What became of reading the file at start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Loaded {
    /// Read, or missing (which reads as empty): it can be written.
    Usable,
    Unreadable,
    Invalid,
}

/// The preferences as the file holds them.
#[derive(Debug)]
pub struct Preferences {
    path: PathBuf,
    file: PreferencesFile,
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
            Ok(bytes) => match serde_json::from_slice::<PreferencesFile>(&bytes) {
                Ok(file) => (file, Loaded::Usable),
                Err(err) => {
                    tracing::warn!(path = %path.display(), "ignoring {FILE_NAME}: {err}");
                    (PreferencesFile::default(), Loaded::Invalid)
                }
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                (PreferencesFile::default(), Loaded::Usable)
            }
            Err(err) => {
                tracing::warn!(path = %path.display(), "cannot read {FILE_NAME}: {err}");
                (PreferencesFile::default(), Loaded::Unreadable)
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
        check::<TerminalPreferences>(&file.terminal);
        check::<TitleBarPreferences>(&file.title_bar);
        check::<GitPanelPreferences>(&file.git_panel);
        Self { path, file, loaded }
    }

    /// How terminals look and behave.
    pub fn terminal(&self) -> TerminalPreferences {
        TerminalPreferences::from_changed(&self.file.terminal).0
    }

    /// Choose `terminal`, returning the write that keeps it.
    pub fn set_terminal(&mut self, terminal: &TerminalPreferences) -> Result<Save, SaveError> {
        self.change(|file| file.terminal = terminal.changed())
    }

    /// What the title bar shows.
    pub fn title_bar(&self) -> TitleBarPreferences {
        TitleBarPreferences::from_changed(&self.file.title_bar).0
    }

    /// Choose `title_bar`, returning the write that keeps it.
    pub fn set_title_bar(&mut self, title_bar: &TitleBarPreferences) -> Result<Save, SaveError> {
        self.change(|file| file.title_bar = title_bar.changed())
    }

    /// How the git panel shows.
    pub fn git_panel(&self) -> GitPanelPreferences {
        GitPanelPreferences::from_changed(&self.file.git_panel).0
    }

    /// Choose `git_panel`, returning the write that keeps it.
    pub fn set_git_panel(&mut self, git_panel: &GitPanelPreferences) -> Result<Save, SaveError> {
        self.change(|file| file.git_panel = git_panel.changed())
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
        self.change(|file| {
            file.theme = (theme != ThemeId::default()).then(|| theme.id().to_owned());
        })
    }

    /// Change the file with `change`, returning the write that keeps it.
    fn change(&mut self, change: impl FnOnce(&mut PreferencesFile)) -> Result<Save, SaveError> {
        match self.loaded {
            Loaded::Usable => {}
            Loaded::Unreadable => return Err(SaveError::Unreadable),
            Loaded::Invalid => return Err(SaveError::Invalid),
        }
        change(&mut self.file);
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
    use oneiric_ui::view_model::git_panel::{DateFormat, FileView};

    use super::*;

    /// Choose `theme` and keep it, or panic.
    fn keep(preferences: &mut Preferences, theme: ThemeId) {
        preferences.set_theme(theme).unwrap().run().unwrap();
    }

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
        keep(&mut preferences, ThemeId::RosePine);
        assert_eq!(preferences.theme(), ThemeId::RosePine);
        assert_eq!(written(dir.path())["theme"], "rose-pine");
        assert_eq!(Preferences::load(dir.path()).theme(), ThemeId::RosePine);
    }

    #[test]
    fn terminals_preferences_are_kept_beside_the_theme() {
        let dir = tempfile::tempdir().unwrap();
        let mut preferences = Preferences::load(dir.path());
        keep(&mut preferences, ThemeId::RosePine);
        let larger = TerminalPreferences {
            font_size: 16,
            ..TerminalPreferences::default()
        };
        preferences.set_terminal(&larger).unwrap().run().unwrap();
        assert_eq!(
            written(dir.path()),
            serde_json::json!({ "theme": "rose-pine", "terminal": { "fontSize": 16 } })
        );
        assert_eq!(Preferences::load(dir.path()).terminal(), larger);
        // One bad value costs only itself.
        let file = r#"{ "theme": "graphite", "terminal": { "fontSize": 16, "bell": 1 } }"#;
        std::fs::write(dir.path().join(FILE_NAME), file).unwrap();
        let read = Preferences::load(dir.path());
        assert_eq!((read.theme(), read.terminal()), (ThemeId::Graphite, larger));
    }

    #[test]
    fn the_title_bars_and_the_git_panels_are_kept_apart() {
        let dir = tempfile::tempdir().unwrap();
        let mut preferences = Preferences::load(dir.path());
        let title_bar = TitleBarPreferences {
            show_branch_name: false,
            ..TitleBarPreferences::default()
        };
        let git_panel = GitPanelPreferences {
            view: FileView::Tree,
            date_format: DateFormat::Iso,
            ..GitPanelPreferences::default()
        };
        preferences
            .set_title_bar(&title_bar)
            .unwrap()
            .run()
            .unwrap();
        preferences
            .set_git_panel(&git_panel)
            .unwrap()
            .run()
            .unwrap();
        assert_eq!(
            written(dir.path()),
            serde_json::json!({
                "titleBar": { "showBranchName": false },
                "gitPanel": { "view": "tree", "dateFormat": "iso" },
            })
        );
        let read = Preferences::load(dir.path());
        assert_eq!((read.title_bar(), read.git_panel()), (title_bar, git_panel));
    }

    #[test]
    fn choosing_the_default_removes_the_key() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(FILE_NAME), r#"{"theme":"graphite"}"#).unwrap();
        let mut preferences = Preferences::load(dir.path());
        keep(&mut preferences, ThemeId::default());
        assert_eq!(written(dir.path()), serde_json::json!({}));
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
        keep(&mut preferences, ThemeId::TokyoNight);
        assert_eq!(written(&nested)["theme"], "tokyo-night");
    }
}
