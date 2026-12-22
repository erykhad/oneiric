//! Threads an agent creates (ADR 0026). Each is a thread like any other,
//! as if the user had started it with its first message: its creator is
//! told that it was created and nothing after that, and stopping, archiving
//! or deleting either leaves the other alone.
//!
//! What created it is kept ([`CreatedBy`]) to link it in its creator's
//! conversation, and to ask the user when agents create many. A thread and
//! every thread created from it, directly or not, are a **family**, and the
//! user is asked when more than [`WORKING_LIMIT`] created ones of it would
//! be at work at once, or when more than [`UNPROMPTED_LIMIT`] were created
//! since the user last wrote in any of it (which stops a thread that starts
//! one, whose agent starts the next, and so on). Counted over the family,
//! not per thread: four threads that each start four that each start four
//! would be 84.

use crate::decide::{at_work, current_turn, decide_command, existing_thread, waits};
use crate::{
    ApprovalRequest, Command, DecideContext, DecideError, Decision, Event, PermissionMode,
    RequestKind, StartFrom, State, Thread, ThreadId, ThreadSetup, UserMessage,
};

/// How many created threads of a family may be at work at once without the
/// user being asked.
pub const WORKING_LIMIT: usize = 4;

/// How many threads may be created in a family since the user last wrote
/// in it without the user being asked.
pub const UNPROMPTED_LIMIT: usize = 12;

/// The agent that created a thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedBy {
    /// The thread whose agent it was; it may be gone since.
    pub thread_id: ThreadId,
    /// The tool call that asked for it, by its id in that thread's
    /// conversation, if the provider said.
    pub tool_call: Option<String>,
}

/// A thread an agent asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewThread {
    /// Blank: taken from its task.
    pub title: String,
    /// Its first message.
    pub task: String,
    /// Whether it works in a git worktree of its own; `None`: as the
    /// user's last new thread in the project does.
    pub worktree: Option<bool>,
    /// The model it runs; `None`: its creator's.
    pub model: Option<String>,
}

/// The threads an agent asks for in one go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewThreads {
    pub threads: Vec<NewThread>,
    /// The setup script the settings gave then, for those with a worktree
    /// (ADR 0021).
    pub setup_script: Option<String>,
    /// The commit the creator's folder is at then, where those with a
    /// worktree start; `None`: not known, so the project's own checkout's.
    pub commit: Option<String>,
    /// The permission mode the creator's provider runs in, if known: what
    /// they start in when the creator keeps none of its own, so they are
    /// not let do more than it if the user's setting has changed since it
    /// started.
    pub permission_mode: Option<PermissionMode>,
}

/// What [`Command::CreateThreads`] decides: the threads, or a request for
/// the user to allow them.
pub(crate) fn ask_or_create(
    state: &State,
    creator: ThreadId,
    turn: u64,
    request_id: &str,
    tool_call: Option<&str>,
    asked: &NewThreads,
    ctx: DecideContext,
) -> Result<Decision, DecideError> {
    let current = current_turn(state, creator, turn)?;
    if waits(current, request_id) {
        return Ok(Decision::default());
    }
    if current.stopping {
        return Err(DecideError::Stopping(creator));
    }
    if asked.threads.is_empty() {
        return Err(DecideError::NoThreads);
    }
    // Decided first either way: what cannot be created is refused without
    // the user being asked about it.
    let created = create(state, creator, tool_call, asked, ctx)?;
    if !too_many(state, creator, asked.threads.len())? {
        return Ok(created);
    }
    let titles: Vec<&str> = asked.threads.iter().map(|t| t.title.as_str()).collect();
    let request = Command::RequestApproval {
        thread_id: creator,
        turn,
        request: ApprovalRequest {
            request_id: request_id.to_owned(),
            tool: "create_threads".to_owned(),
            subject: titles.join(", "),
            description: None,
            tool_call: tool_call.map(str::to_owned),
            asked_by: None,
            kind: RequestKind::Threads(asked.clone()),
            always: None,
        },
    };
    decide_command(state, &request, ctx)
}

