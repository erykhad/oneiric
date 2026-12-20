//! GitHub as the daemon sees it through the user's own `gh` (ADR 0018):
//! whether `gh` is installed and signed in, and the pull request of every
//! thread whose branch has one.
//!
//! The daemon reads all of it with one batched GraphQL query for every
//! thread, on a slow cadence while some client watches and when one asks;
//! a client only words it. Like a git status (ADR 0015) it is observed,
//! not recorded: it is in no event and carries no `seq`, and each message
//! replaces the last.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::ThreadId;

/// GitHub as last read: `gh`'s setup and every thread's pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireGithub {
    /// A read is running; the rest is what the last one found.
    pub checking: bool,
    /// When `gh` was last checked, in milliseconds since the Unix epoch;
    /// `null` before the first check has ended.
    pub checked_at_ms: Option<u64>,
    pub cli: WireGhCli,
    /// The pull request of each thread whose branch has one, by thread;
    /// a thread left out has none (or its branch is not on GitHub).
    pub pull_requests: Vec<WireThreadPullRequest>,
    /// Every thread whose branch goes to a repository on github.com (it
    /// is pushed there, or would be by its first push), with a pull
    /// request or not, as last read: where the git button offers to open
    /// one (ADR 0019). Left out when none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub on_github: Vec<ThreadId>,
    /// When the pull requests were last read, in milliseconds since the
    /// Unix epoch; `null` before they have been.
    pub read_at_ms: Option<u64>,
    /// The last read of the pull requests failed: they are as read at
    /// `read_at_ms`, and `problem` says why.
    pub stale: bool,
    /// Why the last read of the pull requests failed, for people.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

/// The user's `gh`, as last checked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum WireGhCli {
    /// Not checked yet.
    Unchecked,
    /// No `gh` on the daemon's `PATH`, and why, for people.
    Missing { reason: String },
    /// Found, at this absolute path.
    Found {
        path: String,
        /// As `gh --version` says it; `null` if it could not be read.
        version: Option<String>,
        sign_in: WireGhSignIn,
    },
}

/// What `gh auth status` says about github.com. oneiric never signs in
/// itself nor reads `gh`'s token: the user runs `gh auth login`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum WireGhSignIn {
    /// Signed in as this account.
    SignedIn { login: String },
    /// No account for github.com, or its token no longer works.
    SignedOut,
    /// Asking failed, and why, for people.
    Failed { reason: String },
}

/// A thread's pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireThreadPullRequest {
    pub thread_id: ThreadId,
    pub pull_request: WirePullRequest,
}

/// The pull request of a branch: its open one, else its latest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WirePullRequest {
    pub number: u64,
    pub title: String,
    /// Its page on GitHub.
    pub url: String,
    pub state: WirePullRequestState,
    /// What its reviews add up to; left out when its repository asks for
    /// none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<WireReviewDecision>,
    /// What its head commit's checks add up to; left out with no checks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checks: Option<WireChecks>,
    /// The branch it would merge into.
    pub base_branch: String,
    /// Its branch, as named on GitHub.
    pub head_branch: String,
    /// Whether GitHub would merge it now, and if not, why; left out when
    /// GitHub did not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_state: Option<WireMergeState>,
}

/// GitHub's `mergeStateStatus` for a pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireMergeState {
    /// Mergeable, with passing checks.
    Clean,
    /// Mergeable, though checks that are not required fail.
    Unstable,
    /// Its branch must be brought up to date with the base first.
    Behind,
    /// The base branch's rules block it: a review or check is missing.
    Blocked,
    /// It conflicts with the base.
    Dirty,
    /// A draft, which cannot be merged.
    Draft,
    /// GitHub is still working it out.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WirePullRequestState {
    Open,
    /// Open, as a draft.
    Draft,
    Merged,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireReviewDecision {
    Approved,
    ChangesRequested,
    ReviewRequired,
}

/// The head commit's checks and statuses, rolled up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireChecks {
    Passing,
    Failing,
    Pending,
}
