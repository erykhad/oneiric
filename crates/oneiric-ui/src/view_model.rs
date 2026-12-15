//! Plain data the views render. No GPUI types, so tests need no window.

use oneiric_protocol::{ServerMessage, WireEvent};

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

/// State of the thread list, folded from daemon messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadListModel {
    rows: Vec<ThreadRow>,
    status: ConnectionStatus,
    last_rejection: Option<String>,
}

impl Default for ThreadListModel {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            status: ConnectionStatus::Connecting,
            last_rejection: None,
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
        match &self.last_rejection {
            Some(reason) => format!("{base} · last command rejected: {reason}"),
            None => base,
        }
    }

    pub fn apply(&mut self, message: &ServerMessage) {
        match message {
            ServerMessage::Welcome { reset, .. } => {
                if *reset {
                    // Our rows came from a log the daemon no longer has.
                    self.rows.clear();
                    self.last_rejection = None;
                }
                self.status = ConnectionStatus::Connected;
            }
            ServerMessage::Accepted { .. } => self.last_rejection = None,
            ServerMessage::Rejected { reason, .. } => self.last_rejection = Some(reason.clone()),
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
}
