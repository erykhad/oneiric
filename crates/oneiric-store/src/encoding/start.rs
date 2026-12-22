//! How what a thread's worktree starts from is stored (the
//! `worktree_requested` event's `start` and the `create_worktree`
//! effect's `from`), since schema 18. Absent, it is the checkout's current commit,
//! as every worktree before schema 18 started. Own types, mapped
//! explicitly, for the same reason as the events'.

use oneiric_core::StartFrom;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "from", rename_all = "snake_case")]
pub(super) enum StoredStart {
    /// Schema 21.
    Commit {
        id: String,
    },
    DefaultBranch,
    BaseBranch {
        name: String,
    },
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
        /// Absent: the default branch.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base: Option<String>,
    },
}

/// `start` as stored: `None` for the current commit, which is left out.
pub(super) fn stored_start(start: &StartFrom) -> Option<StoredStart> {
    match start {
        StartFrom::CurrentCommit => None,
        StartFrom::Commit { id } => Some(StoredStart::Commit { id: id.clone() }),
        StartFrom::DefaultBranch => Some(StoredStart::DefaultBranch),
        StartFrom::BaseBranch { name } => Some(StoredStart::BaseBranch { name: name.clone() }),
        StartFrom::Branch { name } => Some(StoredStart::Branch { name: name.clone() }),
        StartFrom::PullRequest { number, branch } => Some(StoredStart::PullRequest {
            number: *number,
            branch: branch.clone(),
        }),
        StartFrom::Issue {
            number,
            title,
            seed,
            base,
        } => Some(StoredStart::Issue {
            number: *number,
            title: title.clone(),
            seed: *seed,
            base: base.clone(),
        }),
    }
}

/// What a stored `start` (absent: `None`) says the worktree starts from.
pub(super) fn start_of(stored: Option<StoredStart>) -> StartFrom {
    match stored {
        None => StartFrom::CurrentCommit,
        Some(StoredStart::Commit { id }) => StartFrom::Commit { id },
        Some(StoredStart::DefaultBranch) => StartFrom::DefaultBranch,
        Some(StoredStart::BaseBranch { name }) => StartFrom::BaseBranch { name },
        Some(StoredStart::Branch { name }) => StartFrom::Branch { name },
        Some(StoredStart::PullRequest { number, branch }) => {
            StartFrom::PullRequest { number, branch }
        }
        Some(StoredStart::Issue {
            number,
            title,
            seed,
            base,
        }) => StartFrom::Issue {
            number,
            title,
            seed,
            base,
        },
    }
}
