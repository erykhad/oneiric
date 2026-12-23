//! The settings window's state: the daemon's settings as it last sent them,
//! what became of this window's writes, and what the window shows for a
//! section or a search.
//!
//! Like the workspace, the window shows only what the daemon sent: a
//! choice is sent as a write, and the selection moves when the daemon's
//! settings arrive, never before. One write is in flight at a time: the
//! daemon sends the settings a write made before its reply, so once the
//! reply is in, the next write names the version that write made.
//!
//! What a setting is called, what it does, where it applies and what it can
//! be come from the settings schema ([`definitions`]); the window only
//! arranges settings into sections.
//!
//! The Providers section also shows each provider's setup as the daemon
//! checked it ([`providers`]), above the provider's settings, and asks the
//! daemon to check again. Providers are the coding agents only; the Source
//! Control section shows the user's `git` and GitHub's `gh` as the daemon
//! checked them ([`source_control`]), under the git settings. The General
//! section shows Oneiric's own version and how it stands with a newer one
//! ([`updates`]), over the setting that has it checked for, and this app's
//! notifications.
//!
//! The window also shows this app's client preferences, which are not
//! settings (ADR 0006: appearance belongs to the client): the theme, and the
//! groups about terminals, the title bar, the git panel and notifications
//! ([`super::preferences`]). One takes effect as it is chosen. The model does not hold their values:
//! the caller passes those in effect ([`ClientPreferences`]) to what shows
//! or changes them, so each lives in one place. Each one's row, choices and
//! reset are its [`ClientPreference`] variant's.
//!
//! What is shown and changed is the user's own settings or, with a project
//! chosen, what that project overrides ([`scope`]).

use std::collections::HashSet;

use oneiric_protocol::ProjectId;
use oneiric_protocol::github::WireGithub;
use oneiric_protocol::providers::WireProviderStatus;
use oneiric_protocol::settings::{
    ClaudeSettings, GitSettings, LogLevel, ProjectSettings, SettingControl, SettingDefinition,
    SettingOverride, SettingStatus, Settings, TerminalSettings, definitions,
};
use oneiric_protocol::updates::WireUpdate;
use oneiric_protocol::usage::WireProvider;

use super::git_panel::GitPanelPreferences;
use super::keymap::{self, COMMAND_IDS, COMMANDS, Command, Group, Keymap};
use super::notifications::{NotificationPreferences, SHOW_NOTIFICATIONS};
use super::preferences::{PreferenceControl, PreferenceGroup, PreferenceRow};
use super::terminal_preferences::{CUSTOM_LINE_HEIGHT, TerminalPreferences};
use super::title_bar::TitleBarPreferences;
use super::updates::{self, Now, UpdateAction};
use super::{
    CommandOutcome, ConnectionStatus, NOT_CONNECTED, ProjectRow, SubmissionId, ThemeId, Tone,
};

pub mod card;
pub mod providers;
pub mod scope;
pub mod source_control;

use card::CardList;
use scope::{Choice, ProjectShown, Reach, SettingsScope};
use source_control::SourceControl;

pub use oneiric_protocol::settings::Scope;

/// What a write is called in the page's notice.
const SUBJECT: &str = "Setting";

/// What a write that met a `conflict` says: the daemon sent the file as it
/// now is just before.
pub const SETTINGS_CHANGED: &str =
    "the settings file was changed elsewhere meanwhile; this shows it as it is now";

/// What a choice or a reset in the window asks its owner to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsChange {
    /// Send `write` to the daemon; what becomes of it comes back under `id`
    /// ([`SettingsModel::write_outcome`]).
    Write {
        id: SubmissionId,
        write: SettingWrite,
    },
    /// Apply this theme and keep it, a client preference; how keeping it
    /// went comes back through [`SettingsModel::theme_saved`].
    Theme(ThemeId),
    /// Apply these preferences about terminals and keep them, as the theme.
    Terminal(TerminalPreferences),
    /// The same for those about the title bar, the git panel and
    /// notifications.
    TitleBar(TitleBarPreferences),
    GitPanel(GitPanelPreferences),
    Notifications(NotificationPreferences),
    /// Put these shortcuts in effect and keep them, as the theme.
    Keymap(Keymap),
    /// Ask the daemon to check every provider's setup again; the result
    /// comes back as the providers' list ([`SettingsModel::show_providers`]).
    CheckProviders,
    /// Ask the daemon to check for a newer version of itself; the result
    /// comes back through [`SettingsModel::show_update`].
    CheckForUpdates,
    /// Restart to update; what became of it comes back through
    /// [`SettingsModel::update_not_started`], or as a question.
    InstallUpdate,
}

/// One change to send: set a setting, or reset it to its default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingWrite {
    /// The setting's dotted key (`log.level`).
    pub key: String,
    /// The new value; `None` removes the setting from the file.
    pub value: Option<serde_json::Value>,
    /// The project it is for; `None`: the user's own setting.
    pub project: Option<ProjectId>,
    /// The version of the settings this window last showed.
    pub expected_version: String,
}

/// A page of the window, listed in its sidebar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum SectionId {
    /// The window opens on it.
    #[default]
    General,
    Appearance,
    Keymap,
    WindowLayout,
    Providers,
    SourceControl,
    Terminal,
}

impl SectionId {
    /// As selectors and automation name it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Appearance => "appearance",
            Self::Keymap => "keymap",
            Self::WindowLayout => "window-layout",
            Self::Providers => "providers",
            Self::SourceControl => "source-control",
            Self::Terminal => "terminal",
        }
    }
}

/// What a section is called and holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SectionDef {
    pub id: SectionId,
    pub label: &'static str,
    pub intro: &'static str,
    /// Its rows' keys (settings' dotted keys, client preferences' keys), in
    /// the order it lists them.
    pub keys: &'static [&'static str],
    /// The headings on its page, listed under it in the sidebar, each with
    /// the key of the first row under it, or none where the page has it over
    /// something else.
    pub groups: &'static [(&'static str, Option<&'static str>)],
}

/// The settings that go with one card, by the card's id and what their keys
/// start with: they show in the card, so each provider's (and each version
/// control's) fold away with it.
const CARD_SETTINGS: &[(&str, &str)] = &[
    ("claude", "providers.claude."),
    ("oneiric", "updates."),
    ("git", "git.confirmDefaultBranchCommit"),
];

/// The headings over what the daemon found, not over a setting: each
/// provider's card, Oneiric's own updates, and Source Control's two.
pub const CLAUDE: &str = "Claude";
pub const UPDATES: &str = "Updates";
pub const VERSION_CONTROL: &str = "Version control";
pub const SOURCE_CONTROL_PROVIDERS: &str = "Source control providers";

/// The sections whose intro says that they are this device's, so their rows
/// need not each.
const SAY_THIS_DEVICE: &[SectionId] = &[
    SectionId::Appearance,
    SectionId::Keymap,
    SectionId::WindowLayout,
];

/// The settings the window leaves out: only `settings.json` sets them.
/// What the daemon could not use for one shows with the problems about the
/// whole file.
pub const FILE_ONLY: &[&str] = &["log.level"];

/// Every section, in the order Zed's settings have theirs. Every setting
/// and client preference belongs to exactly one, but for [`FILE_ONLY`].
pub const SECTIONS: &[SectionDef] = &[
    SectionDef {
        id: SectionId::General,
        label: "General",
        intro: "Oneiric itself.",
        keys: &[
            "updates.auto",
            SHOW_NOTIFICATIONS,
            "notifications.needsYou",
            "notifications.turnEnds",
            "notifications.inFront",
            "notifications.sound",
        ],
        groups: &[(UPDATES, None), ("Notifications", Some(SHOW_NOTIFICATIONS))],
    },
    SectionDef {
        id: SectionId::Appearance,
        label: "Appearance",
        intro: "How this app looks on this device.",
        keys: &[THEME_KEY],
        groups: &[("Colors", Some(THEME_KEY))],
    },
    SectionDef {
        id: SectionId::Keymap,
        label: "Keymap",
        intro: "Click a shortcut to change it. Your changes are kept on this device, in keymap.json.",
        keys: &COMMAND_IDS,
        groups: KEYMAP_GROUPS,
    },
    SectionDef {
        id: SectionId::WindowLayout,
        label: "Window & Layout",
        intro: "What this app’s window shows on this device, and how.",
        keys: &[
            "titleBar.accountButton",
            "titleBar.showWorktreeName",
            "titleBar.showBranchName",
            "gitPanel.dateFormat",
            "gitPanel.groupBy",
            "gitPanel.sortBy",
            "gitPanel.view",
            "gitPanel.diffStats",
            "gitPanel.commitEditor",
            "git.fallbackBranchName",
            "git.autoFetch",
            "git.autoFetchInterval",
        ],
        groups: &[
            ("Title bar", Some("titleBar.accountButton")),
            ("Git panel", Some("gitPanel.dateFormat")),
        ],
    },
    SectionDef {
        id: SectionId::Providers,
        label: "Providers",
        intro: "The coding agents oneiricd runs on this machine.",
        keys: &[
            "providers.claude.path",
            "providers.claude.model",
            "providers.claude.permissionMode",
            "providers.claude.autoCompact",
            "providers.claude.autoResume",
        ],
        groups: &[(CLAUDE, None)],
    },
    SectionDef {
        id: SectionId::SourceControl,
        label: "Source Control",
        intro: "How threads use git, and where pull requests come from.",
        keys: &["git.setupScript", "git.confirmDefaultBranchCommit"],
        groups: &[
            ("Worktrees", Some("git.setupScript")),
            (VERSION_CONTROL, None),
            (SOURCE_CONTROL_PROVIDERS, None),
        ],
    },
    SectionDef {
        id: SectionId::Terminal,
        label: "Terminal",
        intro: "The shells and scripts that run in your threads’ folders.",
        keys: &[
            "terminal.shell",
            "terminal.program",
            "terminal.arguments",
            "terminal.workingDirectory",
            "terminal.env",
            "terminal.loadDotEnv",
            "terminal.detectVenv",
            "terminal.fontSize",
            "terminal.fontFamily",
            "terminal.fontFallbacks",
            "terminal.fontWeight",
            "terminal.ligatures",
            "terminal.lineHeight",
            CUSTOM_LINE_HEIGHT,
            "terminal.alternateScroll",
            "terminal.optionAsMeta",
            "terminal.copyOnSelect",
            "terminal.keepSelectionOnCopy",
            "terminal.links",
            "terminal.bell",
            "terminal.askBeforeClosing",
            "terminal.agentCommands",
            "terminal.maxScrollHistoryLines",
            "terminal.restore",
        ],
        groups: &[
            ("Environment", Some("terminal.shell")),
            ("Font", Some("terminal.fontSize")),
            ("Behavior settings", Some("terminal.alternateScroll")),
            ("Advanced settings", Some("terminal.maxScrollHistoryLines")),
        ],
    },
];

/// The Keymap page's headings, each over its first command.
const KEYMAP_GROUPS: &[(&str, Option<&str>)] = &{
    const GROUPS: [Group; 6] = [
        Group::App,
        Group::Threads,
        Group::Panels,
        Group::TerminalPanel,
        Group::Terminal,
        Group::Settings,
    ];
    let mut groups = [("", None); GROUPS.len()];
    let mut at = 0;
    while at < GROUPS.len() {
        let mut first = 0;
        while COMMANDS[first].group as u8 != GROUPS[at] as u8 {
            first += 1;
        }
        groups[at] = (GROUPS[at].label(), Some(COMMANDS[first].id));
        at += 1;
    }
    groups
};

/// The theme's key: the client preference the Appearance section shows.
pub const THEME_KEY: &str = "theme";

/// The client preferences in effect. The model shows and changes them but
/// does not hold them: the app does.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClientPreferences {
    pub theme: ThemeId,
    pub terminal: TerminalPreferences,
    pub title_bar: TitleBarPreferences,
    pub git_panel: GitPanelPreferences,
    pub notifications: NotificationPreferences,
    pub keymap: Keymap,
}

