//! Transcripts: what a thread's turns showed, kept so a client can show
//! the conversation (ADR 0011). The executor records each finished piece
//! of a turn (a reply's text, a thought, a tool call, its result, a
//! background task starting or ending) as a [`TranscriptItem`]; what
//! streams while a piece is unfinished is never recorded.
//!
//! [`TurnTranscript`] folds one turn's events, in log order, into the
//! entries a client shows ([`Entry`]): a tool call and its result become
//! one entry, an approval and its answer another. Entries are only added
//! or changed in place, so an entry's index in its turn never changes and
//! a client can take a change to one entry on its own.

use crate::{
    ApprovalOutcome, ApprovalRequest, Attachment, Event, GitRun, Timestamp, TurnOutcome, TurnUsage,
};

/// One finished piece of a turn, as the provider's adapter worked it out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptItem {
    /// The tool call (a subagent) this belongs to, or `None` for the
    /// thread's own conversation.
    pub parent: Option<String>,
    /// The model that wrote it, as the provider names it, if it is a
    /// subagent's and the provider says: a task's start does not name one,
    /// so the first piece that does tells the task's ([`crate::Task`]).
    pub model: Option<String>,
    pub kind: ItemKind,
}

impl TranscriptItem {
    /// A piece of the thread's own conversation.
    pub fn main(kind: ItemKind) -> Self {
        Self {
            parent: None,
            model: None,
            kind,
        }
    }

    /// The item as committed at `now`: a tool call, and a task's start or
    /// end, get the time (unless they have one), so a client can say how
    /// long one has run.
    #[must_use]
    pub fn stamped(mut self, now: Timestamp) -> Self {
        match &mut self.kind {
            ItemKind::ToolCall(call) => {
                call.started_at.get_or_insert(now);
            }
            ItemKind::TaskStarted(started) => {
                started.started_at.get_or_insert(now);
            }
            ItemKind::TaskEnded(ended) => {
                ended.ended_at.get_or_insert(now);
            }
            _ => {}
        }
        self
    }
}

/// What a [`TranscriptItem`] is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemKind {
    /// A block of the agent's reply (Markdown).
    Text { text: String },
    /// The agent thought; `text` is what it showed of it (providers often
    /// show nothing), and `duration_ms` how long it took, if known.
    Thinking {
        text: Option<String>,
        duration_ms: Option<u64>,
    },
    /// The agent called a tool.
    ToolCall(ToolCall),
    /// A tool call's result.
    ToolResult(ToolResult),
    /// A task (a subagent, a command or a workflow) started; it may run on after
    /// the turn, in the background.
    TaskStarted(TaskStarted),
    /// A task ended.
    TaskEnded(TaskEnded),
}

/// A tool call, in the words a person is shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCall {
    /// The provider's id for the call; its result names it.
    pub id: String,
    /// The tool, as the provider names it (`Bash`, `Edit`, `mcp__x__y`).
    pub tool: String,
    pub kind: ToolKind,
    /// What it acts on, in one line: a file, a command, a pattern.
    pub target: String,
    /// For a change to a file: what it replaces and with what, shortened.
    pub change: Option<FileChange>,
    /// When it was committed, as [`TaskStarted::started_at`].
    pub started_at: Option<Timestamp>,
}

/// A tool call's result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolResult {
    /// The call's id ([`ToolCall::id`]).
    pub id: String,
    pub status: ToolStatus,
    /// What it printed or returned, shortened by the adapter.
    pub output: Option<String>,
    /// What came of it in a few words ("64 lines", "exit code 1"), if the
    /// adapter can say.
    pub detail: Option<String>,
    /// The tests it ran, for a command whose output says.
    pub tests: Option<TestRun>,
    /// Where in the file its change went, for an edit of one that was
    /// there, in order.
    pub hunks: Vec<DiffHunk>,
}

/// How many tests a command ran, as its output says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TestRun {
    pub passed: u32,
    pub failed: u32,
}

/// Lines of a file an edit changed, with a few around them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffHunk {
    /// The number of its first line before the edit, and after it.
    pub old_start: u32,
    pub new_start: u32,
    /// Its lines, each starting with ` ` (kept), `-` (removed) or `+`
    /// (added).
    pub lines: Vec<String>,
}

/// What kind of thing a tool call does, so a client can word it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolKind {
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
    /// Creates threads ([`crate::CreatedBy`]).
    Threads,
    Other,
}