/// Create the threads `asked` for by the agent of thread `creator`: in its
/// project, in its permission mode as it is now, each at work on its task.
/// One that cannot be created refuses them all.
pub(crate) fn create(
    state: &State,
    creator: ThreadId,
    tool_call: Option<&str>,
    asked: &NewThreads,
    ctx: DecideContext,
) -> Result<Decision, DecideError> {
    let creator = existing_thread(state, creator)?;
    let created_by = CreatedBy {
        thread_id: creator.id,
        tool_call: tool_call.map(str::to_owned),
    };
    let mut decision = Decision::default();
    let mut made = state.clone();
    for new in &asked.threads {
        let ctx = DecideContext {
            next_thread_id: made.next_thread_id(),
            ..ctx
        };
        let command = command_for(state, creator, new, asked)?;
        let mut one = decide_command(&made, &command, ctx)?;
        for event in &mut one.events {
            if let Event::ThreadCreated { created_by: by, .. } = event {
                *by = Some(created_by.clone());
            }
            made.apply(event);
        }
        decision.events.extend(one.events);
        decision.effects.extend(one.effects);
    }
    Ok(decision)
}

/// The command that starts `new` as the user would have.
fn command_for(
    state: &State,
    creator: &Thread,
    new: &NewThread,
    asked: &NewThreads,
) -> Result<Command, DecideError> {
    let setup = ThreadSetup {
        message: Some(UserMessage::from(new.task.as_str())),
        permission_mode: creator.permission_mode.or(asked.permission_mode),
        // How hard a model thinks is worded per model.
        effort: creator.effort.clone().filter(|_| new.model.is_none()),
    };
    let model = new.model.clone().or_else(|| creator.model.clone());
    let title = new.title.clone();
    let project = creator.project_id.and_then(|id| state.projects.get(&id));
    let in_worktree = new
        .worktree
        .unwrap_or_else(|| project.is_some_and(|project| project.new_threads_in_worktree));
    if !in_worktree {
        return Ok(Command::CreateThread {
            title,
            project_id: creator.project_id,
            model,
            issue: None,
            setup,
        });
    }
    // From where the creator is, whatever branch it has switched to.
    let start = match &asked.commit {
        Some(id) => StartFrom::Commit { id: id.clone() },
        None => StartFrom::CurrentCommit,
    };
    Ok(Command::CreateThreadInWorktree {
        title,
        project_id: creator.project_id.ok_or(DecideError::WorktreeInNoProject)?,
        start,
        setup_script: asked.setup_script.clone(),
        model,
        setup,
    })
}

