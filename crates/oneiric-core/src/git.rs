//! What the git button runs in a thread's working folder (ADR 0017): an
//! action ([`GitAction`]), the steps it got through ([`GitStep`]) and how
//! it ended ([`GitRunState`]), kept as the thread's last run
//! ([`GitRun`]) and shown in its conversation. Some actions go on to
//! GitHub through the user's `gh` (ADR 0019): opening the branch's pull
//! request with a title and description ([`PullRequestText`]), updating
//! its branch ([`UpdateMethod`]) and merging it ([`MergeMethod`]).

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
    /// Open the branch's pull request; the branch must be pushed already.
    OpenPullRequest,
    /// Push the branch, then open its pull request.
    PushAndOpenPullRequest,
    /// Commit every change, push the branch, then open its pull request.
    CommitPushAndOpenPullRequest,
    /// Have GitHub bring the branch's pull request up to date with its
    /// base branch, on GitHub, then pull the result here.
    UpdateBranch(UpdateMethod),
    /// Merge the branch's pull request on GitHub.
    MergePullRequest(MergeMethod),
}

/// How GitHub brings a pull request's branch up to date with its base.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateMethod {
    /// Rebase the branch onto the base (the default, "Update branch").
    Rebase,
    /// Merge the base into the branch ("Merge main in instead").
    Merge,
}

/// How GitHub merges a pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeMethod {
    /// One commit with every change ("Squash and merge").
    Squash,
    /// A merge commit ("Merge commit").
    Merge,
    /// Each commit replayed onto the base ("Rebase and merge").
    Rebase,
}

impl GitAction {
    /// Whether it commits, so a message and a new branch apply to it.
    pub fn commits(self) -> bool {
        matches!(
            self,
            Self::Commit | Self::CommitAndPush | Self::CommitPushAndOpenPullRequest
        )
    }

    /// Whether it pushes the branch.
    pub fn pushes(self) -> bool {
        matches!(
            self,
            Self::CommitAndPush
                | Self::Push
                | Self::PushAndOpenPullRequest
                | Self::CommitPushAndOpenPullRequest
        )
    }

    /// Whether it opens a pull request, so it needs its title and
    /// description.
    pub fn opens_pull_request(self) -> bool {
        matches!(
            self,
            Self::OpenPullRequest
                | Self::PushAndOpenPullRequest
                | Self::CommitPushAndOpenPullRequest
        )
    }

    /// Whether any of it happens on GitHub, so GitHub is read again once
    /// it ends.
    pub fn uses_github(self) -> bool {
        self.opens_pull_request()
            || matches!(self, Self::UpdateBranch(_) | Self::MergePullRequest(_))
    }
}

/// What a pull request is opened with: the user's title and description
/// (drafted by a small model, then edited), and whether it is a draft.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestText {
    pub title: String,
    /// Markdown; may be empty.
    pub body: String,
    pub draft: bool,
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
    /// Pull request `number` was opened, at `url`.
    PullRequestOpened { number: u64, url: String },
    /// The branch already had pull request `number` open, at `url`, so
    /// none was opened.
    PullRequestFound { number: u64, url: String },
    /// GitHub brought pull request `number`'s branch up to date with its
    /// base, by `method`.
    BranchUpdated { number: u64, method: UpdateMethod },
    /// GitHub merged pull request `number`, by `method`.
    PullRequestMerged { number: u64, method: MergeMethod },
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
