//! The git button (ADR 0017; the design canvas's board 2, "The git
//! button"): the branch row at the bottom of the Changes tab, with one
//! button whose label is the next useful step and a menu with every step.
//!
//! The daemon says how the thread's folder stands (its git status), what
//! git action the thread runs or ran last (its row) and its branch's pull
//! request (ADR 0018); this lays the row out: which step comes next, which
//! steps the menu offers, the pull request's number beside the branch,
//! what a running action has done, and why the last one stopped, if it
//! did.
//!
//! Board 2's labels follow the pull request (ADR 0019). On a branch that
//! goes to GitHub, with `gh` signed in and no pull request open, changes
//! are "Commit, push & open PR", commits "Push & open PR", and a pushed
//! branch "Open pull request". With one open, changes are "Commit & push"
//! (the pull request updates) and commits "Push"; a pull request GitHub
//! says is behind its base is "Update branch" (menu: "Merge main in
//! instead"); one approved with passing checks and nothing in the way is
//! "Squash and merge" (menu: "Merge commit", "Rebase and merge"). A chain
//! runs as one action, its steps done, doing and to come shown under the
//! row.

use oneiric_protocol::WireThreadStatus;
use oneiric_protocol::git::{
    WireGitAction, WireGitRun, WireGitRunState, WireGitStatus, WireGitStep, WireMergeMethod,
    WireRepoStatus, WireUpdateMethod,
};
use oneiric_protocol::github::{
    WireChecks, WireMergeState, WirePullRequest, WirePullRequestState, WireReviewDecision,
};

use crate::view_model::pull_request::{self, PullRequestLabel};

/// What the user can ask the git button for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitChoice {
    Commit,
    CommitAndPush,
    /// Commit with a message the user writes (the drafted one to start).
    CommitWithMessage,
    /// Commit, push, then open the pull request (its text written first).
    CommitPushAndOpenPullRequest,
    Push,
    /// Push, then open the pull request.
    PushAndOpenPullRequest,
    /// Open the pull request of a branch already pushed.
    OpenPullRequest,
    Pull,
    /// GitHub rebases the branch onto its base, then it is pulled.
    UpdateBranch,
    /// GitHub merges the base into the branch, then it is pulled.
    UpdateBranchByMerge,
    SquashAndMerge,
    MergeCommit,
    RebaseAndMerge,
}

impl GitChoice {
    pub fn label(self) -> &'static str {
        match self {
            Self::Commit => "Commit",
            Self::CommitAndPush => "Commit & push",
            Self::CommitWithMessage => "Commit with message…",
            Self::CommitPushAndOpenPullRequest => "Commit, push & open PR",
            Self::Push => "Push",
            Self::PushAndOpenPullRequest => "Push & open PR",
            Self::OpenPullRequest => "Open pull request",
            Self::Pull => "Pull",
            Self::UpdateBranch => "Update branch",
            Self::UpdateBranchByMerge => "Merge the base in instead",
            Self::SquashAndMerge => "Squash and merge",
            Self::MergeCommit => "Merge commit",
            Self::RebaseAndMerge => "Rebase and merge",
        }
    }

    /// Whether it commits, so the default-branch guard applies.
    pub fn commits(self) -> bool {
        matches!(
            self,
            Self::Commit
                | Self::CommitAndPush
                | Self::CommitWithMessage
                | Self::CommitPushAndOpenPullRequest
        )
    }

    /// Whether it opens a pull request, so its title and description are
    /// written (from a draft) first.
    pub fn opens_pull_request(self) -> bool {
        matches!(
            self,
            Self::CommitPushAndOpenPullRequest
                | Self::PushAndOpenPullRequest
                | Self::OpenPullRequest
        )
    }

    /// The action it runs (a message is written first for
    /// [`GitChoice::CommitWithMessage`], a pull request's text for those
    /// that open one).
    pub fn action(self) -> WireGitAction {
        match self {
            Self::Commit | Self::CommitWithMessage => WireGitAction::Commit,
            Self::CommitAndPush => WireGitAction::CommitAndPush,
            Self::CommitPushAndOpenPullRequest => WireGitAction::CommitPushAndOpenPullRequest,
            Self::Push => WireGitAction::Push,
            Self::PushAndOpenPullRequest => WireGitAction::PushAndOpenPullRequest,
            Self::OpenPullRequest => WireGitAction::OpenPullRequest,
            Self::Pull => WireGitAction::Pull,
            Self::UpdateBranch => WireGitAction::UpdateBranch,
            Self::UpdateBranchByMerge => WireGitAction::UpdateBranchByMerge,
            Self::SquashAndMerge => WireGitAction::SquashAndMerge,
            Self::MergeCommit => WireGitAction::MergeCommit,
            Self::RebaseAndMerge => WireGitAction::RebaseAndMerge,
        }
    }

    /// What the pull request editor says it will do, beside its button.
    pub fn pull_request_note(self) -> Option<&'static str> {
        match self {
            Self::CommitPushAndOpenPullRequest => {
                Some("Commits every change, pushes, then opens the pull request.")
            }
            Self::PushAndOpenPullRequest => Some("Pushes the branch, then opens the pull request."),
            Self::OpenPullRequest => Some("Opens the pull request for the pushed branch."),
            _ => None,
        }
    }
}

