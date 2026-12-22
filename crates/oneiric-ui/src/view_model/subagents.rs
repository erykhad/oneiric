//! The subagents pane (ADR 0011; the design canvas's conversation boards
//! 22 to 24): the selected thread's tasks, its subagents and background
//! commands, as the daemon sends them ([`WireTask`]), and the subagent
//! opened, with its own conversation.
//!
//! The daemon says how each task stands (running, or how it ended, a task
//! that cannot be running any more being stopped), what its subagent did
//! and is doing; this model keeps the list and changes it is sent, in
//! order, and lays them out: running tasks first, in the order they
//! started, then the finished ones, the latest first. A background
//! command or a workflow shows only its status: it does not open. What is
//! open in a subagent's conversation is this window's own state.
//!
//! A task names the tool call that started it, so that call's row in the
//! conversation says how the task stands too ([`CallTasks`]), and a
//! subagent's row there opens it here.

use std::collections::HashSet;

use oneiric_protocol::transcript::{
    WireEntry, WireEntryAt, WireTask, WireTaskKind, WireTaskStatus, WireToolCall, WireToolKind,
};
use oneiric_protocol::{ThreadId, WireAsker};

use super::asker::{AskerLine, workflow_label};
use super::transcript::{
    CreatedThread, Key, Layout, Row, SubagentLink, ToolState, day_label, elapsed, local_day,
    time_label,
};
use super::{SubmissionId, Tone};

/// The pane's title, and the status bar button's name.
pub const SUBAGENTS_LABEL: &str = "Subagents";
/// What the pane says while the thread has no tasks.
pub const EMPTY_LABEL: &str = "No subagents in this thread yet";
/// The open subagent's back button.
pub const BACK_LABEL: &str = "Back to subagents";
/// The button that stops one task alone, and what a task says until it
/// has ended.
pub const STOP_TASK_LABEL: &str = "Stop";
pub const STOPPING_LABEL: &str = "Stopping…";
/// Over what the subagent was asked.
pub const ASKED_LABEL: &str = "Claude asked";

/// One row of the pane's list, top to bottom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaneRow {
    /// A section's title and how many it holds: "Running 2".
    Section {
        title: &'static str,
        count: usize,
    },
    Task(TaskRow),
}

/// What a task's row shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskRow {
    pub task_id: String,
    /// What it does.
    pub title: String,
    /// The title is a command, shown in code type.
    pub code: bool,
    pub state: TaskRowState,
    /// The line under the title, its parts in their tones.
    pub meta: Vec<(String, Option<Tone>)>,
    /// A subagent opens to its conversation; no other task does.
    pub opens: bool,
    /// Its Stop button, while it runs.
    pub stop: Option<StopTask>,
}

/// A running task's Stop button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopTask {
    Ready,
    /// The daemon was asked, and the task has not ended yet: the button
    /// waits.
    Stopping,
}

/// How a task's row stands, for its icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskRowState {
    /// A subagent running.
    Running,
    /// A command running.
    RunningCommand,
    Done,
    Failed,
    Stopped,
}

/// The open subagent's header: its title, and the line under the bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentHeader {
    pub title: String,
    pub meta: Vec<(String, Option<Tone>)>,
}

/// The selected thread's tasks, as the daemon sent them, and the subagent
/// open.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubagentsModel {
    thread_id: Option<ThreadId>,
    /// The tasks have come.
    loaded: bool,
    /// The log's event the tasks are up to date with.
    seq: u64,
    /// In the order they started.
    tasks: Vec<WireTask>,
    open: Option<OpenSubagent>,
    /// The tasks the daemon was asked to stop, of any thread, each with
    /// the submission that asked.
    stopping: Vec<(ThreadId, String, SubmissionId)>,
    /// How far local time is ahead of UTC, as the view last said, so a
    /// day starts at local midnight.
    utc_offset_ms: i64,
}

/// The thread's tasks as the rows of the calls that started them show
/// them, and the subagent the pane shows, whose row is highlighted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CallTasks<'a> {
    tasks: &'a [WireTask],
    shown: Option<&'a str>,
}

/// What the row of a call that started a task shows of the task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CallTask {
    pub(super) state: ToolState,
    /// The row's last words, in their tone.
    pub(super) meta: Option<(String, Option<Tone>)>,
    /// A subagent opens in the pane; nothing else does.
    pub(super) subagent: Option<SubagentLink>,
}

impl CallTasks<'_> {
    /// No tasks.
    pub const NONE: CallTasks<'static> = CallTasks {
        tasks: &[],
        shown: None,
    };

    /// The line for `asker`, which opens its subagent if it is one of the
    /// thread's.
    pub(super) fn asker(&self, asker: &WireAsker) -> AskerLine {
        AskerLine::of(asker, |id| is_subagent(self.tasks, id))
    }

    /// The task `call` started, as its row shows it as of `now_ms`: how
    /// long it has run, or what it did and how long it took. `state` is
    /// how the call itself stands: a background task goes on after its
    /// call has returned, but one in the foreground ends with it.
    pub(super) fn started_by(
        &self,
        call: &WireToolCall,
        state: ToolState,
        now_ms: u64,
    ) -> Option<CallTask> {
        let task = self
            .tasks
            .iter()
            .rfind(|task| task.tool_call.as_deref() == Some(call.id.as_str()))?;
        let command = task.kind == WireTaskKind::Command;
        let state = match task.status {
            None if command && task.background => ToolState::RunningInBackground,
            None if task.background => ToolState::Running,
            None => state,
            Some(WireTaskStatus::Completed) => ToolState::Done,
            Some(WireTaskStatus::Failed) => ToolState::Failed,
            Some(WireTaskStatus::Stopped) => ToolState::Stopped,
        };
        let running = matches!(state, ToolState::Running | ToolState::RunningInBackground);
        let mut parts = Vec::new();
        if state == ToolState::Failed {
            parts.push("failed".to_owned());
        }
        match task.kind {
            WireTaskKind::Command => parts.push("background".to_owned()),
            WireTaskKind::Workflow => parts.push(workflow_label(task.workflow_name.as_deref())),
            WireTaskKind::Subagent if running => {}
            WireTaskKind::Subagent => parts.push(tool_uses(task.tool_uses)),
        }
        if running || task.status.is_some() {
            parts.extend(duration(task, now_ms));
        }
        let in_background = call.background && task.kind == WireTaskKind::Subagent;
        let meta = if in_background {
            background_subagent(task, now_ms)
        } else {
            (!parts.is_empty()).then(|| (parts.join(" · "), state.tone()))
        };
        Some(CallTask {
            state,
            meta,
            subagent: (task.kind == WireTaskKind::Subagent).then(|| SubagentLink {
                task_id: task.task_id.clone(),
                shown: self.shown == Some(task.task_id.as_str()),
            }),
        })
    }
}

