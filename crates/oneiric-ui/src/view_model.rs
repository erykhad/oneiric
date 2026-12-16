//! Plain data the views render. No GPUI types, so tests need no window.

use oneiric_protocol::{ServerMessage, WireCommand, WireEvent};

/// What a state means, as a colour role: the hue a view gives it. A
/// view-model maps a daemon status to a `Tone` (it never works out the status
/// itself) and the view turns it into a colour with
/// `oneiric_ui::theme::Color::from(tone)`, so the status-to-colour mapping is
/// made once, here, without GPUI types.
///
/// These are `Color`'s state roles; `Color` adds the text tones. Hue appears
/// only for state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tone {
    /// Links, running, focus.
    Accent,
    /// Passed, open PR.
    Success,
    /// Needs you, in progress.
    Warning,
    /// Failed, CI failing.
    Error,
    Info,
    /// Added lines and files, `+N`.
    Added,
    /// Deleted lines and files, `−N`.
    Deleted,
    /// Modified files, local commits.
    Modified,
    /// A merged PR.
    Merged,
    /// An agent's own mark.
    Agent(AgentKind),
}

impl Tone {
    /// Every tone, each agent's included.
    pub fn all() -> impl Iterator<Item = Tone> {
        use Tone::*;
        [
            Accent, Success, Warning, Error, Info, Added, Deleted, Modified, Merged,
        ]
        .into_iter()
        .chain(AgentKind::ALL.map(Agent))
    }
}

/// A coding agent the UI draws a glyph for, each in its own colour. Only
/// providers with a colour in the theme are listed; others arrive with the
/// protocol data that names them. Adding one: a variant here, its entry in
/// [`AgentKind::ALL`] and its colour in the theme file, under its snake_case
/// name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentKind {
    ClaudeCode,
}

impl AgentKind {
    /// Every agent, in declaration order (so `agent as usize` indexes it).
    pub const ALL: [AgentKind; 1] = [AgentKind::ClaudeCode];
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionStatus {
    Connecting,
    Connected,
    Disconnected(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadRow {
    pub id: u64,
    pub title: String,
}

/// What the status line says about the last command, until the next reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandNotice {
    /// The daemon answered `rejected`.
    Rejected(String),
    /// The command never reached the daemon (and was not queued).
    NotSent(String),
    /// The command was sent, but the connection was lost before the daemon
    /// replied. If the daemon committed it, its event arrives with the resume
    /// replay; the daemon's log, not this notice, says whether it happened.
    MaybeNotSent(String),
}

/// One submission from this UI, so the connection can say what became of it.
/// Unique for the life of a [`ThreadListModel`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SubmissionId(pub u64);

/// What became of a submitted command, as the connection reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandOutcome {
    /// The daemon answered `accepted`.
    Accepted,
    /// The daemon answered `rejected`, with its reason.
    Rejected(String),
    /// The command never reached the daemon.
    NotSent(String),
    /// The command was sent, but the connection was lost before the reply.
    Unknown(String),
}

/// Why a submission made while not connected was refused.
pub const NOT_CONNECTED: &str = "not connected to oneiricd";

/// How `oneiricd` starts the reason of a rejection.
const REJECTED_PREFIX: &str = "command rejected: ";

/// State of the thread list, folded from daemon messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadListModel {
    rows: Vec<ThreadRow>,
    status: ConnectionStatus,
    notice: Option<CommandNotice>,
    next_submission: u64,
    /// Titles of submissions whose outcome has not arrived yet.
    in_flight: Vec<(SubmissionId, String)>,
}

impl Default for ThreadListModel {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            status: ConnectionStatus::Connecting,
            notice: None,
            next_submission: 1,
            in_flight: Vec::new(),
        }
    }
}

impl ThreadListModel {
    pub fn rows(&self) -> &[ThreadRow] {
        &self.rows
    }

    pub fn status(&self) -> &ConnectionStatus {
        &self.status
    }

    pub fn set_status(&mut self, status: ConnectionStatus) {
        self.status = status;
    }

