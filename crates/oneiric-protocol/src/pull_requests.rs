//! The Pull requests panel (ADR 0022): the pull requests of the thread a
//! client shows, opened from the branches it works on, the one pull
//! request it opens, as GitHub's own page shows it, and what the client
//! does to it ([`WirePullRequestAction`]).
//!
//! The daemon reads them through the user's `gh` for one connection only
//! while it follows them (`watch_pull_requests`): at once, then every
//! minute, and at once on `refresh_pull_requests`. Like the threads' pull
//! requests (ADR 0020) they are observed, not recorded: no event, no
//! `seq`, and each message replaces the last.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::git::WireChangedFile;
use crate::github::{WireChecks, WirePullRequestState, WireReviewDecision};

/// A thread's pull requests, as the panel lists them: those opened from
/// the branches it works on. For a thread with its own worktree these are
/// all the branches checked out there so far; for one in its project's
/// folder, which other threads share, the branch checked out now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WirePullRequestList {
    /// The GitHub repository its branches are pushed to; left out when
    /// they are not (no project, no git, no remote on github.com, a
    /// detached head), and then the list is empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<WireGithubRepository>,
    /// Newest first, open, merged and closed alike.
    pub pull_requests: Vec<WireListedPullRequest>,
    /// When they were last read, in milliseconds since the Unix epoch;
    /// `null` before they have been.
    pub read_at_ms: Option<u64>,
    /// The last read failed, and why, for people; the list is as read at
    /// `read_at_ms`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

/// A repository on GitHub.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireGithubRepository {
    pub owner: String,
    pub name: String,
}

/// A pull request of the thread's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireListedPullRequest {
    /// Its branch is the one checked out where the thread works.
    pub checked_out: bool,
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
    /// The repository it is in, which an action on it names.
    pub repository: WireGithubRepository,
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
    /// How many comments it has, its reviews' included, as GitHub counts
    /// them.
    pub comments: u64,
    pub base_branch: String,
    pub head_branch: String,
    /// The stack it sits in, while it is open and not alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stack: Option<WirePullRequestStack>,
    /// Whether it merges into its base cleanly; left out while GitHub
    /// works it out, and once it is merged or closed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mergeable: Option<bool>,
    /// How it may be merged; left out once it is merged or closed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merging: Option<WireMerging>,
    /// How many of its review threads are not resolved, and the logins
    /// that started them, each once.
    pub unresolved_threads: u32,
    pub unresolved_from: Vec<String>,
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
    /// Its commits, oldest first: the newest hundred.
    pub commit_log: Vec<WirePullRequestCommit>,
    /// The files it changes against its base: the first hundred.
    pub files: Vec<WireChangedFile>,
    /// Its timeline, oldest first: the newest hundred items.
    pub activity: Vec<WireActivity>,
    /// Older timeline items were left out (GitHub's page shows them).
    pub earlier_activity: bool,
}

/// Open pull requests, each merging into the branch of the one before.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WirePullRequestStack {
    /// The branch the lowest merges into.
    pub base: String,
    /// From the lowest up, the pull request the stack is for among them.
    pub pull_requests: Vec<WireStackedPullRequest>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireStackedPullRequest {
    pub number: u64,
    pub title: String,
}

/// How an open pull request may be merged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireMerging {
    /// Its newest commit: what a merge names, so one pushed since the
    /// client read it is not merged unseen.
    pub head_oid: String,
    /// Why it cannot be merged now; left out when it can.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked: Option<WireMergeBlock>,
    /// The methods its repository allows, the user's own default first.
    pub methods: Vec<WireMergeMethod>,
    pub when_ready: WireMergeWhenReady,
}

/// Why a pull request should not or cannot be merged now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum WireMergeBlock {
    /// The user may not write to its repository.
    NotPermitted,
    Draft,
    /// Pull request `number`, which it is based on, should merge first:
    /// merged before it, this one goes into that one's branch. With
    /// `mergeable`, GitHub lets it all the same.
    StackedOn {
        number: u64,
        mergeable: bool,
    },
    Conflicts,
    /// Its branch must be brought up to date with its base first.
    Behind,
    /// Its repository's rules (reviews, checks) are not met.
    Requirements,
    /// GitHub has not worked it out yet; the daemon asks again soon.
    Checking,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireMergeMethod {
    Merge,
    Squash,
    Rebase,
}

/// Whether GitHub merges a pull request by itself once it can
/// (auto-merge).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireMergeWhenReady {
    On,
    Off,
    /// Its repository does not allow it.
    NotAllowed,
    /// There is nothing to wait for, or the user may not ask for it.
    Unavailable,
}

/// What a client does to a pull request, on the user's GitHub login.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WirePullRequestAction {
    /// Comment `body`, in GitHub's Markdown, on its conversation. A blank
    /// one is refused.
    Comment { body: String },
    /// Close it without merging, then comment `body` unless it is blank.
    Close { body: String },
    /// Merge it now; refused if `head_oid` (its `merging`'s) is no longer
    /// its newest commit.
    Merge {
        method: WireMergeMethod,
        head_oid: String,
    },
    /// Have GitHub merge it by itself once it can.
    MergeWhenReady {
        method: WireMergeMethod,
        head_oid: String,
    },
    /// Do not have GitHub merge it by itself after all.
    CancelMergeWhenReady,
}

/// A commit of a pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WirePullRequestCommit {
    /// The author's login, else the name in the commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_ms: Option<u64>,
    pub oid: String,
    pub short_oid: String,
    pub headline: String,
}

/// A thread a review started on a line of a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireReviewThread {
    pub path: String,
    /// Its line in the file now; left out once the line is gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    pub resolved: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// Its first comment, in GitHub's Markdown.
    pub body: String,
    /// How many comments follow the first.
    pub replies: u32,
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
        /// The threads it started.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        threads: Vec<WireReviewThread>,
        url: String,
    },
    Commit(WirePullRequestCommit),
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