/// How long a subagent the turn did not wait for has run, or ran.
fn background_subagent(task: &WireTask, now_ms: u64) -> Option<(String, Option<Tone>)> {
    let ran = duration(task, now_ms);
    Some(match task.status {
        None => (format!("background · running {}", ran?), Some(Tone::Accent)),
        Some(status) => {
            let (word, tone) = match status {
                WireTaskStatus::Completed => ("finished", None),
                WireTaskStatus::Stopped => ("stopped", None),
                WireTaskStatus::Failed => ("failed", Some(Tone::Error)),
            };
            let ran = ran.map_or_else(String::new, |ran| format!(" in {ran}"));
            (format!("background · {word}{ran}"), tone)
        }
    })
}

/// The subagent open, and its conversation once it comes.
#[derive(Debug, Clone, PartialEq, Eq)]
struct OpenSubagent {
    task_id: String,
    loaded: bool,
    seq: u64,
    prompt: Option<String>,
    entries: Vec<WireEntry>,
    /// Rows the user opened or closed, against how they start.
    toggled: HashSet<Key>,
}

impl SubagentsModel {
    /// Show `thread_id`'s tasks (or none): what was shown goes, the open
    /// subagent too. Showing the same thread again keeps it.
    pub fn show(&mut self, thread_id: Option<ThreadId>) {
        if self.thread_id != thread_id {
            *self = Self {
                thread_id,
                utc_offset_ms: self.utc_offset_ms,
                stopping: std::mem::take(&mut self.stopping),
                ..Self::default()
            };
        }
    }

    /// How far local time is ahead of UTC (the view reads the zone).
    pub fn set_utc_offset(&mut self, offset_ms: i64) {
        self.utc_offset_ms = offset_ms;
    }

