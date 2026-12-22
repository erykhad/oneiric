//! Transcripts onto the wire (ADR 0011): the core's folded turns and the
//! engine's pages and changes as [`WireTurn`]s, and what streams; a
//! thread's tasks as [`WireTask`]s, and a subagent's conversation.

use oneiric_core::{
    ApprovalOutcome, Entry, Task, TaskState, TaskStatus, ToolKind, ToolStatus, TurnEnding,
    TurnOutcome, TurnTranscript,
};
use oneiric_engine::{
    SubagentPage, TaskChange, TaskList, TranscriptChange, TranscriptPage, TurnHeader,
};
use oneiric_protocol::ServerMessage;
use oneiric_protocol::transcript::{
    self as wire, WireApprovalOutcome, WireDiffHunk, WireEntry, WireEntryAt, WireFileChange,
    WireStreaming, WireTask, WireTaskActivity, WireTaskKind, WireTaskStatus, WireTestRun,
    WireToolCall, WireToolKind, WireToolStatus, WireTurn, WireTurnEnding, WireTurnHeader,
    WireTurnOutcome, WireTurnUsage,
};

use crate::transcript::LiveStreaming;

pub(crate) fn page(page: &TranscriptPage, before: Option<u64>) -> ServerMessage {
    ServerMessage::TranscriptPage {
        thread_id: super::thread_id_to_wire(page.thread_id),
        before,
        seq: page.seq,
        turns: page.turns.iter().map(turn).collect(),
        earlier: page.earlier,
    }
}

pub(crate) fn change(change: &TranscriptChange) -> ServerMessage {
    ServerMessage::TranscriptChanged {
        thread_id: super::thread_id_to_wire(change.thread_id),
        seq: change.seq,
        change: Box::new(wire::TranscriptChange {
            turn: header(&change.turn),
            entry: change.entry.as_ref().map(|(index, entry)| WireEntryAt {
                index: u32::try_from(*index).unwrap_or(u32::MAX),
                entry: self::entry(entry),
            }),
        }),
    }
}

pub(crate) fn streaming(live: &LiveStreaming) -> ServerMessage {
    ServerMessage::TranscriptStreaming {
        thread_id: super::thread_id_to_wire(live.thread_id),
        turn: live.turn,
        streaming: live.streaming.as_ref().map(|streaming| WireStreaming {
            thinking: streaming.thinking,
            text: streaming.text.clone(),
        }),
    }
}

pub(crate) fn tasks(list: &TaskList) -> ServerMessage {
    ServerMessage::Tasks {
        thread_id: super::thread_id_to_wire(list.thread_id),
        seq: list.seq,
        tasks: list.tasks.iter().map(task).collect(),
    }
}

/// A subagent's conversation; `task_id` asked for, which the thread may
/// not have (then it has no entries).
pub(crate) fn subagent(
    thread_id: oneiric_core::ThreadId,
    task_id: &str,
    page: Option<&SubagentPage>,
) -> ServerMessage {
    ServerMessage::SubagentTranscript {
        thread_id: super::thread_id_to_wire(thread_id),
        task_id: task_id.to_owned(),
        seq: page.map_or(0, |page| page.seq),
        prompt: page.and_then(|page| page.task.prompt.clone()),
        entries: page
            .map(|page| page.entries.iter().map(entry).collect())
            .unwrap_or_default(),
    }
}

pub(crate) fn task_change(change: &TaskChange) -> ServerMessage {
    match change {
        TaskChange::Task {
            thread_id,
            seq,
            task,
        } => ServerMessage::TaskChanged {
            thread_id: super::thread_id_to_wire(*thread_id),
            seq: *seq,
            task: self::task(task),
        },
        TaskChange::Entry {
            thread_id,
            seq,
            task_id,
            index,
            entry,
        } => ServerMessage::SubagentChanged {
            thread_id: super::thread_id_to_wire(*thread_id),
            task_id: task_id.clone(),
            seq: *seq,
            entry: Box::new(WireEntryAt {
                index: u32::try_from(*index).unwrap_or(u32::MAX),
                entry: self::entry(entry),
            }),
        },
    }
}

