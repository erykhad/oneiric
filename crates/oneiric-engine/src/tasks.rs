//! Threads' tasks, for a client's subagents pane (ADR 0011): each
//! thread's subagents, background commands and workflows as they stand, and a
//! subagent's own conversation, with each change as its events are
//! committed.
//!
//! The index of every thread's tasks is folded with the projection, from
//! the whole log at start, and remembers where each task started in the
//! log, so a subagent's conversation is read forwards from there. Every
//! task still running at start is lost: none outlives the daemon. A
//! running subagent's conversation is kept folded, to say which entry
//! each of its items changed; it is dropped when its task ends.

use std::collections::HashMap;

use oneiric_core::{
    Changed, Entry, Event, ItemKind, SubagentTranscript, Task, TaskKind, TaskState, ThreadId,
    ThreadTasks,
};
use oneiric_store::{Store, StoreError};
use tokio::sync::broadcast;

/// Events read from the store at once while reading a subagent.
const READ_BATCH: usize = 500;

/// A thread's tasks, in the order they started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskList {
    pub thread_id: ThreadId,
    /// The log's last event when the list was read: a change with a
    /// higher `seq` is newer than the list.
    pub seq: u64,
    pub tasks: Vec<Task>,
}

/// A subagent's conversation as it is now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentPage {
    pub thread_id: ThreadId,
    /// As [`TaskList::seq`].
    pub seq: u64,
    pub task: Task,
    pub entries: Vec<Entry>,
}

/// One committed event's change to a thread's tasks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskChange {
    /// A task as it now is (new, or changed).
    Task {
        thread_id: ThreadId,
        seq: u64,
        task: Task,
    },
    /// An entry of a subagent's conversation, added or changed, at its
    /// index.
    Entry {
        thread_id: ThreadId,
        seq: u64,
        task_id: String,
        index: usize,
        entry: Entry,
    },
}

impl TaskChange {
    pub fn thread_id(&self) -> ThreadId {
        match self {
            Self::Task { thread_id, .. } | Self::Entry { thread_id, .. } => *thread_id,
        }
    }

    pub fn seq(&self) -> u64 {
        match self {
            Self::Task { seq, .. } | Self::Entry { seq, .. } => *seq,
        }
    }
}

/// One thread's tasks, and where each started in the log.
#[derive(Debug, Default)]
struct Indexed {
    tasks: ThreadTasks,
    /// Each task's id, and the `seq` of the event that started it.
    starts: HashMap<String, u64>,
}

/// Every thread's tasks, the running subagents' conversations, and where
/// their changes are published.
pub(crate) struct Tasks {
    threads: HashMap<ThreadId, Indexed>,
    /// Running subagents' conversations, by thread and task id.
    live: HashMap<(ThreadId, String), SubagentTranscript>,
    changes: broadcast::Sender<TaskChange>,
}

impl Tasks {
    pub(crate) fn new(changes: broadcast::Sender<TaskChange>) -> Self {
        Self {
            threads: HashMap::new(),
            live: HashMap::new(),
            changes,
        }
    }

    /// Fold the event at `seq` into its thread's tasks; returns the
    /// thread and the tasks it changed.
    fn index(&mut self, seq: u64, event: &Event) -> Option<(ThreadId, Vec<usize>)> {
        let oneiric_core::Subject::Thread(thread_id) = event.subject() else {
            return None;
        };
        if matches!(event, Event::ThreadDeleted { .. }) {
            self.threads.remove(&thread_id);
            self.live.retain(|(thread, _), _| *thread != thread_id);
            return None;
        }
        let indexed = self.threads.entry(thread_id).or_default();
        let changed = indexed.tasks.apply(event);
        // A task that cannot be running any more is no longer followed:
        // should its subagent go on after all, it is read again.
        for index in &changed {
            if let Some(task) = indexed.tasks.tasks().get(*index)
                && task.state == TaskState::Lost
            {
                self.live.remove(&(thread_id, task.task_id.clone()));
            }
        }
        if let Event::TranscriptRecorded { item, .. } = event
            && item.parent.is_none()
            && let ItemKind::TaskStarted(started) = &item.kind
        {
            indexed.starts.entry(started.task_id.clone()).or_insert(seq);
        }
        Some((thread_id, changed))
    }

    /// The event at `seq`, read from the log at start: index it, and
    /// publish nothing.
    pub(crate) fn learn(&mut self, seq: u64, event: &Event) {
        self.index(seq, event);
    }

    /// The whole log has been read: every task still running died with
    /// the daemon that ran it.
    pub(crate) fn loaded(&mut self) {
        for indexed in self.threads.values_mut() {
            indexed.tasks.lose_running();
        }
    }

