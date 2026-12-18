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
//! The window also shows this app's own settings ([`DEVICE_SETTINGS`]),
//! which are not the daemon's: appearance belongs to the device (ADR 0006).
//! They take effect as they are chosen; the model shows what its owner
//! says is in effect ([`SettingsModel::set_theme`]).

use oneiric_protocol::settings::{
    LogLevel, SettingDefinition, SettingOverride, SettingStatus, Settings, definitions,
};

use super::{CommandOutcome, ConnectionStatus, NOT_CONNECTED, SubmissionId, ThemeId, Tone};

pub use oneiric_protocol::settings::Scope;

/// What a write is called in the page's notice.
const SUBJECT: &str = "Setting";

/// What a write that met a `conflict` says: the daemon sent the file as it
/// now is just before.
pub const SETTINGS_CHANGED: &str =
    "the settings file was changed elsewhere meanwhile; this shows it as it is now";

/// One change to send: set a setting, or reset it to its default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingWrite {
    /// The setting's dotted key (`log.level`).
    pub key: String,
    /// The new value; `None` removes the setting from the file.
    pub value: Option<serde_json::Value>,
    /// The version of the settings this window last showed.
    pub expected_version: String,
}

/// A page of the window, listed in its sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SectionDef {
    pub id: &'static str,
    pub label: &'static str,
    pub intro: &'static str,
    /// Its settings' dotted keys, in the order it lists them.
    pub keys: &'static [&'static str],
}

/// Every section, in sidebar order: the daemon's, then this app's (as the
/// design canvas orders them). Every setting, the daemon's and this app's,
/// belongs to exactly one.
pub const SECTIONS: &[SectionDef] = &[
    SectionDef {
        id: "logging",
        label: "Logging",
        intro: "How much oneiricd records about what it does.",
        keys: &["log.level"],
    },
    SectionDef {
        id: "appearance",
        label: "Appearance",
        intro: "How this app looks on this device. Kept with this app, not in oneiricd’s settings.json.",
        keys: &[THEME_KEY],
    },
];

/// The key of the theme, a [`DEVICE_SETTINGS`] entry.
pub const THEME_KEY: &str = "theme";

/// A setting this app keeps itself, on this device, apart from the
/// daemon's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceSetting {
    /// Its key in this app's preferences.
    pub key: &'static str,
    pub title: &'static str,
    pub description: &'static str,
}

/// Every setting this app keeps itself.
pub const DEVICE_SETTINGS: &[DeviceSetting] = &[DeviceSetting {
    key: THEME_KEY,
    title: "Theme",
    description: "The colours of this app’s windows. Every theme is dark.",
}];

/// Where a row's setting applies, as the row says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowScope {
    /// A daemon setting of its machine (`This machine`).
    Machine,
    /// A daemon setting that is a personal preference.
    User,
    /// This app's own setting, on this device (`This device`).
    Device,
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

/// One option of a choice control.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChoiceOption {
    /// The value, as the settings file spells it.
    pub value: String,
    pub label: String,
    pub selected: bool,
}

/// A section in the sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SectionItem {
    pub id: &'static str,
    pub label: &'static str,
    pub selected: bool,
    /// The daemon could not use a setting of this section.
    pub has_problem: bool,
}

/// A setting's row on the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// Its key: a daemon setting's dotted path, or a device setting's key.
    pub key: String,
    pub title: String,
    pub description: String,
    pub scope: RowScope,
    /// The section it belongs to, shown above it in search results.
    pub section: Option<&'static str>,
    /// It is not at its default: the settings file sets it, or a device
    /// setting has another value (it can be reset).
    pub modified: bool,
    /// What outranks the file for it, said for people; the value shown is
    /// then not the one in effect.
    pub overridden: Option<String>,
    pub control: RowControl,
    /// It can be changed now.
    pub enabled: bool,
}

/// A row's control with what it shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowControl {
    /// One of a fixed few values, in the schema's order.
    Choice(Vec<ChoiceOption>),
    /// One of the bundled themes, in [`ThemeId::ALL`] order, each shown in
    /// its own colours.
    Theme(Vec<ThemeOption>),
}

/// What the window's content shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub title: String,
    pub intro: String,
    /// Problems the daemon reported about this page's settings and about
    /// the whole file, shown above the rows.
    pub problems: Vec<String>,
    pub rows: Vec<Row>,
}

