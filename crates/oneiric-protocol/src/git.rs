//! A thread's git status, as the daemon reads it from the thread's working
//! folder (its worktree once ready, else its project's root) and clients
//! show it (the desktop app's Changes panel). See ADR 0015.
//!
//! The daemon reads it; a client only renders it. It is observed, not
//! recorded: it is in no event and carries no `seq`, and each one replaces
//! the last the client had for that thread.
//!
//! Also what the git button runs ([`WireGitAction`]) and how a run goes
//! ([`WireGitRun`]), on the thread's row and in its transcript (ADR 0017),
//! GitHub's steps included (ADR 0019).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// What git says of a thread's working folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum WireGitStatus {
    /// The thread is in no project: it works in the home folder, whose
    /// status is not shown.
    NoProject,
    /// The thread's folder is in no git repository.
    NotARepository,
    /// The folder is in a repository; this is its status.
    Repository(WireRepoStatus),
    /// Git could not be run there (it is not installed, the folder is
    /// gone, it does not trust the repository): what went wrong.
    Unavailable { message: String },
}

/// The status of the repository a thread works in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireRepoStatus {
    /// The branch checked out; left out when the head is detached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The branch's upstream, if it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream: Option<WireUpstream>,
    /// Each file that differs from the last commit (staged or not), sorted
    /// by path; at most 2,000.
    pub files: Vec<WireChangedFile>,
    /// How many more files differ than `files` lists; left out when none.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub omitted: u32,
    /// The repository's default branch (`origin/HEAD`'s, else `main` or
    /// `master`), if known: committing on it in the project's own folder
    /// is worth a second thought.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_branch: Option<String>,
    /// Whether there is a remote to push to. Left out while false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_remote: bool,
}

/// What the git button runs in a thread's working folder (ADR 0017).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireGitAction {
    /// Commit every change (new files too, ignored ones not).
    Commit,
    /// Commit every change, then push the branch.
    CommitAndPush,
    /// Push the branch, setting its upstream on the first push.
    Push,
    /// Fast-forward the branch to its upstream.
    Pull,
    /// Open the branch's pull request (the branch is pushed already),
    /// with `pull_request`'s text.
    OpenPullRequest,
    /// Push the branch, then open its pull request.
    PushAndOpenPullRequest,
    /// Commit every change, push the branch, then open its pull request.
    CommitPushAndOpenPullRequest,
    /// Have GitHub rebase the pull request's branch onto its base, then
    /// pull it here: nothing is force-pushed from here.
    UpdateBranch,
    /// Have GitHub merge the base into the pull request's branch, then
    /// pull it here.
    UpdateBranchByMerge,
    /// Merge the pull request on GitHub as one squashed commit.
    SquashAndMerge,
    /// Merge the pull request on GitHub with a merge commit.
    MergeCommit,
    /// Merge the pull request on GitHub by rebasing its commits.
    RebaseAndMerge,
}

/// What a pull request is opened with: its title and description (the
/// user's, maybe edited from `pull_request_draft`), and whether it opens
/// as a draft.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WirePullRequestText {
    pub title: String,
    /// Markdown; may be empty.
    #[serde(default)]
    pub body: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub draft: bool,
}

/// How GitHub brought a branch up to date with its base.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireUpdateMethod {
    Rebase,
    Merge,
}

/// How GitHub merged a pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireMergeMethod {
    Squash,
    Merge,
    Rebase,
}

/// A step of a git action that is done.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum WireGitStep {
    /// The changes moved to a new branch of the thread's own.
    BranchCreated { branch: String },
    /// A commit was made: its abbreviated hash and its subject.
    Committed { sha: String, subject: String },
    /// The branch was pushed to the remote.
    Pushed { remote: String, branch: String },
    /// The branch was fast-forwarded by `commits` commits.
    Pulled { commits: u64 },
    /// Pull request `number` was opened, at `url`.
    PullRequestOpened { number: u64, url: String },
    /// The branch already had pull request `number` open, so none was
    /// opened.
    PullRequestFound { number: u64, url: String },
    /// GitHub brought pull request `number`'s branch up to date.
    BranchUpdated {
        number: u64,
        method: WireUpdateMethod,
    },
    /// GitHub merged pull request `number`.
    PullRequestMerged {
        number: u64,
        method: WireMergeMethod,
    },
}

/// How a git action stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum WireGitRunState {
    Running,
    Succeeded,
    /// It stopped, for this reason (git's own words, mostly).
    Failed {
        message: String,
    },
}

/// A git action a thread runs, or ran last.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireGitRun {
    pub action: WireGitAction,
    pub started_at_ms: u64,
    /// The steps done so far, in order; left out when none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<WireGitStep>,
    pub outcome: WireGitRunState,
}

/// The branch a branch tracks, and how far apart they are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireUpstream {
    /// As git names it (`origin/main`).
    pub name: String,
    /// Commits on the branch that are not on the upstream.
    pub ahead: u32,
    /// Commits on the upstream that are not on the branch, as of the last
    /// fetch.
    pub behind: u32,
    /// The upstream is configured but no longer exists; `ahead` and
    /// `behind` are then 0. Left out while false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub gone: bool,
}

/// A file that differs from the last commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireChangedFile {
    /// Relative to the repository's root, with `/`.
    pub path: String,
    /// Where it was renamed from, for a rename.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    pub kind: WireChangeKind,
    /// Lines it adds against the last commit; left out, with `removed`,
    /// for a binary file or one too large to count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added: Option<u32>,
    /// Lines it removes against the last commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed: Option<u32>,
}

/// How a file differs from the last commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireChangeKind {
    Modified,
    /// New, and added to the index.
    Added,
    Deleted,
    Renamed,
    /// New, and not added to the index.
    Untracked,
    /// Changed on both sides of a merge, not yet resolved.
    Conflicted,
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}
