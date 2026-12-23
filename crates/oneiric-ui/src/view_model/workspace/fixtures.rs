//! Ready-made models for the gallery and tests.

use oneiric_protocol::composer::WireAttachment;
use oneiric_protocol::transcript::WireTask;
use oneiric_protocol::{
    ProjectId, ThreadId, WireApproval, WireContextUse, WireMachine, WireProject, WireQueuedMessage,
    WireThread, WireThreadStatus, WireWorktree, WireWorktreeStatus,
};

use oneiric_protocol::terminal::{
    PROMPT_LINK, TerminalId, WireBlock, WireBlockState, WireScript, WireTerminal, WireTerminalKind,
    WireTerminalState,
};

use super::{RightPanel, WorkspaceModel};
use crate::clock::unix_now_ms;

/// `minutes` before now, in milliseconds since the Unix epoch, so the
/// gallery shows threads of a realistic age ("4m", "3h", "2d").
fn minutes_ago(minutes: u64) -> u64 {
    unix_now_ms().saturating_sub(minutes * 60_000)
}

impl WorkspaceModel {
    /// A model with `count` threads in no project, for the gallery and
    /// tests.
    pub fn fixture(count: u64) -> Self {
        let mut model = Self::default();
        model.connected(false);
        model.set_machine(fixture_machine());
        // Thread 1 changed most recently, so it is first.
        let threads: Vec<WireThread> = (1..=count)
            .map(|id| WireThread {
                ended_turn: None,
                created_by: None,
                context: None,
                effort: None,
                model: None,
                thread_id: ThreadId::new(id),
                project_id: None,
                title: format!("Thread {id}: refactor the session state machine"),
                created_at_ms: minutes_ago(id * 7),
                archived_at_ms: None,
                status: Default::default(),
                queue: Vec::new(),
                queue_paused: false,
                retry_turns: Vec::new(),
                approvals: Vec::new(),
                auto_resume: None,
                permission_mode: None,
                worktree: None,
                git: None,
                seed: None,
                terminal: None,
            })
            .collect();
        model.show_snapshot(&[], &threads);
        model
    }

    /// A model with two projects, their threads, and a thread in no
    /// project, for the gallery and tests.
    pub fn fixture_with_projects() -> Self {
        let mut model = Self::default();
        model.connected(false);
        model.set_machine(fixture_machine());
        let project = |project_id: u64, name: &str, root: &str| WireProject {
            project_id: ProjectId::new(project_id),
            name: name.into(),
            root: root.into(),
            created_at_ms: 0,
            archived_at_ms: None,
            new_threads_in_worktree: false,
        };
        let thread = |thread_id: u64, project_id: Option<u64>, title: &str, minutes| WireThread {
            ended_turn: None,
            created_by: None,
            context: None,
            effort: None,
            model: None,
            thread_id: ThreadId::new(thread_id),
            project_id: project_id.map(ProjectId::new),
            title: title.into(),
            created_at_ms: minutes_ago(minutes),
            archived_at_ms: None,
            status: Default::default(),
            queue: Vec::new(),
            queue_paused: false,
            retry_turns: Vec::new(),
            approvals: Vec::new(),
            auto_resume: None,
            permission_mode: None,
            worktree: None,
            git: None,
            seed: None,
            terminal: None,
        };
        model.show_snapshot(
            &[
                project(1, "oneiric", "C:\\work\\oneiric"),
                project(2, "the-zed", "C:\\work\\the-zed"),
            ],
            &[
                thread(4, Some(1), "Projects and threads in the sidebar", 0),
                thread(3, None, "Draft release notes", 4),
                thread(2, Some(2), "Read how the sidebar groups threads", 3 * 60),
                thread(
                    1,
                    Some(1),
                    "Refactor the session state machine",
                    2 * 24 * 60,
                ),
            ],
        );
        model
    }
}

impl WorkspaceModel {
    /// [`Self::fixture_with_projects`] with thread 4 selected, working in
    /// a worktree of its own whose state is `status`, for the gallery.
    pub fn fixture_with_worktree(status: WireWorktreeStatus) -> Self {
        Self::fixture_with_setup(status, None, &[])
    }

    /// [`Self::fixture_with_worktree`], its setup listing `setup`'s steps
    /// and `queued` waiting for it (paused once its script failed), for
    /// the gallery.
    pub fn fixture_with_setup(
        status: WireWorktreeStatus,
        setup: Option<oneiric_protocol::WireWorktreeSetup>,
        queued: &[&str],
    ) -> Self {
        let queue_paused = setup.as_ref().is_some_and(|setup| setup.can_skip);
        let setup_failure = setup.as_ref().and_then(|setup| {
            setup
                .steps
                .iter()
                .filter(|_| setup.can_skip)
                .find_map(|step| step.failure.clone())
        });
        let mut model = Self::fixture_with_projects();
        model.upsert_thread(&WireThread {
            ended_turn: None,
            created_by: None,
            context: None,
            effort: None,
            model: None,
            thread_id: ThreadId::new(4),
            project_id: Some(ProjectId::new(1)),
            title: "Projects and threads in the sidebar".into(),
            created_at_ms: minutes_ago(0),
            archived_at_ms: None,
            status: Default::default(),
            queue: (1..)
                .zip(queued)
                .map(|(message_id, text)| WireQueuedMessage {
                    attachments: Vec::new(),
                    message_id,
                    text: (*text).to_owned(),
                    sending: false,
                })
                .collect(),
            queue_paused,
            retry_turns: Vec::new(),
            approvals: Vec::new(),
            auto_resume: None,
            permission_mode: None,
            worktree: Some(Box::new(WireWorktree {
                branch: "oneiric/thread-4".into(),
                status,
                setup_failure,
                setup,
            })),
            git: None,
            seed: None,
            terminal: None,
        });
        model.select_thread(ThreadId::new(4));
        model
    }

    /// [`Self::fixture_with_projects`] with an archived project and an
    /// archived thread, the archive open, for the gallery and
    /// tests.
    pub fn fixture_with_archived() -> Self {
        let mut model = Self::fixture_with_projects();
        model.upsert_project(&WireProject {
            project_id: ProjectId::new(3),
            name: "prototype".into(),
            root: "C:\\work\\prototype".into(),
            created_at_ms: 0,
            archived_at_ms: Some(1),
            new_threads_in_worktree: false,
        });
        model.upsert_thread(&WireThread {
            ended_turn: None,
            created_by: None,
            context: None,
            effort: None,
            model: None,
            thread_id: ThreadId::new(5),
            project_id: Some(ProjectId::new(3)),
            title: "Try a webview shell".into(),
            created_at_ms: minutes_ago(12 * 24 * 60),
            archived_at_ms: None,
            status: Default::default(),
            queue: Vec::new(),
            queue_paused: false,
            retry_turns: Vec::new(),
            approvals: Vec::new(),
            auto_resume: None,
            permission_mode: None,
            worktree: None,
            git: None,
            seed: None,
            terminal: None,
        });
        model.upsert_thread(&WireThread {
            ended_turn: None,
            created_by: None,
            context: None,
            effort: None,
            model: None,
            thread_id: ThreadId::new(3),
            project_id: None,
            title: "Draft release notes".into(),
            created_at_ms: minutes_ago(4),
            archived_at_ms: Some(1),
            status: Default::default(),
            queue: Vec::new(),
            queue_paused: false,
            retry_turns: Vec::new(),
            approvals: Vec::new(),
            auto_resume: None,
            permission_mode: None,
            worktree: None,
            git: None,
            seed: None,
            terminal: None,
        });
        model.toggle_archived();
        model
    }
}

impl WorkspaceModel {
    /// [`Self::fixture_with_projects`] with one thread running a turn (and
    /// selected), one waiting for a usage limit that resets in 2h 14m, one
    /// whose last turn failed and one whose last turn a usage limit
    /// stopped (it resets in 1h 5m), for the gallery and tests.
    pub fn fixture_with_turns() -> Self {
        let mut model = Self::fixture_with_projects();
        let now = unix_now_ms();
        model.upsert_thread(&WireThread {
            ended_turn: None,
            created_by: None,
            context: None,
            effort: None,
            model: None,
            thread_id: ThreadId::new(2),
            project_id: Some(ProjectId::new(2)),
            title: "Read how the sidebar groups threads".into(),
            created_at_ms: minutes_ago(3 * 60),
            archived_at_ms: None,
            status: WireThreadStatus::WaitingForUsageLimit {
                resets_at_ms: Some(now + (2 * 60 + 14) * 60_000 + 30_000),
            },
            queue: Vec::new(),
            queue_paused: false,
            retry_turns: Vec::new(),
            approvals: Vec::new(),
            auto_resume: None,
            permission_mode: None,
            worktree: None,
            git: None,
            seed: None,
            terminal: None,
        });
        model.upsert_thread(&WireThread {
            ended_turn: None,
            created_by: None,
            context: None,
            effort: None,
            model: None,
            thread_id: ThreadId::new(3),
            project_id: None,
            title: "Draft release notes".into(),
            created_at_ms: minutes_ago(4),
            archived_at_ms: None,
            status: WireThreadStatus::UsageLimited {
                resets_at_ms: Some(now + 65 * 60_000 + 30_000),
            },
            queue: Vec::new(),
            queue_paused: false,
            retry_turns: Vec::new(),
            approvals: Vec::new(),
            auto_resume: None,
            permission_mode: None,
            worktree: None,
            git: None,
            seed: None,
            terminal: None,
        });
        model.upsert_thread(&WireThread {
            ended_turn: None,
            created_by: None,
            context: None,
            effort: None,
            model: None,
            thread_id: ThreadId::new(1),
            project_id: Some(ProjectId::new(1)),
            title: "Refactor the session state machine".into(),
            created_at_ms: minutes_ago(2 * 24 * 60),
            archived_at_ms: None,
            status: WireThreadStatus::Failed,
            queue: Vec::new(),
            queue_paused: false,
            retry_turns: Vec::new(),
            approvals: Vec::new(),
            auto_resume: None,
            permission_mode: None,
            worktree: None,
            git: None,
            seed: None,
            terminal: None,
        });
        model.upsert_thread(&WireThread {
            ended_turn: None,
            created_by: None,
            context: None,
            effort: None,
            model: None,
            thread_id: ThreadId::new(4),
            project_id: Some(ProjectId::new(1)),
            title: "Projects and threads in the sidebar".into(),
            created_at_ms: minutes_ago(0),
            archived_at_ms: None,
            status: WireThreadStatus::Running,
            queue: Vec::new(),
            queue_paused: false,
            retry_turns: Vec::new(),
            approvals: Vec::new(),
            auto_resume: None,
            permission_mode: None,
            worktree: None,
            git: None,
            seed: None,
            terminal: None,
        });
        model.set_now(now);
        model.select_thread(ThreadId::new(4));
        model
    }