/// One of the menu's steps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitMenuItem {
    pub choice: GitChoice,
    /// As the menu says it ("Merge main in instead").
    pub label: String,
    /// It can run now.
    pub enabled: bool,
}

/// Where a step of a running action stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepState {
    Done,
    Doing,
    ToCome,
}

/// A line of a running action's progress (board 2's chain).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgressLine {
    pub text: String,
    pub state: StepState,
}

/// The thread's branch on GitHub, as the git button needs it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OnGithub<'a> {
    /// The branch goes to a repository on github.com and `gh` is signed
    /// in, so a pull request can be opened, updated and merged.
    pub ready: bool,
    /// Its pull request, as last read.
    pub pull: Option<&'a WirePullRequest>,
}

/// The branch row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitBar {
    pub branch: String,
    /// What the branch has: "4 changed", "↑2", "↓1".
    pub summary: Option<String>,
    /// The branch's pull request beside it ("#31 ✓"), and what its
    /// tooltip says.
    pub pull_request: Option<(PullRequestLabel, String)>,
    /// The button: the next step, or "Up to date" (dimmed, no step).
    pub label: String,
    pub next: Option<GitChoice>,
    /// Why the button does nothing now (a turn or a git action runs).
    pub busy: Option<String>,
    /// The menu's steps, each with whether it can run now.
    pub menu: Vec<GitMenuItem>,
    /// While an action runs: what it has done, what it is doing and what
    /// is to come.
    pub progress: Vec<ProgressLine>,
    /// The button is the primary one (green, board 2's "Squash and
    /// merge" when ready).
    pub primary: bool,
    /// Why the last action stopped, if it did.
    pub failure: Option<String>,
}

/// The label of the button with nothing to do.
pub const UP_TO_DATE_LABEL: &str = "Up to date";
/// Why the button waits while a turn runs.
pub const TURN_RUNNING_LABEL: &str = "Git waits until the turn ends";

