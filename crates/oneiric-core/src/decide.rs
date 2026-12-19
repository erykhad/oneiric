//! The rules: [`decide`] turns a [`Command`] into a [`Decision`] (events,
//! and effects to run once they are committed) against the current
//! [`State`], or rejects it with a [`DecideError`]. Time and fresh ids
//! arrive in [`DecideContext`], so deciding stays pure.

use crate::{
    ApprovalOutcome, Command, CurrentTurn, Effect, Event, ProjectId, ProjectRoot, State, Thread,
    ThreadId, Timestamp, TurnOutcome, WorkingFolder,
};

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
    #[error("{0} is still running a turn; wait for it to end")]
    TurnRunning(ThreadId),
    #[error("{thread_id} is not running turn {turn}")]
    NotCurrentTurn { thread_id: ThreadId, turn: u64 },
    #[error("{thread_id} has no approval {request_id} waiting")]
    UnknownApproval {
        thread_id: ThreadId,
        request_id: String,
    },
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
        Command::CreateThread { title, project_id } => {
            if let Some(project_id) = project_id {
                let project = state
                    .projects
                    .get(project_id)
                    .ok_or(DecideError::UnknownProject(*project_id))?;
                if project.archived_at.is_some() {
                    return Err(DecideError::ArchivedProject {
                        name: project.name.clone(),
                    });
                }
            }
            let title = validated_title(title)?;
            Ok(vec![Event::ThreadCreated {
                thread_id: ctx.next_thread_id,
                project_id: *project_id,
                title,
                created_at: ctx.now,
            }]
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
            Ok(
                unless(project.archived_at.is_some(), || Event::ProjectArchived {
                    project_id: *project_id,
                    archived_at: ctx.now,
                })
                .into(),
            )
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
            Ok(
                unless(thread.archived_at.is_some(), || Event::ThreadArchived {
                    thread_id: *thread_id,
                    archived_at: ctx.now,
                })
                .into(),
            )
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
        } => delete_project(state, *project_id, thread_ids).map(Decision::from),
        Command::DeleteThread { thread_id } => {
            // A retry of a delete that went through changes nothing.
            if state.thread_deleted(*thread_id) {
                return Ok(Decision::default());
            }
            if !state.threads.contains_key(thread_id) {
                return Err(DecideError::UnknownThread(*thread_id));
            }
            Ok(vec![Event::ThreadDeleted {
                thread_id: *thread_id,
            }]
            .into())
        }
        Command::SendMessage { thread_id, text } => send_message(state, *thread_id, text, ctx),
        Command::StopTurn { thread_id } => stop_turn(state, *thread_id),
        Command::ResolveApproval {
            thread_id,
            request_id,
            decision,
        } => {
            let unknown = || DecideError::UnknownApproval {
                thread_id: *thread_id,
                request_id: request_id.clone(),
            };
            let current = existing_thread(state, *thread_id)?
                .turn
                .as_ref()
                .ok_or_else(unknown)?;
            if !current
                .approvals
                .iter()
                .any(|pending| pending.request.request_id == *request_id)
            {
                return Err(unknown());
            }
            Ok(Decision {
                events: vec![Event::ApprovalResolved {
                    thread_id: *thread_id,
                    turn: current.turn,
                    request_id: request_id.clone(),
                    outcome: (*decision).into(),
                }],
                effects: vec![Effect::AnswerApproval {
                    thread_id: *thread_id,
                    turn: current.turn,
                    request_id: request_id.clone(),
                    decision: *decision,
                }],
            })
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
            Ok(unless(waits(current, &request.request_id), || {
                Event::ApprovalRequested {
                    thread_id: *thread_id,
                    turn: *turn,
                    request: request.clone(),
                    requested_at: ctx.now,
                }
            })
            .into())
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
        } => {
            let current = current_turn(state, *thread_id, *turn)?;
            let mut events = cancel_approvals(*thread_id, current);
            events.push(Event::TurnEnded {
                thread_id: *thread_id,
                turn: *turn,
                outcome: outcome.clone(),
                reply: reply.clone(),
                usage: *usage,
                ended_at: ctx.now,
            });
            Ok(events.into())
        }
        Command::EndInterruptedTurn { thread_id } => {
            let thread = existing_thread(state, *thread_id)?;
            // Not run again: whether to is still open (a later slice may
            // re-run it); the next message resumes the provider session.
            let Some(current) = &thread.turn else {
                return Ok(Decision::default());
            };
            let mut events = cancel_approvals(*thread_id, current);
            events.push(Event::TurnEnded {
                thread_id: *thread_id,
                turn: current.turn,
                outcome: TurnOutcome::Interrupted,
                reply: None,
                usage: None,
                ended_at: ctx.now,
            });
            Ok(events.into())
        }
    }
}

