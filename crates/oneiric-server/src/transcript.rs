//! The transcript's side of the executor (ADR 0011): the one mapping
//! from the Claude adapter's transcript pieces to the core's items, and
//! the feed that carries what streams to the connections watching a
//! thread. What streams is never committed: it is replaced by the
//! finished piece, which is.

use oneiric_core::{
    DiffHunk, FileChange, ItemKind, TaskEnded, TaskKind, TaskStarted, TaskStatus, TestRun,
    ThreadId, ToolCall, ToolKind, ToolResult, ToolStatus, TranscriptItem,
};
use oneiric_provider_claude::{
    PieceKind, Streaming, TaskKind as ClaudeTask, TaskOutcome, ToolKind as ClaudeTool, ToolOutcome,
    TranscriptPiece,
};
use tokio::sync::broadcast;

/// What a thread's agent is writing now, to the connections watching it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveStreaming {
    pub thread_id: ThreadId,
    pub turn: u64,
    /// The reply or thought as far as it has got; `None` once nothing
    /// streams.
    pub streaming: Option<Streaming>,
}

/// Carries [`LiveStreaming`] from the executor to every connection.
/// Cheap to clone; a connection that falls behind skips to the latest.
#[derive(Debug, Clone)]
pub struct StreamingFeed(broadcast::Sender<LiveStreaming>);

impl Default for StreamingFeed {
    fn default() -> Self {
        Self(broadcast::channel(256).0)
    }
}

impl StreamingFeed {
    pub fn subscribe(&self) -> broadcast::Receiver<LiveStreaming> {
        self.0.subscribe()
    }

    pub(crate) fn send(&self, live: LiveStreaming) {
        // Nobody watching is fine.
        let _ = self.0.send(live);
    }
}

/// The core's item for a piece; a thought takes `thinking_ms`, how long
/// it streamed, if that is known.
pub(crate) fn item(piece: TranscriptPiece, thinking_ms: Option<u64>) -> TranscriptItem {
    let kind = match piece.kind {
        PieceKind::Text { text } => ItemKind::Text { text },
        PieceKind::Thinking { text } => ItemKind::Thinking {
            text,
            duration_ms: thinking_ms,
        },
        PieceKind::ToolCall(call) => ItemKind::ToolCall(ToolCall {
            id: call.id,
            tool: call.tool,
            kind: match call.kind {
                ClaudeTool::Read => ToolKind::Read,
                ClaudeTool::Edit => ToolKind::Edit,
                ClaudeTool::Write => ToolKind::Write,
                ClaudeTool::Search => ToolKind::Search,
                ClaudeTool::Command => ToolKind::Command,
                ClaudeTool::Fetch => ToolKind::Fetch,
                ClaudeTool::Agent => ToolKind::Agent,
                ClaudeTool::Plan => ToolKind::Plan,
                ClaudeTool::Threads => ToolKind::Threads,
                ClaudeTool::Other => ToolKind::Other,
            },
            target: call.target,
            change: call.change.map(|change| FileChange {
                removed: change.removed,
                added: change.added,
                lines_removed: change.lines_removed,
                lines_added: change.lines_added,
                // Its result says.
                hunks: Vec::new(),
            }),
            // `decide` stamps it as it commits.
            started_at: None,
        }),
        PieceKind::ToolResult(end) => ItemKind::ToolResult(ToolResult {
            id: end.id,
            status: match end.status {
                ToolOutcome::Succeeded => ToolStatus::Succeeded,
                ToolOutcome::Failed => ToolStatus::Failed,
                ToolOutcome::Denied => ToolStatus::Denied,
                ToolOutcome::Stopped => ToolStatus::Stopped,
            },
            output: end.output,
            detail: end.detail,
            tests: end.tests.map(|tests| TestRun {
                passed: tests.passed,
                failed: tests.failed,
            }),
            hunks: end
                .hunks
                .into_iter()
                .map(|hunk| DiffHunk {
                    old_start: hunk.old_start,
                    new_start: hunk.new_start,
                    lines: hunk.lines,
                })
                .collect(),
        }),
        PieceKind::TaskStarted {
            task_id,
            tool_id,
            description,
            kind,
            background,
            agent_type,
            prompt,
        } => ItemKind::TaskStarted(TaskStarted {
            task_id,
            tool_id,
            description,
            kind: match kind {
                ClaudeTask::Subagent => TaskKind::Subagent,
                ClaudeTask::Command => TaskKind::Command,
                ClaudeTask::Workflow { name } => TaskKind::Workflow { name },
            },
            background,
            agent_type,
            prompt,
            // `decide` stamps it as it commits.
            started_at: None,
        }),
        PieceKind::TaskEnded {
            task_id,
            status,
            summary,
            tokens,
            duration_ms,
        } => ItemKind::TaskEnded(TaskEnded {
            task_id,
            status: match status {
                TaskOutcome::Completed => TaskStatus::Completed,
                TaskOutcome::Stopped => TaskStatus::Stopped,
                TaskOutcome::Failed => TaskStatus::Failed,
            },
            summary,
            tokens,
            duration_ms,
            ended_at: None,
        }),
    };
    TranscriptItem {
        parent: piece.parent,
        model: piece.model,
        kind,
    }
}