/// The branch row for a thread whose folder stands as `status` says, in
/// the state `thread_status` says, running or having run `run`, whose
/// branch stands on GitHub as `github` says. `None` unless the folder is
/// in a repository.
pub fn git_bar(
    status: Option<&WireGitStatus>,
    thread_status: &WireThreadStatus,
    run: Option<&WireGitRun>,
    github: OnGithub<'_>,
) -> Option<GitBar> {
    let Some(WireGitStatus::Repository(repo)) = status else {
        return None;
    };
    let pull = github.pull;
    let changed = repo.files.len() + usize::try_from(repo.omitted).unwrap_or(usize::MAX);
    let upstream = repo.upstream.as_ref().filter(|upstream| !upstream.gone);
    let ahead = upstream.map_or(0, |upstream| upstream.ahead);
    let behind = upstream.map_or(0, |upstream| upstream.behind);
    let on_default = repo.branch.is_some() && repo.branch == repo.default_branch;
    // A branch with no upstream can be published, unless it is the
    // default branch, which is pushed only where it is tracked.
    let unpublished = upstream.is_none() && repo.branch.is_some() && !on_default;
    let can_push = repo.has_remote && repo.branch.is_some() && (ahead > 0 || unpublished);
    let open = pull.filter(|pull| {
        matches!(
            pull.state,
            WirePullRequestState::Open | WirePullRequestState::Draft
        )
    });
    let gh = github.ready;
    // A pull request can be opened for a branch of its own on GitHub
    // that has none open.
    let can_open = gh && repo.has_remote && repo.branch.is_some() && !on_default && open.is_none();
    let can_update = gh && open.is_some();
    let can_merge = gh && open.is_some_and(|pull| pull.state == WirePullRequestState::Open);
    let next = if changed > 0 {
        Some(if !repo.has_remote {
            GitChoice::Commit
        } else if can_open {
            GitChoice::CommitPushAndOpenPullRequest
        } else {
            GitChoice::CommitAndPush
        })
    } else if behind > 0 {
        Some(GitChoice::Pull)
    } else if can_push {
        Some(if can_open {
            GitChoice::PushAndOpenPullRequest
        } else {
            GitChoice::Push
        })
    } else if can_update
        && open.is_some_and(|pull| pull.merge_state == Some(WireMergeState::Behind))
    {
        Some(GitChoice::UpdateBranch)
    } else if can_merge && open.is_some_and(ready_to_merge) {
        Some(GitChoice::SquashAndMerge)
    } else if can_open && upstream.is_some() {
        Some(GitChoice::OpenPullRequest)
    } else {
        None
    };
    let running = run.filter(|run| run.outcome == WireGitRunState::Running);
    let busy = if let Some(run) = running {
        Some(running_label(run).to_owned())
    } else if matches!(
        thread_status,
        WireThreadStatus::Idle | WireThreadStatus::Failed | WireThreadStatus::UsageLimited { .. }
    ) {
        None
    } else {
        Some(TURN_RUNNING_LABEL.to_owned())
    };
    let free = busy.is_none();
    let mut menu = vec![
        (GitChoice::Commit, changed > 0),
        (GitChoice::CommitAndPush, changed > 0 && repo.has_remote),
        (GitChoice::CommitWithMessage, changed > 0),
    ];
    if gh {
        menu.push((
            GitChoice::CommitPushAndOpenPullRequest,
            changed > 0 && can_open,
        ));
    }
    menu.push((GitChoice::Push, can_push));
    if gh {
        menu.push((GitChoice::PushAndOpenPullRequest, can_push && can_open));
        menu.push((GitChoice::OpenPullRequest, can_open && upstream.is_some()));
    }
    menu.push((GitChoice::Pull, upstream.is_some()));
    if gh {
        menu.extend([
            (GitChoice::UpdateBranch, can_update),
            (GitChoice::UpdateBranchByMerge, can_update),
            (GitChoice::SquashAndMerge, can_merge),
            (GitChoice::MergeCommit, can_merge),
            (GitChoice::RebaseAndMerge, can_merge),
        ]);
    }
    let base = pull.map(|pull| pull.base_branch.as_str());
    let menu = menu
        .into_iter()
        .map(|(choice, can)| GitMenuItem {
            choice,
            label: match (choice, base) {
                (GitChoice::UpdateBranchByMerge, Some(base)) => {
                    format!("Merge {base} in instead")
                }
                _ => choice.label().to_owned(),
            },
            enabled: free && can,
        })
        .collect();
    Some(GitBar {
        branch: repo
            .branch
            .clone()
            .unwrap_or_else(|| "Detached HEAD".to_owned()),
        summary: summary(changed, ahead, behind),
        pull_request: pull.map(|pull| {
            (
                pull_request::branch_label(pull),
                pull_request::describe(pull),
            )
        }),
        label: match (running, next) {
            (Some(run), _) => running_label(run).to_owned(),
            (None, Some(next)) => next.label().to_owned(),
            (None, None) => UP_TO_DATE_LABEL.to_owned(),
        },
        primary: running.is_none() && next == Some(GitChoice::SquashAndMerge),
        next,
        busy,
        menu,
        progress: running.map(progress).unwrap_or_default(),
        failure: run.and_then(|run| match &run.outcome {
            WireGitRunState::Failed { message } => Some(message.clone()),
            _ => None,
        }),
    })
}

