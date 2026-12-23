//! The rules: [`decide`] turns a [`Command`] into a [`Decision`] (events,
//! and effects to run once they are committed) against the current
//! [`State`], or rejects it with a [`DecideError`]. Time and fresh ids
//! arrive in [`DecideContext`], so deciding stays pure.

use crate::{
    AlwaysAllow, ApprovalDecision, ApprovalOutcome, ApprovalRequest, Command, CurrentTurn, Effect,
    Event, GitAction, GitRun, PermissionMode, ProjectId, ProjectRoot, QueuedMessage, RequestKind,
    SetupFailure, State, TerminalPlace, Thread, ThreadId, ThreadSetup, Timestamp, TurnOutcome,
    TurnPoint, UserMessage, WorkingFolder, Worktree, WorktreeStart, WorktreeState, created,
};

/// How long after a usage limit's reset a turn that was waiting for it
/// when its provider process ended (with the daemon) is still taken up
/// again by itself: a day. Later than that, whatever it was doing is
/// likely stale, and the thread stays usage-limited for the user to go on
/// by hand.
pub const RESUME_WITHIN_MS: u64 = 24 * 60 * 60 * 1_000;

/// Inputs that would otherwise make [`decide`] impure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecideContext {
    pub now: Timestamp,
    pub next_thread_id: ThreadId,
    pub next_project_id: ProjectId,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecideError {
    #[error("thread title must not be empty")]
    EmptyTitle,
    #[error("{0} does not exist")]
    UnknownThread(ThreadId),
    #[error("project name must not be empty")]
    EmptyProjectName,
    #[error("project folder must not be empty")]
    EmptyRoot,
    #[error("project folder must be an absolute path, not {0:?}")]
    RelativeRoot(String),
    #[error("{root} is already the project {name:?}")]
    DuplicateRoot { root: ProjectRoot, name: String },
    #[error("{0} does not exist")]
    UnknownProject(ProjectId),
    #[error("the project {name:?} is archived")]
    ArchivedProject { name: String },
    #[error("the project {name:?} has threads that were not shown when deleting it was confirmed")]
    ProjectHasUnseenThreads { name: String },
    #[error("message must not be empty")]
    EmptyMessage,
    #[error("no threads were asked for")]
    NoThreads,
    #[error("a thread in no project has no repository to make a worktree of")]
    WorktreeInNoProject,
    #[error("the user is stopping {0}'s turn")]
    Stopping(ThreadId),
    #[error("{thread_id} has no queued message {message_id}")]
    UnknownQueuedMessage {
        thread_id: ThreadId,
        message_id: u64,
    },
    #[error("queued message {message_id} is already being sent")]
    QueuedMessageSending { message_id: u64 },
    #[error("another queued message of {0} is already being sent")]
    AlreadySending(ThreadId),
    #[error("{0} is archived and finishing its turn; unarchive it to send it messages")]
    Archiving(ThreadId),
    #[error("{thread_id} is not running turn {turn}")]
    NotCurrentTurn { thread_id: ThreadId, turn: u64 },
    #[error("turn {turn} of {thread_id} cannot be retried")]
    NotRetryable { thread_id: ThreadId, turn: u64 },
    #[error("that answer does not fit request {request_id}: {reason}")]
    InvalidAnswer { request_id: String, reason: String },
    #[error("{thread_id} has no approval {request_id} waiting")]
    UnknownApproval {
        thread_id: ThreadId,
        request_id: String,
    },
    #[error("the worktree of {0} is not ready yet")]
    WorktreeNotReady(ThreadId),
    #[error("the issue {0} starts from is still being read")]
    ReadingIssue(ThreadId),
    #[error("only a thread in a project can start from an issue")]
    IssueInNoProject,
    #[error("the worktree of {0} could not be made, so it has nowhere to run")]
    WorktreeFailed(ThreadId),
    #[error("{0} is in no project, so it has no repository to run git in")]
    NoRepository(ThreadId),
    #[error("{0} is running a turn; git waits until it ends")]
    TurnRunning(ThreadId),
    #[error("{0} is already running a git action")]
    GitActionRunning(ThreadId),
    #[error("{0} is archived; unarchive it to run git in it")]
    Archived(ThreadId),
    #[error("{0}'s setup script failed; retry it, or go on without it")]
    SetupFailed(ThreadId),
    #[error("{0} runs a program in a terminal; type to it there")]
    TerminalThread(ThreadId),
    #[error("{0} is archived; unarchive it to open a terminal in it")]
    ArchivedTerminals(ThreadId),
    #[error("the branch to check out must be named")]
    EmptyBranch,
    #[error("{0} is running a turn in the same folder; undo waits until it ends")]
    FolderInUse(ThreadId),
    #[error("{thread_id} has not finished a turn {turn} to undo")]
    NoSuchTurn { thread_id: ThreadId, turn: u64 },
}

/// What a command commits: its events, and the effects to run once they
/// are committed. Both or neither are committed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Decision {
    pub events: Vec<Event>,
    pub effects: Vec<Effect>,
}

impl From<Vec<Event>> for Decision {
    /// Events, and no effect.
    fn from(events: Vec<Event>) -> Self {
        Self {
            events,
            effects: Vec::new(),
        }
    }
}

/// Decide what a command commits against the current state.
pub fn decide(
    state: &State,
    command: &Command,
    ctx: DecideContext,
) -> Result<Decision, DecideError> {
    decide_command(state, command, ctx)
}

/// The turn snapshots `decision` (decided against `state`) calls for
/// (ADR 0018), to run before its own effects, so a turn's start snapshot
/// is asked for before its provider runs: one at each turn it starts or
/// ends, wherever a turn starts (a message, the queue, the provider going
/// on by itself), and dropping the snapshots of each thread it deletes.
/// A thread in no project has nothing to snapshot. Kept apart from
/// [`decide`] so a decision's own effects say only what it does; the
/// engine adds these to every decision it commits.
pub fn snapshot_effects(state: &State, decision: &Decision) -> Vec<Effect> {
    let mut effects: Vec<Effect> = decision
        .events
        .iter()
        .filter_map(|event| match event {
            Event::ThreadDeleted { thread_id } => {
                let thread = state.threads.get(thread_id)?;
                let project = state.projects.get(&thread.project_id?)?;
                Some(Effect::DropSnapshots {
                    thread_id: *thread_id,
                    repo: project.root.clone(),
                })
            }
            _ => None,
        })
        .collect();
    let points: Vec<(ThreadId, u64, TurnPoint)> = decision
        .events
        .iter()
        .filter_map(|event| match event {
            Event::TurnStarted {
                thread_id, turn, ..
            } => Some((*thread_id, *turn, TurnPoint::Start)),
            Event::TurnEnded {
                thread_id, turn, ..
            } => Some((*thread_id, *turn, TurnPoint::End)),
            _ => None,
        })
        .collect();
    if points.is_empty() {
        return effects;
    }
    // Where each turn runs is where the decision leaves the thread: a
    // thread it makes, or a worktree it records ready while starting the
    // queued message there.
    let mut after = state.clone();
    for event in &decision.events {
        after.apply(event);
    }
    let state = &after;
    let snapshots: Vec<Effect> = points
        .into_iter()
        .filter_map(|(thread_id, turn, point)| {
            let folder = state.working_folder(thread_id)?;
            (folder != WorkingFolder::Home).then_some(Effect::SnapshotTurn {
                thread_id,
                turn,
                folder,
                point,
            })
        })
        .collect();
    effects.splice(0..0, snapshots);
    effects
}

/// What [`decide`] decides.
pub(crate) fn decide_command(
    state: &State,
    command: &Command,
    ctx: DecideContext,
) -> Result<Decision, DecideError> {
    match command {
        Command::CreateProject { root, name } => {
            let root = ProjectRoot::parse(root)?;
            if let Some(existing) = state.project_at(&root) {
                return Err(DecideError::DuplicateRoot {
                    root: existing.root.clone(),
                    name: existing.name.clone(),
                });
            }
            let name = match name {
                Some(name) => validated_project_name(name)?,
                None => root.default_name(),
            };
            Ok(vec![Event::ProjectCreated {
                project_id: ctx.next_project_id,
                name,
                root,
                created_at: ctx.now,
            }]
            .into())
        }
        Command::RenameProject { project_id, name } => {
            if !state.projects.contains_key(project_id) {
                return Err(DecideError::UnknownProject(*project_id));
            }
            Ok(vec![Event::ProjectRenamed {
                project_id: *project_id,
                name: validated_project_name(name)?,
            }]
            .into())
        }
        Command::CreateThread {
            title,
            project_id,
            model,
            issue,
            setup,
        } => {
            if let Some(project_id) = project_id {
                open_project(state, *project_id)?;
            }
            let title = title_for(title, setup)?;
            let thread_id = ctx.next_thread_id;
            let mut decision = Decision::from(vec![Event::ThreadCreated {
                thread_id,
                project_id: *project_id,
                title,
                created_at: ctx.now,
                created_by: None,
            }]);
            decision.events.extend(model_chosen(thread_id, model));
            decision.events.extend(setup_chosen(thread_id, setup));
            if let Some(issue) = issue {
                let project = project_id.and_then(|id| state.projects.get(&id));
                let repo = project.ok_or(DecideError::IssueInNoProject)?.root.clone();
                decision.events.push(Event::IssueRequested {
                    thread_id,
                    issue: issue.clone(),
                });
                decision.effects.push(Effect::ReadIssue {
                    thread_id,
                    repo,
                    issue: issue.clone(),
                });
            }
            send_first_message(state, thread_id, setup, decision, ctx)
        }
        Command::CreateThreads {
            thread_id,
            turn,
            request_id,
            tool_call,
            asked,
        } => created::ask_or_create(
            state,
            *thread_id,
            *turn,
            request_id,
            tool_call.as_deref(),
            asked,
            ctx,
        ),
        Command::CreateThreadInWorktree {
            title,
            project_id,
            start,
            setup_script,
            model,
            setup,
        } => {
            let project = open_project(state, *project_id)?;
            let title = title_for(title, setup)?;
            let thread_id = ctx.next_thread_id;
            if !start.is_named() {
                return Err(DecideError::EmptyBranch);
            }
            let branch = start.branch(thread_id);
            let setup_script = setup_script_of(setup_script.as_deref());
            let mut events = vec![
                Event::ThreadCreated {
                    thread_id,
                    project_id: Some(*project_id),
                    title,
                    created_at: ctx.now,
                    created_by: None,
                },
                Event::WorktreeRequested {
                    thread_id,
                    branch: branch.clone(),
                    start: start.clone(),
                    setup_script: setup_script.clone(),
                },
            ];
            events.extend(model_chosen(thread_id, model));
            events.extend(setup_chosen(thread_id, setup));
            let decision = Decision {
                events,
                effects: vec![Effect::CreateWorktree {
                    thread_id,
                    repo: project.root.clone(),
                    branch,
                    setup_script,
                    from: start.clone(),
                    start: WorktreeStart::Add,
                }],
            };
            send_first_message(state, thread_id, setup, decision, ctx)
        }
        Command::CreateTerminalThread {
            title,
            project_id,
            worktree,
            setup_script,
            command,
        } => {
            let (title, model, setup) = (title.clone(), None, ThreadSetup::default());
            let create = match (project_id, worktree) {
                (Some(project_id), Some(start)) => Command::CreateThreadInWorktree {
                    title,
                    project_id: *project_id,
                    start: start.clone(),
                    setup_script: setup_script.clone(),
                    model,
                    setup,
                },
                // Only a project has a repository to make a worktree of.
                _ => Command::CreateThread {
                    title,
                    project_id: *project_id,
                    model,
                    issue: None,
                    setup,
                },
            };
            let mut decision = decide(state, &create, ctx)?;
            decision.events.insert(
                1,
                Event::TerminalThreadStarted {
                    thread_id: ctx.next_thread_id,
                    command: command.trim().to_owned(),
                },
            );
            Ok(decision)
        }
        Command::RecordWorktree { thread_id, path } => {
            record_worktree(state, *thread_id, path, ctx)
        }
        Command::StartWorktreeCopy {
            thread_id,
            path,
            seed,
        } => {
            let thread = existing_thread(state, *thread_id)?;
            let adding = matches!(
                thread.worktree,
                Some(Worktree {
                    state: WorktreeState::Creating,
                    ..
                })
            );
            if !adding {
                return Ok(Decision::default());
            }
            let mut events = vec![Event::WorktreeCopyStarted {
                thread_id: *thread_id,
                path: path.clone(),
            }];
            events.extend(seed.as_ref().map(|text| Event::FirstMessageSeeded {
                thread_id: *thread_id,
                text: text.clone(),
            }));
            Ok(events.into())
        }
        Command::RetryWorktree {
            thread_id,
            setup_script,
        } => retry_worktree(state, *thread_id, setup_script.as_deref(), ctx),
        Command::SkipWorktreeSetup { thread_id } => {
            let thread = existing_thread(state, *thread_id)?;
            Ok(skip_setup(state, thread, ctx))
        }
        Command::StartWorktreeSetup {
            thread_id,
            path,
            script,
        } => {
            let thread = existing_thread(state, *thread_id)?;
            Ok(unless(!creating(thread), || Event::WorktreeSetupStarted {
                thread_id: *thread_id,
                path: path.clone(),
                script: script.clone(),
            })
            .into())
        }
        Command::EndWorktreeSetup { thread_id, failure } => {
            end_worktree_setup(state, *thread_id, failure.as_ref(), ctx)
        }
        Command::FailWorktree { thread_id, message } => {
            let thread = existing_thread(state, *thread_id)?;
            if setting_up(thread) {
                let failure = SetupFailure {
                    message: message.clone(),
                    output: String::new(),
                };
                return end_worktree_setup(state, *thread_id, Some(&failure), ctx);
            }
            Ok(unless(!creating(thread), || Event::WorktreeFailed {
                thread_id: *thread_id,
                message: message.clone(),
            })
            .into())
        }
        Command::RenameThread { thread_id, title } => {
            if !state.threads.contains_key(thread_id) {
                return Err(DecideError::UnknownThread(*thread_id));
            }
            let title = validated_title(title)?;
            Ok(vec![Event::ThreadRenamed {
                thread_id: *thread_id,
                title,
            }]
            .into())
        }
        // Archiving what is archived (or the reverse) changes nothing: a
        // second click or a retry is accepted with no event.
        Command::ArchiveProject { project_id } => {
            let project = state
                .projects
                .get(project_id)
                .ok_or(DecideError::UnknownProject(*project_id))?;
            if project.archived_at.is_some() {
                return Ok(Decision::default());
            }
            // Its threads hide with it: each one's queue is cleared and,
            // as for an archived thread, a turn waiting for an approval is
            // stopped.
            let mut decision = Decision::default();
            for thread in state
                .threads
                .values()
                .filter(|thread| thread.project_id == Some(*project_id))
            {
                let hidden = hide(thread);
                decision.events.extend(hidden.events);
                decision.effects.extend(hidden.effects);
            }
            decision.events.push(Event::ProjectArchived {
                project_id: *project_id,
                archived_at: ctx.now,
            });
            Ok(decision)
        }
        Command::UnarchiveProject { project_id } => {
            let project = state
                .projects
                .get(project_id)
                .ok_or(DecideError::UnknownProject(*project_id))?;
            Ok(
                unless(project.archived_at.is_none(), || Event::ProjectUnarchived {
                    project_id: *project_id,
                })
                .into(),
            )
        }
        Command::ArchiveThread { thread_id } => {
            let thread = state
                .threads
                .get(thread_id)
                .ok_or(DecideError::UnknownThread(*thread_id))?;
            if thread.archived_at.is_some() {
                return Ok(Decision::default());
            }
            // Hidden at once; a running turn goes on (unless it waits for
            // an approval nobody can see), and the thread is fully
            // archived when it ends.
            let mut decision = hide(thread);
            decision.events.push(Event::ThreadArchived {
                thread_id: *thread_id,
                archived_at: ctx.now,
            });
            Ok(decision)
        }
        Command::UnarchiveThread { thread_id } => {
            let thread = state
                .threads
                .get(thread_id)
                .ok_or(DecideError::UnknownThread(*thread_id))?;
            let mut events = unarchive_project_for(state, thread);
            if thread.archived_at.is_some() {
                events.push(Event::ThreadUnarchived {
                    thread_id: *thread_id,
                });
            }
            Ok(events.into())
        }
        Command::DeleteProject {
            project_id,
            thread_ids,
        } => delete_project(state, *project_id, thread_ids),
        Command::DeleteThread { thread_id } => {
            // A retry of a delete that went through changes nothing.
            if state.thread_deleted(*thread_id) {
                return Ok(Decision::default());
            }
            let thread = existing_thread(state, *thread_id)?;
            Ok(Decision {
                events: vec![Event::ThreadDeleted {
                    thread_id: *thread_id,
                }],
                effects: deleted_effects(state, thread).collect(),
            })
        }
        Command::SendMessage { thread_id, message } => {
            send_message(state, *thread_id, message, ctx)
        }
        Command::EditQueuedMessage {
            thread_id,
            message_id,
            text,
        } => {
            let message = waiting_message(state, *thread_id, *message_id)?;
            if text.trim().is_empty() && message.attachments.is_empty() {
                return Err(DecideError::EmptyMessage);
            }
            Ok(
                unless(message.text == *text, || Event::QueuedMessageEdited {
                    thread_id: *thread_id,
                    message_id: *message_id,
                    text: text.clone(),
                })
                .into(),
            )
        }
        Command::RemoveQueuedMessage {
            thread_id,
            message_id,
        } => {
            let thread = existing_thread(state, *thread_id)?;
            // One sent or removed meanwhile (the click raced it) is gone.
            if *message_id <= thread.queued && queued(thread, *message_id).is_none() {
                return Ok(Decision::default());
            }
            waiting_message(state, *thread_id, *message_id)?;
            Ok(vec![Event::QueuedMessageRemoved {
                thread_id: *thread_id,
                message_id: *message_id,
            }]
            .into())
        }
        Command::SendQueuedMessageNow {
            thread_id,
            message_id,
        } => send_queued_now(state, *thread_id, *message_id, ctx),
        Command::ClearQueue { thread_id } => {
            let thread = existing_thread(state, *thread_id)?;
            Ok(
                unless(thread.queue.iter().all(|message| message.sending), || {
                    Event::QueueCleared {
                        thread_id: *thread_id,
                    }
                })
                .into(),
            )
        }
        Command::StopTurn { thread_id } => stop_turn(state, *thread_id),
        Command::StopTask { thread_id, task_id } => {
            let thread = existing_thread(state, *thread_id)?;
            Ok(Decision {
                events: Vec::new(),
                // Only a thread that has run a turn can have a task.
                effects: (thread.turns > 0)
                    .then(|| Effect::StopTask {
                        thread_id: *thread_id,
                        task_id: task_id.clone(),
                    })
                    .into_iter()
                    .collect(),
            })
        }
        Command::SetAutoResume {
            thread_id,
            auto_resume,
        } => {
            let thread = existing_thread(state, *thread_id)?;
            if thread.auto_resume == *auto_resume {
                return Ok(Decision::default());
            }
            Ok(Decision {
                events: vec![Event::AutoResumeSet {
                    thread_id: *thread_id,
                    auto_resume: *auto_resume,
                }],
                // Only a thread that has run a turn can have a process.
                effects: (thread.turns > 0)
                    .then_some(Effect::ApplyAutoResume {
                        thread_id: *thread_id,
                        auto_resume: *auto_resume,
                    })
                    .into_iter()
                    .collect(),
            })
        }
        Command::SetThreadModel { thread_id, model } => {
            let thread = existing_thread(state, *thread_id)?;
            let model = model_of(model.as_deref());
            Ok(unless(thread.model == model, || Event::ThreadModelSet {
                thread_id: *thread_id,
                model,
            })
            .into())
        }
        Command::SetThreadEffort { thread_id, effort } => {
            let thread = existing_thread(state, *thread_id)?;
            let effort = effort.as_deref().and_then(non_empty);
            Ok(unless(thread.effort == effort, || Event::ThreadEffortSet {
                thread_id: *thread_id,
                effort,
            })
            .into())
        }
        Command::SetPermissionMode { thread_id, mode } => {
            let thread = existing_thread(state, *thread_id)?;
            if thread.permission_mode == Some(*mode) {
                return Ok(Decision::default());
            }
            Ok(Decision {
                events: vec![Event::PermissionModeSet {
                    thread_id: *thread_id,
                    mode: *mode,
                }],
                // Only a thread that has run a turn can have a process.
                effects: (thread.turns > 0)
                    .then_some(Effect::ApplyPermissionMode {
                        thread_id: *thread_id,
                        mode: *mode,
                    })
                    .into_iter()
                    .collect(),
            })
        }
        Command::SeedFirstMessage { thread_id, text } => {
            seed_first_message(state, *thread_id, text, ctx)
        }
        Command::RunGitAction {
            thread_id,
            action,
            message,
            new_branch,
        } => run_git_action(
            state,
            *thread_id,
            *action,
            message.as_deref(),
            *new_branch,
            ctx,
        ),
        Command::RecordGitStep { thread_id, step } => {
            let thread = existing_thread(state, *thread_id)?;
            Ok(unless(!git_running(thread), || Event::GitStepDone {
                thread_id: *thread_id,
                turn: thread.turns,
                step: step.clone(),
            })
            .into())
        }
        Command::EndGitAction { thread_id, failure } => {
            end_git_action(state, *thread_id, failure.as_deref(), ctx)
        }
        Command::RetryTurn { thread_id, turn } => {
            let message = existing_thread(state, *thread_id)?
                .retryable
                .get(turn)
                .ok_or(DecideError::NotRetryable {
                    thread_id: *thread_id,
                    turn: *turn,
                })?;
            let mut decision = send_message(state, *thread_id, message, ctx)?;
            decision.events.insert(
                0,
                Event::TurnRetried {
                    thread_id: *thread_id,
                    turn: *turn,
                },
            );
            Ok(decision)
        }
        Command::ResolveApproval {
            thread_id,
            request_id,
            decision,
        } => {
            let unknown = || DecideError::UnknownApproval {
                thread_id: *thread_id,
                request_id: request_id.clone(),
            };
            let thread = existing_thread(state, *thread_id)?;
            let current = thread.turn.as_ref().ok_or_else(unknown)?;
            let pending = current
                .approvals
                .iter()
                .find(|pending| pending.request.request_id == *request_id)
                .ok_or_else(unknown)?;
            let decision = fit_answer(&pending.request, decision)?;
            let mut events = vec![Event::ApprovalResolved {
                thread_id: *thread_id,
                turn: current.turn,
                request_id: request_id.clone(),
                outcome: decision.clone().into(),
            }];
            // The mode the answer switches the provider to is the
            // thread's own from now on, for its next starts too.
            let mode = match &decision {
                ApprovalDecision::ApprovePlan { mode } => Some(*mode),
                ApprovalDecision::AllowAlways => match pending.request.always {
                    Some(AlwaysAllow::AcceptEdits) => Some(PermissionMode::AcceptEdits),
                    _ => None,
                },
                _ => None,
            };
            if let Some(mode) = mode.filter(|mode| thread.permission_mode != Some(*mode)) {
                events.push(Event::PermissionModeSet {
                    thread_id: *thread_id,
                    mode,
                });
            }
            // A plan sent back with nothing to say stops the turn: the
            // provider is told to stop with the answer, as Zed's "No,
            // keep planning" does, so no interrupt of its own is sent.
            if decision == (ApprovalDecision::KeepPlanning { feedback: None }) && !current.stopping
            {
                events.push(Event::TurnStopRequested {
                    thread_id: *thread_id,
                    turn: current.turn,
                });
            }
            // The threads the user allowed, in the commit that says so.
            let created = match (&pending.request.kind, &decision) {
                (RequestKind::Threads(_), ApprovalDecision::Allow) if current.stopping => {
                    return Err(DecideError::Stopping(*thread_id));
                }
                (RequestKind::Threads(asked), ApprovalDecision::Allow) => {
                    let tool_call = pending.request.tool_call.as_deref();
                    created::create(state, *thread_id, tool_call, asked, ctx)?
                }
                _ => Decision::default(),
            };
            events.extend(created.events);
            let mut effects = vec![Effect::AnswerApproval {
                thread_id: *thread_id,
                turn: current.turn,
                request_id: request_id.clone(),
                decision,
            }];
            effects.extend(created.effects);
            Ok(Decision { events, effects })
        }
        Command::RecordProviderSession {
            thread_id,
            session_id,
        } => {
            let thread = existing_thread(state, *thread_id)?;
            Ok(unless(
                thread.provider_session.as_deref() == Some(session_id),
                || Event::ProviderSessionStarted {
                    thread_id: *thread_id,
                    session_id: session_id.clone(),
                },
            )
            .into())
        }
        Command::StartProviderTurn { thread_id } => {
            let thread = existing_thread(state, *thread_id)?;
            Ok(unless(thread.turn.is_some(), || Event::TurnStarted {
                thread_id: *thread_id,
                turn: thread.turns + 1,
                text: None,
                attachments: Vec::new(),
                started_at: ctx.now,
            })
            .into())
        }
        Command::WaitForUsageLimit {
            thread_id,
            turn,
            resets_at,
        } => {
            let current = current_turn(state, *thread_id, *turn)?;
            // The provider says so again on every retry; once is enough.
            Ok(unless(current.waiting == Some(*resets_at), || {
                Event::UsageLimitWaitStarted {
                    thread_id: *thread_id,
                    turn: *turn,
                    resets_at: *resets_at,
                }
            })
            .into())
        }
        Command::EndUsageLimitWait { thread_id, turn } => {
            let current = current_turn(state, *thread_id, *turn)?;
            Ok(
                unless(current.waiting.is_none(), || Event::UsageLimitWaitEnded {
                    thread_id: *thread_id,
                    turn: *turn,
                })
                .into(),
            )
        }
        Command::RequestApproval {
            thread_id,
            turn,
            request,
        } => {
            let current = current_turn(state, *thread_id, *turn)?;
            if waits(current, &request.request_id) {
                return Ok(Decision::default());
            }
            let asked = Event::ApprovalRequested {
                thread_id: *thread_id,
                turn: *turn,
                request: request.clone(),
                requested_at: ctx.now,
            };
            let thread = existing_thread(state, *thread_id)?;
            if !hidden(state, thread) {
                return Ok(vec![asked].into());
            }
            // Nobody can see an archived thread to answer it: the request
            // is cancelled (claude is told no) and the turn stopped.
            let mut decision = Decision::from(vec![asked]);
            decision.events.push(Event::ApprovalResolved {
                thread_id: *thread_id,
                turn: *turn,
                request_id: request.request_id.clone(),
                outcome: ApprovalOutcome::Cancelled,
            });
            decision.effects.push(Effect::AnswerApproval {
                thread_id: *thread_id,
                turn: *turn,
                request_id: request.request_id.clone(),
                decision: ApprovalDecision::Deny,
            });
            let stopped = stop_running(thread, current);
            decision.events.extend(stopped.events);
            decision.effects.extend(stopped.effects);
            Ok(decision)
        }
        Command::WithdrawApproval {
            thread_id,
            turn,
            request_id,
        } => {
            let current = current_turn(state, *thread_id, *turn)?;
            Ok(
                unless(!waits(current, request_id), || Event::ApprovalResolved {
                    thread_id: *thread_id,
                    turn: *turn,
                    request_id: request_id.clone(),
                    outcome: ApprovalOutcome::Cancelled,
                })
                .into(),
            )
        }
        Command::RecordTranscript {
            thread_id,
            turn,
            item,
        } => {
            let turn = match turn {
                Some(turn) => current_turn(state, *thread_id, *turn)?.turn,
                None => match existing_thread(state, *thread_id)?.turns {
                    0 => {
                        return Err(DecideError::NotCurrentTurn {
                            thread_id: *thread_id,
                            turn: 0,
                        });
                    }
                    last => last,
                },
            };
            Ok(vec![Event::TranscriptRecorded {
                thread_id: *thread_id,
                turn,
                item: item.clone().stamped(ctx.now),
            }]
            .into())
        }
        Command::RecordToolDenied {
            thread_id,
            turn,
            tool,
            reason,
        } => {
            current_turn(state, *thread_id, *turn)?;
            Ok(vec![Event::ToolCallDenied {
                thread_id: *thread_id,
                turn: *turn,
                tool: tool.clone(),
                reason: reason.clone(),
            }]
            .into())
        }
        Command::EndTurn {
            thread_id,
            turn,
            outcome,
            reply,
            usage,
            model,
        } => {
            let current = current_turn(state, *thread_id, *turn)?;
            let thread = existing_thread(state, *thread_id)?;
            let mut events = cancel_approvals(*thread_id, current);
            // A limit's end that does not say when it resets (a reopened
            // turn stopped before the provider said again) keeps what its
            // wait said.
            let outcome = match outcome {
                TurnOutcome::UsageLimited { resets_at: None } => TurnOutcome::UsageLimited {
                    resets_at: current.waiting.flatten(),
                },
                outcome => outcome.clone(),
            };
            events.push(Event::TurnEnded {
                thread_id: *thread_id,
                turn: *turn,
                outcome: outcome.clone(),
                reply: reply.clone(),
                usage: *usage,
                model: model.clone(),
                ended_at: ctx.now,
            });
            Ok(end_turn(state, thread, events, &outcome, ctx))
        }
        Command::NoteSnapshotMissed { .. } => Ok(Decision::default()),
        Command::EndInterruptedTurn { thread_id } => {
            let thread = existing_thread(state, *thread_id)?;
            let Some(current) = &thread.turn else {
                return Ok(Decision::default());
            };
            let mut events = cancel_approvals(*thread_id, current);
            // A turn waiting for a usage limit goes on: the provider
            // re-runs it in its session, reopened. Any other is not run
            // again; the next message resumes the provider session.
            if let Some(resume) = resume_waiting(state, thread, current, ctx) {
                return Ok(Decision {
                    events,
                    effects: vec![resume],
                });
            }
            let outcome = match current.waiting {
                Some(resets_at) if !current.stopping => TurnOutcome::UsageLimited { resets_at },
                _ => TurnOutcome::Interrupted,
            };
            events.push(Event::TurnEnded {
                thread_id: *thread_id,
                turn: current.turn,
                outcome: outcome.clone(),
                reply: None,
                usage: None,
                model: None,
                ended_at: ctx.now,
            });
            Ok(end_turn(state, thread, events, &outcome, ctx))
        }
    }
}

