//! The Pull requests panel (ADR 0022): the pull requests of the thread a
//! client shows (its branch's own, and the stack its open one sits in),
//! and the one pull request it opens, as GitHub's own page shows it.
//!
//! The daemon reads them through the user's `gh` for one connection only
//! while it follows them (`watch_pull_requests`): at once, then every
//! minute, and at once on `refresh_pull_requests`. Like the threads' pull
//! requests (ADR 0020) they are observed, not recorded: no event, no
//! `seq`, and each message replaces the last.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::ThreadId;
use crate::github::{WireChecks, WirePullRequestState, WireReviewDecision};

/// A thread's pull requests, as the panel lists them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WirePullRequestList {
    /// Where the thread's branch is pushed on GitHub; left out when it is
    /// not (no project, no git, no upstream on github.com, a detached
    /// head), and then the lists are empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<WireGithubBranch>,
    /// The branch's open pull request with those under it (each merging
    /// into the branch of the one before, down to the default branch) and
    /// those built on it, as a tree in depth-first order: a pull request's
    /// children follow it, one `depth` deeper. Empty when the branch has
    /// no open pull request.
    pub stack: Vec<WireStackedPullRequest>,
    /// The branch's other pull requests, merged or closed, newest first.
    pub earlier: Vec<WirePullRequestSummary>,
    /// When they were last read, in milliseconds since the Unix epoch;
    /// `null` before they have been.
    pub read_at_ms: Option<u64>,
    /// The last read failed, and why, for people; the lists are as read at
    /// `read_at_ms`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

/// A branch on GitHub.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireGithubBranch {
    pub owner: String,
    pub name: String,
    pub branch: String,
}

/// A pull request in a stack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireStackedPullRequest {
    /// 0 for one merging into the repository's default branch (or the
    /// lowest one found), one more for each pull request under it.
    pub depth: u32,
    /// It is the thread's own branch's.
    pub own: bool,
    /// The thread whose branch it is, if another thread the daemon knows
    /// has it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<ThreadId>,
    pub pull_request: WirePullRequestSummary,
}

/// A pull request as a list row shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WirePullRequestSummary {
    pub number: u64,
    pub title: String,
    /// Its page on GitHub.
    pub url: String,
    pub state: WirePullRequestState,
    /// Its author's login; left out for a deleted account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// When it was opened, in milliseconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<WireReviewDecision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checks: Option<WireChecks>,
    /// How many of its head commit's checks failed.
    pub failing_checks: u32,
    /// How many comments its conversation has.
    pub comments: u32,
    pub base_branch: String,
    pub head_branch: String,
}

/// One pull request as the panel shows it open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WirePullRequestView {
    /// It, as last read; left out before it has been, or when GitHub has
    /// no pull request by that number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<WirePullRequestOverview>,
    /// When it was last read, in milliseconds since the Unix epoch;
    /// `null` before it has been.
    pub read_at_ms: Option<u64>,
    /// The last read failed (or found no such pull request), and why, for
    /// people.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

/// A pull request in full.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WirePullRequestOverview {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: WirePullRequestState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at_ms: Option<u64>,
    pub additions: u64,
    pub deletions: u64,
    pub changed_files: u64,
    pub commits: u64,
    pub base_branch: String,
    pub head_branch: String,
    /// Whether it merges into its base cleanly; left out while GitHub
    /// works it out, and once it is merged or closed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mergeable: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<WireReviewDecision>,
    /// Who reviewed it (each one's latest verdict), then who is asked to.
    pub reviewers: Vec<WireReviewer>,
    pub assignees: Vec<String>,
    pub labels: Vec<WireLabel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestone: Option<String>,
    /// The issues it closes when it merges.
    pub closing_issues: Vec<WireIssueRef>,
    /// Its description, in GitHub's Markdown.
    pub body: String,
    /// Its head commit's checks, rolled up; left out with no checks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checks: Option<WireChecks>,
    pub check_runs: Vec<WireCheck>,
    /// Its timeline, oldest first: the newest hundred items.
    pub activity: Vec<WireActivity>,
    /// Older timeline items were left out (GitHub's page shows them).
    pub earlier_activity: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireReviewer {
    /// A login, or a team's name.
    pub name: String,
    pub verdict: WireVerdict,
}

/// A reviewer's latest verdict, or that one is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireVerdict {
    Requested,
    Approved,
    ChangesRequested,
    Commented,
    Dismissed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireLabel {
    pub name: String,
    /// Its colour: six hex digits, no `#`.
    pub color: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireIssueRef {
    pub number: u64,
    pub title: String,
    pub url: String,
}

/// One check of the head commit: a check run or a commit status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireCheck {
    pub name: String,
    /// The workflow or app it belongs to, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    pub state: WireCheckState,
    /// Where its details are.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireCheckState {
    Passed,
    Failed,
    /// Queued, running or expected.
    Pending,
    Skipped,
    Neutral,
    Cancelled,
}

/// One item of a pull request's timeline. Each carries who and when, if
/// GitHub says (`at_ms` in milliseconds since the Unix epoch).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireActivity {
    Comment {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        author: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at_ms: Option<u64>,
        /// In GitHub's Markdown.
        body: String,
        url: String,
    },
    Review {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        author: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at_ms: Option<u64>,
        verdict: WireVerdict,
        /// In GitHub's Markdown; empty when it says nothing beyond its
        /// verdict.
        body: String,
        /// How many inline comments it has.
        comments: u32,
        url: String,
    },
    Commit {
        /// The author's login, else the name in the commit.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        author: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at_ms: Option<u64>,
        oid: String,
        short_oid: String,
        headline: String,
    },
    ReviewRequested {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        actor: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at_ms: Option<u64>,
        /// A login or a team's name.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reviewer: Option<String>,
    },
    ReadyForReview {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        actor: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at_ms: Option<u64>,
    },
    Merged {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        actor: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at_ms: Option<u64>,
        /// The branch it merged into.
        into: String,
    },
    Closed {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        actor: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at_ms: Option<u64>,
    },
    Reopened {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        actor: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at_ms: Option<u64>,
    },
}
