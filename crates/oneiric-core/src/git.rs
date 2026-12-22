//! What the git button runs in a thread's working folder (ADR 0017): an
//! action ([`GitAction`]), the steps it got through ([`GitStep`]) and how
//! it ended ([`GitRunState`]), kept as the thread's last run
//! ([`GitRun`]) and shown in its conversation.

use crate::Timestamp;

/// What the user asked git to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitAction {
    /// Commit what is staged, or every tracked change when nothing is
    /// (`git add -u`, then `git commit`).
    Commit,
    /// Commit as [`GitAction::Commit`] does, then push the branch.
    CommitAndPush,
    /// Push the branch, setting its upstream if it has none.
    Push,
    /// Fast-forward the branch to its upstream.
    Pull,
    /// Fetch from the branch's remote (`git fetch`), so ahead and behind
    /// are known.
    Fetch,
    /// Undo the last commit, keeping its changes (Zed's Uncommit: `git
    /// reset HEAD^`, or `--soft` while there are unstaged changes).
    Uncommit,
}

impl GitAction {
    /// Whether it commits, so a message and a new branch apply to it.
    pub fn commits(self) -> bool {
        matches!(self, Self::Commit | Self::CommitAndPush)
    }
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
    /// The remote `remote` was fetched.
    Fetched { remote: String },
    /// Commit `sha` (abbreviated), with subject `subject`, was undone.
    Uncommitted { sha: String, subject: String },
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

/// Whose changes are looked at (ADR 0018): what a review reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangesSource {
    /// The working tree against the last commit.
    Uncommitted,
    /// What differs from where the checked-out branch left `branch`, up to
    /// the working tree.
    Base { branch: String },
    /// What commit `sha` changed.
    Commit { sha: String },
    /// What the thread's turn `turn` changed.
    Turn { turn: u64 },
}

/// Which end of a turn a snapshot of the thread's working tree is taken
/// at (ADR 0018).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnPoint {
    Start,
    End,
}

/// The branch a thread's changes move to when the user commits from the
/// default branch and chooses a branch of its own.
pub fn thread_branch(thread_id: crate::ThreadId) -> String {
    format!("oneiric/thread-{}", thread_id.get())
}