/// Board 2's "Ready to merge": open (not a draft), approved, its checks
/// passing (or none), and GitHub not saying it is behind, blocked or in
/// conflict.
fn ready_to_merge(pull: &WirePullRequest) -> bool {
    pull.state == WirePullRequestState::Open
        && pull.review == Some(WireReviewDecision::Approved)
        && matches!(pull.checks, Some(WireChecks::Passing) | None)
        && !matches!(
            pull.merge_state,
            Some(
                WireMergeState::Behind
                    | WireMergeState::Blocked
                    | WireMergeState::Dirty
                    | WireMergeState::Draft
            )
        )
}

/// Whether committing as `choice` asks first ("Commit straight to
/// main?"): it commits in the project's own folder (no worktree of the
/// thread's own), on the repository's default branch.
pub fn guards(
    choice: GitChoice,
    status: Option<&WireGitStatus>,
    in_worktree: bool,
) -> Option<String> {
    let Some(WireGitStatus::Repository(WireRepoStatus {
        branch: Some(branch),
        default_branch: Some(default),
        ..
    })) = status
    else {
        return None;
    };
    (choice.commits() && !in_worktree && branch == default).then(|| branch.clone())
}

fn summary(changed: usize, ahead: u32, behind: u32) -> Option<String> {
    let mut parts = Vec::new();
    if changed > 0 {
        parts.push(format!("{changed} changed"));
    }
    if ahead > 0 {
        parts.push(format!("↑{ahead}"));
    }
    if behind > 0 {
        parts.push(format!("↓{behind}"));
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// The stages of an action, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage {
    Commit,
    Push,
    Open,
    Update,
    Pull,
    Merge,
}

impl Stage {
    fn doing(self) -> &'static str {
        match self {
            Self::Commit => "Committing…",
            Self::Push => "Pushing…",
            Self::Open => "Opening pull request…",
            Self::Update => "Updating branch…",
            Self::Pull => "Pulling…",
            Self::Merge => "Merging…",
        }
    }

    /// What the conversation says while it runs.
    pub(crate) fn verb(self) -> &'static str {
        self.doing().trim_end_matches('…')
    }

    /// What the conversation says when it stopped here.
    pub(crate) fn failed(self) -> &'static str {
        match self {
            Self::Commit => "Commit failed",
            Self::Push => "Push failed",
            Self::Open => "Opening the pull request failed",
            Self::Update => "Update failed",
            Self::Pull => "Pull failed",
            Self::Merge => "Merge failed",
        }
    }

    fn to_come(self) -> &'static str {
        match self {
            Self::Commit => "Commit",
            Self::Push => "Push",
            Self::Open => "Open pull request",
            Self::Update => "Update branch on GitHub",
            Self::Pull => "Pull",
            Self::Merge => "Merge",
        }
    }
}

/// What `action` does, stage by stage.
fn stages(action: WireGitAction) -> &'static [Stage] {
    match action {
        WireGitAction::Commit => &[Stage::Commit],
        WireGitAction::CommitAndPush => &[Stage::Commit, Stage::Push],
        WireGitAction::Push => &[Stage::Push],
        WireGitAction::Pull => &[Stage::Pull],
        WireGitAction::OpenPullRequest => &[Stage::Open],
        WireGitAction::PushAndOpenPullRequest => &[Stage::Push, Stage::Open],
        WireGitAction::CommitPushAndOpenPullRequest => &[Stage::Commit, Stage::Push, Stage::Open],
        WireGitAction::UpdateBranch | WireGitAction::UpdateBranchByMerge => {
            &[Stage::Update, Stage::Pull]
        }
        WireGitAction::SquashAndMerge
        | WireGitAction::MergeCommit
        | WireGitAction::RebaseAndMerge => &[Stage::Merge],
    }
}

