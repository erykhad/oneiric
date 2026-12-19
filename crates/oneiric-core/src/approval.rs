//! Approvals: a provider asking, mid-turn, whether it may run one tool
//! call (an edit, a command), and the user's answer. A pending approval
//! belongs to its turn: the thread needs approval while any waits, and
//! the turn's end cancels whatever is left, so nothing waits forever.

use crate::Timestamp;

/// What the provider asked to do, as a client shows it. The adapter
/// works these words out from the provider's request; the input the
/// provider gets back stays with the process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalRequest {
    /// The provider's id for the request; answers name it.
    pub request_id: String,
    /// The tool, as the provider names it (`Bash`, `Edit`).
    pub tool: String,
    /// What it acts on, in one line: a command, a file.
    pub subject: String,
    /// What the provider says the call does, if it says.
    pub description: Option<String>,
}

/// A request waiting for the user's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingApproval {
    pub request: ApprovalRequest,
    pub requested_at: Timestamp,
}

/// The user's answer to an approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalDecision {
    /// Run the tool call, once.
    Allow,
    /// Do not run it; the provider is told the user declined.
    Deny,
}

/// How an approval ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalOutcome {
    Allowed,
    Denied,
    /// Nobody answered it: the provider withdrew it, or its turn ended
    /// (finished, failed, or interrupted by the daemon stopping) first.
    Cancelled,
}

impl From<ApprovalDecision> for ApprovalOutcome {
    fn from(decision: ApprovalDecision) -> Self {
        match decision {
            ApprovalDecision::Allow => Self::Allowed,
            ApprovalDecision::Deny => Self::Denied,
        }
    }
}
