//! The event log's format on disk. It belongs to the store, not to the
//! domain types: renaming a field in `oneiric_core::Event` must not change
//! what existing databases hold, so every event is mapped to and from this
//! format explicitly, and each variant's JSON is pinned by a test.
//!
//! Effects in the outbox are mapped the same way ([`encode_effect`],
//! [`decode_effect`]). Adding an `Effect` variant bumps `SCHEMA_VERSION`:
//! an older build cannot decode the new variant and would leave such a
//! pending effect unreported, so it must refuse the database
//! (`StoreError::NewerSchema`) and let the updater restore its snapshot.
//!
//! A change here is a migration: databases written by earlier builds must
//! still read (or the schema version is bumped and the update path
//! restores the snapshot instead of migrating down).

use oneiric_core::{Effect, Event, ProjectId, ProjectRoot, ThreadId, Timestamp};
use serde::{Deserialize, Serialize};

/// An event as stored in the `payload` column.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Stored {
    ProjectCreated {
        project_id: u64,
        name: String,
        root: String,
        /// Milliseconds since the Unix epoch.
        created_at: u64,
    },
    ProjectRenamed {
        project_id: u64,
        name: String,
    },
    ThreadCreated {
        thread_id: u64,
        /// Absent for a thread in no project, and in every log written
        /// before projects existed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project_id: Option<u64>,
        title: String,
        /// Milliseconds since the Unix epoch.
        created_at: u64,
    },
    ThreadRenamed {
        thread_id: u64,
        title: String,
    },
    ProjectArchived {
        project_id: u64,
        /// Milliseconds since the Unix epoch.
        archived_at: u64,
    },
    ProjectUnarchived {
        project_id: u64,
    },
    ThreadArchived {
        thread_id: u64,
        /// Milliseconds since the Unix epoch.
        archived_at: u64,
    },
    ThreadUnarchived {
        thread_id: u64,
    },
    ProjectDeleted {
        project_id: u64,
    },
    ThreadDeleted {
        thread_id: u64,
    },
}

pub(crate) fn encode(event: &Event) -> Result<String, serde_json::Error> {
    let stored = match event {
        Event::ProjectCreated {
            project_id,
            name,
            root,
            created_at,
        } => Stored::ProjectCreated {
            project_id: project_id.get(),
            name: name.clone(),
            root: root.as_str().to_owned(),
            created_at: created_at.as_millis(),
        },
        Event::ProjectRenamed { project_id, name } => Stored::ProjectRenamed {
            project_id: project_id.get(),
            name: name.clone(),
        },
        Event::ThreadCreated {
            thread_id,
            project_id,
            title,
            created_at,
        } => Stored::ThreadCreated {
            thread_id: thread_id.get(),
            project_id: project_id.map(ProjectId::get),
            title: title.clone(),
            created_at: created_at.as_millis(),
        },
        Event::ThreadRenamed { thread_id, title } => Stored::ThreadRenamed {
            thread_id: thread_id.get(),
            title: title.clone(),
        },
        Event::ProjectArchived {
            project_id,
            archived_at,
        } => Stored::ProjectArchived {
            project_id: project_id.get(),
            archived_at: archived_at.as_millis(),
        },
        Event::ProjectUnarchived { project_id } => Stored::ProjectUnarchived {
            project_id: project_id.get(),
        },
        Event::ThreadArchived {
            thread_id,
            archived_at,
        } => Stored::ThreadArchived {
            thread_id: thread_id.get(),
            archived_at: archived_at.as_millis(),
        },
        Event::ThreadUnarchived { thread_id } => Stored::ThreadUnarchived {
            thread_id: thread_id.get(),
        },
        Event::ProjectDeleted { project_id } => Stored::ProjectDeleted {
            project_id: project_id.get(),
        },
        Event::ThreadDeleted { thread_id } => Stored::ThreadDeleted {
            thread_id: thread_id.get(),
        },
    };
    serde_json::to_string(&stored)
}

pub(crate) fn decode(payload: &str) -> Result<Event, serde_json::Error> {
    Ok(match serde_json::from_str(payload)? {
        Stored::ProjectCreated {
            project_id,
            name,
            root,
            created_at,
        } => Event::ProjectCreated {
            project_id: ProjectId::new(project_id),
            name,
            root: ProjectRoot::from_stored(root),
            created_at: Timestamp::from_millis(created_at),
        },
        Stored::ProjectRenamed { project_id, name } => Event::ProjectRenamed {
            project_id: ProjectId::new(project_id),
            name,
        },
        Stored::ThreadCreated {
            thread_id,
            project_id,
            title,
            created_at,
        } => Event::ThreadCreated {
            thread_id: ThreadId::new(thread_id),
            project_id: project_id.map(ProjectId::new),
            title,
            created_at: Timestamp::from_millis(created_at),
        },
        Stored::ThreadRenamed { thread_id, title } => Event::ThreadRenamed {
            thread_id: ThreadId::new(thread_id),
            title,
        },
        Stored::ProjectArchived {
            project_id,
            archived_at,
        } => Event::ProjectArchived {
            project_id: ProjectId::new(project_id),
            archived_at: Timestamp::from_millis(archived_at),
        },
        Stored::ProjectUnarchived { project_id } => Event::ProjectUnarchived {
            project_id: ProjectId::new(project_id),
        },
        Stored::ThreadArchived {
            thread_id,
            archived_at,
        } => Event::ThreadArchived {
            thread_id: ThreadId::new(thread_id),
            archived_at: Timestamp::from_millis(archived_at),
        },
        Stored::ThreadUnarchived { thread_id } => Event::ThreadUnarchived {
            thread_id: ThreadId::new(thread_id),
        },
        Stored::ProjectDeleted { project_id } => Event::ProjectDeleted {
            project_id: ProjectId::new(project_id),
        },
        Stored::ThreadDeleted { thread_id } => Event::ThreadDeleted {
            thread_id: ThreadId::new(thread_id),
        },
    })
}

