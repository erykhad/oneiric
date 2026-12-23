//! The selected thread's conversation (ADR 0011): the turns the daemon
//! sends ([`WireTurn`]), laid out as rows for a virtualized list.
//!
//! The daemon folds each turn into entries and words what it knows (a
//! tool call's kind, target and status, a turn's outcome, whether the user
//! stopped it). This model only keeps the pages and changes it is sent, in
//! order, and turns them into [`Row`]s: which verb a tool row reads, what
//! is open, where a notice goes. What is open is this window's own state.

use std::collections::{HashMap, HashSet};

use oneiric_protocol::git::{WireGitAction, WireGitRun, WireGitRunState, WireGitStep};
use oneiric_protocol::transcript::{
    TranscriptChange, WireApprovalOutcome, WireEntry, WireFileChange, WireStreaming,
    WireTaskStatus, WireToolCall, WireToolKind, WireToolStatus, WireTurn, WireTurnOutcome,
};
use oneiric_protocol::{ThreadId, WireAnswer, WireQuestion, WireRequestKind};

use super::Tone;
use super::asker::AskerLine;
use super::cards::{AnsweredCard, AskCard, AskProgress, PlanCard, PlanState};
use super::composer::{self, Chip};
use super::subagents::CallTasks;
use super::usage::format_duration;
use super::workspace::ApprovalCard;

/// One row of the conversation, top to bottom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    /// Earlier turns are being read (or will be, once this row shows).
    LoadingEarlier,
    /// The user's message, and what they attached to it.
    User { text: String, chips: Vec<Chip> },
    /// Which subagent asks what the card under it does, request
    /// `request_id`'s.
    Asker { request_id: String, line: AskerLine },
    /// What the thread's agent asked a subagent, over its conversation.
    Asked { text: String },
    /// The agent's line over what it showed in a turn: how long it took,
    /// or what it is doing now.
    AgentHeader {
        meta: String,
        tone: Option<Tone>,
        working: bool,
        /// The model it runs, after the rest, on a subagent's.
        model: Option<String>,
    },
    /// A block of the agent's reply (Markdown).
    Text { text: String },
    /// The reply the agent is writing now.
    Streaming { text: String },
    /// A thought: "Thought for 8s", or "Thinking" while it streams. With
    /// text, it opens.
    Thinking {
        key: Key,
        label: String,
        text: Option<String>,
        open: bool,
    },
    /// A tool call, an answered approval, or a call refused at once.
    Tool(ToolRow),
    /// A thread the call over it created, which it opens.
    Created(CreatedThread),
    /// An open tool row's output.
    Output {
        key: Key,
        text: String,
        tone: Option<Tone>,
    },
    /// An open edit's change, under its file's name (board 11).
    Change { key: Key, change: ChangeCard },
    /// A tool call Claude waits for an answer to, where it asked (board
    /// 12).
    Approval(ApprovalCard),
    /// What a turn changed, once it completed (board 5).
    Summary(TurnSummary),
    /// What to do about the last turn (board 5): review and commit what it
    /// changed, copy its reply, undo it.
    Actions(TurnActions),
    /// A line across the conversation: "Stopped by you", "Claude went on
    /// by itself".
    Marker { text: String },
    /// A question Claude waits for an answer to (boards 25 and 26).
    Ask(AskCard),
    /// Claude's questions, once answered, skipped or left (board 27).
    Answered(AnsweredCard),
    /// Claude's plan, waiting or answered (boards 29–31); `key` opens an
    /// answered one.
    Plan { key: Key, card: PlanCard },
    /// A line across the conversation where a new day starts: "Today",
    /// "Yesterday", "Mon 14 Dec".
    Day { label: String },
    /// A block that says how a turn stopped, or what it waits for.
    Notice {
        tone: Option<Tone>,
        title: String,
        detail: String,
        /// Lines shown under it in a code well (the agent's stderr).
        lines: Vec<String>,
        /// What the lines are, over them in the well.
        lines_label: Option<String>,
        /// A menu at its end: the thread's auto-resume, on a wait for a
        /// usage limit.
        menu: Option<NoticeMenu>,
        /// Its Retry button, for a turn that offers one.
        retry: Option<RetryButton>,
        /// What its Copy button copies: an error, whole.
        copy: Option<String>,
    },
}

/// A thread the agent created, linked under the call that did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedThread {
    /// The call, by its id.
    pub tool_call: String,
    pub thread_id: ThreadId,
    /// What it is called now.
    pub title: String,
}

/// A menu a notice offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeMenu {
    /// The thread's auto-resume choices ([`super::auto_resume`]).
    AutoResume,
}

/// A turn's Retry button: it sends the turn's message again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryButton {
    pub turn: u64,
    /// This window has asked to retry it, and the answer has not come:
    /// the button waits.
    pub waiting: bool,
}

/// An edit's change as it is shown: its file, then its lines as they lie in
/// the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeCard {
    /// The file, as Claude named it (relative to the thread's folder).
    pub path: String,
    pub name: String,
    pub folder: String,
    pub added: u32,
    pub removed: u32,
    pub lines: Vec<DiffLine>,
    /// How many more lines there are than are shown.
    pub more: usize,
}

/// One line of a [`ChangeCard`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffKind,
    /// Its number in the file after the change (a removed line's before),
    /// if known.
    pub number: Option<u32>,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffKind {
    Kept,
    Removed,
    Added,
    /// Lines between two hunks, not shown.
    Gap,
}

/// The most lines of a change shown in the conversation; the rest is in the
/// Changes tab.
const CHANGE_LINES: usize = 60;

impl ChangeCard {
    fn new(path: &str, change: &WireFileChange) -> Self {
        let mut lines = Vec::new();
        for hunk in &change.hunks {
            if !lines.is_empty() {
                lines.push(DiffLine {
                    kind: DiffKind::Gap,
                    number: None,
                    text: String::new(),
                });
            }
            let (mut old, mut new) = (hunk.old_start, hunk.new_start);
            for line in &hunk.lines {
                let (kind, number) = match line.as_bytes().first() {
                    Some(b'-') => (DiffKind::Removed, &mut old),
                    Some(b'+') => (DiffKind::Added, &mut new),
                    _ => {
                        old += 1;
                        (DiffKind::Kept, &mut new)
                    }
                };
                lines.push(DiffLine {
                    kind,
                    number: Some(*number),
                    text: line.get(1..).unwrap_or_default().to_owned(),
                });
                *number += 1;
            }
        }
        if change.hunks.is_empty() {
            // Where it went is not known; a new file starts at its top.
            let whole = change.removed.is_empty();
            let side = |text: &str, kind| {
                (1..)
                    .zip(text.lines())
                    .map(|(number, text)| DiffLine {
                        kind,
                        number: whole.then_some(number),
                        text: text.to_owned(),
                    })
                    .collect::<Vec<_>>()
            };
            lines.extend(side(&change.removed, DiffKind::Removed));
            lines.extend(side(&change.added, DiffKind::Added));
        }
        let more = lines.len().saturating_sub(CHANGE_LINES);
        lines.truncate(CHANGE_LINES);
        let (name, folder) = named(path);
        Self {
            path: path.to_owned(),
            name,
            folder,
            added: change.lines_added,
            removed: change.lines_removed,
            lines,
            more,
        }
    }
}

/// A path's file name, and the folder it is in.
fn named(path: &str) -> (String, String) {
    (composer::name_of(path), composer::folder_of(path))
}

/// What a completed turn's edits changed, file by file, and the last tests
/// it ran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnSummary {
    pub turn: u64,
    /// "4 files changed".
    pub title: String,
    pub files: Vec<ChangedFile>,
    /// How many more files there are than are listed.
    pub more: usize,
    /// "6 tests passed", or how many failed, and whether all passed.
    pub tests: Option<(String, bool)>,
}

/// One file a turn changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedFile {
    pub path: String,
    pub name: String,
    pub folder: String,
    pub added: u32,
    pub removed: u32,
}

/// The most files a [`TurnSummary`] lists.
const SUMMARY_FILES: usize = 8;

impl TurnSummary {
    /// `None` for a turn whose edits changed nothing.
    fn of(turn: &WireTurn) -> Option<Self> {
        let mut files: Vec<ChangedFile> = Vec::new();
        let mut tests = None;
        for entry in &turn.entries {
            let WireEntry::Tool(call) = entry else {
                continue;
            };
            tests = call.tests.or(tests);
            let done = call.status == Some(WireToolStatus::Succeeded);
            let Some(change) = call.change.as_ref().filter(|_| done) else {
                continue;
            };
            match files.iter_mut().find(|file| file.path == call.target) {
                Some(file) => {
                    file.added = file.added.saturating_add(change.lines_added);
                    file.removed = file.removed.saturating_add(change.lines_removed);
                }
                None => {
                    let (name, folder) = named(&call.target);
                    files.push(ChangedFile {
                        path: call.target.clone(),
                        name,
                        folder,
                        added: change.lines_added,
                        removed: change.lines_removed,
                    });
                }
            }
        }
        let count = files.len();
        if count == 0 {
            return None;
        }
        files.truncate(SUMMARY_FILES);
        Some(Self {
            turn: turn.header.turn,
            title: match count {
                1 => "1 file changed".to_owned(),
                count => format!("{count} files changed"),
            },
            more: count - files.len(),
            files,
            tests: tests.map(|tests| {
                let of = |n: u32| if n == 1 { "test" } else { "tests" };
                match tests.failed {
                    0 => (
                        format!("{} {} passed", tests.passed, of(tests.passed)),
                        true,
                    ),
                    failed => (format!("{failed} {} failed", of(failed)), false),
                }
            }),
        })
    }
}

/// The buttons under the last turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnActions {
    pub turn: u64,
    /// It changed files: they can be reviewed, committed and undone.
    pub changed: bool,
    /// Claude can be asked to open a pull request for them.
    pub open_pull_request: bool,
    /// Its undo is on its way.
    pub undoing: bool,
    /// Its reply, to copy.
    pub reply: Option<String>,
}

/// What the conversation's buttons act on: which turns offer Retry, as
/// the thread's row lists them, which of those this window has asked to
/// retry, which requests it has sent an answer to (their buttons wait),
/// and the tasks its calls started (a subagent's row opens it).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Actions<'a> {
    pub retry_turns: &'a [u64],
    pub retrying: &'a [u64],
    pub answering: &'a [String],
    /// The cards of the tool calls waiting for an answer.
    pub approvals: &'a [ApprovalCard],
    /// The thread's tasks, which the calls that started them show.
    pub tasks: CallTasks<'a>,
    /// The threads its agent created, oldest first.
    pub created: &'a [CreatedThread],
    /// Whether the last turn's changes can be asked to become a pull
    /// request.
    pub open_pull_request: bool,
    /// The thread's folder is in a git repository: a turn's changes can be
    /// reviewed, committed and undone.
    pub repository: bool,
    /// A git action (an undo) runs in the thread.
    pub git_running: bool,
}

