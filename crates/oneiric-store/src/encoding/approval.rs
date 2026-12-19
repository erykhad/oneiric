//! How what an approval asks and how it was answered are stored
//! (`approval_requested`, `approval_resolved`, the `answer_approval`
//! effect). Questions and plans came with schema 10; a request stored
//! before then reads as a tool call, and its answers as before. Own
//! types, mapped explicitly, for the same reason as the events'.

use oneiric_core::{
    Answer, ApprovalDecision, ApprovalOutcome, PlanMode, Question, QuestionOption, RequestKind,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum StoredPlanMode {
    Default,
    AcceptEdits,
}

/// How an approval ended, as stored in `approval_resolved`: a word for
/// the first three, as before schema 10, an object for the others.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum StoredApprovalOutcome {
    Allowed,
    Denied,
    Cancelled,
    Answered {
        answers: Vec<StoredAnswer>,
    },
    PlanApproved {
        mode: StoredPlanMode,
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
    Deny,
    Answer {
        answers: Vec<StoredAnswer>,
    },
    ApprovePlan {
        mode: StoredPlanMode,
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

impl From<PlanMode> for StoredPlanMode {
    fn from(mode: PlanMode) -> Self {
        match mode {
            PlanMode::Default => Self::Default,
            PlanMode::AcceptEdits => Self::AcceptEdits,
        }
    }
}

impl From<StoredPlanMode> for PlanMode {
    fn from(mode: StoredPlanMode) -> Self {
        match mode {
            StoredPlanMode::Default => Self::Default,
            StoredPlanMode::AcceptEdits => Self::AcceptEdits,
        }
    }
}

impl From<&ApprovalOutcome> for StoredApprovalOutcome {
    fn from(outcome: &ApprovalOutcome) -> Self {
        match outcome {
            ApprovalOutcome::Allowed => Self::Allowed,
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
            StoredDecision::Deny => Self::Deny,
            StoredDecision::Answer { answers: stored } => Self::Answer {
                answers: answers(stored),
            },
            StoredDecision::ApprovePlan { mode } => Self::ApprovePlan { mode: mode.into() },
            StoredDecision::KeepPlanning { feedback } => Self::KeepPlanning { feedback },
        }
    }
}