/// A change to a file a tool call makes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    /// The text it replaces (empty for a new file).
    pub removed: String,
    /// The text it puts there.
    pub added: String,
    /// How many lines it removes and adds, counted before shortening:
    /// from its hunks once there are any, which leave out lines the edit
    /// names but keeps.
    pub lines_removed: u32,
    pub lines_added: u32,
    /// Where in the file it went, once its result said.
    pub hunks: Vec<DiffHunk>,
}

impl FileChange {
    /// Take where the change went from its result.
    fn place(&mut self, hunks: &[DiffHunk]) {
        if hunks.is_empty() {
            return;
        }
        let count = |sign: char| {
            let lines = hunks.iter().flat_map(|hunk| &hunk.lines);
            u32::try_from(lines.filter(|line| line.starts_with(sign)).count()).unwrap_or(u32::MAX)
        };
        self.lines_removed = count('-');
        self.lines_added = count('+');
        self.hunks = hunks.to_vec();
    }
}

/// How a tool call went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolStatus {
    Succeeded,
    Failed,
    /// The user (or a rule) did not allow it.
    Denied,
    /// It was stopped while it ran (the turn was interrupted).
    Stopped,
}

/// A task that started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskStarted {
    /// The provider's id for the task.
    pub task_id: String,
    /// The tool call that started it, if the provider says.
    pub tool_id: Option<String>,
    /// What it does, in the provider's words.
    pub description: String,
    pub kind: TaskKind,
    /// It runs in the background: the turn may end before it does.
    pub background: bool,
    /// A subagent's type (`general-purpose`), if the provider says.
    pub agent_type: Option<String>,
    /// What the subagent was asked, shortened by the adapter.
    pub prompt: Option<String>,
    /// When it was committed: stamped by `decide`, so the executor leaves
    /// it out. `None` in logs from before tasks were timed.
    pub started_at: Option<Timestamp>,
}

/// What a task is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskKind {
    /// A subagent: it has a conversation of its own.
    Subagent,
    /// A command.
    Command,
    /// A script that starts agents of its own (Claude's workflows), by
    /// its name, if it has one. Its agents are no tasks of the thread's.
    Workflow { name: Option<String> },
}

/// A task that ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskEnded {
    pub task_id: String,
    pub status: TaskStatus,
    /// The provider's summary of what it found or did.
    pub summary: Option<String>,
    /// How many tokens a subagent used, if the provider says.
    pub tokens: Option<u64>,
    /// How long it ran, if the provider says.
    pub duration_ms: Option<u64>,
    /// When it was committed, as [`TaskStarted::started_at`].
    pub ended_at: Option<Timestamp>,
}

/// How a task ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskStatus {
    Completed,
    Stopped,
    Failed,
}

/// One thing a turn shows, folded from its events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    Text {
        text: String,
    },
    Thinking {
        text: Option<String>,
        duration_ms: Option<u64>,
    },
    /// A tool call, and how it went once its result came (`None` while it
    /// runs).
    Tool {
        call: ToolCall,
        status: Option<ToolStatus>,
        output: Option<String>,
        /// What came of it in a few words ([`ToolResult::detail`]).
        detail: Option<String>,
        tests: Option<TestRun>,
        /// It started a task that runs in the background.
        background: bool,
    },
    /// The agent asked whether it may run a tool call; `outcome` is the
    /// answer once there is one.
    Approval {
        request: ApprovalRequest,
        outcome: Option<ApprovalOutcome>,
    },
    /// A tool call refused at once, without asking.
    Denied {
        tool: String,
        reason: String,
    },
    /// The turn waited for a plan's usage limit to reset; `over` once it
    /// went on.
    UsageLimitWait {
        resets_at: Option<Timestamp>,
        over: bool,
    },
    /// A background task, started in an earlier turn, ended.
    TaskEnded {
        description: Option<String>,
        status: TaskStatus,
        summary: Option<String>,
    },
    /// A git action the user ran from the git button after this turn
    /// (ADR 0017): its steps so far, and how it ended.
    Git(GitRun),
}

/// How a turn ended, as its transcript shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnEnding {
    pub outcome: TurnOutcome,
    /// The provider's final words (for a usage limit, its message).
    pub reply: Option<String>,
    pub ended_at: Timestamp,
    pub usage: Option<TurnUsage>,
    /// The model that answered, by its full name, if the provider said.
    pub model: Option<String>,
}