    /// [`Self::fixture_with_projects`] with one thread (selected) whose
    /// agent asks to run a command, for the gallery and tests.
    pub fn fixture_with_approval() -> Self {
        let mut model = Self::fixture_with_projects();
        let now = unix_now_ms();
        model.upsert_thread(&WireThread {
            ended_turn: None,
            created_by: None,
            context: None,
            effort: None,
            model: None,
            thread_id: ThreadId::new(4),
            project_id: Some(ProjectId::new(1)),
            title: "Projects and threads in the sidebar".into(),
            created_at_ms: minutes_ago(0),
            archived_at_ms: None,
            status: WireThreadStatus::NeedsApproval,
            approvals: vec![WireApproval {
                asked_by: None,
                request_id: "r1".into(),
                tool: "Bash".into(),
                subject: "cargo add gpui-component --features tree-sitter".into(),
                description: Some("Add the component library to oneiric-ui".into()),
                tool_call: None,
                kind: Default::default(),
                requested_at_ms: now,
                always: None,
            }],
            queue: Vec::new(),
            queue_paused: false,
            auto_resume: None,
            retry_turns: Vec::new(),
            permission_mode: None,
            worktree: None,
            git: None,
            seed: None,
            terminal: None,
        });
        model.set_now(now);
        model.select_thread(ThreadId::new(4));
        model
    }
}

impl WorkspaceModel {
    /// [`Self::fixture_with_turns`] with two messages queued on the
    /// selected, running thread (the first on its way if `sending`), or,
    /// if `paused`, that thread stopped with one message left in its
    /// paused queue, for the gallery and tests.
    pub fn fixture_with_queue(sending: bool, paused: bool) -> Self {
        let mut model = Self::fixture_with_turns();
        let queued = |id: u64, text: &str, sending| WireQueuedMessage {
            attachments: Vec::new(),
            message_id: id,
            text: text.into(),
            sending,
        };
        let queue = if paused {
            vec![queued(2, "Mount it on /api/reports too", false)]
        } else {
            vec![
                queued(1, "Also add a test for a burst of 20 requests", sending),
                queued(2, "Mount it on /api/reports too", false),
            ]
        };
        model.upsert_thread(&WireThread {
            ended_turn: None,
            created_by: None,
            context: None,
            effort: None,
            model: None,
            thread_id: ThreadId::new(4),
            project_id: Some(ProjectId::new(1)),
            title: "Projects and threads in the sidebar".into(),
            created_at_ms: minutes_ago(0),
            archived_at_ms: None,
            status: if paused {
                WireThreadStatus::Idle
            } else {
                WireThreadStatus::Running
            },
            queue,
            queue_paused: paused,
            retry_turns: Vec::new(),
            approvals: Vec::new(),
            auto_resume: None,
            permission_mode: None,
            worktree: None,
            git: None,
            seed: None,
            terminal: None,
        });
        model
    }
}

/// The daemon's machine in fixtures: a person and a desktop.
fn fixture_machine() -> WireMachine {
    WireMachine {
        user: "Ada Lovelace".into(),
        host: "ADA-DESKTOP".into(),
    }
}

/// What the fixtures' call that creates threads is about.
const CREATED_CALL: &str = "Threads";

/// The conversation fixtures the gallery renders, one per scenario the
/// design canvas's Conversation page draws.
pub const CONVERSATION_FIXTURES: [&str; 29] = [
    "conversation-empty",
    "conversation-history",
    "conversation-streaming",
    "conversation-streaming-text",
    "conversation-edits",
    "conversation-done",
    "conversation-tools",
    "conversation-agents",
    "conversation-created-threads",
    "conversation-many-threads",
    "conversation-approval",
    "conversation-denied",
    "conversation-queue",
    "conversation-limit-wait",
    "conversation-limited",
    "conversation-error",
    "conversation-retried",
    "conversation-interrupted",
    "conversation-background",
    "conversation-background-running",
    "conversation-offline",
    "conversation-ask-single",
    "conversation-ask-multi",
    "conversation-ask-answered",
    "conversation-plan",
    "conversation-plan-approved",
    "conversation-plan-feedback",
    "conversation-always-edit",
    "conversation-always-allowed",
];

mod conversation {
    use oneiric_protocol::transcript::{
        WireApprovalOutcome, WireDiffHunk, WireEntry, WireFileChange, WireStreaming,
        WireTaskStatus, WireTestRun, WireToolCall, WireToolKind, WireToolStatus, WireTurn,
        WireTurnEnding, WireTurnHeader, WireTurnOutcome,
    };
    use oneiric_protocol::{WireApproval, WireQuestion, WireQuestionOption, WireRequestKind};

    pub(super) const MIN: u64 = 60_000;

    pub(super) fn turn(
        number: u64,
        prompt: Option<&str>,
        started_at_ms: u64,
        ended: Option<(WireTurnOutcome, u64)>,
        entries: Vec<WireEntry>,
    ) -> WireTurn {
        WireTurn {
            header: WireTurnHeader {
                attachments: Vec::new(),
                turn: number,
                prompt: prompt.map(str::to_owned),
                started_at_ms,
                ending: ended.map(|(outcome, length)| WireTurnEnding {
                    model: Some("Opus 5.5".into()),
                    outcome,
                    ended_at_ms: started_at_ms + length,
                    usage: None,
                }),
            },
            entries,
        }
    }

    pub(super) fn text(text: &str) -> WireEntry {
        WireEntry::Text { text: text.into() }
    }

    pub(super) fn thought(seconds: u64) -> WireEntry {
        WireEntry::Thinking {
            text: None,
            duration_ms: Some(seconds * 1_000),
        }
    }

    pub(super) fn tool(
        kind: WireToolKind,
        target: &str,
        status: Option<WireToolStatus>,
        output: Option<&str>,
    ) -> WireEntry {
        WireEntry::Tool(WireToolCall {
            detail: None,
            started_at_ms: None,
            tests: None,
            id: format!("toolu-{target}"),
            tool: match kind {
                WireToolKind::Read => "Read",
                WireToolKind::Edit => "Edit",
                WireToolKind::Write => "Write",
                WireToolKind::Search => "Grep",
                WireToolKind::Command => "Bash",
                WireToolKind::Fetch => "WebFetch",
                WireToolKind::Agent => "Agent",
                WireToolKind::Plan => "TodoWrite",
                WireToolKind::Threads => "mcp__oneiric__create_threads",
                WireToolKind::Other => "mcp__docs__search",
            }
            .into(),
            tool_kind: kind,
            target: target.into(),
            change: None,
            status,
            output: output.map(str::to_owned),
            background: false,
        })
    }

    pub(super) fn edit(target: &str, removed: &str, added: &str) -> WireEntry {
        let lines = |text: &str| u32::try_from(text.lines().count()).unwrap_or(0);
        WireEntry::Tool(WireToolCall {
            detail: None,
            started_at_ms: None,
            tests: None,
            id: format!("toolu-edit-{target}"),
            tool: "Edit".into(),
            tool_kind: WireToolKind::Edit,
            target: target.into(),
            change: Some(WireFileChange {
                hunks: Vec::new(),
                removed: removed.into(),
                added: added.into(),
                lines_removed: lines(removed),
                lines_added: lines(added),
            }),
            status: Some(WireToolStatus::Succeeded),
            output: None,
            background: false,
        })
    }

    /// `entry`, a tool call, with what came of it in a few words
    /// (`64 lines`) and, for a test run, how many passed and failed.
    pub(super) fn said(entry: WireEntry, detail: &str, tests: Option<(u32, u32)>) -> WireEntry {
        let WireEntry::Tool(mut call) = entry else {
            unreachable!("only a tool call has a detail")
        };
        call.detail = Some(detail.into());
        call.tests = tests.map(|(passed, failed)| WireTestRun { passed, failed });
        WireEntry::Tool(call)
    }

    /// `entry`, a tool call with no result yet, started at `at_ms`.
    pub(super) fn since(entry: WireEntry, at_ms: u64) -> WireEntry {
        let WireEntry::Tool(mut call) = entry else {
            unreachable!("only a tool call starts")
        };
        call.started_at_ms = Some(at_ms);
        WireEntry::Tool(call)
    }

    /// Board 5's change to `target`: only its counts are shown.
    pub(super) fn counted(target: &str, added: u32, removed: u32) -> WireEntry {
        let WireEntry::Tool(mut call) = edit(target, "", "…") else {
            unreachable!("edit() makes a tool entry")
        };
        if let Some(change) = &mut call.change {
            change.lines_added = added;
            change.lines_removed = removed;
        }
        WireEntry::Tool(call)
    }

    /// Board 11's edit, as it lies in the file.
    pub(super) const LIMITER: [&str; 8] = [
        "+import Redis from 'ioredis'",
        "+import type { RequestHandler } from 'express'",
        "+",
        "+const redis = new Redis(process.env.REDIS_URL)",
        "+",
        "+// Fixed window per org. Retry-After is in seconds.",
        "+export function rateLimit(limit: number): RequestHandler {",
        "+  return async (req, res, next) => {",
    ];

    pub(super) fn hunked(target: &str, hunks: Vec<(u32, &[&str])>) -> WireEntry {
        let count = |sign: char| {
            let lines = hunks.iter().flat_map(|(_, lines)| lines.iter());
            u32::try_from(lines.filter(|line| line.starts_with(sign)).count()).unwrap_or(0)
        };
        let mut entry = counted(target, count('+'), count('-'));
        if let WireEntry::Tool(call) = &mut entry
            && let Some(change) = &mut call.change
        {
            change.hunks = hunks
                .into_iter()
                .map(|(start, lines)| WireDiffHunk {
                    old_start: start,
                    new_start: start,
                    lines: lines.iter().map(|line| (*line).to_owned()).collect(),
                })
                .collect();
        }
        entry
    }

