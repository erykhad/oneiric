//! How git actions are stored (`git_action_started`, `git_step_done`,
//! `git_action_ended`, the `run_git_action` effect), since schema 15. Own
//! types, mapped explicitly, for the same reason as the events'.

use oneiric_core::{GitAction, GitStep};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum StoredGitAction {
    Commit,
    CommitAndPush,
    Push,
    Pull,
}

impl From<GitAction> for StoredGitAction {
    fn from(action: GitAction) -> Self {
        match action {
            GitAction::Commit => Self::Commit,
            GitAction::CommitAndPush => Self::CommitAndPush,
            GitAction::Push => Self::Push,
            GitAction::Pull => Self::Pull,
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
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum StoredGitStep {
    BranchCreated { branch: String },
    Committed { sha: String, subject: String },
    Pushed { remote: String, branch: String },
    Pulled { commits: u64 },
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
        }
    }
}