/// One turn's transcript, folded from its events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnTranscript {
    pub turn: u64,
    /// The user's message; `None` for a turn the provider began itself.
    pub prompt: Option<String>,
    /// What the user attached to the message.
    pub attachments: Vec<Attachment>,
    pub started_at: Timestamp,
    /// The user asked to stop it.
    pub stop_requested: bool,
    pub ending: Option<TurnEnding>,
    pub entries: Vec<Entry>,
    /// The tasks this turn started, so one that ends here is known to be
    /// its own, whatever else the fold has seen.
    own_tasks: Vec<String>,
}

/// What applying one event to a turn changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Changed {
    /// Nothing the transcript shows.
    Nothing,
    /// The turn's own fields (prompt, stop, ending).
    Turn,
    /// The entry at this index, added or changed.
    Entry(usize),
}

impl TurnTranscript {
    /// The transcript a turn starts with, from its `TurnStarted` event.
    pub fn started(
        turn: u64,
        prompt: Option<String>,
        attachments: Vec<Attachment>,
        started_at: Timestamp,
    ) -> Self {
        Self {
            turn,
            prompt,
            attachments,
            started_at,
            stop_requested: false,
            ending: None,
            entries: Vec::new(),
            own_tasks: Vec::new(),
        }
    }

    /// Fold `event` (one of this turn's, in log order) into the
    /// transcript. `tasks` names the tasks started so far in the
    /// thread, so a background task ending in a later turn can say what
    /// it was.
    pub fn apply(&mut self, event: &Event, tasks: &TaskNames) -> Changed {
        match event {
            Event::TranscriptRecorded { item, turn, .. } if *turn == self.turn => {
                if item.parent.is_some() {
                    return Changed::Nothing;
                }
                self.apply_item(&item.kind, tasks)
            }
            Event::ToolCallDenied {
                turn, tool, reason, ..
            } if *turn == self.turn => self.push(Entry::Denied {
                tool: tool.clone(),
                reason: reason.clone(),
            }),
            Event::ApprovalRequested { turn, request, .. } if *turn == self.turn => {
                self.push(Entry::Approval {
                    request: request.clone(),
                    outcome: None,
                })
            }
            Event::ApprovalResolved {
                turn,
                request_id,
                outcome,
                ..
            } if *turn == self.turn => self
                .position(|entry| {
                    matches!(entry, Entry::Approval { request, outcome: None }
                        if request.request_id == *request_id)
                })
                .map_or(Changed::Nothing, |index| {
                    if let Entry::Approval { outcome: o, .. } = &mut self.entries[index] {
                        *o = Some(outcome.clone());
                    }
                    Changed::Entry(index)
                }),
            Event::UsageLimitWaitStarted {
                turn, resets_at, ..
            } if *turn == self.turn => self.push(Entry::UsageLimitWait {
                resets_at: *resets_at,
                over: false,
            }),
            Event::UsageLimitWaitEnded { turn, .. } if *turn == self.turn => self
                .position(|entry| matches!(entry, Entry::UsageLimitWait { over: false, .. }))
                .map_or(Changed::Nothing, |index| {
                    if let Entry::UsageLimitWait { over, .. } = &mut self.entries[index] {
                        *over = true;
                    }
                    Changed::Entry(index)
                }),
            Event::GitActionStarted {
                turn,
                action,
                started_at,
                ..
            } if *turn == self.turn => self.push(Entry::Git(GitRun::started(*action, *started_at))),
            Event::GitStepDone { turn, step, .. } if *turn == self.turn => {
                self.git_mut().map_or(Changed::Nothing, |(index, run)| {
                    run.steps.push(step.clone());
                    Changed::Entry(index)
                })
            }
            Event::GitActionEnded { turn, failure, .. } if *turn == self.turn => {
                self.git_mut().map_or(Changed::Nothing, |(index, run)| {
                    run.end(failure.as_deref());
                    Changed::Entry(index)
                })
            }
            Event::TurnStopRequested { turn, .. } if *turn == self.turn => {
                self.stop_requested = true;
                Changed::Turn
            }
            Event::TurnEnded {
                turn,
                outcome,
                reply,
                usage,
                model,
                ended_at,
                ..
            } if *turn == self.turn => {
                // A turn recorded before transcripts were kept has only
                // its final reply: show that.
                if self.entries.is_empty()
                    && let Some(reply) = reply.as_ref().filter(|_| {
                        matches!(outcome, TurnOutcome::Completed | TurnOutcome::Interrupted)
                    })
                {
                    self.entries.push(Entry::Text {
                        text: reply.clone(),
                    });
                }
                self.ending = Some(TurnEnding {
                    outcome: outcome.clone(),
                    reply: reply.clone(),
                    ended_at: *ended_at,
                    usage: *usage,
                    model: model.clone(),
                });
                Changed::Turn
            }
            _ => Changed::Nothing,
        }
    }