    /// The tasks for the rows of the calls that started them; `shown`
    /// says whether the pane is shown, and so the subagent open in it.
    pub fn call_tasks(&self, shown: bool) -> CallTasks<'_> {
        CallTasks {
            tasks: &self.tasks,
            shown: self
                .open
                .as_ref()
                .filter(|_| shown)
                .map(|open| open.task_id.as_str()),
        }
    }

    pub fn thread_id(&self) -> Option<ThreadId> {
        self.thread_id
    }

    /// The thread's tasks came: they replace what is shown.
    pub fn tasks(&mut self, thread_id: ThreadId, seq: u64, tasks: Vec<WireTask>) {
        if self.thread_id == Some(thread_id) {
            self.tasks = tasks;
            self.seq = seq;
            self.loaded = true;
            self.settle_stops();
        }
    }

    /// How task `task_id`'s Stop button stands; `None` for one that does
    /// not run.
    pub fn stop(&self, task_id: &str) -> Option<StopTask> {
        let task = self.tasks.iter().find(|t| t.task_id == task_id)?;
        self.stop_of(task)
    }

    /// The open subagent's Stop button, and its task.
    pub fn open_stop(&self) -> Option<(String, StopTask)> {
        let task = self.open_task()?;
        Some((task.task_id.clone(), self.stop_of(task)?))
    }

    fn stop_of(&self, task: &WireTask) -> Option<StopTask> {
        if task.status.is_some() {
            return None;
        }
        let asked = self
            .stopping
            .iter()
            .any(|(thread, id, _)| Some(*thread) == self.thread_id && *id == task.task_id);
        Some(if asked {
            StopTask::Stopping
        } else {
            StopTask::Ready
        })
    }

    /// Submission `id` asks the daemon to stop `task_id` of `thread_id`.
    pub(super) fn stop_asked(&mut self, thread_id: ThreadId, task_id: String, id: SubmissionId) {
        self.stopping.push((thread_id, task_id, id));
    }

    /// Submission `id`'s stop did not go through, or has been waited for
    /// long enough: its task, if it still runs, offers Stop again.
    pub(super) fn stop_over(&mut self, id: SubmissionId) {
        self.stopping.retain(|(_, _, asked)| *asked != id);
    }

    /// Forget the stops of tasks that have ended.
    fn settle_stops(&mut self) {
        let (tasks, shown) = (&self.tasks, self.thread_id);
        self.stopping.retain(|(thread, id, _)| {
            Some(*thread) != shown || tasks.iter().any(|t| t.task_id == *id && t.status.is_none())
        });
    }

    /// The thread's tasks, as the daemon last sent them.
    pub fn all(&self) -> &[WireTask] {
        &self.tasks
    }

    /// The event at `seq` changed (or started) a task of `thread_id`. One
    /// event can change several tasks (a turn that failed loses every task
    /// still running), so a change as new as the last is taken too.
    pub fn task_changed(&mut self, thread_id: ThreadId, seq: u64, task: WireTask) {
        if self.thread_id != Some(thread_id) || !self.loaded || seq < self.seq {
            return;
        }
        self.seq = seq;
        match self.tasks.iter_mut().find(|t| t.task_id == task.task_id) {
            Some(known) => *known = task,
            None => self.tasks.push(task),
        }
        self.settle_stops();
    }

    /// How many tasks run now, for the status bar's button.
    pub fn running(&self) -> usize {
        self.tasks.iter().filter(|t| t.status.is_none()).count()
    }

    /// What the status bar's button is called: "Subagents", or
    /// "Subagents: 2 running" while any run.
    pub fn toggle_label(&self) -> String {
        match self.running() {
            0 => SUBAGENTS_LABEL.to_owned(),
            running => format!("{SUBAGENTS_LABEL}: {running} running"),
        }
    }

    /// The count on the status bar's button: how many run, while any do.
    pub fn badge(&self) -> Option<String> {
        Some(self.running())
            .filter(|running| *running > 0)
            .map(|r| r.to_string())
    }

    /// The pane's title's count: how many tasks the thread has, if any.
    pub fn count_label(&self) -> Option<String> {
        Some(self.count())
            .filter(|count| *count > 0)
            .map(|c| c.to_string())
    }

    /// How many tasks the thread has, for the pane's title.
    pub fn count(&self) -> usize {
        self.tasks.len()
    }

    /// The tasks have come and there are none.
    pub fn is_empty(&self) -> bool {
        self.loaded && self.tasks.is_empty()
    }

    /// The list's rows, as of `now_ms`: running tasks first, in the order
    /// they started, then the finished ones, the latest first.
    pub fn rows(&self, now_ms: u64) -> Vec<PaneRow> {
        let running: Vec<_> = self.tasks.iter().filter(|t| t.status.is_none()).collect();
        let mut finished: Vec<_> = self.tasks.iter().filter(|t| t.status.is_some()).collect();
        finished.sort_by_key(|t| std::cmp::Reverse(t.ended_at_ms.or(t.started_at_ms)));
        let mut rows = Vec::new();
        for (title, tasks) in [("Running", running), ("Finished", finished)] {
            if tasks.is_empty() {
                continue;
            }
            rows.push(PaneRow::Section {
                title,
                count: tasks.len(),
            });
            rows.extend(
                tasks
                    .into_iter()
                    .map(|t| PaneRow::Task(self.task_row(t, now_ms))),
            );
        }
        rows
    }

    /// `task`'s row, and its Stop button. While it is being stopped it
    /// says so, not how long it has run.
    fn task_row(&self, task: &WireTask, now_ms: u64) -> TaskRow {
        let stop = self.stop_of(task);
        let mut row = task_row(task, now_ms, self.utc_offset_ms);
        if stop == Some(StopTask::Stopping) {
            row.meta.retain(|(_, tone)| tone.is_none());
            row.meta.push(stopping());
        }
        row.stop = stop;
        row
    }

    /// Open subagent `task_id`: its conversation is asked for
    /// ([`Self::opened`]). Any other task, or one the list does not have,
    /// does not open; the one open already keeps its conversation.
    pub fn open(&mut self, task_id: &str) {
        if self
            .open
            .as_ref()
            .is_some_and(|open| open.task_id == task_id)
        {
            return;
        }
        if is_subagent(&self.tasks, task_id) {
            self.open = Some(OpenSubagent {
                task_id: task_id.to_owned(),
                loaded: false,
                seq: 0,
                prompt: None,
                entries: Vec::new(),
                toggled: HashSet::new(),
            });
        }
    }

    /// Back to the list.
    pub fn back(&mut self) {
        self.open = None;
    }

    /// The subagent open, to follow: its thread and task.
    pub fn opened(&self) -> Option<(ThreadId, String)> {
        Some((self.thread_id?, self.open.as_ref()?.task_id.clone()))
    }

    /// The open subagent's conversation came.
    pub fn subagent_transcript(
        &mut self,
        thread_id: ThreadId,
        task_id: &str,
        seq: u64,
        prompt: Option<String>,
        entries: Vec<WireEntry>,
    ) {
        if let Some(open) = self.open_for(thread_id, task_id) {
            open.loaded = true;
            open.seq = seq;
            open.prompt = prompt;
            open.entries = entries;
        }
    }

    /// The event at `seq` added or changed an entry of the open subagent.
    pub fn subagent_changed(
        &mut self,
        thread_id: ThreadId,
        task_id: &str,
        seq: u64,
        at: WireEntryAt,
    ) {
        let Some(open) = self.open_for(thread_id, task_id) else {
            return;
        };
        if !open.loaded || seq <= open.seq {
            return;
        }
        open.seq = seq;
        let index = at.index as usize;
        if index < open.entries.len() {
            open.entries[index] = at.entry;
        } else if index == open.entries.len() {
            open.entries.push(at.entry);
        }
    }

    /// Open a closed row of the open subagent's conversation, or close an
    /// open one.
    pub fn toggle(&mut self, key: Key) {
        if let Some(open) = &mut self.open
            && !open.toggled.remove(&key)
        {
            open.toggled.insert(key);
        }
    }

    /// The open subagent's header, as of `now_ms`.
    pub fn header(&self, now_ms: u64) -> Option<SubagentHeader> {
        let task = self.open_task()?;
        let mut meta = vec![match self.stop_of(task) {
            Some(StopTask::Stopping) => stopping(),
            _ => status_word(task),
        }];
        meta.extend(task.agent_type.clone().map(|t| (t, None)));
        meta.extend(task.model.clone().map(|model| (model, None)));
        meta.extend(duration(task, now_ms).map(|d| (d, None)));
        meta.push((tool_uses(task.tool_uses), None));
        meta.extend(task.tokens.map(|t| (tokens(t), None)));
        Some(SubagentHeader {
            title: task.description.clone(),
            meta,
        })
    }

    /// The open subagent's conversation has come.
    pub fn subagent_loaded(&self) -> bool {
        self.open.as_ref().is_some_and(|open| open.loaded)
    }

    /// The open subagent's conversation as rows, as of `now_ms`: what it
    /// was asked, the agent's header, its entries laid out as a turn's,
    /// and how it ended.
    pub fn subagent_rows(&self, now_ms: u64, created: &[CreatedThread]) -> Vec<Row> {
        let (Some(open), Some(task)) = (&self.open, self.open_task()) else {
            return Vec::new();
        };
        if !open.loaded {
            return Vec::new();
        }
        let mut rows = Vec::new();
        if let Some(prompt) = &open.prompt {
            rows.push(Row::Asked {
                text: prompt.clone(),
            });
        }
        let running = task.status.is_none();
        let model = task.model.clone();
        rows.push(if running {
            Row::AgentHeader {
                meta: match duration(task, now_ms) {
                    Some(so_far) => format!("Working · {so_far}"),
                    None => "Working".to_owned(),
                },
                tone: Some(Tone::Accent),
                working: true,
                model,
            }
        } else {
            Row::AgentHeader {
                meta: duration(task, now_ms).unwrap_or_default(),
                tone: None,
                working: false,
                model,
            }
        });
        let layout = Layout {
            toggled: &open.toggled,
            // A subagent can start tasks of its own.
            tasks: self.call_tasks(false),
            created,
            utc_offset_ms: self.utc_offset_ms,
        };
        for (index, entry) in open.entries.iter().enumerate() {
            let key = Key {
                turn: 0,
                index: u32::try_from(index).unwrap_or(u32::MAX),
            };
            layout.entry_rows(key, entry, running, false, now_ms, &mut rows);
        }
        let ended = task.status.map(|status| match status {
            WireTaskStatus::Completed => "Reported to Claude",
            WireTaskStatus::Failed => "Failed",
            WireTaskStatus::Stopped => "Stopped",
        });
        rows.extend(ended.map(|ended| Row::Marker {
            // When, unless nothing said it ended (the daemon restarted).
            text: match task.ended_at_ms {
                Some(at) => format!("{ended} · {}", time_label(at, now_ms, self.utc_offset_ms)),
                None => ended.to_owned(),
            },
        }));
        rows
    }

    fn open_task(&self) -> Option<&WireTask> {
        let open = self.open.as_ref()?;
        self.tasks.iter().find(|t| t.task_id == open.task_id)
    }

    fn open_for(&mut self, thread_id: ThreadId, task_id: &str) -> Option<&mut OpenSubagent> {
        if self.thread_id != Some(thread_id) {
            return None;
        }
        self.open.as_mut().filter(|open| open.task_id == task_id)
    }
}

