//! Wire protocol between `oneiricd` and its clients (desktop, iOS, tests).
//!
//! Messages are JSON text frames tagged by `type`. Every event carries a
//! sequence number within an event log, and every log has an id. A client
//! that reconnects sends the log id and the last sequence it saw in
//! [`ClientMessage::Hello`]; the daemon replays everything after it. If the
//! resume point does not belong to the daemon's log (another log, or a
//! sequence the log no longer reaches, e.g. after the state was wiped), the
//! daemon answers [`ServerMessage::Welcome`] with `reset: true` and replays the
//! whole log; the client must discard what it had.
//!
//! Every command gets exactly one reply on the connection that sent it:
//! [`ServerMessage::Accepted`], [`ServerMessage::Rejected`] or
//! [`ServerMessage::Failed`]. If the daemon cannot tell whether a command
//! was committed (its engine stopped), it closes the connection instead of
//! replying; the client learns the truth from the log when it resumes.
//!
//! Changes are additive within a [`PROTOCOL_VERSION`]; anything else bumps it.
//! Version 1 is unreleased and may still change incompatibly.
//! The JSON Schema from [`json_schema`] is the contract for non-Rust clients
//! and is snapshot-tested, so any change shows up in review.

use oneiric_core::{Command, Event, ThreadId, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u32 = 1;

/// Messages a client sends to the daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    /// Must be the first message on a connection.
    Hello {
        protocol_version: u32,
        client_name: String,
        /// `None`: live events only. `Some(0)`: the whole log, then live.
        /// `Some(n)`: events after `n` in the log named by `log_id`.
        resume_after: Option<u64>,
        /// The log `resume_after` refers to, from an earlier `welcome`.
        log_id: Option<String>,
    },
    Command {
        request_id: u64,
        command: WireCommand,
    },
}

/// Messages the daemon sends to a client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    Welcome {
        protocol_version: u32,
        /// Identity of the daemon's event log.
        log_id: String,
        latest_seq: u64,
        /// The client's resume point did not belong to this log. Discard all
        /// state; the daemon replays the log from the start.
        reset: bool,
    },
    /// The command was committed.
    Accepted {
        request_id: u64,
    },
    /// The command broke a rule (an empty title, an unknown thread) and
    /// nothing was committed. `reason` is the rule's own message.
    Rejected {
        request_id: u64,
        reason: String,
    },
    /// The daemon could not commit the command (its state refused the
    /// write); nothing was committed, and sending it again may work.
    Failed {
        request_id: u64,
        reason: String,
    },
    Event {
        seq: u64,
        event: WireEvent,
    },
    /// The connection is about to close; the client should reconnect and resume.
    Error {
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WireCommand {
    CreateThread { title: String },
    RenameThread { thread_id: u64, title: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WireEvent {
    ThreadCreated {
        thread_id: u64,
        title: String,
        created_at_ms: u64,
    },
    ThreadRenamed {
        thread_id: u64,
        title: String,
    },
}

impl From<WireCommand> for Command {
    fn from(command: WireCommand) -> Self {
        match command {
            WireCommand::CreateThread { title } => Command::CreateThread { title },
            WireCommand::RenameThread { thread_id, title } => Command::RenameThread {
                thread_id: ThreadId::new(thread_id),
                title,
            },
        }
    }
}

impl From<&Event> for WireEvent {
    fn from(event: &Event) -> Self {
        match event {
            Event::ThreadCreated {
                thread_id,
                title,
                created_at,
            } => WireEvent::ThreadCreated {
                thread_id: thread_id.get(),
                title: title.clone(),
                created_at_ms: created_at.as_millis(),
            },
            Event::ThreadRenamed { thread_id, title } => WireEvent::ThreadRenamed {
                thread_id: thread_id.get(),
                title: title.clone(),
            },
        }
    }
}

impl From<WireEvent> for Event {
    fn from(event: WireEvent) -> Self {
        match event {
            WireEvent::ThreadCreated {
                thread_id,
                title,
                created_at_ms,
            } => Event::ThreadCreated {
                thread_id: ThreadId::new(thread_id),
                title,
                created_at: Timestamp::from_millis(created_at_ms),
            },
            WireEvent::ThreadRenamed { thread_id, title } => Event::ThreadRenamed {
                thread_id: ThreadId::new(thread_id),
                title,
            },
        }
    }
}

/// JSON Schema for both message directions, the contract for non-Rust clients.
pub fn json_schema() -> serde_json::Value {
    serde_json::json!({
        "protocol_version": PROTOCOL_VERSION,
        "client_message": schemars::schema_for!(ClientMessage),
        "server_message": schemars::schema_for!(ServerMessage),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_matches_snapshot() {
        // Key order depends on whether serde_json's `preserve_order` feature is
        // unified in (GPUI dependencies enable it), so sort for a stable snapshot.
        insta::with_settings!({ sort_maps => true }, {
            insta::assert_json_snapshot!("protocol_schema", json_schema());
        });
    }

    #[test]
    fn hello_wire_format_is_stable() {
        let hello = ClientMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_name: "test".into(),
            resume_after: Some(4),
            log_id: Some("abc".into()),
        };
        assert_eq!(
            serde_json::to_string(&hello).unwrap(),
            r#"{"type":"hello","protocol_version":1,"client_name":"test","resume_after":4,"log_id":"abc"}"#
        );
    }

    #[test]
    fn events_convert_both_ways() {
        let event = Event::ThreadCreated {
            thread_id: ThreadId::new(2),
            title: "t".into(),
            created_at: Timestamp::from_millis(5),
        };
        assert_eq!(Event::from(WireEvent::from(&event)), event);
    }
}