    /// The event at `seq` was committed (and is in `store`): index it and
    /// publish the tasks it changed and the subagent entry, if any.
    pub(crate) fn committed(&mut self, store: &Store, seq: u64, event: &Event) {
        let Some((thread_id, changed)) = self.index(seq, event) else {
            return;
        };
        if let Some((task_id, index, entry)) = self.follow_subagent(store, thread_id, seq, event) {
            // No subscribers is fine: a client reads the subagent when it
            // opens it.
            let _ = self.changes.send(TaskChange::Entry {
                thread_id,
                seq,
                task_id,
                index,
                entry,
            });
        }
        let Some(indexed) = self.threads.get(&thread_id) else {
            return;
        };
        for index in changed {
            if let Some(task) = indexed.tasks.tasks().get(index) {
                let _ = self.changes.send(TaskChange::Task {
                    thread_id,
                    seq,
                    task: task.clone(),
                });
            }
        }
    }

    /// Fold `event` into the running subagent it belongs to, if any;
    /// returns its task, and the entry it added or changed.
    fn follow_subagent(
        &mut self,
        store: &Store,
        thread_id: ThreadId,
        seq: u64,
        event: &Event,
    ) -> Option<(String, usize, Entry)> {
        let Event::TranscriptRecorded { item, .. } = event else {
            return None;
        };
        let indexed = self.threads.get(&thread_id)?;
        let (task, ended) = match (&item.parent, &item.kind) {
            (Some(parent), _) => (indexed.tasks.by_tool(parent)?, false),
            (None, ItemKind::TaskStarted(started)) => {
                let task = indexed.tasks.get(&started.task_id)?;
                if let (TaskKind::Subagent, Some(tool_id)) = (&task.kind, &task.tool_id) {
                    self.live.insert(
                        (thread_id, task.task_id.clone()),
                        SubagentTranscript::new(task.task_id.clone(), tool_id.clone()),
                    );
                }
                return None;
            }
            (None, ItemKind::TaskEnded(ended)) => (indexed.tasks.get(&ended.task_id)?, true),
            _ => return None,
        };
        if task.kind != TaskKind::Subagent {
            return None;
        }
        // Only a running subagent is kept followed; an item that comes
        // after its task ended (or was lost) is folded and published, and
        // its conversation is read again for the next.
        let keep = !ended && task.state == TaskState::Running;
        let key = (thread_id, task.task_id.clone());
        let subagent = match self.live.remove(&key) {
            Some(subagent) => subagent,
            // One this engine has not followed: read it up to this event.
            None => {
                let start = *indexed.starts.get(&task.task_id)?;
                match read_subagent(store, thread_id, task, start, Some(seq)) {
                    Ok(subagent) => subagent?,
                    Err(error) => {
                        tracing::warn!(%error, thread = %thread_id, "could not read a subagent");
                        return None;
                    }
                }
            }
        };
        let mut subagent = subagent;
        let changed = subagent.apply(event);
        let found = match changed {
            Changed::Entry(index) => subagent
                .entries
                .get(index)
                .map(|entry| (subagent.task_id.clone(), index, entry.clone())),
            Changed::Nothing | Changed::Turn => None,
        };
        if keep {
            self.live.insert(key, subagent);
        }
        found
    }

    /// The threads with a task running: a background command goes on
    /// after the turn that started it.
    pub(crate) fn running(&self) -> impl Iterator<Item = ThreadId> {
        self.threads
            .iter()
            .filter(|(_, indexed)| {
                let mut tasks = indexed.tasks.tasks().iter();
                tasks.any(|task| task.state == TaskState::Running)
            })
            .map(|(thread_id, _)| *thread_id)
    }

    /// `thread_id`'s tasks, as of the log's event `seq`.
    pub(crate) fn list(&self, thread_id: ThreadId, seq: u64) -> TaskList {
        TaskList {
            thread_id,
            seq,
            tasks: self
                .threads
                .get(&thread_id)
                .map(|indexed| indexed.tasks.tasks().to_vec())
                .unwrap_or_default(),
        }
    }

