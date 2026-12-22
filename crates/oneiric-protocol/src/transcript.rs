//! A thread's transcript, as clients show its conversation (ADR 0011).
//!
//! The daemon folds each turn into entries and sends them as data: what a
//! tool call does (its kind) and acts on (its target), how it went, a
//! turn's outcome and whether the user stopped it. A client lays the
//! entries out; it decides only what is open and what is scrolled to.
//!
//! An entry's index in its turn never changes: a change names the one
//! entry it added or changed ([`TranscriptChange`]).
//!
//! A thread's tasks ([`WireTask`]) are the subagents, background commands
//! and workflows its turns started, each as the daemon says it stands; a
//! subagent's own conversation is entries like a turn's, whose indexes
//! never change either.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::composer::WireAttachment;
use crate::{WireAnswer, WireAsker, WirePermissionMode, WireRequestKind};

/// One turn of a thread: the user's message, what the agent showed, and
/// how it ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireTurn {
    #[serde(flatten)]
    pub header: WireTurnHeader,
    pub entries: Vec<WireEntry>,
}

/// A turn's own fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireTurnHeader {
    /// Its number in the thread, from 1.
    pub turn: u64,
    /// The user's message; left out for a turn the agent began itself
    /// (going on with a background task that ended).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// What the user attached to the message; left out with nothing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<WireAttachment>,
    pub started_at_ms: u64,
    /// How it ended; left out while it runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ending: Option<WireTurnEnding>,
}

/// How a turn ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireTurnEnding {
    pub outcome: WireTurnOutcome,
    pub ended_at_ms: u64,
    /// What it used, if the agent said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<WireTurnUsage>,
    /// The model that answered, in the words to show (`Opus 5.5`), if the
    /// agent said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// How a turn ended, in the words a client shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireTurnOutcome {
    Completed,
    /// Stopped before it finished: by the user (`by_user`), or because
    /// the daemon stopped while it ran.
    Interrupted {
        by_user: bool,
    },
    /// A plan's usage limit stopped it; it resets at `resets_at_ms` if
    /// known. `message` is the agent's own words, if it gave any.
    UsageLimited {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resets_at_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    /// It failed: `message` says why, and `details` are the lines under
    /// it (the last lines the agent wrote to stderr), if any.
    Failed {
        message: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        details: Vec<String>,
    },
}

/// What a turn used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireTurnUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_creation_input_tokens: u64,
    pub cache_read_input_tokens: u64,
    /// In millionths of a US dollar, if the agent said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_micro_usd: Option<u64>,
}

/// One thing a turn shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireEntry {
    /// A block of the agent's reply, in Markdown.
    Text { text: String },
    /// The agent thought: what it showed of it (often nothing), and how
    /// long it took, if known.
    Thinking {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u64>,
    },
    /// A tool call, with its result once there is one.
    Tool(WireToolCall),
    /// The agent asked for the user's say: to run a tool call, its
    /// questions, its plan (`request`). `outcome` is left out while it waits
    /// (the thread's row lists it, to answer).
    Approval {
        request_id: String,
        tool: String,
        subject: String,
        /// The tool call it asks about, if the agent said.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_call: Option<String>,
        /// The subagent that asked; left out when the thread's own agent
        /// did.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        asked_by: Option<WireAsker>,
        /// What kind of answer it wants (as the row's `kind`); left out
        /// for a tool call.
        #[serde(default, skip_serializing_if = "WireRequestKind::is_tool")]
        request: WireRequestKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        outcome: Option<WireApprovalOutcome>,
    },
    /// A tool call refused at once, without asking, for `reason`.
    Denied { tool: String, reason: String },
    /// The turn waited for a plan's usage limit to reset, at
    /// `resets_at_ms` if known; `over` once it went on.
    UsageLimitWait {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resets_at_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        over: bool,
    },
    /// A background task, started in an earlier turn, ended.
    TaskEnded {
        /// What it did, if this page or an earlier change said.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        status: WireTaskStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
    },
    /// A git action the user ran from the git button after the turn
    /// (ADR 0017): its steps so far and how it went.
    Git(crate::git::WireGitRun),
}

/// A tool call and how it went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireToolCall {
    /// The agent's id for the call.
    pub id: String,
    /// The tool, as the agent names it (`Bash`, `Edit`).
    pub tool: String,
    pub tool_kind: WireToolKind,
    /// What it acts on, in one line: a file, a command, a pattern.
    pub target: String,
    /// For a change to a file: what it replaces and with what.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<WireFileChange>,
    /// How it went; left out while it runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<WireToolStatus>,
    /// What it printed or returned, shortened by the daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// What came of it in a few words (`64 lines`, `6 passed`, `exit code
    /// 1`), if the daemon can say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// The tests it ran, for a command whose output sums them up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tests: Option<WireTestRun>,
    /// When it was made; left out for one from before calls were timed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at_ms: Option<u64>,
    /// It started a task that runs in the background.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub background: bool,
}