/// A task as a client shows it: one the daemon knows cannot be running
/// is stopped, and one that ended says how long it ran (the agent's
/// figure, else from when it started and ended).
fn task(task: &Task) -> WireTask {
    let running = task.state == TaskState::Running;
    let status = match task.state {
        TaskState::Running => None,
        TaskState::Ended(status) => Some(task_status(status)),
        TaskState::Lost => Some(WireTaskStatus::Stopped),
    };
    let duration_ms = task.duration_ms.or_else(|| {
        let (started, ended) = (task.started_at?, task.ended_at?);
        Some(ended.as_millis().saturating_sub(started.as_millis()))
    });
    WireTask {
        task_id: task.task_id.clone(),
        kind: if task.agent {
            WireTaskKind::Subagent
        } else {
            WireTaskKind::Command
        },
        description: task.description.clone(),
        agent_type: task.agent_type.clone(),
        background: task.background,
        turn: task.turn,
        status,
        started_at_ms: task.started_at.map(|at| at.as_millis()),
        ended_at_ms: task.ended_at.map(|at| at.as_millis()),
        duration_ms: duration_ms.filter(|_| !running),
        tool_uses: task.tool_uses,
        tokens: task.tokens,
        activity: task
            .last_tool
            .as_ref()
            .filter(|_| running)
            .map(|tool| WireTaskActivity {
                tool: tool.tool.clone(),
                tool_kind: tool_kind(tool.kind),
                target: tool.target.clone(),
            }),
    }
}

fn task_status(status: TaskStatus) -> WireTaskStatus {
    match status {
        TaskStatus::Completed => WireTaskStatus::Completed,
        TaskStatus::Stopped => WireTaskStatus::Stopped,
        TaskStatus::Failed => WireTaskStatus::Failed,
    }
}

fn tool_kind(kind: ToolKind) -> WireToolKind {
    match kind {
        ToolKind::Read => WireToolKind::Read,
        ToolKind::Edit => WireToolKind::Edit,
        ToolKind::Write => WireToolKind::Write,
        ToolKind::Search => WireToolKind::Search,
        ToolKind::Command => WireToolKind::Command,
        ToolKind::Fetch => WireToolKind::Fetch,
        ToolKind::Agent => WireToolKind::Agent,
        ToolKind::Plan => WireToolKind::Plan,
        ToolKind::Other => WireToolKind::Other,
    }
}

fn turn(turn: &TurnTranscript) -> WireTurn {
    WireTurn {
        header: header(&TurnHeader::from(turn)),
        entries: turn.entries.iter().map(entry).collect(),
    }
}

fn header(header: &TurnHeader) -> WireTurnHeader {
    WireTurnHeader {
        turn: header.turn,
        prompt: header.prompt.clone(),
        attachments: super::composer::attachments(&header.attachments),
        started_at_ms: header.started_at.as_millis(),
        ending: header
            .ending
            .as_ref()
            .map(|ending| self::ending(ending, header.stop_requested)),
    }
}

/// A turn's ending, worded: whether the user stopped an interrupted turn
/// (if not, the daemon stopped while it ran), and a failure's first line
/// apart from the lines under it (the last of `claude`'s stderr).
fn ending(ending: &TurnEnding, stop_requested: bool) -> WireTurnEnding {
    let outcome = match &ending.outcome {
        TurnOutcome::Completed => WireTurnOutcome::Completed,
        TurnOutcome::Interrupted => WireTurnOutcome::Interrupted {
            by_user: stop_requested,
        },
        TurnOutcome::UsageLimited { resets_at } => WireTurnOutcome::UsageLimited {
            resets_at_ms: resets_at.map(|at| at.as_millis()),
            message: ending.reply.clone(),
        },
        TurnOutcome::Failed { message } => {
            let mut lines = message.lines();
            let first = lines.next().unwrap_or_default();
            WireTurnOutcome::Failed {
                message: first.strip_suffix(':').unwrap_or(first).to_owned(),
                details: lines.map(str::to_owned).collect(),
            }
        }
    };
    WireTurnEnding {
        outcome,
        ended_at_ms: ending.ended_at.as_millis(),
        usage: ending.usage.map(|usage| WireTurnUsage {
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            cache_creation_input_tokens: usage.cache_creation_input_tokens,
            cache_read_input_tokens: usage.cache_read_input_tokens,
            cost_micro_usd: usage.cost_micro_usd,
        }),
        model: ending.model.as_deref().map(super::composer::model_label),
    }
}