/// One client preference the window shows: its key, its row, and what
/// choosing or resetting it asks for. Adding one: a variant here, its key,
/// and its arms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientPreference {
    Theme,
    /// One about terminals, the title bar, the git panel or notifications.
    Terminal(&'static PreferenceRow),
    TitleBar(&'static PreferenceRow),
    GitPanel(&'static PreferenceRow),
    Notifications(&'static PreferenceRow),
    /// A command's shortcuts; the row shows them, and
    /// [`keymap::recording::Recording`] changes them.
    Shortcut(&'static Command),
}

impl ClientPreference {
    /// Every one.
    pub fn all() -> impl Iterator<Item = ClientPreference> {
        std::iter::once(Self::Theme)
            .chain(TerminalPreferences::ROWS.iter().map(Self::Terminal))
            .chain(TitleBarPreferences::ROWS.iter().map(Self::TitleBar))
            .chain(GitPanelPreferences::ROWS.iter().map(Self::GitPanel))
            .chain(
                NotificationPreferences::ROWS
                    .iter()
                    .map(Self::Notifications),
            )
            .chain(COMMANDS.iter().map(Self::Shortcut))
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Theme => THEME_KEY,
            Self::Terminal(row)
            | Self::TitleBar(row)
            | Self::GitPanel(row)
            | Self::Notifications(row) => row.key,
            Self::Shortcut(command) => command.id,
        }
    }

    /// Whether its row says anything with `current` in effect.
    fn applies(self, current: &ClientPreferences) -> bool {
        match self {
            Self::Theme | Self::Shortcut(_) => true,
            Self::Terminal(row) => current.terminal.applies(row.key),
            Self::TitleBar(row) => current.title_bar.applies(row.key),
            Self::GitPanel(row) => current.git_panel.applies(row.key),
            Self::Notifications(row) => current.notifications.applies(row.key),
        }
    }

    /// Whether its row says more of one over it, which it is drawn under.
    fn under(self) -> bool {
        match self {
            Self::Terminal(row) => row.key == CUSTOM_LINE_HEIGHT,
            Self::Notifications(row) => row.key != SHOW_NOTIFICATIONS,
            _ => false,
        }
    }

    /// The client preference at `key`, if it is one.
    pub fn at(key: &str) -> Option<Self> {
        Self::all().find(|preference| preference.key() == key)
    }

    /// Its row, with `current` in effect. It can always be changed: it
    /// needs no daemon.
    fn row(self, section: Option<&'static str>, current: &ClientPreferences) -> Row {
        let (title, description, modified, control) = match self {
            Self::Theme => (
                "Theme",
                "The colours of this app’s windows. Every theme is dark.",
                current.theme != ThemeId::default(),
                RowControl::Theme(
                    ThemeId::ALL
                        .into_iter()
                        .map(|theme| ThemeOption {
                            theme,
                            label: theme.name(),
                            selected: theme == current.theme,
                        })
                        .collect(),
                ),
            ),
            Self::Terminal(row) => shown_in(&current.terminal, row),
            Self::TitleBar(row) => shown_in(&current.title_bar, row),
            Self::GitPanel(row) => shown_in(&current.git_panel, row),
            Self::Notifications(row) => shown_in(&current.notifications, row),
            Self::Shortcut(command) => (
                command.title,
                command.about,
                current.keymap.is_changed(command),
                RowControl::Keys(current.keymap.of(command.id).cloned().collect()),
            ),
        };
        let note = match self {
            Self::Shortcut(command) => current.keymap.overruled(command),
            _ => None,
        };
        Row {
            key: self.key().to_owned(),
            title: title.to_owned(),
            description: description.to_owned(),
            scope: RowScope::ClientPreference,
            section,
            group: None,
            card: None,
            chip: RowScope::ClientPreference.label(),
            under: self.under(),
            modified,
            overridden: None,
            control,
            note: note.map(|(text, danger)| ChoiceNote { text, danger }),
            reach: None,
            enabled: true,
        }
    }

    /// The change that makes it `value` (as its file spells it: a theme by
    /// its [`ThemeId::id`]); `None` if it is in effect or no such value.
    fn with(self, value: serde_json::Value, current: &ClientPreferences) -> Option<SettingsChange> {
        match self {
            Self::Theme => ThemeId::from_id(value.as_str()?)
                .filter(|theme| *theme != current.theme)
                .map(SettingsChange::Theme),
            Self::Terminal(row) => current
                .terminal
                .with(row.key, value)
                .map(SettingsChange::Terminal),
            Self::TitleBar(row) => current
                .title_bar
                .with(row.key, value)
                .map(SettingsChange::TitleBar),
            Self::GitPanel(row) => current
                .git_panel
                .with(row.key, value)
                .map(SettingsChange::GitPanel),
            Self::Notifications(row) => current
                .notifications
                .with(row.key, value)
                .map(SettingsChange::Notifications),
            Self::Shortcut(_) => None,
        }
    }

    /// The change back to its default; `None` if it is at its default.
    fn reset(self, current: &ClientPreferences) -> Option<SettingsChange> {
        match self {
            Self::Theme => (current.theme != ThemeId::default())
                .then(|| SettingsChange::Theme(ThemeId::default())),
            Self::Terminal(row) => current
                .terminal
                .reset(row.key)
                .map(SettingsChange::Terminal),
            Self::TitleBar(row) => current
                .title_bar
                .reset(row.key)
                .map(SettingsChange::TitleBar),
            Self::GitPanel(row) => current
                .git_panel
                .reset(row.key)
                .map(SettingsChange::GitPanel),
            Self::Notifications(row) => current
                .notifications
                .reset(row.key)
                .map(SettingsChange::Notifications),
            Self::Shortcut(command) => current.keymap.reset(command).map(SettingsChange::Keymap),
        }
    }

    /// Its keys are what `query` says.
    fn has_keys(self, query: &str, current: &ClientPreferences) -> bool {
        let Self::Shortcut(command) = self else {
            return false;
        };
        let mut bindings = current.keymap.of(command.id);
        bindings.any(|binding| binding.keys.matches(query))
    }
}

/// What the preference `row` is about shows with its group as `current`:
/// its title and description, whether it is not at its default, and its
/// control.
fn shown_in(
    current: &impl PreferenceGroup,
    row: &PreferenceRow,
) -> (&'static str, &'static str, bool, RowControl) {
    let value = current.value(row.key);
    let options = |choices: &[(&str, &str)]| -> Vec<ChoiceOption> {
        choices
            .iter()
            .map(|(choice, label)| ChoiceOption {
                value: (*choice).to_owned(),
                label: (*label).to_owned(),
                selected: value.as_ref().is_some_and(|value| value == choice),
            })
            .collect()
    };
    let control = match row.control {
        PreferenceControl::Menu(choices) => RowControl::Menu(options(choices)),
        PreferenceControl::Switch => {
            RowControl::Switch(value.as_ref().and_then(serde_json::Value::as_bool))
        }
        PreferenceControl::Number { min, max, unit } => RowControl::Number(NumberField {
            value: value.as_ref().and_then(serde_json::Value::as_u64),
            min,
            max: Some(max),
            unit: unit.to_owned(),
        }),
        PreferenceControl::Text { placeholder } => RowControl::Text(TextField {
            value: value
                .as_ref()
                .and_then(|value| value.as_str())
                .map(str::to_owned),
            placeholder: placeholder.to_owned(),
            code: false,
        }),
    };
    let modified = current.reset(row.key).is_some();
    (row.title, row.description, modified, control)
}

/// What a client preference that could not be kept is called in the page's
/// notice.
const THEME_SUBJECT: &str = "Theme";
const TERMINAL_SUBJECT: &str = "Terminal preference";
const WINDOW_LAYOUT_SUBJECT: &str = "Window & Layout preference";
const KEYMAP_SUBJECT: &str = "Shortcut";
const NOTIFICATIONS_SUBJECT: &str = "Notification preference";

/// Where a row's value applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowScope {
    /// A machine setting.
    Machine,
    /// A user setting.
    User,
    /// A client preference: this app's, on this device.
    ClientPreference,
}

impl RowScope {
    /// What the row's chip says, if it has one.
    pub fn label(self) -> Option<&'static str> {
        match self {
            Self::Machine => Some("This machine"),
            Self::ClientPreference => Some("This device"),
            Self::User => None,
        }
    }
}

impl From<Scope> for RowScope {
    fn from(scope: Scope) -> Self {
        match scope {
            Scope::Machine => Self::Machine,
            Scope::User => Self::User,
        }
    }
}

/// One theme the theme control offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemeOption {
    pub theme: ThemeId,
    pub label: &'static str,
    pub selected: bool,
}

/// One option of a menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChoiceOption {
    /// The value, as the settings file spells it.
    pub value: String,
    pub label: String,
    pub selected: bool,
}

/// A section in the sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SectionItem {
    pub id: SectionId,
    pub label: &'static str,
    pub selected: bool,
    /// The daemon could not use a setting of this section.
    pub has_problem: bool,
    /// The headings on its page, listed under it while it is expanded.
    pub groups: Vec<GroupItem>,
    /// Whether it lists them.
    pub expanded: bool,
}

/// A heading of a section's page, in the sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupItem {
    pub label: &'static str,
    pub selected: bool,
}

/// What the sidebar has selected: a section, or a heading on its page.
pub type Place = (SectionId, Option<&'static str>);

/// A row on the page: one setting or one client preference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// Its key: a setting's dotted path, or a client preference's key.
    pub key: String,
    pub title: String,
    pub description: String,
    pub scope: RowScope,
    /// The section it belongs to, shown above it in search results.
    pub section: Option<&'static str>,
    /// The heading over it, if it is the first under one.
    pub group: Option<&'static str>,
    /// What says where it applies, unless its page's intro does.
    pub chip: Option<&'static str>,
    /// The card it is in, by its id, on a page that has cards.
    pub card: Option<&'static str>,
    /// It says more of the row before it, which it is drawn under.
    pub under: bool,
    /// It is not at its default: the settings file sets it, or a client
    /// preference has another value (it can be reset).
    pub modified: bool,
    /// What outranks the file for it, said for people; the value shown is
    /// then not the one in effect.
    pub overridden: Option<String>,
    pub control: RowControl,
    /// What the value chosen means, when the schema says.
    pub note: Option<ChoiceNote>,
    /// Which projects it reaches, where that needs saying.
    pub reach: Option<Reach>,
    /// It can be changed now.
    pub enabled: bool,
}

/// A row's control with what it shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowControl {
    /// One of the bundled themes, in [`ThemeId::ALL`] order, each shown in
    /// its own colours.
    Theme(Vec<ThemeOption>),
    /// A program's path, chosen with a file dialog.
    Path(PathValue),
    /// A command line, typed in a field ([`SettingsModel::set_text`]).
    Command(PathValue),
    /// On or off; `None` until the daemon has sent its settings.
    Switch(Option<bool>),
    /// Nothing to choose from yet: what the setting holds, or why there
    /// is no choice.
    Note(String),
    /// One of a few, in a menu, in the schema's order.
    Menu(Vec<ChoiceOption>),
    Number(NumberField),
    Text(TextField),
    /// Names, each with a value; `None` until the daemon has sent them.
    Variables(Option<Variables>),
    /// The keys that do a command.
    Keys(Vec<keymap::Binding>),
}

/// Names with values, each list sorted by name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Variables {
    /// Those to change here.
    pub own: Vec<(String, String)>,
    /// With a project chosen, those it has from the user's settings.
    pub inherited: Vec<(String, String)>,
}

/// A number to type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NumberField {
    /// `None` until the daemon has sent its settings.
    pub value: Option<u64>,
    pub min: u64,
    pub max: Option<u64>,
    /// What it counts ("px"), if that needs saying.
    pub unit: String,
}

impl NumberField {
    /// The number `typed` is, brought within what it can be; `None` if it
    /// is none.
    pub fn read(&self, typed: &str) -> Option<u64> {
        // As people write large ones: 10,000 or 10 000.
        let digits: String = typed
            .chars()
            .filter(|c| !matches!(c, ',' | ' ' | '_' | '\u{a0}'))
            .collect();
        let number: u64 = digits.parse().ok()?;
        Some(number.clamp(self.min, self.max.unwrap_or(u64::MAX)))
    }
}

/// Words to type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextField {
    /// `None` until the daemon has sent its settings.
    pub value: Option<String>,
    /// What stands there while there are none.
    pub placeholder: String,
    /// They are read by a program, so shown in code type.
    pub code: bool,
}

/// A variable oneiricd sets itself, and what to, for people.
pub const OWN_VARIABLES: [(&str, &str); 3] = [
    (
        "ONEIRIC_WORKTREE",
        "the folder the thread works in: its worktree, if it has one",
    ),
    ("ONEIRIC_ROOT", "the project’s folder"),
    (
        "ONEIRIC_PORT",
        "the first of ten ports that are the thread’s",
    ),
];

/// What the choice a row has means, said under it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChoiceNote {
    pub text: String,
    /// The choice is dangerous: said in the warning tone.
    pub danger: bool,
}

/// What a path or command setting holds, as far as this window knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathValue {
    /// The daemon has not sent its settings (not connected).
    Unknown,
    /// Not set: the daemon looks for the program.
    Unset,
    Set(String),
}

/// What the window's content shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub title: String,
    pub intro: String,
    /// With a project chosen, that nothing here can be changed for it.
    pub note: Option<&'static str>,
    /// Problems the daemon reported about this page's settings and, when
    /// it shows any, about the whole file; shown above the rows.
    pub problems: Vec<String>,
    /// Why the last change of this page's rows did not go through.
    pub notice: Option<String>,
    /// The providers the daemon has, with their setup, or why there is no
    /// list, above the rows; `None` on every page but Providers.
    pub providers: Option<CardList>,
    /// The version control and source control providers the daemon
    /// found, under the rows; `None` on every page but Source Control.
    pub source_control: Option<SourceControl>,
    /// What the keymap file holds that could not be used; on the Keymap
    /// page, over the rows.
    pub keymap_problems: Vec<String>,
    /// How many commands are not at their default keys, on the Keymap page:
    /// what resetting them all resets.
    pub changed_shortcuts: usize,
    /// Oneiric's own version and how it stands with a newer one, above the
    /// rows; `None` on every page but General.
    pub updates: Option<CardList>,
    pub rows: Vec<Row>,
}

/// The settings as the daemon last sent them.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Shown {
    /// As the file spells them, to read a setting by its key.
    values: serde_json::Value,
    version: String,
    status: Vec<SettingStatus>,
    /// About the whole file.
    problems: Vec<String>,
    /// What applies in each project.
    projects: Vec<ProjectShown>,
}

impl Shown {
    fn project(&self, id: ProjectId) -> Option<&ProjectShown> {
        self.projects.iter().find(|project| project.id == id)
    }

