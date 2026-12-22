//! A thread's tasks (ADR 0011): the subagents, background commands and
//! workflows its turns started, each with how it stands, folded from the thread's
//! events for a client's subagents pane.
//!
//! A task's start and end are transcript items (`TaskStarted`,
//! `TaskEnded`); its subagent's own items are recorded under its tool
//! call (`parent`), so they count its tool calls and say what it is doing
//! now. A task outlives neither its provider process nor the daemon: one
//! still running when its process cannot be ([`ThreadTasks::lose_running`]
//! after a restart, or a turn that failed or that the daemon interrupted)
//! is [`TaskState::Lost`], until an end for it comes after all.

use crate::{Event, ItemKind, TaskKind, TaskStatus, Timestamp, ToolKind, TurnOutcome};

/// One task a thread's turn started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    /// The provider's id for it.
    pub task_id: String,
    /// The tool call that started it, if the provider said: a subagent's
    /// items are recorded under it.
    pub tool_id: Option<String>,
    /// The turn it started in.
    pub turn: u64,
    /// What it does, in the provider's words.
    pub description: String,
    pub kind: TaskKind,
    /// It runs in the background: its turn may end before it does.
    pub background: bool,
    /// A subagent's type (`general-purpose`).
    pub agent_type: Option<String>,
    /// The model a subagent runs, as the provider names it, once one of
    /// its pieces said.
    pub model: Option<String>,
    /// What the subagent was asked.
    pub prompt: Option<String>,
    pub started_at: Option<Timestamp>,
    pub state: TaskState,
    pub ended_at: Option<Timestamp>,
    /// How long it ran, as the provider said.
    pub duration_ms: Option<u64>,
    /// How many tokens a subagent used, as the provider said.
    pub tokens: Option<u64>,
    /// How many tool calls its subagent made.
    pub tool_uses: u32,
    /// Its subagent's latest tool call: what it is doing, while it runs.
    pub last_tool: Option<ToolUse>,
}

/// A subagent's tool call, as a task's line names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolUse {
    /// The tool, as the provider names it.
    pub tool: String,
    pub kind: ToolKind,
    /// What it acts on, in one line.
    pub target: String,
}

/// How a task stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskState {
    Running,
    /// The provider said it ended, and how.
    Ended(TaskStatus),
    /// It cannot be running any more (its provider process is gone), but
    /// the provider never said it ended.
    Lost,
}

/// A thread's tasks, in the order they started.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThreadTasks {
    tasks: Vec<Task>,
    /// The running turn was asked to stop: if it ends interrupted, it was
    /// the user, and its process lives on.
    stopping: bool,
}

impl ThreadTasks {
    /// Its tasks, in the order they started.
    pub fn tasks(&self) -> &[Task] {
        &self.tasks
    }

    /// Task `task_id`, if one of its turns started it.
    pub fn get(&self, task_id: &str) -> Option<&Task> {
        self.tasks.iter().find(|task| task.task_id == task_id)
    }

    /// The task started by tool call `tool_id`.
    pub fn by_tool(&self, tool_id: &str) -> Option<&Task> {
        self.tasks
            .iter()
            .rfind(|task| task.tool_id.as_deref() == Some(tool_id))
    }

    /// Fold one of the thread's events, in log order; returns the indexes
    /// of the tasks it changed.
    pub fn apply(&mut self, event: &Event) -> Vec<usize> {
        match event {
            Event::TranscriptRecorded { turn, item, .. } => match (&item.parent, &item.kind) {
                (None, ItemKind::TaskStarted(started)) => {
                    if self.position(&started.task_id).is_some() {
                        return Vec::new();
                    }
                    self.tasks.push(Task {
                        task_id: started.task_id.clone(),
                        tool_id: started.tool_id.clone(),
                        turn: *turn,
                        description: started.description.clone(),
                        kind: started.kind.clone(),
                        background: started.background,
                        agent_type: started.agent_type.clone(),
                        model: None,
                        prompt: started.prompt.clone(),
                        started_at: started.started_at,
                        state: TaskState::Running,
                        ended_at: None,
                        duration_ms: None,
                        tokens: None,
                        tool_uses: 0,
                        last_tool: None,
                    });
                    vec![self.tasks.len() - 1]
                }
                (None, ItemKind::TaskEnded(ended)) => {
                    let Some(index) = self.position(&ended.task_id) else {
                        return Vec::new();
                    };
                    let task = &mut self.tasks[index];
                    task.state = TaskState::Ended(ended.status);
                    task.ended_at = ended.ended_at;
                    task.duration_ms = ended.duration_ms;
                    task.tokens = ended.tokens;
                    vec![index]
                }
                (Some(parent), kind) => {
                    let Some(index) = self
                        .tasks
                        .iter()
                        .rposition(|task| task.tool_id.as_deref() == Some(parent.as_str()))
                    else {
                        return Vec::new();
                    };
                    let task = &mut self.tasks[index];
                    let mut changed = false;
                    if item.model.is_some() && item.model != task.model {
                        task.model.clone_from(&item.model);
                        changed = true;
                    }
                    if let ItemKind::ToolCall(call) = kind {
                        task.tool_uses = task.tool_uses.saturating_add(1);
                        task.last_tool = Some(ToolUse {
                            tool: call.tool.clone(),
                            kind: call.kind,
                            target: call.target.clone(),
                        });
                        changed = true;
                    }
                    if changed { vec![index] } else { Vec::new() }
                }
                _ => Vec::new(),
            },
            Event::TurnStarted { .. } => {
                self.stopping = false;
                Vec::new()
            }
            Event::TurnStopRequested { .. } => {
                self.stopping = true;
                Vec::new()
            }
            Event::TurnEnded { outcome, .. } => {
                let stopped_by_user = std::mem::take(&mut self.stopping);
                match outcome {
                    // The process failed, or the daemon stopped it: what
                    // it ran went with it.
                    TurnOutcome::Failed { .. } => self.lose_running(),
                    TurnOutcome::Interrupted if !stopped_by_user => self.lose_running(),
                    _ => Vec::new(),
                }
            }
            _ => Vec::new(),
        }
    }

