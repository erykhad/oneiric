//! The settings window's state: the daemon's settings as it last sent them,
//! and what became of this window's writes.
//!
//! Like the thread list, the window shows only what the daemon sent: a
//! choice is sent as a write, and the selection moves when the daemon's
//! settings arrive, never before.

use oneiric_protocol::settings::{LogLevel, Settings, SettingsProblem};

use super::{CommandOutcome, ConnectionStatus, NOT_CONNECTED, SubmissionId};

/// One setting to write, as the connection sends it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingWrite {
    /// The setting's dotted key (`log.level`).
    pub key: String,
    pub value: serde_json::Value,
    /// The version of the settings this window last showed.
    pub expected_version: Option<String>,
}

/// One option of the log level control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LevelOption {
    pub level: LogLevel,
    pub label: &'static str,
    pub selected: bool,
}

/// The log levels in the order the control shows them, least to most.
pub const LOG_LEVELS: [(LogLevel, &str); 5] = [
    (LogLevel::Error, "Error"),
    (LogLevel::Warn, "Warn"),
    (LogLevel::Info, "Info"),
    (LogLevel::Debug, "Debug"),
    (LogLevel::Trace, "Trace"),
];

/// The settings as the daemon last sent them.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Shown {
    settings: Settings,
    problems: Vec<SettingsProblem>,
    version: String,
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

    /// The daemon's settings, as it sent them.
    pub fn show(&mut self, settings: Settings, problems: Vec<SettingsProblem>, version: String) {
        self.shown = Some(Shown {
            settings,
            problems,
            version,
        });
    }

    /// Whether a choice can be sent now: connected, and the settings are in.
    pub fn can_change(&self) -> bool {
        self.status == ConnectionStatus::Connected && self.shown.is_some()
    }

    /// The log level options; none selected until the settings are in.
    pub fn log_levels(&self) -> [LevelOption; 5] {
        let current = self.shown.as_ref().map(|shown| shown.settings.log.level);
        LOG_LEVELS.map(|(level, label)| LevelOption {
            level,
            label,
            selected: current == Some(level),
        })
    }

    /// What the daemon could not use in its settings file.
    pub fn problems(&self) -> &[SettingsProblem] {
        self.shown
            .as_ref()
            .map_or(&[], |shown| shown.problems.as_slice())
    }

    /// Why the last write did not go through.
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// The footer's status text.
    pub fn status_label(&self) -> String {
        match (&self.status, &self.shown) {
            (ConnectionStatus::Connected, Some(_)) => {
                "Changes are saved to oneiricd's settings.json at once".to_owned()
            }
            (ConnectionStatus::Connected, None) | (ConnectionStatus::Connecting, _) => {
                "Connecting to oneiricd…".to_owned()
            }
            (ConnectionStatus::Disconnected(reason), _) => format!("Disconnected: {reason}"),
        }
    }

    /// The write for choosing `level`, with the id its outcome will come
    /// under; `None` if it is already the level, or nothing can be sent.
    pub fn choose_log_level(&mut self, level: LogLevel) -> Option<(SubmissionId, SettingWrite)> {
        let Some(shown) = self.shown.as_ref().filter(|_| self.can_change()) else {
            self.notice = Some(format!("Not changed: {NOT_CONNECTED}"));
            return None;
        };
        if shown.settings.log.level == level {
            return None;
        }
        let write = SettingWrite {
            key: "log.level".to_owned(),
            value: serde_json::Value::String(level.as_str().to_owned()),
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

    /// A model showing `level` and `problems`, for the gallery and tests.
    pub fn fixture(level: LogLevel, problems: Vec<SettingsProblem>) -> Self {
        let mut model = Self::default();
        model.set_status(ConnectionStatus::Connected);
        let mut settings = Settings::default();
        settings.log.level = level;
        model.show(settings, problems, "v1".into());
        model
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn selected(model: &SettingsModel) -> Vec<LogLevel> {
        model
            .log_levels()
            .into_iter()
            .filter(|option| option.selected)
            .map(|option| option.level)
            .collect()
    }

    #[test]
    fn the_daemons_level_is_selected() {
        let model = SettingsModel::fixture(LogLevel::Debug, Vec::new());
        assert_eq!(selected(&model), [LogLevel::Debug]);
        let labels: Vec<_> = model.log_levels().map(|option| option.label).into();
        assert_eq!(labels, ["Error", "Warn", "Info", "Debug", "Trace"]);
    }

    #[test]
    fn nothing_is_selected_or_sent_before_the_settings_arrive() {
        let mut model = SettingsModel::default();
        model.set_status(ConnectionStatus::Connected);
        assert_eq!(selected(&model), []);
        assert!(!model.can_change());
        assert_eq!(model.choose_log_level(LogLevel::Debug), None);
        assert!(model.notice().is_some());
        assert_eq!(model.status_label(), "Connecting to oneiricd…");
    }

    #[test]
    fn choosing_a_level_writes_it_against_the_shown_version() {
        let mut model = SettingsModel::fixture(LogLevel::Info, Vec::new());
        let (_, write) = model.choose_log_level(LogLevel::Trace).unwrap();
        assert_eq!(
            write,
            SettingWrite {
                key: "log.level".into(),
                value: "trace".into(),
                expected_version: Some("v1".into()),
            }
        );
        // Not optimistic: the selection waits for the daemon.
        assert_eq!(selected(&model), [LogLevel::Info]);
    }

    #[test]
    fn choosing_the_current_level_sends_nothing() {
        let mut model = SettingsModel::fixture(LogLevel::Warn, Vec::new());
        assert_eq!(model.choose_log_level(LogLevel::Warn), None);
        assert_eq!(model.notice(), None);
    }

    #[test]
    fn each_write_gets_its_own_id() {
        let mut model = SettingsModel::fixture(LogLevel::Info, Vec::new());
        let (first, _) = model.choose_log_level(LogLevel::Debug).unwrap();
        let (second, _) = model.choose_log_level(LogLevel::Trace).unwrap();
        assert_ne!(first, second);
    }

    #[test]
    fn a_write_that_did_not_go_through_says_why_until_the_next() {
        let mut model = SettingsModel::fixture(LogLevel::Info, Vec::new());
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
        let mut model = SettingsModel::fixture(LogLevel::Debug, Vec::new());
        model.set_status(ConnectionStatus::Disconnected("refused".into()));
        assert_eq!(selected(&model), []);
        assert_eq!(model.status_label(), "Disconnected: refused");
        assert_eq!(model.choose_log_level(LogLevel::Info), None);
    }

    #[test]
    fn problems_are_shown_as_the_daemon_sent_them() {
        let problem = SettingsProblem {
            key: Some("log.level".into()),
            message: "`log.level`: unknown variant `loud`; using its default".into(),
        };
        let model = SettingsModel::fixture(LogLevel::Info, vec![problem.clone()]);
        assert_eq!(model.problems(), [problem]);
    }
}
