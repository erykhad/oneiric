//! The one place domain types meet wire types: commands arrive as
//! [`WireCommand`], and what clients show leaves as [`WireThread`] rows.
//! The protocol crate knows nothing of the domain, and the domain nothing
//! of the protocol.

use oneiric_core::{Command, Thread, ThreadId};
use oneiric_engine::Change;
use oneiric_protocol::{ServerMessage, WireCommand, WireThread};

pub(crate) fn command(command: WireCommand) -> Command {
    match command {
        WireCommand::CreateThread { title } => Command::CreateThread { title },
        WireCommand::RenameThread { thread_id, title } => Command::RenameThread {
            thread_id: ThreadId::new(thread_id),
            title,
        },
    }
}

pub(crate) fn thread(thread: &Thread) -> WireThread {
    WireThread {
        thread_id: thread.id.get(),
        title: thread.title.clone(),
        created_at_ms: thread.created_at.as_millis(),
    }
}

pub(crate) fn change(change: &Change) -> ServerMessage {
    match change {
        Change::List { seq, threads } => ServerMessage::ThreadList {
            seq: *seq,
            threads: threads.iter().map(thread).collect(),
        },
        Change::Upserted { seq, thread: row } => ServerMessage::ThreadUpserted {
            seq: *seq,
            thread: thread(row),
        },
    }
}

#[cfg(test)]
mod tests {
    use oneiric_core::Timestamp;

    use super::*;

    #[test]
    fn a_thread_leaves_as_its_row() {
        let row = Thread {
            id: ThreadId::new(2),
            title: "t".into(),
            created_at: Timestamp::from_millis(5),
        };
        assert_eq!(
            change(&Change::Upserted {
                seq: 9,
                thread: row
            }),
            ServerMessage::ThreadUpserted {
                seq: 9,
                thread: WireThread {
                    thread_id: 2,
                    title: "t".into(),
                    created_at_ms: 5,
                },
            }
        );
    }

    #[test]
    fn commands_arrive_as_domain_commands() {
        assert_eq!(
            command(WireCommand::RenameThread {
                thread_id: 3,
                title: "x".into()
            }),
            Command::RenameThread {
                thread_id: ThreadId::new(3),
                title: "x".into()
            }
        );
    }
}
