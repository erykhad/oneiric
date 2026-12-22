//! Child threads: a thread may be started for another, its [`Parent`],
//! which it names from its creation. Today only a review is one: it reads
//! its parent's changes, in the parent's folder, and reports what it found
//! once. The commit that ends its turn puts its findings on the parent, as
//! the parent's next turn or in its queue, and nothing else: findings
//! never start a review. How a review stands ([`ReviewState`]) is worked
//! out from its own thread.

use crate::decide::{
    busy, existing_thread, git_folder, hidden, message_queued, model_of, start_turn,
    worktree_failed,
};
use crate::{
    ApprovalDecision, ApprovalRequest, ChangesSource, CurrentTurn, DecideContext, DecideError,
    Decision, Effect, Event, MessageOrigin, ProjectRoot, RequestKind, State, Thread, ThreadId,
    Timestamp, TurnOutcome, WorkingFolder,
};

/// What a review that ends in a plan is told: there is no plan to accept.
/// The provider puts words of its own before it that say the user spoke,
/// so it says who does.
pub(crate) const NO_PLAN: &str = "oneiric answers this, not the user: this is a review, so there \
     is no plan to accept and nothing to edit. Do not submit a plan again. Reply with all your \
     findings as plain text and stop.";

/// The thread another was started for. Fixed when that one is created.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parent {
    pub thread_id: ThreadId,
    pub role: ChildRole,
}

/// What a child thread does for its parent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChildRole {
    /// Reviews the parent's changes from `source`, and reports once.
    Review { source: ChangesSource },
}

/// How a review stands; worked out, never stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewState {
    /// A turn of it runs, and it has not reported.
    Running,
    /// Its findings went to its parent, whatever it does afterwards.
    Reported,
    /// Its last turn failed, or completed with no findings.
    Failed { message: String },
    /// Its last turn was stopped: by the user, or by the daemon stopping.
    Stopped { by_user: bool },
    /// A plan's usage limit stopped its last turn; it resets at
    /// `resets_at`, if the provider said when.
    UsageLimited { resets_at: Option<Timestamp> },
}

impl Thread {
    /// Whether it is a review.
    pub(crate) fn is_review(&self) -> bool {
        matches!(
            self.parent,
            Some(Parent {
                role: ChildRole::Review { .. },
                ..
            })
        )
    }

    /// How the review this thread is stands; `None` if it is none.
    pub fn review_state(&self) -> Option<ReviewState> {
        let Parent {
            role: ChildRole::Review { .. },
            ..
        } = self.parent.as_ref()?;
        if self.reported {
            return Some(ReviewState::Reported);
        }
        if self.turn.is_some() {
            return Some(ReviewState::Running);
        }
        Some(match &self.last_outcome {
            // Its first turn is started with it.
            None => ReviewState::Running,
            Some(TurnOutcome::Completed) => ReviewState::Failed {
                message: "It ended without findings.".into(),
            },
            Some(TurnOutcome::Failed { message }) => ReviewState::Failed {
                message: message.clone(),
            },
            // A turn the daemon's stop cut off offers a retry; one the
            // user stopped does not.
            Some(TurnOutcome::Interrupted) => ReviewState::Stopped {
                by_user: !self.retryable.contains_key(&self.turns),
            },
            Some(TurnOutcome::UsageLimited { resets_at }) => ReviewState::UsageLimited {
                resets_at: *resets_at,
            },
        })
    }
}

/// The thread `thread` was started for, if it is a child thread.
pub(crate) fn parent<'a>(state: &'a State, thread: &Thread) -> Option<&'a Thread> {
    state.threads.get(&thread.parent.as_ref()?.thread_id)
}

/// The threads started for `thread_id`, oldest first.
pub(crate) fn children(state: &State, thread_id: ThreadId) -> impl Iterator<Item = &Thread> {
    state.threads.values().filter(move |thread| {
        let parent = thread.parent.as_ref();
        parent.is_some_and(|parent| parent.thread_id == thread_id)
    })
}

/// The answer to a plan the review `thread` asks to accept in its running
/// turn `current` (in plan mode a reviewer may end in one): it goes back
/// at once, with what is wanted instead. Accepting it would have the
/// review edit its parent's folder and report that. Once a turn: a
/// reviewer that insists waits for the user, or it could go on forever.
/// Nothing for any other request, or a thread that is no review.
pub(crate) fn send_plan_back(
    thread: &Thread,
    current: &CurrentTurn,
    request: &ApprovalRequest,
) -> Decision {
    let plan = matches!(request.kind, RequestKind::Plan { .. });
    if !plan || !thread.is_review() || current.plan_sent_back {
        return Decision::default();
    }
    let decision = ApprovalDecision::KeepPlanning {
        feedback: Some(NO_PLAN.to_owned()),
    };
    Decision {
        events: vec![Event::ApprovalResolved {
            thread_id: thread.id,
            turn: current.turn,
            request_id: request.request_id.clone(),
            outcome: decision.clone().into(),
        }],
        effects: vec![Effect::AnswerApproval {
            thread_id: thread.id,
            turn: current.turn,
            request_id: request.request_id.clone(),
            decision,
        }],
    }
}

/// A thread a review could start for now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reviewable {
    pub title: String,
    /// Where its changes are.
    pub folder: WorkingFolder,
    /// Its project's folder, there after the thread's worktree is gone.
    pub repo: Option<ProjectRoot>,
}

/// Whether a review of `thread_id` could start now, or why not: what
/// [`crate::Command::StartReview`] refuses by, and what the daemon asks
/// before it has git read the change. A review is refused as one, before
/// anything about git.
pub fn reviewable(state: &State, thread_id: ThreadId) -> Result<Reviewable, DecideError> {
    let thread = existing_thread(state, thread_id)?;
    if thread.is_review() {
        return Err(DecideError::ReviewOfReview(thread_id));
    }
    Ok(Reviewable {
        title: thread.title.clone(),
        folder: git_folder(state, thread_id)?,
        repo: thread
            .project_id
            .and_then(|id| state.projects.get(&id))
            .map(|project| project.root.clone()),
    })
}

/// Start a review of `parent_id`'s changes from `source` (see
/// [`crate::Command::StartReview`]).
pub(crate) fn start(
    state: &State,
    parent_id: ThreadId,
    source: &ChangesSource,
    brief: &str,
    model: Option<&str>,
    ctx: DecideContext,
) -> Result<Decision, DecideError> {
    let title = reviewable(state, parent_id)?.title;
    let parent = existing_thread(state, parent_id)?;
    if brief.trim().is_empty() {
        return Err(DecideError::EmptyMessage);
    }
    let thread_id = ctx.next_thread_id;
    let mut events = vec![Event::ThreadCreated {
        thread_id,
        project_id: parent.project_id,
        title: format!("Review: {title}"),
        created_at: ctx.now,
        parent: Some(Parent {
            thread_id: parent_id,
            role: ChildRole::Review {
                source: source.clone(),
            },
        }),
    }];
    // The parent's own mode, fixed now: what the parent is switched to
    // later is not the review's. With none of its own the parent starts in
    // the user's setting's, which the core does not know, and so does the
    // review.
    events.extend(
        parent
            .permission_mode
            .map(|mode| Event::PermissionModeSet { thread_id, mode }),
    );
    let model = model_of(model).or_else(|| parent.model.clone());
    events.extend(model.map(|model| Event::ThreadModelSet {
        thread_id,
        model: Some(model),
    }));
    events.extend(parent.auto_resume.map(|choice| Event::AutoResumeSet {
        thread_id,
        auto_resume: Some(choice),
    }));
    // Its first turn starts from the thread as those events leave it.
    let mut made = state.clone();
    for event in &events {
        made.apply(event);
    }
    let review = existing_thread(&made, thread_id)?;
    let mut decision = Decision::from(events);
    decision.extend(start_turn(&made, review, brief, &MessageOrigin::Brief, ctx));
    Ok(decision)
}