impl Actions<'_> {
    /// Nothing to act on.
    pub const NONE: Actions<'static> = Actions {
        retry_turns: &[],
        retrying: &[],
        answering: &[],
        approvals: &[],
        tasks: CallTasks::NONE,
        created: &[],
        open_pull_request: false,
        repository: false,
        git_running: false,
    };

    fn button(&self, turn: u64) -> Option<RetryButton> {
        self.retry_turns.contains(&turn).then(|| RetryButton {
            turn,
            waiting: self.retrying.contains(&turn),
        })
    }

    /// The card of tool call request `request_id`, if it waits.
    fn card(&self, request_id: &str) -> Option<&ApprovalCard> {
        self.approvals
            .iter()
            .find(|card| card.request_id == request_id)
    }

    fn answering(&self, request_id: &str) -> bool {
        self.answering.iter().any(|id| id == request_id)
    }
}

/// Which entry a row shows: its turn and its index in the turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Key {
    pub turn: u64,
    pub index: u32,
}

/// What a tool row shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolRow {
    pub key: Key,
    pub state: ToolState,
    /// What it did, in one word ("Read", "Ran", "Denied").
    pub verb: String,
    /// What it acted on.
    pub target: String,
    /// Shown in code type (a path, a command) rather than prose.
    pub code: bool,
    /// After the target: lines added and removed.
    pub counts: Option<(u32, u32)>,
    /// After the target: a word, in its tone ("6 passed", "background").
    pub meta: Option<(String, Option<Tone>)>,
    /// It has output or a change to open.
    pub opens: bool,
    pub open: bool,
    /// The subagent it started: the row opens it in the subagents pane,
    /// in place of its output.
    pub subagent: Option<SubagentLink>,
}

/// The subagent a tool row opens in the subagents pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentLink {
    pub task_id: String,
    /// The pane shows it now: the row is highlighted.
    pub shown: bool,
}

/// How a tool row's call stands, for its icon and tone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolState {
    Running,
    /// A command running in the background.
    RunningInBackground,
    Done,
    Failed,
    /// Not allowed (by the user, or a rule).
    Denied,
    Stopped,
}

impl ToolState {
    /// The verb's tone: running and failed calls are coloured.
    pub fn tone(self) -> Option<Tone> {
        match self {
            ToolState::Running | ToolState::RunningInBackground => Some(Tone::Accent),
            ToolState::Failed => Some(Tone::Error),
            ToolState::Done | ToolState::Denied | ToolState::Stopped => None,
        }
    }
}

/// The selected thread's turns, as the daemon sent them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TranscriptModel {
    thread_id: Option<ThreadId>,
    /// The newest page has come.
    loaded: bool,
    /// Oldest first.
    turns: Vec<WireTurn>,
    /// The log's event the turns are up to date with.
    seq: u64,
    /// Where the page before the oldest turn ends, if there is one.
    earlier: Option<u64>,
    /// An earlier page was asked for and has not come.
    reading_earlier: bool,
    streaming: Option<(u64, WireStreaming)>,
    /// Rows the user opened or closed, against how they start.
    toggled: HashSet<Key>,
    /// Where the user is in answering each request's questions, until
    /// the answers are sent.
    asks: HashMap<String, AskProgress>,
    /// How far local time is ahead of UTC, as the view last said, so a
    /// day divider falls at local midnight.
    utc_offset_ms: i64,
}

impl TranscriptModel {
    /// The thread shown, if any.
    pub fn thread_id(&self) -> Option<ThreadId> {
        self.thread_id
    }

    /// The turns shown, oldest first.
    pub fn turns(&self) -> &[WireTurn] {
        &self.turns
    }

    /// Show `thread_id` (or none): what was shown goes, until its page
    /// comes. Showing the same thread again keeps it.
    pub fn show(&mut self, thread_id: Option<ThreadId>) {
        if self.thread_id != thread_id {
            *self = Self {
                thread_id,
                utc_offset_ms: self.utc_offset_ms,
                ..Self::default()
            };
        }
    }

    /// How far local time is ahead of UTC (the view reads the zone).
    pub fn set_utc_offset(&mut self, offset_ms: i64) {
        self.utc_offset_ms = offset_ms;
    }

    /// The newest page has come and nothing it holds is missing: it says
    /// whether the thread has no turns yet.
    pub fn loaded(&self) -> bool {
        self.loaded
    }

    pub fn is_empty(&self) -> bool {
        self.loaded && self.turns.is_empty()
    }

    /// A page of `thread_id`'s turns came: the newest (`before` is `None`),
    /// which replaces what is shown, or an earlier one, which goes first.
    pub fn page(
        &mut self,
        thread_id: ThreadId,
        before: Option<u64>,
        seq: u64,
        turns: Vec<WireTurn>,
        earlier: Option<u64>,
    ) {
        if self.thread_id != Some(thread_id) {
            return;
        }
        match before {
            None => {
                self.turns = turns;
                self.seq = seq;
                self.earlier = earlier;
                self.loaded = true;
                self.reading_earlier = false;
            }
            Some(before) if self.loaded && self.earlier == Some(before) => {
                // Turns it holds that this one also has (none, unless a
                // turn was split) stay as they are.
                let first = self.turns.first().map(|turn| turn.header.turn);
                let older = turns
                    .into_iter()
                    .filter(|turn| first.is_none_or(|first| turn.header.turn < first));
                self.turns.splice(0..0, older);
                self.earlier = earlier;
                self.reading_earlier = false;
            }
            Some(_) => {}
        }
    }

    /// The event at `seq` changed a turn of `thread_id`.
    pub fn changed(&mut self, thread_id: ThreadId, seq: u64, change: TranscriptChange) {
        if self.thread_id != Some(thread_id) || !self.loaded || seq <= self.seq {
            return;
        }
        self.seq = seq;
        let number = change.turn.turn;
        let turn = match self.turns.iter_mut().rposition(|t| t.header.turn == number) {
            Some(index) => &mut self.turns[index],
            None if self
                .turns
                .last()
                .is_none_or(|last| last.header.turn < number) =>
            {
                self.turns.push(WireTurn {
                    header: change.turn.clone(),
                    entries: Vec::new(),
                });
                // Nothing streams for a turn that has just begun.
                self.streaming = None;
                let last = self.turns.len() - 1;
                &mut self.turns[last]
            }
            // A turn older than the oldest shown: an earlier page has it.
            None => return,
        };
        turn.header = change.turn;
        // Nothing streams for a turn that has ended (stopped mid-reply,
        // say): what streamed is not kept.
        if turn.header.ending.is_some()
            && self.streaming.as_ref().is_some_and(|(t, _)| *t == number)
        {
            self.streaming = None;
        }
        if let Some(at) = change.entry {
            let index = at.index as usize;
            if index < turn.entries.len() {
                turn.entries[index] = at.entry;
            } else if index == turn.entries.len() {
                turn.entries.push(at.entry);
            }
            // The piece that streamed is now an entry.
            if self.streaming.as_ref().is_some_and(|(t, _)| *t == number) {
                self.streaming = None;
            }
        }
    }

    /// What the agent is writing for `turn` of `thread_id` now.
    pub fn streaming(&mut self, thread_id: ThreadId, turn: u64, streaming: Option<WireStreaming>) {
        if self.thread_id == Some(thread_id) {
            self.streaming = streaming.map(|streaming| (turn, streaming));
        }
    }

    /// The page to ask for next, once the earliest row shows: the thread
    /// and where that page ends. `None` if it was asked for already or
    /// there is none.
    pub fn read_earlier(&mut self) -> Option<(ThreadId, u64)> {
        let thread_id = self.thread_id?;
        let before = self
            .earlier
            .filter(|_| self.loaded && !self.reading_earlier)?;
        self.reading_earlier = true;
        Some((thread_id, before))
    }

    /// The connection was lost: an earlier page asked for will not come.
    pub fn disconnected(&mut self) {
        self.reading_earlier = false;
        self.streaming = None;
    }

    /// The questions request `request_id` asks, if a turn shown has it.
    fn questions(&self, request_id: &str) -> Option<&[WireQuestion]> {
        self.turns.iter().rev().find_map(|turn| {
            turn.entries.iter().find_map(|entry| match entry {
                WireEntry::Approval {
                    request_id: id,
                    request: WireRequestKind::Question { questions },
                    ..
                } if id == request_id => Some(questions.as_slice()),
                _ => None,
            })
        })
    }

    /// Choose option `number` (from 1) of the question request
    /// `request_id` shows: for one choice it replaces the last, for
    /// several it is ticked or unticked. Nothing for a number it lacks.
    pub fn choose(&mut self, request_id: &str, number: usize) {
        let index = self
            .asks
            .get(request_id)
            .map_or(0, |progress| progress.index);
        let Some(question) = self
            .questions(request_id)
            .and_then(|questions| questions.get(index))
            .cloned()
        else {
            return;
        };
        if let Some(option) = number
            .checked_sub(1)
            .and_then(|at| question.options.get(at))
        {
            let label = option.label.clone();
            self.asks
                .entry(request_id.to_owned())
                .or_default()
                .choose(&question, &label);
        }
    }

    /// Go on from the question request `request_id` shows, with `typed`
    /// as its answer in the user's words; every answer, once the last
    /// question has one.
    pub fn ask_next(&mut self, request_id: &str, typed: &str) -> Option<Vec<WireAnswer>> {
        let index = self
            .asks
            .get(request_id)
            .map_or(0, |progress| progress.index);
        let questions = self.questions(request_id)?;
        let count = questions.len();
        let multi = questions.get(index).is_some_and(|q| q.multi_select);
        self.asks
            .entry(request_id.to_owned())
            .or_default()
            .next(count, multi, typed)
    }

    /// Skip the question request `request_id` shows; every answer, once
    /// that was the last.
    pub fn ask_skip(&mut self, request_id: &str) -> Option<Vec<WireAnswer>> {
        let count = self.questions(request_id)?.len();
        self.asks
            .entry(request_id.to_owned())
            .or_default()
            .skip(count)
    }

    /// Back to the question before; what was typed for it.
    pub fn ask_back(&mut self, request_id: &str) -> Option<String> {
        self.asks.get_mut(request_id)?.back()
    }

    /// Open a closed row, or close an open one.
    pub fn toggle(&mut self, key: Key) {
        if !self.toggled.remove(&key) {
            self.toggled.insert(key);
        }
    }

    /// The rows to show, as of `now_ms`. `waiting` says what the thread's
    /// running turn waits for, as its row's status words it (approval, a
    /// usage limit), for the turn's header.
    /// `retries` says which turns offer Retry.
    pub fn rows(&self, now_ms: u64, waiting: Option<(&str, Tone)>, retries: &Actions) -> Vec<Row> {
        let mut rows = Vec::new();
        if self.earlier.is_some() {
            rows.push(Row::LoadingEarlier);
        }
        let last = self.turns.len().saturating_sub(1);
        let today = local_day(now_ms, self.utc_offset_ms);
        let mut previous_day = None;
        for (position, turn) in self.turns.iter().enumerate() {
            // A divider where a turn starts on another day than the one
            // before it.
            let day = local_day(turn.header.started_at_ms, self.utc_offset_ms);
            if previous_day.is_some_and(|previous| previous != day) {
                rows.push(Row::Day {
                    label: day_label(day, today),
                });
            }
            previous_day = Some(day);
            let streaming = self
                .streaming
                .as_ref()
                .filter(|(number, _)| position == last && *number == turn.header.turn)
                .map(|(_, streaming)| streaming);
            self.turn_rows(turn, streaming, now_ms, waiting, retries, &mut rows);
            if position == last
                && let Some(actions) = turn_actions(turn, retries)
            {
                rows.push(Row::Actions(actions));
            }
        }
        rows
    }