    pub(super) fn background_agent(target: &str) -> WireEntry {
        let WireEntry::Tool(mut call) = tool(
            WireToolKind::Agent,
            target,
            Some(WireToolStatus::Succeeded),
            None,
        ) else {
            unreachable!("tool() makes a tool entry")
        };
        call.background = true;
        WireEntry::Tool(call)
    }

    pub(super) fn answered(subject: &str, outcome: WireApprovalOutcome) -> WireEntry {
        WireEntry::Approval {
            asked_by: None,
            request_id: "r0".into(),
            tool: "Bash".into(),
            subject: subject.into(),
            tool_call: None,
            request: Default::default(),
            outcome: Some(outcome),
        }
    }

    /// The two questions the canvas's boards 25–27 ask.
    pub(super) fn rate_limit_questions() -> Vec<WireQuestion> {
        let option = |label: &str, description: &str| WireQuestionOption {
            label: label.into(),
            description: description.into(),
        };
        vec![
            WireQuestion {
                header: "Storage".into(),
                question: "Where should the counts live?".into(),
                options: vec![
                    option("Redis", "Shared across instances. Adds ioredis."),
                    option(
                        "In memory",
                        "No new dependency, but each instance counts on its own.",
                    ),
                    option(
                        "Postgres",
                        "Shared, uses the existing pool, slower under load.",
                    ),
                ],
                multi_select: false,
            },
            WireQuestion {
                header: "Routes".into(),
                question: "Which routes should it cover?".into(),
                options: vec![
                    option("/api/export", "The route in the request."),
                    option("/api/reports", "Builds the same CSVs, unthrottled today."),
                    option("/api/search", "Cheap, but called on every keystroke."),
                ],
                multi_select: true,
            },
        ]
    }

    /// The plan board 29 shows, and the one board 31 revises it to.
    pub(super) const PLAN: &str = "### Rate-limit the export routes\n\n1. Add `rateLimit()` middleware in `src/server/middleware/rateLimit.ts`, counting in Redis per org.\n2. Mount it before the cache in `app.ts`, on `/api/export` and `/api/reports`.\n3. Answer the 11th request in a minute with 429 and `Retry-After`.\n4. Test it in `rateLimit.test.ts`: 10 pass, the 11th gets 429.";
    pub(super) const PLAN_IN_MEMORY: &str = "### Rate-limit the export routes, in memory\n\n1. Count requests per org in a `Map` that resets each minute; no new dependency.\n2. Mount it before the cache on `/api/export` and `/api/reports`.\n3. Test the 11th request gets 429.";

    /// A request Claude asks: as the row lists it while it waits, and as
    /// the turn's entry (with its tool call, which the card stands for).
    pub(super) fn asked(
        request_id: &str,
        tool: &str,
        kind: WireRequestKind,
        outcome: Option<WireApprovalOutcome>,
    ) -> [WireEntry; 2] {
        let call = format!("toolu_{request_id}");
        let WireEntry::Tool(mut hidden) = tool_entry(&call) else {
            unreachable!("tool_entry makes a tool entry")
        };
        hidden.tool = tool.into();
        [
            WireEntry::Tool(hidden),
            WireEntry::Approval {
                asked_by: None,
                request_id: request_id.into(),
                tool: tool.into(),
                subject: String::new(),
                tool_call: Some(call),
                request: kind,
                outcome,
            },
        ]
    }

    fn tool_entry(id: &str) -> WireEntry {
        WireEntry::Tool(WireToolCall {
            detail: None,
            started_at_ms: None,
            tests: None,
            id: id.into(),
            tool: String::new(),
            tool_kind: WireToolKind::Other,
            target: String::new(),
            change: None,
            status: Some(WireToolStatus::Succeeded),
            output: None,
            background: false,
        })
    }

    pub(super) fn pending(
        request_id: &str,
        tool: &str,
        kind: WireRequestKind,
        now: u64,
    ) -> WireApproval {
        WireApproval {
            asked_by: None,
            request_id: request_id.into(),
            tool: tool.into(),
            subject: String::new(),
            description: None,
            tool_call: Some(format!("toolu_{request_id}")),
            kind,
            requested_at_ms: now,
            always: None,
        }
    }

    pub(super) fn task_ended(description: &str) -> WireEntry {
        WireEntry::TaskEnded {
            description: Some(description.into()),
            status: WireTaskStatus::Completed,
            summary: None,
        }
    }

    pub(super) fn streamed(thinking: bool, text: &str) -> WireStreaming {
        WireStreaming {
            thinking,
            text: text.into(),
        }
    }
}

impl WorkspaceModel {
    /// What is typed in the selected thread's composer in conversation
    /// fixture `name`: board 26's answer of one's own.
    pub fn fixture_typed(name: &str) -> &'static str {
        match name {
            "conversation-ask-multi" => "Also the CSV download in /api/files",
            "conversation-edits" => "Looks good. Mount it on /api/reports too.",
            _ => "",
        }
    }
}