    /// The values in `scope`: the user's, or a project's.
    fn values_in(&self, scope: SettingsScope) -> Option<&serde_json::Value> {
        match scope {
            SettingsScope::AllProjects => Some(&self.values),
            SettingsScope::Project(id) => Some(&self.project(id)?.values),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsModel {
    status: ConnectionStatus,
    /// `None` until the daemon has sent its settings on this connection.
    shown: Option<Shown>,
    /// What it sent on an earlier connection: rows that go with a value
    /// stay while there is none.
    last: Option<Shown>,
    /// Whom the settings shown are for.
    scope: SettingsScope,
    /// The projects to choose from.
    projects: Vec<Choice>,
    /// The daemon's machine, once known.
    machine: Option<String>,
    /// Every setting the schema defines.
    definitions: Vec<SettingDefinition>,
    /// The write sent and not yet answered.
    pending: Option<SubmissionId>,
    /// Why the last write did not go through, until the next one.
    notice: Option<String>,
    /// Why the last theme chosen could not be kept, until one is.
    theme_notice: Option<String>,
    /// Each provider's setup, as the daemon last sent it on this
    /// connection.
    providers: Option<Vec<WireProviderStatus>>,
    /// GitHub (and the user's `git`) as the daemon last sent it on this
    /// connection, for the Source Control section.
    github: Option<WireGithub>,
    /// What this app's keymap file holds that could not be used.
    keymap_problems: Vec<String>,
    /// Oneiric's own updates as the daemon last said on this connection,
    /// for the General section.
    update: Option<WireUpdate>,
    /// Why a restart asked for on the General page did not start, until
    /// the user asks for something there again.
    update_notice: Option<String>,
    now: Now,
    next_submission: u64,
}

impl Default for SettingsModel {
    fn default() -> Self {
        Self {
            status: ConnectionStatus::Connecting,
            shown: None,
            last: None,
            scope: SettingsScope::default(),
            projects: Vec::new(),
            machine: None,
            definitions: definitions(),
            pending: None,
            notice: None,
            theme_notice: None,
            providers: None,
            github: None,
            keymap_problems: Vec::new(),
            update: None,
            update_notice: None,
            now: Now::default(),
            next_submission: 1,
        }
    }
}

/// The value at dotted `key` in `values`.
fn value_in<'a>(values: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
    key.split('.')
        .try_fold(values, |node, name| node.as_object()?.get(name))
}

impl SettingsModel {
    pub fn set_status(&mut self, status: ConnectionStatus) {
        // Settings from an earlier connection may be stale: the daemon sends
        // them again once connected.
        // A write in flight has had its outcome by now (the connection
        // reports unanswered writes before it reports the loss); none is
        // left waiting, so the window cannot stay disabled.
        if status != ConnectionStatus::Connected {
            if let Some(shown) = self.shown.take() {
                self.last = Some(shown);
            }
            self.pending = None;
            self.providers = None;
            self.github = None;
            self.update = None;
        }
        self.status = status;
    }

    /// The daemon's settings, as it sent them: each setting's status, and
    /// the problems about the whole file.
    pub fn show(
        &mut self,
        settings: Settings,
        version: String,
        status: Vec<SettingStatus>,
        problems: Vec<String>,
    ) {
        self.shown = Some(Shown {
            values: serde_json::to_value(&settings).unwrap_or_default(),
            version,
            status,
            problems,
            projects: Vec::new(),
        });
    }

    /// The providers the daemon has, each with its setup, as it sent
    /// them: the whole list, which replaces the last.
    pub fn show_providers(&mut self, providers: Vec<WireProviderStatus>) {
        self.providers = Some(providers);
    }

    /// GitHub (and the user's `git`) as the daemon sent it, for the
    /// Source Control section.
    pub fn show_github(&mut self, github: WireGithub) {
        self.github = Some(github);
    }

    /// Oneiric's own updates as the daemon sent them, for the General
    /// section.
    pub fn show_update(&mut self, update: WireUpdate) {
        self.update = Some(update);
    }

    /// The time, for the words that depend on it.
    pub fn set_now(&mut self, now: Now) {
        self.now = now;
    }

    /// The restart asked for on the General page did not start.
    pub fn update_not_started(&mut self, reason: &str) {
        self.update_notice = Some(updates::not_started_notice(reason));
    }

    /// The change the General page's button asks for, as things stand;
    /// `None` while it does nothing.
    pub fn update(&mut self) -> Option<SettingsChange> {
        let action = updates::action(self.update.as_ref(), &self.status)?;
        self.update_notice = None;
        Some(match action {
            UpdateAction::Check => SettingsChange::CheckForUpdates,
            UpdateAction::Install => SettingsChange::InstallUpdate,
        })
    }

    /// The change that asks the daemon to check `git` and `gh` again (with
    /// the providers: `check_providers` checks every program); `None`
    /// while it cannot be asked: not connected, nothing heard yet, or a
    /// check runs.
    pub fn refresh_source_control(&self) -> Option<SettingsChange> {
        source_control::can_check(self.github.as_ref(), &self.status)
            .then_some(SettingsChange::CheckProviders)
    }

    /// The change that asks the daemon to check the providers again;
    /// `None` while it cannot be asked: not connected, no providers heard
    /// of yet (the daemon is checking them), or a check runs.
    pub fn check_providers(&self) -> Option<SettingsChange> {
        let connected = self.status == ConnectionStatus::Connected;
        let idle = self.providers.as_ref().is_some_and(|providers| {
            !providers.is_empty() && providers.iter().all(|status| !status.checking)
        });
        (connected && idle).then_some(SettingsChange::CheckProviders)
    }

    /// How keeping the last theme chosen went: a failure is said on the
    /// Appearance page until a theme is kept.
    pub fn theme_saved(&mut self, result: Result<(), String>) {
        self.kept(THEME_SUBJECT, result);
    }

    /// How keeping the last preference about terminals went, as
    /// [`Self::theme_saved`].
    pub fn terminal_saved(&mut self, result: Result<(), String>) {
        self.kept(TERMINAL_SUBJECT, result);
    }

    /// How keeping the last preference about the title bar or the git
    /// panel went, as [`Self::theme_saved`].
    pub fn window_layout_saved(&mut self, result: Result<(), String>) {
        self.kept(WINDOW_LAYOUT_SUBJECT, result);
    }

    /// How keeping the last preference about notifications went, as
    /// [`Self::theme_saved`].
    pub fn notifications_saved(&mut self, result: Result<(), String>) {
        self.kept(NOTIFICATIONS_SUBJECT, result);
    }

    /// How keeping the last shortcut went, as [`Self::theme_saved`].
    pub fn keymap_saved(&mut self, result: Result<(), String>) {
        self.kept(KEYMAP_SUBJECT, result);
    }

    /// The keymap file was read: what of it could not be used, for people.
    pub fn show_keymap_problems(&mut self, problems: Vec<String>) {
        self.keymap_problems = problems;
    }

    fn kept(&mut self, what: &str, result: Result<(), String>) {
        self.theme_notice = result
            .err()
            .map(|reason| format!("{what} not saved: {reason}"));
    }

    /// The daemon's status of the setting at `key` in the scope shown, once
    /// it has sent one.
    fn status_of(&self, key: &str) -> Option<&SettingStatus> {
        match self.scope {
            SettingsScope::AllProjects => self.users_status_of(key),
            SettingsScope::Project(_) => self.chosen_project()?.status_of(key),
        }
    }

    fn users_status_of(&self, key: &str) -> Option<&SettingStatus> {
        let status = &self.shown.as_ref()?.status;
        status.iter().find(|status| status.key == key)
    }

    /// What the daemon could not use for the setting at `key`: for the user,
    /// unless a project is chosen, and for the projects in the scope shown.
    fn problems_of<'a>(&'a self, key: &'a str) -> impl Iterator<Item = &'a String> {
        let users = self
            .users_status_of(key)
            .filter(|_| self.scope.project().is_none());
        let projects = self.projects_in_scope();
        users
            .into_iter()
            .chain(projects.filter_map(|project| project.status_of(key)))
            .flat_map(|status| status.problems.iter())
    }

    /// Every value in the scope shown, once the daemon has sent them.
    fn values(&self) -> Option<&serde_json::Value> {
        self.shown.as_ref()?.values_in(self.scope)
    }

    /// The value of the setting at dotted `key` in the scope shown, once the
    /// daemon has sent it.
    fn value_of(&self, key: &str) -> Option<&serde_json::Value> {
        value_in(self.values()?, key)
    }

    /// The same, or what it was on an earlier connection while the daemon
    /// has sent none on this one.
    fn last_value_of(&self, key: &str) -> Option<&serde_json::Value> {
        let shown = self.shown.as_ref().or(self.last.as_ref())?;
        value_in(shown.values_in(self.scope)?, key)
    }

    fn definition(&self, key: &str) -> Option<&SettingDefinition> {
        self.definitions.iter().find(|def| def.key == key)
    }

    /// Whether a change can be sent now: connected, the settings are in,
    /// and no write is waiting for its reply.
    pub fn can_change(&self) -> bool {
        self.status == ConnectionStatus::Connected
            && self.values().is_some()
            && self.pending.is_none()
    }

    /// Why the last write did not go through.
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// Why the last theme chosen could not be kept.
    pub fn theme_notice(&self) -> Option<&str> {
        self.theme_notice.as_deref()
    }

    /// The sidebar's status line and its tone.
    pub fn status(&self) -> (String, Tone) {
        match (&self.status, &self.shown) {
            (ConnectionStatus::Connected, Some(_)) => {
                ("Connected to oneiricd".to_owned(), Tone::Success)
            }
            (ConnectionStatus::Connected, None) | (ConnectionStatus::Connecting, _) => {
                ("Connecting to oneiricd…".to_owned(), Tone::Warning)
            }
            (ConnectionStatus::Disconnected(reason), _) => {
                (format!("Disconnected: {reason}"), Tone::Error)
            }
        }
    }

    /// The sidebar's sections, what is `selected` marked unless a search is
    /// on, and those `expanded` with the headings on their pages. A search
    /// expands every one, as Zed's does.
    pub fn sections(
        &self,
        selected: Place,
        expanded: &HashSet<SectionId>,
        query: &str,
    ) -> Vec<SectionItem> {
        let searching = !query.trim().is_empty();
        let is = |place: Place| !searching && place == selected;
        SECTIONS
            .iter()
            .map(|section| {
                let id = section.id;
                let opens = searching || expanded.contains(&id);
                let groups = section.groups.iter().filter(|_| opens);
                SectionItem {
                    id,
                    label: section.label,
                    selected: is((id, None)),
                    has_problem: section
                        .keys
                        .iter()
                        .any(|key| self.problems_of(key).next().is_some())
                        || (id == SectionId::Keymap && !self.keymap_problems.is_empty()),
                    groups: groups
                        .map(|(label, _)| GroupItem {
                            label,
                            selected: is((id, Some(label))),
                        })
                        .collect(),
                    expanded: opens,
                }
            })
            .collect()
    }

    /// What the content shows: the `selected` section, or the rows that
    /// match `query` across every section when it is not blank, with
    /// `current` client preferences in effect.
    pub fn page(&self, selected: SectionId, query: &str, current: ClientPreferences) -> Page {
        let typed = query.trim();
        let query = typed.to_lowercase();
        if query.is_empty() {
            let Some(section) = SECTIONS.iter().find(|section| section.id == selected) else {
                return self.page_of(String::new(), String::new(), Vec::new());
            };
            let rows: Vec<Row> = section
                .keys
                .iter()
                .filter_map(|key| {
                    let group = section
                        .groups
                        .iter()
                        .find(|(_, first)| *first == Some(*key));
                    let mut row = self.row(key, None, &current)?;
                    row.group = group.map(|(group, _)| *group);
                    let said = SAY_THIS_DEVICE.contains(&section.id)
                        && row.scope == RowScope::ClientPreference;
                    row.chip = row.chip.filter(|_| !said);
                    row.card = CARD_SETTINGS
                        .iter()
                        .find(|(_, start)| key.starts_with(start))
                        .map(|(card, _)| *card);
                    Some(row)
                })
                .collect();
            let mut page = self.page_of(section.label.to_owned(), section.intro.to_owned(), rows);
            match section.id {
                SectionId::Providers => {
                    page.providers = Some(providers::list(self.providers.as_deref(), &self.status));
                }
                SectionId::SourceControl => {
                    page.source_control = Some(source_control::source_control(
                        self.github.as_ref(),
                        &self.status,
                    ));
                }
                SectionId::Keymap => {
                    page.keymap_problems.clone_from(&self.keymap_problems);
                    // To reset, which a project's scope cannot.
                    if self.scope == SettingsScope::AllProjects {
                        page.changed_shortcuts = current.keymap.changed();
                    }
                }
                SectionId::General => {
                    let card = updates::card(self.update.as_ref(), &self.status, self.now);
                    page.updates = Some(card);
                    if let Some(notice) = &self.update_notice {
                        page.notice = Some(match page.notice.take() {
                            Some(before) => format!("{before}\n{notice}"),
                            None => notice.clone(),
                        });
                    }
                }
                SectionId::Appearance | SectionId::WindowLayout | SectionId::Terminal => {}
            }
            return page;
        }
        let rows: Vec<Row> = SECTIONS
            .iter()
            .flat_map(|section| section.keys.iter().map(move |key| (section, key)))
            .filter_map(|(section, key)| self.row(key, Some(section.label), &current))
            .filter(|row| {
                // One stands for those that would show under it.
                let under = self.definitions.iter().filter(|def| {
                    let under = def.under.as_ref();
                    under.is_some_and(|under| under.setting == row.key)
                });
                let texts = under.flat_map(|def| [&def.title, &def.description, &def.key]);
                [&row.title, &row.description, &row.key]
                    .into_iter()
                    .chain(texts)
                    .any(|text| text.to_lowercase().contains(&query))
                    || ClientPreference::at(&row.key)
                        .is_some_and(|preference| preference.has_keys(&query, &current))
            })
            .collect();
        let intro = match rows.len() {
            0 => format!("Nothing matches “{typed}”."),
            1 => "1 match".to_owned(),
            n => format!("{n} matches"),
        };
        let nothing = rows.is_empty();
        let mut page = self.page_of("Search".to_owned(), intro, rows);
        if nothing {
            page.note = None;
        }
        page
    }

    /// A page of `rows`, with what the daemon and this window have to say
    /// about them: problems and notices about settings where it shows a
    /// setting, the theme's notice where it shows a client preference.
    fn page_of(&self, title: String, intro: String, mut rows: Vec<Row>) -> Page {
        let note = self.page_note(&mut rows);
        let shows_setting = rows
            .iter()
            .any(|row| row.scope != RowScope::ClientPreference);
        let shows_preference = rows
            .iter()
            .any(|row| row.scope == RowScope::ClientPreference);
        let left_out = FILE_ONLY.iter().flat_map(|key| self.problems_of(key));
        let entries = self
            .projects_in_scope()
            .flat_map(|project| project.problems.iter());
        let file = self
            .shown
            .iter()
            .flat_map(|shown| shown.problems.iter())
            .chain(entries)
            .chain(left_out)
            .filter(|_| shows_setting);
        let settings = rows.iter().flat_map(|row| self.problems_of(&row.key));
        let mut problems: Vec<String> = Vec::new();
        for problem in file.chain(settings) {
            if !problems.contains(problem) {
                problems.push(problem.clone());
            }
        }
        let notices: Vec<&str> = [
            self.notice.as_deref().filter(|_| shows_setting),
            self.theme_notice.as_deref().filter(|_| shows_preference),
        ]
        .into_iter()
        .flatten()
        .collect();
        Page {
            title,
            intro,
            note,
            problems,
            notice: (!notices.is_empty()).then(|| notices.join("\n")),
            providers: None,
            source_control: None,
            keymap_problems: Vec::new(),
            changed_shortcuts: 0,
            updates: None,
            rows,
        }
    }

    /// The row at `key`, a client preference or a setting the schema
    /// defines, in the scope shown; `None` for any other key.
    fn row(
        &self,
        key: &str,
        section: Option<&'static str>,
        current: &ClientPreferences,
    ) -> Option<Row> {
        let row = self.row_at(key, section, current)?;
        Some(self.in_scope(row))
    }

    fn row_at(
        &self,
        key: &str,
        section: Option<&'static str>,
        current: &ClientPreferences,
    ) -> Option<Row> {
        if let Some(preference) = ClientPreference::at(key) {
            if !preference.applies(current) {
                return None;
            }
            return Some(preference.row(section, current));
        }
        let def = self.definition(key).cloned()?;
        // One that means nothing now is not there.
        if let Some(under) = &def.under {
            let other = self.last_value_of(&under.setting)?;
            if !under.values.contains(other) {
                return None;
            }
        }
        let value = self.value_of(key).and_then(|value| value.as_str());
        let mut note = None;
        let control = match def.control {
            SettingControl::Program => RowControl::Path(match (self.values(), value) {
                (None, _) => PathValue::Unknown,
                (Some(_), None) => PathValue::Unset,
                (Some(_), Some(path)) => PathValue::Set(path.to_owned()),
            }),
            SettingControl::Model => self.model_control(key, value),
            SettingControl::Command => RowControl::Command(match (self.values(), value) {
                (None, _) => PathValue::Unknown,
                (Some(_), None) => PathValue::Unset,
                (Some(_), Some(line)) => PathValue::Set(line.to_owned()),
            }),
            SettingControl::Switch => {
                RowControl::Switch(self.value_of(key).and_then(serde_json::Value::as_bool))
            }
            SettingControl::Text { default } => RowControl::Text(TextField {
                value: self.values().and(value).map(str::to_owned),
                placeholder: default,
                code: true,
            }),
            SettingControl::Number { min, max, unit } => RowControl::Number(NumberField {
                value: self.value_of(key).and_then(serde_json::Value::as_u64),
                min,
                max,
                unit: unit.unwrap_or_default(),
            }),
            SettingControl::Words => RowControl::Text(TextField {
                value: self
                    .value_of(key)
                    .and_then(serde_json::Value::as_array)
                    .map(|words| {
                        let words: Vec<&str> =
                            words.iter().filter_map(serde_json::Value::as_str).collect();
                        words.join(" ")
                    }),
                placeholder: "None".to_owned(),
                code: true,
            }),
            SettingControl::Variables => RowControl::Variables(self.variables(key)),
            SettingControl::Plain | SettingControl::Menu => {
                note = def
                    .choices
                    .iter()
                    .find(|choice| value == Some(choice.value.as_str()))
                    .and_then(|choice| {
                        Some(ChoiceNote {
                            text: choice.description.clone()?,
                            danger: choice.danger,
                        })
                    });
                let options = def.choices.iter().map(|choice| ChoiceOption {
                    value: choice.value.clone(),
                    label: choice.title.clone().unwrap_or_else(|| label(&choice.value)),
                    selected: value == Some(choice.value.as_str()),
                });
                RowControl::Menu(options.collect())
            }
        };
        let status = self.status_of(key);
        Some(Row {
            key: def.key,
            title: def.title,
            description: def.description,
            scope: def.scope.into(),
            section,
            group: None,
            card: None,
            chip: RowScope::from(def.scope).label(),
            under: def.under.is_some(),
            modified: status.is_some_and(|status| status.set_in_file),
            overridden: status
                .and_then(|status| status.overridden_by.as_ref())
                .map(overridden),
            control,
            note,
            reach: None,
            enabled: self.can_change(),
        })
    }

    /// The control of a model setting (`providers.<id>.model`): the models
    /// the provider's program offers, as the daemon last sent them, the
    /// one set (or, unset, the program's own default) selected.
    fn model_control(&self, key: &str, value: Option<&str>) -> RowControl {
        if self.values().is_none() {
            return RowControl::Note("Unknown".to_owned());
        }
        let status = self.provider_of(key);
        let models = status
            .map(|status| status.models.as_slice())
            .unwrap_or_default();
        if models.is_empty() {
            let name = status.map_or("its program", |status| providers::names(status.provider).0);
            return RowControl::Note(match (status, value) {
                (_, Some(model)) => model.to_owned(),
                (None, None) => "The models show once oneiricd has checked its provider".to_owned(),
                (Some(_), None) => {
                    format!("None to choose from: {name} was not found or not asked")
                }
            });
        }
        let mut options: Vec<ChoiceOption> = models
            .iter()
            .map(|model| ChoiceOption {
                value: model.value.clone(),
                label: model.label.clone(),
                selected: match value {
                    Some(value) => model.value == value,
                    None => model.default,
                },
            })
            .collect();
        // One set by hand that the program does not list still shows.
        if let Some(value) = value.filter(|_| !options.iter().any(|option| option.selected)) {
            options.push(ChoiceOption {
                value: value.to_owned(),
                label: value.to_owned(),
                selected: true,
            });
        }
        RowControl::Menu(options)
    }

    /// The setup of the provider whose settings group (`providers.<id>.*`)
    /// holds the setting at `key`, as the daemon last sent it.
    fn provider_of(&self, key: &str) -> Option<&WireProviderStatus> {
        let id = key.strip_prefix("providers.")?.split('.').next()?;
        let provider: WireProvider = serde_json::from_value(id.into()).ok()?;
        self.providers
            .iter()
            .flatten()
            .find(|status| status.provider == provider)
    }

    /// The change for choosing `value` (as the file spells it; a theme by
    /// its [`ThemeId::id`]) for the row at `key`, with `current` client
    /// preferences in effect; `None` if it already has that value, or
    /// nothing can be sent now.
    pub fn choose(
        &mut self,
        key: &str,
        value: &str,
        current: ClientPreferences,
    ) -> Option<SettingsChange> {
        if self.is_for_every_project(key) {
            return None;
        }
        if let Some(preference) = ClientPreference::at(key) {
            return preference.with(value.into(), &current);
        }
        // The provider's own pick is the model setting unset.
        let own_pick = self
            .definition(key)
            .filter(|def| def.control == SettingControl::Model)
            .and_then(|_| self.provider_of(key))
            .is_some_and(|status| {
                status
                    .models
                    .iter()
                    .any(|model| model.default && model.value == value)
            });
        if own_pick {
            return self.unset(key);
        }
        if self.can_change() && self.value_of(key).and_then(|v| v.as_str()) == Some(value) {
            return None;
        }
        self.write(key, Some(serde_json::Value::String(value.to_owned())))
    }

    /// The change for the text typed into the field at `key`, trimmed;
    /// blank unsets the setting. `None` if it already holds that, or
    /// nothing can be sent now.
    pub fn set_text(&mut self, key: &str, text: &str) -> Option<SettingsChange> {
        let text = text.trim();
        if text.is_empty() {
            return self.unset(key);
        }
        if self.can_change() && self.value_of(key).and_then(|v| v.as_str()) == Some(text) {
            return None;
        }
        self.write(key, Some(serde_json::Value::String(text.to_owned())))
    }

    /// The change for turning the switch at `key` to `on`; `None` if it
    /// is already so, or nothing can be sent now.
    pub fn set_switch(
        &mut self,
        key: &str,
        on: bool,
        current: &ClientPreferences,
    ) -> Option<SettingsChange> {
        if self.is_for_every_project(key) {
            return None;
        }
        if let Some(preference) = ClientPreference::at(key) {
            return preference.with(on.into(), current);
        }
        if self.can_change() && self.value_of(key).and_then(serde_json::Value::as_bool) == Some(on)
        {
            return None;
        }
        self.write(key, Some(serde_json::Value::Bool(on)))
    }

    /// The change for what was typed into the field at `key`: text (blank:
    /// its default, or, with a project chosen, the user's), words, or a
    /// number brought within what it can be. `None` if it is so already,
    /// it is no number where one goes, or nothing can be sent now.
    pub fn type_value(
        &mut self,
        key: &str,
        typed: &str,
        current: &ClientPreferences,
    ) -> Option<SettingsChange> {
        if self.is_for_every_project(key) {
            return None;
        }
        let row = self.row(key, None, current)?;
        let is_text = self
            .definition(key)
            .is_some_and(|def| matches!(def.control, SettingControl::Text { .. }));
        let value: serde_json::Value = match row.control {
            RowControl::Number(field) => field.read(typed)?.into(),
            RowControl::Text(_) if row.scope == RowScope::ClientPreference => typed.trim().into(),
            RowControl::Text(_) if is_text => match typed.trim() {
                "" => return self.reset(key, ClientPreferences::default()),
                typed => typed.into(),
            },
            RowControl::Text(_) => typed.split_whitespace().collect::<Vec<_>>().into(),
            RowControl::Command(_) => return self.set_text(key, typed),
            _ => return None,
        };
        if let Some(preference) = ClientPreference::at(key) {
            return preference.with(value, current);
        }
        if self.can_change() && self.value_of(key) == Some(&value) {
            return None;
        }
        self.write(key, Some(value))
    }

    /// The names and values the setting at `key` holds.
    fn variables(&self, key: &str) -> Option<Variables> {
        let mut variables: Vec<(String, String)> = self
            .value_of(key)?
            .as_object()?
            .iter()
            .map(|(name, value)| (name.clone(), value.as_str().unwrap_or_default().to_owned()))
            .collect();
        variables.sort();
        let project = self.chosen_project();
        let (own, inherited) = variables
            .into_iter()
            .partition(|(name, _)| project.is_none_or(|project| project.owns(name)));
        Some(Variables { own, inherited })
    }

    /// The change that gives the variable `name` of the setting at `key`
    /// `value`, or takes it out (`None`); `None` if it is so already, the
    /// name is none a variable can have, or nothing can be sent now.
    pub fn set_variable(
        &mut self,
        key: &str,
        name: &str,
        value: Option<&str>,
    ) -> Option<SettingsChange> {
        let name = name.trim();
        if name.is_empty() || name.contains(['=', '\0']) {
            return None;
        }
        let own = self.variables(key)?.own.into_iter();
        let before: serde_json::Map<String, serde_json::Value> =
            own.map(|(name, value)| (name, value.into())).collect();
        let mut after = before.clone();
        match value {
            Some(value) => after.insert(name.to_owned(), value.into()),
            None => after.remove(name),
        };
        if after == before {
            return None;
        }
        self.write(key, Some(serde_json::Value::Object(after)))
    }

    /// The change that leaves the setting at `key` without a value. With a
    /// project chosen the file must say so where the user has one:
    /// resetting it would bring that back.
    fn unset(&mut self, key: &str) -> Option<SettingsChange> {
        let shown = self.shown.as_ref();
        let users = shown.and_then(|shown| value_in(&shown.values, key));
        if self.scope.project().is_none() || users.is_none_or(serde_json::Value::is_null) {
            return self.reset(key, ClientPreferences::default());
        }
        if self.can_change() && self.value_of(key).is_some_and(serde_json::Value::is_null) {
            return None;
        }
        self.write(key, Some(serde_json::Value::Null))
    }

    /// The change that puts the row at `key` back to its default, with
    /// `current` client preferences in effect, or, with a project chosen,
    /// to the user's setting; `None` if it is so already (for a setting:
    /// the file does not set it), or nothing can be sent now.
    pub fn reset(&mut self, key: &str, current: ClientPreferences) -> Option<SettingsChange> {
        if self.is_for_every_project(key) {
            return None;
        }
        if let Some(preference) = ClientPreference::at(key) {
            return preference.reset(&current);
        }
        let set = self.status_of(key).is_some_and(|status| status.set_in_file);
        if !set && self.can_change() {
            return None;
        }
        self.write(key, None)
    }

    fn write(&mut self, key: &str, value: Option<serde_json::Value>) -> Option<SettingsChange> {
        if self.pending.is_some() {
            // The last write's reply, and the settings it made, come first.
            return None;
        }
        let Some(shown) = self.shown.as_ref().filter(|_| self.can_change()) else {
            self.notice = notice(&CommandOutcome::NotSent(NOT_CONNECTED.to_owned()));
            return None;
        };
        let write = SettingWrite {
            key: key.to_owned(),
            value,
            project: self.scope.project(),
            expected_version: shown.version.clone(),
        };
        self.notice = None;
        let id = SubmissionId(self.next_submission);
        self.next_submission += 1;
        self.pending = Some(id);
        Some(SettingsChange::Write { id, write })
    }

    /// What became of the write `id`. Anything but `Accepted` is shown
    /// until the next write. An outcome for a write this window is no
    /// longer waiting for is dropped.
    pub fn write_outcome(&mut self, id: SubmissionId, outcome: CommandOutcome) {
        if self.pending != Some(id) {
            return;
        }
        self.pending = None;
        self.notice = notice(&outcome);
    }

    /// A connected model showing `level`, set in the file unless it is the
    /// default, with no problems or overrides; for the gallery and tests.
    pub fn fixture(level: LogLevel) -> Self {
        Self::fixture_with(level, |_| {}, Vec::new())
    }

    /// [`Self::fixture`], with `log.level`'s status changed by `status`, and
    /// `file_problems` about the whole file.
    pub fn fixture_with(
        level: LogLevel,
        status: impl FnOnce(&mut SettingStatus),
        file_problems: Vec<String>,
    ) -> Self {
        let mut model = Self::default();
        model.set_status(ConnectionStatus::Connected);
        let mut settings = Settings::default();
        settings.log.level = level;
        let mut level_status = SettingStatus {
            key: "log.level".to_owned(),
            set_in_file: level != LogLevel::default(),
            problems: Vec::new(),
            overridden_by: None,
        };
        status(&mut level_status);
        model.show(settings, "v1".into(), vec![level_status], file_problems);
        model
    }

    /// [`Self::fixture`] at the default level, with `update` as the daemon
    /// says it stands with a newer version; for the gallery and tests.
    pub fn fixture_with_update(update: WireUpdate, now: Now) -> Self {
        let mut model = Self::fixture(LogLevel::default());
        model.show_update(update);
        model.set_now(now);
        model
    }

    /// [`Self::fixture`] at the default level, with the Git settings as
    /// `git` has them (each set in the file unless at its default); for
    /// the gallery and tests.
    pub fn fixture_with_git(git: GitSettings) -> Self {
        let mut model = Self::default();
        model.set_status(ConnectionStatus::Connected);
        let defaults = GitSettings::default();
        let set = [
            ("git.setupScript", git.setup_script != defaults.setup_script),
            (
                "git.confirmDefaultBranchCommit",
                git.confirm_default_branch_commit != defaults.confirm_default_branch_commit,
            ),
            (
                "git.fallbackBranchName",
                git.fallback_branch_name != defaults.fallback_branch_name,
            ),
            ("git.autoFetch", git.auto_fetch != defaults.auto_fetch),
            (
                "git.autoFetchInterval",
                git.auto_fetch_interval != defaults.auto_fetch_interval,
            ),
        ];
        let settings = Settings {
            git,
            ..Settings::default()
        };
        let status = set
            .map(|(key, set_in_file)| SettingStatus {
                key: key.to_owned(),
                set_in_file,
                problems: Vec::new(),
                overridden_by: None,
            })
            .into();
        model.show(settings, "v1".into(), status, Vec::new());
        model
    }

    /// [`Self::fixture`] on the machine "STUDIO", with two projects. The
    /// user has a setup script, no guard on the default branch and a
    /// variable; "acme-web" overrides the script and the model and adds a
    /// variable, "billing-api" the model alone; for the gallery and tests.
    pub fn fixture_with_projects() -> Self {
        let mut users = Settings::default();
        users.git.setup_script = Some("npm ci".to_owned());
        users.git.confirm_default_branch_commit = false;
        let editor = ("EDITOR".to_owned(), "zed --wait".to_owned());
        users.terminal.env.extend([editor]);
        let mut web = users.clone();
        web.git.setup_script = Some("pnpm install".to_owned());
        web.providers.claude.model = Some("opus".to_owned());
        let node = ("NODE_ENV".to_owned(), "development".to_owned());
        web.terminal.env.extend([node]);
        let mut api = users.clone();
        api.providers.claude.model = Some("sonnet".to_owned());
        let status = |set: &[&str]| -> Vec<SettingStatus> {
            let all = definitions().into_iter();
            all.map(|def| SettingStatus {
                set_in_file: set.contains(&def.key.as_str()),
                key: def.key,
                problems: Vec::new(),
                overridden_by: None,
            })
            .collect()
        };
        let project = |id, settings, set: &[&str], own: &[&str]| ProjectSettings {
            project_id: ProjectId::new(id),
            settings,
            status: status(set),
            own_variables: own.iter().map(|name| (*name).to_owned()).collect(),
            problems: Vec::new(),
        };
        let projects = vec![
            project(
                1,
                web,
                &["git.setupScript", "providers.claude.model", "terminal.env"],
                &["NODE_ENV"],
            ),
            project(2, api, &["providers.claude.model"], &[]),
        ];
        let users_status = status(&[
            "git.setupScript",
            "git.confirmDefaultBranchCommit",
            "terminal.env",
        ]);
        let mut model = Self::default();
        model.set_status(ConnectionStatus::Connected);
        model.set_machine("STUDIO".to_owned());
        model.set_projects(
            &[(1, "acme-web"), (2, "billing-api")].map(|(id, name)| ProjectRow {
                id: ProjectId::new(id),
                name: name.to_owned(),
                root: format!("C:\\code\\{name}"),
                archived: false,
                new_threads_in_worktree: false,
            }),
        );
        model.show(users, "v1".into(), users_status, Vec::new());
        model.show_projects(projects);
        model
    }

    /// [`Self::fixture`] at the default level, with `terminal` as the
    /// settings about terminals; for the gallery and tests.
    pub fn fixture_with_terminal(terminal: TerminalSettings) -> Self {
        let mut model = Self::default();
        model.set_status(ConnectionStatus::Connected);
        let settings = Settings {
            terminal,
            ..Settings::default()
        };
        model.show(settings, "v1".into(), Vec::new(), Vec::new());
        model
    }

    /// [`Self::fixture`] at the default level, with Claude's path set to
    /// `path` (in the file, when given) and its setup as `status` has it;
    /// for the gallery and tests.
    pub fn fixture_with_provider(path: Option<&str>, status: Option<WireProviderStatus>) -> Self {
        Self::fixture_with_claude(
            ClaudeSettings {
                path: path.map(str::to_owned),
                ..ClaudeSettings::default()
            },
            status,
        )
    }

    /// [`Self::fixture`] at the default level, with Claude's settings as
    /// `claude` has them (each set in the file unless at its default) and
    /// its setup as `status` has it; for the gallery and tests.
    pub fn fixture_with_claude(claude: ClaudeSettings, status: Option<WireProviderStatus>) -> Self {
        let mut model = Self::default();
        model.set_status(ConnectionStatus::Connected);
        let mut settings = Settings::default();
        let defaults = ClaudeSettings::default();
        let set = [
            ("providers.claude.path", claude.path != defaults.path),
            ("providers.claude.model", claude.model != defaults.model),
            (
                "providers.claude.permissionMode",
                claude.permission_mode != defaults.permission_mode,
            ),
            (
                "providers.claude.autoCompact",
                claude.auto_compact != defaults.auto_compact,
            ),
            (
                "providers.claude.autoResume",
                claude.auto_resume != defaults.auto_resume,
            ),
        ];
        settings.providers.claude = claude;
        let status_of = |key: &str, set_in_file: bool| SettingStatus {
            key: key.to_owned(),
            set_in_file,
            problems: Vec::new(),
            overridden_by: None,
        };
        model.show(
            settings,
            "v1".into(),
            std::iter::once(status_of("log.level", false))
                .chain(set.map(|(key, set)| status_of(key, set)))
                .collect(),
            Vec::new(),
        );
        if let Some(status) = status {
            model.show_providers(vec![status]);
        }
        model
    }
}

/// What the page says about a write's `outcome`: nothing if it went
/// through, else what became of it and why.
fn notice(outcome: &CommandOutcome) -> Option<String> {
    outcome
        .problem(SUBJECT)
        .map(|problem| format!("{}: {}", problem.headline, problem.reason))
}

/// A choice's label: its value, capitalized (`debug` → `Debug`).
fn label(value: &str) -> String {
    let mut chars = value.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// What a row says about what outranks the file for its setting.
fn overridden(by: &SettingOverride) -> String {
    format!(
        "{}={} is set, so this applies once oneiricd runs without it.",
        by.source, by.value
    )
}

#[cfg(test)]
mod tests {
    use oneiric_protocol::settings::TerminalShell;

    use super::*;

    fn options(row: &Row) -> Vec<ChoiceOption> {
        match row.control.clone() {
            RowControl::Menu(options) => options,
            _ => {
                panic!("{} is no choice", row.key)
            }
        }
    }

    fn themes(row: &Row) -> Vec<ThemeOption> {
        match row.control.clone() {
            RowControl::Theme(options) => options,
            _ => {
                panic!("{} is no theme", row.key)
            }
        }
    }

    /// The Source Control section in the sidebar, with it selected and
    /// `query` in the search box.
    fn source_control(model: &SettingsModel, query: &str) -> SectionItem {
        model
            .sections((SectionId::SourceControl, None), &HashSet::new(), query)
            .into_iter()
            .find(|section| section.id == SectionId::SourceControl)
            .unwrap()
    }

    /// The page with the default client preferences in effect.
    fn page(model: &SettingsModel, selected: SectionId, query: &str) -> Page {
        model.page(selected, query, ClientPreferences::default())
    }

    /// Client preferences with `theme` in effect.
    fn with_theme(theme: ThemeId) -> ClientPreferences {
        ClientPreferences {
            theme,
            ..ClientPreferences::default()
        }
    }

    fn appearance(model: &SettingsModel, theme: ThemeId) -> Row {
        model
            .page(SectionId::Appearance, "", with_theme(theme))
            .rows[0]
            .clone()
    }

    /// The write a change is, or a panic.
    fn write_of(change: SettingsChange) -> (SubmissionId, SettingWrite) {
        match change {
            SettingsChange::Write { id, write } => (id, write),
            SettingsChange::Terminal(_) => panic!("a preference about terminals"),
            SettingsChange::TitleBar(_) => panic!("a preference about the title bar"),
            SettingsChange::GitPanel(_) => panic!("a preference about the git panel"),
            SettingsChange::Notifications(_) => panic!("a preference about notifications"),
            SettingsChange::Keymap(_) => panic!("shortcuts"),
            SettingsChange::Theme(theme) => panic!("a theme change: {theme:?}"),
            SettingsChange::CheckProviders => panic!("a check of the providers"),
            SettingsChange::CheckForUpdates | SettingsChange::InstallUpdate => {
                panic!("an update of Oneiric itself")
            }
        }
    }

    fn selected(row: &Row) -> Vec<String> {
        options(row)
            .into_iter()
            .filter(|option| option.selected)
            .map(|option| option.value)
            .collect()
    }

    /// The log level's row, which no page lists: a setting with choices, for
    /// how any row reads and writes.
    fn log_row(model: &SettingsModel) -> Row {
        model
            .row("log.level", None, &ClientPreferences::default())
            .unwrap()
    }

    fn choose_level(
        model: &mut SettingsModel,
        level: LogLevel,
    ) -> Option<(SubmissionId, SettingWrite)> {
        model
            .choose("log.level", level.as_str(), ClientPreferences::default())
            .map(write_of)
    }

    fn reset_level(model: &mut SettingsModel) -> Option<(SubmissionId, SettingWrite)> {
        model
            .reset("log.level", ClientPreferences::default())
            .map(write_of)
    }

    #[test]
    fn every_setting_is_in_exactly_one_section() {
        let listed: Vec<&str> = SECTIONS
            .iter()
            .flat_map(|section| section.keys.iter().copied())
            .collect();
        let mut defined: Vec<String> = definitions()
            .into_iter()
            .map(|def| def.key)
            .filter(|key| !FILE_ONLY.contains(&key.as_str()))
            .chain(ClientPreference::all().map(|preference| preference.key().to_owned()))
            .collect();
        defined.sort();
        let mut sorted = listed.clone();
        sorted.sort();
        assert_eq!(
            sorted, defined,
            "a section lists a setting twice, or misses one"
        );
    }

    #[test]
    fn a_row_is_what_the_schema_says() {
        let model = SettingsModel::fixture(LogLevel::Debug);
        let row = log_row(&model);
        assert_eq!(row.title, "Log level");
        assert!(row.description.contains("RUST_LOG"));
        assert_eq!(row.scope, RowScope::Machine);
        assert_eq!(selected(&row), ["debug"]);
        let labels: Vec<_> = options(&row)
            .into_iter()
            .map(|option| option.label)
            .collect();
        assert_eq!(labels, ["Error", "Warn", "Info", "Debug", "Trace"]);
        assert!(row.modified);
        assert!(row.enabled);
    }

    fn git_rows(model: &SettingsModel) -> Vec<Row> {
        page(model, SectionId::SourceControl, "").rows
    }

    /// Every page's texts are short: one or two sentences.
    #[test]
    fn what_a_page_says_is_short() {
        let model = SettingsModel::fixture(LogLevel::Info);
        let choices = model.definitions.iter().flat_map(|def| &def.choices);
        let choices = choices.filter_map(|choice| choice.description.clone());
        let rows = SECTIONS.iter().flat_map(|section| section.keys);
        let rows = rows.filter_map(|key| {
            let preference = ClientPreference::at(key);
            let preference = preference.map(|p| p.row(None, &ClientPreferences::default()));
            preference
                .map(|row| row.description)
                .or_else(|| Some(model.definition(key)?.description.clone()))
        });
        let intros = SECTIONS.iter().map(|section| section.intro.to_owned());
        for text in intros.chain(rows).chain(choices) {
            let sentences = text.matches(". ").count() + 1;
            assert!(
                sentences <= 2 && text.chars().count() <= 140,
                "too long ({sentences} sentences, {} characters): {text}",
                text.chars().count()
            );
        }
    }

    /// The Keymap page lists every command under its group's heading.
    #[test]
    fn the_keymap_page_lists_every_command_by_group() {
        let model = SettingsModel::fixture(LogLevel::Info);
        let page = page(&model, SectionId::Keymap, "");
        assert_eq!(page.rows.len(), COMMANDS.len());
        let mut heading = "";
        for (row, command) in page.rows.iter().zip(COMMANDS) {
            heading = row.group.unwrap_or(heading);
            assert_eq!(
                (row.key.as_str(), heading),
                (command.id, command.group.label())
            );
            assert!(!row.modified && row.enabled, "{}", command.id);
            assert_eq!(row.note, None);
        }
        assert_eq!(page.changed_shortcuts, 0);
        assert_eq!(page.keymap_problems, Vec::<String>::new());
    }

    /// Shortcuts are every project's, so with one chosen they only show.
    #[test]
    fn a_projects_scope_shows_shortcuts_and_changes_none() {
        use oneiric_protocol::ProjectId;
        let id = ProjectId::new(1);
        let project = ProjectRow {
            id,
            name: "acme".into(),
            root: "C:/acme".into(),
            archived: false,
            new_threads_in_worktree: false,
        };
        let mut model = SettingsModel::fixture(LogLevel::Info);
        model.set_projects(&[project]);
        model.set_scope(SettingsScope::Project(id));
        let page = page(&model, SectionId::Keymap, "");
        assert!(page.rows.iter().all(|row| !row.enabled));
        assert_eq!(page.changed_shortcuts, 0);
    }

    /// A changed shortcut shows its keys now, and resets.
    #[test]
    fn a_changed_shortcut_is_marked_and_resets() {
        let palette = keymap::commands::COMMAND_PALETTE;
        let default = Keymap::default();
        let gone = default.of(palette).next().unwrap().clone();
        let current = ClientPreferences {
            keymap: default.without(&gone),
            ..ClientPreferences::default()
        };
        let mut model = SettingsModel::fixture(LogLevel::Info);
        let page = model.page(SectionId::Keymap, "", current.clone());
        let row = page.rows.iter().find(|row| row.key == palette).unwrap();
        assert!(row.modified);
        assert_eq!(row.control, RowControl::Keys(Vec::new()));
        assert_eq!(page.changed_shortcuts, 1);
        assert_eq!(
            model.reset(palette, current),
            Some(SettingsChange::Keymap(default))
        );
    }

    /// The search finds a command by its name and by its keys, beside the
    /// settings it finds.
    #[test]
    fn the_search_finds_shortcuts() {
        let model = SettingsModel::fixture(LogLevel::Info);
        let palette = keymap::commands::COMMAND_PALETTE;
        let found = |query: &str| -> Vec<String> {
            let rows = page(&model, SectionId::General, query).rows;
            rows.into_iter().map(|row| row.key).collect()
        };
        assert_eq!(found("command palette"), [palette]);
        let keys = Keymap::default().of(palette).next().unwrap().keys.clone();
        assert!(found(&keys.label()).contains(&palette.to_owned()));
        assert!(found(&keys.to_string().replace('-', "+")).contains(&palette.to_owned()));
        // With other settings.
        let terminal = found("terminal");
        assert!(terminal.contains(&"terminal.shell".to_owned()));
        assert!(terminal.contains(&"terminal_panel::ToggleTerminal".to_owned()));
        let page = page(&model, SectionId::General, "command palette");
        assert_eq!(page.rows[0].section, Some("Keymap"));
    }

    /// What of the keymap file cannot be used shows on its page, which the
    /// sidebar marks; why a shortcut was not kept shows there too.
    #[test]
    fn the_keymap_page_says_what_is_wrong_with_its_file() {
        let mut model = SettingsModel::fixture(LogLevel::Info);
        let marked = |model: &SettingsModel| {
            let sections = model.sections((SectionId::General, None), &HashSet::new(), "");
            let marked = sections.into_iter().filter(|section| section.has_problem);
            marked.map(|section| section.id).collect::<Vec<_>>()
        };
        assert_eq!(marked(&model), []);
        model.show_keymap_problems(vec!["“ctrl-” is no key".to_owned()]);
        assert_eq!(marked(&model), [SectionId::Keymap]);
        let shown = page(&model, SectionId::Keymap, "").keymap_problems;
        assert_eq!(shown, ["“ctrl-” is no key"]);
        assert!(
            page(&model, SectionId::Appearance, "")
                .keymap_problems
                .is_empty()
        );
        model.keymap_saved(Err("the disk is full".to_owned()));
        assert_eq!(
            page(&model, SectionId::Keymap, "").notice.as_deref(),
            Some("Shortcut not saved: the disk is full")
        );
    }

    /// The Source Control section's settings: the setup script, typed as
    /// a command, and the default-branch guard's switch, on by default.
    #[test]
    fn the_git_section_has_the_setup_script_and_the_guard() {
        let model = SettingsModel::fixture_with_git(GitSettings::default());
        let page = page(&model, SectionId::SourceControl, "");
        assert_eq!(page.title, "Source Control");
        let rows = page.rows;
        assert_eq!(
            rows.iter().map(|row| row.key.as_str()).collect::<Vec<_>>(),
            ["git.setupScript", "git.confirmDefaultBranchCommit"]
        );
        assert_eq!(rows[0].title, "Setup script");
        assert!(rows[0].description.contains(".worktreeinclude"));
        assert_eq!(rows[0].control, RowControl::Command(PathValue::Unset));
        assert!(!rows[0].modified);
        assert_eq!(rows[1].control, RowControl::Switch(Some(true)));

        let model = SettingsModel::fixture_with_git(GitSettings {
            setup_script: Some("pnpm i".into()),
            confirm_default_branch_commit: false,
            ..GitSettings::default()
        });
        let rows = git_rows(&model);
        assert_eq!(
            rows[0].control,
            RowControl::Command(PathValue::Set("pnpm i".into()))
        );
        assert!(rows[0].modified);
        assert_eq!(rows[1].control, RowControl::Switch(Some(false)));
        assert!(
            SettingsModel::default()
                .page(SectionId::SourceControl, "", ClientPreferences::default())
                .rows
                .iter()
                .any(|row| row.control == RowControl::Command(PathValue::Unknown))
        );
    }

    /// Text typed into the setup script is written as typed, trimmed; a
    /// blank one resets it, so nothing runs.
    #[test]
    fn a_typed_setup_script_is_written_and_a_blank_one_reset() {
        let mut model = SettingsModel::fixture_with_git(GitSettings::default());
        let (_, write) = write_of(model.set_text("git.setupScript", "  pnpm i \n").unwrap());
        assert_eq!(
            write,
            SettingWrite {
                key: "git.setupScript".into(),
                value: Some(serde_json::Value::String("pnpm i".into())),
                project: None,
                expected_version: "v1".into(),
            }
        );
        let mut model = SettingsModel::fixture_with_git(GitSettings {
            setup_script: Some("pnpm i".into()),
            ..GitSettings::default()
        });
        assert_eq!(
            model.set_text("git.setupScript", "pnpm i"),
            None,
            "unchanged"
        );
        let (_, write) = write_of(model.set_text("git.setupScript", "  ").unwrap());
        assert_eq!(write.value, None);
        // Blank and not set: nothing to do.
        let mut model = SettingsModel::fixture_with_git(GitSettings::default());
        assert_eq!(model.set_text("git.setupScript", ""), None);
    }

    /// Where a row applies is said once: by its page's intro, or by the row.
    #[test]
    fn a_page_that_is_this_devices_says_so_once() {
        let model = SettingsModel::fixture(LogLevel::Info);
        let chips = |section, query| -> Vec<Option<&'static str>> {
            let rows = page(&model, section, query).rows;
            rows.iter().map(|row| row.chip).collect()
        };
        for id in SAY_THIS_DEVICE {
            let section = SECTIONS.iter().find(|section| section.id == *id).unwrap();
            assert!(section.intro.contains("on this device"), "{id:?}");
            assert!(chips(*id, "").iter().all(Option::is_none), "{id:?}");
        }
        assert_eq!(chips(SectionId::General, "theme"), [Some("This device")]);
        let terminal = chips(SectionId::Terminal, "");
        assert!(terminal.contains(&Some("This machine")));
        assert!(terminal.contains(&Some("This device")));
    }

    /// A provider's settings are in its card, and so is what is git's own;
    /// a search has no cards.
    #[test]
    fn what_goes_with_a_card_is_in_it() {
        let model = SettingsModel::fixture_with_git(GitSettings::default());
        let cards = |section, query| -> Vec<Option<&'static str>> {
            let rows = page(&model, section, query).rows;
            rows.iter().map(|row| row.card).collect()
        };
        let providers = cards(SectionId::Providers, "");
        assert!(!providers.is_empty());
        assert!(providers.iter().all(|card| *card == Some("claude")));
        assert_eq!(cards(SectionId::SourceControl, ""), [None, Some("git")]);
        // The guard, and the fallback for that branch.
        let found = cards(SectionId::Providers, "default branch");
        assert_eq!(found, [None, None]);
    }

    #[test]
    fn a_setting_the_file_does_not_set_is_not_modified() {
        let model = SettingsModel::fixture(LogLevel::Info);
        assert!(!log_row(&model).modified);
    }

    #[test]
    fn nothing_is_selected_or_sent_before_the_settings_arrive() {
        let mut model = SettingsModel::default();
        model.set_status(ConnectionStatus::Connected);
        let row = log_row(&model);
        assert_eq!(selected(&row), Vec::<String>::new());
        assert!(!row.enabled);
        assert_eq!(choose_level(&mut model, LogLevel::Debug), None);
        assert_eq!(
            model.notice(),
            Some("Setting not sent: not connected to oneiricd")
        );
        assert_eq!(model.status().1, Tone::Warning);
    }

    #[test]
    fn choosing_a_level_writes_it_against_the_shown_version() {
        let mut model = SettingsModel::fixture(LogLevel::Info);
        let (_, write) = choose_level(&mut model, LogLevel::Trace).unwrap();
        assert_eq!(
            write,
            SettingWrite {
                key: "log.level".into(),
                value: Some("trace".into()),
                project: None,
                expected_version: "v1".into(),
            }
        );
        // Not optimistic: the selection waits for the daemon.
        assert_eq!(selected(&log_row(&model)), ["info"]);
    }

    #[test]
    fn choosing_the_current_level_sends_nothing() {
        let mut model = SettingsModel::fixture(LogLevel::Warn);
        assert_eq!(choose_level(&mut model, LogLevel::Warn), None);
        assert_eq!(model.notice(), None);
    }

    #[test]
    fn a_reset_removes_what_the_file_sets() {
        let mut model = SettingsModel::fixture(LogLevel::Debug);
        let (_, write) = reset_level(&mut model).unwrap();
        assert_eq!(write.value, None);
        assert_eq!(write.expected_version, "v1");
        let mut model = SettingsModel::fixture(LogLevel::Info);
        assert_eq!(reset_level(&mut model), None);
    }

    #[test]
    fn one_write_is_in_flight_at_a_time() {
        let mut model = SettingsModel::fixture(LogLevel::Info);
        let (first, _) = choose_level(&mut model, LogLevel::Debug).unwrap();
        // A second click before the reply sends nothing, and says nothing.
        assert_eq!(choose_level(&mut model, LogLevel::Trace), None);
        assert_eq!(reset_level(&mut model), None);
        assert_eq!(model.notice(), None);
        assert!(!log_row(&model).enabled);
        // The daemon sends the settings the write made, then its reply.
        let mut settings = Settings::default();
        settings.log.level = LogLevel::Debug;
        model.show(settings, "v2".into(), Vec::new(), Vec::new());
        model.write_outcome(first, CommandOutcome::Accepted);
        assert!(log_row(&model).enabled);
        let (second, write) = choose_level(&mut model, LogLevel::Trace).unwrap();
        assert_ne!(first, second);
        assert_eq!(write.expected_version, "v2");
    }

    #[test]
    fn losing_the_connection_ends_a_write_in_flight() {
        let mut model = SettingsModel::fixture(LogLevel::Info);
        choose_level(&mut model, LogLevel::Debug).unwrap();
        model.set_status(ConnectionStatus::Disconnected("lost".into()));
        model.set_status(ConnectionStatus::Connected);
        model.show(Settings::default(), "v2".into(), Vec::new(), Vec::new());
        assert!(log_row(&model).enabled);
    }

    #[test]
    fn an_outcome_for_another_write_is_dropped() {
        let mut model = SettingsModel::fixture(LogLevel::Info);
        let (first, _) = choose_level(&mut model, LogLevel::Debug).unwrap();
        model.write_outcome(first, CommandOutcome::Accepted);
        let (second, _) = choose_level(&mut model, LogLevel::Trace).unwrap();
        // A late reply under the first id changes nothing.
        model.write_outcome(first, CommandOutcome::Rejected("late".into()));
        assert_eq!(model.notice(), None);
        assert!(!log_row(&model).enabled);
        model.write_outcome(second, CommandOutcome::Accepted);
        assert!(log_row(&model).enabled);
    }

    #[test]
    fn a_write_that_did_not_go_through_says_why_until_the_next() {
        let mut model = SettingsModel::fixture(LogLevel::Info);
        let (id, _) = choose_level(&mut model, LogLevel::Debug).unwrap();
        model.write_outcome(id, CommandOutcome::Rejected("the file changed".into()));
        assert_eq!(model.notice(), Some("Setting rejected: the file changed"));
        let (id, _) = choose_level(&mut model, LogLevel::Debug).unwrap();
        assert_eq!(model.notice(), None);
        model.write_outcome(id, CommandOutcome::Accepted);
        assert_eq!(model.notice(), None);
    }

    #[test]
    fn losing_the_connection_forgets_the_settings() {
        let mut model = SettingsModel::fixture(LogLevel::Debug);
        model.set_status(ConnectionStatus::Disconnected("refused".into()));
        assert_eq!(selected(&log_row(&model)), Vec::<String>::new());
        assert_eq!(
            model.status(),
            ("Disconnected: refused".to_owned(), Tone::Error)
        );
        assert_eq!(choose_level(&mut model, LogLevel::Info), None);
    }

    #[test]
    fn a_problem_shows_on_its_section_and_page() {
        let mut model = SettingsModel::fixture(LogLevel::Info);
        let status = SettingStatus {
            key: "git.setupScript".into(),
            set_in_file: false,
            problems: vec!["`git.setupScript`: 3".into()],
            overridden_by: None,
        };
        let show = |model: &mut SettingsModel, status, problems| {
            model.show(Settings::default(), "v1".into(), status, problems);
        };
        show(&mut model, vec![status], Vec::new());
        assert!(source_control(&model, "").has_problem);
        assert_eq!(
            page(&model, SectionId::SourceControl, "").problems,
            ["`git.setupScript`: 3"]
        );
        assert!(
            page(&model, SectionId::Terminal, "").problems.is_empty(),
            "another page's"
        );
        // One about the whole file shows on every page of settings, without
        // a dot.
        show(&mut model, Vec::new(), vec!["broken".into()]);
        assert!(!source_control(&model, "").has_problem);
        assert_eq!(
            page(&model, SectionId::SourceControl, "").problems,
            ["broken"]
        );
    }

    /// A setting only the file sets is on no page and in no search; what is
    /// wrong with it still shows, with the whole file's problems.
    #[test]
    fn a_setting_only_the_file_sets_shows_its_problem_alone() {
        let model = SettingsModel::fixture_with(
            LogLevel::Info,
            |status| status.problems.push("`log.level`: loud".into()),
            Vec::new(),
        );
        let found = page(&model, SectionId::Terminal, "log.level");
        assert_eq!(found.rows, []);
        assert_eq!(
            page(&model, SectionId::Terminal, "").problems,
            ["`log.level`: loud"]
        );
        let sections = model.sections((SectionId::General, None), &HashSet::new(), "");
        assert!(sections.iter().all(|section| !section.has_problem));
    }

    #[test]
    fn an_overridden_setting_says_what_outranks_it() {
        let model = SettingsModel::fixture_with(
            LogLevel::Warn,
            |status| {
                status.overridden_by = Some(SettingOverride {
                    source: "RUST_LOG".into(),
                    value: "debug".into(),
                });
            },
            Vec::new(),
        );
        let row = log_row(&model);
        assert_eq!(
            row.overridden.as_deref(),
            Some("RUST_LOG=debug is set, so this applies once oneiricd runs without it.")
        );
        // The file's value can still be chosen, for when it applies again.
        assert!(row.enabled);
        assert_eq!(
            log_row(&SettingsModel::fixture(LogLevel::Warn)).overridden,
            None
        );
    }

    #[test]
    fn a_search_matches_title_description_and_key_across_sections() {
        let model = SettingsModel::fixture(LogLevel::Info);
        for query in ["setup scr", "worktreeinclude", "git.set", "  SETUP SCRIPT "] {
            let page = page(&model, SectionId::Terminal, query);
            assert_eq!(page.title, "Search", "{query}");
            assert_eq!(page.rows.len(), 1, "{query}");
            assert_eq!(page.rows[0].section, Some("Source Control"), "{query}");
        }
        let page = page(&model, SectionId::Terminal, " Nothing LIKE it ");
        assert_eq!(page.rows, []);
        // Said back as typed.
        assert_eq!(page.intro, "Nothing matches “Nothing LIKE it”.");
        // While searching no section is selected.
        assert!(!source_control(&model, "script").selected);
        assert!(source_control(&model, " ").selected);
    }

    #[test]
    fn the_theme_row_offers_every_theme_with_the_one_in_effect_selected() {
        let model = SettingsModel::fixture(LogLevel::Info);
        let row = appearance(&model, ThemeId::default());
        assert_eq!(row.key, THEME_KEY);
        assert_eq!(row.scope, RowScope::ClientPreference);
        let options = themes(&row);
        assert_eq!(
            options
                .iter()
                .map(|option| option.theme)
                .collect::<Vec<_>>(),
            ThemeId::ALL
        );
        assert_eq!(options[0].label, "Catppuccin Frappé");
        let selected = |row: &Row| -> Vec<ThemeId> {
            themes(row)
                .into_iter()
                .filter(|option| option.selected)
                .map(|option| option.theme)
                .collect()
        };
        assert_eq!(selected(&row), [ThemeId::CatppuccinFrappe]);
        assert!(!row.modified, "the default is not modified");
        let row = appearance(&model, ThemeId::TokyoNight);
        assert_eq!(selected(&row), [ThemeId::TokyoNight]);
        assert!(row.modified);
    }

    #[test]
    fn choosing_a_theme_asks_for_it_unless_it_is_in_effect() {
        let mut model = SettingsModel::fixture(LogLevel::Info);
        let tokyo = ThemeId::TokyoNight;
        assert_eq!(
            model.choose(THEME_KEY, tokyo.id(), ClientPreferences::default()),
            Some(SettingsChange::Theme(tokyo))
        );
        assert_eq!(model.choose(THEME_KEY, tokyo.id(), with_theme(tokyo)), None);
        assert_eq!(
            model.choose(THEME_KEY, "solarized", with_theme(tokyo)),
            None
        );
        // No daemon write is pending: the theme is not the daemon's.
        assert!(log_row(&model).enabled);
    }

    #[test]
    fn a_theme_reset_goes_back_to_the_default() {
        let mut model = SettingsModel::fixture(LogLevel::Info);
        assert_eq!(
            model.reset(THEME_KEY, with_theme(ThemeId::Everforest)),
            Some(SettingsChange::Theme(ThemeId::default()))
        );
        assert_eq!(model.reset(THEME_KEY, ClientPreferences::default()), None);
    }

    /// The theme is this app's: it can be changed with no daemon at all.
    #[test]
    fn the_theme_can_be_changed_while_disconnected() {
        let mut model = SettingsModel::default();
        model.set_status(ConnectionStatus::Disconnected("refused".into()));
        assert!(appearance(&model, ThemeId::default()).enabled);
        assert!(!log_row(&model).enabled);
        assert_eq!(
            model.choose(
                THEME_KEY,
                ThemeId::Graphite.id(),
                ClientPreferences::default()
            ),
            Some(SettingsChange::Theme(ThemeId::Graphite))
        );
        assert_eq!(model.notice(), None);
    }

    #[test]
    fn a_search_finds_the_theme() {
        let model = SettingsModel::fixture(LogLevel::Info);
        let page = page(&model, SectionId::Terminal, "colours");
        assert_eq!(page.rows.len(), 1);
        assert_eq!(page.rows[0].key, THEME_KEY);
        assert_eq!(page.rows[0].section, Some("Appearance"));
    }

    /// A theme that could not be kept says so on its own page until one is
    /// kept, apart from the daemon's writes.
    #[test]
    fn a_theme_not_saved_says_so_until_one_is() {
        let mut model = SettingsModel::fixture(LogLevel::Info);
        model.theme_saved(Err("access denied".into()));
        let notice = |model: &SettingsModel, section| page(model, section, "").notice;
        assert_eq!(
            notice(&model, SectionId::Appearance).as_deref(),
            Some("Theme not saved: access denied")
        );
        assert_eq!(notice(&model, SectionId::SourceControl), None);
        // A daemon write neither clears nor replaces it.
        let (id, _) = choose_level(&mut model, LogLevel::Debug).unwrap();
        model.write_outcome(id, CommandOutcome::Rejected("the file changed".into()));
        assert_eq!(
            notice(&model, SectionId::SourceControl).as_deref(),
            Some("Setting rejected: the file changed")
        );
        assert_eq!(model.theme_notice(), Some("Theme not saved: access denied"));
        // The next theme kept clears it.
        model.theme_saved(Ok(()));
        assert_eq!(notice(&model, SectionId::Appearance), None);
    }

    /// Problems with `settings.json` show where its settings do, not on a
    /// page of client preferences, which it does not hold.
    #[test]
    fn file_problems_stay_off_the_appearance_page() {
        let model = SettingsModel::fixture_with(LogLevel::Info, |_| {}, vec!["broken".into()]);
        assert_eq!(
            page(&model, SectionId::SourceControl, "").problems,
            ["broken"]
        );
        assert_eq!(
            page(&model, SectionId::Appearance, "").problems,
            Vec::<String>::new()
        );
    }

    /// Every section id has exactly one section, so the window can show
    /// any of them; it opens on the first.
    #[test]
    fn every_section_id_has_one_section() {
        for id in [
            SectionId::General,
            SectionId::Appearance,
            SectionId::Keymap,
            SectionId::WindowLayout,
            SectionId::Providers,
            SectionId::SourceControl,
            SectionId::Terminal,
        ] {
            let count = SECTIONS.iter().filter(|section| section.id == id).count();
            assert_eq!(count, 1, "{id:?}");
        }
        assert_eq!(SECTIONS[0].id, SectionId::default());
        let model = SettingsModel::fixture(LogLevel::Info);
        assert_eq!(page(&model, SectionId::Appearance, "").title, "Appearance");
    }

    fn claude(checking: bool, plan: &str) -> WireProviderStatus {
        use oneiric_protocol::providers::{WireFoundBy, WireProgram, WireSignIn, WireVersion};
        WireProviderStatus {
            provider: oneiric_protocol::usage::WireProvider::Claude,
            checking,
            checked_at_ms: Some(1),
            program: WireProgram::Found {
                path: "C:/bin/claude.exe".into(),
                found_by: WireFoundBy::Path,
                version: WireVersion::Tested {
                    version: "2.1.352".into(),
                },
            },
            sign_in: WireSignIn::Plan { plan: plan.into() },
            models: ["default", "opus", "sonnet"]
                .map(|value| oneiric_protocol::providers::WireModel {
                    efforts: Vec::new(),
                    value: value.into(),
                    label: label(value),
                    description: None,
                    default: value == "default",
                })
                .into(),
        }
    }

    const CLAUDE_PATH: &str = "providers.claude.path";

    /// The headlines of the cards a page lists.
    fn headlines(page: &Page) -> Vec<String> {
        match &page.providers {
            Some(CardList::Cards(cards)) => cards.iter().map(|c| c.headline.clone()).collect(),
            other => panic!("expected cards, got {other:?}"),
        }
    }

    fn path_row(model: &SettingsModel) -> Row {
        page(model, SectionId::Providers, "")
            .rows
            .into_iter()
            .find(|row| row.key == CLAUDE_PATH)
            .unwrap()
    }

    #[test]
    fn the_providers_page_has_each_ones_setup() {
        let model = SettingsModel::fixture_with_provider(None, Some(claude(false, "Claude Pro")));
        let page = page(&model, SectionId::Providers, "");
        assert_eq!(page.title, "Providers");
        assert_eq!(headlines(&page), ["Ready · Claude Pro"]);
        assert_eq!(page.rows.len(), 5);
    }

    #[test]
    fn claudes_path_is_a_path_unset_until_the_file_sets_it() {
        let unset = SettingsModel::fixture_with_provider(None, None);
        let row = path_row(&unset);
        assert_eq!(row.control, RowControl::Path(PathValue::Unset));
        assert_eq!(row.title, "Claude path");
        assert_eq!(row.scope, RowScope::Machine);
        assert!(!row.modified);

        let set = SettingsModel::fixture_with_provider(Some("D:/tools/claude.exe"), None);
        let row = path_row(&set);
        assert_eq!(
            row.control,
            RowControl::Path(PathValue::Set("D:/tools/claude.exe".into()))
        );
        assert!(row.modified);
    }

    #[test]
    fn choosing_a_path_writes_it_and_reset_looks_for_claude_again() {
        let mut model = SettingsModel::fixture_with_provider(Some("D:/old/claude.exe"), None);
        let current = ClientPreferences::default();
        let Some(SettingsChange::Write { id, write }) =
            model.choose(CLAUDE_PATH, "C:/new/claude.exe", current.clone())
        else {
            panic!("expected a write");
        };
        assert_eq!(write.key, CLAUDE_PATH);
        assert_eq!(write.value, Some("C:/new/claude.exe".into()));
        assert_eq!(write.expected_version, "v1");
        model.write_outcome(id, CommandOutcome::Accepted);
        let Some(SettingsChange::Write { write, .. }) = model.reset(CLAUDE_PATH, current.clone())
        else {
            panic!("expected a reset");
        };
        assert_eq!(write.value, None);
        // The path already set sends nothing.
        let mut same = SettingsModel::fixture_with_provider(Some("D:/old/claude.exe"), None);
        assert_eq!(same.choose(CLAUDE_PATH, "D:/old/claude.exe", current), None);
    }

    #[test]
    fn the_providers_list_replaces_the_last_and_goes_with_the_connection() {
        let mut model =
            SettingsModel::fixture_with_provider(None, Some(claude(false, "Claude Pro")));
        model.show_providers(vec![claude(false, "Claude Max")]);
        let page_now = page(&model, SectionId::Providers, "");
        assert_eq!(headlines(&page_now), ["Ready · Claude Max"]);
        // A list without Claude has no card for it.
        model.show_providers(Vec::new());
        assert_eq!(
            page(&model, SectionId::Providers, "").providers,
            Some(CardList::Placeholder("oneiricd has no providers."))
        );

        model.show_providers(vec![claude(false, "Claude Max")]);
        model.set_status(ConnectionStatus::Disconnected("gone".into()));
        let disconnected = page(&model, SectionId::Providers, "");
        assert_eq!(
            disconnected.providers,
            Some(CardList::Placeholder(
                "Not connected to oneiricd. Its providers show once it is."
            ))
        );
        // Nor is the path known until the daemon sends its settings again.
        assert_eq!(
            disconnected.rows[0].control,
            RowControl::Path(PathValue::Unknown)
        );
        // Connected again, the list waits for the daemon to send it anew.
        model.set_status(ConnectionStatus::Connected);
        assert_eq!(
            page(&model, SectionId::Providers, "").providers,
            Some(CardList::Placeholder("Asking oneiricd for its providers…"))
        );
    }

    fn github_sent(checking: bool) -> WireGithub {
        use oneiric_protocol::git::WireGitProgram;
        use oneiric_protocol::github::{WireGhCli, WireGhSignIn};
        WireGithub {
            checking,
            checked_at_ms: Some(1),
            cli: WireGhCli::Found {
                path: "gh".into(),
                version: Some("2.106.0".into()),
                sign_in: WireGhSignIn::SignedIn {
                    login: "octocat".into(),
                },
            },
            git: WireGitProgram::Found {
                path: "git".into(),
                version: Some("2.47.1".into()),
            },
            pull_requests: Vec::new(),
            read_at_ms: None,
            stale: false,
            problem: None,
        }
    }

    /// Providers are the coding agents only: GitHub and git show under
    /// Source Control, whose refresh checks them again.
    #[test]
    fn git_and_github_show_under_source_control_not_providers() {
        let mut model =
            SettingsModel::fixture_with_provider(None, Some(claude(false, "Claude Pro")));
        model.show_github(github_sent(false));
        let providers = page(&model, SectionId::Providers, "");
        assert_eq!(headlines(&providers), ["Ready · Claude Pro"]);
        assert_eq!(providers.source_control, None);

        let page = page(&model, SectionId::SourceControl, "");
        let shown = page.source_control.expect("the source control lists");
        let names = |list: &CardList| match list {
            CardList::Cards(cards) => cards.iter().map(|card| card.name).collect::<Vec<_>>(),
            CardList::Placeholder(why) => panic!("{why}"),
        };
        assert_eq!(names(&shown.version_control), ["Git"]);
        assert_eq!(names(&shown.providers), ["GitHub"]);
        assert_eq!(page.providers, None);
        assert_eq!(
            model.refresh_source_control(),
            Some(SettingsChange::CheckProviders)
        );
        model.show_github(github_sent(true));
        assert_eq!(model.refresh_source_control(), None, "a check runs");
        model.set_status(ConnectionStatus::Disconnected("gone".into()));
        assert_eq!(model.refresh_source_control(), None);
    }

    #[test]
    fn checking_again_is_asked_for_only_when_it_can_be() {
        let mut model =
            SettingsModel::fixture_with_provider(None, Some(claude(false, "Claude Pro")));
        assert_eq!(
            model.check_providers(),
            Some(SettingsChange::CheckProviders)
        );
        model.show_providers(vec![claude(true, "Claude Pro")]);
        assert_eq!(model.check_providers(), None);
        model.show_providers(vec![claude(false, "Claude Pro")]);
        model.set_status(ConnectionStatus::Connecting);
        assert_eq!(model.check_providers(), None);
        // Connected again with nothing heard yet: the daemon is checking.
        model.set_status(ConnectionStatus::Connected);
        assert_eq!(model.check_providers(), None);
    }

    #[test]
    fn provider_cards_are_on_the_providers_page_alone() {
        let model = SettingsModel::fixture_with_provider(None, Some(claude(false, "Claude Pro")));
        assert_eq!(page(&model, SectionId::Terminal, "").providers, None);
        let search = page(&model, SectionId::Providers, "claude.path");
        assert_eq!(search.providers, None);
        assert_eq!(search.rows.len(), 1);
        assert_eq!(search.rows[0].key, CLAUDE_PATH);
        assert_eq!(search.rows[0].section, Some("Providers"));
    }

    use oneiric_protocol::settings::ClaudePermissionMode;

    const CLAUDE_MODEL: &str = "providers.claude.model";
    const CLAUDE_MODE: &str = "providers.claude.permissionMode";

    fn row_at(model: &SettingsModel, key: &str) -> Row {
        page(model, SectionId::Providers, "")
            .rows
            .into_iter()
            .find(|row| row.key == key)
            .unwrap()
    }

    fn with_claude(claude: ClaudeSettings) -> SettingsModel {
        SettingsModel::fixture_with_claude(claude, Some(claude_status(false, "Claude Pro")))
    }

    fn claude_status(checking: bool, plan: &str) -> WireProviderStatus {
        claude(checking, plan)
    }

    const CLAUDE_AUTO_RESUME: &str = "providers.claude.autoResume";

    #[test]
    fn the_providers_section_holds_claudes_settings() {
        let model = with_claude(ClaudeSettings::default());
        let keys: Vec<String> = page(&model, SectionId::Providers, "")
            .rows
            .into_iter()
            .map(|row| row.key)
            .collect();
        assert_eq!(
            keys,
            [
                CLAUDE_PATH,
                CLAUDE_MODEL,
                CLAUDE_MODE,
                "providers.claude.autoCompact",
                CLAUDE_AUTO_RESUME
            ]
        );
    }

    #[test]
    fn auto_resume_is_a_switch_on_by_default() {
        let row = row_at(&with_claude(ClaudeSettings::default()), CLAUDE_AUTO_RESUME);
        assert_eq!(row.title, "Auto-resume after usage limit");
        assert_eq!(row.control, RowControl::Switch(Some(true)));
        assert!(!row.modified);
        let off = with_claude(ClaudeSettings {
            auto_resume: false,
            ..ClaudeSettings::default()
        });
        let row = row_at(&off, CLAUDE_AUTO_RESUME);
        assert_eq!(row.control, RowControl::Switch(Some(false)));
        assert!(row.modified);
        // Before the daemon's settings arrive, nothing is known.
        let unknown = SettingsModel::default();
        let row = unknown.row(CLAUDE_AUTO_RESUME, None, &ClientPreferences::default());
        assert_eq!(row.unwrap().control, RowControl::Switch(None));
    }

    #[test]
    fn a_switch_writes_the_value_it_is_turned_to() {
        let mut model = with_claude(ClaudeSettings::default());
        assert_eq!(
            model.set_switch(CLAUDE_AUTO_RESUME, true, &ClientPreferences::default()),
            None
        );
        let Some(SettingsChange::Write { write, .. }) =
            model.set_switch(CLAUDE_AUTO_RESUME, false, &ClientPreferences::default())
        else {
            panic!("expected a write");
        };
        assert_eq!(write.key, CLAUDE_AUTO_RESUME);
        assert_eq!(write.value, Some(serde_json::Value::Bool(false)));
    }

    #[test]
    fn the_modes_are_offered_by_their_titles_supervised_first() {
        let row = row_at(&with_claude(ClaudeSettings::default()), CLAUDE_MODE);
        let labels: Vec<String> = options(&row).into_iter().map(|o| o.label).collect();
        assert_eq!(
            labels,
            [
                "Supervised",
                "Accept edits",
                "Plan",
                "Auto",
                "Don't ask",
                "Bypass (dangerous)"
            ]
        );
        assert_eq!(selected(&row), ["default"]);
        let note = row.note.unwrap();
        assert!(!note.danger);
        assert!(note.text.contains("ask for your approval"), "{}", note.text);
    }

    #[test]
    fn bypass_is_said_to_be_dangerous_when_chosen() {
        let mut model = with_claude(ClaudeSettings::default());
        let Some(SettingsChange::Write { write, .. }) = model.choose(
            CLAUDE_MODE,
            "bypassPermissions",
            ClientPreferences::default(),
        ) else {
            panic!("expected a write");
        };
        assert_eq!(write.value, Some("bypassPermissions".into()));

        let bypass = with_claude(ClaudeSettings {
            permission_mode: ClaudePermissionMode::BypassPermissions,
            ..ClaudeSettings::default()
        });
        let row = row_at(&bypass, CLAUDE_MODE);
        assert!(row.modified);
        let note = row.note.unwrap();
        assert!(note.danger);
        assert!(note.text.starts_with("Dangerous:"), "{}", note.text);
    }

    #[test]
    fn the_models_are_claudes_own_with_its_default_for_unset() {
        let unset = with_claude(ClaudeSettings::default());
        let row = row_at(&unset, CLAUDE_MODEL);
        let values: Vec<String> = options(&row).into_iter().map(|o| o.value).collect();
        assert_eq!(values, ["default", "opus", "sonnet"]);
        assert_eq!(selected(&row), ["default"]);
        assert!(!row.modified);

        let opus = with_claude(ClaudeSettings {
            model: Some("opus".into()),
            ..ClaudeSettings::default()
        });
        let row = row_at(&opus, CLAUDE_MODEL);
        assert_eq!(selected(&row), ["opus"]);
        assert!(row.modified);
    }

    /// The General page: how Oneiric stands with a newer version, with the
    /// one button that goes with it, over the switch.
    #[test]
    fn the_general_page_has_the_update_and_its_switch() {
        use oneiric_protocol::updates::WireUpdateState;
        let update = |state| WireUpdate {
            version: "0.1.0".into(),
            state,
        };
        let mut model = SettingsModel::fixture(LogLevel::Info);
        let general = page(&model, SectionId::General, "");
        assert!(matches!(general.updates, Some(CardList::Placeholder(_))));
        let in_its_card = general.rows.iter().filter(|row| row.card.is_some());
        assert_eq!(in_its_card.count(), 1);
        assert_eq!(general.rows[0].title, "Auto update");
        assert_eq!(general.rows[0].control, RowControl::Switch(Some(true)));
        assert_eq!(model.update(), None, "nothing heard yet");

        model.show_update(update(WireUpdateState::Unchecked));
        assert_eq!(model.update(), Some(SettingsChange::CheckForUpdates));
        model.show_update(update(WireUpdateState::Ready {
            version: "0.2.0".into(),
        }));
        assert_eq!(model.update(), Some(SettingsChange::InstallUpdate));
        model.update_not_started("another oneiric-updater is running");
        let notice = page(&model, SectionId::General, "").notice.unwrap();
        assert!(notice.contains("Another oneiric-updater"), "{notice}");
        // Asking again is a new try.
        assert!(model.update().is_some());
        assert_eq!(page(&model, SectionId::General, "").notice, None);

        for other in [SectionId::Providers, SectionId::Terminal] {
            assert_eq!(page(&model, other, "").updates, None);
        }
        model.set_status(ConnectionStatus::Connecting);
        assert_eq!(model.update(), None);
    }

    /// Under their own heading on the General page. The others hang under
    /// the main switch, and go with it.
    #[test]
    fn turning_notifications_off_leaves_only_their_main_switch() {
        // It needs no daemon: this model never connected.
        let mut model = SettingsModel::default();
        let rows = |model: &SettingsModel, current: &ClientPreferences| -> Vec<(String, bool)> {
            let page = model.page(SectionId::General, "", current.clone());
            let ours = page
                .rows
                .into_iter()
                .skip_while(|row| row.group != Some("Notifications"));
            ours.map(|row| (row.key, row.under)).collect()
        };
        let main_switch = (SHOW_NOTIFICATIONS.to_owned(), false);
        let on = ClientPreferences::default();
        let shown = rows(&model, &on);
        assert_eq!(shown.len(), NotificationPreferences::ROWS.len());
        assert_eq!(shown[0], main_switch);
        assert!(shown[1..].iter().all(|(_, under)| *under));

        let changed = model.set_switch(SHOW_NOTIFICATIONS, false, &on);
        let Some(SettingsChange::Notifications(notifications)) = changed else {
            panic!("a preference about notifications");
        };
        let off = ClientPreferences {
            notifications,
            ..on
        };
        assert_eq!(rows(&model, &off), [main_switch]);
        assert_eq!(
            model.reset(SHOW_NOTIFICATIONS, off),
            Some(SettingsChange::Notifications(Default::default()))
        );
    }

    #[test]
    fn choosing_claudes_default_model_unsets_the_setting() {
        let current = ClientPreferences::default();
        let mut unset = with_claude(ClaudeSettings::default());
        assert_eq!(unset.choose(CLAUDE_MODEL, "default", current.clone()), None);
        let Some(SettingsChange::Write { write, .. }) =
            unset.choose(CLAUDE_MODEL, "sonnet", current.clone())
        else {
            panic!("expected a write");
        };
        assert_eq!(write.value, Some("sonnet".into()));

        let mut opus = with_claude(ClaudeSettings {
            model: Some("opus".into()),
            ..ClaudeSettings::default()
        });
        let Some(SettingsChange::Write { write, .. }) =
            opus.choose(CLAUDE_MODEL, "default", current)
        else {
            panic!("expected a reset");
        };
        assert_eq!(write.value, None);
    }

    #[test]
    fn a_model_claude_does_not_list_still_shows_and_none_without_a_check() {
        let custom = with_claude(ClaudeSettings {
            model: Some("claude-opus-5-5".into()),
            ..ClaudeSettings::default()
        });
        let row = row_at(&custom, CLAUDE_MODEL);
        assert_eq!(selected(&row), ["claude-opus-5-5"]);

        let unchecked = SettingsModel::fixture_with_claude(ClaudeSettings::default(), None);
        assert_eq!(
            row_at(&unchecked, CLAUDE_MODEL).control,
            RowControl::Note("The models show once oneiricd has checked its provider".into())
        );
        let mut not_found = claude(false, "Claude Pro");
        not_found.models.clear();
        let not_found =
            SettingsModel::fixture_with_claude(ClaudeSettings::default(), Some(not_found));
        assert_eq!(
            row_at(&not_found, CLAUDE_MODEL).control,
            RowControl::Note("None to choose from: Claude was not found or not asked".into())
        );
    }

    #[test]
    fn terminal_rows_are_the_daemons_settings_and_this_apps_preferences() {
        let model = SettingsModel::fixture_with_terminal(TerminalSettings {
            shell: TerminalShell::WithArguments,
            arguments: vec!["--login".into(), "-i".into()],
            ..Default::default()
        });
        let page = page(&model, SectionId::Terminal, "");
        let row = |key: &str| page.rows.iter().find(|row| row.key == key).unwrap();
        assert_eq!(
            row("terminal.program").control,
            RowControl::Path(PathValue::Unset)
        );
        assert!(row("terminal.program").under && !row("terminal.shell").under);
        assert!(matches!(
            &row("terminal.arguments").control,
            RowControl::Text(field) if field.value.as_deref() == Some("--login -i")
        ));
        let RowControl::Number(scrollback) = &row("terminal.maxScrollHistoryLines").control else {
            panic!("the scrollback is a number");
        };
        assert_eq!(
            (scrollback.value, scrollback.unit.as_str()),
            (Some(10_000), "lines")
        );
        assert_eq!(scrollback.read("20,000"), Some(20_000));
        assert_eq!(scrollback.read("999999999"), Some(100_000));
        assert_eq!(scrollback.read("many"), None);
        assert_eq!(row("terminal.maxScrollHistoryLines").scope, RowScope::User);
        assert_eq!(row("terminal.fontSize").scope, RowScope::ClientPreference);
        let headings: Vec<&str> = page.rows.iter().filter_map(|row| row.group).collect();
        assert_eq!(
            headings,
            [
                "Environment",
                "Font",
                "Behavior settings",
                "Advanced settings"
            ]
        );
        // A row that says nothing now is not there.
        assert!(
            !page
                .rows
                .iter()
                .any(|row| row.key == "terminal.customLineHeight")
        );
    }

    #[test]
    fn window_and_layout_has_the_title_bar_and_the_git_panel() {
        let model = SettingsModel::fixture(LogLevel::Info);
        let rows = page(&model, SectionId::WindowLayout, "").rows;
        let titles: Vec<(Option<&str>, &str)> = rows
            .iter()
            .map(|row| (row.group, row.title.as_str()))
            .collect();
        assert_eq!(
            titles,
            [
                (Some("Title bar"), "Account button"),
                (None, "Show worktree name"),
                (None, "Show branch name"),
                (Some("Git panel"), "Date format"),
                (None, "Group by"),
                (None, "Sort by"),
                (None, "View"),
                (None, "Diff stats"),
                (None, "Commit editor"),
                (None, "Fallback branch name"),
                (None, "Auto fetch"),
            ]
        );
        for row in &rows {
            // What the daemon does for the panel is its settings'.
            let scope = match row.key.starts_with("git.") {
                true => RowScope::User,
                false => RowScope::ClientPreference,
            };
            assert_eq!(row.scope, scope, "{}", row.key);
            assert!(!row.modified && row.enabled, "{}", row.key);
        }
        assert_eq!(selected(&rows[0]), ["avatar"]);
        assert_eq!(selected(&rows[4]), ["status"]);
    }

    /// How often shows under the switch while it is on, for the project
    /// chosen as for the user.
    #[test]
    fn how_often_to_fetch_shows_while_auto_fetch_is_on() {
        let on = GitSettings {
            auto_fetch: true,
            ..GitSettings::default()
        };
        let model = SettingsModel::fixture_with_git(on.clone());
        let rows = page(&model, SectionId::WindowLayout, "").rows;
        let last = rows.last().unwrap();
        assert_eq!(
            (last.key.as_str(), last.under),
            ("git.autoFetchInterval", true)
        );
        let RowControl::Number(every) = &last.control else {
            panic!("a number of seconds");
        };
        assert_eq!((every.value, every.unit.as_str()), (Some(60), "seconds"));
        assert_eq!(every.read("5"), Some(15), "no more often than that");
        // Found, by the switch, while it is off.
        let off = SettingsModel::fixture_with_git(GitSettings::default());
        let found = page(&off, SectionId::WindowLayout, "fetch every").rows;
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].key, "git.autoFetch");

