//! What a thread's own worktree starts from (ADR 0022), and the branches,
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
    /// The latest commit of the branch `name`, on a new branch: `origin`'s
    /// if it has one, fetched first, unless the local one has commits of
    /// its own.
    BaseBranch { name: String },
    /// The existing branch `name`, checked out as it is: the local one,
    /// else `origin`'s, which it then tracks.
    Branch { name: String },
    /// Open pull request `number`, whose head is `origin`'s branch
    /// `branch`: fetched and checked out tracking it, so a push updates
    /// the pull request.
    PullRequest { number: u64, branch: String },
    /// Issue `number`, titled `title`, on a new branch named after it: from
    /// the branch `base`, as `base_branch`, or as `default_branch` when it
    /// is left out. With `seed`, the issue (read through `gh`)
    /// goes before the first message the user sends (the row's `seed`
    /// until then).
    Issue {
        number: u64,
        title: String,
        #[serde(default)]
        seed: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base: Option<String>,
    },
}

/// An issue a thread in its project's own checkout starts from
/// (`create_thread`'s `issue`), as a `find_start_points` listed it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireIssueRef {
    pub number: u64,
    pub title: String,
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
    /// A branch to check out or to branch from: local, or only
    /// `origin`'s.
    Branch {
        name: String,
        local: bool,
        /// The commit it is at, as last fetched for one only `origin` has;
        /// left out when git did not say.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        commit: Option<WireBranchCommit>,
    },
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

/// The commit a branch is at, for people telling branches apart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireBranchCommit {
    /// Its author's name.
    pub author: String,
    /// When it was committed, in milliseconds since the Unix epoch.
    pub committed_at_ms: u64,
    /// Its message's first line.
    pub subject: String,
}