/// Whether `count` more threads created by `creator`'s agent need the
/// user's word.
fn too_many(state: &State, creator: ThreadId, count: usize) -> Result<bool, DecideError> {
    let family = existing_thread(state, creator)?.family;
    let created = || {
        state
            .threads
            .values()
            .filter(move |thread| thread.family == family && thread.created_by.is_some())
    };
    let working = created().filter(|thread| at_work(thread)).count();
    let unprompted = created().filter(|thread| thread.unprompted).count();
    Ok(working + count > WORKING_LIMIT || unprompted + count > UNPROMPTED_LIMIT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::root::abs;
    use crate::{
        ApprovalDecision, ApprovalOutcome, Effect, GitAction, ProjectId, Timestamp, TurnOutcome,
        WorkingFolder, decide,
    };

    const CREATOR: ThreadId = ThreadId::new(1);

    /// A log and the state it folds to, checked against a fresh fold at
    /// every commit.
    #[derive(Clone, Default)]
    struct Log {
        events: Vec<Event>,
        state: State,
    }

    impl Log {
        fn decide(&self, command: &Command) -> Result<Decision, DecideError> {
            let ctx = DecideContext {
                now: Timestamp::from_millis(1),
                next_thread_id: self.state.next_thread_id(),
                next_project_id: self.state.next_project_id(),
            };
            decide(&self.state, command, ctx)
        }

        #[track_caller]
        fn run(&mut self, command: &Command) -> Decision {
            let decision = self.decide(command).unwrap();
            for event in &decision.events {
                self.state.apply(event);
                self.events.push(event.clone());
            }
            let mut again = State::default();
            for event in &self.events {
                again.apply(event);
            }
            assert_eq!(again, self.state);
            decision
        }

        fn thread(&self, id: u64) -> &Thread {
            &self.state.threads[&ThreadId::new(id)]
        }

        /// Thread `id`'s agent asks for `threads`.
        #[track_caller]
        fn asks(&mut self, id: u64, threads: &[NewThread]) -> Decision {
            self.run(&create_threads(self, id, threads))
        }

        #[track_caller]
        fn ends(&mut self, id: u64) {
            let turn = self.thread(id).turns;
            self.run(&Command::EndTurn {
                thread_id: ThreadId::new(id),
                turn,
                outcome: TurnOutcome::Completed,
                reply: None,
                usage: None,
                model: None,
            });
        }

        #[track_caller]
        fn user_writes(&mut self, id: u64) {
            self.run(&Command::SendMessage {
                thread_id: ThreadId::new(id),
                message: "go on".into(),
            });
        }

        fn waits(&self, id: u64) -> bool {
            let turn = self.thread(id).turn.as_ref();
            turn.is_some_and(|turn| !turn.approvals.is_empty())
        }
    }

    fn create_threads(log: &Log, id: u64, threads: &[NewThread]) -> Command {
        Command::CreateThreads {
            thread_id: ThreadId::new(id),
            turn: log.thread(id).turns,
            request_id: format!("r{}", log.events.len()),
            tool_call: Some("toolu_1".into()),
            asked: NewThreads {
                threads: threads.to_vec(),
                setup_script: Some("pnpm i".into()),
                commit: Some("abc123".into()),
                permission_mode: Some(PermissionMode::Default),
            },
        }
    }

    fn new(title: &str) -> NewThread {
        NewThread {
            title: title.into(),
            task: format!("Do {title}"),
            worktree: None,
            model: None,
        }
    }

    fn own_worktree(title: &str) -> NewThread {
        NewThread {
            worktree: Some(true),
            ..new(title)
        }
    }

    fn some(count: usize) -> Vec<NewThread> {
        (0..count).map(|n| new(&format!("t{n}"))).collect()
    }

    fn started(project_id: Option<ProjectId>, setup: ThreadSetup) -> Command {
        Command::CreateThread {
            title: "Main".into(),
            project_id,
            model: Some("opus".into()),
            issue: None,
            setup: ThreadSetup {
                message: Some("start".into()),
                ..setup
            },
        }
    }

    /// Project 1 with thread 1 in it, running its first turn.
    fn working() -> Log {
        let mut log = Log::default();
        log.run(&Command::CreateProject {
            root: abs("work/app"),
            name: None,
        });
        log.run(&started(
            Some(ProjectId::new(1)),
            ThreadSetup {
                message: None,
                permission_mode: Some(PermissionMode::AcceptEdits),
                effort: Some("high".into()),
            },
        ));
        log
    }

    /// A created thread is one like any other: in its creator's project,
    /// mode and model, already at work on its task.
    #[test]
    fn a_created_thread_works_on_its_task_at_once_as_its_creator_would() {
        let mut log = working();
        let haiku = NewThread {
            model: Some("haiku".into()),
            ..new("b")
        };
        let decision = log.asks(1, &[new("a"), haiku]);
        let runs: Vec<_> = decision
            .effects
            .iter()
            .map(|effect| match effect {
                Effect::RunTurn {
                    thread_id,
                    message,
                    folder,
                    permission_mode,
                    model,
                    effort,
                    resume: None,
                    ..
                } => (
                    thread_id.get(),
                    message.text.as_str(),
                    folder.clone(),
                    *permission_mode,
                    model.as_deref(),
                    effort.as_deref(),
                ),
                other => panic!("{other:?}"),
            })
            .collect();
        let folder = WorkingFolder::Project(log.state.projects[&ProjectId::new(1)].root.clone());
        let mode = Some(PermissionMode::AcceptEdits);
        assert_eq!(
            runs,
            [
                (2, "Do a", folder.clone(), mode, Some("opus"), Some("high")),
                (3, "Do b", folder, mode, Some("haiku"), None),
            ]
        );
        assert_eq!(log.thread(2).title, "a");
        assert_eq!(
            log.thread(3).created_by,
            Some(CreatedBy {
                thread_id: CREATOR,
                tool_call: Some("toolu_1".into()),
            })
        );
        assert!(!log.waits(1));
    }

    /// Nothing of a created thread reaches its creator, and what is done to
    /// one is not done to the other.
    #[test]
    fn a_created_thread_and_its_creator_leave_each_other_alone() {
        let mut log = working();
        log.asks(1, &some(2));
        log.ends(1);
        let creator = log.thread(1).clone();
        log.ends(2);
        assert_eq!(*log.thread(1), creator);
        log.run(&Command::ArchiveThread { thread_id: CREATOR });
        assert!(log.thread(3).archived_at.is_none() && log.thread(3).turn.is_some());
        log.run(&Command::DeleteThread { thread_id: CREATOR });
        assert!(log.thread(3).turn.is_some());
        // Its agent creates threads all the same, in the family it is of.
        log.asks(3, &some(1));
        let made = log.thread(4);
        assert_eq!(made.created_by.as_ref().unwrap().thread_id.get(), 3);
        assert_eq!(made.family, CREATOR);
    }

    /// At the commit its creator's folder is at, or the checkout's when
    /// that is not known.
    #[test]
    fn a_worktree_starts_where_its_creator_is() {
        let start = |log: &Log, id: u64| log.thread(id).worktree.clone().unwrap().start;
        let mut log = working();
        let decision = log.asks(1, &[own_worktree("a")]);
        let commit = StartFrom::Commit {
            id: "abc123".into(),
        };
        assert_eq!(start(&log, 2), commit);
        assert_eq!(
            log.thread(2).worktree.as_ref().unwrap().branch,
            "oneiric/thread-2"
        );
        assert!(matches!(
            &decision.effects[..],
            [Effect::CreateWorktree { setup_script: Some(script), .. }] if script == "pnpm i"
        ));
        assert_eq!(log.thread(2).queue[0].text, "Do a");

        let mut unknown = create_threads(&log, 1, &[own_worktree("b")]);
        if let Command::CreateThreads { asked, .. } = &mut unknown {
            asked.commit = None;
        }
        log.run(&unknown);
        assert_eq!(start(&log, 3), StartFrom::CurrentCommit);
    }

    /// Its creator's own mode; with none, the one its creator runs in, not
    /// what the user's setting has become since.
    #[test]
    fn a_created_thread_may_do_no_more_than_its_creator() {
        let mut log = working();
        log.asks(1, &some(1));
        assert_eq!(
            log.thread(2).permission_mode,
            Some(PermissionMode::AcceptEdits)
        );
        log.run(&started(Some(ProjectId::new(1)), ThreadSetup::default()));
        assert_eq!(log.thread(3).permission_mode, None);
        log.asks(3, &some(1));
        assert_eq!(log.thread(4).permission_mode, Some(PermissionMode::Default));
    }

    /// Where the user's next thread works is the user's choice, which a
    /// created one follows and does not change.
    #[test]
    fn a_created_thread_follows_where_the_users_last_one_works() {
        let mut log = working();
        let of_user = |log: &Log| log.state.projects[&ProjectId::new(1)].new_threads_in_worktree;
        log.asks(1, &[own_worktree("a")]);
        assert!(!of_user(&log));
        log.asks(1, &[new("b")]);
        assert!(log.thread(3).worktree.is_none());

        log.run(&Command::CreateThreadInWorktree {
            title: "mine".into(),
            project_id: ProjectId::new(1),
            start: StartFrom::CurrentCommit,
            setup_script: None,
            model: None,
            setup: ThreadSetup::default(),
        });
        assert!(of_user(&log));
        log.asks(1, &[new("c")]);
        assert!(log.thread(5).worktree.is_some());
        let here = NewThread {
            worktree: Some(false),
            ..new("d")
        };
        log.asks(1, &[here]);
        assert!(log.thread(6).worktree.is_none());
        assert!(of_user(&log));
    }

    /// Four at work are fine; the fifth is asked about, whoever of the
    /// family creates it. One that ended makes room.
    #[test]
    fn more_than_four_at_work_at_once_ask_the_user() {
        let mut log = working();
        log.asks(1, &some(2));
        // A created thread's own agent creates two more.
        log.asks(2, &some(2));
        assert_eq!(log.state.threads.len(), 5);
        let decision = log.asks(5, &some(1));
        assert_eq!(log.state.threads.len(), 5);
        assert!(log.waits(5), "{decision:?}");
        assert_eq!(decision.effects, []);

        let mut room = working();
        room.asks(1, &some(4));
        room.ends(3);
        room.asks(1, &some(1));
        assert_eq!(room.state.threads.len(), 6);
        room.asks(1, &some(1));
        assert!(room.waits(1));
    }

    /// Another family's threads do not count.
    #[test]
    fn families_are_counted_apart() {
        let mut log = working();
        log.asks(1, &some(4));
        log.run(&started(Some(ProjectId::new(1)), ThreadSetup::default()));
        log.asks(6, &some(4));
        assert!(!log.waits(6));
        assert_eq!(log.state.threads.len(), 10);
    }

    /// A thread that starts one, whose agent starts the next, is never
    /// many at work: the thirteenth is asked about, until the user writes
    /// anywhere in the family.
    #[test]
    fn more_than_twelve_since_the_user_wrote_ask_the_user() {
        let mut log = working();
        for next in 2..=13 {
            log.asks(next - 1, &some(1));
            log.ends(next - 1);
        }
        assert_eq!(log.state.threads.len(), 13);
        let mut unasked = log.clone();
        unasked.asks(13, &some(1));
        assert!(unasked.waits(13));

        // Written to, in any thread of the family, it starts over.
        log.user_writes(5);
        log.asks(13, &some(1));
        assert!(!log.waits(13));
        assert_eq!(log.state.threads.len(), 14);
    }

    /// A message the user queues counts as written; the task a created
    /// thread's worktree makes wait does not.
    #[test]
    fn a_queued_message_is_the_users_unless_it_is_the_task() {
        let mut log = working();
        log.asks(1, &[own_worktree("a")]);
        assert!(log.thread(2).unprompted, "its task is not the user's");
        log.run(&Command::RecordWorktree {
            thread_id: ThreadId::new(2),
            path: abs("trees/2"),
        });
        assert!(log.thread(2).unprompted, "nor is it once it starts");
        log.user_writes(1);
        assert!(!log.thread(2).unprompted);
    }

    /// Allowed, they are created in the commit that answers; denied, none
    /// is. The agent is answered either way.
    #[test]
    fn the_users_word_creates_them_or_does_not() {
        let mut log = working();
        log.asks(1, &some(6));
        let turn = log.thread(1).turn.as_ref().unwrap();
        let request = turn.approvals[0].request.clone();
        assert_eq!(request.subject, "t0, t1, t2, t3, t4, t5");
        assert_eq!(request.tool_call.as_deref(), Some("toolu_1"));
        let answer = |decision| Command::ResolveApproval {
            thread_id: CREATOR,
            request_id: request.request_id.clone(),
            decision,
        };
        let answered = |decision: &Decision, with: ApprovalDecision| {
            decision.effects.iter().any(|effect| {
                matches!(effect, Effect::AnswerApproval { decision, request_id, .. }
                    if *decision == with && *request_id == request.request_id)
            })
        };
        assert!(matches!(
            log.decide(&answer(ApprovalDecision::AllowAlways)),
            Err(DecideError::InvalidAnswer { .. })
        ));

        let mut denied = log.clone();
        let decision = denied.run(&answer(ApprovalDecision::Deny));
        assert!(answered(&decision, ApprovalDecision::Deny));
        assert_eq!(denied.state.threads.len(), 1);

        let decision = log.run(&answer(ApprovalDecision::Allow));
        assert!(answered(&decision, ApprovalDecision::Allow));
        assert_eq!(log.state.threads.len(), 7);
        assert!((2..=7).all(|id| log.thread(id).turn.is_some()));
        assert!(matches!(
            &decision.events[0],
            Event::ApprovalResolved {
                outcome: ApprovalOutcome::Allowed,
                ..
            }
        ));
        // It covered that request alone.
        log.asks(1, &some(1));
        assert!(log.waits(1));
    }

    /// What cannot be created is refused as a whole, without asking.
    #[test]
    fn what_cannot_be_created_creates_nothing() {
        let mut log = working();
        let blank = NewThread {
            task: " ".into(),
            ..new("x")
        };
        for (threads, why) in [
            (vec![new("a"), blank], DecideError::EmptyMessage),
            (Vec::new(), DecideError::NoThreads),
        ] {
            assert_eq!(log.decide(&create_threads(&log, 1, &threads)), Err(why));
        }
        // Asked again (a report repeated) while it waits: nothing new.
        let many = create_threads(&log, 1, &some(6));
        log.run(&many);
        assert_eq!(log.run(&many), Decision::default());

        // A turn the user stops creates none.
        let mut stopping = working();
        stopping.run(&Command::StopTurn { thread_id: CREATOR });
        assert_eq!(
            stopping.decide(&create_threads(&stopping, 1, &some(1))),
            Err(DecideError::Stopping(CREATOR))
        );

        // In no project there is no repository to make a worktree of.
        let mut homeless = Log::default();
        homeless.run(&started(None, ThreadSetup::default()));
        assert_eq!(
            homeless.decide(&create_threads(&homeless, 1, &[own_worktree("a")])),
            Err(DecideError::WorktreeInNoProject)
        );
        homeless.asks(1, &some(1));
        assert_eq!(homeless.thread(2).project_id, None);
    }

    /// A thread whose worktree is being made has its task waiting: it is at
    /// work. One that only git runs in is not.
    #[test]
    fn a_thread_that_waits_for_its_worktree_is_at_work() {
        let mut log = working();
        log.asks(1, &vec![own_worktree("a"); 4]);
        log.asks(1, &some(1));
        assert!(log.waits(1));

        let mut quiet = working();
        quiet.asks(1, &some(4));
        for id in 2..=5 {
            quiet.ends(id);
        }
        quiet.run(&Command::RunGitAction {
            thread_id: ThreadId::new(2),
            action: GitAction::Push,
            message: None,
            new_branch: false,
        });
        quiet.asks(1, &some(4));
        assert!(!quiet.waits(1));
    }

    /// A worktree that failed waits for the user, not for its turn.
    #[test]
    fn failed_worktrees_do_not_take_the_places_of_working_threads() {
        let mut log = working();
        log.asks(1, &vec![own_worktree("a"); 4]);
        for id in 2..=5 {
            log.run(&Command::FailWorktree {
                thread_id: ThreadId::new(id),
                message: "not a git repository".into(),
            });
        }
        log.asks(1, &some(1));
        assert!(!log.waits(1));
    }

    /// A queued message counts as written once: when the user wrote it, not
    /// when it goes by itself.
    #[test]
    fn a_queued_message_counts_as_written_once() {
        let mut log = working();
        log.user_writes(1);
        for _ in 0..12 {
            log.asks(1, &some(1));
            log.ends(log.state.threads.len() as u64);
        }
        assert!(!log.waits(1));
        log.ends(1);
        assert_eq!(log.thread(1).turns, 2, "the queued message went");
        let mut edited = log.clone();
        log.asks(1, &some(1));
        assert!(log.waits(1));

        // One the user writes now, or changes in the queue, does count.
        edited.user_writes(1);
        edited.asks(1, &some(1));
        assert!(!edited.waits(1));
    }

    /// Allowed while the user stops the turn, they are not created.
    #[test]
    fn a_turn_being_stopped_creates_none_when_allowed_late() {
        let mut log = working();
        log.asks(1, &some(6));
        let turn = log.thread(1).turn.as_ref().unwrap();
        let request_id = turn.approvals[0].request.request_id.clone();
        log.run(&Command::StopTurn { thread_id: CREATOR });
        let answer = |decision| Command::ResolveApproval {
            thread_id: CREATOR,
            request_id: request_id.clone(),
            decision,
        };
        assert_eq!(
            log.decide(&answer(ApprovalDecision::Allow)),
            Err(DecideError::Stopping(CREATOR))
        );
        log.run(&answer(ApprovalDecision::Deny));
        assert_eq!(log.state.threads.len(), 1);
    }
}