/// Whether `task_id` is a subagent among `tasks`, which opens.
fn is_subagent(tasks: &[WireTask], task_id: &str) -> bool {
    tasks
        .iter()
        .any(|t| t.task_id == task_id && t.kind == WireTaskKind::Subagent)
}

fn task_row(task: &WireTask, now_ms: u64, utc_offset_ms: i64) -> TaskRow {
    let command = task.kind == WireTaskKind::Command;
    let state = match (task.status, command) {
        (None, false) => TaskRowState::Running,
        (None, true) => TaskRowState::RunningCommand,
        (Some(WireTaskStatus::Completed), _) => TaskRowState::Done,
        (Some(WireTaskStatus::Failed), _) => TaskRowState::Failed,
        (Some(WireTaskStatus::Stopped), _) => TaskRowState::Stopped,
    };
    let mut meta = Vec::new();
    match task.status {
        // What it is and does, then how long it has run.
        None => {
            match task.kind {
                WireTaskKind::Command => meta.push(("background command".to_owned(), None)),
                WireTaskKind::Workflow => {
                    meta.push((workflow_label(task.workflow_name.as_deref()), None));
                }
                WireTaskKind::Subagent => {
                    meta.extend(task.agent_type.clone().map(|t| (t, None)));
                    meta.extend(task.activity.as_ref().map(|activity| {
                        let verb = running_verb(activity.tool_kind, &activity.tool);
                        (format!("{verb} {}", activity.target), None)
                    }));
                }
            }
            meta.extend(duration(task, now_ms).map(|d| (d, Some(Tone::Accent))));
        }
        // How it ended, what it did, and how long it took, or the day of
        // one from an earlier day.
        Some(_) => {
            meta.push(status_word(task));
            meta.push((
                match task.kind {
                    WireTaskKind::Command => "background".to_owned(),
                    WireTaskKind::Workflow => workflow_label(task.workflow_name.as_deref()),
                    WireTaskKind::Subagent => tool_uses(task.tool_uses),
                },
                None,
            ));
            meta.extend(
                earlier_day(task, now_ms, utc_offset_ms)
                    .or_else(|| duration(task, now_ms))
                    .map(|when| (when, None)),
            );
        }
    }
    TaskRow {
        task_id: task.task_id.clone(),
        title: task.description.clone(),
        code: command,
        state,
        meta,
        opens: task.kind == WireTaskKind::Subagent,
        stop: None,
    }
}

/// What a task that is being stopped says.
fn stopping() -> (String, Option<Tone>) {
    (STOPPING_LABEL.to_owned(), Some(Tone::Accent))
}

/// How it stands, in a word and its tone: "Running", "Done", "Failed",
/// "Stopped".
fn status_word(task: &WireTask) -> (String, Option<Tone>) {
    match task.status {
        None => ("Running".to_owned(), Some(Tone::Accent)),
        Some(WireTaskStatus::Completed) => ("Done".to_owned(), Some(Tone::Success)),
        Some(WireTaskStatus::Failed) => ("Failed".to_owned(), Some(Tone::Error)),
        Some(WireTaskStatus::Stopped) => ("Stopped".to_owned(), None),
    }
}

/// How long it ran, as the daemon says, or has run so far; `None` when
/// that is not known (a task from a log before tasks were timed).
fn duration(task: &WireTask, now_ms: u64) -> Option<String> {
    match task.status {
        Some(_) => task.duration_ms.map(elapsed),
        None => task
            .started_at_ms
            .map(|started| elapsed(now_ms.saturating_sub(started))),
    }
}

/// The day a task of an earlier day ended ("Yesterday"), or started if
/// nothing said when it ended (the daemon restarted while it ran).
fn earlier_day(task: &WireTask, now_ms: u64, utc_offset_ms: i64) -> Option<String> {
    let today = local_day(now_ms, utc_offset_ms);
    let day = local_day(task.ended_at_ms.or(task.started_at_ms)?, utc_offset_ms);
    (day < today).then(|| day_label(day, today))
}

fn tool_uses(count: u32) -> String {
    match count {
        1 => "1 tool use".to_owned(),
        n => format!("{n} tool uses"),
    }
}