impl WorkspaceModel {
    /// The selected thread's conversation in one of the scenarios of
    /// [`CONVERSATION_FIXTURES`], for the gallery and tests; `None` for a
    /// name that is not one.
    pub fn fixture_conversation(name: &str) -> Option<Self> {
        use conversation::*;
        use oneiric_protocol::transcript::{
            WireApprovalOutcome, WireEntry, WireToolKind as Kind, WireToolStatus as Status,
            WireTurnOutcome as Outcome,
        };
        use oneiric_protocol::{WireAnswer, WirePermissionMode, WireRequestKind};

        let now = unix_now_ms();
        let ago = |minutes: u64| now.saturating_sub(minutes * MIN);
        let ok = Some(Status::Succeeded);
        let limit_resets = now + (2 * 60 + 14) * MIN + 30_000;
        let rate_limit = "Rate-limit /api/export: 10 requests per minute per org.";
        let mut status = WireThreadStatus::Idle;
        let mut queue = Vec::new();
        let mut approvals = Vec::new();
        let mut earlier = None;
        let mut streaming = None;
        let mut offline = false;
        let mut retry_turns = Vec::new();
        let mut permission_mode = None;
        // Rows the user opened, a file and an issue on the composer, the
        // folder in a repository, and an agent still running.
        let mut open_rows: Vec<(u64, u32)> = Vec::new();
        let mut attached = false;
        let mut in_repository = false;
        let mut created: Vec<&str> = Vec::new();
        let mut background: Option<&str> = None;
        // A question part-answered: the first chosen, the second ticked.
        let mut progress: Option<&str> = None;
        let failed = || Outcome::Failed {
            message: "claude exited during the turn".into(),
            details: vec![
                "[ERROR] Stream ended unexpectedly".into(),
                "    at Ui1.readStream (cli.js:1882:21)".into(),
                "Error: socket hang up (ECONNRESET)".into(),
            ],
        };
        let turns = match name {
            "conversation-empty" => Vec::new(),
            "conversation-history" => {
                earlier = Some(40);
                vec![
                    turn(
                        5,
                        Some("Add a CSV export endpoint for org reports."),
                        ago(26 * 60),
                        Some((Outcome::Completed, 291_000)),
                        vec![
                            tool(Kind::Read, "src/server/routes/export.ts", ok, None),
                            edit(
                                "src/server/routes/export.ts",
                                "router.get('/export', handleExport)",
                                "router.get('/export', requireOrg, streamCsv)\nrouter.get('/export/:id', requireOrg, handleExport)",
                            ),
                            tool(Kind::Command, "pnpm vitest export", ok, Some("✓ 12 passed")),
                            text(
                                "The export endpoint streams CSV now, so large orgs no longer time out. Rows are written as they are read, and memory stays flat.",
                            ),
                        ],
                    ),
                    turn(
                        6,
                        Some(
                            "Good. Next: rate-limit /api/export to 10 requests per minute per org.",
                        ),
                        ago(25 * 60),
                        Some((Outcome::Completed, 52_000)),
                        vec![text(
                            "Before I start: should the counts be shared across instances (Redis) or kept per instance in memory?",
                        )],
                    ),
                    turn(
                        7,
                        Some("Shared. Use Redis; it is already in the stack for sessions."),
                        ago(6),
                        Some((Outcome::Completed, 372_000)),
                        vec![
                            thought(8),
                            tool(Kind::Read, "src/server/redis.ts", ok, None),
                            edit(
                                "src/server/middleware/rateLimit.ts",
                                "",
                                "import Redis from 'ioredis'\nimport type { RequestHandler } from 'express'\n\nconst redis = new Redis(process.env.REDIS_URL)",
                            ),
                            text(
                                "The limiter keys on the org from the auth middleware and keeps its counts in Redis under the minute's window, so the limit holds across instances.",
                            ),
                        ],
                    ),
                ]
            }
            "conversation-streaming" => {
                status = WireThreadStatus::Running;
                streaming = Some((
                    1,
                    streamed(
                        true,
                        "CI runs the suite with NODE_ENV=test and a fresh Redis; locally I have a warm one. The failing assertion is the 11th request getting 200, so the window key may differ between the two…",
                    ),
                ));
                vec![turn(
                    1,
                    Some("Why does the export test pass locally but fail on CI?"),
                    now - 24_000,
                    None,
                    Vec::new(),
                )]
            }
            "conversation-streaming-text" => {
                status = WireThreadStatus::Running;
                streaming = Some((
                    1,
                    streamed(
                        false,
                        "The window key comes from new Date().getMinutes(), which is local time, while the test freezes the clock in UTC. On CI the two agree; on your machine the frozen minute and the key's minute can fall in different windows, so the 11th request",
                    ),
                ));
                vec![turn(
                    1,
                    Some("Why does the export test pass locally but fail on CI?"),
                    now - 41_000,
                    None,
                    vec![
                        thought(17),
                        tool(
                            Kind::Read,
                            "src/server/middleware/rateLimit.test.ts",
                            ok,
                            None,
                        ),
                        tool(Kind::Search, "useFakeTimers", ok, Some("3 matches")),
                    ],
                )]
            }
            // Board 11: an edit opened, a chip and a mention in the composer.
            "conversation-edits" => {
                open_rows = vec![(1, 1), (1, 3)];
                attached = true;
                vec![turn(
                    1,
                    Some("Add the limiter as middleware. Keep it in its own file."),
                    ago(3),
                    Some((Outcome::Completed, 46_000)),
                    vec![
                        text(
                            "Here’s the middleware. Counts live in Redis under `rl:<org>:<minute>`, and expire with the window.",
                        ),
                        hunked("src/server/middleware/rateLimit.ts", vec![(1, &LIMITER)]),
                        text(
                            "Next I’ll mount it on `/api/export` only, so other routes aren’t affected.",
                        ),
                        hunked(
                            "src/server/routes/export.ts",
                            vec![(
                                12,
                                &[
                                    " const router = Router()",
                                    "-router.get('/export', requireOrg, handleExport)",
                                    "+router.get('/export', requireOrg, rateLimit(10), handleExport)",
                                    " export default router",
                                ],
                            )],
                        ),
                    ],
                )]
            }
            // Board 5: what the turn changed, and what to do about it.
            "conversation-done" => {
                attached = true;
                in_repository = true;
                vec![turn(
                    1,
                    Some("Rate-limit /api/export: 10 requests per minute per org."),
                    ago(6),
                    Some((Outcome::Completed, 372_000)),
                    vec![
                        thought(12),
                        counted("src/server/middleware/rateLimit.ts", 48, 0),
                        counted("src/server/middleware/rateLimit.test.ts", 60, 0),
                        counted("src/server/routes/export.ts", 6, 2),
                        counted("package.json", 1, 0),
                        said(
                            tool(
                                Kind::Command,
                                "pnpm vitest rateLimit",
                                ok,
                                Some("✓ 6 passed"),
                            ),
                            "6 passed",
                            Some((6, 0)),
                        ),
                        text(
                            "Done. `/api/export` now allows 10 requests per minute per org and answers 429 with `Retry-After` in seconds. Counts are shared across instances through Redis.",
                        ),
                    ],
                )]
            }
            "conversation-background-running" => {
                background = Some("Count project files");
                vec![turn(
                    1,
                    Some(
                        "Count the files in the project in the background, then tell me how many there are.",
                    ),
                    now - 18_000,
                    Some((Outcome::Completed, 4_000)),
                    vec![
                        background_agent("Count project files"),
                        text(
                            "The file-count agent is running in the background. I'll reply once it reports back.",
                        ),
                    ],
                )]
            }
            "conversation-tools" => vec![turn(
                1,
                Some("Wire the limiter into /api/export and run the tests and the linter."),
                ago(3),
                Some((Outcome::Completed, 108_000)),
                vec![
                    said(
                        tool(
                            Kind::Read,
                            "src/server/routes/export.ts",
                            ok,
                            Some("export const router = Router()"),
                        ),
                        "64 lines",
                        None,
                    ),
                    said(
                        tool(
                            Kind::Search,
                            "requireOrg",
                            ok,
                            Some("src/server/auth.ts\nsrc/server/routes/export.ts"),
                        ),
                        "4 matches in 3 files",
                        None,
                    ),
                    edit(
                        "src/server/routes/export.ts",
                        "router.get('/export', requireOrg, handleExport)",
                        "import { rateLimit } from '../middleware/rateLimit'\nrouter.get('/export', requireOrg, rateLimit({ limit: 10 }), handleExport)",
                    ),
                    said(
                        tool(
                            Kind::Command,
                            "pnpm vitest rateLimit",
                            ok,
                            Some(
                                " RUN  v2.1.4 ~/acme-web\n✓ allows 10 requests per window\n✓ returns 429 on the 11th request\n Test Files  1 passed (1)",
                            ),
                        ),
                        "6 passed",
                        Some((6, 0)),
                    ),
                    said(
                        tool(
                            Kind::Command,
                            "pnpm lint",
                            Some(Status::Failed),
                            Some(
                                "src/server/routes/export.ts\n  3:10  error  'formatRow' is defined but never used  no-unused-vars\n1 problem (1 error, 0 warnings)",
                            ),
                        ),
                        "exit code 1",
                        None,
                    ),
                    text(
                        "The tests pass. The linter fails on an unused `formatRow` import in export.ts that was there before my change; I left it alone.",
                    ),
                ],
            )],
            // Boards 22 and 23: the calls that started the tasks of
            // `subagents::fixture_tasks`.
            "conversation-agents" => {
                status = WireThreadStatus::Running;
                vec![turn(
                    1,
                    Some(
                        "Check every route for a missing rate limit. Use one subagent per route folder.",
                    ),
                    now.saturating_sub(100_000),
                    None,
                    vec![
                        text(
                            "I’ll audit the three route folders in parallel and keep the dev server running so I can hit the routes afterwards.",
                        ),
                        tool(
                            Kind::Agent,
                            "Audit routes/export",
                            ok,
                            Some("1 of 3 handlers is limited."),
                        ),
                        tool(Kind::Agent, "Audit routes/reports", None, None),
                        tool(
                            Kind::Agent,
                            "Audit routes/admin",
                            ok,
                            Some("Every handler is limited."),
                        ),
                        tool(
                            Kind::Command,
                            "pnpm dev",
                            ok,
                            Some("Command running in background with ID: dev"),
                        ),
                    ],
                )]
            }
            "conversation-created-threads" => {
                created = ["Add the CSV export", "Write the import tests"].to_vec();
                vec![turn(
                    1,
                    Some("Split the export and the import tests off into threads of their own."),
                    ago(3),
                    Some((Outcome::Completed, 9_000)),
                    vec![
                        tool(
                            Kind::Threads,
                            CREATED_CALL,
                            ok,
                            Some("Created 2 threads. They work on their own; nothing comes back."),
                        ),
                        text("Both are at work in threads of their own, in your sidebar."),
                    ],
                )]
            }
            "conversation-many-threads" => {
                status = WireThreadStatus::NeedsApproval;
                let titles = [
                    "Add rate limits to routes/export",
                    "Add rate limits to routes/reports",
                    "Add rate limits to routes/admin",
                    "Add rate limits to routes/billing",
                    "Add rate limits to routes/webhooks",
                    "Write down the limits in the README",
                ];
                approvals.push(WireApproval {
                    tool: "create_threads".into(),
                    subject: titles.join(", "),
                    description: None,
                    tool_call: Some(format!("toolu-{CREATED_CALL}")),
                    kind: WireRequestKind::Threads {
                        threads: titles
                            .map(|title| oneiric_protocol::WireNewThread {
                                title: title.into(),
                                task: format!(
                                    "{title}. Use the limiter in src/server/middleware/rateLimit.ts, 10 requests a minute per org, and add a test for the 11th."
                                ),
                                worktree: Some(true),
                                model: None,
                            })
                            .to_vec(),
                    },
                    ..fixture_approval("r1", None, now)
                });
                vec![turn(
                    1,
                    Some("Put a rate limit on every route folder, one thread each."),
                    now - 24_000,
                    None,
                    vec![
                        text("One thread per route folder, and one for the README."),
                        tool(Kind::Threads, CREATED_CALL, None, None),
                        WireEntry::Approval {
                            asked_by: None,
                            request_id: "r1".into(),
                            tool: "create_threads".into(),
                            subject: String::new(),
                            tool_call: Some(format!("toolu-{CREATED_CALL}")),
                            request: Default::default(),
                            outcome: None,
                        },
                    ],
                )]
            }
            "conversation-approval" => {
                status = WireThreadStatus::NeedsApproval;
                approvals.push(WireApproval {
                    asked_by: None,
                    request_id: "r1".into(),
                    tool: "Bash".into(),
                    subject: "pnpm add ioredis".into(),
                    description: Some("Changes package.json, pnpm-lock.yaml".into()),
                    tool_call: None,
                    kind: Default::default(),
                    requested_at_ms: now,
                    // Board 12 names Claude's rule.
                    always: Some(oneiric_protocol::WireAlwaysAllow::Rules {
                        label: "pnpm add".into(),
                    }),
                });
                vec![turn(
                    1,
                    Some("Switch the limiter to Redis so the counts are shared."),
                    now - 62_000,
                    None,
                    vec![
                        tool(Kind::Read, "package.json", ok, None),
                        edit(
                            "src/server/middleware/rateLimit.ts",
                            "const counts = new Map()",
                            "const redis = new Redis(process.env.REDIS_URL)",
                        ),
                        text(
                            "The limiter now talks to Redis. It needs the `ioredis` client, which isn't installed yet.",
                        ),
                        WireEntry::Approval {
                            asked_by: None,
                            request_id: "r1".into(),
                            tool: "Bash".into(),
                            subject: "pnpm add ioredis".into(),
                            tool_call: None,
                            request: Default::default(),
                            outcome: None,
                        },
                    ],
                )]
            }
            // Board 34: an edit, where Claude suggests accepting edits.
            "conversation-always-edit" => {
                status = WireThreadStatus::NeedsApproval;
                approvals.push(WireApproval {
                    asked_by: None,
                    request_id: "r1".into(),
                    tool: "Edit".into(),
                    subject: "src/server/middleware/rateLimit.ts".into(),
                    description: Some("rateLimit.ts".into()),
                    tool_call: None,
                    kind: Default::default(),
                    requested_at_ms: now,
                    always: Some(oneiric_protocol::WireAlwaysAllow::AcceptEdits),
                });
                vec![turn(
                    1,
                    Some("Switch the limiter to Redis so the counts are shared."),
                    now - 8_000,
                    None,
                    vec![
                        tool(Kind::Read, "package.json", ok, None),
                        tool(Kind::Read, "src/server/middleware/rateLimit.ts", ok, None),
                        text("I'll swap the in-memory counter for a Redis one."),
                        WireEntry::Approval {
                            asked_by: None,
                            request_id: "r1".into(),
                            tool: "Edit".into(),
                            subject: "src/server/middleware/rateLimit.ts".into(),
                            tool_call: None,
                            request: Default::default(),
                            outcome: None,
                        },
                    ],
                )]
            }
            // Board 35: after Always allow, the answered calls say so, later
            // ones go ahead, and the thread keeps accepting edits.
            "conversation-always-allowed" => {
                status = WireThreadStatus::Running;
                permission_mode = Some(WirePermissionMode::AcceptEdits);
                let allowed =
                    |id: &str, tool: &str, subject: &str, call: &str| WireEntry::Approval {
                        asked_by: None,
                        request_id: id.into(),
                        tool: tool.into(),
                        subject: subject.into(),
                        tool_call: Some(call.into()),
                        request: Default::default(),
                        outcome: Some(WireApprovalOutcome::AllowedAlways),
                    };
                vec![turn(
                    1,
                    Some("Switch the limiter to Redis so the counts are shared."),
                    now - 160_000,
                    None,
                    vec![
                        tool(Kind::Read, "package.json", ok, None),
                        allowed(
                            "r1",
                            "Edit",
                            "src/server/middleware/rateLimit.ts",
                            "toolu-edit-src/server/middleware/rateLimit.ts",
                        ),
                        edit(
                            "src/server/middleware/rateLimit.ts",
                            "const counts = new Map()",
                            "const redis = new Redis(process.env.REDIS_URL)",
                        ),
                        allowed("r2", "Bash", "pnpm add ioredis", "toolu-pnpm add ioredis"),
                        tool(Kind::Command, "pnpm add ioredis", ok, None),
                        edit(
                            "src/server/middleware/rateLimit.test.ts",
                            "",
                            "it('returns 429 on the 11th request', async () => {",
                        ),
                        tool(Kind::Command, "pnpm add -D @types/ioredis", ok, None),
                        text(
                            "Installed both, with nothing more to approve. Running the tests next.",
                        ),
                    ],
                )]
            }
            "conversation-denied" => vec![
                turn(
                    1,
                    Some("Add the limiter to the export route."),
                    ago(26 * 60),
                    Some((Outcome::Completed, 38_000)),
                    vec![
                        WireEntry::Denied {
                            tool: "Edit".into(),
                            reason:
                                "oneiric can't ask for approval yet, so this tool call was denied."
                                    .into(),
                        },
                        text(
                            "I wasn't allowed to edit export.ts. I would have added the limiter after requireOrg on the export route.",
                        ),
                    ],
                ),
                turn(
                    2,
                    Some("Switch the limiter to Redis so the counts are shared."),
                    ago(3),
                    Some((Outcome::Completed, 123_000)),
                    vec![
                        tool(Kind::Read, "package.json", ok, None),
                        answered("pnpm add ioredis", WireApprovalOutcome::Denied),
                        tool(
                            Kind::Command,
                            "pnpm add ioredis",
                            Some(Status::Denied),
                            Some("The user declined this change."),
                        ),
                        text(
                            "Understood, no new dependency. I kept the counts in memory instead: each instance counts on its own, so with 3 instances an org can make up to 30 requests a minute.",
                        ),
                        edit(
                            "src/server/middleware/rateLimit.ts",
                            "const redis = new Redis()",
                            "const counts = new Map<string, number>()",
                        ),
                        tool(
                            Kind::Command,
                            "pnpm vitest rateLimit",
                            ok,
                            Some("✓ 6 passed"),
                        ),
                    ],
                ),
            ],
            "conversation-queue" => {
                status = WireThreadStatus::Running;
                queue = vec![
                    WireQueuedMessage {
                        attachments: Vec::new(),
                        message_id: 1,
                        text: "Also add a test for a burst of 20 requests".into(),
                        sending: false,
                    },
                    WireQueuedMessage {
                        attachments: Vec::new(),
                        message_id: 2,
                        text: "Use the same key format for /api/reports".into(),
                        sending: false,
                    },
                ];
                vec![turn(
                    1,
                    Some(rate_limit),
                    now - 160_000,
                    None,
                    vec![
                        thought(6),
                        text(
                            "Counts go in Redis, keyed by org and minute, so the limit holds across instances.",
                        ),
                        edit(
                            "src/server/middleware/rateLimit.ts",
                            "",
                            "export const rateLimit = …",
                        ),
                        since(
                            tool(Kind::Command, "pnpm vitest rateLimit", None, None),
                            now - 8_000,
                        ),
                    ],
                )]
            }
            "conversation-limit-wait" => {
                status = WireThreadStatus::WaitingForUsageLimit {
                    resets_at_ms: Some(limit_resets),
                };
                vec![turn(
                    1,
                    Some("Add a test for a burst of 20 requests to /api/export."),
                    ago(4),
                    None,
                    vec![
                        tool(
                            Kind::Read,
                            "src/server/middleware/rateLimit.test.ts",
                            ok,
                            None,
                        ),
                        WireEntry::UsageLimitWait {
                            resets_at_ms: Some(limit_resets),
                            over: false,
                        },
                    ],
                )]
            }
            "conversation-limited" => {
                status = WireThreadStatus::UsageLimited {
                    resets_at_ms: Some(limit_resets),
                };
                vec![turn(
                    1,
                    Some("Add a test for a burst of 20 requests to /api/export."),
                    ago(9),
                    Some((
                        Outcome::UsageLimited {
                            resets_at_ms: Some(limit_resets),
                            message: Some("You've hit your session limit · resets 4:40pm".into()),
                        },
                        422_000,
                    )),
                    vec![
                        tool(
                            Kind::Read,
                            "src/server/middleware/rateLimit.test.ts",
                            ok,
                            None,
                        ),
                        edit(
                            "src/server/middleware/rateLimit.test.ts",
                            "",
                            "it('limits a burst of 20 requests', async () => {\n  …\n})",
                        ),
                    ],
                )]
            }
            "conversation-error" => {
                status = WireThreadStatus::Failed;
                retry_turns = vec![1];
                vec![turn(
                    1,
                    Some("Mount the limiter on /api/reports too."),
                    ago(3),
                    Some((failed(), 100_000)),
                    vec![
                        tool(Kind::Read, "src/server/routes/reports.ts", ok, None),
                        edit(
                            "src/server/routes/reports.ts",
                            "router.get('/reports', requireOrg, handleReports)",
                            "router.get('/reports', requireOrg, rateLimit(), handleReports)",
                        ),
                    ],
                )]
            }
            // Retry sent: the failed turn has no Retry now, and its
            // message runs again as turn 2.
            "conversation-retried" => {
                status = WireThreadStatus::Running;
                let reports = "Mount the limiter on /api/reports too.";
                vec![
                    turn(
                        1,
                        Some(reports),
                        ago(3),
                        Some((failed(), 100_000)),
                        vec![tool(Kind::Read, "src/server/routes/reports.ts", ok, None)],
                    ),
                    turn(
                        2,
                        Some(reports),
                        now - 8_000,
                        None,
                        vec![tool(Kind::Read, "src/server/routes/reports.ts", None, None)],
                    ),
                ]
            }
            "conversation-interrupted" => {
                // The restart's turn offers Retry; the one the user stopped
                // does not.
                retry_turns = vec![2];
                vec![
                    turn(
                        1,
                        Some("Refactor every route to use the limiter."),
                        ago(9),
                        Some((Outcome::Interrupted { by_user: true }, 41_000)),
                        vec![
                            tool(Kind::Read, "src/server/routes/index.ts", ok, None),
                            edit(
                                "src/server/routes/export.ts",
                                "handleExport",
                                "rateLimit(), handleExport",
                            ),
                            tool(
                                Kind::Edit,
                                "src/server/routes/reports.ts",
                                Some(Status::Stopped),
                                None,
                            ),
                        ],
                    ),
                    turn(
                        2,
                        Some("Only the export and reports routes, please."),
                        ago(7),
                        Some((Outcome::Interrupted { by_user: false }, 130_000)),
                        vec![
                            edit(
                                "src/server/routes/reports.ts",
                                "handleReports",
                                "rateLimit(), handleReports",
                            ),
                            tool(Kind::Command, "pnpm vitest", None, None),
                        ],
                    ),
                ]
            }
            "conversation-background" => vec![
                turn(
                    1,
                    Some(
                        "Count the files in the project in the background, then tell me how many there are.",
                    ),
                    ago(2),
                    Some((Outcome::Completed, 4_000)),
                    vec![
                        background_agent("Count project files"),
                        text(
                            "The file-count agent is running in the background. I'll reply once it reports back.",
                        ),
                    ],
                ),
                turn(
                    2,
                    None,
                    ago(1),
                    Some((Outcome::Completed, 3_000)),
                    vec![
                        task_ended("Count project files"),
                        text(
                            "The project has 214 files: 180 under src, 31 tests and 3 config files at the root.",
                        ),
                    ],
                ),
            ],
            "conversation-ask-single" | "conversation-ask-multi" => {
                status = WireThreadStatus::NeedsApproval;
                let kind = WireRequestKind::Question {
                    questions: rate_limit_questions(),
                };
                approvals.push(pending("q1", "AskUserQuestion", kind.clone(), now));
                if name == "conversation-ask-multi" {
                    progress = Some("q1");
                }
                let mut entries = vec![
                    tool(Kind::Read, "src/server/app.ts", ok, None),
                    text("Before I write the limiter, two things to settle."),
                ];
                entries.extend(asked("q1", "AskUserQuestion", kind, None));
                vec![turn(1, Some(rate_limit), now - 42_000, None, entries)]
            }
            "conversation-ask-answered" => {
                status = WireThreadStatus::Running;
                let questions = rate_limit_questions();
                let answers = vec![
                    WireAnswer {
                        chosen: vec!["Redis".into()],
                        other: None,
                    },
                    WireAnswer {
                        chosen: vec!["/api/export".into(), "/api/reports".into()],
                        other: Some("Also the CSV download in /api/files".into()),
                    },
                ];
                let mut entries = vec![
                    tool(Kind::Read, "src/server/app.ts", ok, None),
                    text("Before I write the limiter, two things to settle."),
                ];
                entries.extend(asked(
                    "q1",
                    "AskUserQuestion",
                    WireRequestKind::Question {
                        questions: questions.clone(),
                    },
                    Some(WireApprovalOutcome::Answered { answers }),
                ));
                entries.push(edit(
                    "src/server/middleware/rateLimit.ts",
                    "",
                    "export const rateLimit = …",
                ));
                entries.extend(asked(
                    "q2",
                    "AskUserQuestion",
                    WireRequestKind::Question {
                        questions: questions[..1].to_vec(),
                    },
                    Some(WireApprovalOutcome::Answered {
                        answers: vec![WireAnswer::default()],
                    }),
                ));
                entries.push(tool(Kind::Edit, "src/server/app.ts", None, None));
                vec![turn(1, Some(rate_limit), now - 91_000, None, entries)]
            }
            "conversation-plan" | "conversation-plan-approved" | "conversation-plan-feedback" => {
                let plan = |plan: &str| WireRequestKind::Plan { plan: plan.into() };
                let prompt =
                    "Plan rate-limiting the export routes: 10 requests per minute per org.";
                let mut entries = vec![
                    tool(Kind::Read, "src/server/app.ts", ok, None),
                    tool(Kind::Read, "src/server/routes/export.ts", ok, None),
                ];
                match name {
                    "conversation-plan" => {
                        status = WireThreadStatus::NeedsApproval;
                        approvals.push(pending("p1", "ExitPlanMode", plan(PLAN), now));
                        entries.extend(asked("p1", "ExitPlanMode", plan(PLAN), None));
                    }
                    "conversation-plan-approved" => {
                        status = WireThreadStatus::Running;
                        entries.extend(asked(
                            "p1",
                            "ExitPlanMode",
                            plan(PLAN),
                            Some(WireApprovalOutcome::PlanApproved {
                                mode: WirePermissionMode::AcceptEdits,
                            }),
                        ));
                        entries.push(edit(
                            "src/server/middleware/rateLimit.ts",
                            "",
                            "export const rateLimit = …",
                        ));
                        entries.push(edit(
                            "src/server/app.ts",
                            "app.use(cache)",
                            "app.use(rateLimit())\napp.use(cache)",
                        ));
                        entries.push(tool(Kind::Command, "pnpm vitest rateLimit", None, None));
                    }
                    _ => {
                        status = WireThreadStatus::NeedsApproval;
                        entries.extend(asked(
                            "p1",
                            "ExitPlanMode",
                            plan(PLAN),
                            Some(WireApprovalOutcome::PlanSentBack {
                                feedback: Some(
                                    "No Redis for now. Keep it in memory, we run one instance."
                                        .into(),
                                ),
                            }),
                        ));
                        entries.push(text(
                            "Fair enough: one instance means an in-memory counter is enough, and nothing new to install.",
                        ));
                        approvals.push(pending("p2", "ExitPlanMode", plan(PLAN_IN_MEMORY), now));
                        entries.extend(asked("p2", "ExitPlanMode", plan(PLAN_IN_MEMORY), None));
                    }
                }
                vec![turn(1, Some(prompt), now - 72_000, None, entries)]
            }
            "conversation-offline" => {
                offline = true;
                status = WireThreadStatus::Running;
                vec![turn(
                    1,
                    Some(rate_limit),
                    now - 190_000,
                    None,
                    vec![
                        edit(
                            "src/server/middleware/rateLimit.ts",
                            "",
                            "export const rateLimit = …",
                        ),
                        tool(
                            Kind::Command,
                            "pnpm vitest rateLimit",
                            ok,
                            Some("✓ 6 passed"),
                        ),
                        text(
                            "The limiter is in place and its tests pass. Next I'll mount it on the export route.",
                        ),
                    ],
                )]
            }
            _ => return None,
        };
        let mut model = Self::fixture_with_projects();
        let thread_id = ThreadId::new(4);
        model.upsert_thread(&WireThread {
            ended_turn: None,
            created_by: None,
            context: Some(WireContextUse {
                tokens: 374_000,
                window: 1_000_000,
            }),
            effort: Some("high".into()),
            model: Some("opus".into()),
            thread_id,
            project_id: Some(ProjectId::new(1)),
            title: "Rate-limit /api/export".into(),
            created_at_ms: minutes_ago(30),
            archived_at_ms: None,
            status,
            approvals,
            queue,
            queue_paused: false,
            auto_resume: None,
            retry_turns,
            permission_mode,
            worktree: None,
            git: None,
            seed: None,
            terminal: None,
        });
        model.set_now(now);
        model.select_thread(thread_id);
        model.follow_selected();
        let transcript = model.transcript_mut();
        transcript.page(thread_id, None, 100, turns, earlier);
        for (turn, index) in open_rows {
            transcript.toggle(crate::view_model::transcript::Key { turn, index });
        }
        if let Some(request_id) = progress {
            transcript.choose(request_id, 1);
            let _ = transcript.ask_next(request_id, "");
            transcript.choose(request_id, 1);
            transcript.choose(request_id, 2);
        }
        if let Some((turn, streaming)) = streaming {
            transcript.streaming(thread_id, turn, Some(streaming));
        }
        if name == "conversation-agents" {
            let tasks = crate::view_model::subagents::fixture_tasks(now);
            model.subagents_mut().tasks(thread_id, 100, tasks);
        }
        if attached {
            let of = model.selection();
            let composer = model.composer_mut();
            composer.attach(
                of,
                WireAttachment::Issue {
                    number: 412,
                    title: "Rate-limit the exports".into(),
                },
            );
            composer.attach(
                of,
                WireAttachment::File {
                    path: "src/server/middleware/rateLimit.ts".into(),
                },
            );
        }
        if in_repository {
            model
                .changes_mut()
                .set(thread_id, crate::view_model::changes::fixture_status());
        }
        for (id, title) in (20..).zip(created) {
            model.upsert_thread(&WireThread {
                thread_id: ThreadId::new(id),
                project_id: Some(ProjectId::new(1)),
                title: title.into(),
                created_at_ms: now - 170_000,
                status: WireThreadStatus::Running,
                created_by: Some(oneiric_protocol::WireCreatedBy {
                    thread_id,
                    tool_call: Some(format!("toolu-{CREATED_CALL}")),
                }),
                ..WireThread::default()
            });
        }
        if name == "conversation-many-threads" {
            model.toggle_asked_thread("r1", Some(1));
        }
        if let Some(description) = background {
            let task = crate::view_model::subagents::fixture_tasks(now)
                .into_iter()
                .find(|task| task.status.is_none())
                .map(|task| WireTask {
                    tool_call: Some(format!("toolu-{description}")),
                    turn: 1,
                    description: description.into(),
                    background: true,
                    started_at_ms: Some(now - 14_000),
                    ..task
                });
            model
                .subagents_mut()
                .tasks(thread_id, 100, task.into_iter().collect());
        }
        if offline {
            model.set_status(crate::view_model::ConnectionStatus::Disconnected(
                "oneiricd did not answer within 5 s".into(),
            ));
        }
        Some(model)
    }

