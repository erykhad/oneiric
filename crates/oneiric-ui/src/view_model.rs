//! Plain data the views render. No GPUI types, so tests need no window.

use oneiric_protocol::{WireCommand, WireThread};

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
    /// The daemon answered `failed`: it could not commit the command.
    Failed(String),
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
    /// The daemon answered `failed`: nothing was committed.
    Failed(String),
    /// The command never reached the daemon.
    NotSent(String),
    /// The command was sent, but the connection was lost before the reply.
    Unknown(String),
}

/// Why a submission made while not connected was refused.
pub const NOT_CONNECTED: &str = "not connected to oneiricd";

/// State of the thread list: the connection's status, the rows the daemon
/// sends, and what became of this UI's commands.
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
                format!("{base} · last command rejected: {reason}")
            }
            Some(CommandNotice::Failed(reason)) => {
                format!("{base} · last command failed: {reason}")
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
            CommandOutcome::Failed(reason) => Some(CommandNotice::Failed(reason)),
            CommandOutcome::NotSent(reason) => Some(CommandNotice::NotSent(reason)),
            CommandOutcome::Unknown(reason) => Some(CommandNotice::MaybeNotSent(reason)),
        };
        title.filter(|title| composer.is_empty() && !title.is_empty())
    }

    /// The connection is up. With `reset` the daemon could not resume from
    /// where these rows came from (a log it no longer has): they are
    /// dropped, and the log follows from its start.
    pub fn connected(&mut self, reset: bool) {
        if reset {
            self.rows.clear();
            self.notice = None;
        }
        self.status = ConnectionStatus::Connected;
    }

    /// Show `threads`, in the daemon's order, replacing every row.
    pub fn show_threads(&mut self, threads: &[WireThread]) {
        self.rows = threads.iter().map(row).collect();
    }

    /// Replace the row with `thread`'s id, or add it at the end: the daemon
    /// decides what a thread looks like and in which order new ones come.
    pub fn upsert(&mut self, thread: &WireThread) {
        match self.rows.iter_mut().find(|r| r.id == thread.id) {
            Some(existing) => *existing = row(thread),
            None => self.rows.push(row(thread)),
        }
    }

    /// A model with `count` threads, for the gallery and tests.
    pub fn fixture(count: u64) -> Self {
        let mut model = Self::default();
        model.connected(false);
        let threads: Vec<WireThread> = (1..=count)
            .map(|id| WireThread {
                id,
                title: format!("Thread {id}: refactor the session state machine"),
                created_at_ms: 0,
            })
            .collect();
        model.show_threads(&threads);
        model
    }
}

fn row(thread: &WireThread) -> ThreadRow {
    ThreadRow {
        id: thread.id,
        title: thread.title.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thread(id: u64, title: &str) -> WireThread {
        WireThread {
            id,
            title: title.into(),
            created_at_ms: 0,
        }
    }

    fn titles(model: &ThreadListModel) -> Vec<&str> {
        model.rows().iter().map(|r| r.title.as_str()).collect()
    }

    /// Rows keep the daemon's order: a known id is replaced in place, a new
    /// one goes at the end.
    #[test]
    fn upserts_replace_known_rows_and_add_new_ones_at_the_end() {
        let mut model = ThreadListModel::default();
        model.show_threads(&[thread(1, "t1"), thread(2, "t2")]);
        model.upsert(&thread(2, "renamed"));
        model.upsert(&thread(3, "t3"));
        assert_eq!(titles(&model), ["t1", "renamed", "t3"]);
    }

    #[test]
    fn a_thread_list_replaces_every_row() {
        let mut model = ThreadListModel::fixture(3);
        model.show_threads(&[thread(7, "only")]);
        assert_eq!(titles(&model), ["only"]);
    }

    #[test]
    fn a_reset_discards_all_rows() {
        let mut model = ThreadListModel::fixture(3);
        model.connected(false);
        assert_eq!(model.rows().len(), 3, "a resume keeps the rows");
        model.connected(true);
        assert!(model.rows().is_empty());
        assert_eq!(model.status(), &ConnectionStatus::Connected);
    }

    #[test]
    fn status_label_tracks_connection_and_rejections() {
        let mut model = ThreadListModel::fixture(2);
        assert_eq!(model.status_label(), "2 threads");
        let (id, _) = model.submit_create_thread(" ").unwrap();
        model.command_outcome(id, CommandOutcome::Rejected("empty title".into()), "");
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

    /// A failed command was not committed: the title goes back, and the
    /// status line says it failed rather than that it was refused.
    #[test]
    fn a_failed_command_says_so_and_keeps_the_title() {
        let mut model = ThreadListModel::fixture(0);
        let (id, _) = model.submit_create_thread("Fix login").unwrap();
        let restored = model.command_outcome(id, CommandOutcome::Failed("disk full".into()), "");
        assert_eq!(restored.as_deref(), Some("Fix login"));
        assert_eq!(
            model.status_label(),
            "0 threads · last command failed: disk full"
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
        let (id, _) = model.submit_create_thread(" ").unwrap();
        model.command_outcome(id, CommandOutcome::Rejected("empty title".into()), "");
        assert!(model.submit_create_thread("ok").is_some());
        assert_eq!(model.status_label(), "1 threads");
    }
}