/// Send `message` to the thread: start its next turn with it, or, while a
/// turn runs, queue it.
fn send_message(
    state: &State,
    thread_id: ThreadId,
    message: &UserMessage,
    ctx: DecideContext,
) -> Result<Decision, DecideError> {
    let thread = existing_thread(state, thread_id)?;
    // Sent as typed (leading spaces may matter in a message), unless there
    // is nothing in it.
    if message.is_empty() {
        return Err(DecideError::EmptyMessage);
    }
    if thread.terminal.is_some() {
        return Err(DecideError::TerminalThread(thread_id));
    }
    if thread.turn.is_some() && hidden(state, thread) {
        return Err(DecideError::Archiving(thread_id));
    }
    if matches!(
        thread.worktree,
        Some(Worktree {
            state: WorktreeState::Failed { .. },
            ..
        })
    ) {
        return Err(DecideError::WorktreeFailed(thread_id));
    }
    // A turn running, a worktree still being made, its issue still being
    // read or git running: it waits its turn.
    if thread.turn.is_some() || preparing(thread) || thread.reading_issue || git_running(thread) {
        return Ok(vec![Event::MessageQueued {
            thread_id,
            message_id: thread.queued + 1,
            text: message.text.clone(),
            attachments: message.attachments.clone(),
        }]
        .into());
    }
    Ok(start_turn(state, thread, message, ctx))
}

/// Send queued message `message_id` now: at once if no turn runs; else
/// interrupt the running turn (Zed's "Send Now" cancels, then sends), and
/// [`end_turn`] sends it when that turn ends, whatever its outcome.
fn send_queued_now(
    state: &State,
    thread_id: ThreadId,
    message_id: u64,
    ctx: DecideContext,
) -> Result<Decision, DecideError> {
    let thread = existing_thread(state, thread_id)?;
    let message = queued(thread, message_id).ok_or(DecideError::UnknownQueuedMessage {
        thread_id,
        message_id,
    })?;
    // Asked twice (a second click): it is on its way.
    if message.sending {
        return Ok(Decision::default());
    }
    if thread.queue.iter().any(|message| message.sending) {
        return Err(DecideError::AlreadySending(thread_id));
    }
    let Some(current) = &thread.turn else {
        if preparing(thread) {
            return Err(DecideError::WorktreeNotReady(thread_id));
        }
        if thread.reading_issue {
            return Err(DecideError::ReadingIssue(thread_id));
        }
        if git_running(thread) {
            return Err(DecideError::GitActionRunning(thread_id));
        }
        let mut decision = start_turn(state, thread, &message.message(), ctx);
        decision.events.insert(
            0,
            Event::QueuedMessageSent {
                thread_id,
                message_id,
            },
        );
        return Ok(decision);
    };
    let mut events = vec![Event::QueuedMessageSteered {
        thread_id,
        message_id,
    }];
    if !current.stopping {
        events.push(Event::TurnStopRequested {
            thread_id,
            turn: current.turn,
        });
    }
    Ok(Decision {
        events,
        effects: vec![Effect::StopTurn {
            thread_id,
            turn: current.turn,
        }],
    })
}

/// The decision a turn's end makes: `ended` (the events that end
/// `thread`'s running turn, which ended with `outcome`: its pending
/// approvals cancelled, then [`Event::TurnEnded`]), then the next
/// turn if a queued message is due: the one the user asked to send now,
/// whatever the outcome (Zed's absorbed cancel: the turn it interrupted
/// sends nothing else), or else the queue's first, if the turn completed
/// and the queue is not paused.
fn end_turn(
    state: &State,
    thread: &Thread,
    ended: Vec<Event>,
    outcome: &TurnOutcome,
    ctx: DecideContext,
) -> Decision {
    let paused = thread.queue_paused || *outcome != TurnOutcome::Completed;
    let next = thread
        .queue
        .iter()
        .find(|message| message.sending)
        .or_else(|| thread.queue.first().filter(|_| !paused));
    let mut decision = Decision::from(ended);
    // An archived thread is fully archived now: nothing more is sent (its
    // queue was cleared when it was hidden).
    if hidden(state, thread) {
        return decision;
    }
    if let Some(message) = next {
        decision.events.push(Event::QueuedMessageSent {
            thread_id: thread.id,
            message_id: message.id,
        });
        // Ending a turn changes nothing the next one is started from.
        let started = start_turn(state, thread, &message.message(), ctx);
        decision.events.extend(started.events);
        decision.effects.extend(started.effects);
    }
    decision
}

/// The effect that reopens `thread`'s provider session to go on with its
/// running turn `current`, whose provider process ended (with the daemon)
/// while it waited for a usage limit: unless the user was stopping it,
/// the thread's own choice turns auto-resume off, no reset or session is
/// known, or the reset is more than [`RESUME_WITHIN_MS`] past. That it was
/// waiting at all says auto-resume was on for it.
fn resume_waiting(
    state: &State,
    thread: &Thread,
    current: &CurrentTurn,
    ctx: DecideContext,
) -> Option<Effect> {
    let resets_at = current.waiting.flatten()?;
    let fresh = resets_at.as_millis().saturating_add(RESUME_WITHIN_MS) > ctx.now.as_millis();
    if current.stopping || thread.auto_resume == Some(false) || !fresh {
        return None;
    }
    Some(Effect::ResumeTurn {
        thread_id: thread.id,
        turn: current.turn,
        folder: working_folder(state, thread),
        session: thread.provider_session.clone()?,
        auto_resume: thread.auto_resume,
        permission_mode: thread.permission_mode,
        model: thread.model.clone(),
        effort: thread.effort.clone(),
    })
}

/// Where `thread`'s provider runs: its worktree once it is ready, its
/// project's root, or the home folder. A thread whose worktree is being
/// made or failed starts no turn (its messages wait, or are refused), so
/// it never gets here.
pub(crate) fn working_folder(state: &State, thread: &Thread) -> WorkingFolder {
    if let Some(Worktree {
        state: WorktreeState::Ready { path },
        ..
    }) = &thread.worktree
    {
        return WorkingFolder::Worktree(path.clone());
    }
    match thread.project_id.and_then(|id| state.projects.get(&id)) {
        Some(project) => WorkingFolder::Project(project.root.clone()),
        None => WorkingFolder::Home,
    }
}

/// Where `thread_id`'s terminals open ([`State::terminal_place`]).
pub(crate) fn terminal_place(
    state: &State,
    thread_id: ThreadId,
) -> Result<TerminalPlace, DecideError> {
    let thread = existing_thread(state, thread_id)?;
    if hidden(state, thread) {
        return Err(DecideError::ArchivedTerminals(thread_id));
    }
    worktree_there(thread)?;
    // Its agent waits as another's messages do (ADR 0021): it does not run
    // in a half-prepared checkout unasked.
    let failed = |worktree: &Worktree| worktree.setup_failure.is_some();
    if thread.terminal.is_some() && thread.worktree.as_ref().is_some_and(failed) {
        return Err(DecideError::SetupFailed(thread_id));
    }
    Ok(TerminalPlace {
        folder: working_folder(state, thread),
        project: thread
            .project_id
            .and_then(|id| state.projects.get(&id))
            .map(|project| project.root.clone()),
        command: thread.terminal.clone(),
    })
}

/// Nothing, unless `thread`'s worktree is still being made or could not
/// be.
fn worktree_there(thread: &Thread) -> Result<(), DecideError> {
    match thread.worktree.as_ref().map(|worktree| &worktree.state) {
        Some(
            WorktreeState::Creating
            | WorktreeState::Copying { .. }
            | WorktreeState::SettingUp { .. },
        ) => Err(DecideError::WorktreeNotReady(thread.id)),
        Some(WorktreeState::Failed { .. }) => Err(DecideError::WorktreeFailed(thread.id)),
        Some(WorktreeState::Ready { .. }) | None => Ok(()),
    }
}

/// Whether `thread` runs a git action.
fn git_running(thread: &Thread) -> bool {
    thread.git.as_ref().is_some_and(GitRun::running)
}

/// The folder git may change for `thread_id` now (ADR 0017): its working
/// folder, which must be a repository's (its project's, or its ready
/// worktree), while it is not archived and neither a turn nor a git
/// action runs. A git action and staging (which the daemon runs without
/// a decision, as the index is observed, not recorded) both ask this.
pub fn git_folder(state: &State, thread_id: ThreadId) -> Result<WorkingFolder, DecideError> {
    let thread = existing_thread(state, thread_id)?;
    if hidden(state, thread) {
        return Err(DecideError::Archived(thread_id));
    }
    worktree_there(thread)?;
    let folder = working_folder(state, thread);
    if folder == WorkingFolder::Home {
        return Err(DecideError::NoRepository(thread_id));
    }
    if thread.turn.is_some() {
        return Err(DecideError::TurnRunning(thread_id));
    }
    if git_running(thread) {
        return Err(DecideError::GitActionRunning(thread_id));
    }
    Ok(folder)
}

/// Run git action `action` in `thread_id`'s working folder (ADR 0017),
/// which must be a repository's (its project's, or its ready worktree),
/// while neither a turn nor another git action runs. Only a commit takes
/// a message or moves the changes to the thread's own branch.
fn run_git_action(
    state: &State,
    thread_id: ThreadId,
    action: GitAction,
    message: Option<&str>,
    new_branch: bool,
    ctx: DecideContext,
) -> Result<Decision, DecideError> {
    let folder = git_folder(state, thread_id)?;
    let thread = existing_thread(state, thread_id)?;
    // No turn runs now, so every turn there was has ended.
    if let GitAction::UndoTurn { turn } = action
        && !(1..=thread.turns).contains(&turn)
    {
        return Err(DecideError::NoSuchTurn { thread_id, turn });
    }
    // Undo writes files another thread's agent may be working on.
    if let GitAction::UndoTurn { .. } = action
        && let Some((other, _)) = state.threads.iter().find(|(other, thread)| {
            **other != thread_id
                && (thread.turn.is_some() || git_running(thread))
                && working_folder(state, thread) == folder
        })
    {
        return Err(DecideError::FolderInUse(*other));
    }
    let message = message.filter(|_| action.commits());
    if message.is_some_and(|message| message.trim().is_empty()) {
        return Err(DecideError::EmptyMessage);
    }
    Ok(Decision {
        events: vec![Event::GitActionStarted {
            thread_id,
            turn: thread.turns,
            action,
            started_at: ctx.now,
        }],
        effects: vec![Effect::RunGitAction {
            thread_id,
            folder,
            action,
            message: message.map(|message| message.trim().to_owned()),
            new_branch: (new_branch && action.commits()).then(|| crate::thread_branch(thread_id)),
        }],
    })
}

/// `thread_id`'s git action ended: record it, and send the first queued
/// message, unless the queue is paused or the thread is hidden. A report
/// for no running action (twice) changes nothing.
fn end_git_action(
    state: &State,
    thread_id: ThreadId,
    failure: Option<&str>,
    ctx: DecideContext,
) -> Result<Decision, DecideError> {
    let thread = existing_thread(state, thread_id)?;
    if !git_running(thread) {
        return Ok(Decision::default());
    }
    let mut decision = Decision::from(vec![Event::GitActionEnded {
        thread_id,
        turn: thread.turns,
        failure: failure.map(str::to_owned),
    }]);
    let next = thread.queue.first().filter(|_| !thread.queue_paused);
    if let Some(message) =
        next.filter(|_| thread.turn.is_none() && !thread.reading_issue && !hidden(state, thread))
    {
        decision.events.push(Event::QueuedMessageSent {
            thread_id,
            message_id: message.id,
        });
        let started = start_turn(state, thread, &message.message(), ctx);
        decision.events.extend(started.events);
        decision.effects.extend(started.effects);
    }
    Ok(decision)
}

/// Whether `thread`'s setup script runs in its new worktree.
fn setting_up(thread: &Thread) -> bool {
    matches!(
        thread.worktree,
        Some(Worktree {
            state: WorktreeState::SettingUp { .. },
            ..
        })
    )
}

/// Whether `thread`'s worktree is not ready yet: being made, or its setup
/// script runs. Messages wait meanwhile.
fn preparing(thread: &Thread) -> bool {
    creating(thread) || setting_up(thread)
}

/// `thread_id`'s setup script ended (ADR 0021): the worktree is ready.
/// If it succeeded, the first queued message goes there, unless the
/// queue is paused or the thread hidden; if it failed, the queue pauses
/// (in the projection) for the user to decide. A report for no setup
/// running (twice) changes nothing.
fn end_worktree_setup(
    state: &State,
    thread_id: ThreadId,
    failure: Option<&SetupFailure>,
    ctx: DecideContext,
) -> Result<Decision, DecideError> {
    let thread = existing_thread(state, thread_id)?;
    let Some(Worktree {
        state: WorktreeState::SettingUp { path, .. },
        ..
    }) = &thread.worktree
    else {
        return Ok(Decision::default());
    };
    let mut decision = Decision::from(vec![Event::WorktreeSetupEnded {
        thread_id,
        failure: failure.cloned(),
    }]);
    let next = thread
        .queue
        .first()
        .filter(|_| !thread.queue_paused && failure.is_none());
    if let Some(message) = next.filter(|_| thread.turn.is_none() && !hidden(state, thread)) {
        decision.events.push(Event::QueuedMessageSent {
            thread_id,
            message_id: message.id,
        });
        let started = start_turn_in(
            thread,
            &message.message(),
            WorkingFolder::Worktree(path.clone()),
            ctx,
        );
        decision.events.extend(started.events);
        decision.effects.extend(started.effects);
    }
    Ok(decision)
}

/// Whether `thread`'s worktree is being made: by git, or its files
/// copied in.
fn creating(thread: &Thread) -> bool {
    matches!(
        thread.worktree,
        Some(Worktree {
            state: WorktreeState::Creating | WorktreeState::Copying { .. },
            ..
        })
    )
}

/// Retry the step of setting up `thread_id`'s worktree that failed (ADR
/// 0021), with `setup_script` as the settings give it now: make it again
/// if git could not, copy its files in again if that failed, or run the
/// script again if it failed. A failed script with no script now is gone
/// past ([`skip_setup`]). With nothing failed (a second click) nothing
/// changes; while a git action runs in it, the script waits.
fn retry_worktree(
    state: &State,
    thread_id: ThreadId,
    setup_script: Option<&str>,
    ctx: DecideContext,
) -> Result<Decision, DecideError> {
    let thread = existing_thread(state, thread_id)?;
    let (Some(worktree), Some(project)) = (
        thread.worktree.as_ref(),
        thread.project_id.and_then(|id| state.projects.get(&id)),
    ) else {
        return Ok(Decision::default());
    };
    let setup_script = setup_script_of(setup_script);
    let start = match (&worktree.state, &worktree.setup_failure) {
        (WorktreeState::Failed { path: None, .. }, _) => WorktreeStart::Add,
        (
            WorktreeState::Failed {
                path: Some(path), ..
            },
            _,
        ) => WorktreeStart::Copy { path: path.clone() },
        (WorktreeState::Ready { .. }, Some(_)) if setup_script.is_none() => {
            return Ok(skip_setup(state, thread, ctx));
        }
        (WorktreeState::Ready { path }, Some(_)) => {
            if git_running(thread) {
                return Err(DecideError::GitActionRunning(thread_id));
            }
            WorktreeStart::Script { path: path.clone() }
        }
        _ => return Ok(Decision::default()),
    };
    Ok(Decision {
        events: vec![Event::WorktreeRetried {
            thread_id,
            setup_script: setup_script.clone(),
        }],
        effects: vec![Effect::CreateWorktree {
            thread_id,
            repo: project.root.clone(),
            branch: worktree.branch.clone(),
            from: worktree.start.clone(),
            setup_script,
            start,
        }],
    })
}

/// `model` as a thread's own model: trimmed, and none if blank.
fn model_of(model: Option<&str>) -> Option<String> {
    model
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .map(str::to_owned)
}

/// The event that a new thread's own model is `model`, if one was chosen.
fn model_chosen(thread_id: ThreadId, model: &Option<String>) -> Option<Event> {
    model_of(model.as_deref()).map(|model| Event::ThreadModelSet {
        thread_id,
        model: Some(model),
    })
}

/// The title of a new thread asked for as `title`: as typed, or taken from
/// its first message when none was.
fn title_for(title: &str, setup: &ThreadSetup) -> Result<String, DecideError> {
    non_empty(title)
        .or_else(|| setup.message.as_ref().and_then(UserMessage::title))
        .ok_or(DecideError::EmptyTitle)
}

/// The events that a new thread keeps the choices `setup` makes.
fn setup_chosen(thread_id: ThreadId, setup: &ThreadSetup) -> impl Iterator<Item = Event> {
    let mode = setup
        .permission_mode
        .map(|mode| Event::PermissionModeSet { thread_id, mode });
    let effort = setup.effort.as_deref().and_then(non_empty);
    let effort = effort.map(|effort| Event::ThreadEffortSet {
        thread_id,
        effort: Some(effort),
    });
    mode.into_iter().chain(effort)
}

/// `made`, which makes thread `thread_id`, and its first message, if
/// `setup` has one, sent to the thread as `made` leaves it: at once, or
/// queued until its worktree is ready or its issue read.
fn send_first_message(
    state: &State,
    thread_id: ThreadId,
    setup: &ThreadSetup,
    mut made: Decision,
    ctx: DecideContext,
) -> Result<Decision, DecideError> {
    let Some(message) = &setup.message else {
        return Ok(made);
    };
    let mut after = state.clone();
    for event in &made.events {
        after.apply(event);
    }
    let sent = send_message(&after, thread_id, message, ctx)?;
    made.events.extend(sent.events);
    made.effects.extend(sent.effects);
    Ok(made)
}

/// The issue `thread_id` starts from was read as `text`: keep it to go
/// before the first message, and send the first queued one after it,
/// unless the queue is paused or the thread hidden. A report for no issue
/// being read (twice) changes nothing.
fn seed_first_message(
    state: &State,
    thread_id: ThreadId,
    text: &str,
    ctx: DecideContext,
) -> Result<Decision, DecideError> {
    let thread = existing_thread(state, thread_id)?;
    if !thread.reading_issue {
        return Ok(Decision::default());
    }
    let mut decision = Decision::from(vec![Event::FirstMessageSeeded {
        thread_id,
        text: text.to_owned(),
    }]);
    let next = thread.queue.first().filter(|_| !thread.queue_paused);
    if let Some(message) = next.filter(|_| !git_running(thread) && !hidden(state, thread)) {
        decision.events.push(Event::QueuedMessageSent {
            thread_id,
            message_id: message.id,
        });
        let seeded = Thread {
            seed: Some(text.to_owned()),
            ..thread.clone()
        };
        let started = start_turn(state, &seeded, &message.message(), ctx);
        decision.events.extend(started.events);
        decision.effects.extend(started.effects);
    }
    Ok(decision)
}

/// `script` as a setup script: trimmed, and none if blank.
fn setup_script_of(script: Option<&str>) -> Option<String> {
    script
        .map(str::trim)
        .filter(|script| !script.is_empty())
        .map(str::to_owned)
}

/// Go on without `thread`'s failed setup script (ADR 0021): clear the
/// failure, resume the queue and send its first message to the worktree,
/// unless a turn runs or the thread is hidden. With no failure, nothing.
fn skip_setup(state: &State, thread: &Thread, ctx: DecideContext) -> Decision {
    let Some(Worktree {
        state: WorktreeState::Ready { path },
        setup_failure: Some(_),
        ..
    }) = &thread.worktree
    else {
        return Decision::default();
    };
    let thread_id = thread.id;
    let mut decision = Decision::from(vec![Event::WorktreeSetupSkipped { thread_id }]);
    let next = thread.queue.first();
    if let Some(message) =
        next.filter(|_| thread.turn.is_none() && !git_running(thread) && !hidden(state, thread))
    {
        decision.events.push(Event::QueuedMessageSent {
            thread_id,
            message_id: message.id,
        });
        let started = start_turn_in(
            thread,
            &message.message(),
            WorkingFolder::Worktree(path.clone()),
            ctx,
        );
        decision.events.extend(started.events);
        decision.effects.extend(started.effects);
    }
    decision
}

/// The project `project_id`, which must exist and not be archived, for a
/// new thread.
fn open_project(state: &State, project_id: ProjectId) -> Result<&crate::Project, DecideError> {
    let project = state
        .projects
        .get(&project_id)
        .ok_or(DecideError::UnknownProject(project_id))?;
    if project.archived_at.is_some() {
        return Err(DecideError::ArchivedProject {
            name: project.name.clone(),
        });
    }
    Ok(project)
}

/// `thread_id`'s worktree is ready at `path`: record it, and send the
/// first queued message there, unless the queue is paused or the thread is
/// hidden. A report for a worktree not being made (twice, or after it
/// failed) changes nothing.
fn record_worktree(
    state: &State,
    thread_id: ThreadId,
    path: &str,
    ctx: DecideContext,
) -> Result<Decision, DecideError> {
    let thread = existing_thread(state, thread_id)?;
    if !creating(thread) {
        return Ok(Decision::default());
    }
    let mut decision = Decision::from(vec![Event::WorktreeCreated {
        thread_id,
        path: path.to_owned(),
    }]);
    let next = thread.queue.first().filter(|_| !thread.queue_paused);
    if let Some(message) = next.filter(|_| thread.turn.is_none() && !hidden(state, thread)) {
        decision.events.push(Event::QueuedMessageSent {
            thread_id,
            message_id: message.id,
        });
        let started = start_turn_in(
            thread,
            &message.message(),
            WorkingFolder::Worktree(path.to_owned()),
            ctx,
        );
        decision.events.extend(started.events);
        decision.effects.extend(started.effects);
    }
    Ok(decision)
}

/// Start `thread`'s next turn with `message`, and ask for the effect that
/// runs it on the provider: in the thread's working folder, resuming its
/// provider session if it has one.
fn start_turn(
    state: &State,
    thread: &Thread,
    message: &UserMessage,
    ctx: DecideContext,
) -> Decision {
    start_turn_in(thread, message, working_folder(state, thread), ctx)
}

/// [`start_turn`] in `folder`. The thread's first turn carries its seed
/// (the issue it started from) before the message (ADR 0022), or after it
/// when it is a command or skill (`/name …`), which must come first and
/// takes what follows as its arguments.
fn start_turn_in(
    thread: &Thread,
    message: &UserMessage,
    folder: WorkingFolder,
    ctx: DecideContext,
) -> Decision {
    let thread_id = thread.id;
    let turn = thread.turns + 1;
    let mut message = message.clone();
    if let Some(seed) = thread.seed.as_deref().filter(|_| thread.turns == 0) {
        let text = &message.text;
        message.text = if text.trim().is_empty() {
            seed.to_owned()
        } else if text.starts_with('/') {
            format!("{text}\n\n{seed}")
        } else {
            format!("{seed}\n\n{text}")
        };
    }
    Decision {
        events: vec![Event::TurnStarted {
            thread_id,
            turn,
            text: Some(message.text.clone()),
            attachments: message.attachments.clone(),
            started_at: ctx.now,
        }],
        effects: vec![Effect::RunTurn {
            thread_id,
            turn,
            message,
            folder,
            resume: thread.provider_session.clone(),
            auto_resume: thread.auto_resume,
            permission_mode: thread.permission_mode,
            model: thread.model.clone(),
            effort: thread.effort.clone(),
        }],
    }
}

/// Thread `thread`'s queued message `message_id`, if it is queued.
fn queued(thread: &Thread, message_id: u64) -> Option<&QueuedMessage> {
    thread.queue.iter().find(|message| message.id == message_id)
}

/// Thread `thread_id`'s queued message `message_id`, which must be queued
/// and not on its way already (it can no longer be changed).
fn waiting_message(
    state: &State,
    thread_id: ThreadId,
    message_id: u64,
) -> Result<&QueuedMessage, DecideError> {
    let message = queued(existing_thread(state, thread_id)?, message_id).ok_or(
        DecideError::UnknownQueuedMessage {
            thread_id,
            message_id,
        },
    )?;
    if message.sending {
        return Err(DecideError::QueuedMessageSending { message_id });
    }
    Ok(message)
}

/// Ask the provider to interrupt the thread's running turn. A turn that
/// has already ended (the click raced its end) is nothing to stop; one
/// being stopped is asked again, without a new event, in case the first
/// request did not take.
fn stop_turn(state: &State, thread_id: ThreadId) -> Result<Decision, DecideError> {
    let thread = existing_thread(state, thread_id)?;
    let Some(current) = &thread.turn else {
        return Ok(Decision::default());
    };
    Ok(stop_running(thread, current))
}

/// Stop `thread`'s running turn `current`: recorded once, asked again.
fn stop_running(thread: &Thread, current: &CurrentTurn) -> Decision {
    Decision {
        events: unless(current.stopping, || Event::TurnStopRequested {
            thread_id: thread.id,
            turn: current.turn,
        }),
        effects: vec![Effect::StopTurn {
            thread_id: thread.id,
            turn: current.turn,
        }],
    }
}

pub(crate) fn existing_thread(state: &State, id: ThreadId) -> Result<&Thread, DecideError> {
    state.threads.get(&id).ok_or(DecideError::UnknownThread(id))
}

/// Whether `thread` works, or will as soon as it can: a turn runs, or a
/// message waits for its worktree, its issue or git, not for the user (who
/// paused the queue, or has to retry a worktree that failed).
pub(crate) fn at_work(thread: &Thread) -> bool {
    let worktree_failed = matches!(
        thread.worktree,
        Some(Worktree {
            state: WorktreeState::Failed { .. },
            ..
        })
    );
    let waits = !thread.queue.is_empty() && !thread.queue_paused && !worktree_failed;
    thread.turn.is_some() || waits
}

/// `decision` as an answer to `request`, if it fits the request's kind:
/// allow or deny for a tool call; for questions, one answer per question
/// from the options it offers (at most one for a single choice), or a
/// deny; for a plan, accepted, sent back (feedback with nothing in it is
/// none) or denied.
fn fit_answer(
    request: &ApprovalRequest,
    decision: &ApprovalDecision,
) -> Result<ApprovalDecision, DecideError> {
    let invalid = |reason: &str| DecideError::InvalidAnswer {
        request_id: request.request_id.clone(),
        reason: reason.to_owned(),
    };
    match (&request.kind, decision) {
        (RequestKind::Tool, ApprovalDecision::AllowAlways) if request.always.is_some() => {
            Ok(decision.clone())
        }
        (RequestKind::Tool, ApprovalDecision::AllowAlways) => {
            Err(invalid("it offers nothing to always allow"))
        }
        (RequestKind::Tool, ApprovalDecision::Allow | ApprovalDecision::Deny)
        | (RequestKind::Threads(_), ApprovalDecision::Allow | ApprovalDecision::Deny)
        | (RequestKind::Question { .. } | RequestKind::Plan { .. }, ApprovalDecision::Deny)
        | (
            RequestKind::Plan { .. },
            ApprovalDecision::ApprovePlan {
                mode: PermissionMode::Default | PermissionMode::AcceptEdits,
            },
        ) => Ok(decision.clone()),
        (RequestKind::Plan { .. }, ApprovalDecision::KeepPlanning { feedback }) => {
            Ok(ApprovalDecision::KeepPlanning {
                feedback: feedback.as_deref().and_then(non_empty),
            })
        }
        (RequestKind::Question { questions }, ApprovalDecision::Answer { answers }) => {
            if answers.len() != questions.len() {
                return Err(invalid("it needs one answer per question"));
            }
            let mut fitted = Vec::with_capacity(answers.len());
            for (question, answer) in questions.iter().zip(answers) {
                if answer
                    .chosen
                    .iter()
                    .any(|label| !question.options.iter().any(|option| option.label == *label))
                {
                    return Err(invalid(
                        "an answer chose an option its question does not offer",
                    ));
                }
                if !question.multi_select && answer.chosen.len() > 1 {
                    return Err(invalid("a question with one choice got several"));
                }
                if (1..answer.chosen.len())
                    .any(|at| answer.chosen[..at].contains(&answer.chosen[at]))
                {
                    return Err(invalid("an answer chose the same option twice"));
                }
                fitted.push(crate::Answer {
                    chosen: answer.chosen.clone(),
                    other: answer.other.as_deref().and_then(non_empty),
                });
            }
            Ok(ApprovalDecision::Answer { answers: fitted })
        }
        (RequestKind::Tool, _) => Err(invalid("a tool call is allowed or denied")),
        (RequestKind::Threads(_), _) => Err(invalid("new threads are allowed or denied")),
        (RequestKind::Question { .. }, _) => Err(invalid("questions take their answers")),
        (RequestKind::Plan { .. }, _) => Err(invalid("a plan is approved or sent back")),
    }
}