    /// The tasks still running cannot be (their provider process is gone,
    /// as every one is after the daemon restarts): they are lost. Returns
    /// the indexes of those it changed.
    pub fn lose_running(&mut self) -> Vec<usize> {
        let mut changed = Vec::new();
        for (index, task) in self.tasks.iter_mut().enumerate() {
            if task.state == TaskState::Running {
                task.state = TaskState::Lost;
                changed.push(index);
            }
        }
        changed
    }

    fn position(&self, task_id: &str) -> Option<usize> {
        self.tasks.iter().position(|task| task.task_id == task_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{TaskEnded, TaskKind, TaskStarted, ThreadId, ToolCall, TranscriptItem};

    const THREAD: ThreadId = ThreadId::new(1);

    fn recorded(turn: u64, parent: Option<&str>, kind: ItemKind) -> Event {
        Event::TranscriptRecorded {
            thread_id: THREAD,
            turn,
            item: TranscriptItem {
                parent: parent.map(str::to_owned),
                model: None,
                kind,
            },
        }
    }

    fn started(task_id: &str, tool_id: &str, agent: bool, background: bool) -> Event {
        recorded(
            1,
            None,
            ItemKind::TaskStarted(TaskStarted {
                task_id: task_id.into(),
                tool_id: Some(tool_id.into()),
                description: "Audit routes/export".into(),
                kind: if agent {
                    TaskKind::Subagent
                } else {
                    TaskKind::Command
                },
                background,
                agent_type: agent.then(|| "general-purpose".into()),
                prompt: None,
                started_at: Some(Timestamp::from_millis(1_000)),
            }),
        )
    }

    fn ended(task_id: &str, status: TaskStatus) -> Event {
        recorded(
            1,
            None,
            ItemKind::TaskEnded(TaskEnded {
                task_id: task_id.into(),
                status,
                summary: None,
                tokens: Some(14_100),
                duration_ms: Some(18_000),
                ended_at: Some(Timestamp::from_millis(19_000)),
            }),
        )
    }

    fn inner_call(parent: &str, target: &str) -> Event {
        recorded(
            1,
            Some(parent),
            ItemKind::ToolCall(ToolCall {
                started_at: None,
                id: format!("inner-{target}"),
                tool: "Read".into(),
                kind: ToolKind::Read,
                target: target.into(),
                change: None,
            }),
        )
    }

    fn turn_ended(outcome: TurnOutcome) -> Event {
        Event::TurnEnded {
            model: None,
            thread_id: THREAD,
            turn: 1,
            outcome,
            reply: None,
            usage: None,
            ended_at: Timestamp::from_millis(20_000),
        }
    }

    /// Any of a subagent's pieces may be the first to say its model, and
    /// one that says nothing new changes nothing.
    #[test]
    fn a_subagents_model_is_the_one_its_pieces_name() {
        let said = |model: Option<&str>| Event::TranscriptRecorded {
            thread_id: THREAD,
            turn: 1,
            item: TranscriptItem {
                parent: Some("t1".into()),
                model: model.map(str::to_owned),
                kind: ItemKind::Text { text: "2".into() },
            },
        };
        let mut tasks = ThreadTasks::default();
        tasks.apply(&started("k1", "t1", true, false));
        assert!(tasks.apply(&said(None)).is_empty());
        assert_eq!(tasks.get("k1").unwrap().model, None);
        assert_eq!(tasks.apply(&said(Some("claude-haiku-5-5"))), [0]);
        assert!(tasks.apply(&said(Some("claude-haiku-5-5"))).is_empty());
        assert!(tasks.apply(&said(None)).is_empty());
        let task = tasks.get("k1").unwrap();
        assert_eq!(task.model.as_deref(), Some("claude-haiku-5-5"));
        assert_eq!(task.tool_uses, 0);
    }

    #[test]
    fn a_workflow_is_a_task_of_its_own_kind() {
        let kind = TaskKind::Workflow {
            name: Some("red-blue".into()),
        };
        let mut tasks = ThreadTasks::default();
        tasks.apply(&recorded(
            1,
            None,
            ItemKind::TaskStarted(TaskStarted {
                task_id: "w1".into(),
                tool_id: Some("t1".into()),
                description: "Run two agents".into(),
                kind: kind.clone(),
                background: true,
                agent_type: None,
                prompt: None,
                started_at: None,
            }),
        ));
        assert_eq!(tasks.get("w1").unwrap().kind, kind);
        assert_eq!(tasks.apply(&ended("w1", TaskStatus::Completed)), [0]);
        assert_eq!(
            tasks.get("w1").unwrap().state,
            TaskState::Ended(TaskStatus::Completed)
        );
    }

    #[test]
    fn a_subagent_counts_its_tool_calls_and_ends_with_what_it_used() {
        let mut tasks = ThreadTasks::default();
        assert_eq!(tasks.apply(&started("k1", "t1", true, false)), [0]);
        assert_eq!(tasks.apply(&inner_call("t1", "a.rs")), [0]);
        assert_eq!(tasks.apply(&inner_call("t1", "b.rs")), [0]);
        // Another tool call's items are not this task's.
        assert!(tasks.apply(&inner_call("t9", "c.rs")).is_empty());
        let task = tasks.get("k1").unwrap();
        assert_eq!(task.state, TaskState::Running);
        assert_eq!(task.tool_uses, 2);
        assert_eq!(task.last_tool.as_ref().unwrap().target, "b.rs");
        assert_eq!(task.agent_type.as_deref(), Some("general-purpose"));

        assert_eq!(tasks.apply(&ended("k1", TaskStatus::Completed)), [0]);
        let task = tasks.by_tool("t1").unwrap();
        assert_eq!(task.state, TaskState::Ended(TaskStatus::Completed));
        assert_eq!(
            (task.tokens, task.duration_ms, task.ended_at),
            (
                Some(14_100),
                Some(18_000),
                Some(Timestamp::from_millis(19_000))
            )
        );
    }

    #[test]
    fn a_task_still_running_when_its_process_goes_is_lost_until_it_ends() {
        let mut tasks = ThreadTasks::default();
        tasks.apply(&started("k1", "t1", false, true));
        tasks.apply(&started("k2", "t2", true, true));
        tasks.apply(&ended("k2", TaskStatus::Completed));
        assert_eq!(
            tasks.apply(&turn_ended(TurnOutcome::Failed {
                message: "claude exited".into()
            })),
            [0]
        );
        assert_eq!(tasks.get("k1").unwrap().state, TaskState::Lost);
        assert_eq!(
            tasks.get("k2").unwrap().state,
            TaskState::Ended(TaskStatus::Completed)
        );
        // An end that comes after all says how it really went.
        tasks.apply(&ended("k1", TaskStatus::Stopped));
        assert_eq!(
            tasks.get("k1").unwrap().state,
            TaskState::Ended(TaskStatus::Stopped)
        );
    }

    #[test]
    fn a_background_task_outlives_a_turn_the_user_stopped_but_not_a_restart() {
        let mut tasks = ThreadTasks::default();
        tasks.apply(&started("k1", "t1", false, true));
        tasks.apply(&Event::TurnStopRequested {
            thread_id: THREAD,
            turn: 1,
        });
        assert!(
            tasks
                .apply(&turn_ended(TurnOutcome::Interrupted))
                .is_empty()
        );
        assert_eq!(tasks.get("k1").unwrap().state, TaskState::Running);
        // Interrupted with no stop asked: the daemon stopped.
        assert_eq!(tasks.apply(&turn_ended(TurnOutcome::Interrupted)), [0]);
        tasks.apply(&ended("k1", TaskStatus::Completed));
        tasks.apply(&started("k3", "t3", false, true));
        assert_eq!(tasks.lose_running(), [1]);
    }

    #[test]
    fn a_task_started_twice_is_one_task() {
        let mut tasks = ThreadTasks::default();
        tasks.apply(&started("k1", "t1", true, false));
        assert!(tasks.apply(&started("k1", "t1", true, false)).is_empty());
        assert_eq!(tasks.tasks().len(), 1);
    }
}
