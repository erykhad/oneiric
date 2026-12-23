//! GitHub, through the user's own `gh` CLI (ADR 0020): whether it is
//! installed and signed in ([`check`]), the GitHub repository a git
//! remote points at ([`Repo::from_remote_url`]), and the pull request of
//! every branch asked about in one batched GraphQL query
//! ([`pull_requests`]); a repository's open issues and pull requests, and
//! one issue's text, for what a thread starts from ([`open_issues`],
//! [`open_pulls`], [`issue`]), and a page at a time, by GitHub's cursors,
//! for the list under a client's threads ([`open_items`], ADR 0028); and,
//! on demand for the Pull requests panel
//! (ADR 0023), the pull requests of the branches a thread works on
//! ([`thread_pull_requests`]) and one pull request in full with the stack
//! it sits in ([`pull_request_overview`]), its diffs
//! ([`pull_request_changes`]), what its details can be set to
//! ([`pull_request_options`]), and what the panel does to it
//! ([`act_on_pull_request`]).
//!
//! oneiric stores no GitHub token and makes no request of its own: every
//! call is the user's `gh`, on their login, so GitHub sees what the user's
//! own tools do. One query covers every thread because all of them share
//! the user's 5,000 GraphQL points an hour.
//!
//! Every call runs `gh` through `oneiric-process`, finding it on `PATH`
//! each time, and kills it after [`GH_TIMEOUT`].

mod actions;
mod auth;
mod changes;
mod closing;
mod details;
mod diff;
mod open_items;
mod overview;
mod pulls;
mod remote;
mod run;
mod stack;
mod start;
#[cfg(feature = "test-support")]
pub mod testing;
mod thread_pulls;
mod time;

pub use actions::{
    DiffSide, LineRange, LineSpot, MergeMethod, PullAction, ReviewEvent, act_on_pull_request,
};
pub use auth::{GhCheck, SignIn, check};
pub use changes::{FileDiff, NoDiff, PullChanges, pull_request_changes};
pub use details::{DetailField, DetailOption, DetailOptions, pull_request_options};
pub use diff::{DiffLine, Hunk, LineKind};
pub use open_items::{MAX_PAGE, OpenIssue, OpenItems, Page, PageOf, open_items};
pub use overview::{
    ACTIVITY, Activity, ChangedFile, Check, CheckState, Commit, FileChange, IssueRef, Label,
    MergeBlock, Merging, PullOverview, ReviewThread, Reviewer, ThreadComment, Verdict, WhenReady,
    pull_request_overview,
};
pub use pulls::{
    Checks, Head, MAX_HEADS_PER_QUERY, PrState, PullRequest, QueryError, Review, pull_requests,
};
pub use remote::{GITHUB_HOST, Repo};
pub use run::{GH_TIMEOUT, Gh, Ran, RunError, Running, UsersGh};
pub use stack::{OPEN_PULLS, Stack, StackedPull};
pub use start::{Issue, IssueText, OpenPull, PullText, issue, open_issues, open_pulls, pull};
pub use thread_pulls::{PullSummary, thread_pull_requests};