    /// Text for the status line in the header.
    pub fn status_label(&self) -> String {
        let base = match &self.status {
            ConnectionStatus::Connecting => "Connecting to oneiricd…".to_owned(),
            ConnectionStatus::Connected => format!("{} threads", self.rows.len()),
            ConnectionStatus::Disconnected(reason) => format!("Disconnected: {reason}"),
        };
        match &self.notice {
            Some(CommandNotice::Rejected(reason)) => {
                // The daemon's reason may already say it is a rejection.
                let reason = reason
                    .strip_prefix(REJECTED_PREFIX)
                    .unwrap_or(reason.as_str());
                format!("{base} · last command rejected: {reason}")
            }
            Some(CommandNotice::NotSent(reason)) => format!("{base} · command not sent: {reason}"),
            Some(CommandNotice::MaybeNotSent(reason)) => {
                format!("{base} · command may not have been sent: {reason}")
            }
            None => base,
        }
    }

    pub fn notice(&self) -> Option<&CommandNotice> {
        self.notice.as_ref()
    }

    /// The command to send for a "New thread" submission, with the id its
    /// outcome will be reported under, or `None` if it must not be sent
    /// because there is no connection.
    ///
    /// The title is sent exactly as typed: whether it is valid is the
    /// daemon's decision, and a rejection comes back as
    /// [`CommandOutcome::Rejected`]. Nothing is added to the rows here; the
    /// row appears when the daemon's `thread_created` event arrives.
    /// While disconnected nothing is queued: the status line says the
    /// command was not sent.
    pub fn submit_create_thread(&mut self, title: &str) -> Option<(SubmissionId, WireCommand)> {
        if self.status != ConnectionStatus::Connected {
            self.notice = Some(CommandNotice::NotSent(NOT_CONNECTED.to_owned()));
            return None;
        }
        self.notice = None;
        let id = SubmissionId(self.next_submission);
        self.next_submission += 1;
        self.in_flight.push((id, title.to_owned()));
        Some((
            id,
            WireCommand::CreateThread {
                title: title.to_owned(),
            },
        ))
    }

    /// Record what became of submission `id`, given what the composer holds
    /// now. Returns the submitted title to put back in the composer when the
    /// command did not go through (or may not have) and the composer is empty,
    /// so the user's text is never lost; text typed since is left alone.
    pub fn command_outcome(
        &mut self,
        id: SubmissionId,
        outcome: CommandOutcome,
        composer: &str,
    ) -> Option<String> {
        let title = self
            .in_flight
            .iter()
            .position(|(pending, _)| *pending == id)
            .map(|index| self.in_flight.remove(index).1);
        self.notice = match outcome {
            CommandOutcome::Accepted => {
                self.notice = None;
                return None;
            }
            CommandOutcome::Rejected(reason) => Some(CommandNotice::Rejected(reason)),
            CommandOutcome::NotSent(reason) => Some(CommandNotice::NotSent(reason)),
            CommandOutcome::Unknown(reason) => Some(CommandNotice::MaybeNotSent(reason)),
        };
        title.filter(|title| composer.is_empty() && !title.is_empty())
    }

    pub fn apply(&mut self, message: &ServerMessage) {
        match message {
            ServerMessage::Welcome { reset, .. } => {
                if *reset {
                    // Our rows came from a log the daemon no longer has.
                    self.rows.clear();
                    self.notice = None;
                }
                self.status = ConnectionStatus::Connected;
            }
            ServerMessage::Accepted { .. } => self.notice = None,
            ServerMessage::Rejected { reason, .. } => {
                self.notice = Some(CommandNotice::Rejected(reason.clone()));
            }
            ServerMessage::Error { message } => {
                self.status = ConnectionStatus::Disconnected(message.clone());
            }
            ServerMessage::Event { event, .. } => self.apply_event(event),
        }
    }

    fn apply_event(&mut self, event: &WireEvent) {
        match event {
            WireEvent::ThreadCreated {
                thread_id, title, ..
            } => {
                let row = ThreadRow {
                    id: *thread_id,
                    title: title.clone(),
                };
                match self.rows.binary_search_by_key(thread_id, |r| r.id) {
                    Ok(index) => self.rows[index] = row,
                    Err(index) => self.rows.insert(index, row),
                }
            }
            WireEvent::ThreadRenamed { thread_id, title } => {
                if let Ok(index) = self.rows.binary_search_by_key(thread_id, |r| r.id) {
                    self.rows[index].title.clone_from(title);
                }
            }
        }
    }

