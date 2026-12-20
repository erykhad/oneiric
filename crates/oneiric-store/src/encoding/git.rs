//! How git actions are stored (`git_action_started`, `git_step_done`,
//! `git_action_ended`, the `run_git_action` effect), since schema 15; the
//! GitHub actions and steps and the effect's `pull_request` since schema
//! 16. Own types, mapped explicitly, for the same reason as the events'.

use oneiric_core::{GitAction, GitStep, MergeMethod, PullRequestText, UpdateMethod};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum StoredGitAction {
    Commit,
    CommitAndPush,
    Push,
    Pull,
    /// Schema 16, as are the rest.
    OpenPullRequest,
    PushAndOpenPullRequest,
    CommitPushAndOpenPullRequest,
    UpdateBranchRebase,
    UpdateBranchMerge,
    MergeSquash,
    MergeCommit,
    MergeRebase,
}

impl From<GitAction> for StoredGitAction {
    fn from(action: GitAction) -> Self {
        match action {
            GitAction::Commit => Self::Commit,
            GitAction::CommitAndPush => Self::CommitAndPush,
            GitAction::Push => Self::Push,
            GitAction::Pull => Self::Pull,
            GitAction::OpenPullRequest => Self::OpenPullRequest,
            GitAction::PushAndOpenPullRequest => Self::PushAndOpenPullRequest,
            GitAction::CommitPushAndOpenPullRequest => Self::CommitPushAndOpenPullRequest,
            GitAction::UpdateBranch(UpdateMethod::Rebase) => Self::UpdateBranchRebase,
            GitAction::UpdateBranch(UpdateMethod::Merge) => Self::UpdateBranchMerge,
            GitAction::MergePullRequest(MergeMethod::Squash) => Self::MergeSquash,
            GitAction::MergePullRequest(MergeMethod::Merge) => Self::MergeCommit,
            GitAction::MergePullRequest(MergeMethod::Rebase) => Self::MergeRebase,
        }
    }
}

impl From<StoredGitAction> for GitAction {
    fn from(action: StoredGitAction) -> Self {
        match action {
            StoredGitAction::Commit => Self::Commit,
            StoredGitAction::CommitAndPush => Self::CommitAndPush,
            StoredGitAction::Push => Self::Push,
            StoredGitAction::Pull => Self::Pull,
            StoredGitAction::OpenPullRequest => Self::OpenPullRequest,
            StoredGitAction::PushAndOpenPullRequest => Self::PushAndOpenPullRequest,
            StoredGitAction::CommitPushAndOpenPullRequest => Self::CommitPushAndOpenPullRequest,
            StoredGitAction::UpdateBranchRebase => Self::UpdateBranch(UpdateMethod::Rebase),
            StoredGitAction::UpdateBranchMerge => Self::UpdateBranch(UpdateMethod::Merge),
            StoredGitAction::MergeSquash => Self::MergePullRequest(MergeMethod::Squash),
            StoredGitAction::MergeCommit => Self::MergePullRequest(MergeMethod::Merge),
            StoredGitAction::MergeRebase => Self::MergePullRequest(MergeMethod::Rebase),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum StoredUpdateMethod {
    Rebase,
    Merge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum StoredMergeMethod {
    Squash,
    Merge,
    Rebase,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum StoredGitStep {
    BranchCreated {
        branch: String,
    },
    Committed {
        sha: String,
        subject: String,
    },
    Pushed {
        remote: String,
        branch: String,
    },
    Pulled {
        commits: u64,
    },
    /// Schema 16, as are the rest.
    PullRequestOpened {
        number: u64,
        url: String,
    },
    PullRequestFound {
        number: u64,
        url: String,
    },
    BranchUpdated {
        number: u64,
        method: StoredUpdateMethod,
    },
    PullRequestMerged {
        number: u64,
        method: StoredMergeMethod,
    },
}

impl From<&GitStep> for StoredGitStep {
    fn from(step: &GitStep) -> Self {
        match step {
            GitStep::BranchCreated { branch } => Self::BranchCreated {
                branch: branch.clone(),
            },
            GitStep::Committed { sha, subject } => Self::Committed {
                sha: sha.clone(),
                subject: subject.clone(),
            },
            GitStep::Pushed { remote, branch } => Self::Pushed {
                remote: remote.clone(),
                branch: branch.clone(),
            },
            GitStep::Pulled { commits } => Self::Pulled { commits: *commits },
            GitStep::PullRequestOpened { number, url } => Self::PullRequestOpened {
                number: *number,
                url: url.clone(),
            },
            GitStep::PullRequestFound { number, url } => Self::PullRequestFound {
                number: *number,
                url: url.clone(),
            },
            GitStep::BranchUpdated { number, method } => Self::BranchUpdated {
                number: *number,
                method: match method {
                    UpdateMethod::Rebase => StoredUpdateMethod::Rebase,
                    UpdateMethod::Merge => StoredUpdateMethod::Merge,
                },
            },
            GitStep::PullRequestMerged { number, method } => Self::PullRequestMerged {
                number: *number,
                method: match method {
                    MergeMethod::Squash => StoredMergeMethod::Squash,
                    MergeMethod::Merge => StoredMergeMethod::Merge,
                    MergeMethod::Rebase => StoredMergeMethod::Rebase,
                },
            },
        }
    }
}

impl From<StoredGitStep> for GitStep {
    fn from(step: StoredGitStep) -> Self {
        match step {
            StoredGitStep::BranchCreated { branch } => Self::BranchCreated { branch },
            StoredGitStep::Committed { sha, subject } => Self::Committed { sha, subject },
            StoredGitStep::Pushed { remote, branch } => Self::Pushed { remote, branch },
            StoredGitStep::Pulled { commits } => Self::Pulled { commits },
            StoredGitStep::PullRequestOpened { number, url } => {
                Self::PullRequestOpened { number, url }
            }
            StoredGitStep::PullRequestFound { number, url } => {
                Self::PullRequestFound { number, url }
            }
            StoredGitStep::BranchUpdated { number, method } => Self::BranchUpdated {
                number,
                method: match method {
                    StoredUpdateMethod::Rebase => UpdateMethod::Rebase,
                    StoredUpdateMethod::Merge => UpdateMethod::Merge,
                },
            },
            StoredGitStep::PullRequestMerged { number, method } => Self::PullRequestMerged {
                number,
                method: match method {
                    StoredMergeMethod::Squash => MergeMethod::Squash,
                    StoredMergeMethod::Merge => MergeMethod::Merge,
                    StoredMergeMethod::Rebase => MergeMethod::Rebase,
                },
            },
        }
    }
}

/// The text a pull request is opened with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct StoredPullRequestText {
    title: String,
    body: String,
    draft: bool,
}

impl From<&PullRequestText> for StoredPullRequestText {
    fn from(text: &PullRequestText) -> Self {
        Self {
            title: text.title.clone(),
            body: text.body.clone(),
            draft: text.draft,
        }
    }
}

impl From<StoredPullRequestText> for PullRequestText {
    fn from(text: StoredPullRequestText) -> Self {
        Self {
            title: text.title,
            body: text.body,
            draft: text.draft,
        }
    }
}