/// `14.1k tokens`, `950 tokens`.
fn tokens(count: u64) -> String {
    if count >= 1_000 {
        format!("{}.{}k tokens", count / 1_000, count % 1_000 / 100)
    } else {
        format!("{count} tokens")
    }
}

/// What a running subagent is doing, as its latest tool call's verb.
fn running_verb(kind: WireToolKind, tool: &str) -> String {
    match kind {
        WireToolKind::Read => "Reading",
        WireToolKind::Edit => "Editing",
        WireToolKind::Write => "Writing",
        WireToolKind::Search => "Searching",
        WireToolKind::Command => "Running",
        WireToolKind::Fetch => "Fetching",
        WireToolKind::Agent => "Starting",
        WireToolKind::Plan => "Planning",
        WireToolKind::Threads => "Creating threads",
        WireToolKind::Other => return tool.to_owned(),
    }
    .to_owned()
}

/// Tasks for the gallery and tests, as of `now_ms`: two running (a
/// subagent reading, a background command), three finished. The calls
/// that started them are named as the conversation fixtures name theirs.
pub fn fixture_tasks(now_ms: u64) -> Vec<WireTask> {
    use oneiric_protocol::transcript::WireTaskActivity;
    let task = |task_id: &str, description: &str, kind: WireTaskKind| WireTask {
        model: None,
        workflow_name: None,
        task_id: task_id.into(),
        kind,
        tool_call: Some(format!("toolu-{description}")),
        description: description.into(),
        agent_type: (kind == WireTaskKind::Subagent).then(|| "general-purpose".into()),
        background: kind == WireTaskKind::Command,
        turn: 3,
        status: None,
        started_at_ms: None,
        ended_at_ms: None,
        duration_ms: None,
        tool_uses: 0,
        tokens: None,
        activity: None,
    };
    let ended = |mut t: WireTask, status, ago: u64, ran: u64, uses: u32| {
        t.status = Some(status);
        t.started_at_ms = Some(now_ms.saturating_sub(ago + ran));
        t.ended_at_ms = Some(now_ms.saturating_sub(ago));
        t.duration_ms = Some(ran);
        t.tool_uses = uses;
        t
    };
    vec![
        ended(
            task("e2e", "Run the e2e suite", WireTaskKind::Command),
            WireTaskStatus::Stopped,
            86_400_000,
            95_000,
            0,
        ),
        ended(
            WireTask {
                tokens: Some(14_100),
                ..task("export", "Audit routes/export", WireTaskKind::Subagent)
            },
            WireTaskStatus::Completed,
            60_000,
            18_000,
            2,
        ),
        WireTask {
            started_at_ms: Some(now_ms.saturating_sub(72_000)),
            tool_uses: 1,
            activity: Some(WireTaskActivity {
                tool: "Read".into(),
                tool_kind: WireToolKind::Read,
                target: "src/server/routes/reports.ts".into(),
            }),
            ..task("reports", "Audit routes/reports", WireTaskKind::Subagent)
        },
        ended(
            task("admin", "Audit routes/admin", WireTaskKind::Subagent),
            WireTaskStatus::Completed,
            30_000,
            41_000,
            4,
        ),
        WireTask {
            started_at_ms: Some(now_ms.saturating_sub(243_000)),
            ..task("dev", "pnpm dev", WireTaskKind::Command)
        },
    ]
}

/// A finished subagent's conversation for the gallery and tests: what it
/// was asked, and its entries.
pub fn fixture_subagent() -> (String, Vec<WireEntry>) {
    use oneiric_protocol::transcript::WireToolStatus;
    let tool = |id: &str, tool: &str, kind, target: &str| {
        WireEntry::Tool(WireToolCall {
            detail: None,
            started_at_ms: None,
            tests: None,
            id: id.into(),
            tool: tool.into(),
            tool_kind: kind,
            target: target.into(),
            change: None,
            status: Some(WireToolStatus::Succeeded),
            output: None,
            background: false,
        })
    };
    (
        "Check src/server/routes/export.ts and the middleware it mounts for a missing rate \
         limit. Report each handler with its path and whether a limiter runs before it."
            .into(),
        vec![
            WireEntry::Thinking {
                text: None,
                duration_ms: None,
            },
            tool(
                "r1",
                "Read",
                WireToolKind::Read,
                "src/server/routes/export.ts",
            ),
            tool("g1", "Grep", WireToolKind::Search, "rateLimit("),
            WireEntry::Text {
                text: "1 of 3 handlers is limited: `GET /export`. `POST /export/schedule` and \
                       `GET /export/:id` run without a limiter."
                    .into(),
            },
        ],
    )
}

#[cfg(test)]
mod tests {
    use oneiric_protocol::transcript::WireToolStatus;

    use super::*;
    use crate::view_model::transcript::ToolRow;

    const THREAD: ThreadId = ThreadId::new(1);
    const NOW: u64 = 1_000_000_000;

    fn shown() -> SubagentsModel {
        let mut model = SubagentsModel::default();
        model.show(Some(THREAD));
        model.tasks(THREAD, 10, fixture_tasks(NOW));
        model
    }

    fn titles(rows: &[PaneRow]) -> Vec<String> {
        rows.iter()
            .map(|row| match row {
                PaneRow::Section { title, count } => format!("{title} {count}"),
                PaneRow::Task(task) => task.title.clone(),
            })
            .collect()
    }

    #[test]
    fn running_tasks_come_first_then_the_finished_latest_first() {
        let model = shown();
        assert_eq!(
            titles(&model.rows(NOW)),
            [
                "Running 2",
                "Audit routes/reports",
                "pnpm dev",
                "Finished 3",
                "Audit routes/admin",
                "Audit routes/export",
                "Run the e2e suite",
            ]
        );
        assert_eq!(model.running(), 2);
        assert_eq!(model.count(), 5);
    }

