//! The projection: [`State`], rebuilt by folding [`Event`]s with
//! [`State::apply`]. Folding never fails; whether an event may happen at
//! all was decided before it was committed.

use std::collections::BTreeMap;

use crate::{
    ContextUse, CreatedBy, CurrentTurn, DecideError, Event, GitRun, PendingApproval,
    PermissionMode, ProjectId, ProjectRoot, QueuedMessage, StartFrom, ThreadId, ThreadStatus,
    Timestamp, TurnOutcome, UserMessage, WorkingFolder,
};

/// Projection of all projects and threads, rebuilt by folding events.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct State {
    pub projects: BTreeMap<ProjectId, Project>,
    pub threads: BTreeMap<ThreadId, Thread>,
    /// The newest project and thread ever created, deleted or not: ids are
    /// handed out in order and never again.
    newest_project: Option<ProjectId>,
    newest_thread: Option<ThreadId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub id: ProjectId,
    pub name: String,
    pub root: ProjectRoot,
    pub created_at: Timestamp,
    /// When it was archived; `None` while it is not. Its threads are
    /// hidden with it.
    pub archived_at: Option<Timestamp>,
    /// Whether the last thread started in it asked for a worktree, so a
    /// new thread can start the same way.
    pub new_threads_in_worktree: bool,
}

/// A thread's own git worktree (ADR 0014).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    /// The branch it works on.
    pub branch: String,
    /// What it started from (ADR 0022).
    pub start: StartFrom,
    pub state: WorktreeState,
    /// Why its setup script failed, until the thread's next turn starts,
    /// the user goes on without it or retries it (ADR 0021): the thread
    /// may run, with this warning.
    pub setup_failure: Option<SetupFailure>,
    /// The setup script that runs once it is made, as the settings gave
    /// it when the thread was made or the user last retried; `None` for
    /// none.
    pub setup_script: Option<String>,
}

