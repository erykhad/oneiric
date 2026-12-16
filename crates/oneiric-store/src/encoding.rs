//! The event log's format on disk. It belongs to the store, not to the
//! domain types: renaming a field in `oneiric_core::Event` must not change
//! what existing databases hold, so every event is mapped to and from this
//! format explicitly, and each variant's JSON is pinned by a test.
//!
//! A change here is a migration: databases written by earlier builds must
//! still read (or the schema version is bumped and the update path
//! restores the snapshot instead of migrating down).

use oneiric_core::{Event, ThreadId, Timestamp};
use serde::{Deserialize, Serialize};

/// An event as stored in the `payload` column.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Stored {
    ThreadCreated {
        thread_id: u64,
        title: String,
        /// Milliseconds since the Unix epoch.
        created_at: u64,
    },
    ThreadRenamed {
        thread_id: u64,
        title: String,
    },
}

pub(crate) fn encode(event: &Event) -> Result<String, serde_json::Error> {
    let stored = match event {
        Event::ThreadCreated {
            thread_id,
            title,
            created_at,
        } => Stored::ThreadCreated {
            thread_id: thread_id.get(),
            title: title.clone(),
            created_at: created_at.as_millis(),
        },
        Event::ThreadRenamed { thread_id, title } => Stored::ThreadRenamed {
            thread_id: thread_id.get(),
            title: title.clone(),
        },
    };
    serde_json::to_string(&stored)
}

pub(crate) fn decode(payload: &str) -> Result<Event, serde_json::Error> {
    Ok(match serde_json::from_str(payload)? {
        Stored::ThreadCreated {
            thread_id,
            title,
            created_at,
        } => Event::ThreadCreated {
            thread_id: ThreadId::new(thread_id),
            title,
            created_at: Timestamp::from_millis(created_at),
        },
        Stored::ThreadRenamed { thread_id, title } => Event::ThreadRenamed {
            thread_id: ThreadId::new(thread_id),
            title,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every event variant and exactly the JSON it is stored as. A failure
    /// here means existing databases would no longer read.
    fn pinned() -> Vec<(Event, &'static str)> {
        vec![
            (
                Event::ThreadCreated {
                    thread_id: ThreadId::new(1),
                    title: "Fix login".into(),
                    created_at: Timestamp::from_millis(1_000),
                },
                r#"{"type":"thread_created","thread_id":1,"title":"Fix login","created_at":1000}"#,
            ),
            (
                Event::ThreadRenamed {
                    thread_id: ThreadId::new(3),
                    title: "t".into(),
                },
                r#"{"type":"thread_renamed","thread_id":3,"title":"t"}"#,
            ),
        ]
    }

    #[test]
    fn every_event_is_stored_as_pinned() {
        for (event, json) in pinned() {
            assert_eq!(encode(&event).unwrap(), json);
            assert_eq!(decode(json).unwrap(), event);
        }
    }

    /// Keeps `pinned` complete: adding an event variant fails to compile
    /// here until it gets a pinned row.
    #[test]
    fn every_variant_is_pinned() {
        for (event, _) in pinned() {
            match event {
                Event::ThreadCreated { .. } | Event::ThreadRenamed { .. } => {}
            }
        }
        assert_eq!(pinned().len(), 2);
    }
}