    #[test]
    fn a_tasks_line_says_what_it_does_and_how_it_went() {
        let rows = shown().rows(NOW);
        let line = |title: &str| {
            rows.iter()
                .find_map(|row| match row {
                    PaneRow::Task(task) if task.title == title => Some(task.clone()),
                    _ => None,
                })
                .unwrap()
        };
        let reports = line("Audit routes/reports");
        assert_eq!(reports.state, TaskRowState::Running);
        assert_eq!(
            reports.meta,
            [
                ("general-purpose".into(), None),
                ("Reading src/server/routes/reports.ts".into(), None),
                ("1m 12s".into(), Some(Tone::Accent)),
            ]
        );
        let dev = line("pnpm dev");
        assert_eq!(
            (dev.state, dev.code, dev.opens),
            (TaskRowState::RunningCommand, true, false)
        );
        assert_eq!(
            dev.meta,
            [
                ("background command".into(), None),
                ("4m 03s".into(), Some(Tone::Accent)),
            ]
        );
        assert_eq!(
            line("Audit routes/export").meta,
            [
                ("Done".into(), Some(Tone::Success)),
                ("2 tool uses".into(), None),
                ("18s".into(), None),
            ]
        );
        let e2e = line("Run the e2e suite");
        assert_eq!(e2e.state, TaskRowState::Stopped);
        // Of an earlier day: which, not how long it took.
        assert_eq!(
            e2e.meta,
            [
                ("Stopped".into(), None),
                ("background".into(), None),
                ("Yesterday".into(), None),
            ]
        );
    }

    #[test]
    fn a_finished_task_says_its_local_day_once_that_is_over() {
        let last = |model: &SubagentsModel, now: u64, title: &str| {
            model
                .rows(now)
                .into_iter()
                .find_map(|row| match row {
                    PaneRow::Task(task) if task.title == title => task.meta.last().cloned(),
                    _ => None,
                })
                .unwrap()
                .0
        };
        let mut model = shown();
        // NOW is 13:46 UTC; the export audit ended a minute before.
        assert_eq!(last(&model, NOW, "Audit routes/export"), "18s");
        assert_eq!(
            last(&model, NOW + 12 * 3_600_000, "Audit routes/export"),
            "Yesterday"
        );
        // Ten hours behind, that is still the same day.
        model.set_utc_offset(-10 * 3_600_000);
        assert_eq!(
            last(&model, NOW + 12 * 3_600_000, "Audit routes/export"),
            "18s"
        );
        // One the daemon lost has no end: the day it started.
        let mut lost = fixture_tasks(NOW).remove(0);
        lost.ended_at_ms = None;
        lost.duration_ms = None;
        model.set_utc_offset(0);
        model.task_changed(THREAD, 11, lost);
        assert_eq!(last(&model, NOW, "Run the e2e suite"), "Yesterday");
    }

    /// The call that started fixture task `task_id`.
    fn call_of(task_id: &str, status: Option<WireToolStatus>) -> WireToolCall {
        let task = fixture_tasks(NOW)
            .into_iter()
            .find(|t| t.task_id == task_id)
            .unwrap();
        let command = task.kind == WireTaskKind::Command;
        WireToolCall {
            id: task.tool_call.unwrap(),
            tool: if command { "Bash" } else { "Agent" }.into(),
            tool_kind: if command {
                WireToolKind::Command
            } else {
                WireToolKind::Agent
            },
            target: task.description,
            change: None,
            status,
            output: Some("what the call returned".into()),
            background: task.background,
            detail: None,
            started_at_ms: None,
            tests: None,
        }
    }

    /// The rows of `call`, whose turn runs, with `tasks`.
    fn call_rows(tasks: CallTasks<'_>, call: WireToolCall) -> Vec<Row> {
        let mut rows = Vec::new();
        let layout = Layout {
            toggled: &HashSet::new(),
            tasks,
            created: &[],
            utc_offset_ms: 0,
        };
        let key = Key { turn: 1, index: 0 };
        layout.entry_rows(key, &WireEntry::Tool(call), true, false, NOW, &mut rows);
        rows
    }

    fn call_row(tasks: CallTasks<'_>, call: WireToolCall) -> ToolRow {
        match call_rows(tasks, call).as_slice() {
            // Nothing is open under it.
            [Row::Tool(row)] => row.clone(),
            rows => panic!("not one tool row: {rows:?}"),
        }
    }

    #[test]
    fn a_calls_row_says_how_the_task_it_started_stands() {
        let model = shown();
        let tasks = model.call_tasks(false);
        let link = |task_id: &str| {
            Some(SubagentLink {
                task_id: task_id.into(),
                shown: false,
            })
        };

        let done = call_row(tasks, call_of("export", Some(WireToolStatus::Succeeded)));
        assert_eq!((done.verb.as_str(), done.state), ("Agent", ToolState::Done));
        assert_eq!(done.meta, Some(("2 tool uses · 18s".into(), None)));
        // It opens its subagent, not the call's output.
        assert_eq!((done.opens, done.subagent), (false, link("export")));

        let running = call_row(tasks, call_of("reports", None));
        assert_eq!(running.state, ToolState::Running);
        assert_eq!(running.meta, Some(("1m 12s".into(), Some(Tone::Accent))));
        assert_eq!(running.subagent, link("reports"));

        // The command's call has returned; the command goes on.
        let command = call_row(tasks, call_of("dev", Some(WireToolStatus::Succeeded)));
        assert_eq!(
            (command.verb.as_str(), command.state),
            ("Running", ToolState::RunningInBackground)
        );
        assert_eq!(
            command.meta,
            Some(("background · 4m 03s".into(), Some(Tone::Accent)))
        );
        assert_eq!((command.opens, command.subagent), (false, None));

        let stopped = call_row(tasks, call_of("e2e", Some(WireToolStatus::Succeeded)));
        assert_eq!(stopped.state, ToolState::Stopped);
        assert_eq!(stopped.meta, Some(("background · 1m 35s".into(), None)));
    }

