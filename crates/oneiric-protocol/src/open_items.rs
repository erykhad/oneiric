//! A project's open items (ADR 0032): the open pull requests and issues of
//! the GitHub repository its `origin` points at, for the list under a
//! client's threads.
//!
//! The daemon reads them through the user's `gh` for one connection only
//! while it follows a project (`watch_open_items`): the newest few of each
//! at once, then the same again every minute, and a page more of a kind
//! each time the client asks (`read_more_open_items`). It keeps GitHub's
//! cursors itself, so a client says only which kind it wants more of. Like
//! the threads' pull requests (ADR 0020) they are observed, not recorded:
//! no event, no `seq`, and each message replaces the last.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::pull_requests::{WireGithubRepository, WirePullRequestSummary};

/// A project's open pull requests and issues, as far as they were read.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireOpenItems {
    /// The GitHub repository the project's `origin` points at; left out
    /// when there is none (no git, no `origin`, another host), and then
    /// there is nothing to list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<WireGithubRepository>,
    /// Newest first.
    pub pull_requests: Vec<WirePullRequestSummary>,
    pub more_pull_requests: WireMoreItems,
    /// Newest first.
    pub issues: Vec<WireOpenIssue>,
    pub more_issues: WireMoreItems,
    /// When they were last read, in milliseconds since the Unix epoch;
    /// `null` before they have been.
    pub read_at_ms: Option<u64>,
    /// The last read failed, and why, for people; what is listed is as
    /// read at `read_at_ms`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

/// What there is of a kind besides what is listed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireMoreItems {
    /// How many are open in all, those listed included.
    pub total: u32,
    /// There are more than those listed: `read_more_open_items` reads the
    /// next page.
    pub more: bool,
    /// The next page is being read.
    pub loading: bool,
}

/// An open issue, as a list row shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireOpenIssue {
    pub number: u64,
    pub title: String,
    /// Its page on GitHub.
    pub url: String,
}

/// A kind of open item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireOpenItemKind {
    PullRequest,
    Issue,
}