/// An effect as stored in the outbox's `payload` column. A release build
/// has no effect yet (see [`Effect`]).
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum StoredEffect {
    /// Test only and temporary, as [`Effect::Probe`].
    #[cfg(feature = "test-support")]
    Probe { thread_id: u64 },
}

pub(crate) fn encode_effect(effect: &Effect) -> Result<String, serde_json::Error> {
    match *effect {
        #[cfg(feature = "test-support")]
        Effect::Probe { thread_id } => serde_json::to_string(&StoredEffect::Probe {
            thread_id: thread_id.get(),
        }),
    }
}

pub(crate) fn decode_effect(payload: &str) -> Result<Effect, serde_json::Error> {
    let stored: StoredEffect = serde_json::from_str(payload)?;
    match stored {
        #[cfg(feature = "test-support")]
        StoredEffect::Probe { thread_id } => Ok(Effect::Probe {
            thread_id: ThreadId::new(thread_id),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every event variant and exactly the JSON it is stored as. A failure
    /// here means existing databases would no longer read.
    fn pinned() -> Vec<(Event, &'static str)> {
        vec![
            (
                Event::ProjectCreated {
                    project_id: ProjectId::new(2),
                    name: "oneiric".into(),
                    root: ProjectRoot::from_stored("C:\\work\\oneiric".into()),
                    created_at: Timestamp::from_millis(1_000),
                },
                r#"{"type":"project_created","project_id":2,"name":"oneiric","root":"C:\\work\\oneiric","created_at":1000}"#,
            ),
            (
                Event::ProjectRenamed {
                    project_id: ProjectId::new(2),
                    name: "app".into(),
                },
                r#"{"type":"project_renamed","project_id":2,"name":"app"}"#,
            ),
            (
                Event::ThreadCreated {
                    thread_id: ThreadId::new(1),
                    project_id: None,
                    title: "Fix login".into(),
                    created_at: Timestamp::from_millis(1_000),
                },
                r#"{"type":"thread_created","thread_id":1,"title":"Fix login","created_at":1000}"#,
            ),
            (
                Event::ThreadCreated {
                    thread_id: ThreadId::new(4),
                    project_id: Some(ProjectId::new(2)),
                    title: "Fix login".into(),
                    created_at: Timestamp::from_millis(1_000),
                },
                r#"{"type":"thread_created","thread_id":4,"project_id":2,"title":"Fix login","created_at":1000}"#,
            ),
            (
                Event::ThreadRenamed {
                    thread_id: ThreadId::new(3),
                    title: "t".into(),
                },
                r#"{"type":"thread_renamed","thread_id":3,"title":"t"}"#,
            ),
            (
                Event::ProjectArchived {
                    project_id: ProjectId::new(2),
                    archived_at: Timestamp::from_millis(2_000),
                },
                r#"{"type":"project_archived","project_id":2,"archived_at":2000}"#,
            ),
            (
                Event::ProjectUnarchived {
                    project_id: ProjectId::new(2),
                },
                r#"{"type":"project_unarchived","project_id":2}"#,
            ),
            (
                Event::ThreadArchived {
                    thread_id: ThreadId::new(3),
                    archived_at: Timestamp::from_millis(2_000),
                },
                r#"{"type":"thread_archived","thread_id":3,"archived_at":2000}"#,
            ),
            (
                Event::ThreadUnarchived {
                    thread_id: ThreadId::new(3),
                },
                r#"{"type":"thread_unarchived","thread_id":3}"#,
            ),
            (
                Event::ProjectDeleted {
                    project_id: ProjectId::new(2),
                },
                r#"{"type":"project_deleted","project_id":2}"#,
            ),
            (
                Event::ThreadDeleted {
                    thread_id: ThreadId::new(3),
                },
                r#"{"type":"thread_deleted","thread_id":3}"#,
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
                Event::ProjectCreated { .. }
                | Event::ProjectRenamed { .. }
                | Event::ThreadCreated { .. }
                | Event::ThreadRenamed { .. }
                | Event::ProjectArchived { .. }
                | Event::ProjectUnarchived { .. }
                | Event::ThreadArchived { .. }
                | Event::ThreadUnarchived { .. }
                | Event::ProjectDeleted { .. }
                | Event::ThreadDeleted { .. } => {}
            }
        }
        assert_eq!(pinned().len(), 11);
    }

    /// Every effect variant and exactly the JSON it is stored as, as
    /// [`pinned`] is for events. A failure here means pending effects in
    /// existing databases would no longer read.
    #[test]
    fn every_effect_is_stored_as_pinned() {
        let pinned = [(
            Effect::Probe {
                thread_id: ThreadId::new(3),
            },
            r#"{"type":"probe","thread_id":3}"#,
        )];
        for (effect, json) in pinned {
            // A new variant fails to compile here: pin its format, and bump
            // SCHEMA_VERSION so older builds refuse a log that holds it.
            match effect {
                Effect::Probe { .. } => {}
            }
            assert_eq!(encode_effect(&effect).unwrap(), json);
            assert_eq!(decode_effect(json).unwrap(), effect);
        }
    }
}