/// The stage a done step finished, if any.
fn stage_of(step: &WireGitStep) -> Option<Stage> {
    match step {
        WireGitStep::BranchCreated { .. } => None,
        WireGitStep::Committed { .. } => Some(Stage::Commit),
        WireGitStep::Pushed { .. } => Some(Stage::Push),
        WireGitStep::Pulled { .. } => Some(Stage::Pull),
        WireGitStep::PullRequestOpened { .. } | WireGitStep::PullRequestFound { .. } => {
            Some(Stage::Open)
        }
        WireGitStep::BranchUpdated { .. } => Some(Stage::Update),
        WireGitStep::PullRequestMerged { .. } => Some(Stage::Merge),
    }
}

/// The stages of `run` still to do, the first of them being done now.
fn remaining(run: &WireGitRun) -> &'static [Stage] {
    let all = stages(run.action);
    let done = run
        .steps
        .iter()
        .filter_map(stage_of)
        .filter_map(|stage| all.iter().position(|s| *s == stage))
        .max()
        .map_or(0, |last| last + 1);
    all.get(done..).unwrap_or_default()
}

/// The stage `run` is at: the one running, or the one it stopped at.
pub(crate) fn stage_under_way(run: &WireGitRun) -> Option<Stage> {
    remaining(run).first().copied()
}

/// What the button says while `run` runs.
fn running_label(run: &WireGitRun) -> &'static str {
    remaining(run)
        .first()
        .map_or("Finishing…", |stage| stage.doing())
}

/// What a step that is done says.
pub fn step_text(step: &WireGitStep) -> String {
    match step {
        WireGitStep::BranchCreated { branch } => format!("Moved to {branch}"),
        WireGitStep::Committed { sha, subject } => format!("Committed {sha} · {subject}"),
        WireGitStep::Pushed { remote, branch } => format!("Pushed to {remote}/{branch}"),
        WireGitStep::Pulled { commits } => format!("Pulled {commits} commits"),
        WireGitStep::PullRequestOpened { number, .. } => format!("Opened pull request #{number}"),
        WireGitStep::PullRequestFound { number, .. } => {
            format!("Pull request #{number} was already open")
        }
        WireGitStep::BranchUpdated { number, method } => match method {
            WireUpdateMethod::Rebase => format!("GitHub rebased #{number} onto its base"),
            WireUpdateMethod::Merge => format!("GitHub merged the base into #{number}"),
        },
        WireGitStep::PullRequestMerged { number, method } => match method {
            WireMergeMethod::Squash => format!("Squashed and merged #{number}"),
            WireMergeMethod::Merge => format!("Merged #{number}"),
            WireMergeMethod::Rebase => format!("Rebased and merged #{number}"),
        },
    }
}

/// What a running action has done, is doing and has still to do, one
/// line a step.
fn progress(run: &WireGitRun) -> Vec<ProgressLine> {
    let done = run.steps.iter().map(|step| ProgressLine {
        text: step_text(step),
        state: StepState::Done,
    });
    let rest = remaining(run).iter().enumerate().map(|(i, stage)| {
        if i == 0 {
            ProgressLine {
                text: stage.doing().to_owned(),
                state: StepState::Doing,
            }
        } else {
            ProgressLine {
                text: stage.to_come().to_owned(),
                state: StepState::ToCome,
            }
        }
    });
    done.chain(rest).collect()
}

#[cfg(test)]
mod tests {
    use oneiric_protocol::git::{WireChangeKind, WireChangedFile, WireUpstream};

    use super::*;

    fn repo(files: usize, upstream: Option<(u32, u32)>, has_remote: bool) -> WireGitStatus {
        WireGitStatus::Repository(WireRepoStatus {
            branch: Some("eng-412".into()),
            upstream: upstream.map(|(ahead, behind)| WireUpstream {
                name: "origin/eng-412".into(),
                ahead,
                behind,
                gone: false,
            }),
            files: (0..files)
                .map(|i| WireChangedFile {
                    path: format!("f{i}"),
                    from: None,
                    kind: WireChangeKind::Modified,
                    added: None,
                    removed: None,
                })
                .collect(),
            omitted: 0,
            default_branch: Some("main".into()),
            has_remote,
        })
    }

