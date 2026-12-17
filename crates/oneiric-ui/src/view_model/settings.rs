//! The settings window's state: the daemon's settings as it last sent them,
//! what became of this window's writes, and what the window shows for a
//! section or a search.
//!
//! Like the thread list, the window shows only what the daemon sent: a
//! choice is sent as a write, and the selection moves when the daemon's
//! settings arrive, never before.

use oneiric_protocol::settings::{LogLevel, SettingOverride, SettingStatus, Settings};

use super::{CommandOutcome, ConnectionStatus, NOT_CONNECTED, SubmissionId, Tone};

/// One change to send: set a setting, or reset it to its default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingWrite {
    /// The setting's dotted key (`log.level`).
    pub key: String,
    /// The new value; `None` removes the setting from the file.
    pub value: Option<serde_json::Value>,
    /// The version of the settings this window last showed.
    pub expected_version: Option<String>,
}

/// Where a setting applies: the `x-oneiric-scope` of its schema.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// The daemon's machine; never leaves it.
    Machine,
    /// A personal preference.
    User,
}

/// The control a setting is changed with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    /// One of [`LOG_LEVELS`].
    LogLevel,
}

/// A setting as the window lists it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingDef {
    pub key: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub scope: Scope,
    pub control: Control,
}

/// A page of the window, listed in its sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SectionDef {
    pub id: &'static str,
    pub label: &'static str,
    pub intro: &'static str,
    pub settings: &'static [SettingDef],
}

/// Every section, in sidebar order. A setting belongs to exactly one.
pub const SECTIONS: &[SectionDef] = &[SectionDef {
    id: "logging",
    label: "Logging",
    intro: "How much oneiricd records about what it does.",
    settings: &[SettingDef {
        key: "log.level",
        name: "Log level",
        description: "The most detailed records oneiricd logs. RUST_LOG, when set, wins over this.",
        scope: Scope::Machine,
        control: Control::LogLevel,
    }],
}];

/// The log levels in the order the control shows them, least to most.
pub const LOG_LEVELS: [(LogLevel, &str); 5] = [
    (LogLevel::Error, "Error"),
    (LogLevel::Warn, "Warn"),
    (LogLevel::Info, "Info"),
    (LogLevel::Debug, "Debug"),
    (LogLevel::Trace, "Trace"),
];

/// One option of a choice control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LevelOption {
    pub level: LogLevel,
    pub label: &'static str,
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
    pub def: SettingDef,
    /// The section it belongs to, shown above it in search results.
    pub section: Option<&'static str>,
    /// The settings file sets it (it can be reset).
    pub modified: bool,
    /// What outranks the file for it, said for people; the value shown is
    /// then not the one in effect.
    pub overridden: Option<String>,
    pub control: RowControl,
    /// It can be changed now.
    pub enabled: bool,
}

/// A row's control with what it shows, by [`Control`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowControl {
    LogLevel([LevelOption; 5]),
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
    /// Why the last write did not go through, until the next one.
    notice: Option<String>,
    next_submission: u64,
}

impl Default for SettingsModel {
    fn default() -> Self {
        Self {
            status: ConnectionStatus::Connecting,
            shown: None,
            notice: None,
            next_submission: 1,
        }
    }
}

