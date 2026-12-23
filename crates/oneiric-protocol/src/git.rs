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

/// The user's `git`, as the daemon last checked it: found on its `PATH`
/// and its version, for the settings window's Source Control section. The
/// daemon checks it with `gh` (sent in [`crate::github::WireGithub`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum WireGitProgram {
    /// Not checked yet.
    #[default]
    Unchecked,
    /// No `git` on the daemon's `PATH`, and why, for people.
    Missing { reason: String },
    /// Found, at this absolute path.
    Found {
        path: String,
        /// As `git --version` says it after "git version"
        /// (`2.47.1.windows.1`); `null` if it could not be read.
        version: Option<String>,
    },
}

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
    /// The repository's default branch (`origin/HEAD`'s, else the first
    /// there is of `git.fallbackBranchName`, `main` and `master`), if
    /// known: committing on it in the project's own folder is worth a
    /// second thought.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_branch: Option<String>,
    /// Whether there is a remote to push to. Left out while false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_remote: bool,
    /// The commits `HEAD` reaches, local apart from remote (ADR 0019);
    /// left out with no commit yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commits: Option<Box<WireBranchCommits>>,
    /// Why the commits could not be read, as git said it, when the rest
    /// of the status could; `commits` is then left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commits_unavailable: Option<String>,
    /// The commit checked out; left out before the first commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_commit: Option<WireCommit>,
}

/// The commits a thread's `HEAD` reaches, newest first, at most 500 in
/// all (ADR 0019).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireBranchCommits {
    /// The commits on no remote-tracking branch: never pushed anywhere.
    /// With no remote at all, every commit.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub local: Vec<WireHistoryCommit>,
    /// The commits a remote-tracking branch has.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remote: Vec<WireHistoryCommit>,
    /// Whether the history goes on past what is listed. Left out while
    /// false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub more: bool,
    /// The repository's `user.name`, for the user's own commits; left
    /// out when it has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_name: Option<String>,
}

/// One commit of the history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireHistoryCommit {
    /// Its full hash.
    pub sha: String,
    /// Its hash as git abbreviates it.
    pub short_sha: String,
    /// Its first line.
    pub subject: String,
    pub author: WireCommitAuthor,
    pub committed_at_ms: u64,
}

/// Who made a commit, as the daemon tells it (ADR 0019).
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

/// A commit, as the Changes panel names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireCommit {
    /// Its abbreviated hash.
    pub sha: String,
    /// Its first line.
    pub subject: String,
    /// Whether it has a parent, so it can be undone. Left out while not.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_parent: bool,
}

/// Whose changes the Changes tab lists (ADR 0018), as Zed's mode menu
/// chooses them, with commits and turns besides.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireChangesSource {
    /// The working tree against the last commit: the git status.
    #[default]
    Uncommitted,
    /// What differs from where the checked-out branch left `branch`
    /// (their merge base) up to the working tree, untracked files too.
    Base { branch: String },
    /// What commit `sha` changed against its parent (a merge, against its
    /// first parent: what it brought in).
    Commit { sha: String },
    /// What the thread's turn `turn` changed: its snapshots at its start
    /// and end.
    Turn { turn: u64 },
}

/// The files of a source other than the working tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum WireSourceChanges {
    /// The files, sorted by path, at most 2,000, none staged.
    Files {
        files: Vec<WireChangedFile>,
        /// How many more files changed; left out when none.
        #[serde(default, skip_serializing_if = "is_zero")]
        omitted: u32,
    },
    /// Git could not say (no such branch or commit, a turn with no
    /// snapshots, not a repository): why.
    Unavailable { message: String },
}

/// What the Changes tab's mode menu offers for a thread's repository.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireChangeSources {
    /// Its branches, the default first, then the most recently committed
    /// to, at most 100; not the one checked out.
    pub branches: Vec<String>,
    /// The checked-out branch's own commits (not on the default branch),
    /// or, on the default branch, its latest: newest first, at most 50.
    pub commits: Vec<WireCommit>,
    /// The thread's turns with snapshots at both ends, oldest first.
    pub turns: Vec<u64>,
}

/// What the git button runs in a thread's working folder (ADR 0017).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireGitAction {
    /// Commit what is staged, or every tracked change when nothing is
    /// (a new file only once staged).
    Commit,
    /// Commit as `commit` does, then push the branch.
    CommitAndPush,
    /// Push the branch, setting its upstream on the first push.
    Push,
    /// Fast-forward the branch to its upstream.
    Pull,
    /// Fetch from the branch's remote.
    Fetch,
    /// Undo the last commit, keeping its changes.
    Uncommit,
    /// Put the files turn `turn` changed back as they were when it began.
    /// It fails, touching nothing, when one was changed again since.
    UndoTurn { turn: u64 },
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
    /// The remote was fetched.
    Fetched { remote: String },
    /// A commit was undone: its abbreviated hash and its subject.
    Uncommitted { sha: String, subject: String },
    /// `files` files were put back as they were before the turn.
    TurnUndone { files: u64 },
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
    /// How much of its change is staged; left out while none is.
    #[serde(default, skip_serializing_if = "WireStaging::is_unstaged")]
    pub staging: WireStaging,
}

/// How much of a file's change is staged (in git's index), to be
/// committed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireStaging {
    /// None of it (an untracked file too).
    #[default]
    Unstaged,
    Staged,
    /// Some of it: the index and the working tree both differ.
    Partial,
}

impl WireStaging {
    fn is_unstaged(&self) -> bool {
        *self == Self::Unstaged
    }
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