    fn bar(status: WireGitStatus) -> GitBar {
        git_bar(
            Some(&status),
            &WireThreadStatus::Idle,
            None,
            OnGithub::default(),
        )
        .unwrap()
    }

    /// Board 2: one button, always the next step.
    #[test]
    fn the_button_is_the_next_step() {
        let next = |status| {
            let bar = bar(status);
            (bar.label, bar.summary)
        };
        assert_eq!(
            next(repo(4, Some((0, 0)), true)),
            ("Commit & push".into(), Some("4 changed".into()))
        );
        assert_eq!(
            next(repo(4, None, false)),
            ("Commit".into(), Some("4 changed".into()))
        );
        assert_eq!(
            next(repo(0, Some((2, 0)), true)),
            ("Push".into(), Some("↑2".into()))
        );
        assert_eq!(
            next(repo(0, Some((0, 1)), true)),
            ("Pull".into(), Some("↓1".into()))
        );
        assert_eq!(
            next(repo(0, None, true)),
            ("Push".into(), None),
            "publish the branch"
        );
        assert_eq!(
            next(repo(0, Some((0, 0)), true)),
            ("Up to date".into(), None)
        );
        assert_eq!(bar(repo(0, Some((0, 0)), true)).next, None);
    }

    /// Board 2's rows with a pull request open: changes are committed and
    /// pushed to it, commits pushed; its number shows beside the branch.
    #[test]
    fn with_a_pull_request_open_the_button_updates_it() {
        use oneiric_protocol::github::{WireChecks, WirePullRequestState, WireReviewDecision};
        let open = pull_request::fixture(31, WirePullRequestState::Open, None, None);
        let with_pull = |status: WireGitStatus, pull: &WirePullRequest| {
            git_bar(
                Some(&status),
                &WireThreadStatus::Idle,
                None,
                OnGithub {
                    ready: false,
                    pull: Some(pull),
                },
            )
            .unwrap()
        };
        let changes = with_pull(repo(4, Some((0, 0)), true), &open);
        assert_eq!(changes.label, "Commit & push");
        assert_eq!(
            changes.pull_request.map(|(label, tip)| (label.label, tip)),
            Some((
                "#31".into(),
                "Pull request #31 (open) into main: PR 31".into()
            ))
        );
        assert_eq!(with_pull(repo(0, Some((2, 0)), true), &open).label, "Push");
        // Ready to merge: the number gets its check.
        let ready = pull_request::fixture(
            31,
            WirePullRequestState::Open,
            Some(WireChecks::Passing),
            Some(WireReviewDecision::Approved),
        );
        let up_to_date = with_pull(repo(0, Some((0, 0)), true), &ready);
        assert_eq!(up_to_date.label, UP_TO_DATE_LABEL);
        assert_eq!(up_to_date.pull_request.unwrap().0.label, "#31 ✓");
        assert_eq!(bar(repo(0, Some((0, 0)), true)).pull_request, None);
    }

    fn on_github(status: WireGitStatus, pull: Option<&WirePullRequest>) -> GitBar {
        git_bar(
            Some(&status),
            &WireThreadStatus::Idle,
            None,
            OnGithub { ready: true, pull },
        )
        .unwrap()
    }

    fn open_pull(
        checks: Option<oneiric_protocol::github::WireChecks>,
        review: Option<oneiric_protocol::github::WireReviewDecision>,
        merge_state: Option<WireMergeState>,
    ) -> WirePullRequest {
        let mut pull = pull_request::fixture(131, WirePullRequestState::Open, checks, review);
        pull.merge_state = merge_state;
        pull
    }