/// How many tests a command ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireTestRun {
    pub passed: u32,
    pub failed: u32,
}

/// What kind of thing a tool call does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireToolKind {
    Read,
    Edit,
    Write,
    Search,
    Command,
    Fetch,
    /// Starts a subagent.
    Agent,
    /// Updates the agent's plan or to-do list.
    Plan,
    /// Creates threads; those whose `created_by` names the call are its.
    Threads,
    Other,
}

/// A change to a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireFileChange {
    /// The text it replaces (empty for a new file), shortened.
    pub removed: String,
    /// The text it puts there, shortened.
    pub added: String,
    pub lines_removed: u32,
    pub lines_added: u32,
    /// Where in the file it went, once known: its lines with a few around
    /// them, to show in place of `removed` and `added`. Left out for a new
    /// file, and for a change too long to send so.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hunks: Vec<WireDiffHunk>,
}

/// Lines of a file a change touched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireDiffHunk {
    /// The number of its first line before the change, and after it.
    pub old_start: u32,
    pub new_start: u32,
    /// Its lines, each starting with ` ` (kept), `-` (removed) or `+`
    /// (added).
    pub lines: Vec<String>,
}

/// How a tool call went.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireToolStatus {
    Succeeded,
    Failed,
    /// The user (or a rule) did not allow it.
    Denied,
    /// It was stopped while it ran.
    Stopped,
}

/// How an approval was answered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireApprovalOutcome {
    Allowed,
    /// Allowed, with what the request's `always` granted.
    AllowedAlways,
    Denied,
    /// Nobody answered it: the agent withdrew it, or the turn ended first.
    Cancelled,
    /// The questions were answered, one answer per question (a skipped
    /// one has neither choices nor words).
    Answered {
        answers: Vec<WireAnswer>,
    },
    /// The plan was accepted, leaving plan mode in `mode`.
    PlanApproved {
        mode: WirePermissionMode,
    },
    /// The plan was sent back, with what to change if the user said.
    PlanSentBack {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        feedback: Option<String>,
    },
}

/// How a task ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireTaskStatus {
    Completed,
    Stopped,
    Failed,
}

/// One change to a turn: its fields as they now are, and the entry it
/// added or changed, if it did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TranscriptChange {
    pub turn: WireTurnHeader,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<WireEntryAt>,
}

/// An entry and its index in its turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireEntryAt {
    pub index: u32,
    pub entry: WireEntry,
}

/// What the agent is writing now, as far as it has got.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireStreaming {
    /// A thought (`true`) or the reply.
    pub thinking: bool,
    pub text: String,
}

/// A subagent, a background command or a workflow a thread's turn
/// started, as it stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireTask {
    /// The agent's id for it.
    pub task_id: String,
    pub kind: WireTaskKind,
    /// The tool call that started it, if the agent said: a client shows
    /// on that call's row how the task stands.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call: Option<String>,
    /// What it does, in the agent's words.
    pub description: String,
    /// A subagent's type (`general-purpose`), if the agent said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_type: Option<String>,
    /// The model its subagent runs, in the words to show (`Haiku 5.5`),
    /// once known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// A workflow's name, if the agent said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_name: Option<String>,
    /// It runs in the background: its turn may end before it does.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub background: bool,
    /// The turn that started it.
    pub turn: u64,
    /// How it ended; left out while it runs. One the daemon knows cannot
    /// be running any more (its agent's process is gone) is `stopped`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<WireTaskStatus>,
    /// When it started, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at_ms: Option<u64>,
    /// When it ended, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at_ms: Option<u64>,
    /// How long it ran, once it ended, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// How many tool calls its subagent made.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub tool_uses: u32,
    /// How many tokens its subagent used, once it ended, if the agent
    /// said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<u64>,
    /// What its subagent is doing: its latest tool call, while it runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<WireTaskActivity>,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// What a task is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireTaskKind {
    /// A subagent: it has a conversation of its own.
    Subagent,
    /// A command run in the background: only its status is shown.
    Command,
    /// A script that starts agents of its own: only its name
    /// (`workflow_name`) and status are shown.
    Workflow,
}

/// A running subagent's latest tool call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireTaskActivity {
    pub tool: String,
    pub tool_kind: WireToolKind,
    /// What it acts on, in one line.
    pub target: String,
}
