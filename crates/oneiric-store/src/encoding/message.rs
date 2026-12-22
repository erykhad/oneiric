//! How what the user attached to a message is stored (schema 19), in
//! `turn_started`, `message_queued` and the `run_turn` effect. Own types,
//! mapped explicitly, for the same reason as the events'.

use oneiric_core::{Attachment, IssueRef};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum StoredAttachment {
    File { path: String },
    Image { path: String },
    Issue { number: u64, title: String },
    PullRequest { number: u64, title: String },
}

pub(super) fn stored_attachments(attachments: &[Attachment]) -> Vec<StoredAttachment> {
    attachments
        .iter()
        .map(|attachment| match attachment {
            Attachment::File { path } => StoredAttachment::File { path: path.clone() },
            Attachment::Image { path } => StoredAttachment::Image { path: path.clone() },
            Attachment::Issue(IssueRef { number, title }) => StoredAttachment::Issue {
                number: *number,
                title: title.clone(),
            },
            Attachment::PullRequest(IssueRef { number, title }) => StoredAttachment::PullRequest {
                number: *number,
                title: title.clone(),
            },
        })
        .collect()
}

pub(super) fn attachments_of(stored: Vec<StoredAttachment>) -> Vec<Attachment> {
    stored
        .into_iter()
        .map(|attachment| match attachment {
            StoredAttachment::File { path } => Attachment::File { path },
            StoredAttachment::Image { path } => Attachment::Image { path },
            StoredAttachment::Issue { number, title } => {
                Attachment::Issue(IssueRef { number, title })
            }
            StoredAttachment::PullRequest { number, title } => {
                Attachment::PullRequest(IssueRef { number, title })
            }
        })
        .collect()
}
