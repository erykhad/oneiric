//! How the thread a child thread was started for (`thread_created`'s
//! `parent`) and who a message is from (`origin` in `turn_started` and
//! `message_queued`) are stored, since schema 19. Absent, the thread was
//! started for no other, and the message is the user's, as all were before.
//! Own types, mapped explicitly, for the same reason as the events'.

use oneiric_core::{ChangesSource, ChildRole, MessageOrigin, Parent, ThreadId};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct StoredParent {
    thread_id: u64,
    #[serde(flatten)]
    role: StoredRole,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "snake_case")]
enum StoredRole {
    Review { source: StoredSource },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum StoredSource {
    Uncommitted,
    Base { branch: String },
    Commit { sha: String },
    Turn { turn: u64 },
}

impl From<&Parent> for StoredParent {
    fn from(parent: &Parent) -> Self {
        Self {
            thread_id: parent.thread_id.get(),
            role: match &parent.role {
                ChildRole::Review { source } => StoredRole::Review {
                    source: source.into(),
                },
            },
        }
    }
}

impl From<StoredParent> for Parent {
    fn from(parent: StoredParent) -> Self {
        Self {
            thread_id: ThreadId::new(parent.thread_id),
            role: match parent.role {
                StoredRole::Review { source } => ChildRole::Review {
                    source: source.into(),
                },
            },
        }
    }
}

impl From<&ChangesSource> for StoredSource {
    fn from(source: &ChangesSource) -> Self {
        match source {
            ChangesSource::Uncommitted => Self::Uncommitted,
            ChangesSource::Base { branch } => Self::Base {
                branch: branch.clone(),
            },
            ChangesSource::Commit { sha } => Self::Commit { sha: sha.clone() },
            ChangesSource::Turn { turn } => Self::Turn { turn: *turn },
        }
    }
}

impl From<StoredSource> for ChangesSource {
    fn from(source: StoredSource) -> Self {
        match source {
            StoredSource::Uncommitted => Self::Uncommitted,
            StoredSource::Base { branch } => Self::Base { branch },
            StoredSource::Commit { sha } => Self::Commit { sha },
            StoredSource::Turn { turn } => Self::Turn { turn },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum StoredOrigin {
    Brief,
    Review { thread_id: u64, title: String },
}

/// `origin` as stored: `None` for the user, which is left out.
pub(super) fn stored_origin(origin: &MessageOrigin) -> Option<StoredOrigin> {
    match origin {
        MessageOrigin::User => None,
        MessageOrigin::Brief => Some(StoredOrigin::Brief),
        MessageOrigin::Review { thread_id, title } => Some(StoredOrigin::Review {
            thread_id: thread_id.get(),
            title: title.clone(),
        }),
    }
}

/// Who a stored `origin` (absent: `None`) says the message is from.
pub(super) fn origin_of(stored: Option<StoredOrigin>) -> MessageOrigin {
    match stored {
        None => MessageOrigin::User,
        Some(StoredOrigin::Brief) => MessageOrigin::Brief,
        Some(StoredOrigin::Review { thread_id, title }) => MessageOrigin::Review {
            thread_id: ThreadId::new(thread_id),
            title,
        },
    }
}