    /// A model with `count` threads, for the gallery and tests.
    pub fn fixture(count: u64) -> Self {
        let mut model = Self::default();
        model.apply(&ServerMessage::Welcome {
            protocol_version: oneiric_protocol::PROTOCOL_VERSION,
            log_id: "fixture".into(),
            latest_seq: count,
            reset: false,
        });
        for id in 1..=count {
            model.apply(&ServerMessage::Event {
                seq: id,
                event: WireEvent::ThreadCreated {
                    thread_id: id,
                    title: format!("Thread {id}: refactor the session state machine"),
                    created_at_ms: 0,
                },
            });
        }
        model
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_kinds_are_listed_in_declaration_order() {
        for (index, agent) in AgentKind::ALL.into_iter().enumerate() {
            assert_eq!(agent as usize, index, "{agent:?}");
        }
    }

    #[test]
    fn every_tone_is_listed_once() {
        let tones: Vec<_> = Tone::all().collect();
        for (index, tone) in tones.iter().enumerate() {
            assert!(!tones[..index].contains(tone), "{tone:?}");
        }
        assert_eq!(tones.len(), 9 + AgentKind::ALL.len());
    }

    fn event(seq: u64, event: WireEvent) -> ServerMessage {
        ServerMessage::Event { seq, event }
    }

    #[test]
    fn rows_stay_sorted_and_renames_apply() {
        let mut model = ThreadListModel::default();
        for (seq, id) in [(1, 3), (2, 1), (3, 2)] {
            model.apply(&event(
                seq,
                WireEvent::ThreadCreated {
                    thread_id: id,
                    title: format!("t{id}"),
                    created_at_ms: 0,
                },
            ));
        }
        model.apply(&event(
            4,
            WireEvent::ThreadRenamed {
                thread_id: 2,
                title: "renamed".into(),
            },
        ));
        let titles: Vec<&str> = model.rows().iter().map(|r| r.title.as_str()).collect();
        assert_eq!(titles, ["t1", "renamed", "t3"]);
    }

    #[test]
    fn a_reset_welcome_discards_all_rows() {
        let mut model = ThreadListModel::fixture(3);
        model.apply(&ServerMessage::Welcome {
            protocol_version: oneiric_protocol::PROTOCOL_VERSION,
            log_id: "new-log".into(),
            latest_seq: 0,
            reset: true,
        });
        assert!(model.rows().is_empty());
    }

    #[test]
    fn status_label_tracks_connection_and_rejections() {
        let mut model = ThreadListModel::fixture(2);
        assert_eq!(model.status_label(), "2 threads");
        model.apply(&ServerMessage::Rejected {
            request_id: 1,
            reason: "empty title".into(),
        });
        assert_eq!(
            model.status_label(),
            "2 threads · last command rejected: empty title"
        );
        model.set_status(ConnectionStatus::Disconnected("connection refused".into()));
        assert!(
            model
                .status_label()
                .starts_with("Disconnected: connection refused")
        );
    }

    #[test]
    fn a_rejection_reason_is_shown_once() {
        // The daemon's reason already says it was a rejection.
        let mut model = ThreadListModel::fixture(0);
        model.apply(&ServerMessage::Rejected {
            request_id: 1,
            reason: "command rejected: thread title must not be empty".into(),
        });
        assert_eq!(
            model.status_label(),
            "0 threads · last command rejected: thread title must not be empty"
        );
    }

    #[test]
    fn submitting_while_connected_yields_create_thread_without_judging_the_title() {
        let mut model = ThreadListModel::fixture(0);
        // The daemon decides what a valid title is; the UI sends what was typed.
        for title in ["Fix login", "", "   "] {
            let (_, command) = model.submit_create_thread(title).unwrap();
            assert_eq!(
                command,
                WireCommand::CreateThread {
                    title: title.into()
                }
            );
        }
        // Nothing is shown optimistically: rows come only from daemon events.
        assert!(model.rows().is_empty());
    }

    #[test]
    fn submitting_while_disconnected_is_refused_and_shown() {
        let mut model = ThreadListModel::default();
        model.set_status(ConnectionStatus::Disconnected("connection refused".into()));
        assert_eq!(model.submit_create_thread("Fix login"), None);
        assert_eq!(
            model.status_label(),
            "Disconnected: connection refused · command not sent: not connected to oneiricd"
        );
        // Still connecting counts as not connected.
        let mut model = ThreadListModel::default();
        assert_eq!(model.submit_create_thread("Fix login"), None);
        assert!(
            model
                .status_label()
                .ends_with("command not sent: not connected to oneiricd")
        );
    }

    #[test]
    fn a_command_the_connection_could_not_send_is_shown_until_the_next_reply() {
        let mut model = ThreadListModel::fixture(1);
        let (first, _) = model.submit_create_thread("a").unwrap();
        model.command_outcome(first, CommandOutcome::NotSent("connection lost".into()), "");
        assert_eq!(
            model.status_label(),
            "1 threads · command not sent: connection lost"
        );
        let (second, _) = model.submit_create_thread("b").unwrap();
        model.command_outcome(second, CommandOutcome::Accepted, "");
        assert_eq!(model.status_label(), "1 threads");
    }

    #[test]
    fn submissions_get_distinct_ids() {
        let mut model = ThreadListModel::fixture(0);
        let (a, _) = model.submit_create_thread("a").unwrap();
        let (b, _) = model.submit_create_thread("b").unwrap();
        assert_ne!(a, b);
    }

    #[test]
    fn the_title_comes_back_when_the_command_did_not_go_through() {
        for (outcome, label) in [
            (
                CommandOutcome::NotSent(NOT_CONNECTED.into()),
                "0 threads · command not sent: not connected to oneiricd",
            ),
            (
                CommandOutcome::Unknown("connection reset".into()),
                "0 threads · command may not have been sent: connection reset",
            ),
            (
                CommandOutcome::Rejected("title too long".into()),
                "0 threads · last command rejected: title too long",
            ),
        ] {
            let mut model = ThreadListModel::fixture(0);
            let (id, _) = model.submit_create_thread("Fix login").unwrap();
            // The view cleared the composer when it handed the command over.
            assert_eq!(
                model.command_outcome(id, outcome.clone(), ""),
                Some("Fix login".to_owned()),
                "{outcome:?}"
            );
            assert_eq!(model.status_label(), label);
        }
    }

    #[test]
    fn an_accepted_title_does_not_come_back() {
        let mut model = ThreadListModel::fixture(0);
        let (id, _) = model.submit_create_thread("Fix login").unwrap();
        assert_eq!(
            model.command_outcome(id, CommandOutcome::Accepted, ""),
            None
        );
        assert_eq!(model.status_label(), "0 threads");
    }

    #[test]
    fn text_typed_since_is_not_overwritten() {
        let mut model = ThreadListModel::fixture(0);
        let (id, _) = model.submit_create_thread("abc").unwrap();
        let outcome = CommandOutcome::NotSent(NOT_CONNECTED.into());
        assert_eq!(model.command_outcome(id, outcome, "def"), None);
        // The notice still says what happened.
        assert!(
            model
                .status_label()
                .ends_with("command not sent: not connected to oneiricd")
        );
    }

    #[test]
    fn an_outcome_is_used_once() {
        let mut model = ThreadListModel::fixture(0);
        let (id, _) = model.submit_create_thread("abc").unwrap();
        let outcome = CommandOutcome::Unknown("connection reset".into());
        assert!(model.command_outcome(id, outcome.clone(), "").is_some());
        assert_eq!(model.command_outcome(id, outcome, ""), None);
    }

    #[test]
    fn a_new_submission_clears_the_previous_notice() {
        let mut model = ThreadListModel::fixture(1);
        model.apply(&ServerMessage::Rejected {
            request_id: 1,
            reason: "empty title".into(),
        });
        assert!(model.submit_create_thread("ok").is_some());
        assert_eq!(model.status_label(), "1 threads");
    }
}