    /// Subagent `task_id` of `thread_id`'s conversation, read from the
    /// store; `None` if the thread has no such task. A command
    /// or a workflow has none: its page has no entries.
    pub(crate) fn subagent(
        &self,
        store: &Store,
        thread_id: ThreadId,
        task_id: &str,
    ) -> Result<Option<SubagentPage>, StoreError> {
        let seq = store.latest_seq()?;
        let Some(indexed) = self.threads.get(&thread_id) else {
            return Ok(None);
        };
        let Some(task) = indexed.tasks.get(task_id) else {
            return Ok(None);
        };
        let entries = match (&task.kind, indexed.starts.get(task_id)) {
            (TaskKind::Subagent, Some(start)) => {
                read_subagent(store, thread_id, task, *start, None)?
                    .map(|subagent| subagent.entries)
                    .unwrap_or_default()
            }
            _ => Vec::new(),
        };
        Ok(Some(SubagentPage {
            thread_id,
            seq,
            task: task.clone(),
            entries,
        }))
    }
}

/// `task`'s subagent's conversation, folded from the thread's events from
/// where it started (`start`) until its task ended, or the log's end, or
/// (with `before`) just before that event. `None` for a task with no tool
/// call to find its items by.
fn read_subagent(
    store: &Store,
    thread_id: ThreadId,
    task: &Task,
    start: u64,
    before: Option<u64>,
) -> Result<Option<SubagentTranscript>, StoreError> {
    let Some(tool_id) = &task.tool_id else {
        return Ok(None);
    };
    let mut subagent = SubagentTranscript::new(task.task_id.clone(), tool_id.clone());
    // Its items come after its start; its tool call came just before.
    let mut after = start.saturating_sub(1);
    loop {
        let batch = store.thread_events_after(thread_id, after, READ_BATCH)?;
        let Some(last) = batch.last() else {
            return Ok(Some(subagent));
        };
        after = last.seq;
        for stored in &batch {
            if before.is_some_and(|before| stored.seq >= before) {
                return Ok(Some(subagent));
            }
            subagent.apply(&stored.event);
            if matches!(&stored.event, Event::TranscriptRecorded { item, .. }
                if item.parent.is_none()
                    && matches!(&item.kind, ItemKind::TaskEnded(ended) if ended.task_id == task.task_id))
            {
                return Ok(Some(subagent));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use oneiric_core::{
        TaskEnded, TaskStarted, TaskStatus, Timestamp, ToolCall, ToolKind, TranscriptItem,
    };

    use super::*;

    const THREAD: ThreadId = ThreadId::new(1);

    fn at(ms: u64) -> Timestamp {
        Timestamp::from_millis(ms)
    }

    fn recorded(parent: Option<&str>, kind: ItemKind) -> Event {
        Event::TranscriptRecorded {
            thread_id: THREAD,
            turn: 1,
            item: TranscriptItem {
                parent: parent.map(str::to_owned),
                model: None,
                kind,
            },
        }
    }

    fn task_started(kind: TaskKind) -> Event {
        recorded(
            None,
            ItemKind::TaskStarted(TaskStarted {
                task_id: "k1".into(),
                tool_id: Some("t1".into()),
                description: "Count project files".into(),
                kind,
                background: true,
                agent_type: None,
                prompt: Some("Count them".into()),
                started_at: Some(at(5)),
            }),
        )
    }

    fn task_ended(summary: &str) -> Event {
        recorded(
            None,
            ItemKind::TaskEnded(TaskEnded {
                task_id: "k1".into(),
                status: TaskStatus::Completed,
                summary: Some(summary.into()),
                tokens: None,
                duration_ms: None,
                ended_at: Some(at(9)),
            }),
        )
    }

    fn inner_text(text: &str) -> Event {
        recorded(Some("t1"), ItemKind::Text { text: text.into() })
    }

    fn inner_call() -> Event {
        recorded(
            Some("t1"),
            ItemKind::ToolCall(ToolCall {
                started_at: None,
                id: "s1".into(),
                tool: "Glob".into(),
                kind: ToolKind::Search,
                target: "**/*".into(),
                change: None,
            }),
        )
    }

    fn store_with(events: &[Event]) -> Store {
        let mut store = Store::open_in_memory().unwrap();
        let mut all = vec![
            Event::ThreadCreated {
                thread_id: THREAD,
                project_id: None,
                title: "t".into(),
                created_at: at(0),
                created_by: None,
            },
            Event::TurnStarted {
                attachments: Vec::new(),
                thread_id: THREAD,
                turn: 1,
                text: Some("count".into()),
                started_at: at(1),
            },
        ];
        all.extend_from_slice(events);
        store.append(at(1), &all).unwrap();
        store
    }

    fn learned(store: &Store) -> Tasks {
        let mut tasks = Tasks::new(broadcast::channel(16).0);
        for stored in store.thread_events_after(THREAD, 0, 100).unwrap() {
            tasks.learn(stored.seq, &stored.event);
        }
        tasks
    }

    #[test]
    fn a_subagents_conversation_is_read_from_where_it_started_to_its_end() {
        let store = store_with(&[
            inner_text("before it started"),
            task_started(TaskKind::Subagent),
            inner_call(),
            inner_text("2"),
            task_ended("2"),
            inner_text("after it ended"),
        ]);
        let tasks = learned(&store);
        let page = tasks.subagent(&store, THREAD, "k1").unwrap().unwrap();
        assert_eq!(page.task.prompt.as_deref(), Some("Count them"));
        assert_eq!(page.entries.len(), 2);
        assert_eq!(page.entries[1], Entry::Text { text: "2".into() });
        assert!(tasks.subagent(&store, THREAD, "k9").unwrap().is_none());
        assert_eq!(tasks.list(THREAD, 7).tasks.len(), 1);
    }

    #[test]
    fn a_workflow_has_no_conversation() {
        let mut store = store_with(&[]);
        let mut tasks = Tasks::new(broadcast::channel(16).0);
        let started = task_started(TaskKind::Workflow {
            name: Some("red-blue".into()),
        });
        for event in [started, inner_text("red"), task_ended("done")] {
            let seq = store.append(at(5), std::slice::from_ref(&event)).unwrap()[0];
            tasks.committed(&store, seq, &event);
        }
        assert!(tasks.live.is_empty());
        let page = tasks.subagent(&store, THREAD, "k1").unwrap().unwrap();
        assert_eq!(page.task.state, TaskState::Ended(TaskStatus::Completed));
        assert!(page.entries.is_empty());
    }

    #[test]
    fn a_task_running_when_the_log_was_read_is_lost() {
        let store = store_with(&[task_started(TaskKind::Command)]);
        let mut tasks = learned(&store);
        assert_eq!(tasks.list(THREAD, 0).tasks[0].state, TaskState::Running);
        assert_eq!(tasks.running().collect::<Vec<_>>(), [THREAD]);
        tasks.loaded();
        assert_eq!(tasks.list(THREAD, 0).tasks[0].state, TaskState::Lost);
        assert_eq!(tasks.running().count(), 0);
    }

    #[test]
    fn each_committed_item_publishes_its_task_and_its_subagents_entry() {
        let mut store = store_with(&[]);
        let (sender, mut changes) = broadcast::channel(16);
        let mut tasks = Tasks::new(sender);
        let mut commit = |store: &mut Store, event: Event| {
            let seq = store.append(at(5), std::slice::from_ref(&event)).unwrap()[0];
            tasks.committed(store, seq, &event);
        };
        commit(&mut store, task_started(TaskKind::Subagent));
        commit(&mut store, inner_call());
        commit(&mut store, task_ended("2"));
        let received: Vec<_> = std::iter::from_fn(|| changes.try_recv().ok()).collect();
        let kinds: Vec<_> = received
            .iter()
            .map(|change| match change {
                TaskChange::Task { task, .. } => format!("task {}", task.tool_uses),
                TaskChange::Entry { index, .. } => format!("entry {index}"),
            })
            .collect();
        // Its start; its tool call (an entry, and a tool use); the summary
        // it reported (an entry), and its end.
        assert_eq!(kinds, ["task 0", "entry 0", "task 1", "entry 1", "task 1"]);
        // Ended: no longer followed.
        assert!(tasks.live.is_empty());
    }

    #[test]
    fn a_lost_subagent_is_no_longer_followed() {
        let mut store = store_with(&[]);
        let mut tasks = Tasks::new(broadcast::channel(16).0);
        let commit = |store: &mut Store, tasks: &mut Tasks, event: Event| {
            let seq = store.append(at(5), std::slice::from_ref(&event)).unwrap()[0];
            tasks.committed(store, seq, &event);
        };
        commit(&mut store, &mut tasks, task_started(TaskKind::Subagent));
        commit(&mut store, &mut tasks, inner_call());
        assert_eq!(tasks.live.len(), 1);
        commit(
            &mut store,
            &mut tasks,
            Event::TurnEnded {
                model: None,
                thread_id: THREAD,
                turn: 1,
                outcome: oneiric_core::TurnOutcome::Failed {
                    message: "claude exited".into(),
                },
                reply: None,
                usage: None,
                ended_at: at(9),
            },
        );
        assert!(tasks.live.is_empty());
        // An item that comes after all is still published, and not kept.
        let (sender, mut changes) = broadcast::channel(16);
        tasks.changes = sender;
        commit(&mut store, &mut tasks, inner_text("late"));
        assert!(matches!(
            changes.try_recv(),
            Ok(TaskChange::Entry { index: 1, .. })
        ));
        assert!(tasks.live.is_empty());
    }
}