/// The findings `thread` reports when its running turn ends with
/// `outcome` and the final message `reply`, and the thread they go to:
/// what the first turn of a review to complete with any text says. `None`
/// for any other end, and for a thread that is no review. A decision and
/// the projection ([`State::apply`]) both ask this of the state before the
/// end, so a review has reported exactly when its findings were sent.
pub(crate) fn findings<'a>(
    state: &'a State,
    thread: &Thread,
    outcome: &TurnOutcome,
    reply: Option<&'a str>,
) -> Option<(&'a Thread, &'a str)> {
    let reports = thread.is_review() && !thread.reported && *outcome == TurnOutcome::Completed;
    let text = reply.filter(|text| reports && !text.trim().is_empty())?;
    Some((parent(state, thread)?, text))
}

/// What the end of `thread`'s turn commits on its parent, if `thread` is a
/// review with [`findings`] to report: the parent's next turn, or, while
/// it is at work, hidden or its queue waits for the user, a message at the
/// end of its queue, which findings never resume.
pub(crate) fn report(
    state: &State,
    thread: &Thread,
    outcome: &TurnOutcome,
    reply: Option<&str>,
    ctx: DecideContext,
) -> Decision {
    let Some((parent, text)) = findings(state, thread, outcome, reply) else {
        return Decision::default();
    };
    let origin = MessageOrigin::Review {
        thread_id: thread.id,
        title: thread.title.clone(),
    };
    if busy(parent) || parent.queue_paused || hidden(state, parent) || worktree_failed(parent) {
        return vec![message_queued(parent, text, &origin)].into();
    }
    start_turn(state, parent, text, &origin, ctx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::root::abs;
    use crate::{
        AlwaysAllow, ApprovalOutcome, Command, GitAction, PermissionMode, ProjectId, StartFrom,
        TurnPoint, decide, snapshot_effects,
    };

    const REVIEW: ThreadId = ThreadId::new(2);

    fn at(ms: u64) -> Timestamp {
        Timestamp::from_millis(ms)
    }

    /// A thread started for `parent` (or for none), running its first turn.
    fn running(parent: Option<Parent>) -> State {
        let mut state = State::default();
        for event in [
            Event::ThreadCreated {
                thread_id: REVIEW,
                project_id: None,
                title: "Review: Add export".into(),
                created_at: at(1),
                parent,
            },
            Event::TurnStarted {
                thread_id: REVIEW,
                turn: 1,
                text: Some("Review it".into()),
                origin: MessageOrigin::Brief,
                started_at: at(1),
            },
        ] {
            state.apply(&event);
        }
        state
    }

    fn review() -> State {
        running(Some(Parent {
            thread_id: ThreadId::new(1),
            role: ChildRole::Review {
                source: ChangesSource::Uncommitted,
            },
        }))
    }

    /// How `state`'s review stands once its turn ends with `outcome`.
    fn ended(mut state: State, outcome: TurnOutcome) -> Option<ReviewState> {
        state.apply(&Event::TurnEnded {
            thread_id: REVIEW,
            turn: 1,
            outcome,
            reply: None,
            usage: None,
            ended_at: at(2),
        });
        state.threads[&REVIEW].review_state()
    }

    #[test]
    fn a_review_stands_as_its_last_turn_does_until_it_reports() {
        assert_eq!(
            review().threads[&REVIEW].review_state(),
            Some(ReviewState::Running)
        );
        assert_eq!(
            ended(review(), TurnOutcome::Completed),
            Some(ReviewState::Failed {
                message: "It ended without findings.".into()
            })
        );
        let failed = TurnOutcome::Failed {
            message: "claude exited".into(),
        };
        assert_eq!(
            ended(review(), failed),
            Some(ReviewState::Failed {
                message: "claude exited".into()
            })
        );
        let limited = TurnOutcome::UsageLimited {
            resets_at: Some(at(9)),
        };
        assert_eq!(
            ended(review(), limited),
            Some(ReviewState::UsageLimited {
                resets_at: Some(at(9))
            })
        );
    }

    #[test]
    fn a_stopped_review_says_whether_the_user_stopped_it() {
        assert_eq!(
            ended(review(), TurnOutcome::Interrupted),
            Some(ReviewState::Stopped { by_user: false })
        );
        let mut stopped = review();
        stopped.apply(&Event::TurnStopRequested {
            thread_id: REVIEW,
            turn: 1,
        });
        assert_eq!(
            ended(stopped, TurnOutcome::Interrupted),
            Some(ReviewState::Stopped { by_user: true })
        );
    }

    #[test]
    fn a_review_that_reported_stays_reported() {
        let mut thread = review().threads[&REVIEW].clone();
        thread.reported = true;
        assert_eq!(thread.review_state(), Some(ReviewState::Reported));
    }

    #[test]
    fn a_thread_started_for_no_other_is_no_review() {
        assert_eq!(running(None).threads[&REVIEW].review_state(), None);
    }

    // The rules, driven as the engine drives them: thread 2 of project 1 is
    // the parent, and the reviews are the threads after it.

    const PARENT: ThreadId = ThreadId::new(2);
    const FIRST: ThreadId = ThreadId::new(3);
    const SECOND: ThreadId = ThreadId::new(4);
    const BRIEF: &str = "Review the changes";

    /// A log and the state it folds to. Every commit is checked: a review
    /// has reported if and only if its findings are on its parent, no
    /// message is stuck in a thread that could send it, and the log folds
    /// to the state the next command is decided against.
    #[derive(Clone, Default)]
    struct Log {
        events: Vec<Event>,
        state: State,
    }

    /// The reviews whose findings `events` queue or start a turn with.
    fn reports(events: &[Event]) -> Vec<ThreadId> {
        events
            .iter()
            .filter_map(|event| match event {
                Event::MessageQueued {
                    origin: MessageOrigin::Review { thread_id, .. },
                    ..
                }
                | Event::TurnStarted {
                    origin: MessageOrigin::Review { thread_id, .. },
                    ..
                } => Some(*thread_id),
                _ => None,
            })
            .collect()
    }

    impl Log {
        fn decide(&self, command: &Command) -> Result<Decision, DecideError> {
            let ctx = DecideContext {
                now: at(self.events.len() as u64 + 1),
                next_thread_id: self.state.next_thread_id(),
                next_project_id: self.state.next_project_id(),
            };
            decide(&self.state, command, ctx)
        }

        /// Commit what `command`, which must be accepted, decides.
        #[track_caller]
        fn run(&mut self, command: &Command) -> Decision {
            let decision = self.decide(command).unwrap();
            let before = reports(&self.events);
            self.record(&decision.events);
            let new = |ids: Vec<ThreadId>| -> Vec<ThreadId> {
                ids.into_iter().filter(|id| !before.contains(id)).collect()
            };
            assert_eq!(
                new(self.reported()),
                new(reports(&decision.events)),
                "the reviews that say they reported, and those that did"
            );
            for thread in self.state.threads.values() {
                if thread.turn.is_some() {
                    continue;
                }
                assert!(
                    thread.queue.iter().all(|message| !message.sending),
                    "a message is on its way after no turn: {thread:?}"
                );
                assert!(
                    thread.queue.is_empty() || thread.queue_paused || busy(thread),
                    "a quiet thread's queue waits for nobody: {thread:?}"
                );
            }
            decision
        }

        fn record(&mut self, events: &[Event]) {
            for event in events {
                self.state.apply(event);
            }
            self.events.extend(events.iter().cloned());
            let mut folded = State::default();
            for event in &self.events {
                folded.apply(event);
            }
            assert_eq!(folded, self.state);
        }

        /// The reviews that say they reported.
        fn reported(&self) -> Vec<ThreadId> {
            let threads = self.state.threads.values();
            threads.filter(|t| t.reported).map(|t| t.id).collect()
        }

        /// End the turn `thread_id` runs.
        #[track_caller]
        fn end(&mut self, thread_id: ThreadId, outcome: TurnOutcome) -> Decision {
            self.run(&end(self, thread_id, outcome, None))
        }

        /// The turn `review` runs completes with `text`.
        #[track_caller]
        fn finds(&mut self, review: ThreadId, text: &str) -> Decision {
            self.run(&end(self, review, TurnOutcome::Completed, Some(text)))
        }

        /// The parent's queue, as texts.
        fn queue(&self) -> Vec<&str> {
            let queue = &self.thread(PARENT).queue;
            queue.iter().map(|message| message.text.as_str()).collect()
        }

        /// What the parent's running turn was started with.
        fn asked(&self) -> Option<&str> {
            self.thread(PARENT).turn.as_ref()?.text.as_deref()
        }

        #[track_caller]
        fn then(mut self, command: &Command) -> Self {
            self.run(command);
            self
        }

        fn thread(&self, id: ThreadId) -> &Thread {
            &self.state.threads[&id]
        }
    }

    /// The parent, idle in the project's own checkout, having run no turn.
    fn in_checkout() -> Log {
        Log::default()
            .then(&Command::CreateProject {
                root: abs("work/app"),
                name: None,
            })
            .then(&Command::CreateThread {
                title: "elsewhere".into(),
                project_id: None,
                model: None,
                issue: None,
            })
            .then(&Command::CreateThread {
                title: "Add export".into(),
                project_id: Some(ProjectId::new(1)),
                model: None,
                issue: None,
            })
    }

    fn worktree() -> String {
        abs("wt/app/thread-2")
    }

    /// The parent, idle in a worktree of its own.
    fn in_worktree() -> Log {
        Log::default()
            .then(&Command::CreateProject {
                root: abs("work/app"),
                name: None,
            })
            .then(&Command::CreateThread {
                title: "elsewhere".into(),
                project_id: None,
                model: None,
                issue: None,
            })
            .then(&Command::CreateThreadInWorktree {
                title: "Add export".into(),
                project_id: ProjectId::new(1),
                start: StartFrom::CurrentCommit,
                setup_script: Some("pnpm i".into()),
                model: Some("opus".into()),
            })
            .then(&Command::RecordWorktree {
                thread_id: PARENT,
                path: worktree(),
            })
    }

    fn start_review(parent: ThreadId) -> Command {
        Command::StartReview {
            parent,
            source: ChangesSource::Uncommitted,
            brief: BRIEF.into(),
            model: None,
        }
    }

    fn send(thread_id: ThreadId, text: &str) -> Command {
        Command::SendMessage {
            thread_id,
            text: text.into(),
        }
    }

    /// The end of the turn `thread_id` runs in `log`.
    fn end(log: &Log, thread_id: ThreadId, outcome: TurnOutcome, reply: Option<&str>) -> Command {
        Command::EndTurn {
            thread_id,
            turn: log.thread(thread_id).turns,
            outcome,
            reply: reply.map(str::to_owned),
            usage: None,
        }
    }

    fn run_git() -> Command {
        Command::RunGitAction {
            thread_id: PARENT,
            action: GitAction::Commit,
            message: None,
            new_branch: false,
        }
    }

    fn tool_request(id: &str, always: Option<AlwaysAllow>) -> ApprovalRequest {
        ApprovalRequest {
            request_id: id.into(),
            tool: "Edit".into(),
            subject: "a.rs".into(),
            description: None,
            tool_call: None,
            asked_by: None,
            kind: RequestKind::Tool,
            always,
        }
    }

    /// The parent in its worktree, whose setup script failed and runs
    /// again, with a review of it running.
    fn setting_up_again() -> Log {
        let mut log = in_worktree();
        log.record(&[
            Event::WorktreeSetupStarted {
                thread_id: PARENT,
                path: worktree(),
                script: "pnpm i".into(),
            },
            Event::WorktreeSetupEnded {
                thread_id: PARENT,
                failure: Some(crate::SetupFailure {
                    message: "exited with code 1".into(),
                    output: String::new(),
                }),
            },
        ]);
        log.then(&start_review(PARENT))
            .then(&Command::RetryWorktree {
                thread_id: PARENT,
                setup_script: Some("pnpm i".into()),
            })
    }

    /// The parent's approval that has it accept edits from then on.
    fn accept_edits(log: Log) -> Log {
        log.then(&send(PARENT, "go"))
            .then(&Command::RequestApproval {
                thread_id: PARENT,
                turn: 1,
                request: tool_request("r1", Some(AlwaysAllow::AcceptEdits)),
            })
            .then(&Command::ResolveApproval {
                thread_id: PARENT,
                request_id: "r1".into(),
                decision: ApprovalDecision::AllowAlways,
            })
    }

    #[test]
    fn a_review_is_a_thread_of_the_parents_project_that_is_asked_its_brief_at_once() {
        let log = in_checkout();
        let now = at(log.events.len() as u64 + 1);
        assert_eq!(
            log.decide(&start_review(PARENT)),
            Ok(Decision {
                events: vec![
                    Event::ThreadCreated {
                        thread_id: FIRST,
                        project_id: Some(ProjectId::new(1)),
                        title: "Review: Add export".into(),
                        created_at: now,
                        parent: Some(Parent {
                            thread_id: PARENT,
                            role: ChildRole::Review {
                                source: ChangesSource::Uncommitted,
                            },
                        }),
                    },
                    Event::TurnStarted {
                        thread_id: FIRST,
                        turn: 1,
                        text: Some(BRIEF.into()),
                        origin: MessageOrigin::Brief,
                        started_at: now,
                    },
                ],
                effects: vec![Effect::RunTurn {
                    thread_id: FIRST,
                    turn: 1,
                    text: BRIEF.into(),
                    folder: log.state.working_folder(PARENT).unwrap(),
                    resume: None,
                    auto_resume: None,
                    permission_mode: None,
                    model: None,
                }],
            })
        );
    }

    /// It runs where and as its parent does: the folder, the permission
    /// mode and the choice of auto-resume as they are when it starts, and
    /// the model unless the user picks another. What the parent is switched
    /// to later is not its own.
    #[test]
    fn a_review_runs_as_its_parent_does_when_it_starts() {
        let mut log = accept_edits(in_worktree());
        log.end(PARENT, TurnOutcome::Completed);
        log.run(&Command::SetAutoResume {
            thread_id: PARENT,
            auto_resume: Some(false),
        });
        let ran = |decision: &Decision| match &decision.effects[..] {
            [
                Effect::RunTurn {
                    folder,
                    auto_resume,
                    permission_mode,
                    model,
                    ..
                },
            ] => (
                folder.clone(),
                *auto_resume,
                *permission_mode,
                model.clone(),
            ),
            effects => panic!("{effects:?}"),
        };
        let folder = WorkingFolder::Worktree(worktree());
        let edits = Some(PermissionMode::AcceptEdits);
        let started = log.run(&start_review(PARENT));
        assert_eq!(
            ran(&started),
            (folder.clone(), Some(false), edits, Some("opus".into()))
        );
        let picked = Command::StartReview {
            parent: PARENT,
            source: ChangesSource::Turn { turn: 1 },
            brief: BRIEF.into(),
            model: Some(" sonnet ".into()),
        };
        assert_eq!(
            ran(&log.run(&picked)),
            (folder.clone(), Some(false), edits, Some("sonnet".into()))
        );

        // The parent's changes from here on are its own.
        log.run(&Command::SetThreadModel {
            thread_id: PARENT,
            model: None,
        });
        log.end(FIRST, TurnOutcome::Interrupted);
        assert_eq!(
            ran(&log.run(&send(FIRST, "go on"))),
            (folder, Some(false), edits, Some("opus".into()))
        );
    }

    /// A mode the parent takes after its review started is not the
    /// review's.
    #[test]
    fn a_review_keeps_the_mode_it_started_in() {
        let log = accept_edits(in_checkout().then(&start_review(PARENT)));
        assert_eq!(
            log.thread(PARENT).permission_mode,
            Some(PermissionMode::AcceptEdits)
        );
        assert_eq!(log.thread(FIRST).permission_mode, None);
    }

    /// What the daemon asks before git reads the change: the parent's
    /// title and folder, or the refusal the command would get.
    #[test]
    fn a_thread_that_can_be_reviewed_says_where_its_changes_are() {
        let log = in_worktree();
        assert_eq!(
            reviewable(&log.state, PARENT),
            Ok(Reviewable {
                title: log.thread(PARENT).title.clone(),
                folder: WorkingFolder::Worktree(worktree()),
                repo: Some(log.state.projects[&ProjectId::new(1)].root.clone()),
            })
        );
        let log = log.then(&start_review(PARENT));
        assert_eq!(
            reviewable(&log.state, FIRST),
            Err(DecideError::ReviewOfReview(FIRST))
        );
        assert_eq!(
            reviewable(&log.then(&send(PARENT, "hi")).state, PARENT),
            Err(DecideError::TurnRunning(PARENT))
        );
    }

    /// Nothing is created for a thread that is at work, hidden or has
    /// nowhere to run git, for a review, or with nothing to ask.
    #[test]
    fn a_review_starts_only_for_a_quiet_thread_with_a_repository() {
        let refused = |log: &Log, parent| log.decide(&start_review(parent)).unwrap_err();
        let quiet = in_checkout();
        assert_eq!(
            refused(&quiet, ThreadId::new(9)),
            DecideError::UnknownThread(ThreadId::new(9))
        );
        assert_eq!(
            refused(&quiet, ThreadId::new(1)),
            DecideError::NoRepository(ThreadId::new(1))
        );
        assert_eq!(
            refused(&quiet.clone().then(&send(PARENT, "hi")), PARENT),
            DecideError::TurnRunning(PARENT)
        );
        assert_eq!(
            refused(&quiet.clone().then(&run_git()), PARENT),
            DecideError::GitActionRunning(PARENT)
        );
        let archive = Command::ArchiveThread { thread_id: PARENT };
        assert_eq!(
            refused(&quiet.clone().then(&archive), PARENT),
            DecideError::Archived(PARENT)
        );
        let preparing = in_worktree()
            .then(&Command::DeleteThread {
                thread_id: PARENT,
                child_ids: Vec::new(),
            })
            .then(&Command::CreateThreadInWorktree {
                title: "u".into(),
                project_id: ProjectId::new(1),
                start: StartFrom::CurrentCommit,
                setup_script: None,
                model: None,
            });
        assert_eq!(
            refused(&preparing, FIRST),
            DecideError::WorktreeNotReady(FIRST)
        );
        let reviewed = quiet.clone().then(&start_review(PARENT));
        assert_eq!(
            refused(&reviewed, FIRST),
            DecideError::ReviewOfReview(FIRST)
        );
        let nothing_asked = Command::StartReview {
            parent: PARENT,
            source: ChangesSource::Uncommitted,
            brief: " \n".into(),
            model: None,
        };
        assert_eq!(quiet.decide(&nothing_asked), Err(DecideError::EmptyMessage));
    }

    /// The parent may go on while its review runs, and be reviewed again.
    #[test]
    fn a_thread_may_have_several_reviews_and_work_meanwhile() {
        let log = in_checkout()
            .then(&start_review(PARENT))
            .then(&start_review(PARENT))
            .then(&send(PARENT, "go on"));
        for id in [FIRST, SECOND] {
            assert_eq!(log.thread(id).review_state(), Some(ReviewState::Running));
        }
        assert!(log.thread(PARENT).turn.is_some());
    }

    #[test]
    fn a_review_does_not_change_how_the_next_new_thread_starts() {
        let log = in_worktree().then(&start_review(PARENT));
        assert!(log.state.projects[&ProjectId::new(1)].new_threads_in_worktree);
    }

    /// A review's turns are not snapshotted, whoever else changes the
    /// folder meanwhile; its parent's are.
    #[test]
    fn a_reviews_turns_take_no_snapshots() {
        let mut log = in_worktree();
        let before = log.clone();
        let started = log.run(&start_review(PARENT));
        assert_eq!(snapshot_effects(&before.state, &started), []);
        let failed = TurnOutcome::Failed {
            message: "x".into(),
        };
        let ended = log.decide(&end(&log, FIRST, failed, None)).unwrap();
        assert_eq!(snapshot_effects(&log.state, &ended), []);
        let parents = log.decide(&send(PARENT, "go on")).unwrap();
        assert_eq!(
            snapshot_effects(&log.state, &parents),
            [Effect::SnapshotTurn {
                thread_id: PARENT,
                turn: 1,
                folder: WorkingFolder::Worktree(worktree()),
                point: TurnPoint::Start,
            }]
        );
    }

    /// Staging and git actions are the parent's.
    #[test]
    fn git_does_not_run_in_a_review() {
        let mut log = in_checkout().then(&start_review(PARENT));
        log.end(FIRST, TurnOutcome::Interrupted);
        assert_eq!(
            git_folder(&log.state, FIRST),
            Err(DecideError::ReviewThread(FIRST))
        );
        let commit = Command::RunGitAction {
            thread_id: FIRST,
            action: GitAction::Commit,
            message: None,
            new_branch: false,
        };
        assert_eq!(log.decide(&commit), Err(DecideError::ReviewThread(FIRST)));
    }

    /// The parent's setup script failed, and runs again: its review still
    /// runs in the worktree, never in the project's own checkout.
    #[test]
    fn a_review_stays_in_the_parents_worktree_while_its_setup_runs_again() {
        let folder = Some(WorkingFolder::Worktree(worktree()));
        let log = setting_up_again();
        assert!(matches!(
            &log.thread(PARENT).worktree,
            Some(worktree) if matches!(worktree.state, crate::WorktreeState::SettingUp { .. })
        ));
        assert_eq!(log.state.working_folder(FIRST), folder);
    }

    // Reporting.

    const FINDINGS: &str = "a.rs:3 drops the header";

    fn origin(review: ThreadId) -> MessageOrigin {
        MessageOrigin::Review {
            thread_id: review,
            title: "Review: Add export".into(),
        }
    }

    fn failed() -> TurnOutcome {
        TurnOutcome::Failed {
            message: "x".into(),
        }
    }

    const LIMITED: TurnOutcome = TurnOutcome::UsageLimited { resets_at: None };
    const STOP: Command = Command::StopTurn { thread_id: PARENT };

    fn send_now(message_id: u64) -> Command {
        Command::SendQueuedMessageNow {
            thread_id: PARENT,
            message_id,
        }
    }

    fn end_git() -> Command {
        Command::EndGitAction {
            thread_id: PARENT,
            failure: None,
        }
    }

    /// The parent in its checkout, with one review running.
    fn reviewed() -> Log {
        in_checkout().then(&start_review(PARENT))
    }

    /// An idle parent goes on with the findings by itself, in the commit
    /// that ends the review: its next turn, in its own session, mode and
    /// model. The log keeps the findings as the review wrote them; the
    /// provider is told whose they are.
    #[test]
    fn findings_start_the_idle_parents_next_turn_in_the_commit_that_ends_the_review() {
        let mut log = accept_edits(in_worktree());
        log.run(&Command::RecordProviderSession {
            thread_id: PARENT,
            session_id: "s1".into(),
        });
        log.end(PARENT, TurnOutcome::Completed);
        log.run(&start_review(PARENT));
        let ended_at = at(log.events.len() as u64 + 1);
        let decision = log.finds(FIRST, FINDINGS);
        assert_eq!(
            decision,
            Decision {
                events: vec![
                    Event::TurnEnded {
                        thread_id: FIRST,
                        turn: 1,
                        outcome: TurnOutcome::Completed,
                        reply: Some(FINDINGS.into()),
                        usage: None,
                        ended_at,
                    },
                    Event::TurnStarted {
                        thread_id: PARENT,
                        turn: 2,
                        text: Some(FINDINGS.into()),
                        origin: origin(FIRST),
                        started_at: ended_at,
                    },
                ],
                effects: vec![Effect::RunTurn {
                    thread_id: PARENT,
                    turn: 2,
                    text: origin(FIRST).for_provider(FINDINGS),
                    folder: WorkingFolder::Worktree(worktree()),
                    resume: Some("s1".into()),
                    auto_resume: None,
                    permission_mode: Some(PermissionMode::AcceptEdits),
                    model: Some("opus".into()),
                }],
            }
        );
        assert_eq!(
            log.thread(FIRST).review_state(),
            Some(ReviewState::Reported)
        );
        // The turn they start ends like any other, and starts no review.
        let threads = log.state.threads.len();
        log.end(PARENT, TurnOutcome::Completed);
        assert_eq!(log.state.threads.len(), threads);
        assert_eq!(log.thread(PARENT).turn, None);
    }

    /// Every state a parent can be in when findings arrive that is not
    /// idle: they go at the end of its queue, nothing starts, and a queue
    /// that waits for the user still does.
    #[test]
    fn findings_wait_in_the_queue_of_a_parent_that_cannot_take_them_now() {
        let running = || reviewed().then(&send(PARENT, "hi"));
        let stopped = |outcome| {
            let mut log = running().then(&STOP);
            log.end(PARENT, outcome);
            log
        };
        let ended = |outcome| {
            let mut log = running();
            log.end(PARENT, outcome);
            log
        };
        let archive = Command::ArchiveThread { thread_id: PARENT };
        let archive_project = Command::ArchiveProject {
            project_id: ProjectId::new(1),
        };
        let limit = Command::WaitForUsageLimit {
            thread_id: PARENT,
            turn: 1,
            resets_at: None,
        };
        let by_itself = Command::StartProviderTurn { thread_id: PARENT };
        let ask = Command::RequestApproval {
            thread_id: PARENT,
            turn: 1,
            request: tool_request("r1", None),
        };
        let mut reading = reviewed();
        reading.record(&[Event::IssueRequested {
            thread_id: PARENT,
            issue: crate::IssueRef {
                number: 1,
                title: "t".into(),
            },
        }]);

        // The parent's state, whether its queue is paused afterwards, and
        // what was in it before.
        let cases: Vec<(&str, Log, bool, &[&str])> = vec![
            ("running", running(), false, &[]),
            (
                "running, a message waiting",
                running().then(&send(PARENT, "then this")),
                false,
                &["then this"],
            ),
            ("waiting for an answer", running().then(&ask), false, &[]),
            ("waiting for a limit", running().then(&limit), false, &[]),
            ("stopping", running().then(&STOP), true, &[]),
            (
                "steering",
                running().then(&send(PARENT, "do this")).then(&send_now(1)),
                true,
                &["do this"],
            ),
            ("stopped", stopped(TurnOutcome::Interrupted), true, &[]),
            (
                "stopped as it completed",
                stopped(TurnOutcome::Completed),
                true,
                &[],
            ),
            (
                "stopped, then going on by itself",
                stopped(TurnOutcome::Interrupted).then(&by_itself),
                true,
                &[],
            ),
            (
                "cut off by the daemon",
                ended(TurnOutcome::Interrupted),
                true,
                &[],
            ),
            ("failed", ended(failed()), true, &[]),
            ("at its limit", ended(LIMITED), true, &[]),
            ("running git", reviewed().then(&run_git()), false, &[]),
            (
                "failed, and running git",
                ended(failed()).then(&run_git()),
                true,
                &[],
            ),
            ("setting up again", setting_up_again(), false, &[]),
            ("reading its issue", reading, false, &[]),
            ("archived", reviewed().then(&archive), true, &[]),
            (
                "archived, its turn going on",
                running().then(&archive),
                true,
                &[],
            ),
            (
                "in an archived project",
                reviewed().then(&archive_project),
                true,
                &[],
            ),
        ];
        for (state, mut log, paused, before) in cases {
            let turns = log.thread(PARENT).turns;
            let message_id = log.thread(PARENT).queued + 1;
            let decision = log.finds(FIRST, FINDINGS);
            assert_eq!(
                decision.events[1..],
                [Event::MessageQueued {
                    thread_id: PARENT,
                    message_id,
                    text: FINDINGS.into(),
                    origin: origin(FIRST),
                }],
                "{state}"
            );
            assert_eq!(decision.effects, [], "{state}: nothing is started");
            let parent = log.thread(PARENT);
            assert_eq!(parent.queue_paused, paused, "{state}");
            assert_eq!(parent.turns, turns, "{state}");
            assert_eq!(log.queue(), [before, &[FINDINGS]].concat(), "{state}");
        }
    }

    /// Findings that wait only for the parent's work go as it ends.
    #[test]
    fn waiting_findings_go_when_what_the_parent_does_ends() {
        let mut turn = reviewed().then(&send(PARENT, "hi"));
        turn.finds(FIRST, FINDINGS);
        turn.end(PARENT, TurnOutcome::Completed);
        assert_eq!(turn.asked(), Some(FINDINGS));

        let mut git = reviewed().then(&run_git());
        git.finds(FIRST, FINDINGS);
        git.run(&end_git());
        assert_eq!(git.asked(), Some(FINDINGS));

        let mut setup = setting_up_again();
        setup.finds(FIRST, FINDINGS);
        setup.run(&Command::EndWorktreeSetup {
            thread_id: PARENT,
            failure: None,
        });
        assert_eq!(setup.asked(), Some(FINDINGS));
    }

    /// The message the user steers with goes first, and the findings that
    /// arrived meanwhile after it.
    #[test]
    fn findings_that_arrive_while_the_user_steers_go_after_the_users_message() {
        let mut log = reviewed()
            .then(&send(PARENT, "hi"))
            .then(&send(PARENT, "do this"))
            .then(&send_now(1));
        log.finds(FIRST, FINDINGS);
        log.end(PARENT, TurnOutcome::Interrupted);
        assert_eq!(log.asked(), Some("do this"));
        assert_eq!(log.queue(), [FINDINGS]);
        log.end(PARENT, TurnOutcome::Completed);
        assert_eq!(log.asked(), Some(FINDINGS));
    }

    /// Findings never undo the user's stop: the parent stays stopped until
    /// the user goes on, and then they come after what the user says.
    #[test]
    fn a_stopped_parent_stays_stopped_until_the_user_goes_on() {
        let mut log = reviewed().then(&send(PARENT, "hi")).then(&STOP);
        log.finds(FIRST, FINDINGS);
        log.end(PARENT, TurnOutcome::Interrupted);
        assert_eq!(log.asked(), None);

        let sent = log.clone().then(&send_now(1));
        assert_eq!(sent.asked(), Some(FINDINGS));

        log.run(&send(PARENT, "go on"));
        assert_eq!(log.asked(), Some("go on"));
        log.end(PARENT, TurnOutcome::Completed);
        assert_eq!(log.asked(), Some(FINDINGS));
    }

    /// Each review reports on its own: the first to end starts a turn, and
    /// the second waits for it; both wait while the parent works.
    #[test]
    fn two_reviews_that_end_together_each_get_a_turn() {
        let both = reviewed().then(&start_review(PARENT));
        let mut idle = both.clone();
        idle.finds(SECOND, "second");
        idle.finds(FIRST, "first");
        assert_eq!(idle.asked(), Some("second"));
        assert_eq!(idle.queue(), ["first"]);
        idle.end(PARENT, TurnOutcome::Completed);
        assert_eq!(idle.asked(), Some("first"));

        let mut working = both.then(&send(PARENT, "hi"));
        working.finds(FIRST, "first");
        working.finds(SECOND, "second");
        assert_eq!(working.queue(), ["first", "second"]);
        for expected in ["first", "second"] {
            working.end(PARENT, TurnOutcome::Completed);
            assert_eq!(working.asked(), Some(expected));
        }
        assert_eq!(working.reported(), [FIRST, SECOND]);
    }

    /// A review that ends any other way reports nothing and wakes nobody.
    #[test]
    fn a_review_without_findings_reports_nothing() {
        let stop = Command::StopTurn { thread_id: FIRST };
        for (mut log, outcome, reply) in [
            (reviewed(), failed(), Some(FINDINGS)),
            (reviewed(), LIMITED, Some(FINDINGS)),
            (reviewed(), TurnOutcome::Interrupted, Some(FINDINGS)),
            (reviewed().then(&stop), TurnOutcome::Interrupted, None),
            (reviewed(), TurnOutcome::Completed, None),
            (reviewed(), TurnOutcome::Completed, Some(" \n")),
        ] {
            let decision = log.run(&end(&log, FIRST, outcome, reply));
            assert_eq!(reports(&decision.events), []);
            assert_eq!(log.reported(), []);
            let parent = log.thread(PARENT);
            assert_eq!((parent.turns, parent.queue.len()), (0, 0));
        }
        let cut_off = reviewed().then(&Command::EndInterruptedTurn { thread_id: FIRST });
        assert_eq!(cut_off.reported(), []);
    }

    /// A review the user was stopping that completed all the same has its
    /// findings, and they are not lost.
    #[test]
    fn a_review_that_completes_before_the_stop_takes_reports() {
        let mut log = reviewed().then(&Command::StopTurn { thread_id: FIRST });
        log.finds(FIRST, FINDINGS);
        assert_eq!(log.asked(), Some(FINDINGS));
    }

    /// The end of any thread's turn that is no review's reports nothing.
    #[test]
    fn only_a_review_reports() {
        let mut log = in_checkout().then(&send(PARENT, "hi"));
        let decision = log.finds(PARENT, "done");
        assert_eq!(decision.events.len(), 1);
        assert_eq!(log.reported(), []);
    }

    /// A review reports when a turn of it first completes with findings,
    /// whether the user retried it or wrote in it, and never again.
    #[test]
    fn a_review_that_goes_on_reports_once() {
        let mut retried = reviewed()
            .then(&Command::EndInterruptedTurn { thread_id: FIRST })
            .then(&Command::RetryTurn {
                thread_id: FIRST,
                turn: 1,
            });
        let again = retried.thread(FIRST).turn.clone().unwrap();
        assert_eq!(again.text.as_deref(), Some(BRIEF));
        assert_eq!(again.origin, MessageOrigin::Brief);
        retried.finds(FIRST, FINDINGS);
        assert_eq!(retried.asked(), Some(FINDINGS));

        let mut written_in = reviewed().then(&Command::StopTurn { thread_id: FIRST });
        written_in.end(FIRST, TurnOutcome::Interrupted);
        written_in.run(&send(FIRST, "just the tests"));
        written_in.finds(FIRST, "no test covers it");
        assert_eq!(written_in.asked(), Some("no test covers it"));
        written_in.end(PARENT, TurnOutcome::Completed);
        written_in.run(&send(FIRST, "why?"));
        let answer = written_in.finds(FIRST, "because");
        assert_eq!(reports(&answer.events), []);
        assert_eq!(written_in.thread(PARENT).turn, None);
    }

    /// The first message the user sends still goes after the issue the
    /// thread started from; findings that come sooner go without it.
    #[test]
    fn findings_leave_the_seed_for_the_users_first_message() {
        let mut log = reviewed();
        log.record(&[Event::FirstMessageSeeded {
            thread_id: PARENT,
            text: "Issue #1".into(),
        }]);
        log.finds(FIRST, FINDINGS);
        assert_eq!(log.asked(), Some(FINDINGS));
        log.end(PARENT, TurnOutcome::Completed);
        log.run(&send(PARENT, "fix it"));
        assert_eq!(log.asked(), Some("Issue #1\n\nfix it"));
        log.end(PARENT, TurnOutcome::Completed);
        log.run(&send(PARENT, "more"));
        assert_eq!(log.asked(), Some("more"));

        // The same while the issue is still being read and both wait.
        let mut reading = reviewed();
        reading.record(&[Event::IssueRequested {
            thread_id: PARENT,
            issue: crate::IssueRef {
                number: 1,
                title: "t".into(),
            },
        }]);
        reading.finds(FIRST, FINDINGS);
        reading.run(&send(PARENT, "fix it"));
        reading.run(&Command::SeedFirstMessage {
            thread_id: PARENT,
            text: "Issue #1".into(),
        });
        assert_eq!(reading.asked(), Some(FINDINGS));
        reading.end(PARENT, TurnOutcome::Completed);
        assert_eq!(reading.asked(), Some("Issue #1\n\nfix it"));
    }

    /// Findings are the review's words: they can be sent now or removed,
    /// not changed.
    #[test]
    fn waiting_findings_are_not_edited() {
        let mut log = reviewed().then(&send(PARENT, "hi"));
        log.finds(FIRST, FINDINGS);
        let edit = Command::EditQueuedMessage {
            thread_id: PARENT,
            message_id: 1,
            text: "nothing found".into(),
        };
        assert_eq!(
            log.decide(&edit),
            Err(DecideError::FindingsNotEditable { message_id: 1 })
        );
        log.run(&Command::RemoveQueuedMessage {
            thread_id: PARENT,
            message_id: 1,
        });
        assert_eq!(log.queue(), [""; 0]);
    }

    /// Retrying a turn findings started sends them again as findings, and
    /// resumes a paused queue as any retry does.
    #[test]
    fn a_retried_turn_sends_its_findings_again_as_findings() {
        let mut log = reviewed();
        log.finds(FIRST, FINDINGS);
        // Deleting the review changes nothing on its parent.
        log.run(&Command::DeleteThread {
            thread_id: FIRST,
            child_ids: Vec::new(),
        });
        log.run(&Command::EndInterruptedTurn { thread_id: PARENT });
        let retry = Command::RetryTurn {
            thread_id: PARENT,
            turn: 1,
        };
        let framed = origin(FIRST).for_provider(FINDINGS);

        let idle = log.clone().run(&retry);
        assert!(
            matches!(&idle.effects[..], [Effect::RunTurn { text, .. }] if *text == framed),
            "{idle:?}"
        );

        // While git runs it waits, and goes by itself after: the user
        // asked for it.
        let mut waiting = log.then(&run_git()).then(&retry);
        assert!(!waiting.thread(PARENT).queue_paused);
        let gone = waiting.run(&end_git());
        assert!(
            matches!(&gone.effects[..], [Effect::RunTurn { text, .. }] if *text == framed),
            "{gone:?}"
        );
        assert_eq!(
            waiting.thread(PARENT).turn.as_ref().unwrap().origin,
            origin(FIRST)
        );
    }

    /// Archiving a thread clears what the user queued, not findings: they
    /// are there, paused, when it comes back. One the user had sent on its
    /// way waits again.
    #[test]
    fn archiving_a_thread_keeps_waiting_findings() {
        let unarchive = Command::UnarchiveThread { thread_id: PARENT };
        for archive in [
            Command::ArchiveThread { thread_id: PARENT },
            Command::ArchiveProject {
                project_id: ProjectId::new(1),
            },
        ] {
            let mut waiting = reviewed()
                .then(&start_review(PARENT))
                .then(&send(PARENT, "hi"))
                .then(&send(PARENT, "then this"));
            waiting.finds(FIRST, "first");
            waiting.finds(SECOND, "second");
            let steered = waiting.clone().then(&send_now(2));
            for (mut log, kept) in [
                (waiting, ["first", "second"]),
                (steered, ["second", "first"]),
            ] {
                log.run(&archive);
                assert_eq!(log.queue(), kept);
                // Its turn ends hidden and sends nothing, so nothing can be
                // put on its way meanwhile.
                let message_id = log.thread(PARENT).queue[0].id;
                assert_eq!(
                    log.decide(&send_now(message_id)),
                    Err(DecideError::Archiving(PARENT))
                );
                log.end(PARENT, TurnOutcome::Completed);
                log.run(&unarchive);
                let parent = log.thread(PARENT);
                assert_eq!((parent.queue_paused, parent.turns), (true, 1));
                assert_eq!(log.queue(), kept);
                assert!(parent.queue.iter().all(|m| m.origin != MessageOrigin::User));
            }
        }
    }

    /// Findings that waited when the thread was archived go nowhere until
    /// it is back: a turn there ends hidden, which would send one of them
    /// and leave the rest waiting for nobody.
    #[test]
    fn an_archived_thread_sends_no_waiting_findings() {
        let mut log = reviewed()
            .then(&start_review(PARENT))
            .then(&send(PARENT, "hi"));
        log.finds(FIRST, "first");
        log.finds(SECOND, "second");
        log.run(&Command::ArchiveThread { thread_id: PARENT });
        log.end(PARENT, TurnOutcome::Completed);
        let first = log.thread(PARENT).queue[0].id;
        assert!(log.thread(PARENT).turn.is_none());
        assert_eq!(
            log.decide(&send_now(first)),
            Err(DecideError::Archiving(PARENT))
        );
        assert_eq!(log.queue(), ["first", "second"]);

        // Back, one sent takes the other along.
        log.run(&Command::UnarchiveThread { thread_id: PARENT });
        log.run(&send_now(first));
        assert_eq!(log.asked(), Some("first"));
        log.end(PARENT, TurnOutcome::Completed);
        assert_eq!(log.asked(), Some("second"));
    }

    fn plan_request(id: &str) -> ApprovalRequest {
        ApprovalRequest {
            tool: "ExitPlanMode".into(),
            kind: RequestKind::Plan {
                plan: "1. Fix a.rs".into(),
            },
            ..tool_request(id, None)
        }
    }

    fn asks(thread_id: ThreadId, request: ApprovalRequest) -> Command {
        Command::RequestApproval {
            thread_id,
            turn: 1,
            request,
        }
    }

    /// In plan mode a reviewer may end in a plan. There is nothing to
    /// accept (accepting it would have the review edit its parent's
    /// folder and report that as findings), so it is sent back at once
    /// with what is wanted, and the review goes on to report.
    #[test]
    fn a_reviews_plan_is_sent_back_for_its_findings() {
        let mut log = reviewed();
        let decision = log.run(&asks(FIRST, plan_request("p1")));
        let feedback = Some(NO_PLAN.to_owned());
        assert!(
            matches!(
                &decision.events[..],
                [
                    Event::ApprovalRequested { thread_id: FIRST, .. },
                    Event::ApprovalResolved {
                        thread_id: FIRST,
                        request_id,
                        outcome: ApprovalOutcome::PlanSentBack { feedback: said },
                        ..
                    },
                ] if request_id == "p1" && *said == feedback
            ),
            "{:?}",
            decision.events
        );
        assert_eq!(
            decision.effects,
            [Effect::AnswerApproval {
                thread_id: FIRST,
                turn: 1,
                request_id: "p1".into(),
                decision: ApprovalDecision::KeepPlanning { feedback },
            }]
        );
        assert_eq!(log.thread(FIRST).review_state(), Some(ReviewState::Running));
        log.finds(FIRST, FINDINGS);
        assert_eq!(log.asked(), Some(FINDINGS));
    }

    /// A reviewer that insists is not answered forever: its second plan
    /// waits for the user, as any thread's does. So does everything else a
    /// review asks.
    #[test]
    fn a_reviews_second_plan_and_other_requests_wait_for_the_user() {
        let mut log = reviewed().then(&asks(FIRST, plan_request("p1")));
        let waits = |log: &Log, id: ThreadId| {
            let turn = log.thread(id).turn.as_ref().unwrap();
            turn.approvals.len()
        };
        assert_eq!(waits(&log, FIRST), 0);
        assert_eq!(log.run(&asks(FIRST, plan_request("p2"))).effects, []);
        assert_eq!(waits(&log, FIRST), 1);

        let mut tool = reviewed();
        tool.run(&asks(FIRST, tool_request("r1", None)));
        assert_eq!(waits(&tool, FIRST), 1);
        let mut parent = in_checkout().then(&send(PARENT, "plan it"));
        parent.run(&asks(PARENT, plan_request("p1")));
        assert_eq!(waits(&parent, PARENT), 1);
    }

    /// Archiving either leaves the other alone, and an archived review
    /// still reports.
    #[test]
    fn an_archived_review_still_reports() {
        let mut log = reviewed().then(&Command::ArchiveThread { thread_id: FIRST });
        assert_eq!(log.thread(PARENT).archived_at, None);
        log.finds(FIRST, FINDINGS);
        assert_eq!(log.asked(), Some(FINDINGS));

        let parent = reviewed().then(&Command::ArchiveThread { thread_id: PARENT });
        assert_eq!(parent.thread(FIRST).archived_at, None);
        assert!(parent.thread(FIRST).turn.is_some());
    }

    /// Findings keep the title the review had when it reported.
    #[test]
    fn findings_name_the_review_as_it_was_called() {
        let rename = |title: &str| Command::RenameThread {
            thread_id: FIRST,
            title: title.into(),
        };
        let mut log = reviewed().then(&rename("Second look"));
        log.finds(FIRST, FINDINGS);
        log.run(&rename("x"));
        assert_eq!(
            log.thread(PARENT).turn.as_ref().unwrap().origin,
            MessageOrigin::Review {
                thread_id: FIRST,
                title: "Second look".into(),
            }
        );
    }

    // Deleting, and a restart.

    fn delete(thread_id: ThreadId, child_ids: &[ThreadId]) -> Command {
        Command::DeleteThread {
            thread_id,
            child_ids: child_ids.to_vec(),
        }
    }

    fn unseen() -> DecideError {
        DecideError::ThreadHasUnseenReviews {
            title: "Add export".into(),
        }
    }

    /// A thread's reviews go with it, in one commit, their processes
    /// stopped before the worktree they run in is removed.
    #[test]
    fn deleting_a_thread_deletes_its_reviews_first() {
        let mut log = in_worktree()
            .then(&start_review(PARENT))
            .then(&start_review(PARENT));
        log.finds(FIRST, FINDINGS);
        let ran = [FIRST, SECOND, PARENT];
        let stopped: Vec<Effect> = ran
            .iter()
            .map(|id| Effect::EndRun { thread_id: *id })
            .collect();
        let gone: Vec<Event> = ran
            .iter()
            .map(|id| Event::ThreadDeleted { thread_id: *id })
            .collect();

        // One of them gone since, or a thread that is no review of it, is
        // harmless to name.
        let named = [SECOND, FIRST, ThreadId::new(1), ThreadId::new(9)];
        let deleted = log.decide(&delete(PARENT, &named)).unwrap();
        assert_eq!(deleted.events, gone);
        assert_eq!(deleted.effects[..3], stopped);
        assert!(matches!(
            deleted.effects[3..],
            [Effect::RemoveWorktree {
                thread_id: PARENT,
                ..
            }]
        ));

        // The project's delete takes them the same way.
        let project = Command::DeleteProject {
            project_id: ProjectId::new(1),
            thread_ids: ran.to_vec(),
        };
        let deleted = log.decide(&project).unwrap();
        assert_eq!(deleted.events[..3], gone);
        assert_eq!(deleted.effects[..3], stopped);

        log.run(&delete(PARENT, &named));
        assert_eq!(
            log.decide(&delete(PARENT, &[])),
            Ok(Decision::default()),
            "a retry of a delete that went through changes nothing"
        );
        // The review was still running: what its process says of it since
        // is refused, and wakes nobody.
        let late = Command::EndTurn {
            thread_id: SECOND,
            turn: 1,
            outcome: TurnOutcome::Completed,
            reply: Some(FINDINGS.into()),
            usage: None,
        };
        assert_eq!(log.decide(&late), Err(DecideError::UnknownThread(SECOND)));
    }

    /// A review the user was not shown, such as one started since, refuses
    /// the delete; so nothing unseen is deleted.
    #[test]
    fn a_thread_with_reviews_the_user_was_not_shown_is_not_deleted() {
        let log = reviewed().then(&start_review(PARENT));
        assert_eq!(log.decide(&delete(PARENT, &[])), Err(unseen()));
        assert_eq!(log.decide(&delete(PARENT, &[FIRST])), Err(unseen()));
        assert_eq!(
            unseen().to_string(),
            "the thread \"Add export\" has reviews that were not shown when deleting it was confirmed"
        );
        // Deleting a review names nobody, and leaves its parent.
        let log = log.then(&delete(FIRST, &[])).then(&delete(SECOND, &[]));
        assert!(log.decide(&delete(PARENT, &[])).is_ok());
    }

    /// A review that waited for a usage limit goes on after a restart
    /// where it was, and reports.
    #[test]
    fn a_waiting_review_is_taken_up_in_the_parents_worktree() {
        let mut log = in_worktree()
            .then(&start_review(PARENT))
            .then(&Command::RecordProviderSession {
                thread_id: FIRST,
                session_id: "s2".into(),
            })
            .then(&Command::WaitForUsageLimit {
                thread_id: FIRST,
                turn: 1,
                resets_at: Some(at(9)),
            });
        let restarted = log.run(&Command::EndInterruptedTurn { thread_id: FIRST });
        assert!(
            matches!(
                &restarted.effects[..],
                [Effect::ResumeTurn { folder: WorkingFolder::Worktree(path), .. }]
                    if *path == worktree()
            ),
            "{restarted:?}"
        );
        log.finds(FIRST, FINDINGS);
        assert_eq!(log.asked(), Some(FINDINGS));
    }
}
