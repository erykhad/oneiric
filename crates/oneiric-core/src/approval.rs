//! Approvals: a provider asking, mid-turn, for the user's say before it
//! goes on: whether it may run one tool call (an edit, a command), its
//! questions to answer, or its plan to accept. A pending request belongs
//! to its turn: the thread needs approval while any waits, and the
//! turn's end cancels whatever is left, so nothing waits forever.

use crate::{NewThreads, Timestamp};

/// What the provider asked, as a client shows it. The adapter works these
/// words out from the provider's request; the input the provider gets
/// back stays with the process.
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
    /// The tool call it asks about (the provider's id for it), if the
    /// provider says: a question's or a plan's card stands for its call.
    pub tool_call: Option<String>,
    /// The subagent that asks; `None` when the thread's own agent does.
    pub asked_by: Option<Asker>,
    /// What kind of answer it wants.
    pub kind: RequestKind,
    /// What allowing it always would grant, if the provider suggests a
    /// grant it can keep (a tool call only); then the request also takes
    /// [`ApprovalDecision::AllowAlways`].
    pub always: Option<AlwaysAllow>,
}

/// The subagent a request comes from. The adapter resolves its name as it
/// asks, so the request says who asked wherever it is shown. One it does
/// not know has only its id: a subagent asks, and nothing says which.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asker {
    /// The provider's id for it: its task's ([`crate::Task::task_id`]),
    /// unless it is a workflow's agent, which is no task.
    pub agent_id: String,
    /// Its type (`general-purpose`).
    pub agent_type: Option<String>,
    /// What it was started to do; for a workflow's agent, its label.
    pub description: Option<String>,
    /// The name of the workflow that started it, if one did.
    pub workflow: Option<String>,
}

/// What "always allow" grants, as the provider suggests it. The provider
/// gets its own suggestion back; the core keeps only what the thread
/// itself must remember.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AlwaysAllow {
    /// The thread accepts edits from now on: its permission mode becomes
    /// [`PermissionMode::AcceptEdits`], which its next starts set again.
    AcceptEdits,
    /// The provider keeps rules that allow calls like this one (Claude in
    /// the project's settings file); `label` words what they cover
    /// (`cargo test`).
    Rules { label: String },
}

/// What kind of answer a request wants.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum RequestKind {
    /// Allow or deny one tool call.
    #[default]
    Tool,
    /// Answers to the provider's questions, one per question.
    Question { questions: Vec<Question> },
    /// Whether to accept its plan (Markdown) and leave plan mode.
    Plan { plan: String },
    /// Whether it may create these threads, which are many (ADR 0026).
    Threads(NewThreads),
}

/// One question the provider asks, with the options it offers. The user
/// may also answer in words of their own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    /// A short label for it ("Storage").
    pub header: String,
    /// The question itself.
    pub question: String,
    pub options: Vec<QuestionOption>,
    /// Any number of options may be chosen, not just one.
    pub multi_select: bool,
}

/// An option a question offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestionOption {
    pub label: String,
    /// What choosing it means.
    pub description: String,
}

/// The user's answer to one question: the options chosen (by label) and
/// what they typed. Neither: the question was skipped.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Answer {
    pub chosen: Vec<String>,
    pub other: Option<String>,
}

impl Answer {
    /// The user skipped the question.
    pub fn is_skipped(&self) -> bool {
        self.chosen.is_empty() && self.other.is_none()
    }
}

/// A permission mode a thread keeps as its own (`Thread::permission_mode`):
/// the one the user picked for it, the one an accepted plan leaves plan
/// mode in, or accepting edits from an approval's "always allow".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionMode {
    /// Edits and commands that are not read-only ask first (supervised).
    Default,
    /// File edits go ahead without asking.
    AcceptEdits,
    /// The provider only reads and plans; a plan is accepted before it
    /// changes anything.
    Plan,
    /// The provider decides which calls to ask about.
    Auto,
    /// What the provider's own settings do not allow is denied unasked.
    DontAsk,
    /// Every call goes ahead without asking.
    BypassPermissions,
}

/// A request waiting for the user's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingApproval {
    pub request: ApprovalRequest,
    pub requested_at: Timestamp,
}

/// The user's answer to a request. Which ones fit depends on its kind:
/// a tool call takes allow or deny, questions take their answers (or a
/// deny), a plan is accepted or sent back (or denied).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalDecision {
    /// Run the tool call, once.
    Allow,
    /// Run the tool call, and grant what the request's `always` says, so
    /// the same kind of call stops asking.
    AllowAlways,
    /// Do not run it; the provider is told the user declined.
    Deny,
    /// The answers to the questions, in their order.
    Answer { answers: Vec<Answer> },
    /// Accept the plan and leave plan mode in `mode`.
    ApprovePlan { mode: PermissionMode },
    /// Keep planning: with `feedback`, the provider is told what to
    /// change and goes on planning in the same turn; without, the turn
    /// stops (as Zed's "No, keep planning" does).
    KeepPlanning { feedback: Option<String> },
}

/// How a request ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalOutcome {
    Allowed,
    /// Allowed, with what the request's `always` grants.
    AllowedAlways,
    Denied,
    /// Nobody answered it: the provider withdrew it, or its turn ended
    /// (finished, failed, or interrupted by the daemon stopping) first.
    Cancelled,
    /// The questions were answered (some may have been skipped).
    Answered {
        answers: Vec<Answer>,
    },
    /// The plan was accepted, leaving plan mode in `mode`.
    PlanApproved {
        mode: PermissionMode,
    },
    /// The plan was sent back, with what to change if the user said.
    PlanSentBack {
        feedback: Option<String>,
    },
}

impl From<ApprovalDecision> for ApprovalOutcome {
    fn from(decision: ApprovalDecision) -> Self {
        match decision {
            ApprovalDecision::Allow => Self::Allowed,
            ApprovalDecision::AllowAlways => Self::AllowedAlways,
            ApprovalDecision::Deny => Self::Denied,
            ApprovalDecision::Answer { answers } => Self::Answered { answers },
            ApprovalDecision::ApprovePlan { mode } => Self::PlanApproved { mode },
            ApprovalDecision::KeepPlanning { feedback } => Self::PlanSentBack { feedback },
        }
    }
}
