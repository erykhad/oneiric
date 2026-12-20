//! What the git button runs in a thread's working folder (ADR 0017): an
//! action ([`GitAction`]), the steps it got through ([`GitStep`]) and how
//! it ended ([`GitRunState`]), kept as the thread's last run
//! ([`GitRun`]) and shown in its conversation.

use crate::Timestamp;

/// What the user asked git to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitAction {
    /// Commit every change (`git add -A`, then `git commit`).
    Commit,
    /// Commit every change, then push the branch.
    CommitAndPush,
    /// Push the branch, setting its upstream if it has none.
    Push,
    /// Fast-forward the branch to its upstream.
    Pull,
    /// Merge the thread's branch into the repository's default branch
    /// locally, without a pull request (ADR 0018).
    Merge(MergeOptions),
}

impl GitAction {
    /// Whether it commits the working changes, so a new branch applies.
    pub fn commits(self) -> bool {
        matches!(self, Self::Commit | Self::CommitAndPush)
    }

    /// Whether it makes a commit whose message the user can give: a
    /// commit, a squash or a merge commit.
    pub fn takes_message(self) -> bool {
        match self {
            Self::Commit | Self::CommitAndPush => true,
            Self::Merge(merge) => merge.strategy != MergeStrategy::Rebase,
            Self::Push | Self::Pull => false,
        }
    }
}

/// How a thread's branch is merged into the default branch, and what
/// happens after (ADR 0018; board 4's choices).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MergeOptions {
    pub strategy: MergeStrategy,
    /// Push the default branch to its remote after.
    pub push: bool,
    /// Remove the thread's worktree after (its branch is kept); the
    /// thread then takes no more messages.
    pub remove_worktree: bool,
}

/// How the branch's commits go into the default branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeStrategy {
    /// One new commit holding all of them (board 4's default).
    Squash,
    /// The branch rebased onto the default branch, every commit kept.
    Rebase,
    /// A merge commit joining the two.
    MergeCommit,
}

/// A step of a git action that is done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitStep {
    /// The changes moved to the new branch `branch`, made from the
    /// current commit.
    BranchCreated { branch: String },
    /// Commit `sha` (abbreviated) was made, with subject `subject`.
    Committed { sha: String, subject: String },
    /// The branch `branch` was pushed to the remote `remote`.
    Pushed { remote: String, branch: String },
    /// The branch was fast-forwarded by `commits` commits.
    Pulled { commits: u64 },
    /// The thread's branch went into the default branch `into`, which now
    /// ends at `sha` (abbreviated), `commits` commits further on.
    Merged {
        into: String,
        sha: String,
        commits: u64,
    },
    /// The thread's worktree was removed; it takes no more messages.
    WorktreeRemoved,
}

/// How a git action stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitRunState {
    Running,
    Succeeded,
    /// It stopped at a step, for this reason (git's own words, mostly).
    Failed {
        message: String,
    },
}

/// A git action a thread ran: the running one, or the last.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitRun {
    pub action: GitAction,
    pub started_at: Timestamp,
    pub steps: Vec<GitStep>,
    pub state: GitRunState,
}

impl GitRun {
    pub fn started(action: GitAction, started_at: Timestamp) -> Self {
        Self {
            action,
            started_at,
            steps: Vec::new(),
            state: GitRunState::Running,
        }
    }

    pub fn running(&self) -> bool {
        self.state == GitRunState::Running
    }

    /// Fold how it ended: `failure` says why it stopped, if it did.
    pub fn end(&mut self, failure: Option<&str>) {
        self.state = match failure {
            Some(message) => GitRunState::Failed {
                message: message.to_owned(),
            },
            None => GitRunState::Succeeded,
        };
    }
}

/// The branch a thread's changes move to when the user commits from the
/// default branch and chooses a branch of its own.
pub fn thread_branch(thread_id: crate::ThreadId) -> String {
    format!("oneiric/thread-{}", thread_id.get())
}