    /// Board 2's rows on a branch that goes to GitHub, with `gh` signed in.
    #[test]
    fn on_github_the_button_opens_updates_and_merges_the_pull_request() {
        let label = |bar: GitBar| bar.label;
        // No pull request yet.
        assert_eq!(
            label(on_github(repo(4, Some((0, 0)), true), None)),
            "Commit, push & open PR"
        );
        assert_eq!(
            label(on_github(repo(0, Some((2, 0)), true), None)),
            "Push & open PR"
        );
        assert_eq!(
            label(on_github(repo(0, None, true), None)),
            "Push & open PR"
        );
        assert_eq!(
            label(on_github(repo(0, Some((0, 0)), true), None)),
            "Open pull request"
        );
        // One open: changes and commits go to it.
        let open = open_pull(None, None, Some(WireMergeState::Blocked));
        assert_eq!(
            label(on_github(repo(4, Some((0, 0)), true), Some(&open))),
            "Commit & push"
        );
        assert_eq!(
            label(on_github(repo(0, Some((2, 0)), true), Some(&open))),
            "Push"
        );
        assert_eq!(
            label(on_github(repo(0, Some((0, 0)), true), Some(&open))),
            UP_TO_DATE_LABEL,
            "blocked: nothing for the button to do"
        );
        // Behind its base, as GitHub says.
        let behind = open_pull(None, None, Some(WireMergeState::Behind));
        let bar = on_github(repo(0, Some((0, 0)), true), Some(&behind));
        assert_eq!(bar.label, "Update branch");
        assert!(
            bar.menu
                .iter()
                .any(|item| item.choice == GitChoice::UpdateBranchByMerge
                    && item.label == "Merge main in instead"
                    && item.enabled)
        );
        // Approved with green checks: the primary button merges.
        let ready = open_pull(
            Some(oneiric_protocol::github::WireChecks::Passing),
            Some(oneiric_protocol::github::WireReviewDecision::Approved),
            Some(WireMergeState::Clean),
        );
        let bar = on_github(repo(0, Some((0, 0)), true), Some(&ready));
        assert_eq!(bar.label, "Squash and merge");
        assert!(bar.primary);
        let merges: Vec<&str> = bar
            .menu
            .iter()
            .filter(|item| item.enabled)
            .map(|item| item.label.as_str())
            .collect();
        assert!(merges.contains(&"Merge commit") && merges.contains(&"Rebase and merge"));
        // The default branch gets no pull request of its own.
        let mut main = repo(0, Some((2, 0)), true);
        if let WireGitStatus::Repository(repo) = &mut main {
            repo.branch = Some("main".into());
        }
        assert_eq!(label(on_github(main, None)), "Push");
    }

    /// A draft pull request can be updated, not merged.
    #[test]
    fn a_draft_pull_request_is_not_offered_for_merging() {
        let mut draft = open_pull(None, None, Some(WireMergeState::Draft));
        draft.state = WirePullRequestState::Draft;
        let bar = on_github(repo(0, Some((0, 0)), true), Some(&draft));
        let enabled = |choice| {
            bar.menu
                .iter()
                .find(|item| item.choice == choice)
                .is_some_and(|item| item.enabled)
        };
        assert!(enabled(GitChoice::UpdateBranch));
        assert!(!enabled(GitChoice::SquashAndMerge));
        assert!(!enabled(GitChoice::OpenPullRequest), "one is open");
    }

    /// Board 2's chain: what is done, what runs now, what is to come.
    #[test]
    fn a_chain_shows_its_steps_done_doing_and_to_come() {
        let run = WireGitRun {
            action: WireGitAction::CommitPushAndOpenPullRequest,
            started_at_ms: 0,
            steps: vec![WireGitStep::Committed {
                sha: "e52aa13".into(),
                subject: "Rate-limit".into(),
            }],
            outcome: WireGitRunState::Running,
        };
        let status = repo(0, Some((1, 0)), true);
        let bar = git_bar(
            Some(&status),
            &WireThreadStatus::Idle,
            Some(&run),
            OnGithub::default(),
        )
        .unwrap();
        assert_eq!(bar.label, "Pushing…");
        let lines: Vec<(&str, StepState)> = bar
            .progress
            .iter()
            .map(|line| (line.text.as_str(), line.state))
            .collect();
        assert_eq!(
            lines,
            [
                ("Committed e52aa13 · Rate-limit", StepState::Done),
                ("Pushing…", StepState::Doing),
                ("Open pull request", StepState::ToCome),
            ]
        );
        assert_eq!(
            step_text(&WireGitStep::BranchUpdated {
                number: 42,
                method: WireUpdateMethod::Rebase
            }),
            "GitHub rebased #42 onto its base"
        );
        assert_eq!(
            step_text(&WireGitStep::PullRequestFound {
                number: 7,
                url: String::new()
            }),
            "Pull request #7 was already open"
        );
    }

