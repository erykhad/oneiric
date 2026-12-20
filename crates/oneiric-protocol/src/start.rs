//! What a thread's own worktree starts from (ADR 0019), and the branches,
//! pull requests and issues a client offers to start from.
//!
//! A client asks with `find_start_points` as the user types; the daemon
//! lists branches from git and open pull requests and issues through the
//! user's `gh`, and names the branch each would work on, so the client
//! only shows it.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// What a thread's worktree starts from (`create_thread_in_worktree`'s
/// `start`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "from", rename_all = "snake_case")]
pub enum WireStartFrom {
    /// The project folder's current commit, on a new branch.
    CurrentCommit,
    /// The default branch's latest commit, fetched from `origin` first,
    /// on a new branch (the current commit when there is no `origin`).
    DefaultBranch,
    /// The existing branch `name`, checked out as it is: the local one,
    /// else `origin`'s, which it then tracks.
    Branch { name: String },
    /// Open pull request `number`, whose head is `origin`'s branch
    /// `branch`: fetched and checked out tracking it, so a push updates
    /// the pull request.
    PullRequest { number: u64, branch: String },
    /// Issue `number`, titled `title`: as `default_branch`, on a new
    /// branch named after it. With `seed`, the issue (read through `gh`)
    /// goes before the first message the user sends (the row's `seed`
    /// until then).
    Issue {
        number: u64,
        title: String,
        #[serde(default)]
        seed: bool,
    },
}

/// What a `find_start_points` lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireStartKind {
    Branch,
    PullRequest,
    Issue,
}

/// Something a thread's worktree can start from, found by a
/// `find_start_points`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireStartPoint {
    /// A branch to check out: local, or only `origin`'s.
    Branch { name: String, local: bool },
    /// An open pull request; its head branch `branch` is checked out.
    /// One `from_fork` has its head in a fork, which cannot be checked
    /// out yet.
    PullRequest {
        number: u64,
        title: String,
        branch: String,
        from_fork: bool,
    },
    /// An open issue, and the new branch a thread started from it works
    /// on.
    Issue {
        number: u64,
        title: String,
        branch: String,
    },
}