/// Thread `thread_id`'s running turn, which must be number `turn`.
pub(crate) fn current_turn(
    state: &State,
    thread_id: ThreadId,
    turn: u64,
) -> Result<&CurrentTurn, DecideError> {
    existing_thread(state, thread_id)?
        .turn
        .as_ref()
        .filter(|current| current.turn == turn)
        .ok_or(DecideError::NotCurrentTurn { thread_id, turn })
}

/// Whether request `request_id` waits for an answer in `current`.
pub(crate) fn waits(current: &CurrentTurn, request_id: &str) -> bool {
    current
        .approvals
        .iter()
        .any(|pending| pending.request.request_id == request_id)
}

/// The events that cancel every approval still waiting in `current`, as
/// its turn ends: nobody can answer them once it has.
fn cancel_approvals(thread_id: ThreadId, current: &CurrentTurn) -> Vec<Event> {
    current
        .approvals
        .iter()
        .map(|pending| Event::ApprovalResolved {
            thread_id,
            turn: current.turn,
            request_id: pending.request.request_id.clone(),
            outcome: ApprovalOutcome::Cancelled,
        })
        .collect()
}

/// What stops a deleted thread's provider process: nothing for a thread
/// that never ran a turn (it has none), else [`Effect::EndRun`], which
/// changes nothing if its process has already stopped.
fn end_run(thread: &Thread) -> Option<Effect> {
    (thread.turns > 0).then_some(Effect::EndRun {
        thread_id: thread.id,
    })
}

/// What a deleted thread leaves to do: stop its provider process
/// ([`end_run`]), then remove its worktree ([`remove_worktree`]).
fn deleted_effects(state: &State, thread: &Thread) -> impl Iterator<Item = Effect> {
    end_run(thread)
        .into_iter()
        .chain(remove_worktree(state, thread))
}

/// What removes a deleted thread's worktree and branch, if it has one:
/// at its recorded folder once ready; while it is being made or after it
/// failed (perhaps half made), wherever the executor made it. Archiving
/// keeps it, so an archived thread can come back to it.
fn remove_worktree(state: &State, thread: &Thread) -> Option<Effect> {
    let worktree = thread.worktree.as_ref()?;
    let project = state.projects.get(&thread.project_id?)?;
    let path = match &worktree.state {
        WorktreeState::Ready { path }
        | WorktreeState::Copying { path }
        | WorktreeState::SettingUp { path, .. } => Some(path.clone()),
        WorktreeState::Failed { path, .. } => path.clone(),
        WorktreeState::Creating => None,
    };
    Some(Effect::RemoveWorktree {
        thread_id: thread.id,
        repo: project.root.clone(),
        path,
        branch: worktree
            .start
            .makes_branch()
            .then(|| worktree.branch.clone()),
    })
}

/// Whether `thread` is hidden: archived, or in an archived project.
fn hidden(state: &State, thread: &Thread) -> bool {
    thread.archived_at.is_some()
        || thread
            .project_id
            .and_then(|id| state.projects.get(&id))
            .is_some_and(|project| project.archived_at.is_some())
}

/// What hiding `thread` (archiving it or its project) commits before it
/// is hidden: its queue cleared and, if its turn waits for approvals
/// nobody will see, those cancelled (claude told no) and the turn stopped.
/// A running turn otherwise goes on; the thread is fully archived when
/// it ends.
fn hide(thread: &Thread) -> Decision {
    let mut decision = Decision::from(clear_queue(thread));
    if let Some(current) = thread.turn.as_ref().filter(|t| !t.approvals.is_empty()) {
        for pending in &current.approvals {
            let request_id = pending.request.request_id.clone();
            decision.events.push(Event::ApprovalResolved {
                thread_id: thread.id,
                turn: current.turn,
                request_id: request_id.clone(),
                outcome: ApprovalOutcome::Cancelled,
            });
            decision.effects.push(Effect::AnswerApproval {
                thread_id: thread.id,
                turn: current.turn,
                request_id,
                decision: ApprovalDecision::Deny,
            });
        }
        let stopped = stop_running(thread, current);
        decision.events.extend(stopped.events);
        decision.effects.extend(stopped.effects);
    }
    decision
}

/// Every message in `thread`'s queue taken out unsent, one on its way
/// too (archiving).
fn clear_queue(thread: &Thread) -> Vec<Event> {
    let thread_id = thread.id;
    let mut events = Vec::new();
    if thread.queue.iter().any(|message| !message.sending) {
        events.push(Event::QueueCleared { thread_id });
    }
    events.extend(
        thread
            .queue
            .iter()
            .filter(|message| message.sending)
            .map(|message| Event::QueuedMessageRemoved {
                thread_id,
                message_id: message.id,
            }),
    );
    events
}

/// Delete `project_id` and its threads (see [`Command::DeleteProject`]),
/// stopping their provider processes.
fn delete_project(
    state: &State,
    project_id: ProjectId,
    shown: &[ThreadId],
) -> Result<Decision, DecideError> {
    // A retry of a delete that went through changes nothing.
    if state.project_deleted(project_id) {
        return Ok(Decision::default());
    }
    let project = state
        .projects
        .get(&project_id)
        .ok_or(DecideError::UnknownProject(project_id))?;
    let threads: Vec<&Thread> = state
        .threads
        .values()
        .filter(|thread| thread.project_id == Some(project_id))
        .collect();
    if threads.iter().any(|thread| !shown.contains(&thread.id)) {
        return Err(DecideError::ProjectHasUnseenThreads {
            name: project.name.clone(),
        });
    }
    Ok(Decision {
        events: threads
            .iter()
            .map(|thread| Event::ThreadDeleted {
                thread_id: thread.id,
            })
            .chain([Event::ProjectDeleted { project_id }])
            .collect(),
        effects: threads
            .iter()
            .flat_map(|thread| deleted_effects(state, thread))
            .collect(),
    })
}

/// `event()`, unless `already` holds: then nothing happens.
/// A thread is listed only with its project: to bring `thread` back from
/// an archived project, the project comes back, and the project's other
/// threads it hid are archived on their own, as of when the project was,
/// so they stay hidden. Nothing for a thread in no project or in one that
/// is not archived.
fn unarchive_project_for(state: &State, thread: &Thread) -> Vec<Event> {
    let Some(project) = thread.project_id.and_then(|id| state.projects.get(&id)) else {
        return Vec::new();
    };
    let Some(archived_at) = project.archived_at else {
        return Vec::new();
    };
    let mut events: Vec<Event> = state
        .threads
        .values()
        .filter(|other| {
            other.project_id == Some(project.id)
                && other.id != thread.id
                && other.archived_at.is_none()
        })
        .map(|other| Event::ThreadArchived {
            thread_id: other.id,
            archived_at,
        })
        .collect();
    events.push(Event::ProjectUnarchived {
        project_id: project.id,
    });
    events
}

fn unless(already: bool, event: impl FnOnce() -> Event) -> Vec<Event> {
    if already { Vec::new() } else { vec![event()] }
}

fn validated_title(title: &str) -> Result<String, DecideError> {
    non_empty(title).ok_or(DecideError::EmptyTitle)
}

fn validated_project_name(name: &str) -> Result<String, DecideError> {
    non_empty(name).ok_or(DecideError::EmptyProjectName)
}