    /// How this window lays entries out: what it opened or closed, and
    /// how the tasks its calls started stand.
    fn layout<'a>(&'a self, actions: &Actions<'a>) -> Layout<'a> {
        Layout {
            toggled: &self.toggled,
            tasks: actions.tasks,
            created: actions.created,
            utc_offset_ms: self.utc_offset_ms,
        }
    }

    fn turn_rows(
        &self,
        turn: &WireTurn,
        streaming: Option<&WireStreaming>,
        now_ms: u64,
        waiting: Option<(&str, Tone)>,
        retries: &Actions,
        rows: &mut Vec<Row>,
    ) {
        let number = turn.header.turn;
        // A turn the agent began itself opens with what it went on with:
        // the background task that ended, if that was it.
        let mut skip = 0;
        match (&turn.header.prompt, turn.entries.first()) {
            (Some(prompt), _) => rows.push(Row::User {
                text: prompt.clone(),
                chips: turn
                    .header
                    .attachments
                    .iter()
                    .map(|attachment| composer::chip(0, attachment))
                    .collect(),
            }),
            (None, Some(first @ WireEntry::TaskEnded { .. })) => {
                let key = Key {
                    turn: number,
                    index: 0,
                };
                self.layout(retries)
                    .entry_rows(key, first, false, true, now_ms, rows);
                skip = 1;
            }
            (None, _) => rows.push(Row::Marker {
                text: WENT_ON.to_owned(),
            }),
        }
        let started = turn.header.started_at_ms;
        let header = match &turn.header.ending {
            Some(ending) => Row::AgentHeader {
                meta: self.ended_meta(started, ending.ended_at_ms, ending.model.as_deref(), now_ms),
                tone: None,
                working: false,
                model: None,
            },
            None => match waiting {
                // A usage limit's wait counts down to its reset instead.
                Some((status, tone)) => Row::AgentHeader {
                    meta: if status.contains('·') {
                        status.to_owned()
                    } else {
                        format!("{status} · {}", elapsed(now_ms.saturating_sub(started)))
                    },
                    tone: Some(tone),
                    working: false,
                    model: None,
                },
                None => Row::AgentHeader {
                    meta: format!("Working · {}", elapsed(now_ms.saturating_sub(started))),
                    tone: Some(Tone::Accent),
                    working: true,
                    model: None,
                },
            },
        };
        let has_content = !turn.entries.is_empty() || streaming.is_some();
        if has_content || turn.header.ending.is_none() {
            rows.push(header);
        }
        let running = turn.header.ending.is_none();
        // A question's or a plan's card stands for its tool call.
        let asked_calls: Vec<&str> = turn
            .entries
            .iter()
            .filter_map(|entry| match entry {
                WireEntry::Approval {
                    tool_call: Some(call),
                    request: WireRequestKind::Question { .. } | WireRequestKind::Plan { .. },
                    ..
                } => Some(call.as_str()),
                _ => None,
            })
            .collect();
        // The card of a call that waits for an answer stands for it too.
        let waiting_calls: Vec<&str> = turn
            .entries
            .iter()
            .filter_map(|entry| match entry {
                WireEntry::Approval {
                    request_id,
                    tool_call: Some(call),
                    outcome: None,
                    ..
                } if running && retries.card(request_id).is_some() => Some(call.as_str()),
                _ => None,
            })
            .collect();
        let denied: Vec<&str> = turn
            .entries
            .iter()
            .filter_map(|entry| match entry {
                WireEntry::Approval {
                    tool_call: Some(call),
                    outcome: Some(WireApprovalOutcome::Denied),
                    ..
                } => Some(call.as_str()),
                _ => None,
            })
            .collect();
        // The calls the user allowed always: their rows say so.
        let allowed_always: Vec<&str> = turn
            .entries
            .iter()
            .filter_map(|entry| match entry {
                WireEntry::Approval {
                    tool_call: Some(call),
                    outcome: Some(WireApprovalOutcome::AllowedAlways),
                    ..
                } => Some(call.as_str()),
                _ => None,
            })
            .collect();
        // What the user did with git once the turn had ended goes after how
        // it ended.
        let since = turn
            .entries
            .iter()
            .rposition(|entry| !matches!(entry, WireEntry::Git(_)))
            .map_or(0, |last| last + 1);
        let mut end = None;
        for (index, entry) in turn.entries.iter().enumerate().skip(skip) {
            if index == since {
                end = Some(rows.len());
            }
            let key = Key {
                turn: number,
                index: u32::try_from(index).unwrap_or(u32::MAX),
            };
            // A subagent's question or plan says whose it is while it waits.
            if let WireEntry::Approval {
                request_id,
                asked_by: Some(asker),
                request: WireRequestKind::Question { .. } | WireRequestKind::Plan { .. },
                outcome: None,
                ..
            } = entry
                && running
            {
                rows.push(Row::Asker {
                    request_id: request_id.clone(),
                    line: retries.tasks.asker(asker),
                });
            }
            match entry {
                WireEntry::Tool(call)
                    if asked_calls.contains(&call.id.as_str())
                        || waiting_calls.contains(&call.id.as_str()) =>
                {
                    continue;
                }
                WireEntry::Approval {
                    request_id,
                    outcome: None,
                    ..
                } if running && retries.card(request_id).is_some() => {
                    rows.extend(retries.card(request_id).cloned().map(Row::Approval));
                    continue;
                }
                WireEntry::Approval {
                    request_id,
                    request: WireRequestKind::Question { questions },
                    outcome,
                    ..
                } => {
                    rows.push(match outcome {
                        None if running => {
                            let progress = self.asks.get(request_id).cloned().unwrap_or_default();
                            match AskCard::new(
                                request_id,
                                questions,
                                &progress,
                                retries.answering(request_id),
                            ) {
                                Some(card) => Row::Ask(card),
                                None => continue,
                            }
                        }
                        None => Row::Answered(AnsweredCard::new(
                            questions,
                            &WireApprovalOutcome::Cancelled,
                        )),
                        Some(outcome) => Row::Answered(AnsweredCard::new(questions, outcome)),
                    });
                    continue;
                }
                WireEntry::Approval {
                    request_id,
                    request: WireRequestKind::Plan { plan },
                    outcome,
                    ..
                } => {
                    let state = match outcome {
                        None if !running => PlanState::NotReviewed,
                        outcome => PlanState::of(outcome.as_ref()),
                    };
                    let pending = state == PlanState::Pending;
                    rows.push(Row::Plan {
                        key,
                        card: PlanCard {
                            request_id: request_id.clone(),
                            plan: plan.clone(),
                            open: pending || self.layout(retries).open(key, false),
                            state,
                            waiting: retries.answering(request_id),
                        },
                    });
                    continue;
                }
                _ => {}
            }
            let first = rows.len();
            self.layout(retries).entry_rows(
                key,
                entry,
                running,
                turn.header.prompt.is_none(),
                now_ms,
                rows,
            );
            if let WireEntry::Tool(call) = entry
                && denied.contains(&call.id.as_str())
                && let Some(Row::Tool(row)) = rows.get_mut(first)
            {
                row.meta = Some(("by you".to_owned(), None));
                // `claude` reports the answer to a call for threads as an
                // error of the tool's; the user's no is what it was.
                if call.tool_kind == WireToolKind::Threads {
                    row.state = ToolState::Denied;
                    row.verb = "Denied".to_owned();
                    (row.opens, row.open) = (false, false);
                    rows.truncate(first + 1);
                }
            }
            if let WireEntry::Tool(call) = entry
                && allowed_always.contains(&call.id.as_str())
                && let Some(Row::Tool(row)) = rows.get_mut(first)
            {
                row.meta
                    .get_or_insert_with(|| (ALLOWED_ALWAYS.to_owned(), None));
            }
        }
        match streaming {
            Some(streaming) if streaming.thinking => rows.push(Row::Thinking {
                key: Key {
                    turn: number,
                    index: u32::MAX,
                },
                label: "Thinking".to_owned(),
                text: (!streaming.text.is_empty()).then(|| streaming.text.clone()),
                open: true,
            }),
            Some(streaming) => rows.push(Row::Streaming {
                text: streaming.text.clone(),
            }),
            None => {}
        }
        if let Some(ending) = &turn.header.ending {
            let after = rows.split_off(end.unwrap_or(rows.len()));
            let at = self.layout(retries).clock(ending.ended_at_ms);
            ending_rows(
                &ending.outcome,
                &at,
                &self.layout(retries),
                now_ms,
                retries.button(number),
                rows,
            );
            if ending.outcome == WireTurnOutcome::Completed {
                rows.extend(TurnSummary::of(turn).map(Row::Summary));
            }
            rows.extend(after);
        }
    }

    /// The header of a turn that ended: when it ran, the model that
    /// answered and how long it took ("14:18 – 14:24 · Opus 5.5 · 6m 12s"),
    /// after its day unless that is today.
    fn ended_meta(&self, started: u64, ended: u64, model: Option<&str>, now_ms: u64) -> String {
        let layout = self.layout(&Actions::NONE);
        let day = local_day(started, self.utc_offset_ms);
        let today = local_day(now_ms, self.utc_offset_ms);
        let (from, to) = (layout.clock(started), layout.clock(ended));
        let mut when = if from == to {
            from
        } else {
            format!("{from} – {to}")
        };
        if day != today {
            when = format!("{} {when}", day_label(day, today));
        }
        [Some(when), model.map(str::to_owned)]
            .into_iter()
            .flatten()
            .chain([elapsed(ended.saturating_sub(started))])
            .collect::<Vec<_>>()
            .join(" · ")
    }
}

/// The buttons under `turn`, the last one, once it has ended with
/// something to act on.
fn turn_actions(turn: &WireTurn, actions: &Actions) -> Option<TurnActions> {
    let ending = turn.header.ending.as_ref()?;
    // One stopped by a limit or an error left its changes too.
    let changed = actions.repository && TurnSummary::of(turn).is_some();
    // Undone already: its files are as they were.
    let undone = turn.entries.iter().any(|entry| {
        matches!(entry, WireEntry::Git(run)
            if run.action == (WireGitAction::UndoTurn { turn: turn.header.turn })
                && run.outcome == WireGitRunState::Succeeded)
    });
    let reply = turn.entries.iter().rev().find_map(|entry| match entry {
        WireEntry::Text { text } => Some(text.clone()),
        _ => None,
    });
    let changed = changed && !undone;
    (changed || reply.is_some()).then(|| TurnActions {
        turn: turn.header.turn,
        changed,
        open_pull_request: changed
            && actions.open_pull_request
            && ending.outcome == WireTurnOutcome::Completed,
        undoing: actions.git_running,
        reply,
    })
}

/// Lays entries out as rows: a turn's, or a subagent's. What is open
/// starts as each kind of entry has it, unless the user toggled it.
pub(super) struct Layout<'a> {
    pub(super) toggled: &'a HashSet<Key>,
    pub(super) tasks: CallTasks<'a>,
    pub(super) created: &'a [CreatedThread],
    /// How far local time is ahead of UTC, for the times said.
    pub(super) utc_offset_ms: i64,
}

