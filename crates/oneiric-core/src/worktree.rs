//! A new worktree's setup as steps (ADR 0021): what a client shows above
//! a thread's composer while its worktree is made, its `.worktreeinclude`
//! files copied in and its setup script run, and where making it starts
//! again when the user retries a step that failed.

use crate::{GitRun, SetupFailure, Thread, Worktree, WorktreeState};

/// Where [`crate::Effect::CreateWorktree`] starts: from the beginning, or
/// again at the step that failed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum WorktreeStart {
    /// `git worktree add`, then the copies, then the setup script.
    #[default]
    Add,
    /// The worktree is at `path`; copy the files its `.worktreeinclude`
    /// names into it, then run the setup script.
    Copy { path: String },
    /// The worktree is at `path`, its files copied in: run the setup
    /// script only.
    Script { path: String },
}

/// One step of setting up a new worktree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupStepKind {
    /// `git worktree add`.
    Create,
    /// Copying in the untracked files `.worktreeinclude` names.
    Copy,
    /// Running the user's setup script.
    Script,
}

/// How a step of setting up a worktree stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupStepState {
    Pending,
    Running,
    Done,
    /// It failed: why, and for the script the end of what it printed.
    Failed(SetupFailure),
}

/// One step of setting up a thread's new worktree, as a client lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupStep {
    pub kind: SetupStepKind,
    pub state: SetupStepState,
}

impl Worktree {
    /// Where it is, once git has made it: ready or not, its setup failed
    /// or not.
    pub(crate) fn path(&self) -> Option<&str> {
        match &self.state {
            WorktreeState::Ready { path }
            | WorktreeState::Copying { path }
            | WorktreeState::SettingUp { path, .. } => Some(path),
            WorktreeState::Failed { path, .. } => path.as_deref(),
            WorktreeState::Creating => None,
        }
    }

    /// The steps of setting it up, in order, while there is anything to
    /// show: until it is ready, and while a setup script's failure waits
    /// for the user. Empty once it is ready. The script's step is listed
    /// only when there is a script.
    pub fn setup_steps(&self) -> Vec<SetupStep> {
        use SetupStepState::{Done, Failed, Pending, Running};
        let failure = |message: &str| {
            Failed(SetupFailure {
                message: message.to_owned(),
                output: String::new(),
            })
        };
        let (create, copy, script) = match (&self.state, &self.setup_failure) {
            (WorktreeState::Ready { .. }, None) => return Vec::new(),
            (WorktreeState::Ready { .. }, Some(failure)) => {
                (Done, Done, Some(Failed(failure.clone())))
            }
            (WorktreeState::Creating, _) => (Running, Pending, self.pending_script()),
            (WorktreeState::Copying { .. }, _) => (Done, Running, self.pending_script()),
            (WorktreeState::SettingUp { .. }, _) => (Done, Done, Some(Running)),
            (WorktreeState::Failed { message, path }, _) => match path {
                None => (failure(message), Pending, self.pending_script()),
                Some(_) => (Done, failure(message), self.pending_script()),
            },
        };
        let mut steps = vec![
            SetupStep {
                kind: SetupStepKind::Create,
                state: create,
            },
            SetupStep {
                kind: SetupStepKind::Copy,
                state: copy,
            },
        ];
        steps.extend(script.map(|state| SetupStep {
            kind: SetupStepKind::Script,
            state,
        }));
        steps
    }

    /// The script's step before it runs, if there is a script.
    fn pending_script(&self) -> Option<SetupStepState> {
        self.setup_script.as_ref().map(|_| SetupStepState::Pending)
    }

    /// Whether a step failed, so the user can retry it
    /// ([`crate::Command::RetryWorktree`]).
    pub fn can_retry(&self) -> bool {
        matches!(self.state, WorktreeState::Failed { .. }) || self.can_skip()
    }

    /// Whether its setup script failed, so the user can go on without it
    /// ([`crate::Command::SkipWorktreeSetup`]).
    pub fn can_skip(&self) -> bool {
        matches!(self.state, WorktreeState::Ready { .. }) && self.setup_failure.is_some()
    }
}

