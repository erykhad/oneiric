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
//! command shows only its status: it does not open. What is open in a
//! subagent's conversation is this window's own state.

use std::collections::HashSet;

use oneiric_protocol::ThreadId;
use oneiric_protocol::transcript::{
    WireEntry, WireEntryAt, WireTask, WireTaskKind, WireTaskStatus, WireToolKind,
};

use super::Tone;
use super::transcript::{Key, Layout, Row, elapsed};

/// The pane's title, and the status bar button's name.
pub const SUBAGENTS_LABEL: &str = "Subagents";
/// What the pane says while the thread has no tasks.
pub const EMPTY_LABEL: &str = "No subagents in this thread yet";
/// The open subagent's back button.
pub const BACK_LABEL: &str = "Back to subagents";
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
    /// A subagent opens to its conversation; a command does not.
    pub opens: bool,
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
                ..Self::default()
            };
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
        }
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
                    .map(|t| PaneRow::Task(task_row(t, now_ms))),
            );
        }
        rows
    }

    /// Open subagent `task_id`: its conversation is asked for
    /// ([`Self::opened`]). A command, or a task the list does not have,
    /// does not open.
    pub fn open(&mut self, task_id: &str) {
        let opens = self
            .tasks
            .iter()
            .any(|t| t.task_id == task_id && t.kind == WireTaskKind::Subagent);
        if opens {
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
        let mut meta = vec![status_word(task)];
        meta.extend(task.agent_type.clone().map(|t| (t, None)));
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
    pub fn subagent_rows(&self, now_ms: u64, utc_offset_ms: i64) -> Vec<Row> {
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
        rows.push(if running {
            Row::AgentHeader {
                meta: match duration(task, now_ms) {
                    Some(so_far) => format!("Working · {so_far}"),
                    None => "Working".to_owned(),
                },
                tone: Some(Tone::Accent),
                working: true,
            }
        } else {
            Row::AgentHeader {
                meta: duration(task, now_ms).unwrap_or_default(),
                tone: None,
                working: false,
            }
        });
        let layout = Layout {
            toggled: &open.toggled,
            utc_offset_ms,
        };
        for (index, entry) in open.entries.iter().enumerate() {
            let key = Key {
                turn: 0,
                index: u32::try_from(index).unwrap_or(u32::MAX),
            };
            layout.entry_rows(key, entry, running, false, now_ms, &mut rows);
        }
        match task.status {
            None => {}
            Some(WireTaskStatus::Completed) => rows.push(Row::Marker {
                text: "Reported to Claude".to_owned(),
            }),
            Some(WireTaskStatus::Failed) => rows.push(Row::Marker {
                text: "Failed".to_owned(),
            }),
            Some(WireTaskStatus::Stopped) => rows.push(Row::Marker {
                text: "Stopped".to_owned(),
            }),
        }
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

fn task_row(task: &WireTask, now_ms: u64) -> TaskRow {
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
            if command {
                meta.push(("background command".to_owned(), None));
            } else {
                meta.extend(task.agent_type.clone().map(|t| (t, None)));
                meta.extend(task.activity.as_ref().map(|activity| {
                    (
                        format!(
                            "{} {}",
                            running_verb(activity.tool_kind, &activity.tool),
                            activity.target
                        ),
                        None,
                    )
                }));
            }
            meta.extend(duration(task, now_ms).map(|d| (d, Some(Tone::Accent))));
        }
        // How it ended, what it did, and how long it took.
        Some(_) => {
            meta.push(status_word(task));
            meta.push((
                if command {
                    "background".to_owned()
                } else {
                    tool_uses(task.tool_uses)
                },
                None,
            ));
            meta.extend(duration(task, now_ms).map(|d| (d, None)));
        }
    }
    TaskRow {
        task_id: task.task_id.clone(),
        title: task.description.clone(),
        code: command,
        state,
        meta,
        opens: !command,
    }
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
        WireToolKind::Other => return tool.to_owned(),
    }
    .to_owned()
}

/// Tasks for the gallery and tests, as of `now_ms`: two running (a
/// subagent reading, a background command), three finished.
pub fn fixture_tasks(now_ms: u64) -> Vec<WireTask> {
    use oneiric_protocol::transcript::WireTaskActivity;
    let task = |task_id: &str, description: &str, kind: WireTaskKind| WireTask {
        task_id: task_id.into(),
        kind,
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
    use oneiric_protocol::transcript::{WireToolCall, WireToolStatus};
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
    use oneiric_protocol::transcript::WireToolCall;

    use super::*;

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
        assert_eq!(
            e2e.meta[..2],
            [("Stopped".into(), None), ("background".into(), None)]
        );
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
        let rows = model.subagent_rows(NOW, 0);
        assert_eq!(rows[0], Row::Asked { text: prompt });
        assert_eq!(
            rows[1],
            Row::AgentHeader {
                meta: "18s".into(),
                tone: None,
                working: false
            }
        );
        assert_eq!(
            rows.last(),
            Some(&Row::Marker {
                text: "Reported to Claude".into()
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
        assert_eq!(model.subagent_rows(NOW, 0).len(), 1);
        model.subagent_changed(
            THREAD,
            "reports",
            21,
            WireEntryAt {
                index: 0,
                entry: call,
            },
        );
        let rows = model.subagent_rows(NOW, 0);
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