impl Layout<'_> {
    /// The local time of day at `ms`, as `16:40`.
    fn clock(&self, ms: u64) -> String {
        clock(ms, self.utc_offset_ms)
    }

    fn open(&self, key: Key, opens_at_first: bool) -> bool {
        opens_at_first != self.toggled.contains(&key)
    }

    /// The rows for `entry`, at `key`. `running` says its turn (or
    /// subagent) still runs, so a call with no result is running, not
    /// stopped; `by_itself`, that the agent began the turn itself.
    pub(super) fn entry_rows(
        &self,
        key: Key,
        entry: &WireEntry,
        running: bool,
        by_itself: bool,
        now_ms: u64,
        rows: &mut Vec<Row>,
    ) {
        match entry {
            WireEntry::Text { text } => rows.push(Row::Text { text: text.clone() }),
            WireEntry::Thinking { text, duration_ms } => rows.push(Row::Thinking {
                key,
                label: match duration_ms {
                    Some(ms) => format!("Thought for {}", elapsed(*ms)),
                    None => "Thought".to_owned(),
                },
                open: text.is_some() && self.open(key, false),
                text: text.clone(),
            }),
            WireEntry::Tool(call) => self.tool_rows(key, call, running, now_ms, rows),
            // One still waiting has a card of its own; once answered, its
            // tool call's row says how it went (allowed and run, or denied).
            WireEntry::Approval { .. } => {}
            WireEntry::Denied { tool, reason } => rows.push(Row::Tool(ToolRow {
                key,
                state: ToolState::Denied,
                verb: "Denied".to_owned(),
                target: tool.clone(),
                code: false,
                counts: None,
                meta: Some((first_line(reason), None)),
                opens: false,
                open: false,
                subagent: None,
            })),
            WireEntry::UsageLimitWait { resets_at_ms, over } => {
                if !*over && running {
                    rows.push(Row::Notice {
                        tone: Some(Tone::Warning),
                        title: "Waiting for your usage limit to reset".to_owned(),
                        detail: match resets_at_ms {
                            Some(at) => format!(
                                "Resets at {}, in {}. Claude goes on by itself then.",
                                self.clock(*at),
                                format_duration(at.saturating_sub(now_ms))
                            ),
                            None => "Claude goes on by itself once it resets.".to_owned(),
                        },
                        lines: Vec::new(),
                        lines_label: None,
                        menu: Some(NoticeMenu::AutoResume),
                        retry: None,
                        copy: None,
                    });
                }
            }
            WireEntry::TaskEnded {
                description,
                status,
                ..
            } => {
                let ended = match status {
                    WireTaskStatus::Completed => "finished",
                    WireTaskStatus::Stopped => "stopped",
                    WireTaskStatus::Failed => "failed",
                };
                let task = description
                    .as_deref()
                    .map_or_else(|| "Background task".to_owned(), str::to_owned);
                let text = if by_itself {
                    format!("{task} {ended} · {WENT_ON}")
                } else {
                    format!("{task} {ended}")
                };
                rows.push(Row::Marker { text });
            }
            WireEntry::Git(run) => self.git_rows(key, run, rows),
        }
    }

    /// A git action the user ran, as one row: what it is doing, what it
    /// did, or where it stopped, with git's words open below.
    fn git_rows(&self, key: Key, run: &WireGitRun, rows: &mut Vec<Row>) {
        let mut subject = None;
        let mut sha = None;
        let mut pushed_to = None;
        let mut pulled = None;
        let mut fetched = None;
        let mut new_branch = false;
        for step in &run.steps {
            match step {
                WireGitStep::BranchCreated { .. } => new_branch = true,
                WireGitStep::Committed { sha: s, subject: t } => {
                    sha = Some(s.clone());
                    subject = Some(t.clone());
                }
                WireGitStep::Pushed { remote, branch } => {
                    pushed_to = Some(format!("{remote}/{branch}"));
                }
                WireGitStep::Pulled { commits } => pulled = Some(*commits),
                WireGitStep::Fetched { remote } => fetched = Some(remote.clone()),
                WireGitStep::TurnUndone { files } => {
                    subject = Some(match files {
                        1 => "1 file is as it was before the turn".to_owned(),
                        files => format!("{files} files are as they were before the turn"),
                    });
                }
                WireGitStep::Uncommitted { sha: s, subject: t } => {
                    sha = Some(s.clone());
                    subject = Some(t.clone());
                }
            }
        }
        let commits = matches!(
            run.action,
            WireGitAction::Commit | WireGitAction::CommitAndPush
        );
        // The step under way, or the one that failed.
        let pushing = !commits || sha.is_some();
        let (state, verb) = match (&run.outcome, run.action) {
            (WireGitRunState::Running, WireGitAction::Pull) => (ToolState::Running, "Pulling"),
            (WireGitRunState::Running, WireGitAction::Fetch) => (ToolState::Running, "Fetching"),
            (WireGitRunState::Running, WireGitAction::Uncommit) => {
                (ToolState::Running, "Uncommitting")
            }
            (WireGitRunState::Running, WireGitAction::UndoTurn { .. }) => {
                (ToolState::Running, "Undoing")
            }
            (WireGitRunState::Succeeded, WireGitAction::UndoTurn { .. }) => {
                (ToolState::Done, "Undone")
            }
            (WireGitRunState::Failed { .. }, WireGitAction::UndoTurn { .. }) => {
                (ToolState::Failed, "Not undone")
            }
            (WireGitRunState::Succeeded, WireGitAction::Fetch) => (ToolState::Done, "Fetched"),
            (WireGitRunState::Succeeded, WireGitAction::Uncommit) => {
                (ToolState::Done, "Uncommitted")
            }
            (WireGitRunState::Failed { .. }, WireGitAction::Fetch) => {
                (ToolState::Failed, "Fetch failed")
            }
            (WireGitRunState::Failed { .. }, WireGitAction::Uncommit) => {
                (ToolState::Failed, "Uncommit failed")
            }
            (WireGitRunState::Running, _) if pushing => (ToolState::Running, "Pushing"),
            (WireGitRunState::Running, _) => (ToolState::Running, "Committing"),
            (WireGitRunState::Succeeded, WireGitAction::Commit) => (ToolState::Done, "Committed"),
            (WireGitRunState::Succeeded, WireGitAction::CommitAndPush) => {
                (ToolState::Done, "Committed and pushed")
            }
            (WireGitRunState::Succeeded, WireGitAction::Push) => (ToolState::Done, "Pushed"),
            (WireGitRunState::Succeeded, WireGitAction::Pull) => (ToolState::Done, "Pulled"),
            (WireGitRunState::Failed { .. }, WireGitAction::Pull) => {
                (ToolState::Failed, "Pull failed")
            }
            (WireGitRunState::Failed { .. }, _) if pushing => (ToolState::Failed, "Push failed"),
            (WireGitRunState::Failed { .. }, _) => (ToolState::Failed, "Commit failed"),
        };
        let target = match (&run.outcome, run.action) {
            (WireGitRunState::Failed { message }, _) => first_line(message),
            (_, WireGitAction::Pull) => match pulled {
                Some(0) => "already up to date".to_owned(),
                Some(1) => "1 commit".to_owned(),
                Some(n) => format!("{n} commits"),
                None => String::new(),
            },
            (_, WireGitAction::Push) => pushed_to.clone().unwrap_or_default(),
            (_, WireGitAction::Fetch) => fetched.unwrap_or_default(),
            _ => subject.unwrap_or_default(),
        };
        let mut meta: Vec<String> = sha.into_iter().collect();
        if run.action == WireGitAction::CommitAndPush
            && run.outcome == WireGitRunState::Succeeded
            && let Some(to) = pushed_to
        {
            meta.push(to);
        }
        if new_branch {
            meta.push("new branch".to_owned());
        }
        let failed = match &run.outcome {
            WireGitRunState::Failed { message } => Some(message),
            _ => None,
        };
        let open = failed.is_some() && self.open(key, true);
        rows.push(Row::Tool(ToolRow {
            key,
            state,
            verb: verb.to_owned(),
            target,
            code: false,
            counts: None,
            meta: (!meta.is_empty()).then(|| (meta.join(" · "), None)),
            opens: failed.is_some(),
            open,
            subagent: None,
        }));
        if let Some(message) = failed.filter(|_| open) {
            rows.push(Row::Output {
                key,
                text: message.clone(),
                tone: Some(Tone::Error),
            });
        }
    }

    /// A tool call's row, and what is open under it. A call that started a
    /// task says how the task stands, and has no output to open: a
    /// subagent's row opens its conversation instead, and a background
    /// command's output only says that it started.
    fn tool_rows(
        &self,
        key: Key,
        call: &WireToolCall,
        running: bool,
        now_ms: u64,
        rows: &mut Vec<Row>,
    ) {
        let state = match call.status {
            None if running => ToolState::Running,
            // Its turn ended before its result came.
            None => ToolState::Stopped,
            Some(WireToolStatus::Succeeded) => ToolState::Done,
            Some(WireToolStatus::Failed) => ToolState::Failed,
            Some(WireToolStatus::Denied) => ToolState::Denied,
            Some(WireToolStatus::Stopped) => ToolState::Stopped,
        };
        let task = self.tasks.started_by(call, state, now_ms);
        let state = task.as_ref().map_or(state, |task| task.state);
        let verb = match state {
            ToolState::Denied => "Denied".to_owned(),
            ToolState::Stopped => "Stopped".to_owned(),
            ToolState::Running | ToolState::RunningInBackground => running_verb(call),
            // None were: what it was told says why.
            ToolState::Failed if call.tool_kind == WireToolKind::Threads => running_verb(call),
            ToolState::Done | ToolState::Failed => done_verb(call),
        };
        let change = call.change.as_ref().filter(|_| state != ToolState::Denied);
        // The threads it created that are still there, under its row.
        let created: Vec<&CreatedThread> = self
            .created
            .iter()
            .filter(|created| created.tool_call == call.id)
            .collect();
        let opens =
            task.is_none() && created.is_empty() && (call.output.is_some() || change.is_some());
        let open = opens && self.open(key, state == ToolState::Failed);
        let (task_meta, subagent) = task.map_or((None, None), |task| (task.meta, task.subagent));
        let detail = call.detail.clone();
        let own_meta = match state {
            ToolState::Failed => Some((
                detail.unwrap_or_else(|| "failed".to_owned()),
                Some(Tone::Error),
            )),
            _ if call.background => Some(("background".to_owned(), None)),
            ToolState::Running | ToolState::RunningInBackground => call
                .started_at_ms
                .map(|at| (elapsed(now_ms.saturating_sub(at)), Some(Tone::Accent))),
            // Its turn ended before its result came.
            ToolState::Stopped if call.status.is_none() => Some(("no result".to_owned(), None)),
            ToolState::Done => detail.map(|detail| {
                let tone = call.tests.map(|tests| match tests.failed {
                    0 => Tone::Success,
                    _ => Tone::Error,
                });
                (detail, tone)
            }),
            ToolState::Denied | ToolState::Stopped => None,
        };
        let meta = task_meta.or(own_meta);
        rows.push(Row::Tool(ToolRow {
            key,
            state,
            verb,
            target: match created.len() {
                0 => call.target.clone(),
                1 => "1 thread".to_owned(),
                n => format!("{n} threads"),
            },
            code: !matches!(
                call.tool_kind,
                WireToolKind::Agent | WireToolKind::Plan | WireToolKind::Threads
            ),
            counts: change.map(|change| (change.lines_added, change.lines_removed)),
            meta,
            opens,
            open,
            subagent,
        }));
        rows.extend(created.into_iter().cloned().map(Row::Created));
        if !open {
            return;
        }
        if let Some(change) = change {
            rows.push(Row::Change {
                key,
                change: ChangeCard::new(&call.target, change),
            });
        } else if let Some(output) = &call.output {
            rows.push(Row::Output {
                key,
                text: output.clone(),
                tone: (state == ToolState::Failed).then_some(Tone::Error),
            });
        }
    }
}