    fn apply_item(&mut self, kind: &ItemKind, tasks: &TaskNames) -> Changed {
        if let Some(changed) = fold_piece(&mut self.entries, kind) {
            return changed;
        }
        match kind {
            ItemKind::Text { .. }
            | ItemKind::Thinking { .. }
            | ItemKind::ToolCall(_)
            | ItemKind::ToolResult(_) => Changed::Nothing,
            ItemKind::TaskStarted(started) => {
                self.own_tasks.push(started.task_id.clone());
                self.mark_background(started)
            }
            // A task this turn did not start (a background task from an
            // earlier one): say here that it ended. Whether there is an
            // entry depends on this turn's own events alone, so every fold
            // of the turn (a page, or the live one) has the same entries;
            // only its name depends on what else the fold has seen.
            ItemKind::TaskEnded(ended) if !self.own_tasks.contains(&ended.task_id) => {
                self.push(Entry::TaskEnded {
                    description: tasks
                        .get(&ended.task_id)
                        .map(|task| task.description.clone()),
                    status: ended.status,
                    summary: ended.summary.clone(),
                })
            }
            ItemKind::TaskEnded(_) => Changed::Nothing,
        }
    }

    /// A background task's tool call says it runs in the background.
    fn mark_background(&mut self, started: &TaskStarted) -> Changed {
        match &started.tool_id {
            Some(tool_id) if started.background => match self.tool_mut(tool_id) {
                Some((index, Entry::Tool { background, .. })) => {
                    *background = true;
                    Changed::Entry(index)
                }
                _ => Changed::Nothing,
            },
            _ => Changed::Nothing,
        }
    }

    fn push(&mut self, entry: Entry) -> Changed {
        self.entries.push(entry);
        Changed::Entry(self.entries.len() - 1)
    }

    fn position(&self, wanted: impl Fn(&Entry) -> bool) -> Option<usize> {
        self.entries.iter().rposition(wanted)
    }

    /// The running git action's entry, with its index.
    fn git_mut(&mut self) -> Option<(usize, &mut GitRun)> {
        let index = self.position(|entry| matches!(entry, Entry::Git(run) if run.running()))?;
        match &mut self.entries[index] {
            Entry::Git(run) => Some((index, run)),
            _ => None,
        }
    }

    fn tool_mut(&mut self, id: &str) -> Option<(usize, &mut Entry)> {
        tool_mut(&mut self.entries, id)
    }
}

/// Fold a piece of a conversation (the thread's own, or a subagent's)
/// into its entries: a reply's text, a thought, a tool call, or a
/// result, which changes its call's entry in place. `None` for a task's
/// start or end, which each conversation takes in its own way.
fn fold_piece(entries: &mut Vec<Entry>, kind: &ItemKind) -> Option<Changed> {
    let push = |entries: &mut Vec<Entry>, entry| {
        entries.push(entry);
        Changed::Entry(entries.len() - 1)
    };
    Some(match kind {
        ItemKind::Text { text } => push(entries, Entry::Text { text: text.clone() }),
        ItemKind::Thinking { text, duration_ms } => push(
            entries,
            Entry::Thinking {
                text: text.clone(),
                duration_ms: *duration_ms,
            },
        ),
        ItemKind::ToolCall(call) => push(
            entries,
            Entry::Tool {
                call: call.clone(),
                status: None,
                output: None,
                detail: None,
                tests: None,
                background: false,
            },
        ),
        ItemKind::ToolResult(result) => match tool_mut(entries, &result.id) {
            Some((
                index,
                Entry::Tool {
                    call,
                    status,
                    output,
                    detail,
                    tests,
                    ..
                },
            )) => {
                *status = Some(result.status);
                output.clone_from(&result.output);
                detail.clone_from(&result.detail);
                *tests = result.tests;
                if let Some(change) = &mut call.change {
                    change.place(&result.hunks);
                }
                Changed::Entry(index)
            }
            _ => Changed::Nothing,
        },
        ItemKind::TaskStarted(_) | ItemKind::TaskEnded(_) => return None,
    })
}