    /// The subagents pane in each of [`SUBAGENTS_FIXTURES`]' states, over
    /// a conversation, for the gallery and tests; `None` for a name that
    /// is not one.
    pub fn fixture_subagents(name: &str) -> Option<Self> {
        use crate::view_model::subagents::fixture_subagent;
        if !SUBAGENTS_FIXTURES.contains(&name) {
            return None;
        }
        let thread_id = ThreadId::new(4);
        if name == "approval-subagent" {
            let mut model = Self::fixture_conversation("conversation-agents")?;
            let now = model.now_ms();
            let asker = oneiric_protocol::WireAsker {
                agent_id: "reports".into(),
                agent_type: Some("Explore".into()),
                description: Some("Audit routes/reports".into()),
                workflow: None,
            };
            model.upsert_thread(&WireThread {
                thread_id,
                project_id: Some(ProjectId::new(1)),
                title: "Rate-limit /api/export".into(),
                created_at_ms: minutes_ago(30),
                status: WireThreadStatus::NeedsApproval,
                approvals: vec![fixture_approval("r1", Some(asker), now)],
                ..WireThread::default()
            });
            return Some(model);
        }
        let mut model = if name == "subagents-empty" {
            let mut model = Self::fixture_conversation("conversation-tools")?;
            model.subagents_mut().tasks(thread_id, 100, Vec::new());
            model
        } else {
            Self::fixture_conversation("conversation-agents")?
        };
        model.toggle_panel(RightPanel::Subagents);
        if name == "subagent-open" {
            let (prompt, entries) = fixture_subagent();
            let now = model.now_ms();
            let subagents = model.subagents_mut();
            // Board 23's subagent runs Haiku.
            subagents.tasks(thread_id, 100, fixture_named_tasks(now));
            subagents.open("export");
            subagents.subagent_transcript(thread_id, "export", 100, Some(prompt), entries);
        }
        if matches!(name, "subagent-row-stopping" | "subagent-stopping") {
            let now = model.now_ms();
            model
                .subagents_mut()
                .tasks(thread_id, 100, fixture_named_tasks(now));
            let _ = model.submit_stop_task("reports");
        }
        if matches!(name, "subagent-running" | "subagent-stopping") {
            use oneiric_protocol::transcript::{WireEntry, WireToolCall, WireToolKind};
            let read = WireEntry::Tool(WireToolCall {
                detail: None,
                started_at_ms: None,
                tests: None,
                id: "r2".into(),
                tool: "Read".into(),
                tool_kind: WireToolKind::Read,
                target: "src/server/routes/reports.ts".into(),
                change: None,
                status: None,
                output: None,
                background: false,
            });
            let subagents = model.subagents_mut();
            subagents.open("reports");
            subagents.subagent_transcript(
                thread_id,
                "reports",
                100,
                Some("Check src/server/routes/reports.ts for a missing rate limit.".into()),
                vec![read],
            );
        }
        Some(model)
    }
}

