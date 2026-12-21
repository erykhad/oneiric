//! The selected thread's worktree setup as its conversation shows it,
//! over the composer: each step the daemon lists (making the worktree,
//! copying files in, the setup script) with how it stands, and for a step
//! that failed, why, the end of what it printed, Retry and, for a failed
//! script, going on without it. The daemon decides the steps and what
//! can be done (ADR 0021); this only words them.

use oneiric_protocol::{WireSetupStepKind, WireSetupStepState, WireWorktree};

use crate::view_model::Tone;

/// The button that runs the failed step again.
pub const RETRY_SETUP_LABEL: &str = "Retry";
/// The button that goes on without a failed setup script.
pub const SKIP_SETUP_LABEL: &str = "Continue without setup";

/// How many of a failed step's last output lines are shown.
const OUTPUT_LINES: usize = 6;

/// A new worktree's setup over the composer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupSteps {
    /// "Setting up worktree", or what failed.
    pub title: &'static str,
    /// The branch the worktree is on, muted after the title.
    pub branch: String,
    /// The title's tone: an error while the worktree cannot be used, a
    /// warning when only its script failed (the thread can run).
    pub tone: Option<Tone>,
    pub steps: Vec<SetupStepRow>,
    /// Retry is offered: a step failed.
    pub can_retry: bool,
    /// "Continue without setup" is offered: the script failed.
    pub can_skip: bool,
    /// A retry or a skip is on its way: the buttons wait.
    pub waiting: bool,
}

/// One step's row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupStepRow {
    pub label: &'static str,
    /// What it works on, muted after the label: the include file, or the
    /// setup script's command line.
    pub detail: Option<String>,
    pub state: StepState,
    /// Why it failed, and the last lines it printed; only when it failed.
    pub error: Option<StepError>,
}

/// How a step stands, as its icon shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepState {
    Pending,
    Running,
    Done,
    Failed,
}

/// Why a step failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepError {
    pub message: String,
    /// The end of what it printed, at most [`OUTPUT_LINES`] lines.
    pub output: Vec<String>,
}

impl SetupSteps {
    /// The steps of `worktree`'s setup, while the daemon lists any;
    /// `waiting` while a retry or skip of it is on its way.
    pub(super) fn of(worktree: &WireWorktree, waiting: bool) -> Option<Self> {
        let setup = worktree.setup.as_ref()?;
        let steps: Vec<SetupStepRow> = setup
            .steps
            .iter()
            .map(|step| {
                let (label, detail) = match step.step {
                    WireSetupStepKind::CreateWorktree => ("Creating worktree", None),
                    WireSetupStepKind::CopyFiles => {
                        ("Copying files", Some(".worktreeinclude".to_owned()))
                    }
                    WireSetupStepKind::RunScript => ("Running setup script", setup.script.clone()),
                };
                SetupStepRow {
                    label,
                    detail,
                    state: match step.state {
                        WireSetupStepState::Pending => StepState::Pending,
                        WireSetupStepState::Running => StepState::Running,
                        WireSetupStepState::Done => StepState::Done,
                        WireSetupStepState::Failed => StepState::Failed,
                    },
                    error: step.failure.as_ref().map(|failure| StepError {
                        message: failure.message.clone(),
                        output: tail(&failure.output),
                    }),
                }
            })
            .collect();
        let (title, tone) = match steps.iter().find(|step| step.state == StepState::Failed) {
            None => ("Setting up worktree", None),
            Some(_) if setup.can_skip => ("Setup script failed", Some(Tone::Warning)),
            Some(_) => ("Worktree setup failed", Some(Tone::Error)),
        };
        Some(Self {
            title,
            branch: worktree.branch.clone(),
            tone,
            steps,
            can_retry: setup.can_retry,
            can_skip: setup.can_skip,
            waiting,
        })
    }
}