/// `text` trimmed, unless nothing is left.
fn non_empty(text: &str) -> Option<String> {
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::root::abs;
    use crate::{
        Attachment, Entry, GitRunState, GitStep, IssueRef, StartFrom, Subject, TranscriptItem,
        fold_turns,
    };

    /// What `decide` commits for `command`: its events. None of the
    /// commands these tests send asks for an effect.
    fn events_of(
        state: &State,
        command: &Command,
        ctx: DecideContext,
    ) -> Result<Vec<Event>, DecideError> {
        decide(state, command, ctx).map(|decision| {
            assert_eq!(decision.effects, [], "{command:?} asked for an effect");
            decision.events
        })
    }

    fn ctx(id: u64) -> DecideContext {
        DecideContext {
            now: Timestamp::from_millis(1_000),
            next_thread_id: ThreadId::new(id),
            next_project_id: ProjectId::new(id),
        }
    }

    /// `state` after `commands`, each decided with the next free ids.
    fn after(commands: &[Command]) -> State {
        let mut state = State::default();
        for (index, command) in commands.iter().enumerate() {
            for event in events_of(&state, command, ctx(index as u64 + 1)).unwrap() {
                state.apply(&event);
            }
        }
        state
    }

    fn create_project(root: &str) -> Command {
        Command::CreateProject {
            root: root.into(),
            name: None,
        }
    }

    #[test]
    fn create_thread_emits_created_event_with_trimmed_title() {
        let events = events_of(
            &State::default(),
            &Command::CreateThread {
                setup: Default::default(),
                issue: None,
                model: None,
                title: "  Fix login  ".into(),
                project_id: None,
            },
            ctx(7),
        )
        .unwrap();

        assert_eq!(
            events,
            vec![Event::ThreadCreated {
                thread_id: ThreadId::new(7),
                project_id: None,
                title: "Fix login".into(),
                created_at: Timestamp::from_millis(1_000),
                created_by: None,
            }]
        );
    }

    #[test]
    fn empty_title_is_rejected() {
        let result = events_of(
            &State::default(),
            &Command::CreateThread {
                setup: Default::default(),
                issue: None,
                model: None,
                title: "   ".into(),
                project_id: None,
            },
            ctx(1),
        );
        assert_eq!(result, Err(DecideError::EmptyTitle));
    }

    #[test]
    fn renaming_unknown_thread_is_rejected() {
        let result = events_of(
            &State::default(),
            &Command::RenameThread {
                thread_id: ThreadId::new(9),
                title: "x".into(),
            },
            ctx(1),
        );
        assert_eq!(result, Err(DecideError::UnknownThread(ThreadId::new(9))));
    }

    #[test]
    fn applying_events_builds_the_projection() {
        let state = after(&[
            Command::CreateThread {
                setup: Default::default(),
                issue: None,
                model: None,
                title: "First".into(),
                project_id: None,
            },
            Command::RenameThread {
                thread_id: ThreadId::new(1),
                title: "Renamed".into(),
            },
        ]);
        assert_eq!(state.threads[&ThreadId::new(1)].title, "Renamed");
    }

    #[test]
    fn a_project_is_named_after_its_folder_unless_named() {
        let events = events_of(
            &State::default(),
            &create_project(&format!(" {} ", abs("work/oneiric/"))),
            ctx(3),
        )
        .unwrap();
        assert_eq!(
            events,
            vec![Event::ProjectCreated {
                project_id: ProjectId::new(3),
                name: "oneiric".into(),
                root: ProjectRoot::from_stored(abs("work/oneiric")),
                created_at: Timestamp::from_millis(1_000),
            }]
        );
        let named = Command::CreateProject {
            root: abs("work/oneiric"),
            name: Some("  Oneiric app ".into()),
        };
        let [Event::ProjectCreated { ref name, .. }] =
            events_of(&State::default(), &named, ctx(1)).unwrap()[..]
        else {
            panic!("expected one ProjectCreated");
        };
        assert_eq!(name, "Oneiric app");
    }

    #[test]
    fn a_project_needs_an_absolute_folder_and_a_name() {
        let refused = |command: Command| events_of(&State::default(), &command, ctx(1));
        assert_eq!(
            refused(create_project("oneiric")),
            Err(DecideError::RelativeRoot("oneiric".into()))
        );
        assert_eq!(refused(create_project(" ")), Err(DecideError::EmptyRoot));
        assert_eq!(
            refused(Command::CreateProject {
                root: abs("work"),
                name: Some(" ".into()),
            }),
            Err(DecideError::EmptyProjectName)
        );
    }

    /// No two projects share a folder, however it is spelled.
    #[test]
    fn a_folder_is_one_project() {
        let state = after(&[create_project(&abs("work/oneiric"))]);
        let again = format!("{}/", abs("work/oneiric"));
        let refused = events_of(&state, &create_project(&again), ctx(2));
        assert_eq!(
            refused,
            Err(DecideError::DuplicateRoot {
                root: ProjectRoot::from_stored(abs("work/oneiric")),
                name: "oneiric".into(),
            })
        );
        // The reason a client shows names the folder and its project.
        assert_eq!(
            refused.unwrap_err().to_string(),
            format!("{} is already the project \"oneiric\"", abs("work/oneiric"))
        );
        assert!(events_of(&state, &create_project(&abs("work/other")), ctx(2)).is_ok());
    }

    #[test]
    fn a_project_can_be_renamed_but_not_to_nothing() {
        let state = after(&[
            create_project(&abs("work/oneiric")),
            Command::RenameProject {
                project_id: ProjectId::new(1),
                name: " Renamed ".into(),
            },
        ]);
        assert_eq!(state.projects[&ProjectId::new(1)].name, "Renamed");
        let rename = |id: u64, name: &str| Command::RenameProject {
            project_id: ProjectId::new(id),
            name: name.into(),
        };
        assert_eq!(
            events_of(&state, &rename(1, ""), ctx(3)),
            Err(DecideError::EmptyProjectName)
        );
        assert_eq!(
            events_of(&state, &rename(4, "x"), ctx(3)),
            Err(DecideError::UnknownProject(ProjectId::new(4)))
        );
    }

    #[test]
    fn a_thread_belongs_to_an_existing_project_or_none() {
        let state = after(&[create_project(&abs("work/oneiric"))]);
        let in_project = |id: u64| Command::CreateThread {
            setup: Default::default(),
            issue: None,
            model: None,
            title: "Fix login".into(),
            project_id: Some(ProjectId::new(id)),
        };
        let [Event::ThreadCreated { project_id, .. }] =
            events_of(&state, &in_project(1), ctx(2)).unwrap()[..]
        else {
            panic!("expected one ThreadCreated");
        };
        assert_eq!(project_id, Some(ProjectId::new(1)));
        assert_eq!(
            events_of(&state, &in_project(2), ctx(2)),
            Err(DecideError::UnknownProject(ProjectId::new(2)))
        );
    }

    #[test]
    fn every_event_names_its_subject() {
        let state = after(&[
            create_project(&abs("work/oneiric")),
            Command::CreateThread {
                setup: Default::default(),
                issue: None,
                model: None,
                title: "t".into(),
                project_id: Some(ProjectId::new(1)),
            },
        ]);
        let thread = &state.threads[&ThreadId::new(2)];
        assert_eq!(thread.project_id, Some(ProjectId::new(1)));
        let renamed = Event::ThreadRenamed {
            thread_id: thread.id,
            title: "x".into(),
        };
        assert_eq!(renamed.subject(), Subject::Thread(ThreadId::new(2)));
        let renamed = Event::ProjectRenamed {
            project_id: ProjectId::new(1),
            name: "x".into(),
        };
        assert_eq!(renamed.subject(), Subject::Project(ProjectId::new(1)));
    }

    fn archive_thread(id: u64) -> Command {
        Command::ArchiveThread {
            thread_id: ThreadId::new(id),
        }
    }

    fn archive_project(id: u64) -> Command {
        Command::ArchiveProject {
            project_id: ProjectId::new(id),
        }
    }

    /// Archiving hides, and unarchiving brings back: it is a time on the
    /// row, and nothing else changes.
    #[test]
    fn a_thread_is_archived_and_unarchived() {
        let state = after(&[Command::CreateThread {
            setup: Default::default(),
            issue: None,
            model: None,
            title: "t".into(),
            project_id: None,
        }]);
        let events = events_of(&state, &archive_thread(1), ctx(2)).unwrap();
        assert_eq!(
            events,
            vec![Event::ThreadArchived {
                thread_id: ThreadId::new(1),
                archived_at: Timestamp::from_millis(1_000),
            }]
        );
        let mut state = state;
        state.apply(&events[0]);
        assert_eq!(
            state.threads[&ThreadId::new(1)].archived_at,
            Some(Timestamp::from_millis(1_000))
        );
        let unarchive = Command::UnarchiveThread {
            thread_id: ThreadId::new(1),
        };
        let events = events_of(&state, &unarchive, ctx(3)).unwrap();
        assert_eq!(
            events,
            vec![Event::ThreadUnarchived {
                thread_id: ThreadId::new(1),
            }]
        );
        state.apply(&events[0]);
        assert_eq!(state.threads[&ThreadId::new(1)].archived_at, None);
    }

    /// Archiving what is archived, or unarchiving what is not, changes
    /// nothing and is not an error: a second click, or a retry, is fine.
    #[test]
    fn repeating_an_archive_changes_nothing() {
        let state = after(&[
            create_project(&abs("work/oneiric")),
            Command::CreateThread {
                setup: Default::default(),
                issue: None,
                model: None,
                title: "t".into(),
                project_id: None,
            },
            archive_project(1),
            archive_thread(2),
        ]);
        assert_eq!(events_of(&state, &archive_project(1), ctx(5)), Ok(vec![]));
        assert_eq!(events_of(&state, &archive_thread(2), ctx(5)), Ok(vec![]));
        let fresh = after(&[create_project(&abs("work/oneiric"))]);
        let unarchive = Command::UnarchiveProject {
            project_id: ProjectId::new(1),
        };
        assert_eq!(events_of(&fresh, &unarchive, ctx(2)), Ok(vec![]));
    }

    #[test]
    fn only_existing_projects_and_threads_are_archived() {
        let state = State::default();
        assert_eq!(
            events_of(&state, &archive_thread(4), ctx(1)),
            Err(DecideError::UnknownThread(ThreadId::new(4)))
        );
        assert_eq!(
            events_of(&state, &archive_project(4), ctx(1)),
            Err(DecideError::UnknownProject(ProjectId::new(4)))
        );
        let unarchive = Command::UnarchiveThread {
            thread_id: ThreadId::new(4),
        };
        assert_eq!(
            events_of(&state, &unarchive, ctx(1)),
            Err(DecideError::UnknownThread(ThreadId::new(4)))
        );
    }

    /// A thread is listed only with its project, so unarchiving one in an
    /// archived project brings the project back, but that thread alone:
    /// the project's other threads it hid stay hidden, each archived on its
    /// own as of when the project was. One archived before keeps its time.
    #[test]
    fn unarchiving_a_thread_in_an_archived_project_brings_back_that_thread_alone() {
        let in_project = |title: &str| Command::CreateThread {
            setup: Default::default(),
            issue: None,
            model: None,
            title: title.into(),
            project_id: Some(ProjectId::new(1)),
        };
        let state = after(&[
            create_project(&abs("work/oneiric")),
            in_project("opened"),
            in_project("hidden with the project"),
            in_project("archived before"),
            archive_thread(4),
            archive_project(1),
        ]);
        let later = DecideContext {
            now: Timestamp::from_millis(5_000),
            ..ctx(7)
        };
        let unarchive = |id| Command::UnarchiveThread {
            thread_id: ThreadId::new(id),
        };

        let events = events_of(&state, &unarchive(2), later).unwrap();
        assert_eq!(
            events,
            vec![
                Event::ThreadArchived {
                    thread_id: ThreadId::new(3),
                    archived_at: Timestamp::from_millis(1_000),
                },
                Event::ProjectUnarchived {
                    project_id: ProjectId::new(1),
                },
            ]
        );

        // An archived thread there comes back too.
        let events = events_of(&state, &unarchive(4), later).unwrap();
        assert_eq!(
            events,
            vec![
                Event::ThreadArchived {
                    thread_id: ThreadId::new(2),
                    archived_at: Timestamp::from_millis(1_000),
                },
                Event::ThreadArchived {
                    thread_id: ThreadId::new(3),
                    archived_at: Timestamp::from_millis(1_000),
                },
                Event::ProjectUnarchived {
                    project_id: ProjectId::new(1),
                },
                Event::ThreadUnarchived {
                    thread_id: ThreadId::new(4),
                },
            ]
        );
    }

    /// An archived project's threads are hidden with it; they keep their
    /// own archived times, so unarchiving the project brings back exactly
    /// the threads it hid. No thread is started in it until it is back.
    #[test]
    fn an_archived_project_takes_no_new_threads() {
        let mut state = after(&[
            create_project(&abs("work/oneiric")),
            Command::CreateThread {
                setup: Default::default(),
                issue: None,
                model: None,
                title: "t".into(),
                project_id: Some(ProjectId::new(1)),
            },
            archive_project(1),
        ]);
        assert_eq!(
            state.projects[&ProjectId::new(1)].archived_at,
            Some(Timestamp::from_millis(1_000))
        );
        assert_eq!(state.threads[&ThreadId::new(2)].archived_at, None);
        let create = Command::CreateThread {
            setup: Default::default(),
            issue: None,
            model: None,
            title: "new".into(),
            project_id: Some(ProjectId::new(1)),
        };
        let refused = events_of(&state, &create, ctx(4));
        assert_eq!(
            refused,
            Err(DecideError::ArchivedProject {
                name: "oneiric".into()
            })
        );
        assert_eq!(
            refused.unwrap_err().to_string(),
            "the project \"oneiric\" is archived"
        );
        let unarchive = Command::UnarchiveProject {
            project_id: ProjectId::new(1),
        };
        for event in events_of(&state, &unarchive, ctx(4)).unwrap() {
            assert_eq!(event.subject(), Subject::Project(ProjectId::new(1)));
            state.apply(&event);
        }
        assert!(events_of(&state, &create, ctx(5)).is_ok());
    }

    fn delete_thread(id: u64) -> Command {
        Command::DeleteThread {
            thread_id: ThreadId::new(id),
        }
    }

    fn delete_project(id: u64, threads: &[u64]) -> Command {
        Command::DeleteProject {
            project_id: ProjectId::new(id),
            thread_ids: threads.iter().copied().map(ThreadId::new).collect(),
        }
    }

    /// A deleted thread is gone from the projection; a later delete of it
    /// (a retry) is accepted and changes nothing.
    #[test]
    fn a_deleted_thread_is_gone() {
        let mut state = after(&[Command::CreateThread {
            setup: Default::default(),
            issue: None,
            model: None,
            title: "t".into(),
            project_id: None,
        }]);
        let events = events_of(&state, &delete_thread(1), ctx(2)).unwrap();
        assert_eq!(
            events,
            vec![Event::ThreadDeleted {
                thread_id: ThreadId::new(1)
            }]
        );
        assert_eq!(events[0].subject(), Subject::Thread(ThreadId::new(1)));
        state.apply(&events[0]);
        assert!(state.threads.is_empty());
        assert_eq!(events_of(&state, &delete_thread(1), ctx(3)), Ok(vec![]));
        // A deleted thread takes no other command.
        let rename = Command::RenameThread {
            thread_id: ThreadId::new(1),
            title: "x".into(),
        };
        assert_eq!(
            events_of(&state, &rename, ctx(3)),
            Err(DecideError::UnknownThread(ThreadId::new(1)))
        );
        // A thread that never existed is not "already deleted".
        assert_eq!(
            events_of(&state, &delete_thread(2), ctx(3)),
            Err(DecideError::UnknownThread(ThreadId::new(2)))
        );
    }

    /// Ids are never reused: a new thread or project after the newest was
    /// deleted gets the next id, not the deleted one's.
    #[test]
    fn deleted_ids_are_not_reused() {
        let mut state = after(&[
            create_project(&abs("work/a")),
            Command::CreateThread {
                setup: Default::default(),
                issue: None,
                model: None,
                title: "t".into(),
                project_id: None,
            },
        ]);
        assert_eq!(state.next_thread_id(), ThreadId::new(3));
        for event in events_of(&state, &delete_thread(2), ctx(3)).unwrap() {
            state.apply(&event);
        }
        for event in events_of(&state, &delete_project(1, &[]), ctx(3)).unwrap() {
            state.apply(&event);
        }
        assert!(state.projects.is_empty() && state.threads.is_empty());
        assert_eq!(state.next_thread_id(), ThreadId::new(3));
        assert_eq!(state.next_project_id(), ProjectId::new(2));
        assert_eq!(State::default().next_thread_id(), ThreadId::new(1));
    }

    /// Deleting a project deletes its threads with it, archived ones too,
    /// all in one decision; the folder is not the daemon's to touch.
    #[test]
    fn deleting_a_project_deletes_its_threads() {
        let state = after(&[
            create_project(&abs("work/a")),
            Command::CreateThread {
                setup: Default::default(),
                issue: None,
                model: None,
                title: "t".into(),
                project_id: Some(ProjectId::new(1)),
            },
            Command::CreateThread {
                setup: Default::default(),
                issue: None,
                model: None,
                title: "loose".into(),
                project_id: None,
            },
            Command::CreateThread {
                setup: Default::default(),
                issue: None,
                model: None,
                title: "u".into(),
                project_id: Some(ProjectId::new(1)),
            },
            archive_thread(4),
        ]);
        let events = events_of(&state, &delete_project(1, &[2, 4]), ctx(6)).unwrap();
        assert_eq!(
            events,
            vec![
                Event::ThreadDeleted {
                    thread_id: ThreadId::new(2)
                },
                Event::ThreadDeleted {
                    thread_id: ThreadId::new(4)
                },
                Event::ProjectDeleted {
                    project_id: ProjectId::new(1)
                },
            ]
        );
        let mut state = state;
        for event in &events {
            state.apply(event);
        }
        assert_eq!(state.threads.len(), 1, "the thread in no project stays");
        assert_eq!(
            events_of(&state, &delete_project(1, &[]), ctx(7)),
            Ok(vec![])
        );
    }

    /// The delete names the threads the user was shown; a thread started
    /// in the project since refuses it, so nothing unseen is deleted.
    #[test]
    fn a_project_with_threads_the_user_was_not_shown_is_not_deleted() {
        let state = after(&[
            create_project(&abs("work/a")),
            Command::CreateThread {
                setup: Default::default(),
                issue: None,
                model: None,
                title: "seen".into(),
                project_id: Some(ProjectId::new(1)),
            },
            Command::CreateThread {
                setup: Default::default(),
                issue: None,
                model: None,
                title: "new".into(),
                project_id: Some(ProjectId::new(1)),
            },
        ]);
        let refused = events_of(&state, &delete_project(1, &[2]), ctx(4));
        assert_eq!(
            refused,
            Err(DecideError::ProjectHasUnseenThreads { name: "a".into() })
        );
        assert_eq!(
            refused.unwrap_err().to_string(),
            "the project \"a\" has threads that were not shown when deleting it was confirmed"
        );
        // Naming threads that are elsewhere or gone is harmless.
        assert!(events_of(&state, &delete_project(1, &[2, 3, 9]), ctx(4)).is_ok());
        assert_eq!(
            events_of(&state, &delete_project(5, &[]), ctx(4)),
            Err(DecideError::UnknownProject(ProjectId::new(5)))
        );
    }

    // Turns.

    fn thread_in_no_project() -> State {
        after(&[Command::CreateThread {
            setup: Default::default(),
            issue: None,
            model: None,
            title: "t".into(),
            project_id: None,
        }])
    }

    fn send(thread: u64, text: &str) -> Command {
        Command::SendMessage {
            thread_id: ThreadId::new(thread),
            message: text.into(),
        }
    }

    fn end(turn: u64, outcome: TurnOutcome) -> Command {
        Command::EndTurn {
            model: None,
            thread_id: ThreadId::new(1),
            turn,
            outcome,
            reply: None,
            usage: None,
        }
    }

    /// `state` after `command`, which must be accepted.
    fn then(mut state: State, command: &Command, at: u64) -> State {
        let decision = decide(&state, command, ctx_at(at)).unwrap();
        for event in &decision.events {
            state.apply(event);
        }
        state
    }

    fn ctx_at(millis: u64) -> DecideContext {
        DecideContext {
            now: Timestamp::from_millis(millis),
            ..ctx(99)
        }
    }

    fn status(state: &State) -> crate::ThreadStatus {
        state.threads[&ThreadId::new(1)].status()
    }

    #[test]
    fn a_message_starts_a_turn_and_asks_for_its_run_in_the_home_folder() {
        let state = thread_in_no_project();
        let decision = decide(&state, &send(1, "  hello\n"), ctx_at(5)).unwrap();
        assert_eq!(
            decision,
            Decision {
                events: vec![Event::TurnStarted {
                    attachments: Vec::new(),
                    thread_id: ThreadId::new(1),
                    turn: 1,
                    text: Some("  hello\n".into()),
                    started_at: Timestamp::from_millis(5),
                }],
                effects: vec![Effect::RunTurn {
                    effort: None,
                    model: None,
                    thread_id: ThreadId::new(1),
                    turn: 1,
                    message: "  hello\n".into(),
                    folder: WorkingFolder::Home,
                    resume: None,
                    auto_resume: None,
                    permission_mode: None,
                }],
            }
        );
        let state = then(state, &send(1, "  hello\n"), 5);
        assert_eq!(status(&state), crate::ThreadStatus::Running);
    }

    #[test]
    fn a_thread_in_a_project_runs_in_its_root_and_resumes_its_session() {
        let state = after(&[
            create_project(&abs("work/app")),
            Command::CreateThread {
                setup: Default::default(),
                issue: None,
                model: None,
                title: "t".into(),
                project_id: Some(ProjectId::new(1)),
            },
        ]);
        let state = then(
            state,
            &Command::RecordProviderSession {
                thread_id: ThreadId::new(2),
                session_id: "s-1".into(),
            },
            1,
        );
        let decision = decide(&state, &send(2, "hi"), ctx_at(2)).unwrap();
        assert_eq!(
            decision.effects,
            vec![Effect::RunTurn {
                effort: None,
                model: None,
                thread_id: ThreadId::new(2),
                turn: 1,
                message: "hi".into(),
                folder: WorkingFolder::Project(ProjectRoot::from_stored(abs("work/app"))),
                resume: Some("s-1".into()),
                auto_resume: None,
                permission_mode: None,
            }]
        );
    }

    #[test]
    fn a_message_needs_a_thread_and_text() {
        let state = thread_in_no_project();
        assert_eq!(
            decide(&state, &send(9, "hi"), ctx(2)),
            Err(DecideError::UnknownThread(ThreadId::new(9)))
        );
        assert_eq!(
            decide(&state, &send(1, " \n\t"), ctx(2)),
            Err(DecideError::EmptyMessage)
        );
        let state = then(state, &send(1, "hi"), 3);
        assert_eq!(
            decide(&state, &send(1, " "), ctx(4)),
            Err(DecideError::EmptyMessage)
        );
    }

    // The queue.

    fn queue_of(state: &State) -> Vec<(u64, &str, bool)> {
        state.threads[&ThreadId::new(1)]
            .queue
            .iter()
            .map(|m| (m.id, m.text.as_str(), m.sending))
            .collect()
    }

    fn paused(state: &State) -> bool {
        state.threads[&ThreadId::new(1)].queue_paused
    }

    fn run_turn(turn: u64, text: &str) -> Effect {
        Effect::RunTurn {
            effort: None,
            model: None,
            thread_id: ThreadId::new(1),
            turn,
            message: text.into(),
            folder: WorkingFolder::Home,
            resume: None,
            auto_resume: None,
            permission_mode: None,
        }
    }

    /// A thread running turn 1, with "a" and "b" queued.
    fn with_two_queued() -> State {
        let state = then(thread_in_no_project(), &send(1, "hi"), 3);
        let state = then(state, &send(1, "a"), 4);
        then(state, &send(1, "b"), 5)
    }

    fn queued_command(id: u64) -> (Command, Command) {
        let thread_id = ThreadId::new(1);
        (
            Command::SendQueuedMessageNow {
                thread_id,
                message_id: id,
            },
            Command::RemoveQueuedMessage {
                thread_id,
                message_id: id,
            },
        )
    }

    #[test]
    fn a_message_sent_while_a_turn_runs_is_queued() {
        let state = then(thread_in_no_project(), &send(1, "hi"), 3);
        assert_eq!(
            decide(&state, &send(1, " next\n"), ctx(4)),
            Ok(Decision::from(vec![Event::MessageQueued {
                attachments: Vec::new(),
                thread_id: ThreadId::new(1),
                message_id: 1,
                text: " next\n".into(),
            }]))
        );
        let state = with_two_queued();
        assert_eq!(queue_of(&state), [(1, "a", false), (2, "b", false)]);
        assert_eq!(status(&state), crate::ThreadStatus::Running);
    }

    /// When a turn completes, the queue's first message starts the next
    /// turn in the same decision; the rest wait for that one.
    #[test]
    fn a_completed_turn_sends_the_next_queued_message() {
        let state = with_two_queued();
        let decision = decide(&state, &end(1, TurnOutcome::Completed), ctx_at(6)).unwrap();
        assert_eq!(
            decision,
            Decision {
                events: vec![
                    Event::TurnEnded {
                        model: None,
                        thread_id: ThreadId::new(1),
                        turn: 1,
                        outcome: TurnOutcome::Completed,
                        reply: None,
                        usage: None,
                        ended_at: Timestamp::from_millis(6),
                    },
                    Event::QueuedMessageSent {
                        thread_id: ThreadId::new(1),
                        message_id: 1,
                    },
                    Event::TurnStarted {
                        attachments: Vec::new(),
                        thread_id: ThreadId::new(1),
                        turn: 2,
                        text: Some("a".into()),
                        started_at: Timestamp::from_millis(6),
                    },
                ],
                effects: vec![run_turn(2, "a")],
            }
        );
        let state = then(state, &end(1, TurnOutcome::Completed), 6);
        assert_eq!(queue_of(&state), [(2, "b", false)]);
        let state = then(state, &end(2, TurnOutcome::Completed), 7);
        assert_eq!(queue_of(&state), []);
        assert_eq!(state.threads[&ThreadId::new(1)].turns, 3);
        // An empty queue sends nothing.
        let ended = decide(&state, &end(3, TurnOutcome::Completed), ctx(8)).unwrap();
        assert_eq!(ended.events.len(), 1);
        assert_eq!(ended.effects, []);
    }

    /// A turn that fails, hits a usage limit or is interrupted pauses the
    /// queue, and so does a stop (even if the turn then completes);
    /// sending a message resumes it.
    #[test]
    fn a_turn_that_does_not_complete_or_a_stop_pauses_the_queue() {
        for outcome in [
            TurnOutcome::Failed {
                message: "x".into(),
            },
            TurnOutcome::UsageLimited { resets_at: None },
            TurnOutcome::Interrupted,
        ] {
            let state = with_two_queued();
            let decision = decide(&state, &end(1, outcome.clone()), ctx(6)).unwrap();
            assert_eq!(decision.events.len(), 1, "{outcome:?}");
            assert_eq!(decision.effects, []);
            let state = then(state, &end(1, outcome), 6);
            assert!(paused(&state));
            // A new message goes at once, ahead of the queue, and resumes it.
            let state = then(state, &send(1, "now"), 7);
            assert!(!paused(&state));
            let next = decide(&state, &end(2, TurnOutcome::Completed), ctx(8)).unwrap();
            assert!(next.events.contains(&Event::QueuedMessageSent {
                thread_id: ThreadId::new(1),
                message_id: 1,
            }));
        }
        let stop = Command::StopTurn {
            thread_id: ThreadId::new(1),
        };
        let state = then(with_two_queued(), &stop, 6);
        assert!(paused(&state));
        let stopped = then(state.clone(), &end(1, TurnOutcome::Completed), 7);
        assert_eq!(queue_of(&stopped).len(), 2);
        // Queueing another message is engaging again: it resumes.
        let state = then(state, &send(1, "c"), 8);
        assert!(!paused(&state));
        let state = then(state, &end(1, TurnOutcome::Completed), 9);
        assert_eq!(queue_of(&state), [(2, "b", false), (3, "c", false)]);
    }

    /// Send Now while a turn runs interrupts it and sends that message
    /// when it ends, however it ends, and nothing else (Zed's absorbed
    /// cancel); the queue goes on after it.
    #[test]
    fn send_now_interrupts_the_turn_and_sends_that_message_next() {
        let state = with_two_queued();
        let (now, _) = queued_command(2);
        assert_eq!(
            decide(&state, &now, ctx(6)),
            Ok(Decision {
                events: vec![
                    Event::QueuedMessageSteered {
                        thread_id: ThreadId::new(1),
                        message_id: 2,
                    },
                    Event::TurnStopRequested {
                        thread_id: ThreadId::new(1),
                        turn: 1,
                    },
                ],
                effects: vec![Effect::StopTurn {
                    thread_id: ThreadId::new(1),
                    turn: 1,
                }],
            })
        );
        let state = then(state, &now, 6);
        assert_eq!(queue_of(&state), [(1, "a", false), (2, "b", true)]);
        // Asked again: it is on its way. Another: one at a time.
        assert_eq!(decide(&state, &now, ctx(7)), Ok(Decision::default()));
        let (other, _) = queued_command(1);
        assert_eq!(
            decide(&state, &other, ctx(7)),
            Err(DecideError::AlreadySending(ThreadId::new(1)))
        );
        let decision = decide(&state, &end(1, TurnOutcome::Interrupted), ctx_at(8)).unwrap();
        assert_eq!(decision.effects, [run_turn(2, "b")]);
        let state = then(state, &end(1, TurnOutcome::Interrupted), 8);
        assert_eq!(queue_of(&state), [(1, "a", false)]);
        assert!(!paused(&state));
        let state = then(state, &end(2, TurnOutcome::Completed), 9);
        assert_eq!(queue_of(&state), []);
    }

    #[test]
    fn send_now_with_no_turn_running_sends_at_once_and_resumes_the_queue() {
        let failed = TurnOutcome::Failed {
            message: "x".into(),
        };
        let state = then(with_two_queued(), &end(1, failed), 6);
        assert!(paused(&state));
        let (now, _) = queued_command(2);
        let decision = decide(&state, &now, ctx_at(7)).unwrap();
        assert_eq!(
            decision.events[..2],
            [
                Event::QueuedMessageSent {
                    thread_id: ThreadId::new(1),
                    message_id: 2,
                },
                Event::TurnStarted {
                    attachments: Vec::new(),
                    thread_id: ThreadId::new(1),
                    turn: 2,
                    text: Some("b".into()),
                    started_at: Timestamp::from_millis(7),
                },
            ]
        );
        assert_eq!(decision.effects, [run_turn(2, "b")]);
        let state = then(state, &now, 7);
        assert!(!paused(&state));
        assert_eq!(queue_of(&state), [(1, "a", false)]);
    }

    #[test]
    fn a_queued_message_can_be_edited_removed_or_cleared() {
        let state = with_two_queued();
        let edit = |id: u64, text: &str| Command::EditQueuedMessage {
            thread_id: ThreadId::new(1),
            message_id: id,
            text: text.into(),
        };
        let state = then(state, &edit(1, "a2"), 6);
        assert_eq!(queue_of(&state)[0], (1, "a2", false));
        assert_eq!(
            decide(&state, &edit(1, "a2"), ctx(7)),
            Ok(Decision::default())
        );
        assert_eq!(
            decide(&state, &edit(1, " "), ctx(7)),
            Err(DecideError::EmptyMessage)
        );
        let unknown = Err(DecideError::UnknownQueuedMessage {
            thread_id: ThreadId::new(1),
            message_id: 9,
        });
        assert_eq!(decide(&state, &edit(9, "x"), ctx(7)), unknown);
        let (_, remove) = queued_command(1);
        let state = then(state, &remove, 7);
        assert_eq!(queue_of(&state), [(2, "b", false)]);
        // Gone already (a race with its sending): nothing to do. Never
        // queued: unknown.
        assert_eq!(decide(&state, &remove, ctx(8)), Ok(Decision::default()));
        assert_eq!(decide(&state, &queued_command(9).1, ctx(8)), unknown);
        // One on its way can no longer change; clearing leaves it.
        let state = then(state, &send(1, "c"), 8);
        let state = then(state, &queued_command(2).0, 9);
        assert_eq!(
            decide(&state, &edit(2, "x"), ctx(10)),
            Err(DecideError::QueuedMessageSending { message_id: 2 })
        );
        assert_eq!(
            decide(&state, &queued_command(2).1, ctx(10)),
            Err(DecideError::QueuedMessageSending { message_id: 2 })
        );
        let clear = Command::ClearQueue {
            thread_id: ThreadId::new(1),
        };
        let state = then(state, &clear, 10);
        assert_eq!(queue_of(&state), [(2, "b", true)]);
        assert_eq!(decide(&state, &clear, ctx(11)), Ok(Decision::default()));
    }

    #[test]
    fn a_turn_ends_with_its_outcome_reply_and_usage_and_the_next_is_numbered_after_it() {
        let state = then(thread_in_no_project(), &send(1, "hi"), 3);
        let usage = crate::TurnUsage {
            context: None,
            input_tokens: 2,
            output_tokens: 4,
            cache_creation_input_tokens: 19_223,
            cache_read_input_tokens: 0,
            cost_micro_usd: Some(3_847),
        };
        let ended = Command::EndTurn {
            model: None,
            thread_id: ThreadId::new(1),
            turn: 1,
            outcome: TurnOutcome::Completed,
            reply: Some("hello".into()),
            usage: Some(usage),
        };
        assert_eq!(
            events_of(&state, &ended, ctx_at(7)).unwrap(),
            vec![Event::TurnEnded {
                model: None,
                thread_id: ThreadId::new(1),
                turn: 1,
                outcome: TurnOutcome::Completed,
                reply: Some("hello".into()),
                usage: Some(usage),
                ended_at: Timestamp::from_millis(7),
            }]
        );
        let state = then(state, &ended, 7);
        assert_eq!(status(&state), crate::ThreadStatus::Idle);
        let next = decide(&state, &send(1, "more"), ctx(8)).unwrap();
        assert!(matches!(
            next.events[..],
            [Event::TurnStarted { turn: 2, .. }]
        ));
    }

    #[test]
    fn reports_about_a_turn_that_is_not_running_are_refused() {
        let state = thread_in_no_project();
        let not_current = Err(DecideError::NotCurrentTurn {
            thread_id: ThreadId::new(1),
            turn: 1,
        });
        assert_eq!(
            decide(&state, &end(1, TurnOutcome::Completed), ctx(2)),
            not_current
        );
        let state = then(state, &send(1, "hi"), 3);
        let state = then(state, &end(1, TurnOutcome::Completed), 4);
        // A second end of the same turn (a late report) changes nothing.
        assert_eq!(
            decide(&state, &end(1, TurnOutcome::Completed), ctx(5)),
            not_current
        );
        let deny = Command::RecordToolDenied {
            thread_id: ThreadId::new(1),
            turn: 1,
            tool: "Edit".into(),
            reason: "no".into(),
        };
        assert_eq!(decide(&state, &deny, ctx(5)), not_current);
        let wait = Command::WaitForUsageLimit {
            thread_id: ThreadId::new(1),
            turn: 1,
            resets_at: None,
        };
        assert_eq!(decide(&state, &wait, ctx(5)), not_current);
    }

    #[test]
    fn a_turn_waits_for_a_usage_limit_once_and_goes_on() {
        let state = then(thread_in_no_project(), &send(1, "hi"), 3);
        let resets_at = Some(Timestamp::from_millis(946_684_800_000));
        let wait = Command::WaitForUsageLimit {
            thread_id: ThreadId::new(1),
            turn: 1,
            resets_at,
        };
        assert_eq!(
            events_of(&state, &wait, ctx(4)).unwrap(),
            vec![Event::UsageLimitWaitStarted {
                thread_id: ThreadId::new(1),
                turn: 1,
                resets_at,
            }]
        );
        let state = then(state, &wait, 4);
        assert_eq!(
            status(&state),
            crate::ThreadStatus::WaitingForUsageLimit { resets_at }
        );
        // Every retry says so again: nothing new.
        assert_eq!(events_of(&state, &wait, ctx(5)).unwrap(), vec![]);
        let goes_on = Command::EndUsageLimitWait {
            thread_id: ThreadId::new(1),
            turn: 1,
        };
        let state = then(state, &goes_on, 6);
        assert_eq!(status(&state), crate::ThreadStatus::Running);
        assert_eq!(events_of(&state, &goes_on, ctx(7)).unwrap(), vec![]);
        // Ending the turn while it waits ends the wait with it; the thread
        // then says the limit stopped it.
        let state = then(state, &wait, 8);
        let state = then(state, &end(1, TurnOutcome::UsageLimited { resets_at }), 9);
        assert_eq!(
            status(&state),
            crate::ThreadStatus::UsageLimited { resets_at }
        );
    }

    /// A failed or usage-limited turn says so on the thread until its next
    /// turn starts; a completed or interrupted one leaves it idle.
    #[test]
    fn a_thread_shows_how_its_last_turn_ended_if_that_needs_the_user() {
        let resets_at = Some(Timestamp::from_millis(946_684_800_000));
        for (outcome, shown) in [
            (TurnOutcome::Completed, crate::ThreadStatus::Idle),
            (TurnOutcome::Interrupted, crate::ThreadStatus::Idle),
            (
                TurnOutcome::Failed {
                    message: "claude exited".into(),
                },
                crate::ThreadStatus::Failed,
            ),
            (
                TurnOutcome::UsageLimited { resets_at },
                crate::ThreadStatus::UsageLimited { resets_at },
            ),
        ] {
            let state = then(thread_in_no_project(), &send(1, "hi"), 3);
            let state = then(state, &end(1, outcome), 4);
            assert_eq!(status(&state), shown);
            let state = then(state, &send(1, "again"), 5);
            assert_eq!(status(&state), crate::ThreadStatus::Running);
        }
        // A turn the provider starts itself clears it too.
        let state = then(thread_in_no_project(), &send(1, "hi"), 3);
        let failed = TurnOutcome::Failed {
            message: "x".into(),
        };
        let state = then(state, &end(1, failed), 4);
        let start = Command::StartProviderTurn {
            thread_id: ThreadId::new(1),
        };
        assert_eq!(
            status(&then(state, &start, 5)),
            crate::ThreadStatus::Running
        );
    }

    fn text_item(text: &str) -> TranscriptItem {
        TranscriptItem::main(crate::ItemKind::Text { text: text.into() })
    }

    #[test]
    fn a_running_turns_transcript_item_is_recorded() {
        let state = then(thread_in_no_project(), &send(1, "hi"), 3);
        let record = Command::RecordTranscript {
            thread_id: ThreadId::new(1),
            turn: Some(1),
            item: text_item("hello"),
        };
        assert_eq!(
            events_of(&state, &record, ctx(4)).unwrap(),
            vec![Event::TranscriptRecorded {
                thread_id: ThreadId::new(1),
                turn: 1,
                item: text_item("hello"),
            }]
        );
        let stale = Command::RecordTranscript {
            thread_id: ThreadId::new(1),
            turn: Some(2),
            item: text_item("late"),
        };
        assert!(matches!(
            decide(&state, &stale, ctx(4)),
            Err(DecideError::NotCurrentTurn { .. })
        ));
    }

    #[test]
    fn a_tasks_start_and_end_are_stamped_when_committed() {
        let state = then(thread_in_no_project(), &send(1, "hi"), 3);
        let started = crate::TaskStarted {
            task_id: "k1".into(),
            tool_id: None,
            description: "Count".into(),
            kind: crate::TaskKind::Subagent,
            background: false,
            agent_type: None,
            prompt: None,
            started_at: None,
        };
        let record = Command::RecordTranscript {
            thread_id: ThreadId::new(1),
            turn: Some(1),
            item: TranscriptItem::main(crate::ItemKind::TaskStarted(started.clone())),
        };
        let events = events_of(&state, &record, ctx_at(7)).unwrap();
        let Event::TranscriptRecorded { item, .. } = &events[0] else {
            panic!("{events:?}")
        };
        assert_eq!(
            item.kind,
            crate::ItemKind::TaskStarted(crate::TaskStarted {
                started_at: Some(Timestamp::from_millis(7)),
                ..started
            })
        );
    }

    #[test]
    fn an_item_with_no_turn_belongs_to_the_last_one() {
        let state = then(thread_in_no_project(), &send(1, "hi"), 3);
        let state = then(state, &end(1, TurnOutcome::Completed), 4);
        let record = Command::RecordTranscript {
            thread_id: ThreadId::new(1),
            turn: None,
            item: text_item("a background task ended"),
        };
        assert_eq!(
            events_of(&state, &record, ctx(5)).unwrap(),
            vec![Event::TranscriptRecorded {
                thread_id: ThreadId::new(1),
                turn: 1,
                item: text_item("a background task ended"),
            }]
        );
        // A thread with no turn yet has nothing to put it in.
        let fresh = Command::RecordTranscript {
            thread_id: ThreadId::new(1),
            turn: None,
            item: text_item("x"),
        };
        assert!(decide(&thread_in_no_project(), &fresh, ctx(5)).is_err());
    }

    #[test]
    fn a_denied_tool_call_is_recorded() {
        let state = then(thread_in_no_project(), &send(1, "edit it"), 3);
        let deny = Command::RecordToolDenied {
            thread_id: ThreadId::new(1),
            turn: 1,
            tool: "Edit".into(),
            reason: "oneiric can't ask for approval yet".into(),
        };
        assert_eq!(
            events_of(&state, &deny, ctx(4)).unwrap(),
            vec![Event::ToolCallDenied {
                thread_id: ThreadId::new(1),
                turn: 1,
                tool: "Edit".into(),
                reason: "oneiric can't ask for approval yet".into(),
            }]
        );
    }

    #[test]
    fn the_provider_session_is_recorded_when_it_changes() {
        let state = thread_in_no_project();
        let session = |id: &str| Command::RecordProviderSession {
            thread_id: ThreadId::new(1),
            session_id: id.into(),
        };
        let state = then(state, &session("a"), 1);
        assert_eq!(
            state.threads[&ThreadId::new(1)].provider_session.as_deref(),
            Some("a")
        );
        assert_eq!(events_of(&state, &session("a"), ctx(2)).unwrap(), vec![]);
        assert_eq!(events_of(&state, &session("b"), ctx(2)).unwrap().len(), 1);
    }

    #[test]
    fn the_provider_can_start_a_turn_of_its_own() {
        let start = Command::StartProviderTurn {
            thread_id: ThreadId::new(1),
        };
        let state = thread_in_no_project();
        assert_eq!(
            events_of(&state, &start, ctx_at(4)).unwrap(),
            vec![Event::TurnStarted {
                attachments: Vec::new(),
                thread_id: ThreadId::new(1),
                turn: 1,
                text: None,
                started_at: Timestamp::from_millis(4),
            }]
        );
        // While one runs, it is that one.
        let state = then(state, &send(1, "hi"), 5);
        assert_eq!(events_of(&state, &start, ctx(6)).unwrap(), vec![]);
    }

    #[test]
    fn an_interrupted_run_ends_the_running_turn_and_does_not_run_it_again() {
        let interrupted = Command::EndInterruptedTurn {
            thread_id: ThreadId::new(1),
        };
        let state = thread_in_no_project();
        assert_eq!(events_of(&state, &interrupted, ctx(2)).unwrap(), vec![]);
        let state = then(state, &send(1, "hi"), 3);
        assert_eq!(
            events_of(&state, &interrupted, ctx_at(4)).unwrap(),
            vec![Event::TurnEnded {
                thread_id: ThreadId::new(1),
                turn: 1,
                outcome: TurnOutcome::Interrupted,
                reply: None,
                usage: None,
                model: None,
                ended_at: Timestamp::from_millis(4),
            }]
        );
        let deleted = then(state, &delete_thread(1), 5);
        assert_eq!(
            decide(&deleted, &interrupted, ctx(6)),
            Err(DecideError::UnknownThread(ThreadId::new(1)))
        );
    }

    // Approvals.

    fn request(id: &str) -> crate::ApprovalRequest {
        crate::ApprovalRequest {
            asked_by: None,
            request_id: id.into(),
            tool: "Edit".into(),
            subject: "src/lib.rs".into(),
            description: Some("lib.rs".into()),
            tool_call: None,
            kind: crate::RequestKind::Tool,
            always: None,
        }
    }

    fn ask(turn: u64, id: &str) -> Command {
        Command::RequestApproval {
            thread_id: ThreadId::new(1),
            turn,
            request: request(id),
        }
    }

    fn resolve(id: &str, decision: crate::ApprovalDecision) -> Command {
        Command::ResolveApproval {
            thread_id: ThreadId::new(1),
            request_id: id.into(),
            decision,
        }
    }

    fn resolved(id: &str, outcome: crate::ApprovalOutcome) -> Event {
        Event::ApprovalResolved {
            thread_id: ThreadId::new(1),
            turn: 1,
            request_id: id.into(),
            outcome,
        }
    }

    fn pending_ids(state: &State) -> Vec<String> {
        state.threads[&ThreadId::new(1)]
            .turn
            .as_ref()
            .map(|turn| {
                turn.approvals
                    .iter()
                    .map(|pending| pending.request.request_id.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn a_request_waits_for_the_user_and_the_thread_needs_approval() {
        let state = then(thread_in_no_project(), &send(1, "edit it"), 3);
        assert_eq!(
            events_of(&state, &ask(1, "r1"), ctx_at(4)).unwrap(),
            vec![Event::ApprovalRequested {
                thread_id: ThreadId::new(1),
                turn: 1,
                request: request("r1"),
                requested_at: Timestamp::from_millis(4),
            }]
        );
        let state = then(state, &ask(1, "r1"), 4);
        assert_eq!(status(&state), crate::ThreadStatus::NeedsApproval);
        assert_eq!(pending_ids(&state), ["r1"]);
        // Asked again (a report repeated): nothing new.
        assert_eq!(events_of(&state, &ask(1, "r1"), ctx(5)).unwrap(), vec![]);
        // Only during the running turn.
        assert_eq!(
            decide(&state, &ask(2, "r2"), ctx(5)),
            Err(DecideError::NotCurrentTurn {
                thread_id: ThreadId::new(1),
                turn: 2,
            })
        );
    }

    #[test]
    fn allowing_resolves_the_request_and_asks_for_the_answer_to_reach_the_provider() {
        let state = then(thread_in_no_project(), &send(1, "edit it"), 3);
        let state = then(state, &ask(1, "r1"), 4);
        let state = then(state, &ask(1, "r2"), 4);
        let allow = resolve("r1", crate::ApprovalDecision::Allow);
        assert_eq!(
            decide(&state, &allow, ctx(5)).unwrap(),
            Decision {
                events: vec![resolved("r1", crate::ApprovalOutcome::Allowed)],
                effects: vec![Effect::AnswerApproval {
                    thread_id: ThreadId::new(1),
                    turn: 1,
                    request_id: "r1".into(),
                    decision: crate::ApprovalDecision::Allow,
                }],
            }
        );
        let state = then(state, &allow, 5);
        // Still one waiting.
        assert_eq!(status(&state), crate::ThreadStatus::NeedsApproval);
        let deny = resolve("r2", crate::ApprovalDecision::Deny);
        let decision = decide(&state, &deny, ctx(6)).unwrap();
        assert_eq!(
            decision.events,
            vec![resolved("r2", crate::ApprovalOutcome::Denied)]
        );
        let state = then(state, &deny, 6);
        assert_eq!(status(&state), crate::ThreadStatus::Running);
    }

    #[test]
    fn an_unknown_or_answered_request_cannot_be_resolved() {
        let state = then(thread_in_no_project(), &send(1, "edit it"), 3);
        let allow = resolve("r1", crate::ApprovalDecision::Allow);
        let unknown = Err(DecideError::UnknownApproval {
            thread_id: ThreadId::new(1),
            request_id: "r1".into(),
        });
        assert_eq!(decide(&state, &allow, ctx(4)), unknown);
        let state = then(state, &ask(1, "r1"), 4);
        let state = then(state, &allow, 5);
        assert_eq!(decide(&state, &allow, ctx(6)), unknown);
        assert_eq!(
            DecideError::UnknownApproval {
                thread_id: ThreadId::new(1),
                request_id: "r1".into(),
            }
            .to_string(),
            "thread-1 has no approval r1 waiting"
        );
        assert_eq!(
            decide(
                &state,
                &Command::ResolveApproval {
                    thread_id: ThreadId::new(9),
                    request_id: "r1".into(),
                    decision: crate::ApprovalDecision::Deny,
                },
                ctx(6)
            ),
            Err(DecideError::UnknownThread(ThreadId::new(9)))
        );
    }

    #[test]
    fn a_withdrawn_request_is_cancelled_once() {
        let state = then(thread_in_no_project(), &send(1, "edit it"), 3);
        let state = then(state, &ask(1, "r1"), 4);
        let withdraw = Command::WithdrawApproval {
            thread_id: ThreadId::new(1),
            turn: 1,
            request_id: "r1".into(),
        };
        assert_eq!(
            events_of(&state, &withdraw, ctx(5)).unwrap(),
            vec![resolved("r1", crate::ApprovalOutcome::Cancelled)]
        );
        let state = then(state, &withdraw, 5);
        assert_eq!(status(&state), crate::ThreadStatus::Running);
        assert_eq!(events_of(&state, &withdraw, ctx(6)).unwrap(), vec![]);
    }

    #[test]
    fn a_turns_end_cancels_what_still_waits() {
        let state = then(thread_in_no_project(), &send(1, "edit it"), 3);
        let state = then(state, &ask(1, "r1"), 4);
        let events = events_of(&state, &end(1, TurnOutcome::Completed), ctx_at(5)).unwrap();
        assert_eq!(events[0], resolved("r1", crate::ApprovalOutcome::Cancelled));
        assert!(matches!(events[1], Event::TurnEnded { turn: 1, .. }));
        assert_eq!(events.len(), 2);

        let interrupted = Command::EndInterruptedTurn {
            thread_id: ThreadId::new(1),
        };
        let events = events_of(&state, &interrupted, ctx_at(5)).unwrap();
        assert_eq!(events[0], resolved("r1", crate::ApprovalOutcome::Cancelled));
        assert!(matches!(
            events[1],
            Event::TurnEnded {
                outcome: TurnOutcome::Interrupted,
                ..
            }
        ));
        let state = then(state, &interrupted, 5);
        assert_eq!(status(&state), crate::ThreadStatus::Idle);
    }

    /// A stop while an approval waits interrupts the turn; the turn's end
    /// cancels the approval with it, and the thread is idle again.
    #[test]
    fn a_stop_while_an_approval_waits_cancels_it_when_the_turn_ends() {
        let state = then(thread_in_no_project(), &send(1, "edit it"), 3);
        let state = then(state, &ask(1, "r1"), 4);
        let stop = Command::StopTurn {
            thread_id: ThreadId::new(1),
        };
        let decision = decide(&state, &stop, ctx(5)).unwrap();
        assert_eq!(
            decision.effects,
            [Effect::StopTurn {
                thread_id: ThreadId::new(1),
                turn: 1,
            }]
        );
        let state = then(state, &stop, 5);
        // Still asking until claude ends the turn.
        assert_eq!(status(&state), crate::ThreadStatus::NeedsApproval);
        let events = events_of(&state, &end(1, TurnOutcome::Interrupted), ctx(6)).unwrap();
        assert_eq!(events[0], resolved("r1", crate::ApprovalOutcome::Cancelled));
        let state = then(state, &end(1, TurnOutcome::Interrupted), 6);
        assert_eq!(pending_ids(&state), Vec::<String>::new());
        assert_eq!(status(&state), crate::ThreadStatus::Idle);
    }

    /// Send Now while an approval waits interrupts the turn; its end
    /// cancels the approval, then the message goes.
    #[test]
    fn send_now_while_an_approval_waits_cancels_it_then_sends() {
        let state = then(thread_in_no_project(), &send(1, "edit it"), 3);
        let state = then(state, &send(1, "instead"), 4);
        let state = then(state, &ask(1, "r1"), 5);
        let now = Command::SendQueuedMessageNow {
            thread_id: ThreadId::new(1),
            message_id: 1,
        };
        let decision = decide(&state, &now, ctx(6)).unwrap();
        assert_eq!(
            decision.effects,
            [Effect::StopTurn {
                thread_id: ThreadId::new(1),
                turn: 1,
            }]
        );
        let state = then(state, &now, 6);
        let decision = decide(&state, &end(1, TurnOutcome::Interrupted), ctx_at(7)).unwrap();
        assert_eq!(
            decision.events[0],
            resolved("r1", crate::ApprovalOutcome::Cancelled)
        );
        assert!(matches!(decision.events[1], Event::TurnEnded { .. }));
        assert_eq!(
            decision.events[2..],
            [
                Event::QueuedMessageSent {
                    thread_id: ThreadId::new(1),
                    message_id: 1,
                },
                Event::TurnStarted {
                    attachments: Vec::new(),
                    thread_id: ThreadId::new(1),
                    turn: 2,
                    text: Some("instead".into()),
                    started_at: Timestamp::from_millis(7),
                },
            ]
        );
        let state = then(state, &end(1, TurnOutcome::Interrupted), 7);
        assert_eq!(pending_ids(&state), Vec::<String>::new());
        assert_eq!(status(&state), crate::ThreadStatus::Running);
    }

    #[test]
    fn needing_approval_outranks_waiting_for_a_usage_limit() {
        let state = then(thread_in_no_project(), &send(1, "edit it"), 3);
        let wait = Command::WaitForUsageLimit {
            thread_id: ThreadId::new(1),
            turn: 1,
            resets_at: None,
        };
        let state = then(state, &wait, 4);
        let state = then(state, &ask(1, "r1"), 5);
        assert_eq!(status(&state), crate::ThreadStatus::NeedsApproval);
        let state = then(state, &resolve("r1", crate::ApprovalDecision::Allow), 6);
        assert_eq!(
            status(&state),
            crate::ThreadStatus::WaitingForUsageLimit { resets_at: None }
        );
    }

    #[test]
    fn stopping_a_turn_asks_the_provider_to_interrupt_it() {
        let stop = Command::StopTurn {
            thread_id: ThreadId::new(1),
        };
        // Nothing runs: nothing to stop (the turn may have just ended).
        let state = thread_in_no_project();
        assert_eq!(decide(&state, &stop, ctx(2)), Ok(Decision::default()));
        let state = then(state, &send(1, "hi"), 3);
        let decision = decide(&state, &stop, ctx(4)).unwrap();
        assert_eq!(
            decision,
            Decision {
                events: vec![Event::TurnStopRequested {
                    thread_id: ThreadId::new(1),
                    turn: 1,
                }],
                effects: vec![Effect::StopTurn {
                    thread_id: ThreadId::new(1),
                    turn: 1,
                }],
            }
        );
        let state = then(state, &stop, 4);
        assert!(
            state.threads[&ThreadId::new(1)]
                .turn
                .as_ref()
                .unwrap()
                .stopping
        );
        assert_eq!(status(&state), crate::ThreadStatus::Running);
        // Asked again: the request goes again, with nothing new to record.
        let again = decide(&state, &stop, ctx(5)).unwrap();
        assert_eq!(again.events, []);
        assert_eq!(again.effects.len(), 1);
        // The provider ends it interrupted.
        let state = then(state, &end(1, TurnOutcome::Interrupted), 6);
        assert_eq!(status(&state), crate::ThreadStatus::Idle);
        assert_eq!(decide(&state, &stop, ctx(7)), Ok(Decision::default()));
        assert_eq!(
            decide(
                &state,
                &Command::StopTurn {
                    thread_id: ThreadId::new(9)
                },
                ctx(7)
            ),
            Err(DecideError::UnknownThread(ThreadId::new(9)))
        );
    }

    /// Deleting a thread that has run a turn stops its provider process
    /// (it may be running a turn, or idle and kept warm); one that never
    /// ran has none. A project's threads go the same way.
    #[test]
    fn deleting_a_thread_that_ran_stops_its_provider_process() {
        let state = thread_in_no_project();
        assert_eq!(
            decide(&state, &delete_thread(1), ctx(2)).unwrap().effects,
            []
        );
        let state = then(state, &send(1, "hi"), 3);
        assert_eq!(
            decide(&state, &delete_thread(1), ctx(4)).unwrap(),
            Decision {
                events: vec![Event::ThreadDeleted {
                    thread_id: ThreadId::new(1)
                }],
                effects: vec![Effect::EndRun {
                    thread_id: ThreadId::new(1)
                }],
            }
        );
        let state = after(&[
            create_project(&abs("work/a")),
            Command::CreateThread {
                setup: Default::default(),
                issue: None,
                model: None,
                title: "ran".into(),
                project_id: Some(ProjectId::new(1)),
            },
            Command::CreateThread {
                setup: Default::default(),
                issue: None,
                model: None,
                title: "never ran".into(),
                project_id: Some(ProjectId::new(1)),
            },
        ]);
        let state = then(state, &send(2, "hi"), 4);
        let decision = decide(&state, &delete_project(1, &[2, 3]), ctx(5)).unwrap();
        assert_eq!(decision.events.len(), 3);
        assert_eq!(
            decision.effects,
            [Effect::EndRun {
                thread_id: ThreadId::new(2)
            }]
        );
    }

    /// Stopping one task asks for that and records nothing: the task ends
    /// when the provider says so. Between turns too, as a background task
    /// outlives the turn that started it.
    #[test]
    fn stopping_a_task_asks_for_it_and_leaves_the_turn_and_the_queue_alone() {
        let stop = Command::StopTask {
            thread_id: ThreadId::new(1),
            task_id: "k1".into(),
        };
        let asked = Ok(Decision {
            events: Vec::new(),
            effects: vec![Effect::StopTask {
                thread_id: ThreadId::new(1),
                task_id: "k1".into(),
            }],
        });
        let running = with_two_queued();
        assert_eq!(decide(&running, &stop, ctx(6)), asked);
        let ended = then(running, &end(1, TurnOutcome::Interrupted), 6);
        assert_eq!(decide(&ended, &stop, ctx(7)), asked);
        assert_eq!(
            decide(&thread_in_no_project(), &stop, ctx(3)),
            Ok(Decision::default()),
            "a thread that never ran has no task"
        );
        assert_eq!(
            decide(&State::default(), &stop, ctx(1)),
            Err(DecideError::UnknownThread(ThreadId::new(1)))
        );
    }

    fn hidden_status(state: &State) -> (bool, crate::ThreadStatus) {
        let thread = &state.threads[&ThreadId::new(1)];
        (thread.archived_at.is_some(), thread.status())
    }

    /// Archiving a thread that runs a turn hides it at once and clears its
    /// queue; the turn goes on, takes no messages, sends nothing when it
    /// ends, and the thread is fully archived then.
    #[test]
    fn archiving_a_running_thread_hides_it_at_once_and_its_turn_goes_on() {
        let state = with_two_queued();
        let (now, _) = queued_command(2);
        let state = then(state, &now, 6);
        let decision = decide(&state, &archive_thread(1), ctx_at(7)).unwrap();
        assert_eq!(
            decision.events,
            [
                Event::QueueCleared {
                    thread_id: ThreadId::new(1)
                },
                Event::QueuedMessageRemoved {
                    thread_id: ThreadId::new(1),
                    message_id: 2,
                },
                Event::ThreadArchived {
                    thread_id: ThreadId::new(1),
                    archived_at: Timestamp::from_millis(7),
                },
            ]
        );
        // Not stopped for it (the stop here is Send Now's, asked before).
        assert_eq!(decision.effects, []);
        let state = then(state, &archive_thread(1), 7);
        assert_eq!(queue_of(&state), []);
        assert_eq!(hidden_status(&state), (true, crate::ThreadStatus::Running));
        assert_eq!(
            decide(&state, &archive_thread(1), ctx(8)),
            Ok(Decision::default())
        );
        assert_eq!(
            decide(&state, &send(1, "more"), ctx(8)),
            Err(DecideError::Archiving(ThreadId::new(1)))
        );
        // The turn ends: nothing else is sent; fully archived.
        let decision = decide(&state, &end(1, TurnOutcome::Completed), ctx(9)).unwrap();
        assert_eq!(decision.events.len(), 1);
        assert_eq!(decision.effects, []);
        let state = then(state, &end(1, TurnOutcome::Completed), 9);
        assert_eq!(hidden_status(&state), (true, crate::ThreadStatus::Idle));
    }

    /// Unarchived while its turn still runs, a thread is back as it was.
    #[test]
    fn unarchiving_a_thread_whose_turn_still_runs_brings_it_back_running() {
        let state = then(thread_in_no_project(), &send(1, "hi"), 3);
        let state = then(state, &archive_thread(1), 4);
        let unarchive = Command::UnarchiveThread {
            thread_id: ThreadId::new(1),
        };
        let state = then(state, &unarchive, 5);
        assert_eq!(hidden_status(&state), (false, crate::ThreadStatus::Running));
        assert!(decide(&state, &send(1, "more"), ctx(6)).is_ok());
    }

    /// Archiving a thread whose turn waits for an approval cancels it
    /// (claude is told no) and stops the turn at once: nobody can see it.
    #[test]
    fn archiving_a_thread_waiting_for_an_approval_stops_its_turn() {
        let state = then(thread_in_no_project(), &send(1, "edit it"), 3);
        let state = then(state, &ask(1, "r1"), 4);
        let decision = decide(&state, &archive_thread(1), ctx_at(5)).unwrap();
        assert_eq!(
            decision.events,
            [
                resolved("r1", crate::ApprovalOutcome::Cancelled),
                Event::TurnStopRequested {
                    thread_id: ThreadId::new(1),
                    turn: 1,
                },
                Event::ThreadArchived {
                    thread_id: ThreadId::new(1),
                    archived_at: Timestamp::from_millis(5),
                },
            ]
        );
        assert_eq!(
            decision.effects,
            [
                Effect::AnswerApproval {
                    thread_id: ThreadId::new(1),
                    turn: 1,
                    request_id: "r1".into(),
                    decision: crate::ApprovalDecision::Deny,
                },
                Effect::StopTurn {
                    thread_id: ThreadId::new(1),
                    turn: 1,
                },
            ]
        );
        let state = then(state, &archive_thread(1), 5);
        assert_eq!(pending_ids(&state), Vec::<String>::new());
        assert_eq!(hidden_status(&state), (true, crate::ThreadStatus::Running));
    }

    /// An approval asked while the thread is archived (or its project is)
    /// is cancelled at once and the turn stopped.
    #[test]
    fn an_approval_asked_by_an_archived_thread_stops_its_turn() {
        let state = then(thread_in_no_project(), &send(1, "edit it"), 3);
        let state = then(state, &archive_thread(1), 4);
        let decision = decide(&state, &ask(1, "r1"), ctx_at(5)).unwrap();
        assert_eq!(
            decision.events,
            [
                Event::ApprovalRequested {
                    thread_id: ThreadId::new(1),
                    turn: 1,
                    request: request("r1"),
                    requested_at: Timestamp::from_millis(5),
                },
                resolved("r1", crate::ApprovalOutcome::Cancelled),
                Event::TurnStopRequested {
                    thread_id: ThreadId::new(1),
                    turn: 1,
                },
            ]
        );
        assert_eq!(decision.effects.len(), 2);
        let state = then(state, &ask(1, "r1"), 5);
        assert_eq!(pending_ids(&state), Vec::<String>::new());
        // A second request while stopping: cancelled, the stop asked again.
        let again = decide(&state, &ask(1, "r2"), ctx(6)).unwrap();
        assert_eq!(again.events.len(), 2);
        assert!(again.effects.contains(&Effect::StopTurn {
            thread_id: ThreadId::new(1),
            turn: 1,
        }));
    }

    /// Archiving a project hides its threads with it: each one's queue is
    /// cleared, a turn waiting for an approval is stopped, and the others
    /// go on.
    #[test]
    fn archiving_a_project_hides_its_running_threads_the_same_way() {
        let in_project = |title: &str| Command::CreateThread {
            setup: Default::default(),
            issue: None,
            model: None,
            title: title.into(),
            project_id: Some(ProjectId::new(1)),
        };
        let state = after(&[
            create_project(&abs("work/a")),
            in_project("asks"),
            in_project("runs"),
        ]);
        let state = then(state, &send(2, "edit it"), 3);
        let state = then(state, &send(3, "go"), 3);
        let state = then(state, &send(3, "then this"), 3);
        let ask_2 = Command::RequestApproval {
            thread_id: ThreadId::new(2),
            turn: 1,
            request: request("r1"),
        };
        let state = then(state, &ask_2, 4);
        let decision = decide(&state, &archive_project(1), ctx_at(5)).unwrap();
        assert_eq!(
            decision.effects,
            [
                Effect::AnswerApproval {
                    thread_id: ThreadId::new(2),
                    turn: 1,
                    request_id: "r1".into(),
                    decision: crate::ApprovalDecision::Deny,
                },
                Effect::StopTurn {
                    thread_id: ThreadId::new(2),
                    turn: 1,
                },
            ]
        );
        assert!(decision.events.contains(&Event::QueueCleared {
            thread_id: ThreadId::new(3)
        }));
        let state = then(state, &archive_project(1), 5);
        assert_eq!(
            state.threads[&ThreadId::new(3)].status(),
            crate::ThreadStatus::Running
        );
        // The turn that goes on sends nothing more when it ends.
        let ended = Command::EndTurn {
            model: None,
            thread_id: ThreadId::new(3),
            turn: 1,
            outcome: TurnOutcome::Completed,
            reply: None,
            usage: None,
        };
        assert_eq!(decide(&state, &ended, ctx(6)).unwrap().effects, []);
    }

    /// An idle thread is archived at once; its queue (paused, since no
    /// turn runs) is cleared.
    #[test]
    fn archiving_an_idle_thread_clears_its_queue() {
        let failed = TurnOutcome::Failed {
            message: "x".into(),
        };
        let state = then(with_two_queued(), &end(1, failed), 6);
        let events = decide(&state, &archive_thread(1), ctx_at(7))
            .unwrap()
            .events;
        assert_eq!(
            events,
            [
                Event::QueueCleared {
                    thread_id: ThreadId::new(1)
                },
                Event::ThreadArchived {
                    thread_id: ThreadId::new(1),
                    archived_at: Timestamp::from_millis(7),
                },
            ]
        );
    }

    #[test]
    fn every_turn_event_is_about_its_thread() {
        let thread_id = ThreadId::new(3);
        for event in [
            Event::ProviderSessionStarted {
                thread_id,
                session_id: "s".into(),
            },
            Event::UsageLimitWaitEnded { thread_id, turn: 1 },
            Event::TurnStopRequested { thread_id, turn: 1 },
            Event::QueueCleared { thread_id },
            Event::QueuedMessageSent {
                thread_id,
                message_id: 1,
            },
            Event::ApprovalRequested {
                thread_id,
                turn: 1,
                request: request("r"),
                requested_at: Timestamp::from_millis(1),
            },
            Event::ApprovalResolved {
                thread_id,
                turn: 1,
                request_id: "r".into(),
                outcome: crate::ApprovalOutcome::Cancelled,
            },
            Event::ToolCallDenied {
                thread_id,
                turn: 1,
                tool: "Bash".into(),
                reason: "no".into(),
            },
        ] {
            assert_eq!(event.subject(), Subject::Thread(thread_id));
        }
    }

    // Auto-resume after a usage limit.

    const HOUR_MS: u64 = 60 * 60 * 1_000;

    fn set_auto_resume(auto_resume: Option<bool>) -> Command {
        Command::SetAutoResume {
            thread_id: ThreadId::new(1),
            auto_resume,
        }
    }

    #[test]
    fn a_thread_follows_the_setting_until_it_overrides_it() {
        let state = thread_in_no_project();
        assert_eq!(state.threads[&ThreadId::new(1)].auto_resume, None);
        let decision = decide(&state, &set_auto_resume(Some(false)), ctx_at(2)).unwrap();
        assert_eq!(
            decision,
            Decision {
                events: vec![Event::AutoResumeSet {
                    thread_id: ThreadId::new(1),
                    auto_resume: Some(false),
                }],
                // No turn has run: there is no process to tell.
                effects: vec![],
            }
        );
        let state = then(state, &set_auto_resume(Some(false)), 2);
        assert_eq!(state.threads[&ThreadId::new(1)].auto_resume, Some(false));
        // Asked again, nothing changes.
        assert_eq!(
            decide(&state, &set_auto_resume(Some(false)), ctx_at(3)).unwrap(),
            Decision::default()
        );
        let state = then(state, &set_auto_resume(None), 4);
        assert_eq!(state.threads[&ThreadId::new(1)].auto_resume, None);
        assert_eq!(
            decide(
                &state,
                &Command::SetAutoResume {
                    thread_id: ThreadId::new(9),
                    auto_resume: None
                },
                ctx_at(5)
            ),
            Err(DecideError::UnknownThread(ThreadId::new(9)))
        );
    }

    #[test]
    fn a_thread_that_has_run_tells_its_process_of_a_new_override() {
        let state = then(thread_in_no_project(), &send(1, "hi"), 2);
        assert_eq!(
            decide(&state, &set_auto_resume(Some(true)), ctx_at(3))
                .unwrap()
                .effects,
            vec![Effect::ApplyAutoResume {
                thread_id: ThreadId::new(1),
                auto_resume: Some(true),
            }]
        );
    }

    #[test]
    fn a_turn_runs_with_the_threads_override() {
        let state = then(thread_in_no_project(), &set_auto_resume(Some(false)), 2);
        let effects = decide(&state, &send(1, "hi"), ctx_at(3)).unwrap().effects;
        assert!(matches!(
            &effects[..],
            [Effect::RunTurn {
                auto_resume: Some(false),
                ..
            }]
        ));
    }

    /// Thread 1 with session `s`, running turn 1, which waits for a limit
    /// that resets at `resets_at` (ms).
    fn waiting_for_limit(resets_at: Option<u64>) -> State {
        let state = then(thread_in_no_project(), &send(1, "hi"), 2);
        let state = then(
            state,
            &Command::RecordProviderSession {
                thread_id: ThreadId::new(1),
                session_id: "s".into(),
            },
            3,
        );
        then(
            state,
            &Command::WaitForUsageLimit {
                thread_id: ThreadId::new(1),
                turn: 1,
                resets_at: resets_at.map(Timestamp::from_millis),
            },
            4,
        )
    }

    fn interrupted_run() -> Command {
        Command::EndInterruptedTurn {
            thread_id: ThreadId::new(1),
        }
    }

    #[test]
    fn a_run_interrupted_while_waiting_for_a_limit_reopens_its_session_to_go_on() {
        let resets = 10 * HOUR_MS;
        let state = waiting_for_limit(Some(resets));
        // Before the reset, and up to a day after it.
        for now in [5, resets + 23 * HOUR_MS] {
            let decision = decide(&state, &interrupted_run(), ctx_at(now)).unwrap();
            assert_eq!(
                decision,
                Decision {
                    events: vec![],
                    effects: vec![Effect::ResumeTurn {
                        effort: None,
                        model: None,
                        thread_id: ThreadId::new(1),
                        turn: 1,
                        folder: WorkingFolder::Home,
                        session: "s".into(),
                        auto_resume: None,
                        permission_mode: None,
                    }],
                },
                "{now}"
            );
        }
        // Still waiting, still running.
        assert_eq!(
            status(&state),
            crate::ThreadStatus::WaitingForUsageLimit {
                resets_at: Some(Timestamp::from_millis(resets))
            }
        );
    }

    #[test]
    fn approvals_a_reopened_turn_held_are_cancelled() {
        let state = then(waiting_for_limit(Some(HOUR_MS)), &ask(1, "r"), 5);
        let decision = decide(&state, &interrupted_run(), ctx_at(6)).unwrap();
        assert_eq!(
            decision.events,
            vec![Event::ApprovalResolved {
                thread_id: ThreadId::new(1),
                turn: 1,
                request_id: "r".into(),
                outcome: crate::ApprovalOutcome::Cancelled,
            }]
        );
        assert!(matches!(&decision.effects[..], [Effect::ResumeTurn { .. }]));
    }

    #[test]
    fn a_wait_whose_reset_is_over_a_day_past_stays_limited_for_the_user() {
        let resets = 10 * HOUR_MS;
        let state = waiting_for_limit(Some(resets));
        let now = resets + 24 * HOUR_MS;
        let decision = decide(&state, &interrupted_run(), ctx_at(now)).unwrap();
        let limited = TurnOutcome::UsageLimited {
            resets_at: Some(Timestamp::from_millis(resets)),
        };
        assert_eq!(
            decision,
            Decision::from(vec![Event::TurnEnded {
                thread_id: ThreadId::new(1),
                turn: 1,
                outcome: limited,
                reply: None,
                usage: None,
                model: None,
                ended_at: Timestamp::from_millis(now),
            }])
        );
    }

    #[test]
    fn a_wait_with_no_reset_known_or_auto_resume_turned_off_stays_limited() {
        for state in [
            waiting_for_limit(None),
            then(
                waiting_for_limit(Some(HOUR_MS)),
                &set_auto_resume(Some(false)),
                5,
            ),
        ] {
            let decision = decide(&state, &interrupted_run(), ctx_at(6)).unwrap();
            assert!(decision.effects.is_empty(), "{decision:?}");
            assert!(matches!(
                &decision.events[..],
                [Event::TurnEnded {
                    outcome: TurnOutcome::UsageLimited { .. },
                    ..
                }]
            ));
        }
    }

    #[test]
    fn a_turn_ending_usage_limited_without_a_reset_keeps_its_waits() {
        let state = waiting_for_limit(Some(HOUR_MS));
        let decision = decide(
            &state,
            &end(1, TurnOutcome::UsageLimited { resets_at: None }),
            ctx_at(6),
        )
        .unwrap();
        assert!(
            matches!(
                &decision.events[..],
                [Event::TurnEnded {
                    outcome: TurnOutcome::UsageLimited { resets_at: Some(at) },
                    ..
                }] if *at == Timestamp::from_millis(HOUR_MS)
            ),
            "{decision:?}"
        );
    }

    #[test]
    fn a_waiting_turn_the_user_was_stopping_ends_interrupted() {
        let state = then(
            waiting_for_limit(Some(HOUR_MS)),
            &Command::StopTurn {
                thread_id: ThreadId::new(1),
            },
            5,
        );
        let decision = decide(&state, &interrupted_run(), ctx_at(6)).unwrap();
        assert!(decision.effects.is_empty());
        assert!(matches!(
            &decision.events[..],
            [Event::TurnEnded {
                outcome: TurnOutcome::Interrupted,
                ..
            }]
        ));
    }
    fn retry(turn: u64) -> Command {
        Command::RetryTurn {
            thread_id: ThreadId::new(1),
            turn,
        }
    }

    fn retryable(state: &State) -> Vec<u64> {
        state.threads[&ThreadId::new(1)]
            .retryable
            .keys()
            .copied()
            .collect()
    }

    /// Retry sends a failed turn's message again, as a new turn, once.
    #[test]
    fn a_failed_turn_is_retried_once_with_its_message() {
        let state = then(thread_in_no_project(), &send(1, "fix it\n"), 3);
        let failed = TurnOutcome::Failed {
            message: "boom".into(),
        };
        let state = then(state, &end(1, failed), 4);
        assert_eq!(retryable(&state), [1]);
        let thread_id = ThreadId::new(1);
        assert_eq!(
            decide(&state, &retry(1), ctx_at(5)),
            Ok(Decision {
                events: vec![
                    Event::TurnRetried { thread_id, turn: 1 },
                    Event::TurnStarted {
                        attachments: Vec::new(),
                        thread_id,
                        turn: 2,
                        text: Some("fix it\n".into()),
                        started_at: Timestamp::from_millis(5),
                    },
                ],
                effects: vec![Effect::RunTurn {
                    effort: None,
                    model: None,
                    thread_id,
                    turn: 2,
                    message: "fix it\n".into(),
                    folder: WorkingFolder::Home,
                    resume: None,
                    auto_resume: None,
                    permission_mode: None,
                }],
            })
        );
        let state = then(state, &retry(1), 5);
        assert_eq!(retryable(&state), Vec::<u64>::new());
        assert_eq!(
            decide(&state, &retry(1), ctx_at(6)),
            Err(DecideError::NotRetryable { thread_id, turn: 1 })
        );
    }

    /// A turn the daemon's stop cut off offers Retry; one the user
    /// stopped, one that completed or met a usage limit, and one the
    /// provider began itself (it has no message) do not.
    #[test]
    fn only_failed_turns_and_those_a_restart_cut_off_are_retried() {
        let state = then(thread_in_no_project(), &send(1, "a"), 3);
        let interrupted = Command::EndInterruptedTurn {
            thread_id: ThreadId::new(1),
        };
        let state = then(state, &interrupted, 4);
        assert_eq!(retryable(&state), [1]);
        let state = then(state, &send(1, "b"), 5);
        let stop = Command::StopTurn {
            thread_id: ThreadId::new(1),
        };
        let state = then(state, &stop, 6);
        let state = then(state, &end(2, TurnOutcome::Interrupted), 7);
        let state = then(state, &send(1, "c"), 8);
        let state = then(state, &end(3, TurnOutcome::Completed), 9);
        let state = then(state, &send(1, "d"), 10);
        let state = then(
            state,
            &end(4, TurnOutcome::UsageLimited { resets_at: None }),
            11,
        );
        let by_itself = Command::StartProviderTurn {
            thread_id: ThreadId::new(1),
        };
        let state = then(state, &by_itself, 12);
        let failed = TurnOutcome::Failed {
            message: "x".into(),
        };
        let state = then(state, &end(5, failed), 13);
        assert_eq!(retryable(&state), [1]);
        for turn in [2, 3, 4, 5, 6] {
            assert_eq!(
                decide(&state, &retry(turn), ctx(14)),
                Err(DecideError::NotRetryable {
                    thread_id: ThreadId::new(1),
                    turn
                }),
                "turn {turn}"
            );
        }
    }

    /// Retry goes the way a message does: while a turn runs, its message
    /// waits in the queue.
    #[test]
    fn a_retry_while_a_turn_runs_is_queued() {
        let state = then(thread_in_no_project(), &send(1, "a"), 3);
        let failed = TurnOutcome::Failed {
            message: "x".into(),
        };
        let state = then(state, &end(1, failed), 4);
        let state = then(state, &send(1, "b"), 5);
        let thread_id = ThreadId::new(1);
        assert_eq!(
            events_of(&state, &retry(1), ctx(6)),
            Ok(vec![
                Event::TurnRetried { thread_id, turn: 1 },
                Event::MessageQueued {
                    attachments: Vec::new(),
                    thread_id,
                    message_id: 1,
                    text: "a".into(),
                },
            ])
        );
        // A thread being archived takes no messages, so no retries either.
        let state = then(state, &archive_thread(1), 6);
        assert_eq!(
            decide(&state, &retry(1), ctx(7)),
            Err(DecideError::Archiving(thread_id))
        );
        assert_eq!(
            decide(&State::default(), &retry(1), ctx(7)),
            Err(DecideError::UnknownThread(thread_id))
        );
    }

    // Questions and plans.

    fn asking(id: &str, kind: crate::RequestKind) -> State {
        let state = then(thread_in_no_project(), &send(1, "go"), 3);
        let ask = Command::RequestApproval {
            thread_id: ThreadId::new(1),
            turn: 1,
            request: crate::ApprovalRequest {
                kind,
                tool_call: Some("toolu_1".into()),
                ..request(id)
            },
        };
        then(state, &ask, 4)
    }

    fn questions() -> crate::RequestKind {
        let option = |label: &str| crate::QuestionOption {
            label: label.into(),
            description: String::new(),
        };
        crate::RequestKind::Question {
            questions: vec![
                crate::Question {
                    header: "Storage".into(),
                    question: "Where should the counts live?".into(),
                    options: vec![option("Redis"), option("In memory")],
                    multi_select: false,
                },
                crate::Question {
                    header: "Routes".into(),
                    question: "Which routes?".into(),
                    options: vec![option("/api/export"), option("/api/reports")],
                    multi_select: true,
                },
            ],
        }
    }

    fn answer(chosen: &[&str], other: Option<&str>) -> crate::Answer {
        crate::Answer {
            chosen: chosen.iter().map(|label| (*label).into()).collect(),
            other: other.map(Into::into),
        }
    }

    /// Questions are answered one answer per question, from the options
    /// they offer or in the user's words; the answers go to the provider.
    #[test]
    fn questions_take_one_answer_each_from_their_options() {
        let state = asking("q", questions());
        assert_eq!(status(&state), crate::ThreadStatus::NeedsApproval);
        let answers = vec![
            answer(&["Redis"], None),
            answer(&["/api/export", "/api/reports"], Some("and /api/files")),
        ];
        let decision = crate::ApprovalDecision::Answer {
            answers: answers.clone(),
        };
        assert_eq!(
            decide(&state, &resolve("q", decision.clone()), ctx(5)),
            Ok(Decision {
                events: vec![resolved("q", crate::ApprovalOutcome::Answered { answers })],
                effects: vec![Effect::AnswerApproval {
                    thread_id: ThreadId::new(1),
                    turn: 1,
                    request_id: "q".into(),
                    decision,
                }],
            })
        );
        // A skipped question has neither; declining all of it is a deny.
        let skipped = crate::ApprovalDecision::Answer {
            answers: vec![answer(&[], None), answer(&["/api/export"], None)],
        };
        assert!(decide(&state, &resolve("q", skipped), ctx(5)).is_ok());
        assert!(decide(&state, &resolve("q", crate::ApprovalDecision::Deny), ctx(5)).is_ok());
        let invalid = |decision| {
            matches!(
                decide(&state, &resolve("q", decision), ctx(5)),
                Err(DecideError::InvalidAnswer { .. })
            )
        };
        // One answer per question, from its options, one for a single
        // choice; a tool call's or a plan's answer does not fit.
        assert!(invalid(crate::ApprovalDecision::Answer {
            answers: vec![answer(&["Redis"], None)]
        }));
        assert!(invalid(crate::ApprovalDecision::Answer {
            answers: vec![answer(&["Mongo"], None), answer(&[], None)]
        }));
        assert!(invalid(crate::ApprovalDecision::Answer {
            answers: vec![answer(&["Redis", "In memory"], None), answer(&[], None)]
        }));
        assert!(invalid(crate::ApprovalDecision::Answer {
            answers: vec![
                answer(&[], None),
                answer(&["/api/export", "/api/export"], None)
            ]
        }));
        assert!(invalid(crate::ApprovalDecision::Allow));
        assert!(invalid(crate::ApprovalDecision::ApprovePlan {
            mode: crate::PermissionMode::Default
        }));
    }

    /// A plan is accepted in the mode chosen, or sent back: with what to
    /// change, the provider goes on planning; without, the turn stops.
    #[test]
    fn a_plan_is_approved_or_sent_back() {
        let plan = || crate::RequestKind::Plan {
            plan: "1. Add it".into(),
        };
        let state = asking("p", plan());
        let effect = |decision| Effect::AnswerApproval {
            thread_id: ThreadId::new(1),
            turn: 1,
            request_id: "p".into(),
            decision,
        };
        let approve = crate::ApprovalDecision::ApprovePlan {
            mode: crate::PermissionMode::AcceptEdits,
        };
        assert_eq!(
            decide(&state, &resolve("p", approve.clone()), ctx(5)),
            Ok(Decision {
                events: vec![
                    resolved(
                        "p",
                        crate::ApprovalOutcome::PlanApproved {
                            mode: crate::PermissionMode::AcceptEdits
                        }
                    ),
                    // The thread keeps the mode for its next starts.
                    mode_set(crate::PermissionMode::AcceptEdits),
                ],
                effects: vec![effect(approve)],
            })
        );
        let feedback = crate::ApprovalDecision::KeepPlanning {
            feedback: Some("No Redis.".into()),
        };
        assert_eq!(
            decide(&state, &resolve("p", feedback.clone()), ctx(5)),
            Ok(Decision {
                events: vec![resolved(
                    "p",
                    crate::ApprovalOutcome::PlanSentBack {
                        feedback: Some("No Redis.".into())
                    }
                )],
                effects: vec![effect(feedback)],
            })
        );
        // Nothing to say: the provider stops the turn, as for a stop.
        for blank in [None, Some("  ".to_owned())] {
            let back = crate::ApprovalDecision::KeepPlanning { feedback: blank };
            assert_eq!(
                decide(&state, &resolve("p", back), ctx(5)),
                Ok(Decision {
                    events: vec![
                        resolved("p", crate::ApprovalOutcome::PlanSentBack { feedback: None }),
                        Event::TurnStopRequested {
                            thread_id: ThreadId::new(1),
                            turn: 1
                        },
                    ],
                    effects: vec![effect(crate::ApprovalDecision::KeepPlanning {
                        feedback: None
                    })],
                })
            );
        }
        for wrong in [
            crate::ApprovalDecision::Allow,
            crate::ApprovalDecision::Answer { answers: vec![] },
        ] {
            assert!(matches!(
                decide(&state, &resolve("p", wrong), ctx(5)),
                Err(DecideError::InvalidAnswer { .. })
            ));
        }
        // A tool call takes allow or deny only.
        let tool = asking("t", crate::RequestKind::Tool);
        assert!(matches!(
            decide(
                &tool,
                &resolve(
                    "t",
                    crate::ApprovalDecision::KeepPlanning { feedback: None }
                ),
                ctx(5)
            ),
            Err(DecideError::InvalidAnswer { .. })
        ));
    }

    // Always allow.

    /// Thread 1 running turn 1, asked `r1` (an edit), which offers
    /// `always`.
    fn offering(always: Option<crate::AlwaysAllow>) -> State {
        let state = then(thread_in_no_project(), &send(1, "go"), 3);
        let ask = Command::RequestApproval {
            thread_id: ThreadId::new(1),
            turn: 1,
            request: crate::ApprovalRequest {
                always,
                ..request("r1")
            },
        };
        then(state, &ask, 4)
    }

    fn answered(decision: crate::ApprovalDecision) -> Effect {
        Effect::AnswerApproval {
            thread_id: ThreadId::new(1),
            turn: 1,
            request_id: "r1".into(),
            decision,
        }
    }

    fn mode_set(mode: crate::PermissionMode) -> Event {
        Event::PermissionModeSet {
            thread_id: ThreadId::new(1),
            mode,
        }
    }

    fn mode_of(state: &State) -> Option<crate::PermissionMode> {
        state.threads[&ThreadId::new(1)].permission_mode
    }

    /// The provider keeps a rule it suggested: the call is allowed, the
    /// grant goes with the answer, and the thread keeps nothing.
    #[test]
    fn always_allowing_a_rule_allows_the_call_with_the_providers_grant() {
        let state = offering(Some(crate::AlwaysAllow::Rules {
            label: "cargo test".into(),
        }));
        let always = resolve("r1", crate::ApprovalDecision::AllowAlways);
        assert_eq!(
            decide(&state, &always, ctx(5)),
            Ok(Decision {
                events: vec![resolved("r1", crate::ApprovalOutcome::AllowedAlways)],
                effects: vec![answered(crate::ApprovalDecision::AllowAlways)],
            })
        );
        let state = then(state, &always, 5);
        assert_eq!(status(&state), crate::ThreadStatus::Running);
        assert_eq!(mode_of(&state), None);
    }

    /// Accepting edits from now on is the thread's own mode, which its
    /// next start sets again.
    #[test]
    fn always_allowing_edits_keeps_the_thread_accepting_edits() {
        let state = offering(Some(crate::AlwaysAllow::AcceptEdits));
        let always = resolve("r1", crate::ApprovalDecision::AllowAlways);
        assert_eq!(
            decide(&state, &always, ctx(5)),
            Ok(Decision {
                events: vec![
                    resolved("r1", crate::ApprovalOutcome::AllowedAlways),
                    mode_set(crate::PermissionMode::AcceptEdits),
                ],
                effects: vec![answered(crate::ApprovalDecision::AllowAlways)],
            })
        );
        let state = then(state, &always, 5);
        assert_eq!(mode_of(&state), Some(crate::PermissionMode::AcceptEdits));
        // Already its mode: nothing new to keep.
        let ask_again = Command::RequestApproval {
            thread_id: ThreadId::new(1),
            turn: 1,
            request: crate::ApprovalRequest {
                always: Some(crate::AlwaysAllow::AcceptEdits),
                ..request("r2")
            },
        };
        let state = then(state, &ask_again, 6);
        let again = Command::ResolveApproval {
            thread_id: ThreadId::new(1),
            request_id: "r2".into(),
            decision: crate::ApprovalDecision::AllowAlways,
        };
        assert_eq!(
            decide(&state, &again, ctx(7)).unwrap().events,
            vec![Event::ApprovalResolved {
                thread_id: ThreadId::new(1),
                turn: 1,
                request_id: "r2".into(),
                outcome: crate::ApprovalOutcome::AllowedAlways,
            }]
        );
        // The next turns start in it.
        let state = then(state, &end(1, TurnOutcome::Completed), 8);
        let effects = decide(&state, &send(1, "more"), ctx_at(9)).unwrap().effects;
        assert!(
            matches!(
                &effects[..],
                [Effect::RunTurn {
                    permission_mode: Some(crate::PermissionMode::AcceptEdits),
                    ..
                }]
            ),
            "{effects:?}"
        );
    }

    #[test]
    fn always_allow_answers_only_a_request_that_offers_it() {
        let state = offering(None);
        assert!(matches!(
            decide(
                &state,
                &resolve("r1", crate::ApprovalDecision::AllowAlways),
                ctx(5)
            ),
            Err(DecideError::InvalidAnswer { .. })
        ));
        let state = asking(
            "q",
            crate::RequestKind::Plan {
                plan: "1. Add it".into(),
            },
        );
        assert!(matches!(
            decide(
                &state,
                &resolve("q", crate::ApprovalDecision::AllowAlways),
                ctx(5)
            ),
            Err(DecideError::InvalidAnswer { .. })
        ));
    }

    /// A plan approved in a mode leaves the thread in it, from its next
    /// start too, as accepting edits from an approval does.
    #[test]
    fn an_approved_plan_keeps_the_thread_in_the_mode_chosen() {
        let state = asking(
            "p",
            crate::RequestKind::Plan {
                plan: "1. Add it".into(),
            },
        );
        let approve = resolve(
            "p",
            crate::ApprovalDecision::ApprovePlan {
                mode: crate::PermissionMode::Default,
            },
        );
        let state = then(state, &approve, 5);
        assert_eq!(mode_of(&state), Some(crate::PermissionMode::Default));
        let state = then(state, &end(1, TurnOutcome::Completed), 6);
        let effects = decide(&state, &send(1, "go on"), ctx_at(7))
            .unwrap()
            .effects;
        assert!(
            matches!(
                &effects[..],
                [Effect::RunTurn {
                    permission_mode: Some(crate::PermissionMode::Default),
                    ..
                }]
            ),
            "{effects:?}"
        );
    }

    // Worktrees.

    /// `state` after `command`, which must be accepted, decided with the
    /// next free ids `id`; its effects are left out.
    fn applied(mut state: State, command: &Command, id: u64) -> State {
        for event in decide(&state, command, ctx(id)).unwrap().events {
            state.apply(&event);
        }
        state
    }

    fn in_worktree(project: u64) -> Command {
        starting_from(project, StartFrom::CurrentCommit)
    }

    fn starting_from(project: u64, start: StartFrom) -> Command {
        Command::CreateThreadInWorktree {
            setup: Default::default(),
            model: None,
            title: "t".into(),
            project_id: ProjectId::new(project),
            start,
            setup_script: None,
        }
    }

    fn record_worktree(thread: u64, path: &str) -> Command {
        Command::RecordWorktree {
            thread_id: ThreadId::new(thread),
            path: path.into(),
        }
    }

    /// Project 1 at `work/app`, and thread 2 in a worktree of it, being
    /// created.
    fn thread_in_new_worktree() -> State {
        applied(
            after(&[create_project(&abs("work/app"))]),
            &in_worktree(1),
            2,
        )
    }

    #[test]
    fn a_terminal_thread_runs_its_command_and_takes_no_messages() {
        let state = after(&[create_project(&abs("work/app"))]);
        let create = |project: Option<u64>, worktree: bool| Command::CreateTerminalThread {
            title: "codex".into(),
            project_id: project.map(ProjectId::new),
            worktree: worktree.then_some(StartFrom::CurrentCommit),
            setup_script: None,
            command: " codex ".into(),
        };
        let thread_id = ThreadId::new(2);
        let started = Event::TerminalThreadStarted {
            thread_id,
            command: "codex".into(),
        };
        // In a worktree it is a worktree thread that also runs a command.
        let mut plain = decide(&state, &in_worktree(1), ctx(2)).unwrap();
        let decision = decide(&state, &create(Some(1), true), ctx(2)).unwrap();
        assert_eq!(decision.effects, plain.effects);
        plain.events.remove(0);
        assert_eq!(decision.events[1], started);
        assert_eq!(decision.events[2..], plain.events);

        let making = applied(state.clone(), &create(Some(1), true), 2);
        assert_eq!(
            making.terminal_place(thread_id),
            Err(DecideError::WorktreeNotReady(thread_id))
        );
        let ready = applied(making, &record_worktree(2, "wt"), 3);
        let place = TerminalPlace {
            folder: WorkingFolder::Worktree("wt".into()),
            project: Some(ProjectRoot::from_stored(abs("work/app"))),
            command: Some("codex".into()),
        };
        assert_eq!(ready.terminal_place(thread_id), Ok(place));
        let message = Command::SendMessage {
            thread_id,
            message: "hi".into(),
        };
        assert_eq!(
            decide(&ready, &message, ctx(3)),
            Err(DecideError::TerminalThread(thread_id))
        );

        // With no project there is nothing to make a worktree of.
        let home = applied(state, &create(None, true), 2);
        assert_eq!(home.threads[&thread_id].worktree, None);
        assert_eq!(
            home.terminal_place(thread_id).unwrap().folder,
            WorkingFolder::Home
        );
        let archived = applied(home, &Command::ArchiveThread { thread_id }, 3);
        assert_eq!(
            archived.terminal_place(thread_id),
            Err(DecideError::ArchivedTerminals(thread_id))
        );
    }

    #[test]
    fn a_thread_in_a_worktree_asks_for_the_worktree_on_its_own_branch() {
        let state = after(&[create_project(&abs("work/app"))]);
        let decision = decide(&state, &in_worktree(1), ctx(2)).unwrap();
        assert_eq!(
            decision,
            Decision {
                events: vec![
                    Event::ThreadCreated {
                        thread_id: ThreadId::new(2),
                        project_id: Some(ProjectId::new(1)),
                        title: "t".into(),
                        created_at: Timestamp::from_millis(1_000),
                        created_by: None,
                    },
                    Event::WorktreeRequested {
                        thread_id: ThreadId::new(2),
                        branch: "oneiric/thread-2".into(),
                        start: StartFrom::CurrentCommit,
                        setup_script: None,
                    },
                ],
                effects: vec![Effect::CreateWorktree {
                    thread_id: ThreadId::new(2),
                    repo: ProjectRoot::from_stored(abs("work/app")),
                    branch: "oneiric/thread-2".into(),
                    from: StartFrom::CurrentCommit,
                    setup_script: None,
                    start: WorktreeStart::Add,
                }],
            }
        );
        let state = thread_in_new_worktree();
        assert_eq!(
            state.threads[&ThreadId::new(2)].worktree,
            Some(Worktree {
                branch: "oneiric/thread-2".into(),
                start: StartFrom::CurrentCommit,
                state: WorktreeState::Creating,
                setup_failure: None,
                setup_script: None,
            })
        );
    }

    #[test]
    fn a_worktree_needs_a_project_that_is_not_archived() {
        let state = after(&[create_project(&abs("work/app"))]);
        assert_eq!(
            decide(&state, &in_worktree(5), ctx(2)),
            Err(DecideError::UnknownProject(ProjectId::new(5)))
        );
        let state = applied(
            state,
            &Command::ArchiveProject {
                project_id: ProjectId::new(1),
            },
            2,
        );
        assert_eq!(
            decide(&state, &in_worktree(1), ctx(3)),
            Err(DecideError::ArchivedProject { name: "app".into() })
        );
    }

    /// The project remembers whether its last new thread asked for a
    /// worktree, so the next one can start the same way.
    #[test]
    fn a_project_remembers_whether_its_last_thread_had_a_worktree() {
        let state = thread_in_new_worktree();
        assert!(state.projects[&ProjectId::new(1)].new_threads_in_worktree);
        let state = applied(
            state,
            &Command::CreateThread {
                setup: Default::default(),
                issue: None,
                model: None,
                title: "u".into(),
                project_id: Some(ProjectId::new(1)),
            },
            3,
        );
        assert!(!state.projects[&ProjectId::new(1)].new_threads_in_worktree);
    }

    /// A message sent while the worktree is made waits in the queue, and
    /// goes, in the worktree, once it is there.
    #[test]
    fn a_message_waits_for_the_worktree_then_runs_in_it() {
        let state = thread_in_new_worktree();
        assert_eq!(
            events_of(&state, &send(2, "hi"), ctx(3)),
            Ok(vec![Event::MessageQueued {
                attachments: Vec::new(),
                thread_id: ThreadId::new(2),
                message_id: 1,
                text: "hi".into(),
            }])
        );
        let state = applied(state, &send(2, "hi"), 3);
        let path = abs("worktrees/app/thread-2");
        let decision = decide(&state, &record_worktree(2, &path), ctx_at(9)).unwrap();
        assert_eq!(
            decision,
            Decision {
                events: vec![
                    Event::WorktreeCreated {
                        thread_id: ThreadId::new(2),
                        path: path.clone(),
                    },
                    Event::QueuedMessageSent {
                        thread_id: ThreadId::new(2),
                        message_id: 1,
                    },
                    Event::TurnStarted {
                        attachments: Vec::new(),
                        thread_id: ThreadId::new(2),
                        turn: 1,
                        text: Some("hi".into()),
                        started_at: Timestamp::from_millis(9),
                    },
                ],
                effects: vec![Effect::RunTurn {
                    effort: None,
                    model: None,
                    thread_id: ThreadId::new(2),
                    turn: 1,
                    message: "hi".into(),
                    folder: WorkingFolder::Worktree(path.clone()),
                    resume: None,
                    auto_resume: None,
                    permission_mode: None,
                }],
            }
        );
        // Later turns run there too.
        let state = applied(state, &record_worktree(2, &path), 4);
        let state = applied(
            state,
            &Command::EndTurn {
                model: None,
                thread_id: ThreadId::new(2),
                turn: 1,
                outcome: TurnOutcome::Completed,
                reply: None,
                usage: None,
            },
            5,
        );
        let next = decide(&state, &send(2, "more"), ctx(6)).unwrap();
        assert!(
            matches!(&next.effects[..], [Effect::RunTurn { folder: WorkingFolder::Worktree(at), .. }] if *at == path),
            "{next:?}"
        );
    }

    #[test]
    fn a_worktree_made_with_nothing_queued_starts_nothing() {
        let state = thread_in_new_worktree();
        let path = abs("worktrees/app/thread-2");
        assert_eq!(
            events_of(&state, &record_worktree(2, &path), ctx(3)),
            Ok(vec![Event::WorktreeCreated {
                thread_id: ThreadId::new(2),
                path: path.clone(),
            }])
        );
        // Reported twice, or for a thread with no worktree being made, it
        // changes nothing.
        let state = applied(state, &record_worktree(2, &path), 3);
        assert_eq!(
            events_of(&state, &record_worktree(2, "x"), ctx(4)),
            Ok(vec![])
        );
    }

    #[test]
    fn a_queued_message_cannot_be_sent_now_before_the_worktree_is_there() {
        let state = applied(thread_in_new_worktree(), &send(2, "hi"), 3);
        assert_eq!(
            decide(
                &state,
                &Command::SendQueuedMessageNow {
                    thread_id: ThreadId::new(2),
                    message_id: 1,
                },
                ctx(4)
            ),
            Err(DecideError::WorktreeNotReady(ThreadId::new(2)))
        );
    }

    /// A worktree that could not be made says why on the thread, which
    /// takes no message: there is nowhere to run it.
    #[test]
    fn a_failed_worktree_is_kept_on_the_thread_and_refuses_messages() {
        let state = applied(thread_in_new_worktree(), &send(2, "hi"), 3);
        let fail = Command::FailWorktree {
            thread_id: ThreadId::new(2),
            message: "fatal: not a git repository".into(),
        };
        assert_eq!(
            events_of(&state, &fail, ctx(4)),
            Ok(vec![Event::WorktreeFailed {
                thread_id: ThreadId::new(2),
                message: "fatal: not a git repository".into(),
            }])
        );
        let state = applied(state, &fail, 4);
        assert_eq!(
            state.threads[&ThreadId::new(2)].worktree,
            Some(Worktree {
                branch: "oneiric/thread-2".into(),
                start: StartFrom::CurrentCommit,
                state: WorktreeState::Failed {
                    message: "fatal: not a git repository".into(),
                    path: None,
                },
                setup_failure: None,
                setup_script: None,
            })
        );
        assert_eq!(
            decide(&state, &send(2, "again"), ctx(5)),
            Err(DecideError::WorktreeFailed(ThreadId::new(2)))
        );
    }

    #[test]
    fn a_worktree_left_unmade_by_a_restart_fails() {
        let effect = Effect::CreateWorktree {
            thread_id: ThreadId::new(2),
            repo: ProjectRoot::from_stored(abs("work/app")),
            branch: "oneiric/thread-2".into(),
            from: StartFrom::CurrentCommit,
            setup_script: None,
            start: WorktreeStart::Add,
        };
        let state = applied(thread_in_new_worktree(), &effect.interrupted(), 3);
        assert!(matches!(
            state.threads[&ThreadId::new(2)].worktree,
            Some(Worktree {
                state: WorktreeState::Failed { .. },
                ..
            })
        ));
    }

    fn start_setup(thread: u64, path: &str) -> Command {
        Command::StartWorktreeSetup {
            thread_id: ThreadId::new(thread),
            path: path.into(),
            script: "pnpm i".into(),
        }
    }

    fn end_setup(thread: u64, failure: Option<&str>) -> Command {
        Command::EndWorktreeSetup {
            thread_id: ThreadId::new(thread),
            failure: failure.map(|message| SetupFailure {
                message: message.into(),
                output: "npm ERR! missing".into(),
            }),
        }
    }

    /// With a setup script, the worktree is made but messages still wait
    /// while it runs; once it succeeds, the first goes, in the worktree.
    #[test]
    fn a_message_waits_for_the_setup_script_then_runs_in_the_worktree() {
        let path = abs("worktrees/app/thread-2");
        let state = thread_in_new_worktree();
        assert_eq!(
            events_of(&state, &start_setup(2, &path), ctx(3)),
            Ok(vec![Event::WorktreeSetupStarted {
                thread_id: ThreadId::new(2),
                path: path.clone(),
                script: "pnpm i".into(),
            }])
        );
        let state = applied(state, &start_setup(2, &path), 3);
        assert_eq!(
            state.threads[&ThreadId::new(2)].worktree,
            Some(Worktree {
                start: StartFrom::CurrentCommit,
                branch: "oneiric/thread-2".into(),
                state: WorktreeState::SettingUp {
                    path: path.clone(),
                    script: "pnpm i".into(),
                },
                setup_failure: None,
                setup_script: None,
            })
        );
        // Not where turns run yet; messages and git wait.
        assert_eq!(
            state.working_folder(ThreadId::new(2)),
            Some(WorkingFolder::Project(ProjectRoot::from_stored(abs(
                "work/app"
            ))))
        );
        assert!(matches!(
            events_of(&state, &send(2, "hi"), ctx(4)).as_deref(),
            Ok([Event::MessageQueued { .. }])
        ));
        let state = applied(state, &send(2, "hi"), 4);
        assert_eq!(
            decide(
                &state,
                &Command::SendQueuedMessageNow {
                    thread_id: ThreadId::new(2),
                    message_id: 1,
                },
                ctx(5)
            ),
            Err(DecideError::WorktreeNotReady(ThreadId::new(2)))
        );
        assert_eq!(
            decide(
                &state,
                &Command::RunGitAction {
                    thread_id: ThreadId::new(2),
                    action: GitAction::Pull,
                    message: None,
                    new_branch: false,
                },
                ctx(5)
            ),
            Err(DecideError::WorktreeNotReady(ThreadId::new(2)))
        );
        // A second worktree report changes nothing.
        assert_eq!(
            events_of(&state, &record_worktree(2, &path), ctx(5)),
            Ok(vec![])
        );
        let decision = decide(&state, &end_setup(2, None), ctx_at(9)).unwrap();
        assert_eq!(
            decision.events[..2],
            [
                Event::WorktreeSetupEnded {
                    thread_id: ThreadId::new(2),
                    failure: None,
                },
                Event::QueuedMessageSent {
                    thread_id: ThreadId::new(2),
                    message_id: 1,
                },
            ]
        );
        assert!(
            matches!(&decision.effects[..], [Effect::RunTurn { folder: WorkingFolder::Worktree(at), .. }] if *at == path),
            "{decision:?}"
        );
        let state = applied(state, &end_setup(2, None), 6);
        assert!(matches!(
            &state.threads[&ThreadId::new(2)].worktree,
            Some(Worktree { state: WorktreeState::Ready { path: at }, setup_failure: None, .. }) if *at == path
        ));
        // Reported twice, it changes nothing.
        assert_eq!(events_of(&state, &end_setup(2, None), ctx(7)), Ok(vec![]));
    }

    /// A setup script that fails leaves the worktree ready with a warning:
    /// what waited stays queued, paused, until the user sends a message,
    /// which goes on without the setup and clears the warning.
    #[test]
    fn a_failed_setup_script_warns_and_pauses_the_queue() {
        let path = abs("worktrees/app/thread-2");
        let state = applied(thread_in_new_worktree(), &start_setup(2, &path), 3);
        let state = applied(state, &send(2, "hi"), 4);
        assert_eq!(
            events_of(&state, &end_setup(2, Some("exit code 1")), ctx(5)),
            Ok(vec![Event::WorktreeSetupEnded {
                thread_id: ThreadId::new(2),
                failure: Some(SetupFailure {
                    message: "exit code 1".into(),
                    output: "npm ERR! missing".into(),
                }),
            }])
        );
        let state = applied(state, &end_setup(2, Some("exit code 1")), 5);
        let thread = &state.threads[&ThreadId::new(2)];
        assert!(thread.queue_paused);
        assert_eq!(thread.queue.len(), 1);
        assert_eq!(
            thread.worktree.as_ref().unwrap().setup_failure,
            Some(SetupFailure {
                message: "exit code 1".into(),
                output: "npm ERR! missing".into(),
            })
        );
        let next = decide(&state, &send(2, "go on"), ctx(6)).unwrap();
        assert!(
            matches!(&next.effects[..], [Effect::RunTurn { folder: WorkingFolder::Worktree(at), .. }] if *at == path),
            "{next:?}"
        );
        let state = applied(state, &send(2, "go on"), 6);
        let thread = &state.threads[&ThreadId::new(2)];
        assert!(!thread.queue_paused);
        assert_eq!(thread.worktree.as_ref().unwrap().setup_failure, None);
    }

    /// A terminal thread's program waits for the setup as another's messages
    /// do: it runs once the script did, or was skipped.
    #[test]
    fn a_terminal_thread_does_not_run_in_a_half_prepared_worktree() {
        let path = abs("worktrees/app/thread-2");
        let create = Command::CreateTerminalThread {
            title: "codex".into(),
            project_id: Some(ProjectId::new(1)),
            worktree: Some(StartFrom::CurrentCommit),
            setup_script: Some("pnpm i".into()),
            command: "codex".into(),
        };
        let state = applied(after(&[create_project(&abs("work/app"))]), &create, 2);
        let state = applied(state, &start_setup(2, &path), 3);
        let failed = applied(state, &end_setup(2, Some("exit code 1")), 4);
        let thread_id = ThreadId::new(2);
        assert_eq!(
            failed.terminal_place(thread_id),
            Err(DecideError::SetupFailed(thread_id))
        );
        let skipped = applied(failed, &Command::SkipWorktreeSetup { thread_id }, 5);
        assert!(skipped.terminal_place(thread_id).is_ok());
    }

    /// A daemon that stops while the setup script runs fails the setup,
    /// not the worktree: the worktree is there.
    #[test]
    fn a_setup_left_unfinished_by_a_restart_fails_the_setup() {
        let path = abs("worktrees/app/thread-2");
        let effect = Effect::CreateWorktree {
            from: StartFrom::CurrentCommit,
            thread_id: ThreadId::new(2),
            repo: ProjectRoot::from_stored(abs("work/app")),
            branch: "oneiric/thread-2".into(),
            setup_script: None,
            start: WorktreeStart::Add,
        };
        let state = applied(thread_in_new_worktree(), &start_setup(2, &path), 3);
        let state = applied(state, &effect.interrupted(), 4);
        let worktree = state.threads[&ThreadId::new(2)].worktree.clone().unwrap();
        assert_eq!(worktree.state, WorktreeState::Ready { path });
        assert_eq!(
            worktree.setup_failure,
            Some(SetupFailure {
                message: "The daemon stopped before the worktree was ready.".into(),
                output: String::new(),
            })
        );
    }

    /// Deleting a thread while its setup script runs removes the worktree
    /// where it was made.
    #[test]
    fn deleting_a_thread_during_its_setup_removes_its_worktree() {
        let path = abs("state/worktrees/app/thread-2");
        let state = applied(thread_in_new_worktree(), &start_setup(2, &path), 3);
        assert_eq!(
            decide(&state, &delete_thread(2), ctx(4)).unwrap().effects,
            [remove_worktree(2, Some(&path))]
        );
    }

    /// Thread 2 in a new worktree of project 1 that runs `pnpm i` once
    /// it is made.
    fn thread_with_setup_script() -> State {
        applied(
            after(&[create_project(&abs("work/app"))]),
            &Command::CreateThreadInWorktree {
                setup: Default::default(),
                model: None,
                start: StartFrom::CurrentCommit,
                title: "t".into(),
                project_id: ProjectId::new(1),
                setup_script: Some("pnpm i".into()),
            },
            2,
        )
    }

    fn retry_worktree(thread: u64, script: Option<&str>) -> Command {
        Command::RetryWorktree {
            thread_id: ThreadId::new(thread),
            setup_script: script.map(str::to_owned),
        }
    }

    fn worktree_of(state: &State) -> &Worktree {
        state.threads[&ThreadId::new(2)].worktree.as_ref().unwrap()
    }

    /// The script the settings give when the thread is made is recorded
    /// and handed to the effect, so the steps to come are known at once;
    /// git's part, then the copies, move it on step by step.
    #[test]
    fn a_new_worktree_records_its_setup_script_and_moves_through_its_steps() {
        let state = after(&[create_project(&abs("work/app"))]);
        let decision = decide(
            &state,
            &Command::CreateThreadInWorktree {
                setup: Default::default(),
                model: None,
                start: StartFrom::CurrentCommit,
                title: "t".into(),
                project_id: ProjectId::new(1),
                setup_script: Some("pnpm i".into()),
            },
            ctx(2),
        )
        .unwrap();
        assert_eq!(
            decision.effects,
            [Effect::CreateWorktree {
                from: StartFrom::CurrentCommit,
                thread_id: ThreadId::new(2),
                repo: ProjectRoot::from_stored(abs("work/app")),
                branch: "oneiric/thread-2".into(),
                setup_script: Some("pnpm i".into()),
                start: WorktreeStart::Add,
            }]
        );
        let blank = decide(
            &state,
            &Command::CreateThreadInWorktree {
                setup: Default::default(),
                model: None,
                start: StartFrom::CurrentCommit,
                title: "t".into(),
                project_id: ProjectId::new(1),
                setup_script: Some("  ".into()),
            },
            ctx(2),
        )
        .unwrap();
        assert!(
            matches!(
                &blank.effects[..],
                [Effect::CreateWorktree {
                    setup_script: None,
                    ..
                }]
            ),
            "a blank script is none: {blank:?}"
        );
        let state = thread_with_setup_script();
        assert_eq!(worktree_of(&state).setup_script.as_deref(), Some("pnpm i"));
        let path = abs("wt/app/thread-2");
        let copy = Command::StartWorktreeCopy {
            thread_id: ThreadId::new(2),
            path: path.clone(),
            seed: None,
        };
        assert_eq!(
            events_of(&state, &copy, ctx(3)),
            Ok(vec![Event::WorktreeCopyStarted {
                thread_id: ThreadId::new(2),
                path: path.clone(),
            }])
        );
        let state = applied(state, &copy, 3);
        assert_eq!(
            worktree_of(&state).state,
            WorktreeState::Copying { path: path.clone() }
        );
        assert_eq!(events_of(&state, &copy, ctx(4)), Ok(vec![]), "twice");
        let state = applied(state, &start_setup(2, &path), 4);
        assert!(matches!(
            worktree_of(&state).state,
            WorktreeState::SettingUp { .. }
        ));
    }

    /// A worktree git could not make is made again on retry, with the
    /// script the settings give now; one whose files could not be copied
    /// in has its copies retried, where it is.
    #[test]
    fn retrying_a_failed_worktree_starts_again_at_the_step_that_failed() {
        let fail = |thread: u64| Command::FailWorktree {
            thread_id: ThreadId::new(thread),
            message: "fatal: not a git repository".into(),
        };
        let state = applied(thread_with_setup_script(), &send(2, "hi"), 3);
        let state = applied(state, &fail(2), 4);
        let decision = decide(&state, &retry_worktree(2, Some("npm ci")), ctx(5)).unwrap();
        assert_eq!(
            decision,
            Decision {
                events: vec![Event::WorktreeRetried {
                    thread_id: ThreadId::new(2),
                    setup_script: Some("npm ci".into()),
                }],
                effects: vec![Effect::CreateWorktree {
                    from: StartFrom::CurrentCommit,
                    thread_id: ThreadId::new(2),
                    repo: ProjectRoot::from_stored(abs("work/app")),
                    branch: "oneiric/thread-2".into(),
                    setup_script: Some("npm ci".into()),
                    start: WorktreeStart::Add,
                }],
            }
        );
        let retried = applied(state, &retry_worktree(2, Some("npm ci")), 5);
        assert_eq!(worktree_of(&retried).state, WorktreeState::Creating);
        assert_eq!(
            worktree_of(&retried).setup_script.as_deref(),
            Some("npm ci")
        );
        assert_eq!(
            events_of(&retried, &retry_worktree(2, Some("npm ci")), ctx(6)),
            Ok(vec![]),
            "nothing failed now"
        );
        // Still queued: it goes once the worktree is ready.
        assert_eq!(retried.threads[&ThreadId::new(2)].queue.len(), 1);

        let path = abs("wt/app/thread-2");
        let copying = applied(
            thread_with_setup_script(),
            &Command::StartWorktreeCopy {
                thread_id: ThreadId::new(2),
                path: path.clone(),
                seed: None,
            },
            3,
        );
        let not_copied = applied(copying, &fail(2), 4);
        assert_eq!(
            worktree_of(&not_copied).state,
            WorktreeState::Failed {
                message: "fatal: not a git repository".into(),
                path: Some(path.clone()),
            }
        );
        let decision = decide(&not_copied, &retry_worktree(2, None), ctx(5)).unwrap();
        assert!(
            matches!(&decision.effects[..], [Effect::CreateWorktree { start: WorktreeStart::Copy { path: at }, setup_script: None, .. }] if *at == path),
            "{decision:?}"
        );
        let retried = applied(not_copied, &retry_worktree(2, None), 5);
        assert_eq!(worktree_of(&retried).state, WorktreeState::Copying { path });
    }

    /// A failed setup script runs again on retry, as the settings give it
    /// now, in the worktree as it is; messages wait for it again, and its
    /// success sends what waited.
    #[test]
    fn retrying_a_failed_setup_script_runs_it_again_then_sends_what_waited() {
        let path = abs("wt/app/thread-2");
        let state = applied(thread_with_setup_script(), &start_setup(2, &path), 3);
        let state = applied(state, &send(2, "hi"), 4);
        let state = applied(state, &end_setup(2, Some("exit code 1")), 5);
        let decision = decide(
            &state,
            &retry_worktree(2, Some("pnpm i --no-frozen")),
            ctx(6),
        )
        .unwrap();
        assert_eq!(
            decision.effects,
            [Effect::CreateWorktree {
                from: StartFrom::CurrentCommit,
                thread_id: ThreadId::new(2),
                repo: ProjectRoot::from_stored(abs("work/app")),
                branch: "oneiric/thread-2".into(),
                setup_script: Some("pnpm i --no-frozen".into()),
                start: WorktreeStart::Script { path: path.clone() },
            }]
        );
        let state = applied(state, &retry_worktree(2, Some("pnpm i --no-frozen")), 6);
        let worktree = worktree_of(&state);
        assert_eq!(
            worktree.state,
            WorktreeState::SettingUp {
                path,
                script: "pnpm i --no-frozen".into(),
            }
        );
        assert_eq!(worktree.setup_failure, None);
        assert!(matches!(
            events_of(&state, &send(2, "more"), ctx(7)).as_deref(),
            Ok([Event::MessageQueued { .. }])
        ));
        // The queue the failure paused waits for the retry's end, then goes.
        assert!(!state.threads[&ThreadId::new(2)].queue_paused);
        let ended = decide(&state, &end_setup(2, None), ctx(8)).unwrap();
        assert!(
            ended.events.contains(&Event::QueuedMessageSent {
                thread_id: ThreadId::new(2),
                message_id: 1,
            }),
            "{ended:?}"
        );
        // Interrupted by a restart, the retried script fails again.
        let effect = decision.effects[0].clone();
        let state = applied(state, &effect.interrupted(), 8);
        assert!(worktree_of(&state).setup_failure.is_some());
    }

    /// While a git action runs in the worktree, its failed script cannot
    /// be retried, so Retry is not offered; going on without it still is.
    #[test]
    fn a_failed_script_is_not_offered_for_retry_while_git_runs() {
        let path = abs("wt/app/thread-2");
        let state = applied(thread_with_setup_script(), &start_setup(2, &path), 3);
        let state = applied(state, &end_setup(2, Some("exit code 1")), 4);
        assert!(state.threads[&ThreadId::new(2)].can_retry_setup());
        let state = applied(
            state,
            &Command::RunGitAction {
                thread_id: ThreadId::new(2),
                action: GitAction::Pull,
                message: None,
                new_branch: false,
            },
            5,
        );
        let thread = &state.threads[&ThreadId::new(2)];
        assert!(!thread.can_retry_setup());
        assert!(thread.worktree.as_ref().unwrap().can_skip());
        assert_eq!(
            decide(&state, &retry_worktree(2, Some("pnpm i")), ctx(6)),
            Err(DecideError::GitActionRunning(ThreadId::new(2)))
        );
    }

    /// Going on without a failed setup script clears it and sends what
    /// waited, in the worktree; so does a retry once the settings give no
    /// script. With nothing failed, it changes nothing.
    #[test]
    fn going_on_without_a_failed_setup_script_sends_what_waited() {
        let path = abs("wt/app/thread-2");
        let state = applied(thread_with_setup_script(), &start_setup(2, &path), 3);
        let state = applied(state, &send(2, "hi"), 4);
        let skip = Command::SkipWorktreeSetup {
            thread_id: ThreadId::new(2),
        };
        assert_eq!(
            events_of(&state, &skip, ctx(5)),
            Ok(vec![]),
            "still running"
        );
        let failed = applied(state, &end_setup(2, Some("exit code 1")), 5);
        for command in [
            skip.clone(),
            retry_worktree(2, None),
            retry_worktree(2, Some("  ")),
        ] {
            let decision = decide(&failed, &command, ctx(6)).unwrap();
            assert_eq!(
                decision.events[..2],
                [
                    Event::WorktreeSetupSkipped {
                        thread_id: ThreadId::new(2),
                    },
                    Event::QueuedMessageSent {
                        thread_id: ThreadId::new(2),
                        message_id: 1,
                    },
                ],
                "{command:?}"
            );
            assert!(
                matches!(&decision.effects[..], [Effect::RunTurn { folder: WorkingFolder::Worktree(at), message, .. }] if *at == path && message.text == "hi"),
                "{decision:?}"
            );
        }
        let state = applied(failed, &skip, 6);
        let thread = &state.threads[&ThreadId::new(2)];
        assert!(!thread.queue_paused);
        assert_eq!(thread.worktree.as_ref().unwrap().setup_failure, None);
        assert_eq!(events_of(&state, &skip, ctx(7)), Ok(vec![]), "twice");
    }

    #[test]
    fn a_threads_working_folder_is_its_ready_worktree_else_its_project_or_home() {
        let creating = thread_in_new_worktree();
        let thread = ThreadId::new(2);
        assert_eq!(
            creating.working_folder(thread),
            Some(WorkingFolder::Project(ProjectRoot::from_stored(abs(
                "work/app"
            ))))
        );
        let ready = applied(creating, &record_worktree(2, &abs("wt/thread-2")), 3);
        assert_eq!(
            ready.working_folder(thread),
            Some(WorkingFolder::Worktree(abs("wt/thread-2")))
        );
        let projectless = applied(
            ready,
            &Command::CreateThread {
                setup: Default::default(),
                issue: None,
                model: None,
                title: "t".into(),
                project_id: None,
            },
            4,
        );
        assert_eq!(
            projectless.working_folder(ThreadId::new(4)),
            Some(WorkingFolder::Home)
        );
        assert_eq!(projectless.working_folder(ThreadId::new(99)), None);
    }

    #[test]
    fn the_folders_whose_pull_requests_are_looked_up_are_shown_threads_in_projects() {
        let ready = applied(
            thread_in_new_worktree(),
            &record_worktree(2, &abs("wt/thread-2")),
            3,
        );
        let projectless = applied(
            ready,
            &Command::CreateThread {
                setup: Default::default(),
                issue: None,
                model: None,
                title: "t".into(),
                project_id: None,
            },
            4,
        );
        let second = applied(
            projectless,
            &Command::CreateThread {
                setup: Default::default(),
                issue: None,
                model: None,
                title: "t".into(),
                project_id: Some(ProjectId::new(1)),
            },
            5,
        );
        assert_eq!(
            second.project_folders(),
            [
                (
                    ThreadId::new(2),
                    WorkingFolder::Worktree(abs("wt/thread-2"))
                ),
                (
                    ThreadId::new(5),
                    WorkingFolder::Project(ProjectRoot::from_stored(abs("work/app")))
                ),
            ],
            "the thread in no project works in the home folder"
        );
        let archived = applied(
            second,
            &Command::ArchiveThread {
                thread_id: ThreadId::new(5),
            },
            6,
        );
        assert_eq!(
            archived.project_folders(),
            [(
                ThreadId::new(2),
                WorkingFolder::Worktree(abs("wt/thread-2"))
            )]
        );
        let project_archived = applied(
            archived,
            &Command::ArchiveProject {
                project_id: ProjectId::new(1),
            },
            7,
        );
        assert_eq!(project_archived.project_folders(), []);
    }

    fn remove_worktree(thread: u64, path: Option<&str>) -> Effect {
        Effect::RemoveWorktree {
            thread_id: ThreadId::new(thread),
            repo: ProjectRoot::from_stored(abs("work/app")),
            path: path.map(str::to_owned),
            branch: Some(format!("oneiric/thread-{thread}")),
        }
    }

    /// Deleting a thread removes its worktree and branch after the
    /// deletion is committed: the recorded folder once it is ready, the
    /// folder the executor chose while it is being made (the executor
    /// waits for it) or after it failed (it may be half made).
    #[test]
    fn deleting_a_thread_removes_its_worktree() {
        let path = abs("state/worktrees/app/thread-2");
        let ready = applied(thread_in_new_worktree(), &record_worktree(2, &path), 3);
        assert_eq!(
            decide(&ready, &delete_thread(2), ctx(4)).unwrap(),
            Decision {
                events: vec![Event::ThreadDeleted {
                    thread_id: ThreadId::new(2)
                }],
                effects: vec![remove_worktree(2, Some(&path))],
            }
        );
        assert_eq!(
            decide(&thread_in_new_worktree(), &delete_thread(2), ctx(3))
                .unwrap()
                .effects,
            [remove_worktree(2, None)]
        );
        let failed = applied(
            thread_in_new_worktree(),
            &Command::FailWorktree {
                thread_id: ThreadId::new(2),
                message: "no".into(),
            },
            3,
        );
        assert_eq!(
            decide(&failed, &delete_thread(2), ctx(4)).unwrap().effects,
            [remove_worktree(2, None)]
        );
        // A thread that ran a turn there stops its process first.
        let ran = applied(ready, &send(2, "hi"), 4);
        assert_eq!(
            decide(&ran, &delete_thread(2), ctx(5)).unwrap().effects,
            [
                Effect::EndRun {
                    thread_id: ThreadId::new(2)
                },
                remove_worktree(2, Some(&path)),
            ]
        );
    }

    /// Archiving keeps the worktree: an archived thread can come back.
    #[test]
    fn archiving_a_thread_keeps_its_worktree() {
        let path = abs("state/worktrees/app/thread-2");
        let ready = applied(thread_in_new_worktree(), &record_worktree(2, &path), 3);
        let archive = Command::ArchiveThread {
            thread_id: ThreadId::new(2),
        };
        assert_eq!(decide(&ready, &archive, ctx(4)).unwrap().effects, []);
        let project = Command::ArchiveProject {
            project_id: ProjectId::new(1),
        };
        assert_eq!(decide(&ready, &project, ctx(4)).unwrap().effects, []);
    }

    #[test]
    fn deleting_a_project_removes_its_threads_worktrees() {
        let path = abs("state/worktrees/app/thread-2");
        let state = applied(thread_in_new_worktree(), &record_worktree(2, &path), 3);
        let state = applied(
            state,
            &Command::CreateThread {
                setup: Default::default(),
                issue: None,
                model: None,
                title: "plain".into(),
                project_id: Some(ProjectId::new(1)),
            },
            3,
        );
        assert_eq!(
            decide(&state, &delete_project(1, &[2, 3]), ctx(4))
                .unwrap()
                .effects,
            [remove_worktree(2, Some(&path))]
        );
    }

    /// A removal the daemon stopped during is not asked for again: its
    /// interruption is refused, as the thread is gone.
    #[test]
    fn a_removal_left_unfinished_by_a_restart_is_not_run_again() {
        let path = abs("state/worktrees/app/thread-2");
        let ready = applied(thread_in_new_worktree(), &record_worktree(2, &path), 3);
        let deleted = applied(ready, &delete_thread(2), 4);
        assert_eq!(
            decide(
                &deleted,
                &remove_worktree(2, Some(&path)).interrupted(),
                ctx(5)
            ),
            Err(DecideError::UnknownThread(ThreadId::new(2)))
        );
    }

    // Git actions (ADR 0017).

    /// Project 1 at `work/app`, and thread 2 in it, in its folder.
    fn thread_in_checkout() -> State {
        after(&[
            create_project(&abs("work/app")),
            Command::CreateThread {
                setup: Default::default(),
                issue: None,
                model: None,
                title: "t".into(),
                project_id: Some(ProjectId::new(1)),
            },
        ])
    }

    fn run_git(thread: u64, action: GitAction) -> Command {
        Command::RunGitAction {
            thread_id: ThreadId::new(thread),
            action,
            message: None,
            new_branch: false,
        }
    }

    fn git_step(thread: u64, step: GitStep) -> Command {
        Command::RecordGitStep {
            thread_id: ThreadId::new(thread),
            step,
        }
    }

    fn end_git(thread: u64, failure: Option<&str>) -> Command {
        Command::EndGitAction {
            thread_id: ThreadId::new(thread),
            failure: failure.map(str::to_owned),
        }
    }

    fn committed() -> GitStep {
        GitStep::Committed {
            sha: "abc1234".into(),
            subject: "Add x".into(),
        }
    }

    #[test]
    fn a_git_action_runs_in_the_threads_working_folder() {
        let state = thread_in_checkout();
        assert_eq!(
            decide(&state, &run_git(2, GitAction::CommitAndPush), ctx(3)).unwrap(),
            Decision {
                events: vec![Event::GitActionStarted {
                    thread_id: ThreadId::new(2),
                    turn: 0,
                    action: GitAction::CommitAndPush,
                    started_at: Timestamp::from_millis(1_000),
                }],
                effects: vec![Effect::RunGitAction {
                    thread_id: ThreadId::new(2),
                    folder: WorkingFolder::Project(ProjectRoot::from_stored(abs("work/app"))),
                    action: GitAction::CommitAndPush,
                    message: None,
                    new_branch: None,
                }],
            }
        );
        let path = abs("wt/thread-2");
        let ready = applied(thread_in_new_worktree(), &record_worktree(2, &path), 3);
        let command = Command::RunGitAction {
            thread_id: ThreadId::new(2),
            action: GitAction::Commit,
            message: Some("Fix it".into()),
            new_branch: false,
        };
        assert_eq!(
            decide(&ready, &command, ctx(4)).unwrap().effects,
            [Effect::RunGitAction {
                thread_id: ThreadId::new(2),
                folder: WorkingFolder::Worktree(path),
                action: GitAction::Commit,
                message: Some("Fix it".into()),
                new_branch: None,
            }]
        );
    }

    /// Committing from the default branch can move the changes to a
    /// branch of the thread's own first.
    #[test]
    fn a_commit_can_move_the_changes_to_the_threads_own_branch() {
        let command = Command::RunGitAction {
            thread_id: ThreadId::new(2),
            action: GitAction::Commit,
            message: None,
            new_branch: true,
        };
        let decision = decide(&thread_in_checkout(), &command, ctx(3)).unwrap();
        assert!(matches!(
            &decision.effects[..],
            [Effect::RunGitAction { new_branch: Some(branch), .. }] if branch == "oneiric/thread-2"
        ));
        let push = Command::RunGitAction {
            thread_id: ThreadId::new(2),
            action: GitAction::Push,
            message: None,
            new_branch: true,
        };
        assert!(matches!(
            &decide(&thread_in_checkout(), &push, ctx(3))
                .unwrap()
                .effects[..],
            [Effect::RunGitAction {
                new_branch: None,
                ..
            }]
        ));
    }

    #[test]
    fn a_git_action_needs_a_repository_and_a_quiet_thread() {
        let projectless = after(&[Command::CreateThread {
            setup: Default::default(),
            issue: None,
            model: None,
            title: "t".into(),
            project_id: None,
        }]);
        assert_eq!(
            decide(&projectless, &run_git(1, GitAction::Commit), ctx(2)),
            Err(DecideError::NoRepository(ThreadId::new(1)))
        );
        let running = applied(thread_in_checkout(), &run_git(2, GitAction::Commit), 3);
        assert_eq!(
            decide(&running, &run_git(2, GitAction::Push), ctx(4)),
            Err(DecideError::GitActionRunning(ThreadId::new(2)))
        );
        let in_turn = applied(thread_in_checkout(), &send(2, "hi"), 3);
        assert_eq!(
            decide(&in_turn, &run_git(2, GitAction::Commit), ctx(4)),
            Err(DecideError::TurnRunning(ThreadId::new(2)))
        );
        assert_eq!(
            decide(
                &thread_in_new_worktree(),
                &run_git(2, GitAction::Commit),
                ctx(3)
            ),
            Err(DecideError::WorktreeNotReady(ThreadId::new(2)))
        );
        let blank = Command::RunGitAction {
            thread_id: ThreadId::new(2),
            action: GitAction::Commit,
            message: Some("  \n".into()),
            new_branch: false,
        };
        assert_eq!(
            decide(&thread_in_checkout(), &blank, ctx(3)),
            Err(DecideError::EmptyMessage)
        );
    }

    /// A snapshot at each turn's start and end, before the decision's own
    /// effects; the deleted thread's dropped; none in no project.
    #[test]
    fn turns_are_snapshotted_at_both_ends() {
        let state = thread_in_checkout();
        let start = decide(&state, &send(2, "hi"), ctx(3)).unwrap();
        let effects = snapshot_effects(&state, &start);
        let folder = state.working_folder(ThreadId::new(2)).unwrap();
        assert_eq!(
            effects,
            [Effect::SnapshotTurn {
                thread_id: ThreadId::new(2),
                turn: 1,
                folder,
                point: TurnPoint::Start,
            }]
        );
        let running = applied(thread_in_checkout(), &send(2, "hi"), 3);
        let end = decide(
            &running,
            &Command::EndInterruptedTurn {
                thread_id: ThreadId::new(2),
            },
            ctx(4),
        )
        .unwrap();
        assert!(matches!(
            &snapshot_effects(&running, &end)[..],
            [Effect::SnapshotTurn {
                turn: 1,
                point: TurnPoint::End,
                ..
            }]
        ));
        let deleted = decide(
            &state,
            &Command::DeleteThread {
                thread_id: ThreadId::new(2),
            },
            ctx(5),
        )
        .unwrap();
        assert!(matches!(
            &snapshot_effects(&state, &deleted)[..],
            [Effect::DropSnapshots { thread_id, .. }] if *thread_id == ThreadId::new(2)
        ));
        let projectless = after(&[Command::CreateThread {
            setup: Default::default(),
            issue: None,
            model: None,
            title: "t".into(),
            project_id: None,
        }]);
        let home = decide(&projectless, &send(1, "hi"), ctx(2)).unwrap();
        assert!(snapshot_effects(&projectless, &home).is_empty());
    }

    /// A message queued while the worktree was made starts once it is
    /// ready, in the same decision: the start snapshot is of the
    /// worktree, not the project's own checkout.
    #[test]
    fn a_turn_started_as_the_worktree_becomes_ready_is_snapshotted_there() {
        let queued = applied(thread_in_new_worktree(), &send(2, "hi"), 3);
        let path = abs("wt/app/thread-2");
        let ready = Command::RecordWorktree {
            thread_id: ThreadId::new(2),
            path: path.clone(),
        };
        let decision = decide(&queued, &ready, ctx(4)).unwrap();
        assert!(matches!(
            &snapshot_effects(&queued, &decision)[..],
            [Effect::SnapshotTurn {
                folder: WorkingFolder::Worktree(at),
                point: TurnPoint::Start,
                ..
            }] if *at == path
        ));
    }

    /// The rule staging asks too: the folder while git may change it, or
    /// why not, as a git action is refused.
    #[test]
    fn git_folder_says_where_git_may_run_now() {
        let quiet = thread_in_checkout();
        assert_eq!(
            git_folder(&quiet, ThreadId::new(2)).ok(),
            quiet.working_folder(ThreadId::new(2))
        );
        let in_turn = applied(thread_in_checkout(), &send(2, "hi"), 3);
        assert_eq!(
            git_folder(&in_turn, ThreadId::new(2)),
            Err(DecideError::TurnRunning(ThreadId::new(2)))
        );
        let running = applied(thread_in_checkout(), &run_git(2, GitAction::Fetch), 3);
        assert_eq!(
            git_folder(&running, ThreadId::new(2)),
            Err(DecideError::GitActionRunning(ThreadId::new(2)))
        );
        assert_eq!(
            git_folder(&thread_in_new_worktree(), ThreadId::new(2)),
            Err(DecideError::WorktreeNotReady(ThreadId::new(2)))
        );
    }

    #[test]
    fn a_git_action_records_its_steps_and_how_it_ended() {
        let state = applied(
            thread_in_checkout(),
            &run_git(2, GitAction::CommitAndPush),
            3,
        );
        assert_eq!(
            decide(&state, &git_step(2, committed()), ctx(4)).unwrap(),
            Decision::from(vec![Event::GitStepDone {
                thread_id: ThreadId::new(2),
                turn: 0,
                step: committed(),
            }])
        );
        let state = applied(state, &git_step(2, committed()), 4);
        let state = applied(state, &end_git(2, Some("rejected")), 5);
        assert_eq!(
            state.threads[&ThreadId::new(2)].git,
            Some(GitRun {
                action: GitAction::CommitAndPush,
                started_at: Timestamp::from_millis(1_000),
                steps: vec![committed()],
                state: GitRunState::Failed {
                    message: "rejected".into()
                },
            })
        );
        // Reports after it ended change nothing.
        assert_eq!(
            decide(&state, &git_step(2, committed()), ctx(6)).unwrap(),
            Decision::default()
        );
        assert_eq!(
            decide(&state, &end_git(2, None), ctx(6)).unwrap(),
            Decision::default()
        );
        // And the next action may start.
        assert!(decide(&state, &run_git(2, GitAction::Push), ctx(6)).is_ok());
    }

    /// A message sent while git runs waits, and goes once it is done.
    #[test]
    fn messages_wait_for_a_git_action_to_end() {
        let state = applied(thread_in_checkout(), &run_git(2, GitAction::Commit), 3);
        assert_eq!(
            decide(&state, &send(2, "next"), ctx(4)).unwrap().events,
            [Event::MessageQueued {
                attachments: Vec::new(),
                thread_id: ThreadId::new(2),
                message_id: 1,
                text: "next".into(),
            }]
        );
        let queued = applied(state, &send(2, "next"), 4);
        let send_now = Command::SendQueuedMessageNow {
            thread_id: ThreadId::new(2),
            message_id: 1,
        };
        assert_eq!(
            decide(&queued, &send_now, ctx(5)),
            Err(DecideError::GitActionRunning(ThreadId::new(2)))
        );
        let ended = decide(&queued, &end_git(2, None), ctx(5)).unwrap();
        assert_eq!(
            ended.events[..2],
            [
                Event::GitActionEnded {
                    thread_id: ThreadId::new(2),
                    turn: 0,
                    failure: None,
                },
                Event::QueuedMessageSent {
                    thread_id: ThreadId::new(2),
                    message_id: 1,
                },
            ]
        );
        assert!(
            matches!(&ended.effects[..], [Effect::RunTurn { message, .. }] if message.text == "next")
        );
    }

    #[test]
    fn a_git_action_the_daemon_stopped_during_ends_failed() {
        let effect = Effect::RunGitAction {
            thread_id: ThreadId::new(2),
            folder: WorkingFolder::Home,
            action: GitAction::Pull,
            message: None,
            new_branch: None,
        };
        assert_eq!(
            effect.interrupted(),
            Command::EndGitAction {
                thread_id: ThreadId::new(2),
                failure: Some("The daemon stopped before the git action finished.".into()),
            }
        );
    }

    /// A git action shows in the thread's last turn, as one entry.
    #[test]
    fn a_git_action_is_an_entry_of_the_last_turn() {
        let mut state = thread_in_checkout();
        let mut events = Vec::new();
        let commands = [
            send(2, "hi"),
            Command::EndTurn {
                model: None,
                thread_id: ThreadId::new(2),
                turn: 1,
                outcome: TurnOutcome::Completed,
                reply: None,
                usage: None,
            },
            run_git(2, GitAction::Commit),
            git_step(2, committed()),
            end_git(2, None),
        ];
        for (at, command) in commands.iter().enumerate() {
            for event in decide(&state, command, ctx(at as u64 + 3)).unwrap().events {
                state.apply(&event);
                events.push(event);
            }
        }
        let turns = fold_turns(&events);
        assert_eq!(
            turns[0].entries.last(),
            Some(&Entry::Git(GitRun {
                action: GitAction::Commit,
                started_at: Timestamp::from_millis(1_000),
                steps: vec![committed()],
                state: GitRunState::Succeeded,
            }))
        );
    }

    /// Starting from the default branch, an issue, a pull request or a
    /// branch: the worktree's branch is named for it, and what it started
    /// from is recorded and goes to the executor (ADR 0022).
    #[test]
    fn a_worktree_starts_from_what_the_user_picked() {
        let state = after(&[create_project(&abs("work/app"))]);
        let issue = StartFrom::Issue {
            base: None,
            number: 418,
            title: "CSV export breaks on emoji".into(),
            seed: true,
        };
        let pull = StartFrom::PullRequest {
            number: 131,
            branch: "eng-412-rate-limit".into(),
        };
        let branch = StartFrom::Branch {
            name: "feature/x".into(),
        };
        for (start, named) in [
            (StartFrom::DefaultBranch, "oneiric/thread-2"),
            (issue, "418-csv-export-breaks-on-emoji"),
            (pull, "eng-412-rate-limit"),
            (branch, "feature/x"),
        ] {
            let decision = decide(&state, &starting_from(1, start.clone()), ctx(2)).unwrap();
            assert_eq!(
                decision.events[1],
                Event::WorktreeRequested {
                    thread_id: ThreadId::new(2),
                    branch: named.into(),
                    start: start.clone(),
                    setup_script: None,
                }
            );
            assert_eq!(
                decision.effects,
                [Effect::CreateWorktree {
                    thread_id: ThreadId::new(2),
                    repo: ProjectRoot::from_stored(abs("work/app")),
                    branch: named.into(),
                    from: start.clone(),
                    setup_script: None,
                    start: WorktreeStart::Add,
                }]
            );
            let state = applied(state.clone(), &starting_from(1, start.clone()), 2);
            let worktree = state.threads[&ThreadId::new(2)].worktree.clone().unwrap();
            assert_eq!((worktree.branch.as_str(), worktree.start), (named, start));
        }
    }

    /// A base branch, for a thread's own branch or an issue's, is recorded
    /// and handed on; the branch is the thread's to delete.
    #[test]
    fn a_new_branch_can_start_from_another_branch_than_the_default() {
        let state = after(&[create_project(&abs("work/app"))]);
        for (start, named) in [
            (
                StartFrom::BaseBranch {
                    name: "release/2".into(),
                },
                "oneiric/thread-2",
            ),
            (
                StartFrom::Issue {
                    number: 418,
                    title: "CSV emoji".into(),
                    seed: true,
                    base: Some("release/2".into()),
                },
                "418-csv-emoji",
            ),
        ] {
            let decision = decide(&state, &starting_from(1, start.clone()), ctx(2)).unwrap();
            assert!(
                matches!(&decision.effects[..], [Effect::CreateWorktree { branch, from, .. }]
                    if branch == named && *from == start),
                "{decision:?}"
            );
            let state = applied(state.clone(), &starting_from(1, start), 2);
            let deleted = decide(&state, &delete_thread(2), ctx(3)).unwrap();
            assert!(
                matches!(&deleted.effects[..], [Effect::RemoveWorktree { branch: Some(branch), .. }]
                    if branch == named),
                "{deleted:?}"
            );
        }
    }

    #[test]
    fn a_branch_to_check_out_must_be_named() {
        let state = after(&[create_project(&abs("work/app"))]);
        for start in [
            StartFrom::Branch { name: " ".into() },
            StartFrom::PullRequest {
                number: 3,
                branch: String::new(),
            },
            StartFrom::BaseBranch { name: " ".into() },
            StartFrom::Issue {
                number: 3,
                title: "t".into(),
                seed: true,
                base: Some(String::new()),
            },
        ] {
            assert_eq!(
                decide(&state, &starting_from(1, start), ctx(2)),
                Err(DecideError::EmptyBranch)
            );
        }
    }

    /// A branch the thread checked out was there before it: deleting the
    /// thread removes its worktree and leaves the branch.
    #[test]
    fn deleting_a_thread_keeps_a_branch_it_checked_out() {
        let pull = StartFrom::PullRequest {
            number: 131,
            branch: "eng-412-rate-limit".into(),
        };
        let state = applied(
            after(&[create_project(&abs("work/app"))]),
            &starting_from(1, pull),
            2,
        );
        let path = abs("state/worktrees/app/thread-2");
        let ready = applied(state, &record_worktree(2, &path), 3);
        assert_eq!(
            decide(&ready, &delete_thread(2), ctx(4)).unwrap().effects,
            [Effect::RemoveWorktree {
                thread_id: ThreadId::new(2),
                repo: ProjectRoot::from_stored(abs("work/app")),
                path: Some(path),
                branch: None,
            }]
        );
    }

    fn issue_thread() -> State {
        let issue = StartFrom::Issue {
            base: None,
            number: 418,
            title: "CSV export breaks on emoji".into(),
            seed: true,
        };
        applied(
            after(&[create_project(&abs("work/app"))]),
            &starting_from(1, issue),
            2,
        )
    }

    /// Git made the worktree at `path`, and the issue was read.
    fn copy_seeded(path: &str, seed: &str) -> Command {
        Command::StartWorktreeCopy {
            thread_id: ThreadId::new(2),
            path: path.into(),
            seed: Some(seed.into()),
        }
    }

    /// The issue the worktree fetched is the thread's first message,
    /// drafted for the user, until a turn starts.
    #[test]
    fn an_issue_seeds_the_first_message_until_a_turn_starts() {
        let path = abs("wt/app/thread-2");
        let seeded = copy_seeded(&path, "Issue #418");
        assert_eq!(
            events_of(&issue_thread(), &seeded, ctx(3)),
            Ok(vec![
                Event::WorktreeCopyStarted {
                    thread_id: ThreadId::new(2),
                    path: path.clone(),
                },
                Event::FirstMessageSeeded {
                    thread_id: ThreadId::new(2),
                    text: "Issue #418".into(),
                },
            ])
        );
        let state = applied(issue_thread(), &seeded, 3);
        let state = applied(state, &record_worktree(2, &path), 3);
        assert_eq!(
            state.threads[&ThreadId::new(2)].seed.as_deref(),
            Some("Issue #418")
        );
        // The user's first message goes after it, in the same turn.
        let decision = decide(&state, &send(2, "fix it"), ctx_at(4)).unwrap();
        assert!(
            matches!(&decision.effects[..], [Effect::RunTurn { message, .. }] if message.text == "Issue #418\n\nfix it"),
            "{decision:?}"
        );
        let state = applied(state, &send(2, "fix it"), 4);
        assert_eq!(state.threads[&ThreadId::new(2)].seed, None);
        // Later messages go as they are.
        let state = applied(
            state,
            &Command::EndTurn {
                model: None,
                thread_id: ThreadId::new(2),
                turn: 1,
                outcome: TurnOutcome::Completed,
                reply: None,
                usage: None,
            },
            5,
        );
        let decision = decide(&state, &send(2, "more"), ctx_at(6)).unwrap();
        assert!(
            matches!(&decision.effects[..], [Effect::RunTurn { message, .. }] if message.text == "more"),
            "{decision:?}"
        );
    }

    /// A message the user queued while the worktree was made is its first
    /// turn: the issue goes in it, before what they wrote.
    #[test]
    fn a_message_queued_before_the_worktree_goes_after_the_issue() {
        let state = applied(issue_thread(), &send(2, "fix it"), 3);
        let path = abs("wt/app/thread-2");
        let state = applied(state, &copy_seeded(&path, "Issue #418"), 4);
        let decision = decide(&state, &record_worktree(2, &path), ctx_at(9)).unwrap();
        assert!(
            decision.events.contains(&Event::TurnStarted {
                attachments: Vec::new(),
                thread_id: ThreadId::new(2),
                turn: 1,
                text: Some("Issue #418\n\nfix it".into()),
                started_at: Timestamp::from_millis(9),
            }),
            "{decision:?}"
        );
        assert!(
            matches!(&decision.effects[..], [Effect::RunTurn { message, .. }] if message.text == "Issue #418\n\nfix it"),
            "{decision:?}"
        );
    }

    fn issue() -> crate::IssueRef {
        crate::IssueRef {
            number: 418,
            title: "CSV export breaks on emoji".into(),
        }
    }

    /// Thread 2 in project 1's own checkout, from the issue.
    fn checkout_issue_thread() -> State {
        applied(
            after(&[create_project(&abs("work/app"))]),
            &from_issue(Some(ProjectId::new(1))),
            2,
        )
    }

    fn from_issue(project_id: Option<ProjectId>) -> Command {
        Command::CreateThread {
            setup: Default::default(),
            title: "t".into(),
            project_id,
            model: None,
            issue: Some(issue()),
        }
    }

    fn seed_first_message(text: &str) -> Command {
        Command::SeedFirstMessage {
            thread_id: ThreadId::new(2),
            text: text.into(),
        }
    }

    /// A thread in the project's own checkout can start from an issue
    /// too: it is read after the commit, and goes before the first
    /// message, which waits for it if it was sent sooner.
    #[test]
    fn an_issue_is_read_for_a_thread_in_the_projects_own_checkout() {
        let state = after(&[create_project(&abs("work/app"))]);
        let decision = decide(&state, &from_issue(Some(ProjectId::new(1))), ctx(2)).unwrap();
        assert_eq!(
            decision.events[1],
            Event::IssueRequested {
                thread_id: ThreadId::new(2),
                issue: issue(),
            }
        );
        let read = Effect::ReadIssue {
            thread_id: ThreadId::new(2),
            repo: ProjectRoot::from_stored(abs("work/app")),
            issue: issue(),
        };
        assert_eq!(decision.effects, std::slice::from_ref(&read));
        assert_eq!(
            read.interrupted(),
            seed_first_message("Issue #418: CSV export breaks on emoji"),
            "unread, it is named"
        );

        let state = checkout_issue_thread();
        let waiting = applied(state.clone(), &send(2, "fix it"), 3);
        assert_eq!(waiting.threads[&ThreadId::new(2)].queue.len(), 1);
        assert_eq!(
            decide(
                &waiting,
                &Command::SendQueuedMessageNow {
                    thread_id: ThreadId::new(2),
                    message_id: 1,
                },
                ctx(4)
            ),
            Err(DecideError::ReadingIssue(ThreadId::new(2)))
        );
        let decision = decide(&waiting, &seed_first_message("Issue #418"), ctx_at(4)).unwrap();
        assert!(
            matches!(&decision.effects[..], [Effect::RunTurn { message, .. }] if message.text == "Issue #418\n\nfix it"),
            "{decision:?}"
        );

        // Read before anything is sent, it is kept for the first message.
        let seeded = applied(state, &seed_first_message("Issue #418"), 3);
        let thread = &seeded.threads[&ThreadId::new(2)];
        assert_eq!(thread.seed.as_deref(), Some("Issue #418"));
        assert_eq!(
            decide(&seeded, &seed_first_message("again"), ctx(4)),
            Ok(Decision::default()),
            "a second report changes nothing"
        );
        let decision = decide(&seeded, &send(2, "fix it"), ctx_at(4)).unwrap();
        assert!(
            matches!(&decision.effects[..], [Effect::RunTurn { message, .. }] if message.text == "Issue #418\n\nfix it"),
            "{decision:?}"
        );
    }

    /// A git action that ends while the issue is still being read does
    /// not let a waiting message go without it.
    #[test]
    fn a_message_waits_for_its_issue_past_a_git_action() {
        let state = applied(checkout_issue_thread(), &run_git(2, GitAction::Commit), 3);
        let state = applied(state, &send(2, "fix it"), 4);
        let decision = decide(&state, &end_git(2, None), ctx(5)).unwrap();
        assert!(decision.effects.is_empty(), "{decision:?}");
        // And read while git runs, it waits for git.
        let read = decide(&state, &seed_first_message("Issue #418"), ctx(5)).unwrap();
        assert!(read.effects.is_empty(), "{read:?}");
    }

    #[test]
    fn a_thread_in_no_project_has_no_issue_to_start_from() {
        assert_eq!(
            decide(&State::default(), &from_issue(None), ctx(1)),
            Err(DecideError::IssueInNoProject)
        );
    }

    fn set_model(model: Option<&str>) -> Command {
        Command::SetThreadModel {
            thread_id: ThreadId::new(1),
            model: model.map(str::to_owned),
        }
    }

    /// The model picked with a thread, or later, is the thread's own: each
    /// turn asks for it, and none follows the setting.
    #[test]
    fn a_threads_own_model_runs_its_turns() {
        let created = Command::CreateThread {
            setup: Default::default(),
            title: "t".into(),
            project_id: None,
            model: Some(" opus ".into()),
            issue: None,
        };
        let state = applied(State::default(), &created, 1);
        assert_eq!(
            state.threads[&ThreadId::new(1)].model.as_deref(),
            Some("opus")
        );
        let model_of = |state: &State| {
            let decision = decide(state, &send(1, "hi"), ctx_at(5)).unwrap();
            match &decision.effects[..] {
                [Effect::RunTurn { model, .. }] => model.clone(),
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(model_of(&state).as_deref(), Some("opus"));
        assert_eq!(
            decide(&state, &set_model(Some("opus")), ctx(2)),
            Ok(Decision::default()),
            "chosen already"
        );
        let state = applied(state, &set_model(Some("haiku")), 2);
        assert_eq!(model_of(&state).as_deref(), Some("haiku"));
        let state = applied(state, &set_model(Some(" ")), 3);
        assert_eq!(model_of(&state), None, "blank follows the setting");
    }

    #[test]
    fn a_thread_in_a_worktree_keeps_the_model_it_was_made_with() {
        let state = applied(
            after(&[create_project(&abs("work/app"))]),
            &Command::CreateThreadInWorktree {
                setup: Default::default(),
                title: "t".into(),
                project_id: ProjectId::new(1),
                start: StartFrom::DefaultBranch,
                setup_script: None,
                model: Some("opus".into()),
            },
            2,
        );
        assert_eq!(
            state.threads[&ThreadId::new(2)].model.as_deref(),
            Some("opus")
        );
    }

    /// A file and a pull request, as a user attaches them.
    fn attached(text: &str) -> UserMessage {
        UserMessage {
            text: text.into(),
            attachments: vec![
                Attachment::File {
                    path: "src/lib.rs".into(),
                },
                Attachment::PullRequest(IssueRef {
                    number: 131,
                    title: "Stream the export".into(),
                }),
            ],
        }
    }

    fn create_with(project: Option<u64>, title: &str, setup: ThreadSetup) -> Command {
        Command::CreateThread {
            title: title.into(),
            project_id: project.map(ProjectId::new),
            model: None,
            issue: None,
            setup,
        }
    }

    #[test]
    fn a_thread_made_with_a_message_is_named_after_it_and_runs_it() {
        let setup = ThreadSetup {
            message: Some(attached("Fix the login bug\nIt fails on Safari.")),
            permission_mode: Some(PermissionMode::Plan),
            effort: Some("high".into()),
        };
        let command = create_with(None, "", setup);
        let decision = decide(&State::default(), &command, ctx(1)).unwrap();
        let state = applied(State::default(), &command, 1);
        let thread = &state.threads[&ThreadId::new(1)];
        assert_eq!(thread.title, "Fix the login bug");
        assert_eq!(thread.turns, 1);
        assert_eq!(thread.permission_mode, Some(PermissionMode::Plan));
        assert!(
            matches!(&decision.effects[..], [Effect::RunTurn { message, permission_mode, effort, .. }]
                if *message == attached("Fix the login bug\nIt fails on Safari.")
                    && *permission_mode == Some(PermissionMode::Plan)
                    && effort.as_deref() == Some("high")),
            "{:?}",
            decision.effects
        );
    }

    /// A thread that cannot run yet keeps its first message in the queue,
    /// attachments and all, and sends it once it can.
    #[test]
    fn a_first_message_waits_for_the_worktree() {
        let state = applied(
            after(&[create_project(&abs("work/app"))]),
            &Command::CreateThreadInWorktree {
                title: String::new(),
                project_id: ProjectId::new(1),
                start: StartFrom::CurrentCommit,
                setup_script: None,
                model: None,
                setup: ThreadSetup {
                    message: Some(attached("go")),
                    ..ThreadSetup::default()
                },
            },
            2,
        );
        let thread = &state.threads[&ThreadId::new(2)];
        assert_eq!((thread.turns, thread.queue.len()), (0, 1));
        let ready = Command::RecordWorktree {
            thread_id: ThreadId::new(2),
            path: abs("trees/2"),
        };
        let decision = decide(&state, &ready, ctx(3)).unwrap();
        assert!(
            matches!(&decision.effects[..], [Effect::RunTurn { message, .. }] if *message == attached("go"))
        );
    }

    #[test]
    fn a_thread_needs_a_title_or_a_message_to_name_it_after() {
        let blank = |message| {
            let setup = ThreadSetup {
                message,
                ..ThreadSetup::default()
            };
            decide(&State::default(), &create_with(None, " ", setup), ctx(1))
        };
        assert_eq!(blank(None), Err(DecideError::EmptyTitle));
        assert_eq!(
            blank(Some(UserMessage::from("  "))),
            Err(DecideError::EmptyTitle)
        );
    }

    /// Attachments go with a message wherever it goes: alone, through the
    /// queue, and again when its turn is retried.
    #[test]
    fn attachments_stay_with_their_message() {
        let sent = |message: UserMessage| Command::SendMessage {
            thread_id: ThreadId::new(1),
            message,
        };
        let new = create_with(None, "t", ThreadSetup::default());
        let state = applied(State::default(), &new, 1);
        let state = applied(state, &sent(attached("")), 2);
        let running = state.threads[&ThreadId::new(1)].turn.as_ref().unwrap();
        assert_eq!(running.attachments, attached("").attachments);
        let state = applied(state, &sent(attached("next")), 3);
        let state = applied(
            state,
            &end(
                1,
                TurnOutcome::Failed {
                    message: "no".into(),
                },
            ),
            4,
        );
        let thread = &state.threads[&ThreadId::new(1)];
        assert_eq!(thread.queue[0].message(), attached("next"));
        assert_eq!(thread.retryable[&1], attached(""));
    }

    #[test]
    fn a_threads_mode_is_kept_and_its_running_provider_told() {
        let set = |mode| Command::SetPermissionMode {
            thread_id: ThreadId::new(1),
            mode,
        };
        let new = create_with(None, "t", ThreadSetup::default());
        let state = applied(State::default(), &new, 1);
        // No turn has run, so there is no provider to tell.
        assert_eq!(
            decide(&state, &set(PermissionMode::Auto), ctx(2))
                .unwrap()
                .effects,
            []
        );
        let state = applied(state, &send(1, "hi"), 2);
        let decision = decide(&state, &set(PermissionMode::Plan), ctx(3)).unwrap();
        assert_eq!(
            decision.effects,
            [Effect::ApplyPermissionMode {
                thread_id: ThreadId::new(1),
                mode: PermissionMode::Plan,
            }]
        );
        let state = applied(state, &set(PermissionMode::Plan), 3);
        assert_eq!(
            decide(&state, &set(PermissionMode::Plan), ctx(4)),
            Ok(Decision::default()),
            "chosen already"
        );
    }

    /// A command or skill must come first for the provider to run it, so
    /// the issue the thread starts from follows it as its argument.
    #[test]
    fn an_issue_goes_after_a_command() {
        let path = abs("trees/2");
        let state = applied(issue_thread(), &copy_seeded(&path, "Issue #418"), 3);
        let ready = Command::RecordWorktree {
            thread_id: ThreadId::new(2),
            path,
        };
        let state = applied(state, &ready, 4);
        let decision = decide(&state, &send(2, "/triage"), ctx(5)).unwrap();
        assert!(
            matches!(&decision.effects[..], [Effect::RunTurn { message, .. }] if message.text == "/triage\n\nIssue #418")
        );
    }

    #[test]
    fn a_turn_is_not_undone_under_another_thread_working_in_its_folder() {
        let new = || create_with(Some(1), "t", ThreadSetup::default());
        let state = after(&[create_project(&abs("work/app")), new(), new()]);
        let ids: Vec<ThreadId> = state.threads.keys().copied().collect();
        let (mut ids, undo) = (ids, GitAction::UndoTurn { turn: 1 });
        ids.sort_unstable();
        let [first, second] = ids[..] else {
            panic!("two threads");
        };
        let state = applied(state, &send(first.get(), "hi"), 2);
        let mut ended = end(1, TurnOutcome::Completed);
        if let Command::EndTurn { thread_id, .. } = &mut ended {
            *thread_id = first;
        }
        let state = applied(state, &ended, 3);
        let working = applied(state.clone(), &send(second.get(), "hi"), 4);
        assert_eq!(
            decide(&working, &run_git(first.get(), undo), ctx(5)),
            Err(DecideError::FolderInUse(second))
        );
        // Any other action waits only for its own thread.
        assert!(decide(&working, &run_git(first.get(), GitAction::Fetch), ctx(5)).is_ok());
        assert!(decide(&state, &run_git(first.get(), undo), ctx(5)).is_ok());
    }

    #[test]
    fn only_a_turn_that_ran_can_be_undone() {
        let undo = |turn| run_git(1, GitAction::UndoTurn { turn });
        let state = applied(
            after(&[create_project(&abs("work/app"))]),
            &create_with(Some(1), "t", ThreadSetup::default()),
            1,
        );
        let none = DecideError::NoSuchTurn {
            thread_id: ThreadId::new(1),
            turn: 1,
        };
        assert_eq!(decide(&state, &undo(1), ctx(2)), Err(none));
        let state = applied(state, &send(1, "hi"), 2);
        let state = applied(state, &end(1, TurnOutcome::Completed), 3);
        assert!(matches!(
            &decide(&state, &undo(1), ctx(4)).unwrap().effects[..],
            [Effect::RunGitAction {
                action: GitAction::UndoTurn { turn: 1 },
                ..
            }]
        ));
    }

    #[test]
    fn how_full_the_context_is_is_kept_until_a_turn_says_again() {
        let context = crate::ContextUse {
            tokens: 37_000,
            window: 1_000_000,
        };
        let new = create_with(None, "t", ThreadSetup::default());
        let mut state = applied(State::default(), &new, 1);
        for (turn, said) in [(1, Some(context)), (2, None)] {
            state = applied(state, &send(1, "hi"), 2);
            let ended = Command::EndTurn {
                thread_id: ThreadId::new(1),
                turn,
                outcome: TurnOutcome::Completed,
                reply: None,
                usage: Some(crate::TurnUsage {
                    context: said,
                    ..crate::TurnUsage::default()
                }),
                model: None,
            };
            state = applied(state, &ended, 3);
            assert_eq!(state.threads[&ThreadId::new(1)].context, Some(context));
        }
    }

    // What a client may tell the user a turn's end by.

    /// Thread 1's turn to tell of after each event `command` leads to.
    fn told_after_each_event(state: &State, command: &Command) -> Vec<Option<u64>> {
        let mut state = state.clone();
        let decision = decide(&state, command, ctx_at(9)).unwrap();
        let told = decision.events.iter().map(|event| {
            state.apply(event);
            state.threads[&ThreadId::new(1)].ended_turn()
        });
        told.collect()
    }

    #[test]
    fn a_turn_that_ended_by_itself_is_told_of_until_the_next_starts() {
        let running = then(thread_in_no_project(), &send(1, "a"), 1);
        assert_eq!(running.threads[&ThreadId::new(1)].ended_turn(), None);
        for outcome in [
            TurnOutcome::Completed,
            TurnOutcome::Failed {
                message: "x".into(),
            },
            TurnOutcome::UsageLimited { resets_at: None },
        ] {
            let ended = then(running.clone(), &end(1, outcome), 2);
            assert_eq!(ended.threads[&ThreadId::new(1)].ended_turn(), Some(1));
            let next = then(ended, &send(1, "b"), 3);
            assert_eq!(next.threads[&ThreadId::new(1)].ended_turn(), None);
        }
    }

    /// The user who stopped it knows, even if it completed meanwhile; one
    /// the daemon's stop cut off did not end by itself either.
    #[test]
    fn a_turn_that_was_stopped_is_not_told_of() {
        let running = then(thread_in_no_project(), &send(1, "a"), 1);
        let stop = Command::StopTurn {
            thread_id: ThreadId::new(1),
        };
        let stopping = then(running.clone(), &stop, 2);
        for outcome in [TurnOutcome::Interrupted, TurnOutcome::Completed] {
            let ended = then(stopping.clone(), &end(1, outcome), 3);
            assert_eq!(ended.threads[&ThreadId::new(1)].ended_turn(), None);
        }
        let cut_off = Command::EndInterruptedTurn {
            thread_id: ThreadId::new(1),
        };
        let ended = then(running, &cut_off, 3);
        assert_eq!(ended.threads[&ThreadId::new(1)].ended_turn(), None);
    }

    /// Clients get the thread after each event, so between a turn's end and
    /// the queued message that goes next there is nothing to tell either.
    #[test]
    fn a_turn_a_queued_message_follows_is_not_told_of() {
        let running = then(thread_in_no_project(), &send(1, "a"), 1);
        let queued = then(running, &send(1, "b"), 2);
        let told = told_after_each_event(&queued, &end(1, TurnOutcome::Completed));
        assert_eq!(told, [None, None, None]);
        // A failure pauses the queue: nothing follows.
        let failed = TurnOutcome::Failed {
            message: "x".into(),
        };
        assert_eq!(told_after_each_event(&queued, &end(1, failed)), [Some(1)]);
        // One sent now goes whatever became of the turn it cut short.
        let now = Command::SendQueuedMessageNow {
            thread_id: ThreadId::new(1),
            message_id: 1,
        };
        let steered = then(queued, &now, 3);
        let told = told_after_each_event(&steered, &end(1, TurnOutcome::Completed));
        assert_eq!(told, [None, None, None]);
    }
}
