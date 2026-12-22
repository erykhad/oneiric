//! The selected thread's queue as the composer shows it: messages sent
//! while a turn ran, which the daemon sends when the turn completes (as
//! Zed's agent panel lists its queued messages over the message editor).
//! The daemon keeps the queue and decides when each goes; this only words
//! it.

use oneiric_protocol::WireQueuedMessage;

use crate::view_model::composer;

/// The composer's placeholder while the thread runs a turn, as the design
/// words it: what is typed then is queued.
pub const QUEUE_PLACEHOLDER: &str = "Queue a message — it\u{2019}s sent when Claude finishes…";

/// The queue over the selected thread's composer: a title ("2 Queued
/// Messages", as Zed's), whether it waits for the user, and its messages
/// in the order they go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueList {
    pub title: String,
    /// The last turn did not complete, or was stopped: nothing goes until
    /// the user sends a message (or Send Now on one of these).
    pub paused: bool,
    pub entries: Vec<QueueEntry>,
}

/// One queued message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueEntry {
    pub id: u64,
    pub text: String,
    /// It is on its way (Send Now): it can no longer be changed.
    pub sending: bool,
}

impl QueueList {
    /// The list for a thread's `queue`, or nothing while it is empty.
    pub(super) fn of(queue: &[WireQueuedMessage], paused: bool) -> Option<Self> {
        if queue.is_empty() {
            return None;
        }
        let count = queue.len();
        let title = if count == 1 {
            "1 Queued Message".to_owned()
        } else {
            format!("{count} Queued Messages")
        };
        Some(Self {
            title,
            paused,
            entries: queue
                .iter()
                .map(|message| QueueEntry {
                    id: message.message_id,
                    // One line in the list; the whole text when edited.
                    text: if message.text.trim().is_empty() {
                        message
                            .attachments
                            .iter()
                            .map(|what| composer::chip(0, what).label)
                            .collect::<Vec<_>>()
                            .join(", ")
                    } else {
                        message.text.clone()
                    },
                    sending: message.sending,
                })
                .collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queued(id: u64, text: &str, sending: bool) -> WireQueuedMessage {
        WireQueuedMessage {
            attachments: Vec::new(),
            message_id: id,
            text: text.into(),
            sending,
        }
    }

    #[test]
    fn the_queue_is_titled_with_its_count_as_zeds_is() {
        assert_eq!(QueueList::of(&[], false), None);
        let one = QueueList::of(&[queued(3, "a", false)], true).unwrap();
        assert_eq!(one.title, "1 Queued Message");
        assert!(one.paused);
        let two = QueueList::of(&[queued(3, "a", true), queued(4, "b", false)], false).unwrap();
        assert_eq!(two.title, "2 Queued Messages");
        assert_eq!(
            two.entries,
            [
                QueueEntry {
                    id: 3,
                    text: "a".into(),
                    sending: true,
                },
                QueueEntry {
                    id: 4,
                    text: "b".into(),
                    sending: false,
                },
            ]
        );
    }
}
