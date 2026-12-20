//! How what a thread's worktree starts from is stored (the
//! `worktree_requested` event's and the `create_worktree` effect's
//! `start`), since schema 16. Absent, it is the checkout's current commit,
//! as every worktree before schema 16 started. Own types, mapped
//! explicitly, for the same reason as the events'.

use oneiric_core::StartFrom;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "from", rename_all = "snake_case")]
pub(super) enum StoredStart {
    DefaultBranch,
    Branch {
        name: String,
    },
    PullRequest {
        number: u64,
        branch: String,
    },
    Issue {
        number: u64,
        title: String,
        seed: bool,
    },
}

/// `start` as stored: `None` for the current commit, which is left out.
pub(super) fn stored_start(start: &StartFrom) -> Option<StoredStart> {
    match start {
        StartFrom::CurrentCommit => None,
        StartFrom::DefaultBranch => Some(StoredStart::DefaultBranch),
        StartFrom::Branch { name } => Some(StoredStart::Branch { name: name.clone() }),
        StartFrom::PullRequest { number, branch } => Some(StoredStart::PullRequest {
            number: *number,
            branch: branch.clone(),
        }),
        StartFrom::Issue {
            number,
            title,
            seed,
        } => Some(StoredStart::Issue {
            number: *number,
            title: title.clone(),
            seed: *seed,
        }),
    }
}

/// What a stored `start` (absent: `None`) says the worktree starts from.
pub(super) fn start_of(stored: Option<StoredStart>) -> StartFrom {
    match stored {
        None => StartFrom::CurrentCommit,
        Some(StoredStart::DefaultBranch) => StartFrom::DefaultBranch,
        Some(StoredStart::Branch { name }) => StartFrom::Branch { name },
        Some(StoredStart::PullRequest { number, branch }) => {
            StartFrom::PullRequest { number, branch }
        }
        Some(StoredStart::Issue {
            number,
            title,
            seed,
        }) => StartFrom::Issue {
            number,
            title,
            seed,
        },
    }
}