/// The fixture's tasks, its subagents' model known, and a workflow.
pub(super) fn fixture_named_tasks(now: u64) -> Vec<oneiric_protocol::transcript::WireTask> {
    use oneiric_protocol::transcript::{WireTask, WireTaskKind};
    let mut tasks = crate::view_model::subagents::fixture_tasks(now);
    for task in &mut tasks {
        if task.kind == WireTaskKind::Subagent {
            task.model = Some("Haiku 5.5".into());
        }
    }
    let workflow = WireTask {
        task_id: "workflow".into(),
        kind: WireTaskKind::Workflow,
        tool_call: None,
        description: "Try both limiters under load".into(),
        workflow_name: Some("compare-limiters".into()),
        started_at_ms: Some(now.saturating_sub(31_000)),
        ..tasks[4].clone()
    };
    tasks.push(workflow);
    tasks
}

/// A command asked for by `asked_by`, or the thread's own agent.
pub(super) fn fixture_approval(
    request_id: &str,
    asked_by: Option<oneiric_protocol::WireAsker>,
    now: u64,
) -> WireApproval {
    WireApproval {
        request_id: request_id.into(),
        tool: "Bash".into(),
        subject: "pnpm vitest reports".into(),
        description: Some("Run the report routes’ tests".into()),
        tool_call: None,
        kind: Default::default(),
        always: None,
        asked_by,
        requested_at_ms: now,
    }
}

