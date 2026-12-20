//! A thread's git status, as the daemon reads it from the thread's working
//! folder (its worktree once ready, else its project's root) and clients
//! show it (the desktop app's Changes panel). See ADR 0015.
//!
//! The daemon reads it; a client only renders it. It is observed, not
//! recorded: it is in no event and carries no `seq`, and each one replaces
//! the last the client had for that thread.
//!
//! Also what the git button runs ([`WireGitAction`]) and how a run goes
//! ([`WireGitRun`]), on the thread's row and in its transcript (ADR 0017).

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
    /// The commits on the branch that are not on its base (ADR 0018); left
    /// out when there is no base to compare with (no default branch known,
    /// or on it with no upstream) or no commit yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commits: Option<WireBranchCommits>,
}

/// The commits on a thread's branch that are not on its base (ADR 0018).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireBranchCommits {
    /// What they are compared with: the default branch (`main`), or on it
    /// the upstream (`origin/main`), so the list is what is not pushed.
    pub base: String,
    /// Newest first; at most 200.
    pub commits: Vec<WireCommit>,
    /// How many more there are than `commits` lists; left out when none.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub omitted: u32,
    /// The repository's `user.name`, for the mark on the user's own
    /// commits; left out when it has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_name: Option<String>,
}

/// One commit on a thread's branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireCommit {
    /// Its full hash.
    pub sha: String,
    /// Its hash as git abbreviates it.
    pub short_sha: String,
    /// Its first line.
    pub subject: String,
    pub author: WireCommitAuthor,
    pub committed_at_ms: u64,
    /// Lines it adds against its first parent (a binary file counts none).
    pub added: u32,
    /// Lines it removes against its first parent.
    pub removed: u32,
}

/// Who made a commit, as the daemon tells it (ADR 0018).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireCommitAuthor {
    /// The user: its author is the repository's `user.email`.
    You,
    /// Claude: a `Co-Authored-By` trailer names Claude (as Claude Code
    /// signs its commits), or Claude is its author.
    Claude,
    /// Someone else, by name.
    Other { name: String },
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
