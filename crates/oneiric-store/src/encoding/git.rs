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
    Fetch,
    Uncommit,
    /// Schema 19.
    UndoTurn {
        turn: u64,
    },
}

impl From<GitAction> for StoredGitAction {
    fn from(action: GitAction) -> Self {
        match action {
            GitAction::Commit => Self::Commit,
            GitAction::CommitAndPush => Self::CommitAndPush,
            GitAction::Push => Self::Push,
            GitAction::Pull => Self::Pull,
            GitAction::Fetch => Self::Fetch,
            GitAction::Uncommit => Self::Uncommit,
            GitAction::UndoTurn { turn } => Self::UndoTurn { turn },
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
            StoredGitAction::Fetch => Self::Fetch,
            StoredGitAction::Uncommit => Self::Uncommit,
            StoredGitAction::UndoTurn { turn } => Self::UndoTurn { turn },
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
    Fetched {
        remote: String,
    },
    Uncommitted {
        sha: String,
        subject: String,
    },
    /// Schema 19.
    TurnUndone {
        files: u64,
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
            GitStep::Fetched { remote } => Self::Fetched {
                remote: remote.clone(),
            },
            GitStep::Uncommitted { sha, subject } => Self::Uncommitted {
                sha: sha.clone(),
                subject: subject.clone(),
            },
            GitStep::TurnUndone { files } => Self::TurnUndone { files: *files },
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
            StoredGitStep::Fetched { remote } => Self::Fetched { remote },
            StoredGitStep::Uncommitted { sha, subject } => Self::Uncommitted { sha, subject },
            StoredGitStep::TurnUndone { files } => Self::TurnUndone { files },
        }
    }
}