impl WorkspaceModel {
    /// The Changes tab in each of [`CHANGES_FIXTURES`]' states, over a
    /// conversation, for the gallery and tests; `None` for a name that is
    /// not one.
    pub fn fixture_changes(name: &str) -> Option<Self> {
        use oneiric_protocol::git::{
            WireChangeKind, WireChangedFile, WireGitAction, WireGitRun, WireGitRunState,
            WireGitStatus, WireGitStep,
        };

        use crate::view_model::changes::fixture_status;
        if !CHANGES_FIXTURES.contains(&name) {
            return None;
        }
        let mut model = Self::fixture_conversation("conversation-tools")?;
        let thread_id = ThreadId::new(4);
        let status = match name {
            "changes-clean" => {
                let WireGitStatus::Repository(mut repo) = fixture_status() else {
                    return None;
                };
                repo.files.clear();
                if let Some(upstream) = repo.upstream.as_mut() {
                    upstream.behind = 3;
                }
                WireGitStatus::Repository(repo)
            }
            "changes-not-a-repository" => WireGitStatus::NotARepository,
            "changes-many" => {
                let WireGitStatus::Repository(mut repo) = fixture_status() else {
                    return None;
                };
                repo.files = (0..400_u32)
                    .map(|n| WireChangedFile {
                        path: format!("src/generated/module_{n:03}.rs"),
                        from: None,
                        kind: if n % 3 == 0 {
                            WireChangeKind::Untracked
                        } else {
                            WireChangeKind::Modified
                        },
                        added: Some(n % 40 + 1),
                        removed: Some(n % 7),
                        staging: oneiric_protocol::git::WireStaging::Unstaged,
                    })
                    .collect();
                repo.omitted = 25;
                WireGitStatus::Repository(repo)
            }
            "changes-list" => {
                // Two files staged and one in part, as Zed draws checks.
                let WireGitStatus::Repository(mut repo) = fixture_status() else {
                    return None;
                };
                for file in &mut repo.files {
                    file.staging = match file.path.as_str() {
                        "package.json" | "src/server/middleware/rateLimit.ts" => {
                            oneiric_protocol::git::WireStaging::Staged
                        }
                        "src/server/routes/export.ts" => {
                            oneiric_protocol::git::WireStaging::Partial
                        }
                        _ => oneiric_protocol::git::WireStaging::Unstaged,
                    };
                }
                WireGitStatus::Repository(repo)
            }
            _ => fixture_status(),
        };
        model.changes_mut().set(thread_id, status);
        if name == "changes-base" {
            use oneiric_protocol::git::{
                WireChangeKind, WireChangedFile, WireChangesSource, WireSourceChanges, WireStaging,
            };
            let base = WireChangesSource::Base {
                branch: "main".into(),
            };
            let file = |path: &str, kind, added, removed| WireChangedFile {
                path: path.into(),
                from: None,
                kind,
                added: Some(added),
                removed: Some(removed),
                staging: WireStaging::Unstaged,
            };
            let changes = model.changes_mut();
            let Some(crate::view_model::changes::ChangesRequest::Changes { request_id, .. }) =
                changes.choose_source(base.clone())
            else {
                return None;
            };
            changes.changes_read(
                request_id,
                thread_id,
                &base,
                WireSourceChanges::Files {
                    files: vec![
                        file("package.json", WireChangeKind::Modified, 1, 0),
                        file(
                            "src/server/middleware/rateLimit.ts",
                            WireChangeKind::Added,
                            48,
                            0,
                        ),
                        file(
                            "src/server/routes/export.ts",
                            WireChangeKind::Modified,
                            6,
                            2,
                        ),
                        file(
                            "src/server/routes/export.test.ts",
                            WireChangeKind::Added,
                            31,
                            0,
                        ),
                    ],
                    omitted: 0,
                },
            );
        }
        let run = match name {
            "changes-git-running" => Some(WireGitRun {
                action: WireGitAction::CommitAndPush,
                started_at_ms: minutes_ago(0),
                steps: vec![WireGitStep::Committed {
                    sha: "e52aa13".into(),
                    subject: "Rate-limit /api/export".into(),
                }],
                outcome: WireGitRunState::Running,
            }),
            "changes-git-failed" => Some(WireGitRun {
                action: WireGitAction::Push,
                started_at_ms: minutes_ago(1),
                steps: Vec::new(),
                outcome: WireGitRunState::Failed {
                    message: "! [rejected] main -> main (fetch first)\nhint: Updates were \
                              rejected because the remote contains work that you do not have"
                        .into(),
                },
            }),
            _ => None,
        };
        if let Some(thread) = model.threads.iter_mut().find(|row| row.id == thread_id) {
            thread.git = run;
        }
        Some(model)
    }

    /// The History tab in each of [`HISTORY_FIXTURES`]' states: local
    /// commits over remote ones, a repository with no commit yet, and a
    /// history long enough to scroll, past the daemon's cap.
    pub fn fixture_history(name: &str) -> Option<Self> {
        use oneiric_protocol::git::{WireCommitAuthor, WireGitStatus, WireHistoryCommit};

        use super::RightTab;
        use crate::view_model::changes::fixture_status;
        use crate::view_model::commits::fixture_commits;
        if !HISTORY_FIXTURES.contains(&name) {
            return None;
        }
        let mut model = Self::fixture_conversation("conversation-tools")?;
        let now = model.now_ms();
        let WireGitStatus::Repository(mut repo) = fixture_status() else {
            return None;
        };
        repo.has_remote = true;
        let mut commits = Some(fixture_commits(now));
        match name {
            "history-empty" => commits = None,
            "history-many" => {
                let commit = |n: u64| WireHistoryCommit {
                    sha: format!("{n:07x}{}", "0".repeat(33)),
                    short_sha: format!("{n:07x}"),
                    subject: format!("Regenerate module {n:03}"),
                    author: if n.is_multiple_of(4) {
                        WireCommitAuthor::You
                    } else {
                        WireCommitAuthor::Claude
                    },
                    committed_at_ms: now.saturating_sub(n * 3 * 3_600_000),
                };
                if let Some(commits) = &mut commits {
                    commits.local = (0..3).map(commit).collect();
                    commits.remote = (3..500).map(commit).collect();
                    commits.more = true;
                }
            }
            _ => {}
        }
        repo.commits = commits.map(Box::new);
        model
            .changes_mut()
            .set(ThreadId::new(4), WireGitStatus::Repository(repo));
        model.select_right_tab(RightTab::History);
        Some(model)
    }
}

/// The History tab's states the gallery renders.
pub const HISTORY_FIXTURES: [&str; 3] = ["history-commits", "history-empty", "history-many"];

impl WorkspaceModel {
    /// The Pull requests panel in each of [`PULL_REQUESTS_FIXTURES`]'
    /// states, over a conversation (boards 5 and 6), for the gallery and
    /// tests; `None` for a name that is not one.
    pub fn fixture_pull_requests(name: &str) -> Option<Self> {
        use crate::view_model::pull_request_panel::changes::LineAt;
        use crate::view_model::pull_request_panel::editing::EditTarget;
        use crate::view_model::pull_request_panel::fixtures::{
            fixture, fixture_changes, fixture_merged, fixture_open, fixture_ready,
            fixture_reviewing,
        };
        use crate::view_model::pull_request_panel::{PullRequestPanel, PullRequestTab};
        if !PULL_REQUESTS_FIXTURES.contains(&name) {
            return None;
        }
        let mut model = Self::fixture_conversation("conversation-tools")?;
        let thread = ThreadId::new(4);
        let now = model.now_ms();
        let line = |line| LineAt {
            file: 1,
            hunk: 0,
            line,
        };
        let panel = match name {
            "pull-request-open" => fixture_open(thread, now),
            "pull-request-ready" => fixture_ready(thread, now),
            "pull-request-commits" => {
                let mut panel = fixture_open(thread, now);
                panel.select_tab(PullRequestTab::Commits);
                panel
            }
            "pull-request-changes" => {
                let mut panel = fixture_changes(thread, now);
                panel.press_line(line(2), false);
                panel.drag_line(line(3));
                panel.release_lines();
                panel
            }
            "pull-request-reviewing" => fixture_reviewing(thread, now),
            "pull-request-editing" => {
                let mut panel = fixture_open(thread, now);
                panel.edit(EditTarget::Description);
                panel
            }
            "pull-request-replying" => {
                let mut panel = fixture_open(thread, now);
                panel.edit(EditTarget::Reply("PRRT_1".into()));
                panel
            }
            "pull-request-merged" => fixture_merged(thread, now),
            "pull-requests-not-on-github" => {
                let mut panel = fixture(thread, now);
                panel.set_list(
                    thread,
                    oneiric_protocol::pull_requests::WirePullRequestList {
                        repository: None,
                        pull_requests: Vec::new(),
                        read_at_ms: Some(now),
                        problem: None,
                    },
                );
                panel
            }
            "pull-requests-loading" => {
                let mut panel = PullRequestPanel::default();
                panel.show(Some(thread));
                panel
            }
            _ => fixture(thread, now),
        };
        *model.pull_request_panel_mut() = panel;
        model.toggle_panel(RightPanel::PullRequests);
        Some(model)
    }

