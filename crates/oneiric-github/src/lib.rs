//! GitHub, through the user's own `gh` CLI (ADR 0020): whether it is
//! installed and signed in ([`check`]), the GitHub repository a git
//! remote points at ([`Repo::from_remote_url`]), and the pull request of
//! every branch asked about in one batched GraphQL query
//! ([`pull_requests`]); and a repository's open issues and pull requests,
//! and one issue's text, for what a thread starts from ([`open_issues`],
//! [`open_pulls`], [`issue`]).
//!
//! oneiric stores no GitHub token and makes no request of its own: every
//! call is the user's `gh`, on their login, so GitHub sees what the user's
//! own tools do. One query covers every thread because all of them share
//! the user's 5,000 GraphQL points an hour.
//!
//! Every call runs `gh` through `oneiric-process`, finding it on `PATH`
//! each time, and kills it after [`GH_TIMEOUT`].

mod auth;
mod pulls;
mod remote;
mod run;
mod start;
#[cfg(feature = "test-support")]
pub mod testing;

pub use auth::{GhCheck, SignIn, check};
pub use pulls::{
    Checks, Head, MAX_HEADS_PER_QUERY, PrState, PullRequest, QueryError, Review, pull_requests,
};
pub use remote::{GITHUB_HOST, Repo};
pub use run::{GH_TIMEOUT, Gh, Ran, RunError, Running, UsersGh};
pub use start::{Issue, IssueText, OpenPull, PullText, issue, open_issues, open_pulls, pull};