/// Over the lines a failed turn's notice shows: what `claude` last wrote
/// to stderr (the program, so its own name).
pub const STDERR_LABEL: &str = "Last lines claude wrote to stderr";

/// The local day `ms` falls on, counted from the Unix epoch, local time
/// being `offset_ms` ahead of UTC.
pub(crate) fn local_day(ms: u64, offset_ms: i64) -> i64 {
    let local = i64::try_from(ms)
        .unwrap_or(i64::MAX)
        .saturating_add(offset_ms);
    local.div_euclid(86_400_000)
}

/// The local time of day at `ms`, as `16:40`, local time being
/// `offset_ms` ahead of UTC.
pub(crate) fn clock(ms: u64, offset_ms: i64) -> String {
    let local = i64::try_from(ms)
        .unwrap_or(i64::MAX)
        .saturating_add(offset_ms);
    let minutes = local.div_euclid(60_000).rem_euclid(1_440);
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

/// The months as dates here name them.
pub(crate) const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// How a day divider names local day `day`, today being `today`:
/// "Today", "Yesterday", "Mon 14 Dec" this year, "Mon 14 Dec 2025" in
/// another.
pub fn day_label(day: i64, today: i64) -> String {
    if day == today {
        return "Today".to_owned();
    }
    if day == today - 1 {
        return "Yesterday".to_owned();
    }
    const WEEKDAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    let (year, month, date) = civil(day);
    let weekday = WEEKDAYS[usize::try_from(day.rem_euclid(7)).unwrap_or(0)];
    let month = MONTHS[usize::try_from(month - 1).unwrap_or(0)];
    if year == civil(today).0 {
        format!("{weekday} {date} {month}")
    } else {
        format!("{weekday} {date} {month} {year}")
    }
}

/// When something at `ms` happened, as the design's markers say it: the
/// local time of day ("14:22"), after its day if that is not today
/// ("Yesterday 14:22").
pub(super) fn time_label(ms: u64, now_ms: u64, offset_ms: i64) -> String {
    let day = local_day(ms, offset_ms);
    let today = local_day(now_ms, offset_ms);
    let local = i64::try_from(ms)
        .unwrap_or(i64::MAX)
        .saturating_add(offset_ms);
    let minutes = local.rem_euclid(86_400_000) / 60_000;
    let time = format!("{:02}:{:02}", minutes / 60, minutes % 60);
    if day == today {
        time
    } else {
        format!("{} {time}", day_label(day, today))
    }
}

/// The calendar date (year, month from 1, day from 1) of a day counted
/// from the Unix epoch (Howard Hinnant's `civil_from_days`).
pub(crate) fn civil(day: i64) -> (i64, i64, i64) {
    let z = day + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let date = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, date)
}

/// What the row of a call the user allowed always says after its target.
const ALLOWED_ALWAYS: &str = "Always allowed";

/// What a turn the agent began by itself says.
const WENT_ON: &str = "Claude went on by itself";

/// What comes after a turn's entries for how it ended.
fn ending_rows(
    outcome: &WireTurnOutcome,
    at: &str,
    layout: &Layout<'_>,
    now_ms: u64,
    retry: Option<RetryButton>,
    rows: &mut Vec<Row>,
) {
    match outcome {
        WireTurnOutcome::Completed => {}
        WireTurnOutcome::Interrupted { by_user: true } => rows.push(Row::Marker {
            text: format!("Stopped by you · {at}"),
        }),
        WireTurnOutcome::Interrupted { by_user: false } => rows.push(Row::Notice {
            tone: None,
            title: "Interrupted: oneiricd stopped while this turn ran".to_owned(),
            detail: if retry.is_some() {
                "Claude didn’t finish. Changes made before are kept. Retry sends your message again, or send a new one."
            } else {
                "Claude didn’t finish. Changes made before are kept. Send a message to go on."
            }
            .to_owned(),
            lines: Vec::new(),
            lines_label: None,
            menu: None,
            retry,
            copy: None,
        }),
        WireTurnOutcome::UsageLimited {
            resets_at_ms,
            message,
        } => rows.push(Row::Notice {
            tone: Some(Tone::Warning),
            title: "Stopped by your usage limit".to_owned(),
            detail: match (message, resets_at_ms) {
                (Some(message), _) => message.clone(),
                (None, Some(at)) => format!(
                    "Resets at {}, in {}. Send a message after it to go on.",
                    layout.clock(*at),
                    format_duration(at.saturating_sub(now_ms))
                ),
                (None, None) => "Send a message after it resets to go on.".to_owned(),
            },
            lines: Vec::new(),
            lines_label: None,
            menu: None,
            retry: None,
            copy: None,
        }),
        WireTurnOutcome::Failed { message, details } => rows.push(Row::Notice {
            tone: Some(Tone::Error),
            title: "Claude stopped with an error".to_owned(),
            detail: message.clone(),
            lines: details.clone(),
            lines_label: (!details.is_empty()).then(|| STDERR_LABEL.to_owned()),
            menu: None,
            retry,
            copy: Some(
                std::iter::once(message)
                    .chain(details)
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
        }),
    }
}

fn running_verb(call: &WireToolCall) -> String {
    match call.tool_kind {
        WireToolKind::Read => "Reading",
        WireToolKind::Edit => "Editing",
        WireToolKind::Write => "Writing",
        WireToolKind::Search => "Searching",
        WireToolKind::Command => "Running",
        WireToolKind::Fetch => "Fetching",
        WireToolKind::Agent => "Agent",
        WireToolKind::Plan => "Planning",
        WireToolKind::Threads => "Creating",
        WireToolKind::Other => return call.tool.clone(),
    }
    .to_owned()
}

fn done_verb(call: &WireToolCall) -> String {
    match call.tool_kind {
        WireToolKind::Read => "Read",
        WireToolKind::Edit => "Edited",
        WireToolKind::Write => "Wrote",
        WireToolKind::Search => "Searched",
        WireToolKind::Command => "Ran",
        WireToolKind::Fetch => "Fetched",
        WireToolKind::Agent => "Agent",
        WireToolKind::Plan => "Planned",
        WireToolKind::Threads => "Created",
        WireToolKind::Other => return call.tool.clone(),
    }
    .to_owned()
}

fn first_line(text: &str) -> String {
    text.lines().next().unwrap_or_default().to_owned()
}

/// What changed between the rows a list was told of and the rows now:
/// the rows from `start` to `old_end` were replaced by `new_count` rows.
/// Rows before and after are the same, so a list keeps their heights.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Splice {
    pub start: usize,
    pub old_end: usize,
    pub new_count: usize,
}

impl Splice {
    /// The splice that turns `old` into `new`: the longest common start
    /// and end kept.
    pub fn between(old: &[Row], new: &[Row]) -> Self {
        let start = old.iter().zip(new).take_while(|(a, b)| a == b).count();
        let room = old.len().min(new.len()) - start;
        let kept_end = old
            .iter()
            .rev()
            .zip(new.iter().rev())
            .take(room)
            .take_while(|(a, b)| a == b)
            .count();
        Self {
            start,
            old_end: old.len() - kept_end,
            new_count: new.len() - start - kept_end,
        }
    }

    /// How far the rows after the splice moved.
    pub fn moved(self) -> isize {
        self.new_count as isize - (self.old_end - self.start) as isize
    }
}

/// A turn's length as the design says it: `46s`, `1m 48s`, `2h 14m`.
pub fn elapsed(ms: u64) -> String {
    let seconds = ms / 1_000;
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3_600 => format!("{}m {:02}s", seconds / 60, seconds % 60),
        _ => format!("{}h {}m", seconds / 3_600, seconds % 3_600 / 60),
    }
}

#[cfg(test)]
mod tests {
    use oneiric_protocol::transcript::{
        WireDiffHunk, WireEntryAt, WireTestRun, WireTurnEnding, WireTurnHeader,
    };

    use super::*;

    const THREAD: ThreadId = ThreadId::new(1);

    fn header(turn: u64, prompt: Option<&str>, ended: Option<WireTurnOutcome>) -> WireTurnHeader {
        WireTurnHeader {
            attachments: Vec::new(),
            turn,
            prompt: prompt.map(str::to_owned),
            started_at_ms: 10_000,
            ending: ended.map(|outcome| WireTurnEnding {
                model: None,
                outcome,
                ended_at_ms: 10_000 + 108_000,
                usage: None,
            }),
        }
    }

    fn tool(id: &str, kind: WireToolKind, status: Option<WireToolStatus>) -> WireEntry {
        WireEntry::Tool(WireToolCall {
            detail: None,
            started_at_ms: None,
            tests: None,
            id: id.into(),
            tool: "Bash".into(),
            tool_kind: kind,
            target: "cargo test".into(),
            change: None,
            status,
            output: Some("1 failed".into()),
            background: false,
        })
    }

    fn shown(turns: Vec<WireTurn>, earlier: Option<u64>) -> TranscriptModel {
        let mut model = TranscriptModel::default();
        model.show(Some(THREAD));
        model.page(THREAD, None, 10, turns, earlier);
        model
    }

    fn turn(header: WireTurnHeader, entries: Vec<WireEntry>) -> WireTurn {
        WireTurn { header, entries }
    }

    /// A subagent's question says whose it is, until it is answered.
    #[test]
    fn a_waiting_question_says_which_subagent_asks() {
        let asked = |outcome| WireEntry::Approval {
            request_id: "q".into(),
            tool: "AskUserQuestion".into(),
            subject: String::new(),
            tool_call: None,
            asked_by: Some(oneiric_protocol::WireAsker {
                agent_id: "a1".into(),
                agent_type: Some("Explore".into()),
                description: None,
                workflow: None,
            }),
            request: WireRequestKind::Plan { plan: "1.".into() },
            outcome,
        };
        let rows = |outcome| {
            shown(
                vec![turn(header(1, Some("go"), None), vec![asked(outcome)])],
                None,
            )
            .rows(34_000, None, &Actions::NONE)
        };
        let waiting = rows(None);
        assert!(matches!(
            &waiting[2..],
            [Row::Asker { line, .. }, Row::Plan { .. }] if line.name == "Explore subagent"
        ));
        let answered = rows(Some(WireApprovalOutcome::Denied));
        assert!(matches!(&answered[2..], [Row::Plan { .. }]));
    }