    #[test]
    fn a_workflow_opens_nothing_and_counts_no_tool_uses() {
        let mut model = shown();
        let workflow = |status| WireTask {
            kind: WireTaskKind::Workflow,
            agent_type: None,
            background: true,
            tool_uses: 0,
            duration_ms: Some(18_000),
            ended_at_ms: Some(NOW),
            started_at_ms: Some(NOW - 18_000),
            status,
            ..fixture_tasks(NOW)
                .into_iter()
                .find(|t| t.task_id == "export")
                .unwrap()
        };
        let call = call_of("export", Some(WireToolStatus::Succeeded));
        for (seq, status, state, listed) in [
            (11, None, ToolState::Running, vec!["workflow", "18s"]),
            (
                12,
                Some(WireTaskStatus::Completed),
                ToolState::Done,
                vec!["Done", "workflow", "18s"],
            ),
        ] {
            model.task_changed(THREAD, seq, workflow(status));
            let row = call_row(model.call_tasks(false), call.clone());
            assert_eq!((row.state, row.opens, row.subagent), (state, false, None));
            assert_eq!(row.meta.unwrap().0, "workflow · 18s");
            let task = model
                .rows(NOW)
                .into_iter()
                .find_map(|row| match row {
                    PaneRow::Task(task) if task.task_id == "export" => Some(task),
                    _ => None,
                })
                .unwrap();
            let meta: Vec<_> = task.meta.iter().map(|(text, _)| text.as_str()).collect();
            assert_eq!((task.opens, meta), (false, listed));
        }
    }

    #[test]
    fn a_workflow_goes_by_its_name() {
        let mut model = shown();
        let mut workflow = fixture_tasks(NOW).remove(2);
        workflow.kind = WireTaskKind::Workflow;
        workflow.workflow_name = Some("red-blue".into());
        model.task_changed(THREAD, 11, workflow);
        let row = model.rows(NOW).into_iter().find_map(|row| match row {
            PaneRow::Task(task) if task.task_id == "reports" => Some(task),
            _ => None,
        });
        assert_eq!(
            row.unwrap().meta,
            [
                ("red-blue workflow".into(), None),
                ("1m 12s".into(), Some(Tone::Accent)),
            ]
        );
        let call = call_row(model.call_tasks(false), call_of("reports", None));
        assert_eq!(call.meta.unwrap().0, "red-blue workflow · 1m 12s");
    }

    /// Board 23: in the header after the type, and beside the agent's name.
    #[test]
    fn an_open_subagent_says_which_model_it_runs() {
        let mut model = shown();
        let mut export = fixture_tasks(NOW).remove(1);
        export.model = Some("Haiku 5.5".into());
        model.task_changed(THREAD, 11, export);
        model.open("export");
        model.subagent_transcript(THREAD, "export", 20, None, Vec::new());
        let header = model.header(NOW).unwrap();
        let words: Vec<_> = header.meta.iter().map(|(text, _)| text.as_str()).collect();
        assert_eq!(words[..4], ["Done", "general-purpose", "Haiku 5.5", "18s"]);
        assert!(matches!(
            &model.subagent_rows(NOW, &[])[0],
            Row::AgentHeader { model: Some(name), .. } if name == "Haiku 5.5"
        ));
    }

    #[test]
    fn a_background_subagents_row_runs_on_after_its_call_and_a_foreground_ones_does_not() {
        let mut model = shown();
        let row = |model: &SubagentsModel, status| {
            call_row(model.call_tasks(false), call_of("reports", Some(status)))
        };
        // Its call was stopped, and nothing said the task ended.
        let stopped = row(&model, WireToolStatus::Stopped);
        assert_eq!(stopped.state, ToolState::Stopped);
        assert_eq!(stopped.meta, Some(("1 tool use".into(), None)));

        let mut reports = fixture_tasks(NOW).remove(2);
        reports.background = true;
        model.task_changed(THREAD, 11, reports.clone());
        let running = row(&model, WireToolStatus::Succeeded);
        assert_eq!(running.state, ToolState::Running);
        assert_eq!(running.meta, Some(("1m 12s".into(), Some(Tone::Accent))));

        reports.status = Some(WireTaskStatus::Failed);
        reports.duration_ms = Some(80_000);
        model.task_changed(THREAD, 12, reports);
        let failed = row(&model, WireToolStatus::Succeeded);
        assert_eq!(failed.state, ToolState::Failed);
        assert_eq!(
            failed.meta,
            Some(("failed · 1 tool use · 1m 20s".into(), Some(Tone::Error)))
        );
    }

    /// A call that says it runs in the background says so of its subagent
    /// too, whose end comes after the call's.
    #[test]
    fn a_subagent_started_in_the_background_says_so_and_how_it_ended() {
        let mut model = shown();
        let mut reports = fixture_tasks(NOW).remove(2);
        reports.background = true;
        let meta = |model: &SubagentsModel| {
            let mut call = call_of("reports", Some(WireToolStatus::Succeeded));
            call.background = true;
            let row = call_row(model.call_tasks(false), call);
            assert!(row.subagent.is_some(), "it opens in the pane");
            row.meta.unwrap()
        };
        model.task_changed(THREAD, 11, reports.clone());
        let running = ("background · running 1m 12s".into(), Some(Tone::Accent));
        assert_eq!(meta(&model), running);

        reports.duration_ms = Some(80_000);
        for (seq, status, words, tone) in [
            (12, WireTaskStatus::Completed, "finished", None),
            (13, WireTaskStatus::Stopped, "stopped", None),
            (14, WireTaskStatus::Failed, "failed", Some(Tone::Error)),
        ] {
            reports.status = Some(status);
            model.task_changed(THREAD, seq, reports.clone());
            assert_eq!(
                meta(&model),
                (format!("background · {words} in 1m 20s"), tone)
            );
        }
    }

    #[test]
    fn a_call_with_no_known_task_still_opens_its_output() {
        let failed = call_of("export", Some(WireToolStatus::Failed));
        let rows = call_rows(CallTasks::NONE, failed);
        assert!(matches!(&rows[0], Row::Tool(row) if row.opens && row.subagent.is_none()));
        assert!(matches!(&rows[1], Row::Output { .. }));
    }