/// The settings as the daemon last sent them.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Shown {
    settings: Settings,
    /// `settings` as the file spells it, to read a setting by its key.
    values: serde_json::Value,
    version: String,
    status: Vec<SettingStatus>,
    /// About the whole file.
    problems: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsModel {
    status: ConnectionStatus,
    /// `None` until the daemon has sent its settings on this connection.
    shown: Option<Shown>,
    /// Every setting the schema defines.
    definitions: Vec<SettingDefinition>,
    /// The write sent and not yet answered.
    pending: Option<SubmissionId>,
    /// Why the last write did not go through, until the next one.
    notice: Option<String>,
    next_submission: u64,
    /// The theme in effect.
    theme: ThemeId,
}

impl Default for SettingsModel {
    fn default() -> Self {
        Self {
            status: ConnectionStatus::Connecting,
            shown: None,
            definitions: definitions(),
            pending: None,
            notice: None,
            next_submission: 1,
            theme: ThemeId::default(),
        }
    }
}

impl SettingsModel {
    pub fn set_status(&mut self, status: ConnectionStatus) {
        // Settings from an earlier connection may be stale: the daemon sends
        // them again once connected.
        // A write in flight has had its outcome by now (the connection
        // reports unanswered writes before it reports the loss); none is
        // left waiting, so the window cannot stay disabled.
        if status != ConnectionStatus::Connected {
            self.shown = None;
            self.pending = None;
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
        let values = serde_json::to_value(&settings).unwrap_or_default();
        self.shown = Some(Shown {
            settings,
            values,
            version,
            status,
            problems,
        });
    }

    /// The theme in effect, as the owner applied it.
    pub fn set_theme(&mut self, theme: ThemeId) {
        self.theme = theme;
    }

    pub fn theme(&self) -> ThemeId {
        self.theme
    }

    /// The theme chosen could not be kept for the next start: say so until
    /// the next write.
    pub fn theme_not_saved(&mut self, reason: &str) {
        self.notice = Some(format!("Theme not saved: {reason}"));
    }

    /// The daemon's status of the setting at `key`, once it has sent one.
    fn status_of(&self, key: &str) -> Option<&SettingStatus> {
        self.shown
            .as_ref()?
            .status
            .iter()
            .find(|status| status.key == key)
    }

    /// The value of the setting at dotted `key`, once the daemon has sent it.
    fn value_of(&self, key: &str) -> Option<&serde_json::Value> {
        key.split('.')
            .try_fold(&self.shown.as_ref()?.values, |node, name| {
                node.as_object()?.get(name)
            })
    }

    fn definition(&self, key: &str) -> Option<&SettingDefinition> {
        self.definitions.iter().find(|def| def.key == key)
    }

    /// Whether a change can be sent now: connected, the settings are in,
    /// and no write is waiting for its reply.
    pub fn can_change(&self) -> bool {
        self.status == ConnectionStatus::Connected && self.shown.is_some() && self.pending.is_none()
    }

    /// The log level the daemon reported, once it has.
    pub fn log_level(&self) -> Option<LogLevel> {
        self.shown.as_ref().map(|shown| shown.settings.log.level)
    }

    /// Why the last write did not go through.
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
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

    /// The sidebar's sections, `selected` one marked unless a search is on.
    pub fn sections(&self, selected: &str, query: &str) -> Vec<SectionItem> {
        let searching = !query.trim().is_empty();
        SECTIONS
            .iter()
            .map(|section| SectionItem {
                id: section.id,
                label: section.label,
                selected: !searching && section.id == selected,
                has_problem: section.keys.iter().any(|key| {
                    self.status_of(key)
                        .is_some_and(|status| !status.problems.is_empty())
                }),
            })
            .collect()
    }

    /// What the content shows: the `selected` section, or the settings that
    /// match `query` across every section when it is not blank.
    pub fn page(&self, selected: &str, query: &str) -> Page {
        let typed = query.trim();
        let query = typed.to_lowercase();
        if query.is_empty() {
            let section = SECTIONS
                .iter()
                .find(|section| section.id == selected)
                .or(SECTIONS.first());
            let Some(section) = section else {
                return Page {
                    title: String::new(),
                    intro: String::new(),
                    problems: Vec::new(),
                    rows: Vec::new(),
                };
            };
            let rows: Vec<Row> = section
                .keys
                .iter()
                .filter_map(|key| self.row(key, None))
                .collect();
            return Page {
                title: section.label.to_owned(),
                intro: section.intro.to_owned(),
                problems: self.page_problems(&rows),
                rows,
            };
        }
        let rows: Vec<Row> = SECTIONS
            .iter()
            .flat_map(|section| section.keys.iter().map(move |key| (section, key)))
            .filter_map(|(section, key)| self.row(key, Some(section.label)))
            .filter(|row| {
                [&row.title, &row.description, &row.key]
                    .iter()
                    .any(|text| text.to_lowercase().contains(&query))
            })
            .collect();
        Page {
            title: "Search".to_owned(),
            intro: match rows.len() {
                0 => format!("No settings match “{typed}”."),
                1 => "1 setting".to_owned(),
                n => format!("{n} settings"),
            },
            problems: self.page_problems(&rows),
            rows,
        }
    }

    /// The problems about the whole file, then those of `rows`' settings,
    /// each once.
    fn page_problems(&self, rows: &[Row]) -> Vec<String> {
        let file = self.shown.iter().flat_map(|shown| shown.problems.iter());
        let settings = rows
            .iter()
            .filter_map(|row| self.status_of(&row.key))
            .flat_map(|status| status.problems.iter());
        let mut problems: Vec<String> = Vec::new();
        for problem in file.chain(settings) {
            if !problems.contains(problem) {
                problems.push(problem.clone());
            }
        }
        problems
    }

    /// The row of the setting at `key`; `None` if neither the schema nor
    /// [`DEVICE_SETTINGS`] has such a setting.
    fn row(&self, key: &str, section: Option<&'static str>) -> Option<Row> {
        let Some(def) = self.definition(key).cloned() else {
            return self.device_row(key, section);
        };
        let current = self.value_of(key).and_then(|value| value.as_str());
        let control = RowControl::Choice(
            def.choices
                .iter()
                .map(|value| ChoiceOption {
                    value: value.clone(),
                    label: label(value),
                    selected: current == Some(value.as_str()),
                })
                .collect(),
        );
        let status = self.status_of(key);
        Some(Row {
            key: def.key,
            title: def.title,
            description: def.description,
            scope: def.scope.into(),
            section,
            modified: status.is_some_and(|status| status.set_in_file),
            overridden: status
                .and_then(|status| status.overridden_by.as_ref())
                .map(overridden),
            control,
            enabled: self.can_change(),
        })
    }

    /// The row of this app's setting at `key`. It can always be changed:
    /// it needs no daemon.
    fn device_row(&self, key: &str, section: Option<&'static str>) -> Option<Row> {
        let setting = DEVICE_SETTINGS.iter().find(|setting| setting.key == key)?;
        let (control, modified) = match setting.key {
            THEME_KEY => (
                RowControl::Theme(
                    ThemeId::ALL
                        .into_iter()
                        .map(|theme| ThemeOption {
                            theme,
                            label: theme.name(),
                            selected: theme == self.theme,
                        })
                        .collect(),
                ),
                self.theme != ThemeId::default(),
            ),
            _ => return None,
        };
        Some(Row {
            key: setting.key.to_owned(),
            title: setting.title.to_owned(),
            description: setting.description.to_owned(),
            scope: RowScope::Device,
            section,
            modified,
            overridden: None,
            control,
            enabled: true,
        })
    }

    /// The write for choosing `value` for the setting at `key`, with the id
    /// its outcome will come under; `None` if it already has that value,
    /// or nothing can be sent now.
    pub fn choose(&mut self, key: &str, value: &str) -> Option<(SubmissionId, SettingWrite)> {
        if self.can_change() && self.value_of(key).and_then(|v| v.as_str()) == Some(value) {
            return None;
        }
        self.write(key, Some(serde_json::Value::String(value.to_owned())))
    }

    /// The write that resets `key` to its default; `None` if the file does
    /// not set it, or nothing can be sent now.
    pub fn reset(&mut self, key: &str) -> Option<(SubmissionId, SettingWrite)> {
        let set = self.status_of(key).is_some_and(|status| status.set_in_file);
        if !set && self.can_change() {
            return None;
        }
        self.write(key, None)
    }

    fn write(
        &mut self,
        key: &str,
        value: Option<serde_json::Value>,
    ) -> Option<(SubmissionId, SettingWrite)> {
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
            expected_version: shown.version.clone(),
        };
        self.notice = None;
        let id = SubmissionId(self.next_submission);
        self.next_submission += 1;
        self.pending = Some(id);
        Some((id, write))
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
    use super::*;

    fn options(row: &Row) -> Vec<ChoiceOption> {
        match row.control.clone() {
            RowControl::Choice(options) => options,
            RowControl::Theme(_) => panic!("{} is no choice", row.key),
        }
    }

    fn themes(row: &Row) -> Vec<ThemeOption> {
        match row.control.clone() {
            RowControl::Theme(options) => options,
            RowControl::Choice(_) => panic!("{} is no theme", row.key),
        }
    }

    /// The Logging section in the sidebar, with it selected and `query`
    /// in the search box.
    fn logging(model: &SettingsModel, query: &str) -> SectionItem {
        model
            .sections("logging", query)
            .into_iter()
            .find(|section| section.id == "logging")
            .unwrap()
    }

    fn theme_row(model: &SettingsModel) -> Row {
        model.page("appearance", "").rows[0].clone()
    }

    fn selected(row: &Row) -> Vec<String> {
        options(row)
            .into_iter()
            .filter(|option| option.selected)
            .map(|option| option.value)
            .collect()
    }

    fn log_row(model: &SettingsModel) -> Row {
        model.page("logging", "").rows[0].clone()
    }

    fn choose_level(
        model: &mut SettingsModel,
        level: LogLevel,
    ) -> Option<(SubmissionId, SettingWrite)> {
        model.choose("log.level", level.as_str())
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
            .chain(DEVICE_SETTINGS.iter().map(|setting| setting.key.to_owned()))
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
        let (_, write) = model.reset("log.level").unwrap();
        assert_eq!(write.value, None);
        assert_eq!(write.expected_version, "v1");
        let mut model = SettingsModel::fixture(LogLevel::Info);
        assert_eq!(model.reset("log.level"), None);
    }

    #[test]
    fn one_write_is_in_flight_at_a_time() {
        let mut model = SettingsModel::fixture(LogLevel::Info);
        let (first, _) = choose_level(&mut model, LogLevel::Debug).unwrap();
        // A second click before the reply sends nothing, and says nothing.
        assert_eq!(choose_level(&mut model, LogLevel::Trace), None);
        assert_eq!(model.reset("log.level"), None);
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
        let model = SettingsModel::fixture_with(
            LogLevel::Info,
            |status| status.problems.push("`log.level`: loud".into()),
            Vec::new(),
        );
        assert!(logging(&model, "").has_problem);
        assert_eq!(model.page("logging", "").problems, ["`log.level`: loud"]);
        // One about the whole file shows on every page, without a dot.
        let model = SettingsModel::fixture_with(LogLevel::Info, |_| {}, vec!["broken".into()]);
        assert!(!logging(&model, "").has_problem);
        assert_eq!(model.page("logging", "").problems, ["broken"]);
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
        for query in ["level", "RUST_LOG", "log.lev", "  LOG LEVEL "] {
            let page = model.page("logging", query);
            assert_eq!(page.title, "Search", "{query}");
            assert_eq!(page.rows.len(), 1, "{query}");
            assert_eq!(page.rows[0].section, Some("Logging"), "{query}");
        }
        let page = model.page("logging", " Nothing LIKE it ");
        assert_eq!(page.rows, []);
        // Said back as typed.
        assert_eq!(page.intro, "No settings match “Nothing LIKE it”.");
        // While searching no section is selected.
        assert!(!logging(&model, "level").selected);
        assert!(logging(&model, " ").selected);
    }

    #[test]
    fn the_theme_row_offers_every_theme_with_the_one_in_effect_selected() {
        let mut model = SettingsModel::fixture(LogLevel::Info);
        let row = theme_row(&model);
        assert_eq!(row.key, THEME_KEY);
        assert_eq!(row.scope, RowScope::Device);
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
        model.set_theme(ThemeId::TokyoNight);
        let row = theme_row(&model);
        assert_eq!(selected(&row), [ThemeId::TokyoNight]);
        assert!(row.modified);
    }

    /// The theme is this app's: it can be changed with no daemon at all.
    #[test]
    fn the_theme_can_be_changed_while_disconnected() {
        let mut model = SettingsModel::default();
        model.set_status(ConnectionStatus::Disconnected("refused".into()));
        assert!(theme_row(&model).enabled);
        assert!(!log_row(&model).enabled);
    }

    #[test]
    fn a_search_finds_the_theme() {
        let model = SettingsModel::fixture(LogLevel::Info);
        let page = model.page("logging", "colours");
        assert_eq!(page.rows.len(), 1);
        assert_eq!(page.rows[0].key, THEME_KEY);
        assert_eq!(page.rows[0].section, Some("Appearance"));
    }

    #[test]
    fn a_theme_not_saved_says_so() {
        let mut model = SettingsModel::fixture(LogLevel::Info);
        model.theme_not_saved("access denied");
        assert_eq!(model.notice(), Some("Theme not saved: access denied"));
    }

    #[test]
    fn an_unknown_section_shows_the_first() {
        let model = SettingsModel::fixture(LogLevel::Info);
        assert_eq!(model.page("nope", "").title, SECTIONS[0].label);
    }
}