    #[test]
    fn the_menu_offers_what_can_run() {
        let menu: Vec<(GitChoice, bool)> = bar(repo(0, Some((2, 0)), true))
            .menu
            .into_iter()
            .map(|item| (item.choice, item.enabled))
            .collect();
        assert_eq!(
            menu,
            [
                (GitChoice::Commit, false),
                (GitChoice::CommitAndPush, false),
                (GitChoice::CommitWithMessage, false),
                (GitChoice::Push, true),
                (GitChoice::Pull, true),
            ],
            "no GitHub steps without a branch on GitHub and gh signed in"
        );
    }

    #[test]
    fn a_turn_or_an_action_running_keeps_the_button_waiting() {
        let status = repo(4, Some((0, 0)), true);
        let in_turn = git_bar(
            Some(&status),
            &WireThreadStatus::Running,
            None,
            OnGithub::default(),
        )
        .unwrap();
        assert_eq!(in_turn.busy.as_deref(), Some(TURN_RUNNING_LABEL));
        assert!(in_turn.menu.iter().all(|item| !item.enabled));
        let run = WireGitRun {
            action: WireGitAction::CommitAndPush,
            started_at_ms: 0,
            steps: vec![WireGitStep::Committed {
                sha: "abc1234".into(),
                subject: "Add x".into(),
            }],
            outcome: WireGitRunState::Running,
        };
        let running = git_bar(
            Some(&status),
            &WireThreadStatus::Idle,
            Some(&run),
            OnGithub::default(),
        )
        .unwrap();
        assert_eq!(running.label, "Pushing…");
        assert_eq!(
            running.progress,
            [
                ProgressLine {
                    text: "Committed abc1234 · Add x".into(),
                    state: StepState::Done,
                },
                ProgressLine {
                    text: "Pushing…".into(),
                    state: StepState::Doing,
                },
            ]
        );
        assert!(running.busy.is_some());
    }

    #[test]
    fn the_last_failure_is_shown_until_the_next_action() {
        let run = WireGitRun {
            action: WireGitAction::Push,
            started_at_ms: 0,
            steps: Vec::new(),
            outcome: WireGitRunState::Failed {
                message: "rejected".into(),
            },
        };
        let status = repo(0, Some((1, 0)), true);
        let bar = git_bar(
            Some(&status),
            &WireThreadStatus::Idle,
            Some(&run),
            OnGithub::default(),
        )
        .unwrap();
        assert_eq!(bar.failure.as_deref(), Some("rejected"));
        assert_eq!(bar.label, "Push", "the button is ready again");
    }

    #[test]
    fn committing_on_the_default_branch_in_the_projects_folder_asks_first() {
        let mut status = repo(1, None, true);
        if let WireGitStatus::Repository(repo) = &mut status {
            repo.branch = Some("main".into());
        }
        assert_eq!(
            guards(GitChoice::Commit, Some(&status), false),
            Some("main".into())
        );
        assert_eq!(
            guards(GitChoice::Commit, Some(&status), true),
            None,
            "a worktree's own"
        );
        assert_eq!(guards(GitChoice::Push, Some(&status), false), None);
        assert_eq!(
            guards(GitChoice::Commit, Some(&repo(1, None, true)), false),
            None
        );
    }

    #[test]
    fn no_repository_has_no_git_button() {
        assert_eq!(
            git_bar(
                Some(&WireGitStatus::NotARepository),
                &WireThreadStatus::Idle,
                None,
                OnGithub::default()
            ),
            None
        );
        assert_eq!(
            git_bar(None, &WireThreadStatus::Idle, None, OnGithub::default()),
            None
        );
    }
}