impl Thread {
    /// Whether the user can retry its worktree's failed setup step now
    /// ([`crate::Command::RetryWorktree`]): a step failed, and, for the
    /// script, no git action runs in the worktree.
    pub fn can_retry_setup(&self) -> bool {
        self.worktree.as_ref().is_some_and(|worktree| {
            worktree.can_retry()
                && !(worktree.can_skip() && self.git.as_ref().is_some_and(GitRun::running))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn worktree(state: WorktreeState, script: Option<&str>) -> Worktree {
        Worktree {
            branch: "oneiric/thread-1".into(),
            start: crate::StartFrom::CurrentCommit,
            state,
            setup_failure: None,
            setup_script: script.map(str::to_owned),
        }
    }

    fn states(worktree: &Worktree) -> Vec<(SetupStepKind, SetupStepState)> {
        worktree
            .setup_steps()
            .into_iter()
            .map(|step| (step.kind, step.state))
            .collect()
    }

    fn failed(message: &str, output: &str) -> SetupStepState {
        SetupStepState::Failed(SetupFailure {
            message: message.into(),
            output: output.into(),
        })
    }

    #[test]
    fn each_step_runs_in_turn_and_the_script_shows_only_when_there_is_one() {
        use SetupStepKind::{Copy, Create, Script};
        use SetupStepState::{Done, Pending, Running};
        assert_eq!(
            states(&worktree(WorktreeState::Creating, Some("pnpm i"))),
            vec![(Create, Running), (Copy, Pending), (Script, Pending)]
        );
        assert_eq!(
            states(&worktree(WorktreeState::Creating, None)),
            vec![(Create, Running), (Copy, Pending)]
        );
        let copying = WorktreeState::Copying { path: "/wt".into() };
        assert_eq!(
            states(&worktree(copying, Some("pnpm i"))),
            vec![(Create, Done), (Copy, Running), (Script, Pending)]
        );
        let setting_up = WorktreeState::SettingUp {
            path: "/wt".into(),
            script: "pnpm i".into(),
        };
        assert_eq!(
            states(&worktree(setting_up, Some("pnpm i"))),
            vec![(Create, Done), (Copy, Done), (Script, Running)]
        );
        let ready = worktree(WorktreeState::Ready { path: "/wt".into() }, Some("pnpm i"));
        assert!(ready.setup_steps().is_empty(), "nothing to show once ready");
        assert!(!ready.can_retry() && !ready.can_skip());
    }

    #[test]
    fn the_step_that_failed_says_why_and_can_be_retried() {
        use SetupStepKind::{Copy, Create, Script};
        use SetupStepState::{Done, Pending};
        let not_made = worktree(
            WorktreeState::Failed {
                message: "not a git repository".into(),
                path: None,
            },
            None,
        );
        assert_eq!(
            states(&not_made),
            vec![
                (Create, failed("not a git repository", "")),
                (Copy, Pending)
            ]
        );
        assert!(not_made.can_retry() && !not_made.can_skip());

        let not_copied = worktree(
            WorktreeState::Failed {
                message: "copying .env: denied".into(),
                path: Some("/wt".into()),
            },
            Some("pnpm i"),
        );
        assert_eq!(
            states(&not_copied),
            vec![
                (Create, Done),
                (Copy, failed("copying .env: denied", "")),
                (Script, Pending)
            ]
        );
        assert!(not_copied.can_retry() && !not_copied.can_skip());

        let mut script_failed =
            worktree(WorktreeState::Ready { path: "/wt".into() }, Some("pnpm i"));
        script_failed.setup_failure = Some(SetupFailure {
            message: "exited with code 1".into(),
            output: "npm ERR!".into(),
        });
        assert_eq!(
            states(&script_failed),
            vec![
                (Create, Done),
                (Copy, Done),
                (Script, failed("exited with code 1", "npm ERR!"))
            ]
        );
        assert!(script_failed.can_retry() && script_failed.can_skip());
    }
}
