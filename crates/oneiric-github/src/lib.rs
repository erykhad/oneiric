//! GitHub, through the user's own `gh` CLI (ADR 0018): whether it is
//! installed and signed in ([`check`]), the GitHub repository a git
//! remote points at ([`Repo::from_remote_url`]), and the pull request of
//! every branch asked about in one batched GraphQL query
//! ([`pull_requests`]); and what the git button does there (ADR 0019):
//! opening, updating and merging a branch's pull request
//! ([`pull_request`]).
//!
//! oneiric stores no GitHub token and makes no request of its own: every
//! call is the user's `gh`, on their login, so GitHub sees what the user's
//! own tools do. One query covers every thread because all of them share
//! the user's 5,000 GraphQL points an hour.
//!
//! Every call runs `gh` through `oneiric-process`, finding it on `PATH`
//! each time, and kills it after [`GH_TIMEOUT`].

mod auth;
mod pr;
mod pulls;
mod remote;
mod run;
#[cfg(feature = "test-support")]
pub mod testing;

pub use auth::{GhCheck, SignIn, check};
pub use pr::{Merge, NewPullRequest, Opened, PrError, Update};
pub use pulls::{
    Checks, Head, MAX_HEADS_PER_QUERY, MergeState, PrState, PullRequest, QueryError, Review,
    pull_requests,
};

/// The `gh pr` commands the git button runs (ADR 0019).
pub mod pull_request {
    pub use crate::pr::{create, merge, update_branch};
}
pub use remote::{GITHUB_HOST, Repo};
pub use run::{GH_TIMEOUT, Gh, Ran, RunError, Running, UsersGh};