/// Why a worktree's setup script failed, and what it printed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupFailure {
    /// What went wrong, for people (its exit code, a timeout, a script
    /// that could not start).
    pub message: String,
    /// The end of what it printed, stdout and stderr together.
    pub output: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorktreeState {
    /// Being made; messages wait in the thread's queue.
    Creating,
    /// Made at this absolute path, where the files `.worktreeinclude`
    /// names are being copied in; messages still wait.
    Copying { path: String },
    /// Made at this absolute path, where the user's setup script runs
    /// now (ADR 0021); messages still wait.
    SettingUp { path: String, script: String },
    /// Ready at this absolute path, where the thread's provider runs.
    Ready { path: String },
    /// It could not be made, for this reason: `git worktree add` failed
    /// (no `path`), or copying files into it at `path` did.
    Failed {
        message: String,
        path: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thread {
    pub id: ThreadId,
    /// The project the thread belongs to, if any.
    pub project_id: Option<ProjectId>,
    pub title: String,
    pub created_at: Timestamp,
    /// When it was archived; `None` while it is not.
    pub archived_at: Option<Timestamp>,
    /// How many turns it has started; the next is number `turns + 1`.
    pub turns: u64,
    /// The turn running now, if any.
    pub turn: Option<CurrentTurn>,
    /// How the last turn ended, until the next one starts.
    pub last_outcome: Option<TurnOutcome>,
    /// The last turn's number, if it ended by itself (nobody stopped it,
    /// nor did the daemon's stop cut it off), until the next one starts.
    pub ended: Option<u64>,
    /// Messages sent while a turn ran, in the order they go.
    pub queue: Vec<QueuedMessage>,
    /// How many messages were ever queued; the next is number
    /// `queued + 1`.
    pub queued: u64,
    /// Whether the queue waits for the user: a turn that did not
    /// complete, or a stop, pauses it, and sending a message resumes it.
    pub queue_paused: bool,
    /// The provider session its next provider process resumes, once one
    /// is known.
    pub provider_session: Option<String>,
    /// Whether a turn a plan's usage limit stops waits for the reset and
    /// goes on: the thread's own choice, or `None` to follow the user's
    /// setting, which the core does not know.
    pub auto_resume: Option<bool>,
    /// The permission mode the thread keeps as its own, which each start
    /// of its provider sets (an accepted plan's, or accepting edits from
    /// "always allow"); `None` to start in the user's setting's, which
    /// the core does not know.
    pub permission_mode: Option<PermissionMode>,
    /// The model its provider runs, by the name the provider gives it:
    /// the thread's own choice, or `None` to follow the user's setting,
    /// which the core does not know.
    pub model: Option<String>,
    /// How hard its model thinks, by the name the provider gives the
    /// level: the thread's own choice, or `None` for the provider's.
    pub effort: Option<String>,
    /// How full its model's context was when a turn last ended and said.
    pub context: Option<ContextUse>,
    /// The turns that offer a retry, by number, with the message a retry
    /// sends again: each one that failed, or that the daemon's stop cut
    /// off (an interruption the user did not ask for), until it is
    /// retried. A turn the provider began itself has no message to send.
    pub retryable: BTreeMap<u64, UserMessage>,
    /// Its own git worktree, if it asked for one.
    pub worktree: Option<Worktree>,
    /// The git action it runs, or the last one it ran (ADR 0017).
    pub git: Option<GitRun>,
    /// What goes before the first message the user sends (the issue it
    /// started from), until its first turn starts (ADR 0022).
    pub seed: Option<String>,
    /// Whether the issue it starts from is still being read into its
    /// `seed`; its messages wait meanwhile.
    pub reading_issue: bool,
    /// The agent that created it; `None` for one the user started.
    pub created_by: Option<CreatedBy>,
    /// The first of its family: the thread the user started, from which it
    /// was created, directly or not; its own id for that one, which may be
    /// gone since.
    pub family: ThreadId,
    /// It was created by an agent, and the user has not written in its
    /// family since.
    pub unprompted: bool,
    /// The turn about to start is a queued message's, which counted as
    /// written when it was queued.
    pub sending_queued: bool,
    /// What it runs in a terminal, if that is its agent (ADR 0027): a
    /// command, or nothing but the user's shell when it is empty. Such a
    /// thread takes no messages and runs no turns.
    pub terminal: Option<String>,
}

/// Where a thread's terminals open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalPlace {
    /// The folder the thread works in.
    pub folder: WorkingFolder,
    /// Its project's folder, if it is in one: the same as `folder` unless
    /// the thread has a worktree of its own.
    pub project: Option<ProjectRoot>,
    /// The thread's own command ([`Thread::terminal`]).
    pub command: Option<String>,
}

impl Thread {
    /// The turn whose end the user may want to be told of: the last one,
    /// if it ended by itself and no queued message goes next. A turn's end
    /// and what follows it are events of one commit, and clients get the
    /// thread after each: the queue says what is about to follow.
    pub fn ended_turn(&self) -> Option<u64> {
        let goes_on = self.sending_queued
            || self.queue.iter().any(|message| message.sending)
            || (!self.queue_paused && !self.queue.is_empty());
        self.ended.filter(|_| !goes_on)
    }

    /// What it is doing, from its current turn; while none runs, how the
    /// last one ended, if it failed or a usage limit stopped it.
    pub fn status(&self) -> ThreadStatus {
        match &self.turn {
            None => match &self.last_outcome {
                Some(TurnOutcome::Failed { .. }) => ThreadStatus::Failed,
                Some(TurnOutcome::UsageLimited { resets_at }) => ThreadStatus::UsageLimited {
                    resets_at: *resets_at,
                },
                Some(TurnOutcome::Completed | TurnOutcome::Interrupted) | None => {
                    ThreadStatus::Idle
                }
            },
            Some(current) if !current.approvals.is_empty() => ThreadStatus::NeedsApproval,
            Some(CurrentTurn {
                waiting: Some(resets_at),
                ..
            }) => ThreadStatus::WaitingForUsageLimit {
                resets_at: *resets_at,
            },
            Some(_) => ThreadStatus::Running,
        }
    }
}

impl State {
    /// Where thread `thread_id`'s provider runs, its git status is read
    /// and its commit message drafted: its worktree once ready, else its
    /// project's root, else the home folder; `None` if there is no such
    /// thread.
    pub fn working_folder(&self, thread_id: ThreadId) -> Option<crate::WorkingFolder> {
        let thread = self.threads.get(&thread_id)?;
        Some(crate::decide::working_folder(self, thread))
    }

    /// The folder of the project thread `thread_id` is in; `None` for a
    /// thread in none, or that does not exist.
    pub fn project_root_of(&self, thread_id: ThreadId) -> Option<&ProjectRoot> {
        let project = self.threads.get(&thread_id)?.project_id?;
        Some(&self.projects.get(&project)?.root)
    }

    /// Where thread `thread_id`'s terminals open, or why they cannot: it
    /// does not exist, it is archived, or its worktree is not there.
    pub fn terminal_place(&self, thread_id: ThreadId) -> Result<TerminalPlace, DecideError> {
        crate::decide::terminal_place(self, thread_id)
    }

    /// The working folder of each thread the sidebar shows (neither it
    /// nor its project archived) that works in a project's folder or its
    /// own worktree, by thread: the folders whose branches' pull requests
    /// are looked up (ADR 0020). A thread in no project works in the home
    /// folder, which is no repository of its own.
    pub fn project_folders(&self) -> Vec<(ThreadId, crate::WorkingFolder)> {
        self.threads
            .values()
            .filter(|thread| thread.archived_at.is_none())
            .filter(|thread| {
                thread
                    .project_id
                    .and_then(|id| self.projects.get(&id))
                    .is_some_and(|project| project.archived_at.is_none())
            })
            .map(|thread| (thread.id, crate::decide::working_folder(self, thread)))
            .collect()
    }

    /// The threads that are doing something the daemon's end would cut
    /// off: a turn (also one that waits for an approval or a usage limit),
    /// a git action, or its worktree being made.
    pub fn working_threads(&self) -> Vec<ThreadId> {
        self.threads
            .values()
            .filter(|thread| {
                thread.turn.is_some()
                    || thread.git.as_ref().is_some_and(GitRun::running)
                    || thread.worktree.as_ref().is_some_and(|worktree| {
                        matches!(
                            worktree.state,
                            WorktreeState::Creating
                                | WorktreeState::Copying { .. }
                                | WorktreeState::SettingUp { .. }
                        )
                    })
            })
            .map(|thread| thread.id)
            .collect()
    }

    fn git_mut(&mut self, thread_id: ThreadId) -> Option<&mut GitRun> {
        self.threads.get_mut(&thread_id)?.git.as_mut()
    }

    fn worktree_mut(&mut self, thread_id: ThreadId) -> Option<&mut Worktree> {
        self.threads
            .get_mut(&thread_id)
            .and_then(|thread| thread.worktree.as_mut())
    }

    pub fn apply(&mut self, event: &Event) {
        match event {
            Event::ProjectCreated {
                project_id,
                name,
                root,
                created_at,
            } => {
                self.newest_project = self.newest_project.max(Some(*project_id));
                self.projects.insert(
                    *project_id,
                    Project {
                        id: *project_id,
                        name: name.clone(),
                        root: root.clone(),
                        created_at: *created_at,
                        archived_at: None,
                        new_threads_in_worktree: false,
                    },
                );
            }
            Event::ProjectRenamed { project_id, name } => {
                if let Some(project) = self.projects.get_mut(project_id) {
                    project.name.clone_from(name);
                }
            }
            Event::ThreadCreated {
                thread_id,
                project_id,
                title,
                created_at,
                created_by,
            } => {
                self.newest_thread = self.newest_thread.max(Some(*thread_id));
                let family = created_by.as_ref().map_or(*thread_id, |by| {
                    let creator = self.threads.get(&by.thread_id);
                    creator.map_or(by.thread_id, |creator| creator.family)
                });
                self.threads.insert(
                    *thread_id,
                    Thread {
                        id: *thread_id,
                        project_id: *project_id,
                        title: title.clone(),
                        created_at: *created_at,
                        archived_at: None,
                        turns: 0,
                        turn: None,
                        last_outcome: None,
                        ended: None,
                        queue: Vec::new(),
                        queued: 0,
                        queue_paused: false,
                        provider_session: None,
                        auto_resume: None,
                        permission_mode: None,
                        model: None,
                        effort: None,
                        context: None,
                        retryable: BTreeMap::new(),
                        worktree: None,
                        git: None,
                        seed: None,
                        reading_issue: false,
                        created_by: created_by.clone(),
                        family,
                        unprompted: created_by.is_some(),
                        sending_queued: false,
                        terminal: None,
                    },
                );
                // Where the next one works is the user's choice.
                if created_by.is_none()
                    && let Some(project) = project_id.and_then(|id| self.projects.get_mut(&id))
                {
                    project.new_threads_in_worktree = false;
                }
            }
            Event::WorktreeRequested {
                thread_id,
                branch,
                start,
                setup_script,
            } => {
                if let Some(thread) = self.threads.get_mut(thread_id) {
                    thread.worktree = Some(Worktree {
                        branch: branch.clone(),
                        start: start.clone(),
                        state: WorktreeState::Creating,
                        setup_failure: None,
                        setup_script: setup_script.clone(),
                    });
                    if thread.created_by.is_none()
                        && let Some(project) =
                            thread.project_id.and_then(|id| self.projects.get_mut(&id))
                    {
                        project.new_threads_in_worktree = true;
                    }
                }
            }
            Event::TerminalThreadStarted { thread_id, command } => {
                if let Some(thread) = self.threads.get_mut(thread_id) {
                    thread.terminal = Some(command.clone());
                }
            }
            Event::WorktreeCreated { thread_id, path } => {
                if let Some(worktree) = self.worktree_mut(*thread_id) {
                    worktree.state = WorktreeState::Ready { path: path.clone() };
                }
            }
            Event::WorktreeCopyStarted { thread_id, path } => {
                if let Some(worktree) = self.worktree_mut(*thread_id) {
                    worktree.state = WorktreeState::Copying { path: path.clone() };
                }
            }
            Event::WorktreeRetried {
                thread_id,
                setup_script,
            } => {
                if let Some(thread) = self.threads.get_mut(thread_id)
                    && let Some(worktree) = thread.worktree.as_mut()
                {
                    worktree.setup_script.clone_from(setup_script);
                    worktree.state = match (&worktree.state, setup_script) {
                        (WorktreeState::Failed { path: None, .. }, _) => WorktreeState::Creating,
                        (
                            WorktreeState::Failed {
                                path: Some(path), ..
                            },
                            _,
                        ) => WorktreeState::Copying { path: path.clone() },
                        // The queue its failure paused goes once it
                        // succeeds: retrying is going on.
                        (WorktreeState::Ready { path }, Some(script)) => {
                            worktree.setup_failure = None;
                            thread.queue_paused = false;
                            WorktreeState::SettingUp {
                                path: path.clone(),
                                script: script.clone(),
                            }
                        }
                        (state, _) => state.clone(),
                    };
                }
            }
            Event::WorktreeSetupSkipped { thread_id } => {
                if let Some(thread) = self.threads.get_mut(thread_id)
                    && let Some(worktree) = thread.worktree.as_mut()
                {
                    worktree.setup_failure = None;
                    thread.queue_paused = false;
                }
            }
            Event::WorktreeSetupStarted {
                thread_id,
                path,
                script,
            } => {
                if let Some(worktree) = self.worktree_mut(*thread_id) {
                    worktree.state = WorktreeState::SettingUp {
                        path: path.clone(),
                        script: script.clone(),
                    };
                }
            }
            Event::WorktreeSetupEnded { thread_id, failure } => {
                if let Some(thread) = self.threads.get_mut(thread_id)
                    && let Some(worktree) = thread.worktree.as_mut()
                    && let WorktreeState::SettingUp { path, .. } = &worktree.state
                {
                    worktree.state = WorktreeState::Ready { path: path.clone() };
                    worktree.setup_failure.clone_from(failure);
                    // The user decides whether what waited goes on without
                    // the setup: sending a message resumes the queue.
                    if failure.is_some() {
                        thread.queue_paused = true;
                    }
                }
            }
            Event::FirstMessageSeeded { thread_id, text } => {
                if let Some(thread) = self.threads.get_mut(thread_id) {
                    thread.seed = Some(text.clone());
                    thread.reading_issue = false;
                }
            }
            Event::WorktreeFailed { thread_id, message } => {
                if let Some(worktree) = self.worktree_mut(*thread_id) {
                    let path = match &worktree.state {
                        WorktreeState::Copying { path } => Some(path.clone()),
                        _ => None,
                    };
                    worktree.state = WorktreeState::Failed {
                        message: message.clone(),
                        path,
                    };
                }
            }
            Event::GitActionStarted {
                thread_id,
                action,
                started_at,
                ..
            } => {
                if let Some(thread) = self.threads.get_mut(thread_id) {
                    thread.git = Some(GitRun::started(*action, *started_at));
                }
            }
            Event::GitStepDone {
                thread_id, step, ..
            } => {
                if let Some(run) = self.git_mut(*thread_id) {
                    run.steps.push(step.clone());
                }
            }
            Event::GitActionEnded {
                thread_id, failure, ..
            } => {
                if let Some(run) = self.git_mut(*thread_id) {
                    run.end(failure.as_deref());
                }
            }
            Event::ThreadRenamed { thread_id, title } => {
                if let Some(thread) = self.threads.get_mut(thread_id) {
                    thread.title.clone_from(title);
                }
            }
            Event::AutoResumeSet {
                thread_id,
                auto_resume,
            } => {
                if let Some(thread) = self.threads.get_mut(thread_id) {
                    thread.auto_resume = *auto_resume;
                }
            }
            Event::ThreadModelSet { thread_id, model } => {
                if let Some(thread) = self.threads.get_mut(thread_id) {
                    thread.model.clone_from(model);
                }
            }
            Event::ThreadEffortSet { thread_id, effort } => {
                if let Some(thread) = self.threads.get_mut(thread_id) {
                    thread.effort.clone_from(effort);
                }
            }
            Event::IssueRequested { thread_id, .. } => {
                if let Some(thread) = self.threads.get_mut(thread_id) {
                    thread.reading_issue = true;
                }
            }
            Event::PermissionModeSet { thread_id, mode } => {
                if let Some(thread) = self.threads.get_mut(thread_id) {
                    thread.permission_mode = Some(*mode);
                }
            }
            Event::ProjectArchived {
                project_id,
                archived_at,
            } => {
                if let Some(project) = self.projects.get_mut(project_id) {
                    project.archived_at = Some(*archived_at);
                }
            }
            Event::ProjectUnarchived { project_id } => {
                if let Some(project) = self.projects.get_mut(project_id) {
                    project.archived_at = None;
                }
            }
            Event::ThreadArchived {
                thread_id,
                archived_at,
            } => {
                if let Some(thread) = self.threads.get_mut(thread_id) {
                    thread.archived_at = Some(*archived_at);
                }
            }
            Event::ThreadUnarchived { thread_id } => {
                if let Some(thread) = self.threads.get_mut(thread_id) {
                    thread.archived_at = None;
                }
            }
            Event::ProjectDeleted { project_id } => {
                self.projects.remove(project_id);
            }
            Event::ThreadDeleted { thread_id } => {
                self.threads.remove(thread_id);
            }
            Event::TurnStarted {
                thread_id,
                turn,
                text,
                attachments,
                started_at,
            } => {
                let task = self.starts_with_a_task(*thread_id);
                let queued = self
                    .threads
                    .get(thread_id)
                    .is_some_and(|thread| thread.sending_queued);
                if text.is_some() && !task && !queued {
                    self.user_wrote(*thread_id);
                }
                if let Some(thread) = self.threads.get_mut(thread_id) {
                    thread.sending_queued = false;
                    thread.turns = thread.turns.max(*turn);
                    thread.last_outcome = None;
                    thread.ended = None;
                    // The thread went on after its setup failed.
                    if let Some(worktree) = thread.worktree.as_mut() {
                        worktree.setup_failure = None;
                    }
                    // The first message is sent: the seed was for it.
                    thread.seed = None;
                    // A message the user sent resumes the queue.
                    if text.is_some() {
                        thread.queue_paused = false;
                    }
                    thread.turn = Some(CurrentTurn {
                        turn: *turn,
                        text: text.clone(),
                        attachments: attachments.clone(),
                        started_at: *started_at,
                        waiting: None,
                        stopping: false,
                        approvals: Vec::new(),
                    });
                }
            }
            Event::ProviderSessionStarted {
                thread_id,
                session_id,
            } => {
                if let Some(thread) = self.threads.get_mut(thread_id) {
                    thread.provider_session = Some(session_id.clone());
                }
            }
            Event::UsageLimitWaitStarted {
                thread_id,
                turn,
                resets_at,
            } => {
                if let Some(current) = self.current_turn_mut(*thread_id, *turn) {
                    current.waiting = Some(*resets_at);
                }
            }
            Event::UsageLimitWaitEnded { thread_id, turn } => {
                if let Some(current) = self.current_turn_mut(*thread_id, *turn) {
                    current.waiting = None;
                }
            }
            Event::ApprovalRequested {
                thread_id,
                turn,
                request,
                requested_at,
            } => {
                if let Some(current) = self.current_turn_mut(*thread_id, *turn) {
                    current.approvals.push(PendingApproval {
                        request: request.clone(),
                        requested_at: *requested_at,
                    });
                }
            }
            Event::ApprovalResolved {
                thread_id,
                turn,
                request_id,
                ..
            } => {
                if let Some(current) = self.current_turn_mut(*thread_id, *turn) {
                    current
                        .approvals
                        .retain(|pending| pending.request.request_id != *request_id);
                }
            }
            // Recorded for the thread's history; nothing in the projection
            // depends on it.
            Event::ToolCallDenied { .. } | Event::TranscriptRecorded { .. } => {}
            Event::TurnRetried { thread_id, turn } => {
                if let Some(thread) = self.threads.get_mut(thread_id) {
                    thread.retryable.remove(turn);
                }
            }
            Event::TurnStopRequested { thread_id, turn } => {
                if let Some(thread) = self.threads.get_mut(thread_id) {
                    thread.queue_paused = true;
                }
                if let Some(current) = self.current_turn_mut(*thread_id, *turn) {
                    current.stopping = true;
                }
            }
            Event::MessageQueued {
                thread_id,
                message_id,
                text,
                attachments,
            } => {
                let task = *message_id == 1 && self.starts_with_a_task(*thread_id);
                if !task {
                    self.user_wrote(*thread_id);
                }
                if let Some(thread) = self.threads.get_mut(thread_id) {
                    thread.queued = thread.queued.max(*message_id);
                    thread.queue_paused = false;
                    thread.queue.push(QueuedMessage {
                        id: *message_id,
                        text: text.clone(),
                        attachments: attachments.clone(),
                        sending: false,
                    });
                }
            }
            Event::QueuedMessageEdited {
                thread_id,
                message_id,
                text,
            } => {
                if let Some(message) = self.queued_mut(*thread_id, *message_id) {
                    message.text.clone_from(text);
                }
                self.user_wrote(*thread_id);
            }
            Event::QueuedMessageSteered {
                thread_id,
                message_id,
            } => {
                if let Some(message) = self.queued_mut(*thread_id, *message_id) {
                    message.sending = true;
                }
            }
            Event::QueuedMessageRemoved {
                thread_id,
                message_id,
            }
            | Event::QueuedMessageSent {
                thread_id,
                message_id,
            } => {
                if let Some(thread) = self.threads.get_mut(thread_id) {
                    thread.queue.retain(|message| message.id != *message_id);
                    thread.sending_queued = matches!(event, Event::QueuedMessageSent { .. });
                }
            }
            Event::QueueCleared { thread_id } => {
                if let Some(thread) = self.threads.get_mut(thread_id) {
                    thread.queue.retain(|message| message.sending);
                }
            }
            Event::TurnEnded {
                thread_id,
                turn,
                outcome,
                usage,
                ..
            } => {
                if let Some(thread) = self.threads.get_mut(thread_id)
                    && let Some(current) = thread.turn.take_if(|t| t.turn == *turn)
                {
                    // A failure, or an interruption the user did not ask
                    // for (the daemon stopped), can be retried.
                    let retry = match outcome {
                        TurnOutcome::Failed { .. } => true,
                        TurnOutcome::Interrupted => !current.stopping,
                        TurnOutcome::Completed | TurnOutcome::UsageLimited { .. } => false,
                    };
                    if let Some(text) = current.text.filter(|_| retry) {
                        let attachments = current.attachments;
                        let message = UserMessage { text, attachments };
                        thread.retryable.insert(*turn, message);
                    }
                    if let Some(context) = usage.and_then(|usage| usage.context) {
                        thread.context = Some(context);
                    }
                    // Only a completed turn lets the queue go on by itself.
                    if *outcome != TurnOutcome::Completed {
                        thread.queue_paused = true;
                    }
                    thread.ended = (!current.stopping && *outcome != TurnOutcome::Interrupted)
                        .then_some(*turn);
                    thread.last_outcome = Some(outcome.clone());
                }
            }
        }
    }

    /// Thread `thread_id`'s running turn, if it is number `turn`.
    fn current_turn_mut(&mut self, thread_id: ThreadId, turn: u64) -> Option<&mut CurrentTurn> {
        self.threads
            .get_mut(&thread_id)?
            .turn
            .as_mut()
            .filter(|current| current.turn == turn)
    }

    /// Thread `thread_id`'s queued message `message_id`, if it is queued.
    fn queued_mut(&mut self, thread_id: ThreadId, message_id: u64) -> Option<&mut QueuedMessage> {
        self.threads
            .get_mut(&thread_id)?
            .queue
            .iter_mut()
            .find(|message| message.id == message_id)
    }

    /// The id the next project gets: after every project ever created, so
    /// a deleted project's id never comes back.
    pub fn next_project_id(&self) -> ProjectId {
        ProjectId::new(self.newest_project.map_or(1, |id| id.get() + 1))
    }

    /// Whether the next message of thread `id` is what an agent created it
    /// for, not the user's.
    fn starts_with_a_task(&self, id: ThreadId) -> bool {
        self.threads
            .get(&id)
            .is_some_and(|thread| thread.created_by.is_some() && thread.turns == 0)
    }

    /// The user wrote in thread `id`: agents may create threads in its
    /// family again without asking (ADR 0026).
    fn user_wrote(&mut self, id: ThreadId) {
        let Some(family) = self.threads.get(&id).map(|thread| thread.family) else {
            return;
        };
        for thread in self.threads.values_mut() {
            if thread.family == family {
                thread.unprompted = false;
            }
        }
    }

    /// The id the next thread gets, as [`Self::next_project_id`].
    pub fn next_thread_id(&self) -> ThreadId {
        ThreadId::new(self.newest_thread.map_or(1, |id| id.get() + 1))
    }

    /// Whether `id` was a project that has been deleted: ids are handed out
    /// in order, so one up to the newest that is not here was.
    pub(crate) fn project_deleted(&self, id: ProjectId) -> bool {
        Some(id) <= self.newest_project && !self.projects.contains_key(&id)
    }

    /// Whether `id` was a thread that has been deleted, as
    /// [`Self::project_deleted`].
    pub(crate) fn thread_deleted(&self, id: ThreadId) -> bool {
        Some(id) <= self.newest_thread && !self.threads.contains_key(&id)
    }

    /// The project whose folder is `root`, if any.
    pub(crate) fn project_at(&self, root: &ProjectRoot) -> Option<&Project> {
        self.projects
            .values()
            .find(|project| project.root.same_folder(root))
    }
}
