//! Wire protocol between `oneiricd` and its clients (desktop, iOS, tests).
//!
//! Messages are JSON text frames tagged by `type`. The daemon sends what
//! clients show, as data: the thread list ([`ServerMessage::ThreadList`])
//! and each thread as it changes ([`ServerMessage::ThreadUpserted`]).
//! Clients render rows; they never interpret the daemon's events.
//!
//! Every change carries the sequence number of the event that made it,
//! within an event log, and every log has an id. A client that reconnects
//! sends the log id and the last sequence it saw in [`ClientMessage::Hello`];
//! the daemon sends each thread that changed since, once, as it is now,
//! oldest change first (or the whole list, when that is no larger). The
//! list is most recently changed first, and a client moves each upserted
//! row to the top, so a resumed client ends with the order a fresh one
//! gets.
//! A client that starts fresh gets the whole list. If the resume point does
//! not belong to the daemon's log (another log, or a sequence the log no
//! longer reaches, e.g. after the state was wiped), the daemon answers
//! [`ServerMessage::Welcome`] with `reset: true` and sends the whole list;
//! the client must discard what it had.
//!
//! Every command gets exactly one reply on the connection that sent it:
//! [`ServerMessage::Accepted`], [`ServerMessage::Rejected`] or
//! [`ServerMessage::Failed`]. If the daemon cannot tell whether a command
//! was committed (its engine stopped), it closes the connection instead of
//! replying; the client learns the truth from the log when it resumes.
//!
//! A client that sends [`ClientMessage::WatchSettings`] gets the daemon's
//! settings ([`ServerMessage::Settings`]) at once and again whenever they
//! change, for as long as the connection lasts. It changes one with
//! [`ClientMessage::WriteSetting`], naming the settings version it saw; the
//! daemon edits its settings file, keeping everything else in it as it was,
//! and replies like it replies to a command.
//!
//! Changes are additive within a [`PROTOCOL_VERSION`]; anything else bumps it.
//! Version 1 is unreleased and may still change incompatibly.
//! The JSON Schema from [`json_schema`] is the contract for non-Rust clients
//! and is snapshot-tested, so any change shows up in review.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub mod settings;

pub const PROTOCOL_VERSION: u32 = 1;

/// Messages a client sends to the daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    /// Must be the first message on a connection.
    Hello {
        protocol_version: u32,
        client_name: String,
        /// `None`: live changes only. `Some(0)`: the whole thread list,
        /// then live changes. `Some(n)`: what changed after `n` in the log
        /// named by `log_id`, then live changes.
        resume_after: Option<u64>,
        /// The log `resume_after` refers to, from an earlier `welcome`.
        log_id: Option<String>,
    },
    Command {
        request_id: u64,
        command: WireCommand,
    },
    /// Send the settings now and whenever they change. Sending it again
    /// sends them again.
    WatchSettings,
    /// Set one setting in the daemon's settings file. The reply is
    /// `accepted`, `rejected` (no such setting, a value it cannot take, a
    /// file that changed since `expected_version` or that must be fixed by
    /// hand) or `failed` (the file could not be written).
    WriteSetting {
        request_id: u64,
        /// The setting, as a dotted path (`log.level`).
        key: String,
        value: serde_json::Value,
        /// The `version` of the settings the client saw; `None` writes
        /// whatever the file now holds.
        expected_version: Option<String>,
    },
    /// Remove one setting from the daemon's settings file, so it has its
    /// default (nothing to do if the file does not set it). Replied to as
    /// `write_setting` is.
    ResetSetting {
        request_id: u64,
        key: String,
        expected_version: Option<String>,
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
        /// state; the whole thread list follows.
        reset: bool,
    },
    /// The command was committed (or the setting written).
    Accepted { request_id: u64 },
    /// The command broke a rule (an empty title, an unknown thread) and
    /// nothing was committed, or the setting was refused and the file left
    /// as it was. `reason` is the rule's own message.
    Rejected { request_id: u64, reason: String },
    /// The daemon could not commit the command (its state refused the
    /// write) or write the settings file; nothing changed, and sending it
    /// again may work.
    Failed { request_id: u64, reason: String },
    /// Every thread, as of the event at `seq`, most recently changed
    /// first: it replaces whatever the client shows.
    ThreadList { seq: u64, threads: Vec<WireThread> },
    /// One thread as it is after the event at `seq`, its latest change: its
    /// row, new or not, moves to the top of the list.
    ThreadUpserted { seq: u64, thread: WireThread },
    /// The daemon's settings as they now are, how each stands, and what in
    /// its settings file could not be used (each such setting has its
    /// default, or, when the whole file could not be used, every setting is
    /// as it last was).
    Settings {
        settings: settings::Settings,
        /// Which contents of the settings file these are; a write names it
        /// as its `expected_version`. Empty when there is no file.
        version: String,
        /// Every setting's status: whether the file sets it, what could not
        /// be used for it, and what outranks it.
        status: Vec<settings::SettingStatus>,
        /// What concerns the whole file rather than one setting (it does
        /// not parse, cannot be read, or is not watched), for people.
        problems: Vec<String>,
    },
    /// The connection is about to close; the client should reconnect and resume.
    Error { message: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WireCommand {
    CreateThread { title: String },
    RenameThread { thread_id: u64, title: String },
}

/// A thread as clients show it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireThread {
    pub thread_id: u64,
    pub title: String,
    pub created_at_ms: u64,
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
}
