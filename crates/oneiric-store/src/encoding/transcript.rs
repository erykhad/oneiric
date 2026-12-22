//! How a transcript item (`transcript_recorded`, schema 8) is stored. Its
//! own types, mapped explicitly, for the same reason as the events'.
//!
//! A task's type, prompt and times, and what it used, came later (the
//! subagents pane): optional fields, absent in what earlier builds wrote,
//! and ignored by those builds, so they need no schema bump. So did when a
//! tool call ran, and what its result says besides its output. A workflow's
//! name and a subagent's model came with schema 20, as optional fields too.

use oneiric_core::{
    DiffHunk, FileChange, ItemKind, TaskEnded, TaskKind, TaskStarted, TaskStatus, TestRun,
    Timestamp, ToolCall, ToolKind, ToolResult, ToolStatus, TranscriptItem,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct StoredItem {
    /// The subagent's tool call it belongs to; absent for the thread's own
    /// conversation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent: Option<String>,
    /// The model that wrote a subagent's piece (schema 19).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(flatten)]
    kind: StoredKind,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum StoredKind {
    Text {
        text: String,
    },
    Thinking {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u64>,
    },
    ToolCall {
        id: String,
        tool: String,
        tool_kind: StoredToolKind,
        target: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        change: Option<StoredChange>,
        /// Milliseconds since the Unix epoch.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        started_at: Option<u64>,
    },
    ToolResult {
        id: String,
        status: StoredToolStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tests: Option<StoredTests>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        hunks: Vec<StoredHunk>,
    },
    TaskStarted {
        task_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_id: Option<String>,
        description: String,
        /// A subagent; if not, a command, unless it has a `workflow`.
        agent: bool,
        /// It is a workflow (schema 19).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workflow: Option<StoredWorkflow>,
        background: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_type: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prompt: Option<String>,
        /// Milliseconds since the Unix epoch.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        started_at: Option<u64>,
    },
    TaskEnded {
        task_id: String,
        status: StoredTaskStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u64>,
        /// Milliseconds since the Unix epoch.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ended_at: Option<u64>,
    },
}

#[derive(Debug, Serialize, Deserialize)]
struct StoredWorkflow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum StoredToolKind {
    Read,
    Edit,
    Write,
    Search,
    Command,
    Fetch,
    Agent,
    Plan,
    /// Schema 21.
    Threads,
    Other,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct StoredTests {
    passed: u32,
    failed: u32,
}

#[derive(Debug, Serialize, Deserialize)]
struct StoredHunk {
    old_start: u32,
    new_start: u32,
    lines: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct StoredChange {
    removed: String,
    added: String,
    lines_removed: u32,
    lines_added: u32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum StoredToolStatus {
    Succeeded,
    Failed,
    Denied,
    Stopped,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum StoredTaskStatus {
    Completed,
    Stopped,
    Failed,
}

impl From<&TranscriptItem> for StoredItem {
    fn from(item: &TranscriptItem) -> Self {
        let kind = match &item.kind {
            ItemKind::Text { text } => StoredKind::Text { text: text.clone() },
            ItemKind::Thinking { text, duration_ms } => StoredKind::Thinking {
                text: text.clone(),
                duration_ms: *duration_ms,
            },
            ItemKind::ToolCall(call) => StoredKind::ToolCall {
                id: call.id.clone(),
                tool: call.tool.clone(),
                tool_kind: call.kind.into(),
                target: call.target.clone(),
                change: call.change.as_ref().map(|change| StoredChange {
                    removed: change.removed.clone(),
                    added: change.added.clone(),
                    lines_removed: change.lines_removed,
                    lines_added: change.lines_added,
                }),
                started_at: call.started_at.map(Timestamp::as_millis),
            },
            ItemKind::ToolResult(result) => StoredKind::ToolResult {
                id: result.id.clone(),
                status: result.status.into(),
                output: result.output.clone(),
                detail: result.detail.clone(),
                tests: result.tests.map(|tests| StoredTests {
                    passed: tests.passed,
                    failed: tests.failed,
                }),
                hunks: result
                    .hunks
                    .iter()
                    .map(|hunk| StoredHunk {
                        old_start: hunk.old_start,
                        new_start: hunk.new_start,
                        lines: hunk.lines.clone(),
                    })
                    .collect(),
            },
            ItemKind::TaskStarted(started) => StoredKind::TaskStarted {
                task_id: started.task_id.clone(),
                tool_id: started.tool_id.clone(),
                description: started.description.clone(),
                agent: started.kind == TaskKind::Subagent,
                workflow: match &started.kind {
                    TaskKind::Workflow { name } => Some(StoredWorkflow { name: name.clone() }),
                    TaskKind::Subagent | TaskKind::Command => None,
                },
                background: started.background,
                agent_type: started.agent_type.clone(),
                prompt: started.prompt.clone(),
                started_at: started.started_at.map(Timestamp::as_millis),
            },
            ItemKind::TaskEnded(ended) => StoredKind::TaskEnded {
                task_id: ended.task_id.clone(),
                status: ended.status.into(),
                summary: ended.summary.clone(),
                tokens: ended.tokens,
                duration_ms: ended.duration_ms,
                ended_at: ended.ended_at.map(Timestamp::as_millis),
            },
        };
        Self {
            parent: item.parent.clone(),
            model: item.model.clone(),
            kind,
        }
    }
}

impl From<StoredItem> for TranscriptItem {
    fn from(stored: StoredItem) -> Self {
        let kind = match stored.kind {
            StoredKind::Text { text } => ItemKind::Text { text },
            StoredKind::Thinking { text, duration_ms } => ItemKind::Thinking { text, duration_ms },
            StoredKind::ToolCall {
                id,
                tool,
                tool_kind,
                target,
                change,
                started_at,
            } => ItemKind::ToolCall(ToolCall {
                id,
                tool,
                kind: tool_kind.into(),
                target,
                change: change.map(|change| FileChange {
                    removed: change.removed,
                    added: change.added,
                    lines_removed: change.lines_removed,
                    lines_added: change.lines_added,
                    // Its result has them.
                    hunks: Vec::new(),
                }),
                started_at: started_at.map(Timestamp::from_millis),
            }),
            StoredKind::ToolResult {
                id,
                status,
                output,
                detail,
                tests,
                hunks,
            } => ItemKind::ToolResult(ToolResult {
                id,
                status: status.into(),
                output,
                detail,
                tests: tests.map(|tests| TestRun {
                    passed: tests.passed,
                    failed: tests.failed,
                }),
                hunks: hunks
                    .into_iter()
                    .map(|hunk| DiffHunk {
                        old_start: hunk.old_start,
                        new_start: hunk.new_start,
                        lines: hunk.lines,
                    })
                    .collect(),
            }),
            StoredKind::TaskStarted {
                task_id,
                tool_id,
                description,
                agent,
                workflow,
                background,
                agent_type,
                prompt,
                started_at,
            } => ItemKind::TaskStarted(TaskStarted {
                task_id,
                tool_id,
                description,
                kind: match workflow {
                    Some(StoredWorkflow { name }) => TaskKind::Workflow { name },
                    None if agent => TaskKind::Subagent,
                    None => TaskKind::Command,
                },
                background,
                agent_type,
                prompt,
                started_at: started_at.map(Timestamp::from_millis),
            }),
            StoredKind::TaskEnded {
                task_id,
                status,
                summary,
                tokens,
                duration_ms,
                ended_at,
            } => ItemKind::TaskEnded(TaskEnded {
                task_id,
                status: status.into(),
                summary,
                tokens,
                duration_ms,
                ended_at: ended_at.map(Timestamp::from_millis),
            }),
        };
        Self {
            parent: stored.parent,
            model: stored.model,
            kind,
        }
    }
}

macro_rules! same_variants {
    ($stored:ident, $domain:ident { $($variant:ident),* }) => {
        impl From<$domain> for $stored {
            fn from(value: $domain) -> Self {
                match value { $($domain::$variant => Self::$variant),* }
            }
        }
        impl From<$stored> for $domain {
            fn from(value: $stored) -> Self {
                match value { $($stored::$variant => Self::$variant),* }
            }
        }
    };
}

same_variants!(
    StoredToolKind,
    ToolKind {
        Read,
        Edit,
        Write,
        Search,
        Command,
        Fetch,
        Agent,
        Plan,
        Threads,
        Other
    }
);
same_variants!(
    StoredToolStatus,
    ToolStatus {
        Succeeded,
        Failed,
        Denied,
        Stopped
    }
);
same_variants!(
    StoredTaskStatus,
    TaskStatus {
        Completed,
        Stopped,
        Failed
    }
);