    #[test]
    fn a_finished_turn_is_its_message_header_and_entries() {
        let model = shown(
            vec![turn(
                header(1, Some("run the tests"), Some(WireTurnOutcome::Completed)),
                vec![WireEntry::Text {
                    text: "Done.".into(),
                }],
            )],
            None,
        );
        assert_eq!(
            model.rows(0, None, &Actions::NONE),
            [
                Row::User {
                    chips: Vec::new(),
                    text: "run the tests".into()
                },
                Row::AgentHeader {
                    // At UTC, ten seconds after the epoch.
                    meta: "00:00 – 00:01 · 1m 48s".into(),
                    tone: None,
                    working: false,
                    model: None,
                },
                Row::Text {
                    text: "Done.".into()
                },
                Row::Actions(TurnActions {
                    turn: 1,
                    changed: false,
                    open_pull_request: false,
                    undoing: false,
                    reply: Some("Done.".into()),
                }),
            ]
        );
    }

    fn git_rows(run: WireGitRun) -> Vec<Row> {
        let model = shown(
            vec![turn(
                header(1, Some("x"), Some(WireTurnOutcome::Completed)),
                vec![WireEntry::Git(run)],
            )],
            None,
        );
        model
            .rows(0, None, &Actions::NONE)
            .into_iter()
            .filter(|row| matches!(row, Row::Tool(_) | Row::Output { .. }))
            .collect()
    }

    fn git_run(
        action: WireGitAction,
        steps: Vec<WireGitStep>,
        outcome: WireGitRunState,
    ) -> WireGitRun {
        WireGitRun {
            action,
            started_at_ms: 0,
            steps,
            outcome,
        }
    }

    fn committed() -> WireGitStep {
        WireGitStep::Committed {
            sha: "abc1234".into(),
            subject: "Add the limiter".into(),
        }
    }

    fn pushed() -> WireGitStep {
        WireGitStep::Pushed {
            remote: "origin".into(),
            branch: "eng-412".into(),
        }
    }

    /// A git action the user ran shows as one row in the turn it follows:
    /// what it is doing, what it did, or where it stopped.
    #[test]
    fn a_git_action_is_one_row_saying_how_it_went() {
        let row = |rows: Vec<Row>| match rows.into_iter().next() {
            Some(Row::Tool(row)) => (row.state, row.verb, row.target, row.meta.map(|m| m.0)),
            other => panic!("{other:?}"),
        };
        assert_eq!(
            row(git_rows(git_run(
                WireGitAction::CommitAndPush,
                vec![committed()],
                WireGitRunState::Running
            ))),
            (
                ToolState::Running,
                "Pushing".to_owned(),
                "Add the limiter".to_owned(),
                Some("abc1234".to_owned())
            )
        );
        assert_eq!(
            row(git_rows(git_run(
                WireGitAction::CommitAndPush,
                vec![
                    WireGitStep::BranchCreated {
                        branch: "oneiric/thread-2".into()
                    },
                    committed(),
                    pushed()
                ],
                WireGitRunState::Succeeded
            ))),
            (
                ToolState::Done,
                "Committed and pushed".to_owned(),
                "Add the limiter".to_owned(),
                Some("abc1234 · origin/eng-412 · new branch".to_owned())
            )
        );
        assert_eq!(
            row(git_rows(git_run(
                WireGitAction::Pull,
                vec![WireGitStep::Pulled { commits: 3 }],
                WireGitRunState::Succeeded
            ))),
            (
                ToolState::Done,
                "Pulled".to_owned(),
                "3 commits".to_owned(),
                None
            )
        );
        assert_eq!(
            row(git_rows(git_run(
                WireGitAction::Fetch,
                vec![WireGitStep::Fetched {
                    remote: "origin".into()
                }],
                WireGitRunState::Succeeded
            ))),
            (
                ToolState::Done,
                "Fetched".to_owned(),
                "origin".to_owned(),
                None
            )
        );
        assert_eq!(
            row(git_rows(git_run(
                WireGitAction::Uncommit,
                vec![WireGitStep::Uncommitted {
                    sha: "abc1234".into(),
                    subject: "Add the limiter".into()
                }],
                WireGitRunState::Succeeded
            ))),
            (
                ToolState::Done,
                "Uncommitted".to_owned(),
                "Add the limiter".to_owned(),
                Some("abc1234".to_owned())
            )
        );
        let failed = git_rows(git_run(
            WireGitAction::CommitAndPush,
            vec![committed()],
            WireGitRunState::Failed {
                message: "rejected: fetch first\nhint: pull".into(),
            },
        ));
        assert_eq!(
            row(failed.clone()),
            (
                ToolState::Failed,
                "Push failed".to_owned(),
                "rejected: fetch first".to_owned(),
                Some("abc1234".to_owned())
            )
        );
        assert!(
            matches!(&failed[1], Row::Output { text, tone: Some(Tone::Error), .. } if text.contains("hint: pull")),
            "a failure shows git's whole message: {failed:?}"
        );
    }