fn entry(entry: &Entry) -> WireEntry {
    match entry {
        Entry::Text { text } => WireEntry::Text { text: text.clone() },
        Entry::Thinking { text, duration_ms } => WireEntry::Thinking {
            text: text.clone(),
            duration_ms: *duration_ms,
        },
        Entry::Tool {
            call,
            status,
            output,
            detail,
            tests,
            background,
        } => WireEntry::Tool(WireToolCall {
            id: call.id.clone(),
            tool: call.tool.clone(),
            tool_kind: tool_kind(call.kind),
            target: call.target.clone(),
            change: call.change.as_ref().map(|change| WireFileChange {
                removed: change.removed.clone(),
                added: change.added.clone(),
                lines_removed: change.lines_removed,
                lines_added: change.lines_added,
                hunks: change
                    .hunks
                    .iter()
                    .map(|hunk| WireDiffHunk {
                        old_start: hunk.old_start,
                        new_start: hunk.new_start,
                        lines: hunk.lines.clone(),
                    })
                    .collect(),
            }),
            started_at_ms: call.started_at.map(oneiric_core::Timestamp::as_millis),
            status: status.map(|status| match status {
                ToolStatus::Succeeded => WireToolStatus::Succeeded,
                ToolStatus::Failed => WireToolStatus::Failed,
                ToolStatus::Denied => WireToolStatus::Denied,
                ToolStatus::Stopped => WireToolStatus::Stopped,
            }),
            output: output.clone(),
            detail: detail.clone(),
            tests: tests.map(|tests| WireTestRun {
                passed: tests.passed,
                failed: tests.failed,
            }),
            background: *background,
        }),
        Entry::Approval { request, outcome } => WireEntry::Approval {
            request_id: request.request_id.clone(),
            tool: request.tool.clone(),
            subject: request.subject.clone(),
            tool_call: request.tool_call.clone(),
            request: super::request_kind(&request.kind),
            outcome: outcome.as_ref().map(|outcome| match outcome {
                ApprovalOutcome::Allowed => WireApprovalOutcome::Allowed,
                ApprovalOutcome::AllowedAlways => WireApprovalOutcome::AllowedAlways,
                ApprovalOutcome::Denied => WireApprovalOutcome::Denied,
                ApprovalOutcome::Cancelled => WireApprovalOutcome::Cancelled,
                ApprovalOutcome::Answered { answers } => WireApprovalOutcome::Answered {
                    answers: super::wire_answers(answers),
                },
                ApprovalOutcome::PlanApproved { mode } => WireApprovalOutcome::PlanApproved {
                    mode: super::wire_permission_mode(*mode),
                },
                ApprovalOutcome::PlanSentBack { feedback } => WireApprovalOutcome::PlanSentBack {
                    feedback: feedback.clone(),
                },
            }),
        },
        Entry::Denied { tool, reason } => WireEntry::Denied {
            tool: tool.clone(),
            reason: reason.clone(),
        },
        Entry::UsageLimitWait { resets_at, over } => WireEntry::UsageLimitWait {
            resets_at_ms: resets_at.map(|at| at.as_millis()),
            over: *over,
        },
        Entry::TaskEnded {
            description,
            status,
            summary,
        } => WireEntry::TaskEnded {
            description: description.clone(),
            status: task_status(*status),
            summary: summary.clone(),
        },
        Entry::Git(run) => WireEntry::Git(super::git_run(run)),
    }
}

#[cfg(test)]
mod tests {
    use oneiric_core::Timestamp;

    use super::*;

    fn ended(outcome: TurnOutcome, stop_requested: bool) -> WireTurnOutcome {
        let ending = TurnEnding {
            model: None,
            outcome,
            reply: Some("You've hit your session limit".into()),
            ended_at: Timestamp::from_millis(5),
            usage: None,
        };
        self::ending(&ending, stop_requested).outcome
    }

    #[test]
    fn an_interruption_says_whether_the_user_asked_for_it() {
        assert_eq!(
            ended(TurnOutcome::Interrupted, true),
            WireTurnOutcome::Interrupted { by_user: true }
        );
        assert_eq!(
            ended(TurnOutcome::Interrupted, false),
            WireTurnOutcome::Interrupted { by_user: false }
        );
    }

    #[test]
    fn a_failure_keeps_its_first_line_apart_from_claudes_stderr() {
        let failed = TurnOutcome::Failed {
            message: "claude exited during the turn:\nError: socket hang up\nexit 1".into(),
        };
        assert_eq!(
            ended(failed, false),
            WireTurnOutcome::Failed {
                message: "claude exited during the turn".into(),
                details: vec!["Error: socket hang up".into(), "exit 1".into()],
            }
        );
    }

    #[test]
    fn a_usage_limit_carries_claudes_message() {
        assert_eq!(
            ended(TurnOutcome::UsageLimited { resets_at: None }, false),
            WireTurnOutcome::UsageLimited {
                resets_at_ms: None,
                message: Some("You've hit your session limit".into()),
            }
        );
    }
}
