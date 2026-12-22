//! How what an approval asks and how it was answered are stored
//! (`approval_requested`, `approval_resolved`, the `answer_approval`
//! effect). Questions and plans came with schema 10; a request stored
//! before then reads as a tool call, and its answers as before. What
//! "always allow" grants, and allowing always, came with schema 12; a
//! request stored before then offers nothing to always allow. Who asks
//! came with schema 20; before, it is not known to be a subagent. Own
//! types, mapped explicitly, for the same reason as the events'.

use oneiric_core::{
    AlwaysAllow, Answer, ApprovalDecision, ApprovalOutcome, Asker, NewThread, NewThreads,
    PermissionMode, Question, QuestionOption, RequestKind,
};
use serde::{Deserialize, Serialize};

/// What kind of answer a request wants; absent (a tool call) in every
/// request stored before schema 10.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum StoredRequestKind {
    #[default]
    Tool,
    Question {
        questions: Vec<StoredQuestion>,
    },
    Plan {
        plan: String,
    },
    /// Schema 21.
    Threads {
        threads: Vec<StoredNewThread>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        setup_script: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        commit: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        permission_mode: Option<StoredPermissionMode>,
    },
}

/// A thread an agent asks for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct StoredNewThread {
    title: String,
    task: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    worktree: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
}

impl StoredRequestKind {
    pub(super) fn is_tool(&self) -> bool {
        *self == Self::Tool
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct StoredQuestion {
    header: String,
    question: String,
    options: Vec<StoredOption>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    multi_select: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct StoredOption {
    label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct StoredAnswer {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    chosen: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    other: Option<String>,
}

/// The subagent that asked (schema 20).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct StoredAsker {
    agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agent_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    workflow: Option<String>,
}

impl From<&Asker> for StoredAsker {
    fn from(asker: &Asker) -> Self {
        Self {
            agent_id: asker.agent_id.clone(),
            agent_type: asker.agent_type.clone(),
            description: asker.description.clone(),
            workflow: asker.workflow.clone(),
        }
    }
}

impl From<StoredAsker> for Asker {
    fn from(asker: StoredAsker) -> Self {
        Self {
            agent_id: asker.agent_id,
            agent_type: asker.agent_type,
            description: asker.description,
            workflow: asker.workflow,
        }
    }
}

/// What "always allow" grants: a word for accepting edits, an object for
/// rules (schema 12).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum StoredAlways {
    AcceptEdits,
    Rules { label: String },
}

impl From<&AlwaysAllow> for StoredAlways {
    fn from(always: &AlwaysAllow) -> Self {
        match always {
            AlwaysAllow::AcceptEdits => Self::AcceptEdits,
            AlwaysAllow::Rules { label } => Self::Rules {
                label: label.clone(),
            },
        }
    }
}

impl From<StoredAlways> for AlwaysAllow {
    fn from(always: StoredAlways) -> Self {
        match always {
            StoredAlways::AcceptEdits => Self::AcceptEdits,
            StoredAlways::Rules { label } => Self::Rules { label },
        }
    }
}

/// A permission mode: an accepted plan's, or a thread's own (the
/// `permission_mode_set` event and the turn effects' `permission_mode`,
/// schema 12).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum StoredPermissionMode {
    Default,
    AcceptEdits,
    /// This and the rest: schema 19.
    Plan,
    Auto,
    DontAsk,
    BypassPermissions,
}

/// How an approval ended, as stored in `approval_resolved`: a word for
/// the first three, as before schema 10, an object for the others.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum StoredApprovalOutcome {
    Allowed,
    /// Schema 12.
    AllowedAlways,
    Denied,
    Cancelled,
    Answered {
        answers: Vec<StoredAnswer>,
    },
    PlanApproved {
        mode: StoredPermissionMode,
    },
    PlanSentBack {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        feedback: Option<String>,
    },
}

/// The user's answer, as stored in an `answer_approval` effect: a word
/// for allow and deny, as before schema 10, an object for the others.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum StoredDecision {
    Allow,
    /// Schema 12.
    AllowAlways,
    Deny,
    Answer {
        answers: Vec<StoredAnswer>,
    },
    ApprovePlan {
        mode: StoredPermissionMode,
    },
    KeepPlanning {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        feedback: Option<String>,
    },
}

impl From<&RequestKind> for StoredRequestKind {
    fn from(kind: &RequestKind) -> Self {
        match kind {
            RequestKind::Tool => Self::Tool,
            RequestKind::Question { questions } => Self::Question {
                questions: questions
                    .iter()
                    .map(|q| StoredQuestion {
                        header: q.header.clone(),
                        question: q.question.clone(),
                        options: q
                            .options
                            .iter()
                            .map(|o| StoredOption {
                                label: o.label.clone(),
                                description: o.description.clone(),
                            })
                            .collect(),
                        multi_select: q.multi_select,
                    })
                    .collect(),
            },
            RequestKind::Plan { plan } => Self::Plan { plan: plan.clone() },
            RequestKind::Threads(asked) => Self::Threads {
                threads: asked
                    .threads
                    .iter()
                    .map(|new| StoredNewThread {
                        title: new.title.clone(),
                        task: new.task.clone(),
                        worktree: new.worktree,
                        model: new.model.clone(),
                    })
                    .collect(),
                setup_script: asked.setup_script.clone(),
                commit: asked.commit.clone(),
                permission_mode: asked.permission_mode.map(Into::into),
            },
        }
    }
}