    #[test]
    fn a_failed_tool_opens_and_others_open_when_toggled() {
        let mut model = shown(
            vec![turn(
                header(1, Some("x"), Some(WireTurnOutcome::Completed)),
                vec![
                    tool("a", WireToolKind::Command, Some(WireToolStatus::Succeeded)),
                    tool("b", WireToolKind::Command, Some(WireToolStatus::Failed)),
                ],
            )],
            None,
        );
        let outputs = |model: &TranscriptModel| {
            model
                .rows(0, None, &Actions::NONE)
                .into_iter()
                .filter_map(|row| match row {
                    Row::Output { key, .. } => Some(key.index),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(outputs(&model), [1]);
        model.toggle(Key { turn: 1, index: 0 });
        model.toggle(Key { turn: 1, index: 1 });
        assert_eq!(outputs(&model), [0]);
    }

    #[test]
    fn a_tool_row_reads_as_its_state() {
        let model = shown(
            vec![turn(
                header(1, Some("x"), None),
                vec![
                    tool("a", WireToolKind::Command, None),
                    tool("b", WireToolKind::Read, Some(WireToolStatus::Succeeded)),
                    tool("c", WireToolKind::Edit, Some(WireToolStatus::Denied)),
                ],
            )],
            None,
        );
        let verbs: Vec<_> = model
            .rows(0, None, &Actions::NONE)
            .into_iter()
            .filter_map(|row| match row {
                Row::Tool(tool) => Some((tool.verb, tool.state)),
                _ => None,
            })
            .collect();
        assert_eq!(
            verbs,
            [
                ("Running".into(), ToolState::Running),
                ("Read".into(), ToolState::Done),
                ("Denied".into(), ToolState::Denied),
            ]
        );
    }

    /// A call allowed always says so on its row (board 35); later calls
    /// the rule lets through ask nothing and say nothing.
    #[test]
    fn a_call_allowed_always_says_so_on_its_row() {
        let approval = |id: &str, call: &str, outcome| WireEntry::Approval {
            asked_by: None,
            request_id: id.into(),
            tool: "Bash".into(),
            subject: "pnpm add ioredis".into(),
            tool_call: Some(call.into()),
            request: WireRequestKind::Tool,
            outcome: Some(outcome),
        };
        let model = shown(
            vec![turn(
                header(1, Some("x"), Some(WireTurnOutcome::Completed)),
                vec![
                    approval("r1", "a", WireApprovalOutcome::AllowedAlways),
                    tool("a", WireToolKind::Command, Some(WireToolStatus::Succeeded)),
                    approval("r2", "b", WireApprovalOutcome::Allowed),
                    tool("b", WireToolKind::Command, Some(WireToolStatus::Succeeded)),
                    tool("c", WireToolKind::Command, Some(WireToolStatus::Succeeded)),
                ],
            )],
            None,
        );
        let metas: Vec<_> = model
            .rows(0, None, &Actions::NONE)
            .into_iter()
            .filter_map(|row| match row {
                Row::Tool(tool) => Some(tool.meta),
                _ => None,
            })
            .collect();
        assert_eq!(
            metas,
            [Some(("Always allowed".to_owned(), None)), None, None]
        );
    }

    #[test]
    fn an_edit_opens_to_its_change_with_its_counts() {
        let mut model = shown(
            vec![turn(
                header(1, Some("x"), Some(WireTurnOutcome::Completed)),
                vec![WireEntry::Tool(WireToolCall {
                    detail: None,
                    started_at_ms: None,
                    tests: None,
                    id: "e".into(),
                    tool: "Edit".into(),
                    tool_kind: WireToolKind::Edit,
                    target: "src/lib.rs".into(),
                    change: Some(WireFileChange {
                        hunks: Vec::new(),
                        removed: "a".into(),
                        added: "b\nc".into(),
                        lines_removed: 1,
                        lines_added: 2,
                    }),
                    status: Some(WireToolStatus::Succeeded),
                    output: None,
                    background: false,
                })],
            )],
            None,
        );
        let rows = model.rows(0, None, &Actions::NONE);
        assert!(matches!(&rows[2], Row::Tool(t) if t.counts == Some((2, 1)) && !t.open));
        model.toggle(Key { turn: 1, index: 0 });
        assert_eq!(
            model.rows(0, None, &Actions::NONE)[3],
            Row::Change {
                key: Key { turn: 1, index: 0 },
                change: ChangeCard {
                    path: "src/lib.rs".into(),
                    name: "lib.rs".into(),
                    folder: "src".into(),
                    added: 2,
                    removed: 1,
                    // Where in the file it is was not said.
                    lines: [
                        (DiffKind::Removed, "a"),
                        (DiffKind::Added, "b"),
                        (DiffKind::Added, "c"),
                    ]
                    .map(|(kind, text)| DiffLine {
                        kind,
                        number: None,
                        text: text.into(),
                    })
                    .into(),
                    more: 0,
                },
            }
        );
    }

    fn edit(id: &str, path: &str, added: u32, removed: u32) -> WireEntry {
        WireEntry::Tool(WireToolCall {
            detail: None,
            started_at_ms: None,
            tests: None,
            id: id.into(),
            tool: "Edit".into(),
            tool_kind: WireToolKind::Edit,
            target: path.into(),
            change: Some(WireFileChange {
                removed: "a".into(),
                added: "b".into(),
                lines_removed: removed,
                lines_added: added,
                hunks: Vec::new(),
            }),
            status: Some(WireToolStatus::Succeeded),
            output: None,
            background: false,
        })
    }

    /// Board 11: a change's lines have their numbers in the file.
    #[test]
    fn a_changes_lines_are_numbered_as_they_lie_in_the_file() {
        let hunk = |old_start, new_start, lines: &[&str]| WireDiffHunk {
            old_start,
            new_start,
            lines: lines.iter().map(|line| (*line).to_owned()).collect(),
        };
        let change = WireFileChange {
            removed: String::new(),
            added: String::new(),
            lines_removed: 1,
            lines_added: 2,
            hunks: vec![
                hunk(10, 10, &[" kept", "-old", "+new", "+more", " after"]),
                hunk(40, 41, &[" far"]),
            ],
        };
        let card = ChangeCard::new("a.rs", &change);
        let lines: Vec<_> = card
            .lines
            .iter()
            .map(|line| (line.kind, line.number, line.text.as_str()))
            .collect();
        assert_eq!(
            lines,
            [
                (DiffKind::Kept, Some(10), "kept"),
                (DiffKind::Removed, Some(11), "old"),
                (DiffKind::Added, Some(11), "new"),
                (DiffKind::Added, Some(12), "more"),
                (DiffKind::Kept, Some(13), "after"),
                (DiffKind::Gap, None, ""),
                (DiffKind::Kept, Some(41), "far"),
            ]
        );
        assert_eq!((card.name.as_str(), card.folder.as_str()), ("a.rs", ""));
    }

    /// Board 5: a completed turn ends with the files it changed, each once,
    /// and what can be done about them, until they are undone.
    #[test]
    fn a_completed_turn_lists_the_files_it_changed_and_what_to_do_about_them() {
        let mut test = tool("t", WireToolKind::Command, Some(WireToolStatus::Succeeded));
        if let WireEntry::Tool(call) = &mut test {
            call.tests = Some(WireTestRun {
                passed: 6,
                failed: 0,
            });
        }
        let entries = vec![
            edit("a", "src/a.rs", 3, 1),
            test,
            edit("b", "src/a.rs", 2, 0),
            edit("c", "b.rs", 1, 0),
        ];
        let completed = || header(1, Some("x"), Some(WireTurnOutcome::Completed));
        let model = shown(vec![turn(completed(), entries.clone())], None);
        let actions = Actions {
            repository: true,
            open_pull_request: true,
            ..Actions::NONE
        };
        let rows = model.rows(0, None, &actions);
        let Some(Row::Summary(summary)) = rows.get(rows.len() - 2) else {
            panic!("no summary: {rows:?}");
        };
        assert_eq!(summary.title, "2 files changed");
        assert_eq!(summary.tests, Some(("6 tests passed".into(), true)));
        let files: Vec<_> = summary
            .files
            .iter()
            .map(|file| (file.path.as_str(), file.added, file.removed))
            .collect();
        assert_eq!(files, [("src/a.rs", 5, 1), ("b.rs", 1, 0)]);
        let offered = |rows: Vec<Row>| match rows.last() {
            Some(Row::Actions(actions)) => Some(actions.clone()),
            _ => None,
        };
        let last = offered(rows).unwrap();
        assert!(last.changed && last.open_pull_request && last.reply.is_none());
        // With no repository there is nothing to review, commit or undo.
        assert_eq!(offered(model.rows(0, None, &Actions::NONE)), None);
        let mut undone = entries;
        undone.push(WireEntry::Git(WireGitRun {
            started_at_ms: 0,
            action: WireGitAction::UndoTurn { turn: 1 },
            steps: vec![WireGitStep::TurnUndone { files: 2 }],
            outcome: WireGitRunState::Succeeded,
        }));
        let model = shown(vec![turn(completed(), undone)], None);
        let rows = model.rows(0, None, &actions);
        // The undo came after the turn, so it is said after what it changed.
        assert!(matches!(
            &rows[rows.len() - 2..],
            [Row::Summary(_), Row::Tool(row)] if row.verb == "Undone"
        ));
    }

    /// Board 12: a call that waits for an answer is its card, where it was
    /// asked, and no running row beside it.
    #[test]
    fn a_call_that_waits_for_an_answer_is_its_card_in_the_conversation() {
        let waiting = WireEntry::Approval {
            asked_by: None,
            request_id: "r1".into(),
            tool: "Bash".into(),
            subject: "cargo test".into(),
            tool_call: Some("t".into()),
            request: WireRequestKind::Tool,
            outcome: None,
        };
        let model = shown(
            vec![turn(
                header(1, Some("x"), None),
                vec![tool("t", WireToolKind::Command, None), waiting],
            )],
            None,
        );
        let card = ApprovalCard {
            request_id: "r1".into(),
            tool: "Bash".into(),
            subject: "cargo test".into(),
            detail: None,
            always: None,
            answering: false,
            keys: true,
            asker: None,
            threads: Vec::new(),
            more: None,
        };
        let rows = model.rows(
            0,
            None,
            &Actions {
                approvals: std::slice::from_ref(&card),
                ..Actions::NONE
            },
        );
        assert_eq!(rows[2..], [Row::Approval(card)]);
        // Answered, but the thread's row is not here yet: a plain row.
        let rows = model.rows(0, None, &Actions::NONE);
        assert!(matches!(&rows[2..], [Row::Tool(_)]));
    }

    /// Threads the user did not allow were not created, whatever `claude`
    /// makes of the answer it got.
    #[test]
    fn a_call_for_threads_the_user_denied_says_so() {
        let mut call = tool("a", WireToolKind::Threads, Some(WireToolStatus::Failed));
        if let WireEntry::Tool(call) = &mut call {
            call.target = "Greeting, Farewell".into();
            call.output = Some("The user did not allow it".into());
        }
        let denied = WireEntry::Approval {
            asked_by: None,
            request_id: "r".into(),
            tool: "create_threads".into(),
            subject: "Greeting, Farewell".into(),
            tool_call: Some("a".into()),
            request: WireRequestKind::Threads {
                threads: Vec::new(),
            },
            outcome: Some(WireApprovalOutcome::Denied),
        };
        let model = shown(
            vec![turn(header(1, Some("x"), None), vec![call, denied])],
            None,
        );
        let rows = model.rows(0, None, &Actions::NONE).split_off(2);
        let [Row::Tool(row)] = &rows[..] else {
            panic!("{rows:?}")
        };
        assert_eq!(
            (row.state, row.verb.as_str(), row.meta.clone()),
            (
                ToolState::Denied,
                "Denied",
                Some(("by you".to_owned(), None))
            )
        );
    }

    /// The threads a call created are linked under it as they are called
    /// now; one that is gone is not, and a call that created none shows
    /// what it was told.
    #[test]
    fn a_call_links_the_threads_it_created() {
        let call = |id: &str, status| {
            let mut entry = tool(id, WireToolKind::Threads, Some(status));
            if let WireEntry::Tool(call) = &mut entry {
                call.target = "Greeting, Farewell".into();
                call.output = Some("what claude was told".into());
            }
            entry
        };
        let thread = |call: &str, id: u64, title: &str| CreatedThread {
            tool_call: call.into(),
            thread_id: ThreadId::new(id),
            title: title.into(),
        };
        let model = shown(
            vec![turn(
                header(1, Some("x"), None),
                vec![
                    call("a", WireToolStatus::Succeeded),
                    call("b", WireToolStatus::Failed),
                ],
            )],
            None,
        );
        let created = [thread("a", 7, "Greeting"), thread("a", 8, "Renamed")];
        let rows = |created: &[CreatedThread]| {
            let actions = Actions {
                created,
                ..Actions::NONE
            };
            model.rows(0, None, &actions).split_off(2)
        };
        let all = rows(&created);
        assert!(matches!(&all[0], Row::Tool(row)
            if (row.verb.as_str(), row.target.as_str(), row.opens) == ("Created", "2 threads", false)));
        assert_eq!(
            all[1..3],
            created.clone().map(Row::Created),
            "the threads, then the call that failed"
        );
        assert!(matches!(&all[3], Row::Tool(row)
            if row.verb == "Creating" && row.target == "Greeting, Farewell" && row.opens && row.open));
        assert!(matches!(&all[4], Row::Output { text, .. } if text == "what claude was told"));

        let one = rows(&created[1..]);
        assert!(matches!(&one[0], Row::Tool(row) if row.target == "1 thread"));
        assert_eq!(one[1], Row::Created(created[1].clone()));
    }

    /// Boards 8 and 14: a call says what came of it, how long it has run,
    /// or that its turn ended first.
    #[test]
    fn a_calls_row_says_what_came_of_it() {
        let meta = |running: bool, change: fn(&mut WireToolCall)| {
            let mut entry = tool("t", WireToolKind::Command, None);
            if let WireEntry::Tool(call) = &mut entry {
                change(call);
            }
            let ended = (!running).then_some(WireTurnOutcome::Interrupted { by_user: false });
            let model = shown(vec![turn(header(1, Some("x"), ended), vec![entry])], None);
            match model.rows(34_000, None, &Actions::NONE).remove(2) {
                Row::Tool(row) => row.meta,
                other => panic!("no tool row: {other:?}"),
            }
        };
        let said = |text: &str, tone| Some((text.to_owned(), tone));
        assert_eq!(
            meta(true, |call| call.started_at_ms = Some(14_000)),
            said("20s", Some(Tone::Accent))
        );
        assert_eq!(meta(false, |_| {}), said("no result", None));
        assert_eq!(
            meta(true, |call| {
                call.status = Some(WireToolStatus::Succeeded);
                call.detail = Some("64 lines".into());
            }),
            said("64 lines", None)
        );
        assert_eq!(
            meta(true, |call| {
                call.status = Some(WireToolStatus::Failed);
                call.detail = Some("exit code 1".into());
            }),
            said("exit code 1", Some(Tone::Error))
        );
    }

    #[test]
    fn a_running_turn_says_how_long_it_has_worked_or_what_it_waits_for() {
        let model = shown(vec![turn(header(1, Some("x"), None), vec![])], None);
        assert_eq!(
            model.rows(34_000, None, &Actions::NONE)[1],
            Row::AgentHeader {
                meta: "Working · 24s".into(),
                tone: Some(Tone::Accent),
                working: true,
                model: None,
            }
        );
        assert_eq!(
            model.rows(
                34_000,
                Some(("Needs approval", Tone::Warning)),
                &Actions::NONE
            )[1],
            Row::AgentHeader {
                meta: "Needs approval · 24s".into(),
                tone: Some(Tone::Warning),
                working: false,
                model: None,
            }
        );
    }

    #[test]
    fn what_streams_follows_the_last_turn_until_its_entry_comes() {
        let mut model = shown(vec![turn(header(1, Some("x"), None), vec![])], None);
        let streaming = |text: &str| WireStreaming {
            thinking: false,
            text: text.into(),
        };
        model.streaming(THREAD, 1, Some(streaming("Hel")));
        assert_eq!(
            model.rows(10_000, None, &Actions::NONE).last(),
            Some(&Row::Streaming { text: "Hel".into() })
        );
        model.changed(
            THREAD,
            11,
            TranscriptChange {
                turn: header(1, Some("x"), None),
                entry: Some(WireEntryAt {
                    index: 0,
                    entry: WireEntry::Text {
                        text: "Hello".into(),
                    },
                }),
            },
        );
        assert_eq!(
            model.rows(10_000, None, &Actions::NONE).last(),
            Some(&Row::Text {
                text: "Hello".into()
            })
        );
    }

    #[test]
    fn what_streamed_goes_when_its_turn_ends_without_an_entry() {
        let mut model = shown(vec![turn(header(1, Some("x"), None), vec![])], None);
        model.streaming(
            THREAD,
            1,
            Some(WireStreaming {
                thinking: false,
                text: "Half a rep".into(),
            }),
        );
        model.changed(
            THREAD,
            11,
            TranscriptChange {
                turn: header(
                    1,
                    Some("x"),
                    Some(WireTurnOutcome::Interrupted { by_user: true }),
                ),
                entry: None,
            },
        );
        assert!(
            !model
                .rows(0, None, &Actions::NONE)
                .iter()
                .any(|row| matches!(row, Row::Streaming { .. }))
        );
    }

    #[test]
    fn a_change_no_newer_than_the_page_is_ignored_and_a_new_turn_is_added() {
        let mut model = shown(vec![turn(header(1, Some("x"), None), vec![])], None);
        let text = |text: &str| WireEntryAt {
            index: 0,
            entry: WireEntry::Text { text: text.into() },
        };
        let change = |turn, entry| TranscriptChange {
            turn: header(turn, Some("y"), None),
            entry: Some(entry),
        };
        model.changed(THREAD, 10, change(1, text("stale")));
        assert!(model.turns[0].entries.is_empty());
        model.changed(THREAD, 12, change(2, text("second")));
        assert_eq!(model.turns.len(), 2);
        assert_eq!(model.turns[1].entries.len(), 1);
    }

    #[test]
    fn earlier_turns_are_asked_for_once_and_go_first() {
        let mut model = shown(
            vec![turn(
                header(5, Some("five"), Some(WireTurnOutcome::Completed)),
                vec![],
            )],
            Some(40),
        );
        assert_eq!(model.rows(0, None, &Actions::NONE)[0], Row::LoadingEarlier);
        assert_eq!(model.read_earlier(), Some((THREAD, 40)));
        assert_eq!(model.read_earlier(), None);
        model.page(
            THREAD,
            Some(40),
            50,
            vec![turn(
                header(4, Some("four"), Some(WireTurnOutcome::Completed)),
                vec![],
            )],
            None,
        );
        let rows = model.rows(0, None, &Actions::NONE);
        assert_eq!(
            rows[0],
            Row::User {
                chips: Vec::new(),
                text: "four".into()
            }
        );
        assert!(!rows.contains(&Row::LoadingEarlier));
    }

    #[test]
    fn how_a_turn_ended_follows_its_entries() {
        let ended = |outcome| {
            shown(
                vec![turn(header(1, Some("x"), Some(outcome)), vec![])],
                None,
            )
            .rows(0, None, &Actions::NONE)
            .last()
            .cloned()
            .unwrap()
        };
        assert_eq!(
            ended(WireTurnOutcome::Interrupted { by_user: true }),
            Row::Marker {
                text: "Stopped by you · 00:01".into()
            }
        );
        assert!(matches!(
            ended(WireTurnOutcome::Interrupted { by_user: false }),
            Row::Notice { tone: None, title, .. } if title.contains("oneiricd stopped")
        ));
        assert_eq!(
            ended(WireTurnOutcome::Failed {
                message: "claude exited during the turn".into(),
                details: vec!["socket hang up".into()],
            }),
            Row::Notice {
                copy: Some("claude exited during the turn\nsocket hang up".into()),
                tone: Some(Tone::Error),
                title: "Claude stopped with an error".into(),
                detail: "claude exited during the turn".into(),
                lines: vec!["socket hang up".into()],
                lines_label: Some(STDERR_LABEL.into()),
                menu: None,
                retry: None,
            }
        );
    }

    /// A failed turn, or one a restart cut off, has Retry while the
    /// thread's row lists it; the button waits while its retry is sent.
    #[test]
    fn a_turn_the_row_lists_has_retry_on_its_ending() {
        let model = shown(
            vec![
                turn(
                    header(
                        1,
                        Some("x"),
                        Some(WireTurnOutcome::Failed {
                            message: "boom".into(),
                            details: vec![],
                        }),
                    ),
                    vec![],
                ),
                turn(
                    header(
                        2,
                        Some("y"),
                        Some(WireTurnOutcome::Interrupted { by_user: false }),
                    ),
                    vec![],
                ),
            ],
            None,
        );
        let retry_of = |rows: Vec<Row>| -> Vec<(String, Option<RetryButton>)> {
            rows.into_iter()
                .filter_map(|row| match row {
                    Row::Notice { detail, retry, .. } => Some((detail, retry)),
                    _ => None,
                })
                .collect()
        };
        let none = retry_of(model.rows(0, None, &Actions::NONE));
        assert_eq!(none[0].1, None);
        assert_eq!(
            none[1].0,
            "Claude didn’t finish. Changes made before are kept. Send a message to go on."
        );
        let offered = retry_of(model.rows(
            0,
            None,
            &Actions {
                retry_turns: &[1, 2],
                retrying: &[2],
                ..Actions::NONE
            },
        ));
        assert_eq!(
            offered,
            [
                (
                    "boom".to_owned(),
                    Some(RetryButton {
                        turn: 1,
                        waiting: false
                    })
                ),
                (
                    "Claude didn’t finish. Changes made before are kept. Retry sends your message again, or send a new one."
                        .to_owned(),
                    Some(RetryButton {
                        turn: 2,
                        waiting: true
                    })
                ),
            ]
        );
    }

    #[test]
    fn a_wait_for_a_usage_limit_offers_the_threads_auto_resume() {
        let wait = WireEntry::UsageLimitWait {
            resets_at_ms: Some(2 * 60 * 60_000),
            over: false,
        };
        let model = shown(vec![turn(header(1, Some("x"), None), vec![wait])], None);
        let notice = model
            .rows(0, None, &Actions::NONE)
            .into_iter()
            .find(|row| matches!(row, Row::Notice { .. }))
            .unwrap();
        assert!(
            matches!(
                &notice,
                Row::Notice { title, detail, menu: Some(NoticeMenu::AutoResume), .. }
                    if title == "Waiting for your usage limit to reset"
                        && detail == "Resets at 02:00, in 2h 0m. Claude goes on by itself then."
            ),
            "{notice:?}"
        );
        // A turn the limit stopped offers nothing: nothing waits.
        let limited = shown(
            vec![turn(
                header(
                    1,
                    Some("x"),
                    Some(WireTurnOutcome::UsageLimited {
                        resets_at_ms: None,
                        message: None,
                    }),
                ),
                vec![],
            )],
            None,
        );
        assert!(matches!(
            limited.rows(0, None, &Actions::NONE).last(),
            Some(Row::Notice { menu: None, .. })
        ));
    }

    #[test]
    fn a_turn_claude_began_after_a_background_task_says_so() {
        let model = shown(
            vec![turn(
                header(2, None, Some(WireTurnOutcome::Completed)),
                vec![WireEntry::TaskEnded {
                    description: Some("Count project files".into()),
                    status: WireTaskStatus::Completed,
                    summary: None,
                }],
            )],
            None,
        );
        let rows = model.rows(0, None, &Actions::NONE);
        assert_eq!(
            rows[0],
            Row::Marker {
                text: "Count project files finished · Claude went on by itself".into()
            }
        );
        assert!(matches!(rows[1], Row::AgentHeader { .. }));
        assert_eq!(rows.len(), 2);
    }

    #[test]
    fn a_thought_with_no_text_does_not_open() {
        let mut model = shown(
            vec![turn(
                header(1, Some("x"), Some(WireTurnOutcome::Completed)),
                vec![WireEntry::Thinking {
                    text: None,
                    duration_ms: Some(8_000),
                }],
            )],
            None,
        );
        model.toggle(Key { turn: 1, index: 0 });
        assert_eq!(
            model.rows(0, None, &Actions::NONE)[2],
            Row::Thinking {
                key: Key { turn: 1, index: 0 },
                label: "Thought for 8s".into(),
                text: None,
                open: false,
            }
        );
    }

    #[test]
    fn showing_another_thread_forgets_the_last_one() {
        let mut model = shown(vec![turn(header(1, Some("x"), None), vec![])], None);
        model.show(Some(ThreadId::new(2)));
        assert!(!model.loaded());
        assert!(model.rows(0, None, &Actions::NONE).is_empty());
        // A late page for the old thread is dropped.
        model.page(
            THREAD,
            None,
            3,
            vec![turn(header(1, Some("x"), None), vec![])],
            None,
        );
        assert!(!model.loaded());
    }

    #[test]
    fn a_splice_keeps_the_rows_that_did_not_change() {
        let text = |t: &str| Row::Text { text: t.into() };
        let old = [Row::LoadingEarlier, text("a"), text("b")];
        // An earlier page: rows added after the loading row.
        let new = [
            Row::LoadingEarlier,
            text("y"),
            text("z"),
            text("a"),
            text("b"),
        ];
        let splice = Splice::between(&old, &new);
        assert_eq!(
            splice,
            Splice {
                start: 1,
                old_end: 1,
                new_count: 2
            }
        );
        assert_eq!(splice.moved(), 2);
        // A row changed at the end, and one added.
        let new = [Row::LoadingEarlier, text("a"), text("B"), text("c")];
        assert_eq!(
            Splice::between(&old, &new),
            Splice {
                start: 2,
                old_end: 3,
                new_count: 2
            }
        );
        assert_eq!(
            Splice::between(&old, &old),
            Splice {
                start: 3,
                old_end: 3,
                new_count: 0
            }
        );
    }

    #[test]
    fn a_day_divider_goes_where_a_turn_starts_on_another_local_day() {
        const DAY: u64 = 86_400_000;
        // 2026-12-19 14:00 UTC, and the turns a day and a moment before.
        let now = 1_797_688_800_000;
        let at = |turn: u64, started: u64| WireTurn {
            header: WireTurnHeader {
                started_at_ms: started,
                ..header(turn, Some("x"), Some(WireTurnOutcome::Completed))
            },
            entries: vec![],
        };
        let mut model = shown(
            vec![
                at(1, now - DAY - 3_600_000),
                at(2, now - DAY),
                at(3, now - 60_000),
            ],
            None,
        );
        let days = |model: &TranscriptModel| {
            model
                .rows(now, None, &Actions::NONE)
                .into_iter()
                .filter_map(|row| match row {
                    Row::Day { label } => Some(label),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        // In UTC turns 1 and 2 are on the 18th, turn 3 today.
        assert_eq!(days(&model), ["Today"]);
        // Ten hours behind, the same.
        model.set_utc_offset(-10 * 3_600_000);
        assert_eq!(days(&model), ["Today"]);
        // Ten and a half hours ahead, turn 1 starts at 23:30 on the 18th,
        // turn 2 at 00:30 on the 19th, and turn 3 on the 20th, today.
        model.set_utc_offset(37_800_000);
        assert_eq!(days(&model), ["Yesterday", "Today"]);
    }

    #[test]
    fn a_day_is_named_as_the_design_names_it() {
        // 2026-12-19 is a Saturday, day 20806 since the epoch.
        let today = 20_806;
        assert_eq!(day_label(today, today), "Today");
        assert_eq!(day_label(today - 1, today), "Yesterday");
        assert_eq!(day_label(today - 5, today), "Mon 14 Dec");
        assert_eq!(day_label(today - 365, today), "Fri 19 Dec 2025");
        assert_eq!(civil(0), (1970, 1, 1));
    }

    #[test]
    fn a_time_is_the_local_time_of_day_after_its_day_unless_today() {
        // 2026-12-19 14:00 UTC.
        let now = 1_797_688_800_000;
        assert_eq!(time_label(now, now, 0), "14:00");
        assert_eq!(time_label(now, now, 5_400_000), "15:30");
        assert_eq!(time_label(now - 86_400_000, now, 0), "Yesterday 14:00");
        // Nine in the morning, ten hours behind, is still the day before.
        let morning = now - 5 * 3_600_000;
        assert_eq!(time_label(morning, now, 0), "09:00");
        assert_eq!(time_label(morning, now, -10 * 3_600_000), "Yesterday 23:00");
    }

    #[test]
    fn durations_read_as_the_design_has_them() {
        assert_eq!(elapsed(46_000), "46s");
        assert_eq!(elapsed(108_000), "1m 48s");
        assert_eq!(elapsed(8_040_000), "2h 14m");
    }
}
