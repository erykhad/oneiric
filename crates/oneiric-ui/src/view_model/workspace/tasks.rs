//! Stopping one task of the selected thread alone: a subagent, a
//! background command or a workflow. The daemon says that it has ended as
//! it says any task has (`task_changed`), and nothing says that Claude
//! refused.

use oneiric_protocol::WireCommand;

use super::WorkspaceModel;
use super::submissions::Pending;
use crate::view_model::SubmissionId;
use crate::view_model::subagents::StopTask;

impl WorkspaceModel {
    /// The command that stops task `task_id` of the thread the subagents
    /// pane shows, alone; `None` if it does not run, is being stopped
    /// already, or there is no connection. Nothing says that Claude
    /// refused, so the caller gives up on it in time
    /// ([`Self::stop_task_over`]).
    pub fn submit_stop_task(&mut self, task_id: &str) -> Option<(SubmissionId, WireCommand)> {
        let thread_id = self.subagents.thread_id()?;
        if self.subagents.stop(task_id) != Some(StopTask::Ready) {
            return None;
        }
        let command = WireCommand::StopTask {
            thread_id,
            task_id: task_id.to_owned(),
        };
        let (id, command) = self.submit(Pending::StopTask, command)?;
        self.subagents.stop_asked(thread_id, task_id.to_owned(), id);
        Some((id, command))
    }

    /// The task submission `id` asked to stop has had its time: if it
    /// still runs, it can be asked again.
    pub fn stop_task_over(&mut self, id: SubmissionId) {
        self.subagents.stop_over(id);
    }
}

#[cfg(test)]
mod tests {
    use oneiric_protocol::transcript::WireTaskStatus;
    use oneiric_protocol::{ThreadId, WireApproval, WireAsker, WireThread, WireThreadStatus};

    use super::*;
    use crate::view_model::subagents::{PaneRow, STOPPING_LABEL, fixture_tasks};
    use crate::view_model::{CommandOutcome, ConnectionStatus, Tone};

    const NOW: u64 = 1_000_000_000;
    const THREAD: ThreadId = ThreadId::new(4);

    /// Thread 4, shown, with the fixture's tasks.
    fn with_tasks() -> WorkspaceModel {
        let mut model = WorkspaceModel::fixture_with_projects();
        model.set_now(NOW);
        model.select_thread(THREAD);
        model.follow_selected();
        model.subagents_mut().tasks(THREAD, 1, fixture_tasks(NOW));
        model
    }

    fn stop_of(model: &WorkspaceModel, task: &str) -> Option<StopTask> {
        model.subagents().stop(task)
    }

    #[test]
    fn a_running_task_is_stopped_once_and_says_so_until_it_ends() {
        let mut model = with_tasks();
        assert_eq!(stop_of(&model, "reports"), Some(StopTask::Ready));
        assert_eq!(stop_of(&model, "export"), None, "it has ended");
        assert_eq!(model.submit_stop_task("export"), None);

        let (id, command) = model.submit_stop_task("reports").unwrap();
        assert_eq!(
            command,
            WireCommand::StopTask {
                thread_id: THREAD,
                task_id: "reports".into(),
            }
        );
        assert_eq!(stop_of(&model, "reports"), Some(StopTask::Stopping));
        assert_eq!(stop_of(&model, "dev"), Some(StopTask::Ready), "alone");
        assert_eq!(model.submit_stop_task("reports"), None);
        // Accepted is not ended.
        model.command_outcome(id, CommandOutcome::Accepted, "");
        let meta = model.subagents().rows(NOW).into_iter().find_map(|row| {
            let PaneRow::Task(task) = row else {
                return None;
            };
            (task.task_id == "reports").then_some(task.meta)
        });
        assert_eq!(
            meta.unwrap().last(),
            Some(&(STOPPING_LABEL.into(), Some(Tone::Accent)))
        );
        // Gone and back, it is still being stopped.
        model.select_thread(ThreadId::new(1));
        model.follow_selected();
        model.select_thread(THREAD);
        model.follow_selected();
        model.subagents_mut().tasks(THREAD, 2, fixture_tasks(NOW));
        assert_eq!(stop_of(&model, "reports"), Some(StopTask::Stopping));

        let mut ended = fixture_tasks(NOW).remove(2);
        ended.status = Some(WireTaskStatus::Stopped);
        model.subagents_mut().task_changed(THREAD, 3, ended);
        assert_eq!(stop_of(&model, "reports"), None);
    }

    /// Nothing says that Claude refused: after a while the button is back.
    /// It is at once when the daemon was never asked.
    #[test]
    fn a_stop_that_comes_to_nothing_can_be_asked_again() {
        let mut model = with_tasks();
        let (first, _) = model.submit_stop_task("reports").unwrap();
        model.command_outcome(first, CommandOutcome::Accepted, "");
        model.stop_task_over(first);
        assert_eq!(stop_of(&model, "reports"), Some(StopTask::Ready));

        let (second, _) = model.submit_stop_task("reports").unwrap();
        // The first one's time is not the second's.
        model.stop_task_over(first);
        assert_eq!(stop_of(&model, "reports"), Some(StopTask::Stopping));
        model.command_outcome(second, CommandOutcome::Unknown("lost".into()), "");
        assert_eq!(stop_of(&model, "reports"), Some(StopTask::Ready));

        model.set_status(ConnectionStatus::Disconnected("gone".into()));
        assert_eq!(model.submit_stop_task("reports"), None);
        assert_eq!(stop_of(&model, "reports"), Some(StopTask::Ready));
    }

    /// The card names the subagent, which opens once the thread's tasks
    /// have it.
    #[test]
    fn an_approval_opens_the_subagent_that_asks() {
        let mut model = with_tasks();
        model.upsert_thread(&WireThread {
            thread_id: THREAD,
            status: WireThreadStatus::NeedsApproval,
            approvals: vec![WireApproval {
                request_id: "r1".into(),
                tool: "Bash".into(),
                subject: "cargo test".into(),
                description: None,
                tool_call: None,
                kind: Default::default(),
                always: None,
                asked_by: Some(WireAsker {
                    agent_id: "reports".into(),
                    agent_type: Some("Explore".into()),
                    description: Some("Audit routes/reports".into()),
                    workflow: None,
                }),
                requested_at_ms: NOW,
            }],
            ..WireThread::default()
        });
        let asker = model.approvals()[0].asker.clone().unwrap();
        assert_eq!(asker.name, "Explore subagent");
        assert_eq!(asker.opens.as_deref(), Some("reports"));
        model.subagents_mut().tasks(THREAD, 2, Vec::new());
        assert_eq!(model.approvals()[0].asker.as_ref().unwrap().opens, None);
    }
}