impl From<StoredRequestKind> for RequestKind {
    fn from(kind: StoredRequestKind) -> Self {
        match kind {
            StoredRequestKind::Tool => Self::Tool,
            StoredRequestKind::Question { questions } => Self::Question {
                questions: questions
                    .into_iter()
                    .map(|q| Question {
                        header: q.header,
                        question: q.question,
                        options: q
                            .options
                            .into_iter()
                            .map(|o| QuestionOption {
                                label: o.label,
                                description: o.description,
                            })
                            .collect(),
                        multi_select: q.multi_select,
                    })
                    .collect(),
            },
            StoredRequestKind::Plan { plan } => Self::Plan { plan },
            StoredRequestKind::Threads {
                threads,
                setup_script,
                commit,
                permission_mode,
            } => Self::Threads(NewThreads {
                threads: threads
                    .into_iter()
                    .map(|new| NewThread {
                        title: new.title,
                        task: new.task,
                        worktree: new.worktree,
                        model: new.model,
                    })
                    .collect(),
                setup_script,
                commit,
                permission_mode: permission_mode.map(Into::into),
            }),
        }
    }
}

fn stored_answers(answers: &[Answer]) -> Vec<StoredAnswer> {
    answers
        .iter()
        .map(|a| StoredAnswer {
            chosen: a.chosen.clone(),
            other: a.other.clone(),
        })
        .collect()
}

fn answers(stored: Vec<StoredAnswer>) -> Vec<Answer> {
    stored
        .into_iter()
        .map(|a| Answer {
            chosen: a.chosen,
            other: a.other,
        })
        .collect()
}

impl From<PermissionMode> for StoredPermissionMode {
    fn from(mode: PermissionMode) -> Self {
        match mode {
            PermissionMode::Default => Self::Default,
            PermissionMode::AcceptEdits => Self::AcceptEdits,
            PermissionMode::Plan => Self::Plan,
            PermissionMode::Auto => Self::Auto,
            PermissionMode::DontAsk => Self::DontAsk,
            PermissionMode::BypassPermissions => Self::BypassPermissions,
        }
    }
}

impl From<StoredPermissionMode> for PermissionMode {
    fn from(mode: StoredPermissionMode) -> Self {
        match mode {
            StoredPermissionMode::Default => Self::Default,
            StoredPermissionMode::AcceptEdits => Self::AcceptEdits,
            StoredPermissionMode::Plan => Self::Plan,
            StoredPermissionMode::Auto => Self::Auto,
            StoredPermissionMode::DontAsk => Self::DontAsk,
            StoredPermissionMode::BypassPermissions => Self::BypassPermissions,
        }
    }
}

impl From<&ApprovalOutcome> for StoredApprovalOutcome {
    fn from(outcome: &ApprovalOutcome) -> Self {
        match outcome {
            ApprovalOutcome::Allowed => Self::Allowed,
            ApprovalOutcome::AllowedAlways => Self::AllowedAlways,
            ApprovalOutcome::Denied => Self::Denied,
            ApprovalOutcome::Cancelled => Self::Cancelled,
            ApprovalOutcome::Answered { answers } => Self::Answered {
                answers: stored_answers(answers),
            },
            ApprovalOutcome::PlanApproved { mode } => Self::PlanApproved {
                mode: (*mode).into(),
            },
            ApprovalOutcome::PlanSentBack { feedback } => Self::PlanSentBack {
                feedback: feedback.clone(),
            },
        }
    }
}

impl From<StoredApprovalOutcome> for ApprovalOutcome {
    fn from(outcome: StoredApprovalOutcome) -> Self {
        match outcome {
            StoredApprovalOutcome::Allowed => Self::Allowed,
            StoredApprovalOutcome::AllowedAlways => Self::AllowedAlways,
            StoredApprovalOutcome::Denied => Self::Denied,
            StoredApprovalOutcome::Cancelled => Self::Cancelled,
            StoredApprovalOutcome::Answered { answers: stored } => Self::Answered {
                answers: answers(stored),
            },
            StoredApprovalOutcome::PlanApproved { mode } => {
                Self::PlanApproved { mode: mode.into() }
            }
            StoredApprovalOutcome::PlanSentBack { feedback } => Self::PlanSentBack { feedback },
        }
    }
}

impl From<&ApprovalDecision> for StoredDecision {
    fn from(decision: &ApprovalDecision) -> Self {
        match decision {
            ApprovalDecision::Allow => Self::Allow,
            ApprovalDecision::AllowAlways => Self::AllowAlways,
            ApprovalDecision::Deny => Self::Deny,
            ApprovalDecision::Answer { answers } => Self::Answer {
                answers: stored_answers(answers),
            },
            ApprovalDecision::ApprovePlan { mode } => Self::ApprovePlan {
                mode: (*mode).into(),
            },
            ApprovalDecision::KeepPlanning { feedback } => Self::KeepPlanning {
                feedback: feedback.clone(),
            },
        }
    }
}

impl From<StoredDecision> for ApprovalDecision {
    fn from(decision: StoredDecision) -> Self {
        match decision {
            StoredDecision::Allow => Self::Allow,
            StoredDecision::AllowAlways => Self::AllowAlways,
            StoredDecision::Deny => Self::Deny,
            StoredDecision::Answer { answers: stored } => Self::Answer {
                answers: answers(stored),
            },
            StoredDecision::ApprovePlan { mode } => Self::ApprovePlan { mode: mode.into() },
            StoredDecision::KeepPlanning { feedback } => Self::KeepPlanning { feedback },
        }
    }
}