/// The latest entry for tool call `id`, and its index.
fn tool_mut<'a>(entries: &'a mut [Entry], id: &str) -> Option<(usize, &'a mut Entry)> {
    let index = entries
        .iter()
        .rposition(|entry| matches!(entry, Entry::Tool { call, .. } if call.id == id))?;
    Some((index, &mut entries[index]))
}

/// One subagent's own conversation, folded from the items recorded under
/// its tool call (`parent`), wherever they lie in the thread's turns: its
/// replies, thoughts and tool calls, as a turn's are. Entries are only
/// added or changed in place, so an entry's index never changes. When
/// its task ends with a summary its own items did not end with (`claude`
/// does not always send a subagent's last reply), the summary is its last
/// entry: what it reported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentTranscript {
    /// Its task's id.
    pub task_id: String,
    /// The tool call that started it: its items' `parent`.
    pub tool_id: String,
    pub entries: Vec<Entry>,
}

impl SubagentTranscript {
    pub fn new(task_id: String, tool_id: String) -> Self {
        Self {
            task_id,
            tool_id,
            entries: Vec::new(),
        }
    }

    /// Fold `event` (one of the thread's, in log order) into it, if it is
    /// one of the subagent's items or its task's end.
    pub fn apply(&mut self, event: &Event) -> Changed {
        let Event::TranscriptRecorded { item, .. } = event else {
            return Changed::Nothing;
        };
        match (&item.parent, &item.kind) {
            (Some(parent), kind) if *parent == self.tool_id => {
                fold_piece(&mut self.entries, kind).unwrap_or(Changed::Nothing)
            }
            (None, ItemKind::TaskEnded(ended)) if ended.task_id == self.task_id => {
                match &ended.summary {
                    Some(summary)
                        if !matches!(self.entries.last(),
                            Some(Entry::Text { text }) if text.trim() == summary.trim()) =>
                    {
                        self.entries.push(Entry::Text {
                            text: summary.clone(),
                        });
                        Changed::Entry(self.entries.len() - 1)
                    }
                    _ => Changed::Nothing,
                }
            }
            _ => Changed::Nothing,
        }
    }
}

/// The tasks a thread's turns started, so an ending can name its task.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskNames {
    tasks: std::collections::HashMap<String, KnownTask>,
}

/// What is known of a task from its start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownTask {
    /// The turn it started in.
    pub turn: u64,
    pub description: String,
    pub background: bool,
}

impl TaskNames {
    /// Remember the task `event` starts, if it starts one.
    pub fn learn(&mut self, event: &Event) {
        if let Event::TranscriptRecorded { turn, item, .. } = event
            && item.parent.is_none()
            && let ItemKind::TaskStarted(started) = &item.kind
        {
            self.tasks.insert(
                started.task_id.clone(),
                KnownTask {
                    turn: *turn,
                    description: started.description.clone(),
                    background: started.background,
                },
            );
        }
    }

    pub fn get(&self, task_id: &str) -> Option<&KnownTask> {
        self.tasks.get(task_id)
    }
}

/// The turn `event` belongs to, if it is one a transcript shows.
pub fn turn_of(event: &Event) -> Option<u64> {
    match event {
        Event::TurnStarted { turn, .. }
        | Event::TranscriptRecorded { turn, .. }
        | Event::ToolCallDenied { turn, .. }
        | Event::ApprovalRequested { turn, .. }
        | Event::ApprovalResolved { turn, .. }
        | Event::UsageLimitWaitStarted { turn, .. }
        | Event::UsageLimitWaitEnded { turn, .. }
        | Event::TurnStopRequested { turn, .. }
        | Event::GitActionStarted { turn, .. }
        | Event::GitStepDone { turn, .. }
        | Event::GitActionEnded { turn, .. }
        | Event::TurnEnded { turn, .. } => Some(*turn),
        _ => None,
    }
}