        let mut model = SettingsModel::fixture_with_projects();
        let web = ProjectId::new(1);
        let settings = Settings {
            git: on,
            ..Settings::default()
        };
        model.show_projects(vec![ProjectSettings {
            project_id: web,
            settings,
            status: Vec::new(),
            own_variables: Vec::new(),
            problems: Vec::new(),
        }]);
        let shows = |model: &SettingsModel| {
            let page = page(model, SectionId::WindowLayout, "");
            assert_eq!(page.note, None);
            page.rows
                .iter()
                .any(|row| row.key == "git.autoFetchInterval")
        };
        assert!(!shows(&model));
        model.set_scope(SettingsScope::Project(web));
        assert!(shows(&model));
    }

    /// Typed as it is, spaces around it aside; left blank it is the
    /// default again, or the user's with a project chosen.
    #[test]
    fn the_fallback_branch_is_typed_and_cleared() {
        const FALLBACK: &str = "git.fallbackBranchName";
        let current = ClientPreferences::default();
        let develop = || {
            SettingsModel::fixture_with_git(GitSettings {
                fallback_branch_name: "develop".into(),
                ..GitSettings::default()
            })
        };
        let row = develop().row(FALLBACK, None, &current).unwrap();
        assert_eq!(
            row.control,
            RowControl::Text(TextField {
                value: Some("develop".into()),
                placeholder: "main".into(),
                code: true,
            })
        );
        assert!(row.modified);
        let typed = |text: &str| {
            let change = develop().type_value(FALLBACK, text, &current)?;
            Some(write_of(change).1.value)
        };
        assert_eq!(typed(" trunk "), Some(Some("trunk".into())));
        assert_eq!(typed("develop"), None);
        assert_eq!(typed(" "), Some(None));
        let mut unset = SettingsModel::fixture_with_git(GitSettings::default());
        assert_eq!(unset.type_value(FALLBACK, "", &current), None);
    }

    /// Each changes and resets its own group, whichever it is in.
    #[test]
    fn a_window_layout_preference_is_changed_and_reset() {
        let mut model = SettingsModel::fixture(LogLevel::Info);
        let current = ClientPreferences::default();
        let changed = model.set_switch("titleBar.showBranchName", false, &current);
        let Some(SettingsChange::TitleBar(title_bar)) = changed else {
            panic!("about the title bar: {changed:?}");
        };
        assert!(!title_bar.show_branch_name && title_bar.show_worktree_name);
        let changed = model.choose("gitPanel.view", "tree", current.clone());
        let Some(SettingsChange::GitPanel(git_panel)) = changed else {
            panic!("about the git panel: {changed:?}");
        };
        assert_eq!(git_panel.value("gitPanel.view"), Some("tree".into()));
        assert_eq!(model.choose("gitPanel.view", "list", current), None);
        let current = ClientPreferences {
            title_bar,
            git_panel,
            ..ClientPreferences::default()
        };
        let row = model.row("gitPanel.view", None, &current).unwrap();
        assert!(row.modified);
        assert_eq!(
            model.reset("gitPanel.view", current),
            Some(SettingsChange::GitPanel(GitPanelPreferences::default()))
        );
    }

    /// As Zed's: the program shows once one is to be chosen, its arguments
    /// once they are to be given.
    #[test]
    fn a_shells_own_rows_show_under_it_as_it_is_chosen() {
        let under = |shell| {
            let model = SettingsModel::fixture_with_terminal(TerminalSettings {
                shell,
                ..Default::default()
            });
            let page = page(&model, SectionId::Terminal, "");
            let under = page.rows.iter().filter(|row| row.under);
            under.map(|row| row.title.clone()).collect::<Vec<_>>()
        };
        assert!(under(TerminalShell::System).is_empty());
        assert_eq!(under(TerminalShell::Program), ["Program"]);
        assert_eq!(
            under(TerminalShell::WithArguments),
            ["Program", "Arguments"]
        );
        let model = SettingsModel::fixture_with_terminal(Default::default());
        let page = page(&model, SectionId::Terminal, "");
        let RowControl::Menu(options) = &page.rows[0].control else {
            panic!("the shell is chosen in a menu");
        };
        let labels: Vec<&str> = options.iter().map(|option| &*option.label).collect();
        assert_eq!(labels, ["System", "Program", "With arguments"]);
        assert!(options[0].selected);
    }

    /// Found though it does not show, by the row it would show under; and
    /// one that shows stays while the daemon is gone, as every other does.
    #[test]
    fn a_shells_own_rows_are_found_and_do_not_come_and_go() {
        let model = SettingsModel::fixture_with_terminal(Default::default());
        let found = page(&model, SectionId::Terminal, "arguments");
        assert!(found.rows.iter().any(|row| row.key == "terminal.shell"));
        let mut model = SettingsModel::fixture_with_terminal(TerminalSettings {
            shell: TerminalShell::Program,
            ..Default::default()
        });
        model.set_status(ConnectionStatus::Disconnected(String::new()));
        let page = page(&model, SectionId::Terminal, "");
        let program = page.rows.iter().find(|row| row.key == "terminal.program");
        assert!(program.is_some_and(|row| !row.enabled));
    }

    #[test]
    fn a_section_lists_its_headings_while_it_is_expanded() {
        let model = SettingsModel::fixture_with_terminal(Default::default());
        let font = (SectionId::Terminal, Some("Font"));
        let listed = |expanded: &[SectionId], query| {
            let expanded = expanded.iter().copied().collect();
            let sections = model.sections(font, &expanded, query);
            sections
                .into_iter()
                .find(|item| item.id == SectionId::Terminal)
                .unwrap()
        };
        let closed = listed(&[], "");
        assert_eq!((closed.expanded, closed.groups.len()), (false, 0));
        let open = listed(&[SectionId::Terminal], "");
        assert!(open.expanded && !open.selected);
        let selected = open.groups.iter().filter(|group| group.selected);
        assert_eq!(
            selected.map(|group| group.label).collect::<Vec<_>>(),
            ["Font"]
        );
        let searched = listed(&[], "size");
        assert_eq!((searched.expanded, searched.groups.len()), (true, 4));
        // Every section has some, each over a setting of its own if any.
        for section in SECTIONS {
            assert!(!section.groups.is_empty(), "{}", section.label);
            let mut over = section.groups.iter().filter_map(|(_, key)| *key);
            assert!(over.all(|key| section.keys.contains(&key)));
        }
    }

    #[test]
    fn what_is_typed_becomes_the_settings_own_kind_of_value() {
        let current = ClientPreferences::default();
        let mut model = SettingsModel::fixture_with_terminal(TerminalSettings {
            shell: TerminalShell::WithArguments,
            ..Default::default()
        });
        assert_eq!(
            model.type_value("terminal.maxScrollHistoryLines", "10000", &current),
            None
        );
        assert_eq!(
            model.type_value("terminal.maxScrollHistoryLines", "x", &current),
            None
        );
        let (_, write) = write_of(
            model
                .type_value("terminal.arguments", " -l  -i ", &current)
                .unwrap(),
        );
        assert_eq!(write.value, Some(serde_json::json!(["-l", "-i"])));
        let changed = model.type_value("terminal.fontSize", "300", &current);
        let Some(SettingsChange::Terminal(changed)) = changed else {
            panic!("a preference of this app");
        };
        assert_eq!(changed.font_size, 72);
        let changed = model.set_switch("terminal.ligatures", true, &current);
        assert!(matches!(changed, Some(SettingsChange::Terminal(t)) if t.ligatures));
        let changed = model.choose("terminal.bell", "system", current);
        assert!(matches!(changed, Some(SettingsChange::Terminal(_))));
    }

    #[test]
    fn a_variable_is_set_and_taken_out_with_the_rest_kept() {
        let settings = || TerminalSettings {
            env: [("A".to_owned(), "1".to_owned())].into(),
            ..Default::default()
        };
        let key = "terminal.env";
        let written = |name: &str, value: Option<&str>| {
            let change =
                SettingsModel::fixture_with_terminal(settings()).set_variable(key, name, value)?;
            write_of(change).1.value
        };
        assert_eq!(
            written("B", Some("2")),
            Some(serde_json::json!({ "A": "1", "B": "2" }))
        );
        assert_eq!(written("A", None), Some(serde_json::json!({})));
        for (name, value) in [
            ("A", Some("1")),
            ("B", None),
            (" ", Some("x")),
            ("A=B", Some("x")),
        ] {
            assert_eq!(written(name, value), None, "{name:?}");
        }
    }
}