impl SettingsModel {
    pub fn set_status(&mut self, status: ConnectionStatus) {
        // Settings from an earlier connection may be stale: the daemon sends
        // them again once connected.
        if status != ConnectionStatus::Connected {
            self.shown = None;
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
            settings,
            version,
            status,
            problems,
        });
    }

    /// The daemon's status of the setting at `key`, once it has sent one.
    fn status_of(&self, key: &str) -> Option<&SettingStatus> {
        self.shown
            .as_ref()?
            .status
            .iter()
            .find(|status| status.key == key)
    }

    /// Whether a change can be sent now: connected, and the settings are in.
    pub fn can_change(&self) -> bool {
        self.status == ConnectionStatus::Connected && self.shown.is_some()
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
                has_problem: section.settings.iter().any(|def| {
                    self.status_of(def.key)
                        .is_some_and(|status| !status.problems.is_empty())
                }),
            })
            .collect()
    }

    /// What the content shows: the `selected` section, or the settings that
    /// match `query` across every section when it is not blank.
    pub fn page(&self, selected: &str, query: &str) -> Page {
        let query = query.trim().to_lowercase();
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
                .settings
                .iter()
                .map(|def| self.row(*def, None))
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
            .flat_map(|section| section.settings.iter().map(move |def| (section, def)))
            .filter(|(_, def)| {
                [def.name, def.description, def.key]
                    .iter()
                    .any(|text| text.to_lowercase().contains(&query))
            })
            .map(|(section, def)| self.row(*def, Some(section.label)))
            .collect();
        Page {
            title: "Search".to_owned(),
            intro: match rows.len() {
                0 => format!("No settings match “{}”.", query),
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
            .filter_map(|row| self.status_of(row.def.key))
            .flat_map(|status| status.problems.iter());
        let mut problems: Vec<String> = Vec::new();
        for problem in file.chain(settings) {
            if !problems.contains(problem) {
                problems.push(problem.clone());
            }
        }
        problems
    }

    fn row(&self, def: SettingDef, section: Option<&'static str>) -> Row {
        let control = match def.control {
            Control::LogLevel => {
                let current = self.log_level();
                RowControl::LogLevel(LOG_LEVELS.map(|(level, label)| LevelOption {
                    level,
                    label,
                    selected: current == Some(level),
                }))
            }
        };
        let status = self.status_of(def.key);
        Row {
            def,
            section,
            modified: status.is_some_and(|status| status.set_in_file),
            overridden: status
                .and_then(|status| status.overridden_by.as_ref())
                .map(overridden),
            control,
            enabled: self.can_change(),
        }
    }

    /// The write for choosing `level`, with the id its outcome will come
    /// under; `None` if it is already the level, or nothing can be sent.
    pub fn choose_log_level(&mut self, level: LogLevel) -> Option<(SubmissionId, SettingWrite)> {
        if self.log_level() == Some(level) && self.can_change() {
            return None;
        }
        let value = serde_json::Value::String(level.as_str().to_owned());
        self.write("log.level", Some(value))
    }

    /// The write that resets `key` to its default; `None` if the file does
    /// not set it, or nothing can be sent.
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
        let Some(shown) = self.shown.as_ref().filter(|_| self.can_change()) else {
            self.notice = Some(format!("Not changed: {NOT_CONNECTED}"));
            return None;
        };
        let write = SettingWrite {
            key: key.to_owned(),
            value,
            expected_version: Some(shown.version.clone()),
        };
        self.notice = None;
        let id = SubmissionId(self.next_submission);
        self.next_submission += 1;
        Some((id, write))
    }

    /// What became of a write. Anything but `Accepted` is shown until the
    /// next write.
    pub fn write_outcome(&mut self, _id: SubmissionId, outcome: CommandOutcome) {
        self.notice = match outcome {
            CommandOutcome::Accepted => None,
            CommandOutcome::Rejected(reason) => Some(format!("Not changed: {reason}")),
            CommandOutcome::Failed(reason) => Some(format!("Not saved: {reason}")),
            CommandOutcome::NotSent(reason) => Some(format!("Not changed: {reason}")),
            CommandOutcome::Unknown(reason) => Some(format!("May not have been saved: {reason}")),
        };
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

    fn options(row: &Row) -> [LevelOption; 5] {
        let RowControl::LogLevel(options) = row.control.clone();
        options
    }

    fn selected(row: &Row) -> Vec<LogLevel> {
        options(row)
            .iter()
            .filter(|option| option.selected)
            .map(|option| option.level)
            .collect()
    }

    /// The `x-oneiric-scope` the protocol's schema gives the setting at
    /// dotted `key`, following `$ref`s into `$defs`.
    fn schema_scope(key: &str) -> Option<String> {
        let schema = oneiric_protocol::settings::json_schema();
        let resolve = |node: &serde_json::Value| -> serde_json::Value {
            match node.get("$ref").and_then(|r| r.as_str()) {
                Some(reference) => {
                    let name = reference.trim_start_matches("#/$defs/");
                    schema["$defs"][name].clone()
                }
                None => node.clone(),
            }
        };
        let mut node = schema.clone();
        let mut leaf = serde_json::Value::Null;
        for name in key.split('.') {
            leaf = resolve(&node)["properties"][name].clone();
            node = leaf.clone();
        }
        leaf.get("x-oneiric-scope")
            .and_then(|scope| scope.as_str())
            .map(str::to_owned)
    }

    #[test]
    fn every_setting_has_the_scope_its_schema_gives_it() {
        for def in SECTIONS.iter().flat_map(|section| section.settings) {
            let expected = match def.scope {
                Scope::Machine => "machine",
                Scope::User => "user",
            };
            assert_eq!(
                schema_scope(def.key).as_deref(),
                Some(expected),
                "{}",
                def.key
            );
        }
    }

    fn log_row(model: &SettingsModel) -> Row {
        model.page("logging", "").rows[0].clone()
    }

    #[test]
    fn every_setting_key_is_listed_once() {
        let keys: Vec<_> = SECTIONS
            .iter()
            .flat_map(|section| section.settings.iter().map(|def| def.key))
            .collect();
        for (index, key) in keys.iter().enumerate() {
            assert!(!keys[..index].contains(key), "{key}");
        }
    }

    #[test]
    fn the_daemons_level_is_selected() {
        let model = SettingsModel::fixture(LogLevel::Debug);
        let row = log_row(&model);
        assert_eq!(selected(&row), [LogLevel::Debug]);
        let labels: Vec<_> = options(&row).iter().map(|option| option.label).collect();
        assert_eq!(labels, ["Error", "Warn", "Info", "Debug", "Trace"]);
        assert!(row.modified);
        assert!(row.enabled);
        assert_eq!(row.def.scope, Scope::Machine);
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
        assert_eq!(selected(&row), []);
        assert!(!row.enabled);
        assert_eq!(model.choose_log_level(LogLevel::Debug), None);
        assert!(model.notice().is_some());
        assert_eq!(model.status().1, Tone::Warning);
    }

    #[test]
    fn choosing_a_level_writes_it_against_the_shown_version() {
        let mut model = SettingsModel::fixture(LogLevel::Info);
        let (_, write) = model.choose_log_level(LogLevel::Trace).unwrap();
        assert_eq!(
            write,
            SettingWrite {
                key: "log.level".into(),
                value: Some("trace".into()),
                expected_version: Some("v1".into()),
            }
        );
        // Not optimistic: the selection waits for the daemon.
        assert_eq!(selected(&log_row(&model)), [LogLevel::Info]);
    }

    #[test]
    fn choosing_the_current_level_sends_nothing() {
        let mut model = SettingsModel::fixture(LogLevel::Warn);
        assert_eq!(model.choose_log_level(LogLevel::Warn), None);
        assert_eq!(model.notice(), None);
    }

    #[test]
    fn a_reset_removes_what_the_file_sets() {
        let mut model = SettingsModel::fixture(LogLevel::Debug);
        let (_, write) = model.reset("log.level").unwrap();
        assert_eq!(write.value, None);
        assert_eq!(write.expected_version.as_deref(), Some("v1"));
        let mut model = SettingsModel::fixture(LogLevel::Info);
        assert_eq!(model.reset("log.level"), None);
    }

    #[test]
    fn each_write_gets_its_own_id() {
        let mut model = SettingsModel::fixture(LogLevel::Info);
        let (first, _) = model.choose_log_level(LogLevel::Debug).unwrap();
        let (second, _) = model.choose_log_level(LogLevel::Trace).unwrap();
        assert_ne!(first, second);
    }

    #[test]
    fn a_write_that_did_not_go_through_says_why_until_the_next() {
        let mut model = SettingsModel::fixture(LogLevel::Info);
        let (id, _) = model.choose_log_level(LogLevel::Debug).unwrap();
        model.write_outcome(id, CommandOutcome::Rejected("the file changed".into()));
        assert_eq!(model.notice(), Some("Not changed: the file changed"));
        let (id, _) = model.choose_log_level(LogLevel::Debug).unwrap();
        assert_eq!(model.notice(), None);
        model.write_outcome(id, CommandOutcome::Accepted);
        assert_eq!(model.notice(), None);
    }

    #[test]
    fn losing_the_connection_forgets_the_settings() {
        let mut model = SettingsModel::fixture(LogLevel::Debug);
        model.set_status(ConnectionStatus::Disconnected("refused".into()));
        assert_eq!(selected(&log_row(&model)), []);
        assert_eq!(
            model.status(),
            ("Disconnected: refused".to_owned(), Tone::Error)
        );
        assert_eq!(model.choose_log_level(LogLevel::Info), None);
    }

    #[test]
    fn a_problem_shows_on_its_section_and_page() {
        let model = SettingsModel::fixture_with(
            LogLevel::Info,
            |status| status.problems.push("`log.level`: loud".into()),
            Vec::new(),
        );
        assert!(model.sections("logging", "")[0].has_problem);
        assert_eq!(model.page("logging", "").problems, ["`log.level`: loud"]);
        // One about the whole file shows on every page, without a dot.
        let model = SettingsModel::fixture_with(LogLevel::Info, |_| {}, vec!["broken".into()]);
        assert!(!model.sections("logging", "")[0].has_problem);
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
    fn a_search_matches_name_description_and_key_across_sections() {
        let model = SettingsModel::fixture(LogLevel::Info);
        for query in ["level", "RUST_LOG", "log.lev", "  LOG LEVEL "] {
            let page = model.page("logging", query);
            assert_eq!(page.title, "Search", "{query}");
            assert_eq!(page.rows.len(), 1, "{query}");
            assert_eq!(page.rows[0].section, Some("Logging"), "{query}");
        }
        let page = model.page("logging", "nothing like it");
        assert_eq!(page.rows, []);
        assert!(page.intro.contains("nothing like it"));
        // While searching no section is selected.
        assert!(!model.sections("logging", "level")[0].selected);
        assert!(model.sections("logging", " ")[0].selected);
    }

    #[test]
    fn an_unknown_section_shows_the_first() {
        let model = SettingsModel::fixture(LogLevel::Info);
        assert_eq!(model.page("nope", "").title, SECTIONS[0].label);
    }
}