/// Start the thread's next turn with `text`, and ask for the effect that
/// runs it on the provider: in the thread's working folder, resuming its
/// provider session if it has one.
fn send_message(
    state: &State,
    thread_id: ThreadId,
    text: &str,
    ctx: DecideContext,
) -> Result<Decision, DecideError> {
    let thread = existing_thread(state, thread_id)?;
    // Sent as typed (leading spaces may matter in a message), unless there
    // is nothing in it.
    if text.trim().is_empty() {
        return Err(DecideError::EmptyMessage);
    }
    if thread.turn.is_some() {
        return Err(DecideError::TurnRunning(thread_id));
    }
    let turn = thread.turns + 1;
    let folder = match thread.project_id.and_then(|id| state.projects.get(&id)) {
        Some(project) => WorkingFolder::Project(project.root.clone()),
        None => WorkingFolder::Home,
    };
    Ok(Decision {
        events: vec![Event::TurnStarted {
            thread_id,
            turn,
            text: Some(text.to_owned()),
            started_at: ctx.now,
        }],
        effects: vec![Effect::RunTurn {
            thread_id,
            turn,
            text: text.to_owned(),
            folder,
            resume: thread.provider_session.clone(),
        }],
    })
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
    let events = unless(current.stopping, || Event::TurnStopRequested {
        thread_id,
        turn: current.turn,
    });
    Ok(Decision {
        events,
        effects: vec![Effect::StopTurn {
            thread_id,
            turn: current.turn,
        }],
    })
}

fn existing_thread(state: &State, id: ThreadId) -> Result<&Thread, DecideError> {
    state.threads.get(&id).ok_or(DecideError::UnknownThread(id))
}

/// Thread `thread_id`'s running turn, which must be number `turn`.
fn current_turn(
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
fn waits(current: &CurrentTurn, request_id: &str) -> bool {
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

/// Delete `project_id` and its threads (see [`Command::DeleteProject`]).
fn delete_project(
    state: &State,
    project_id: ProjectId,
    shown: &[ThreadId],
) -> Result<Vec<Event>, DecideError> {
    // A retry of a delete that went through changes nothing.
    if state.project_deleted(project_id) {
        return Ok(Vec::new());
    }
    let project = state
        .projects
        .get(&project_id)
        .ok_or(DecideError::UnknownProject(project_id))?;
    let threads: Vec<ThreadId> = state
        .threads
        .values()
        .filter(|thread| thread.project_id == Some(project_id))
        .map(|thread| thread.id)
        .collect();
    if threads.iter().any(|id| !shown.contains(id)) {
        return Err(DecideError::ProjectHasUnseenThreads {
            name: project.name.clone(),
        });
    }
    Ok(threads
        .into_iter()
        .map(|thread_id| Event::ThreadDeleted { thread_id })
        .chain([Event::ProjectDeleted { project_id }])
        .collect())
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
    use crate::Subject;
    use crate::root::abs;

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
            }]
        );
    }

    #[test]
    fn empty_title_is_rejected() {
        let result = events_of(
            &State::default(),
            &Command::CreateThread {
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
                title: "t".into(),
                project_id: Some(ProjectId::new(1)),
            },
            Command::CreateThread {
                title: "loose".into(),
                project_id: None,
            },
            Command::CreateThread {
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
                title: "seen".into(),
                project_id: Some(ProjectId::new(1)),
            },
            Command::CreateThread {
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
            title: "t".into(),
            project_id: None,
        }])
    }

    fn send(thread: u64, text: &str) -> Command {
        Command::SendMessage {
            thread_id: ThreadId::new(thread),
            text: text.into(),
        }
    }

    fn end(turn: u64, outcome: TurnOutcome) -> Command {
        Command::EndTurn {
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
                    thread_id: ThreadId::new(1),
                    turn: 1,
                    text: Some("  hello\n".into()),
                    started_at: Timestamp::from_millis(5),
                }],
                effects: vec![Effect::RunTurn {
                    thread_id: ThreadId::new(1),
                    turn: 1,
                    text: "  hello\n".into(),
                    folder: WorkingFolder::Home,
                    resume: None,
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
                thread_id: ThreadId::new(2),
                turn: 1,
                text: "hi".into(),
                folder: WorkingFolder::Project(ProjectRoot::from_stored(abs("work/app"))),
                resume: Some("s-1".into()),
            }]
        );
    }

    #[test]
    fn a_message_needs_a_thread_text_and_no_running_turn() {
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
            decide(&state, &send(1, "again"), ctx(4)),
            Err(DecideError::TurnRunning(ThreadId::new(1)))
        );
    }

    #[test]
    fn a_turn_ends_with_its_outcome_reply_and_usage_and_the_next_is_numbered_after_it() {
        let state = then(thread_in_no_project(), &send(1, "hi"), 3);
        let usage = crate::TurnUsage {
            input_tokens: 2,
            output_tokens: 4,
            cache_creation_input_tokens: 19_223,
            cache_read_input_tokens: 0,
            cost_micro_usd: Some(3_847),
        };
        let ended = Command::EndTurn {
            thread_id: ThreadId::new(1),
            turn: 1,
            outcome: TurnOutcome::Completed,
            reply: Some("hello".into()),
            usage: Some(usage),
        };
        assert_eq!(
            events_of(&state, &ended, ctx_at(7)).unwrap(),
            vec![Event::TurnEnded {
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
            request_id: id.into(),
            tool: "Edit".into(),
            subject: "src/lib.rs".into(),
            description: Some("lib.rs".into()),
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
}
