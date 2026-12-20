//! How git actions are stored (`git_action_started`, `git_step_done`,
//! `git_action_ended`, the `run_git_action` effect), since schema 15;
//! merging (the `merge` action, the `merged` and `worktree_removed`
//! steps) since 16. Own types, mapped explicitly, for the same reason as
//! the events'.

use oneiric_core::{GitAction, GitStep, MergeOptions, MergeStrategy};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum StoredGitAction {
    Commit,
    CommitAndPush,
    Push,
    Pull,
    /// Schema 16.
    Merge {
        strategy: StoredMergeStrategy,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        push: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        remove_worktree: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum StoredMergeStrategy {
    Squash,
    Rebase,
    MergeCommit,
}

impl From<GitAction> for StoredGitAction {
    fn from(action: GitAction) -> Self {
        match action {
            GitAction::Commit => Self::Commit,
            GitAction::CommitAndPush => Self::CommitAndPush,
            GitAction::Push => Self::Push,
            GitAction::Pull => Self::Pull,
            GitAction::Merge(merge) => Self::Merge {
                strategy: match merge.strategy {
                    MergeStrategy::Squash => StoredMergeStrategy::Squash,
                    MergeStrategy::Rebase => StoredMergeStrategy::Rebase,
                    MergeStrategy::MergeCommit => StoredMergeStrategy::MergeCommit,
                },
                push: merge.push,
                remove_worktree: merge.remove_worktree,
            },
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
            StoredGitAction::Merge {
                strategy,
                push,
                remove_worktree,
            } => Self::Merge(MergeOptions {
                strategy: match strategy {
                    StoredMergeStrategy::Squash => MergeStrategy::Squash,
                    StoredMergeStrategy::Rebase => MergeStrategy::Rebase,
                    StoredMergeStrategy::MergeCommit => MergeStrategy::MergeCommit,
                },
                push,
                remove_worktree,
            }),
        }
    }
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
    /// Schema 16.
    Merged {
        into: String,
        sha: String,
        commits: u64,
    },
    /// Schema 16.
    WorktreeRemoved,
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
            GitStep::Merged { into, sha, commits } => Self::Merged {
                into: into.clone(),
                sha: sha.clone(),
                commits: *commits,
            },
            GitStep::WorktreeRemoved => Self::WorktreeRemoved,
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
            StoredGitStep::Merged { into, sha, commits } => Self::Merged { into, sha, commits },
            StoredGitStep::WorktreeRemoved => Self::WorktreeRemoved,
        }
    }
}