    #[test]
    fn the_subagent_the_pane_shows_is_marked_on_its_calls_row() {
        let mut model = shown();
        model.open("export");
        let marked = |model: &SubagentsModel, task_id: &str, pane: bool| {
            let status = Some(WireToolStatus::Succeeded);
            call_row(model.call_tasks(pane), call_of(task_id, status))
                .subagent
                .unwrap()
                .shown
        };
        assert!(marked(&model, "export", true));
        assert!(!marked(&model, "admin", true));
        // The pane is hidden, or shows something else.
        assert!(!marked(&model, "export", false));
        model.back();
        assert!(!marked(&model, "export", true));
    }

    #[test]
    fn opening_the_open_subagent_again_keeps_its_conversation() {
        let mut model = shown();
        model.open("export");
        let (prompt, entries) = fixture_subagent();
        model.subagent_transcript(THREAD, "export", 20, Some(prompt), entries);
        model.open("export");
        assert!(model.subagent_loaded());
        model.open("admin");
        assert!(!model.subagent_loaded());
    }

    #[test]
    fn a_change_replaces_its_task_or_adds_it_and_a_stale_one_is_ignored() {
        let mut model = shown();
        let mut dev = fixture_tasks(NOW).pop().unwrap();
        dev.status = Some(WireTaskStatus::Failed);
        model.task_changed(THREAD, 9, dev.clone());
        assert_eq!(model.running(), 2);
        model.task_changed(THREAD, 11, dev.clone());
        assert_eq!(model.running(), 1);
        dev.task_id = "new".into();
        model.task_changed(THREAD, 12, dev);
        assert_eq!(model.count(), 6);
    }

    #[test]
    fn several_tasks_one_event_changed_are_each_taken() {
        let mut model = shown();
        let lost = |id: &str| {
            let mut task = fixture_tasks(NOW)
                .into_iter()
                .find(|t| t.task_id == id)
                .unwrap();
            task.status = Some(WireTaskStatus::Stopped);
            task
        };
        model.task_changed(THREAD, 11, lost("reports"));
        model.task_changed(THREAD, 11, lost("dev"));
        assert_eq!(model.running(), 0);
        assert_eq!(model.badge(), None);
        assert_eq!(model.toggle_label(), "Subagents");
    }

    #[test]
    fn the_button_says_how_many_run() {
        let model = shown();
        assert_eq!(model.badge().as_deref(), Some("2"));
        assert_eq!(model.toggle_label(), "Subagents: 2 running");
        assert_eq!(model.count_label().as_deref(), Some("5"));
    }

    #[test]
    fn a_subagent_opens_to_its_conversation_and_a_command_does_not() {
        let mut model = shown();
        model.open("dev");
        assert_eq!(model.opened(), None);
        model.open("export");
        assert_eq!(model.opened(), Some((THREAD, "export".into())));
        assert!(!model.subagent_loaded());
        let (prompt, entries) = fixture_subagent();
        model.subagent_transcript(THREAD, "export", 20, Some(prompt.clone()), entries);
        let rows = model.subagent_rows(NOW, &[]);
        assert_eq!(rows[0], Row::Asked { text: prompt });
        assert_eq!(
            rows[1],
            Row::AgentHeader {
                meta: "18s".into(),
                tone: None,
                working: false,
                model: None,
            }
        );
        assert_eq!(
            rows.last(),
            Some(&Row::Marker {
                text: "Reported to Claude · 13:45".into()
            })
        );
        // Read the next day, it says which day too.
        assert_eq!(
            model.subagent_rows(NOW + 86_400_000, &[]).last(),
            Some(&Row::Marker {
                text: "Reported to Claude · Yesterday 13:45".into()
            })
        );
        assert_eq!(
            model.header(NOW),
            Some(SubagentHeader {
                title: "Audit routes/export".into(),
                meta: vec![
                    ("Done".into(), Some(Tone::Success)),
                    ("general-purpose".into(), None),
                    ("18s".into(), None),
                    ("2 tool uses".into(), None),
                    ("14.1k tokens".into(), None),
                ],
            })
        );
        model.back();
        assert_eq!(model.opened(), None);
    }

    #[test]
    fn a_running_subagent_grows_as_its_entries_come() {
        let mut model = shown();
        model.open("reports");
        model.subagent_transcript(THREAD, "reports", 20, None, Vec::new());
        let call = WireEntry::Tool(WireToolCall {
            detail: None,
            started_at_ms: None,
            tests: None,
            id: "r1".into(),
            tool: "Read".into(),
            tool_kind: WireToolKind::Read,
            target: "a.rs".into(),
            change: None,
            status: None,
            output: None,
            background: false,
        });
        // Stale, then for another subagent: ignored.
        model.subagent_changed(
            THREAD,
            "reports",
            20,
            WireEntryAt {
                index: 0,
                entry: call.clone(),
            },
        );
        model.subagent_changed(
            THREAD,
            "export",
            21,
            WireEntryAt {
                index: 0,
                entry: call.clone(),
            },
        );
        assert_eq!(model.subagent_rows(NOW, &[]).len(), 1);
        model.subagent_changed(
            THREAD,
            "reports",
            21,
            WireEntryAt {
                index: 0,
                entry: call,
            },
        );
        let rows = model.subagent_rows(NOW, &[]);
        assert!(
            matches!(&rows[0], Row::AgentHeader { working: true, meta, .. } if meta == "Working · 1m 12s")
        );
        assert!(matches!(&rows[1], Row::Tool(tool) if tool.verb == "Reading"));
    }

    #[test]
    fn another_thread_forgets_the_tasks_and_the_open_subagent() {
        let mut model = shown();
        model.open("export");
        model.show(Some(ThreadId::new(2)));
        assert_eq!(model.opened(), None);
        assert!(model.rows(NOW).is_empty());
        assert!(!model.is_empty());
        model.tasks(ThreadId::new(2), 3, Vec::new());
        assert!(model.is_empty());
    }

    #[test]
    fn tokens_read_in_thousands() {
        assert_eq!(tokens(14_091), "14.0k tokens");
        assert_eq!(tokens(950), "950 tokens");
    }
}
