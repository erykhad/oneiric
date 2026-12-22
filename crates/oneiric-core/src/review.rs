//! Child threads: a thread may be started for another, its [`Parent`],
//! which it names from its creation. Today only a review is one: it reads
//! its parent's changes and reports what it found once. How a review
//! stands ([`ReviewState`]) is worked out from its own thread.

use crate::decide::{existing_thread, git_folder, model_of, start_turn};
use crate::{
    ChangesSource, DecideContext, DecideError, Decision, Event, MessageOrigin, State, Thread,
    ThreadId, Timestamp, TurnOutcome,
};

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
    let parent = existing_thread(state, parent_id)?;
    if parent.is_review() {
        return Err(DecideError::ReviewOfReview(parent_id));
    }
    git_folder(state, parent_id)?;
    if brief.trim().is_empty() {
        return Err(DecideError::EmptyMessage);
    }
    let thread_id = ctx.next_thread_id;
    let mut events = vec![Event::ThreadCreated {
        thread_id,
        project_id: parent.project_id,
        title: format!("Review: {}", parent.title),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::root::abs;
    use crate::{
        AlwaysAllow, ApprovalDecision, ApprovalRequest, Command, Effect, GitAction, PermissionMode,
        ProjectId, RequestKind, StartFrom, TurnPoint, WorkingFolder, decide, snapshot_effects,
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

    /// A log and the state it folds to.
    #[derive(Clone, Default)]
    struct Log {
        events: Vec<Event>,
        state: State,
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
            for event in &decision.events {
                self.state.apply(event);
            }
            self.events.extend(decision.events.iter().cloned());
            decision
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

    /// The parent's approval that has it accept edits from then on.
    fn accept_edits(log: Log) -> Log {
        log.then(&send(PARENT, "go"))
            .then(&Command::RequestApproval {
                thread_id: PARENT,
                turn: 1,
                request: ApprovalRequest {
                    request_id: "r1".into(),
                    tool: "Edit".into(),
                    subject: "a.rs".into(),
                    description: None,
                    tool_call: None,
                    asked_by: None,
                    kind: RequestKind::Tool,
                    always: Some(AlwaysAllow::AcceptEdits),
                },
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
        log.run(&end(&log.clone(), PARENT, TurnOutcome::Completed, None));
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
        log.run(&end(&log.clone(), FIRST, TurnOutcome::Interrupted, None));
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
        log.run(&end(&log.clone(), FIRST, TurnOutcome::Interrupted, None));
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
        let mut log = in_worktree();
        // As a failed setup leaves it.
        for event in [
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
        ] {
            log.state.apply(&event);
        }
        let log = log
            .then(&start_review(PARENT))
            .then(&Command::RetryWorktree {
                thread_id: PARENT,
                setup_script: Some("pnpm i".into()),
            });
        assert!(matches!(
            &log.thread(PARENT).worktree,
            Some(worktree) if matches!(worktree.state, crate::WorktreeState::SettingUp { .. })
        ));
        assert_eq!(log.state.working_folder(FIRST), folder);
    }
}