    /// Pull requests where they show (ADR 0020), in each of
    /// [`GITHUB_FIXTURES`]' states, for the gallery and tests; `None` for
    /// a name that is not one.
    pub fn fixture_github(name: &str) -> Option<Self> {
        use oneiric_protocol::github::{
            WireChecks, WireGhCli, WireGhSignIn, WireGithub, WirePullRequest,
            WirePullRequestState as State, WireThreadPullRequest,
        };

        let pull = |thread: u64, number: u64, state, checks, review| WireThreadPullRequest {
            thread_id: ThreadId::new(thread),
            pull_request: WirePullRequest {
                number,
                title: "Rate-limit /api/export".into(),
                url: format!("https://github.com/octo/app/pull/{number}"),
                state,
                review,
                checks,
                base_branch: "main".into(),
                head_branch: format!("oneiric/thread-{thread}"),
            },
        };
        let github = |pull_requests| WireGithub {
            checking: false,
            checked_at_ms: Some(minutes_ago(1)),
            cli: WireGhCli::Found {
                path: r"C:\Program Files\GitHub CLI\gh.exe".into(),
                version: Some("2.106.0".into()),
                sign_in: WireGhSignIn::SignedIn {
                    login: "octocat".into(),
                },
            },
            git: Default::default(),
            pull_requests,
            read_at_ms: Some(minutes_ago(1)),
            stale: false,
            problem: None,
        };
        match name {
            // The canvas's sidebar: the number, "CI failing", a merged one's number.
            "sidebar-pull-requests" => {
                let mut model = Self::fixture_with_projects();
                model.set_github(&github(vec![
                    pull(4, 131, State::Open, Some(WireChecks::Pending), None),
                    pull(2, 128, State::Open, Some(WireChecks::Failing), None),
                    pull(1, 126, State::Merged, Some(WireChecks::Passing), None),
                ]));
                Some(model)
            }
            // The canvas's sidebar: the project's open pull requests and
            // issues under its threads.
            "sidebar-open-items" => {
                let mut model = Self::fixture_github("sidebar-pull-requests")?;
                model.select_thread(ThreadId::new(4));
                model.set_open_items(ProjectId::new(1), crate::view_model::open_items::fixture());
                Some(model)
            }
            _ => None,
        }
    }
}

/// Where pull requests show, as the gallery renders it: the sidebar's
/// rows, and the open items under them.
pub const GITHUB_FIXTURES: [&str; 2] = ["sidebar-pull-requests", "sidebar-open-items"];

/// The Changes tab's states the gallery renders: files changed, a clean
/// worktree behind its upstream, a folder in no repository, a list
/// long enough to scroll, the git button running and after a failure, the
/// files as a tree (the view options' Tree), and a branch's changes since
/// its base (the mode menu's Compare Against Base).
pub const CHANGES_FIXTURES: [&str; 8] = [
    "changes-list",
    "changes-tree",
    "changes-base",
    "changes-clean",
    "changes-not-a-repository",
    "changes-many",
    "changes-git-running",
    "changes-git-failed",
];

/// The Pull requests panel's gallery scenes.
pub const PULL_REQUESTS_FIXTURES: [&str; 11] = [
    "pull-requests-list",
    "pull-request-open",
    "pull-request-ready",
    "pull-request-commits",
    "pull-request-changes",
    "pull-request-reviewing",
    "pull-request-editing",
    "pull-request-replying",
    "pull-request-merged",
    "pull-requests-not-on-github",
    "pull-requests-loading",
];

/// The subagents pane's states the gallery renders: its list, a finished
/// subagent open, a running one open, and a thread with none; a task being
/// stopped, on its row and in its header; and an approval a subagent asks
/// for.
pub const SUBAGENTS_FIXTURES: [&str; 7] = [
    "subagents-list",
    "subagent-open",
    "subagent-running",
    "subagents-empty",
    "subagent-row-stopping",
    "subagent-stopping",
    "approval-subagent",
];

/// The gallery's terminals, after the design canvas's boards 1 to 4.
pub const TERMINAL_FIXTURES: [&str; 5] = [
    "terminal-panel",
    "terminal-agent-commands",
    "terminal-split",
    "terminal-thread",
    "terminal-empty",
];

/// What the daemon would send for a [`TERMINAL_FIXTURES`] scenario.
#[derive(Debug, Clone, Default)]
pub struct TerminalFixture {
    pub thread_id: Option<ThreadId>,
    pub terminals: Vec<WireTerminal>,
    /// What each shows, with its commands.
    pub screens: Vec<(TerminalId, String, Vec<WireBlock>)>,
    pub scripts: Vec<WireScript>,
}

impl WorkspaceModel {
    /// A [`TERMINAL_FIXTURES`] scenario: the selected thread with its
    /// panel open, and what its terminals show.
    pub fn fixture_terminals(name: &str) -> Option<(Self, TerminalFixture)> {
        let mut model = Self::fixture_conversation("conversation-tools")?;
        let thread_id = model.selected_thread()?;
        let shell = |id: u64, tab: u64| WireTerminal {
            terminal_id: TerminalId::new(id),
            tab,
            kind: WireTerminalKind::Shell,
            shell: "zsh".into(),
            title: None,
            folder: "/work/acme-web/.worktrees/eng-412".into(),
            state: WireTerminalState::Idle,
            port: None,
        };
        let dev = |tab: u64| WireTerminal {
            kind: WireTerminalKind::Command {
                name: "dev".into(),
                command: "pnpm dev".into(),
            },
            state: WireTerminalState::Running,
            port: Some(5174),
            ..shell(2, tab)
        };
        let (typed, blocks) = session();
        let zsh = (TerminalId::new(1), typed, blocks);
        let vite = (
            TerminalId::new(2),
            "\x1b[32m  VITE v6.2.1  ready in 412 ms\x1b[0m\r\n\r\n  ➜  Local:   \
             \x1b[34mhttp://localhost:5174/\x1b[0m\r\n\x1b[90m  ➜  Network: use --host to \
             expose\x1b[0m\r\n\x1b[35m[api]\x1b[0m listening on :5174\r\n"
                .to_owned(),
            Vec::new(),
        );
        let scripts = [("dev", "pnpm dev"), ("test:watch", "pnpm vitest")]
            .map(|(name, command)| WireScript {
                name: name.into(),
                command: command.into(),
            })
            .into();
        let (terminals, screens) = match name {
            "terminal-panel" => (vec![shell(1, 1), dev(2)], vec![zsh, vite]),
            // With no terminal of the user's, the agent's tab is the open
            // one.
            "terminal-agent-commands" => (Vec::new(), Vec::new()),
            "terminal-split" => (vec![dev(1), shell(1, 1)], vec![zsh, vite]),
            "terminal-empty" => {
                model = Self::fixture_conversation("conversation-empty")?;
                (Vec::new(), Vec::new())
            }
            "terminal-thread" => {
                let mut model = Self::fixture_with_projects();
                let mut thread = WireThread {
                    title: "Flaky export test".into(),
                    terminal: Some("claude".into()),
                    ..Self::fixture_thread(4)
                };
                thread.project_id = Some(ProjectId::new(1));
                model.upsert_thread(&thread);
                model.select_thread(thread.thread_id);
                let agent = WireTerminal {
                    kind: WireTerminalKind::Agent {
                        command: "claude".into(),
                    },
                    ..shell(1, 1)
                };
                let fixture = TerminalFixture {
                    thread_id: Some(thread.thread_id),
                    terminals: vec![agent],
                    screens: vec![zsh],
                    scripts: Vec::new(),
                };
                return Some((model, fixture));
            }
            _ => return None,
        };
        let thread_id = model.selected_thread().unwrap_or(thread_id);
        model.terminals.show(thread_id);
        let fixture = TerminalFixture {
            thread_id: Some(thread_id),
            terminals,
            screens,
            scripts,
        };
        Some((model, fixture))
    }

    /// A thread as the daemon sends one, with nothing to say of it.
    fn fixture_thread(id: u64) -> WireThread {
        WireThread {
            ended_turn: None,
            created_by: None,
            thread_id: ThreadId::new(id),
            project_id: None,
            title: String::new(),
            model: None,
            effort: None,
            context: None,
            seed: None,
            created_at_ms: minutes_ago(1),
            archived_at_ms: None,
            status: Default::default(),
            queue: Vec::new(),
            queue_paused: false,
            retry_turns: Vec::new(),
            approvals: Vec::new(),
            auto_resume: None,
            permission_mode: None,
            worktree: None,
            git: None,
            terminal: None,
        }
    }
}

/// What a shell shows after a few commands, as the daemon sends it.
fn session() -> (String, Vec<WireBlock>) {
    let ran = [
        (
            "pnpm vitest run rateLimit",
            Some(0),
            "\x1b[32m✓\x1b[0m src/server/middleware/rateLimit.test.ts (6 tests) 41ms\r\n\
             \x1b[90m Test Files  1 passed (1)\r\n      Tests  6 passed (6)\x1b[0m\r\n",
        ),
        (
            "pnpm lint",
            Some(1),
            "src/server/routes/export.ts\r\n  \x1b[31m3:10  error\x1b[0m  'formatRow' is \
             defined but never used\r\n",
        ),
        (
            "git log --oneline -2",
            Some(0),
            "\x1b[33me7f0c21\x1b[0m Remove unused formatRow import\r\n\x1b[33m8d2b771\x1b[0m \
             Wire limiter into /api/export\r\n",
        ),
        ("", None, ""),
    ];
    let mut text = String::new();
    let mut blocks = Vec::new();
    for (id, (command, exit_code, output)) in (1..).zip(ran) {
        text.push_str(&format!(
            "\x1b]8;id=prompt-{id};{PROMPT_LINK}{id}\x1b\\\x1b[34meng-412\x1b[0m \x1b[90m❯\x1b[0m \
             \x1b]8;;\x1b\\{command}"
        ));
        if exit_code.is_some() {
            text.push_str("\r\n");
            text.push_str(output);
        }
        blocks.push(WireBlock {
            id,
            command: exit_code.map(|_| command.to_owned()),
            state: match exit_code {
                Some(_) => WireBlockState::Finished { exit_code },
                None => WireBlockState::Prompt,
            },
        });
    }
    (text, blocks)
}