/// Fold one thread's events, oldest first, into its turns' transcripts.
/// Events before the first `TurnStarted` given (an earlier page's) are
/// skipped.
pub fn fold_turns<'a>(events: impl IntoIterator<Item = &'a Event>) -> Vec<TurnTranscript> {
    let mut tasks = TaskNames::default();
    let mut turns: Vec<TurnTranscript> = Vec::new();
    for event in events {
        tasks.learn(event);
        if let Event::TurnStarted {
            turn,
            text,
            attachments,
            started_at,
            ..
        } = event
        {
            turns.push(TurnTranscript::started(
                *turn,
                text.clone(),
                attachments.clone(),
                *started_at,
            ));
        } else if let Some(last) = turns.last_mut() {
            last.apply(event, &tasks);
        }
    }
    turns
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ThreadId;

    const THREAD: ThreadId = ThreadId::new(1);

    fn at(ms: u64) -> Timestamp {
        Timestamp::from_millis(ms)
    }

    fn started(turn: u64, text: Option<&str>) -> Event {
        Event::TurnStarted {
            attachments: Vec::new(),
            thread_id: THREAD,
            turn,
            text: text.map(str::to_owned),
            started_at: at(turn * 1000),
        }
    }

    fn item(turn: u64, kind: ItemKind) -> Event {
        Event::TranscriptRecorded {
            thread_id: THREAD,
            turn,
            item: TranscriptItem::main(kind),
        }
    }

    fn call(id: &str, kind: ToolKind, target: &str) -> ItemKind {
        ItemKind::ToolCall(ToolCall {
            started_at: None,
            id: id.into(),
            tool: "Bash".into(),
            kind,
            target: target.into(),
            change: None,
        })
    }

    fn ended(turn: u64, outcome: TurnOutcome, reply: Option<&str>) -> Event {
        Event::TurnEnded {
            model: None,
            thread_id: THREAD,
            turn,
            outcome,
            reply: reply.map(str::to_owned),
            usage: None,
            ended_at: at(turn * 1000 + 500),
        }
    }

    #[test]
    fn a_tool_call_and_its_result_are_one_entry() {
        let events = [
            started(1, Some("run the tests")),
            item(
                1,
                ItemKind::Text {
                    text: "Running them.".into(),
                },
            ),
            item(1, call("t1", ToolKind::Command, "cargo test")),
            item(
                1,
                ItemKind::ToolResult(ToolResult {
                    detail: None,
                    hunks: Vec::new(),
                    tests: None,
                    id: "t1".into(),
                    status: ToolStatus::Failed,
                    output: Some("1 failed".into()),
                }),
            ),
            ended(1, TurnOutcome::Completed, Some("Running them.")),
        ];
        let turns = fold_turns(&events);
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].prompt.as_deref(), Some("run the tests"));
        assert_eq!(turns[0].entries.len(), 2);
        assert!(matches!(
            &turns[0].entries[1],
            Entry::Tool { status: Some(ToolStatus::Failed), output: Some(out), .. } if out == "1 failed"
        ));
        assert_eq!(
            turns[0].ending.as_ref().map(|e| e.outcome.clone()),
            Some(TurnOutcome::Completed)
        );
    }

    #[test]
    fn a_result_changes_its_calls_entry_in_place() {
        let mut turn = TurnTranscript::started(1, None, Vec::new(), at(0));
        let tasks = TaskNames::default();
        assert_eq!(
            turn.apply(&item(1, call("t1", ToolKind::Read, "a.rs")), &tasks),
            Changed::Entry(0)
        );
        assert_eq!(
            turn.apply(&item(1, ItemKind::Text { text: "x".into() }), &tasks),
            Changed::Entry(1)
        );
        let result = item(
            1,
            ItemKind::ToolResult(ToolResult {
                detail: None,
                hunks: Vec::new(),
                tests: None,
                id: "t1".into(),
                status: ToolStatus::Succeeded,
                output: None,
            }),
        );
        assert_eq!(turn.apply(&result, &tasks), Changed::Entry(0));
    }

    #[test]
    fn an_approval_and_its_answer_are_one_entry() {
        let request = ApprovalRequest {
            asked_by: None,
            request_id: "r1".into(),
            tool: "Bash".into(),
            subject: "pnpm add ioredis".into(),
            description: None,
            tool_call: None,
            kind: crate::RequestKind::Tool,
            always: None,
        };
        let events = [
            started(1, Some("add redis")),
            Event::ApprovalRequested {
                thread_id: THREAD,
                turn: 1,
                request: request.clone(),
                requested_at: at(1100),
            },
            Event::ApprovalResolved {
                thread_id: THREAD,
                turn: 1,
                request_id: "r1".into(),
                outcome: ApprovalOutcome::Denied,
            },
        ];
        let turns = fold_turns(&events);
        assert_eq!(
            turns[0].entries,
            [Entry::Approval {
                request,
                outcome: Some(ApprovalOutcome::Denied)
            }]
        );
    }

    #[test]
    fn a_turn_from_before_transcripts_shows_its_final_reply() {
        let events = [
            started(1, Some("hi")),
            ended(1, TurnOutcome::Completed, Some("hello")),
        ];
        assert_eq!(
            fold_turns(&events)[0].entries,
            [Entry::Text {
                text: "hello".into()
            }]
        );
        // A failure's reply is its error, which the ending already says.
        let failed = [
            started(1, Some("hi")),
            ended(
                1,
                TurnOutcome::Failed {
                    message: "boom".into(),
                },
                Some("boom"),
            ),
        ];
        assert!(fold_turns(&failed)[0].entries.is_empty());
    }

    #[test]
    fn a_background_task_ending_in_a_later_turn_says_so_there() {
        let task = ItemKind::TaskStarted(TaskStarted {
            task_id: "k1".into(),
            tool_id: Some("t1".into()),
            description: "Count project files".into(),
            kind: TaskKind::Subagent,
            background: true,
            agent_type: None,
            prompt: None,
            started_at: None,
        });
        let events = [
            started(1, Some("count in the background")),
            item(1, call("t1", ToolKind::Agent, "Count project files")),
            item(1, task),
            item(
                1,
                ItemKind::ToolResult(ToolResult {
                    detail: None,
                    hunks: Vec::new(),
                    tests: None,
                    id: "t1".into(),
                    status: ToolStatus::Succeeded,
                    output: None,
                }),
            ),
            ended(1, TurnOutcome::Completed, None),
            started(2, None),
            item(
                2,
                ItemKind::TaskEnded(TaskEnded {
                    task_id: "k1".into(),
                    status: TaskStatus::Completed,
                    summary: Some("2".into()),
                    tokens: None,
                    duration_ms: None,
                    ended_at: None,
                }),
            ),
            item(
                2,
                ItemKind::Text {
                    text: "2 files.".into(),
                },
            ),
        ];
        let turns = fold_turns(&events);
        assert!(matches!(
            &turns[0].entries[0],
            Entry::Tool {
                background: true,
                ..
            }
        ));
        assert_eq!(turns[1].prompt, None);
        assert_eq!(
            turns[1].entries[0],
            Entry::TaskEnded {
                description: Some("Count project files".into()),
                status: TaskStatus::Completed,
                summary: Some("2".into()),
            }
        );
    }

    #[test]
    fn a_task_ending_that_its_turn_did_not_start_is_an_entry_even_unnamed() {
        // The page starts after the turn that started it.
        let events = [
            started(3, None),
            item(
                3,
                ItemKind::TaskEnded(TaskEnded {
                    task_id: "k1".into(),
                    status: TaskStatus::Stopped,
                    summary: None,
                    tokens: None,
                    duration_ms: None,
                    ended_at: None,
                }),
            ),
        ];
        assert_eq!(
            fold_turns(&events)[0].entries,
            [Entry::TaskEnded {
                description: None,
                status: TaskStatus::Stopped,
                summary: None,
            }]
        );
        // One its own turn started is not.
        let own = [
            started(1, Some("count")),
            item(
                1,
                ItemKind::TaskStarted(TaskStarted {
                    task_id: "k2".into(),
                    tool_id: None,
                    description: "Count".into(),
                    kind: TaskKind::Subagent,
                    background: false,
                    agent_type: None,
                    prompt: None,
                    started_at: None,
                }),
            ),
            item(
                1,
                ItemKind::TaskEnded(TaskEnded {
                    task_id: "k2".into(),
                    status: TaskStatus::Completed,
                    summary: None,
                    tokens: None,
                    duration_ms: None,
                    ended_at: None,
                }),
            ),
        ];
        assert!(fold_turns(&own)[0].entries.is_empty());
    }

    #[test]
    fn a_subagents_items_stay_out_of_the_conversation() {
        let events = [
            started(1, Some("audit")),
            Event::TranscriptRecorded {
                thread_id: THREAD,
                turn: 1,
                item: TranscriptItem {
                    model: None,
                    parent: Some("t1".into()),
                    kind: ItemKind::Text {
                        text: "inner".into(),
                    },
                },
            },
        ];
        assert!(fold_turns(&events)[0].entries.is_empty());
    }

    fn inner(turn: u64, kind: ItemKind) -> Event {
        Event::TranscriptRecorded {
            thread_id: THREAD,
            turn,
            item: TranscriptItem {
                model: None,
                parent: Some("t1".into()),
                kind,
            },
        }
    }

    fn task_ended(summary: Option<&str>) -> Event {
        item(
            1,
            ItemKind::TaskEnded(TaskEnded {
                task_id: "k1".into(),
                status: TaskStatus::Completed,
                summary: summary.map(str::to_owned),
                tokens: None,
                duration_ms: None,
                ended_at: None,
            }),
        )
    }

    #[test]
    fn a_subagents_conversation_is_its_own_items_across_turns() {
        let mut subagent = SubagentTranscript::new("k1".into(), "t1".into());
        let events = [
            inner(1, call("s1", ToolKind::Search, "**/*")),
            // The thread's own items are not the subagent's.
            item(
                1,
                ItemKind::Text {
                    text: "main".into(),
                },
            ),
            inner(
                1,
                ItemKind::ToolResult(ToolResult {
                    detail: None,
                    hunks: Vec::new(),
                    tests: None,
                    id: "s1".into(),
                    status: ToolStatus::Succeeded,
                    output: Some("a.rs".into()),
                }),
            ),
            // A background subagent goes on in a later turn.
            inner(2, ItemKind::Text { text: "2".into() }),
        ];
        let changed: Vec<_> = events.iter().map(|e| subagent.apply(e)).collect();
        assert_eq!(
            changed,
            [
                Changed::Entry(0),
                Changed::Nothing,
                Changed::Entry(0),
                Changed::Entry(1)
            ]
        );
        assert!(matches!(
            &subagent.entries[0],
            Entry::Tool { status: Some(ToolStatus::Succeeded), output: Some(o), .. } if o == "a.rs"
        ));
        // Its report was its last reply: nothing more.
        assert_eq!(subagent.apply(&task_ended(Some("2"))), Changed::Nothing);
    }

    #[test]
    fn a_subagent_whose_last_reply_never_came_ends_with_its_summary() {
        let mut subagent = SubagentTranscript::new("k1".into(), "t1".into());
        subagent.apply(&inner(1, call("s1", ToolKind::Search, "**/*")));
        assert_eq!(subagent.apply(&task_ended(Some("2"))), Changed::Entry(1));
        assert_eq!(subagent.entries[1], Entry::Text { text: "2".into() });
        let mut quiet = SubagentTranscript::new("k1".into(), "t1".into());
        assert_eq!(quiet.apply(&task_ended(None)), Changed::Nothing);
    }

    #[test]
    fn a_usage_limit_wait_ends_in_place() {
        let events = [
            started(1, Some("hi")),
            Event::UsageLimitWaitStarted {
                thread_id: THREAD,
                turn: 1,
                resets_at: Some(at(9_000)),
            },
            Event::UsageLimitWaitEnded {
                thread_id: THREAD,
                turn: 1,
            },
        ];
        assert_eq!(
            fold_turns(&events)[0].entries,
            [Entry::UsageLimitWait {
                resets_at: Some(at(9_000)),
                over: true
            }]
        );
    }

    /// An edit's result says where in the file it went, and so how many
    /// lines it really changed: its text also holds lines it kept.
    #[test]
    fn an_edits_result_places_its_change() {
        let mut entries = Vec::new();
        let change = FileChange {
            removed: "a\nb".into(),
            added: "a\nc".into(),
            lines_removed: 2,
            lines_added: 2,
            hunks: Vec::new(),
        };
        let edit = ToolCall {
            id: "e1".into(),
            tool: "Edit".into(),
            kind: ToolKind::Edit,
            target: "x.rs".into(),
            change: Some(change),
            started_at: None,
        };
        fold_piece(&mut entries, &ItemKind::ToolCall(edit));
        let hunk = DiffHunk {
            old_start: 10,
            new_start: 10,
            lines: vec![" a".into(), "-b".into(), "+c".into()],
        };
        let result = ToolResult {
            id: "e1".into(),
            status: ToolStatus::Succeeded,
            output: None,
            detail: None,
            tests: None,
            hunks: vec![hunk.clone()],
        };
        fold_piece(&mut entries, &ItemKind::ToolResult(result));
        let Entry::Tool { call, .. } = &entries[0] else {
            panic!("{entries:?}");
        };
        let change = call.change.as_ref().unwrap();
        assert_eq!((change.lines_removed, change.lines_added), (1, 1));
        assert_eq!(change.hunks, [hunk]);
    }
}
