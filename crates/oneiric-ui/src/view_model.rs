//! Plain data the views render. No GPUI types, so tests need no window.

use oneiric_protocol::{ServerMessage, WireCommand, WireEvent};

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
}

impl Default for ThreadListModel {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            status: ConnectionStatus::Connecting,
            notice: None,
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
            None => base,
        }
    }

    pub fn notice(&self) -> Option<&CommandNotice> {
        self.notice.as_ref()
    }

    /// The command to send for a "New thread" submission, or `None` if it
    /// must not be sent because there is no connection.
    ///
    /// The title is sent exactly as typed: whether it is valid is the
    /// daemon's decision, and a rejection comes back as
    /// [`ServerMessage::Rejected`]. Nothing is added to the rows here; the
    /// row appears when the daemon's `thread_created` event arrives.
    /// While disconnected nothing is queued: the status line says the
    /// command was not sent.
    pub fn submit_create_thread(&mut self, title: &str) -> Option<WireCommand> {
        if self.status != ConnectionStatus::Connected {
            self.notice = Some(CommandNotice::NotSent(NOT_CONNECTED.to_owned()));
            return None;
        }
        self.notice = None;
        Some(WireCommand::CreateThread {
            title: title.to_owned(),
        })
    }

    /// The connection could not deliver a command (it dropped in between).
    pub fn command_not_sent(&mut self, reason: String) {
        self.notice = Some(CommandNotice::NotSent(reason));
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
    fn submitting_while_connected_yields_create_thread_without_judging_the_title() {
        let mut model = ThreadListModel::fixture(0);
        // The daemon decides what a valid title is; the UI sends what was typed.
        for title in ["Fix login", "", "   "] {
            assert_eq!(
                model.submit_create_thread(title),
                Some(WireCommand::CreateThread {
                    title: title.into()
                })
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
        model.command_not_sent("connection lost".into());
        assert_eq!(
            model.status_label(),
            "1 threads · command not sent: connection lost"
        );
        model.apply(&ServerMessage::Accepted { request_id: 3 });
        assert_eq!(model.status_label(), "1 threads");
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