/// The last [`OUTPUT_LINES`] lines of `output`, its blank end left out.
/// A line a progress bar redrew with carriage returns is what it showed
/// last.
fn tail(output: &str) -> Vec<String> {
    let lines: Vec<&str> = output
        .trim_end()
        .lines()
        .map(|line| {
            line.rsplit('\r')
                .find(|part| !part.is_empty())
                .unwrap_or("")
        })
        .collect();
    lines[lines.len().saturating_sub(OUTPUT_LINES)..]
        .iter()
        .map(|line| (*line).to_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    use oneiric_protocol::{
        WireSetupFailure, WireSetupStep, WireWorktreeSetup, WireWorktreeStatus,
    };

    use super::*;

    fn worktree(setup: Option<WireWorktreeSetup>) -> WireWorktree {
        WireWorktree {
            branch: "oneiric/thread-4".into(),
            status: WireWorktreeStatus::Creating,
            setup_failure: None,
            setup,
        }
    }

    fn step(
        step: WireSetupStepKind,
        state: WireSetupStepState,
        failure: Option<(&str, &str)>,
    ) -> WireSetupStep {
        WireSetupStep {
            step,
            state,
            failure: failure.map(|(message, output)| WireSetupFailure {
                message: message.into(),
                output: output.into(),
            }),
        }
    }

    #[test]
    fn the_steps_are_worded_with_what_each_works_on() {
        use WireSetupStepKind::{CopyFiles, CreateWorktree, RunScript};
        use WireSetupStepState::{Done, Pending, Running};
        let setup = WireWorktreeSetup {
            steps: vec![
                step(CreateWorktree, Done, None),
                step(CopyFiles, Running, None),
                step(RunScript, Pending, None),
            ],
            script: Some("pnpm install".into()),
            can_retry: false,
            can_skip: false,
        };
        let shown = SetupSteps::of(&worktree(Some(setup)), false).unwrap();
        assert_eq!(shown.title, "Setting up worktree");
        assert_eq!(shown.branch, "oneiric/thread-4");
        assert_eq!(shown.tone, None);
        assert_eq!(
            shown
                .steps
                .iter()
                .map(|row| (row.label, row.detail.as_deref(), row.state))
                .collect::<Vec<_>>(),
            [
                ("Creating worktree", None, StepState::Done),
                (
                    "Copying files",
                    Some(".worktreeinclude"),
                    StepState::Running
                ),
                (
                    "Running setup script",
                    Some("pnpm install"),
                    StepState::Pending
                ),
            ]
        );
        assert!(!shown.can_retry && !shown.can_skip);
        assert_eq!(SetupSteps::of(&worktree(None), false), None, "ready");
    }

    #[test]
    fn a_failed_script_warns_with_its_last_lines_and_offers_to_go_on() {
        use WireSetupStepKind::{CopyFiles, CreateWorktree, RunScript};
        use WireSetupStepState::{Done, Failed};
        let output = (1..=9).map(|n| format!("line {n}")).collect::<Vec<_>>();
        let setup = WireWorktreeSetup {
            steps: vec![
                step(CreateWorktree, Done, None),
                step(CopyFiles, Done, None),
                step(
                    RunScript,
                    Failed,
                    Some(("The setup script exited with code 1.", &output.join("\n"))),
                ),
            ],
            script: Some("pnpm install".into()),
            can_retry: true,
            can_skip: true,
        };
        let shown = SetupSteps::of(&worktree(Some(setup)), true).unwrap();
        assert_eq!(shown.title, "Setup script failed");
        assert_eq!(shown.tone, Some(Tone::Warning));
        let error = shown.steps[2].error.clone().unwrap();
        assert_eq!(error.message, "The setup script exited with code 1.");
        assert_eq!(error.output, output[3..]);
        assert_eq!(
            tail("Progress: 10%\rProgress: 90%\rProgress: 100%\r\nERR missing"),
            ["Progress: 100%", "ERR missing"]
        );
        assert!(shown.can_retry && shown.can_skip && shown.waiting);
    }

    #[test]
    fn a_worktree_that_could_not_be_made_is_an_error_to_retry() {
        use WireSetupStepKind::{CopyFiles, CreateWorktree};
        use WireSetupStepState::{Failed, Pending};
        let setup = WireWorktreeSetup {
            steps: vec![
                step(
                    CreateWorktree,
                    Failed,
                    Some(("fatal: not a git repository", "")),
                ),
                step(CopyFiles, Pending, None),
            ],
            script: None,
            can_retry: true,
            can_skip: false,
        };
        let shown = SetupSteps::of(&worktree(Some(setup)), false).unwrap();
        assert_eq!(shown.title, "Worktree setup failed");
        assert_eq!(shown.tone, Some(Tone::Error));
        assert_eq!(
            shown.steps[0].error,
            Some(StepError {
                message: "fatal: not a git repository".into(),
                output: Vec::new(),
            })
        );
        assert!(shown.can_retry && !shown.can_skip);
    }
}
