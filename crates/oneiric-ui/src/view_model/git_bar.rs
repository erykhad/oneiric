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
//! Board 2's labels that only need data follow the pull request: with one
//! open, changes are "Commit & push" (the pull request updates) and
//! commits are "Push". Those that open, update or merge one ("Commit, push
//! & open PR", "Update branch", "Squash and merge") come with the slices
//! that add those actions; until then a branch with no pull request reads
//! the same as one with.

use oneiric_protocol::WireThreadStatus;
use oneiric_protocol::git::{
    WireGitAction, WireGitRun, WireGitRunState, WireGitStatus, WireGitStep, WireRepoStatus,
};
use oneiric_protocol::github::WirePullRequest;

use crate::view_model::pull_request::{self, PullRequestLabel};

/// What the user can ask the git button for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitChoice {
    Commit,
    CommitAndPush,
    /// Commit with a message the user writes (the drafted one to start).
    CommitWithMessage,
    Push,
    Pull,
}

impl GitChoice {
    pub fn label(self) -> &'static str {
        match self {
            Self::Commit => "Commit",
            Self::CommitAndPush => "Commit & push",
            Self::CommitWithMessage => "Commit with message…",
            Self::Push => "Push",
            Self::Pull => "Pull",
        }
    }

    /// Whether it commits, so the default-branch guard applies.
    pub fn commits(self) -> bool {
        matches!(
            self,
            Self::Commit | Self::CommitAndPush | Self::CommitWithMessage
        )
    }

    /// The action it runs (a message is written first for
    /// [`GitChoice::CommitWithMessage`]).
    pub fn action(self) -> WireGitAction {
        match self {
            Self::Commit | Self::CommitWithMessage => WireGitAction::Commit,
            Self::CommitAndPush => WireGitAction::CommitAndPush,
            Self::Push => WireGitAction::Push,
            Self::Pull => WireGitAction::Pull,
        }
    }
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
    pub menu: Vec<(GitChoice, bool)>,
    /// While an action runs: what it has done, and what it is doing.
    pub progress: Vec<String>,
    /// Why the last action stopped, if it did.
    pub failure: Option<String>,
}

/// The label of the button with nothing to do.
pub const UP_TO_DATE_LABEL: &str = "Up to date";
/// Why the button waits while a turn runs.
pub const TURN_RUNNING_LABEL: &str = "Git waits until the turn ends";

/// The branch row for a thread whose folder stands as `status` says, in
/// the state `thread_status` says, running or having run `run`, whose
/// branch has `pull` as its pull request. `None` unless the folder is in a
/// repository.
pub fn git_bar(
    status: Option<&WireGitStatus>,
    thread_status: &WireThreadStatus,
    run: Option<&WireGitRun>,
    pull: Option<&WirePullRequest>,
) -> Option<GitBar> {
    let Some(WireGitStatus::Repository(repo)) = status else {
        return None;
    };
    let changed = repo.files.len() + usize::try_from(repo.omitted).unwrap_or(usize::MAX);
    let upstream = repo.upstream.as_ref().filter(|upstream| !upstream.gone);
    let ahead = upstream.map_or(0, |upstream| upstream.ahead);
    let behind = upstream.map_or(0, |upstream| upstream.behind);
    // A branch with no upstream can be published, unless it is the
    // default branch, which is pushed only where it is tracked.
    let unpublished =
        upstream.is_none() && repo.branch.is_some() && repo.branch != repo.default_branch;
    let can_push = repo.has_remote && repo.branch.is_some() && (ahead > 0 || unpublished);
    let next = if changed > 0 {
        Some(if repo.has_remote {
            GitChoice::CommitAndPush
        } else {
            GitChoice::Commit
        })
    } else if behind > 0 {
        Some(GitChoice::Pull)
    } else if can_push {
        Some(GitChoice::Push)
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
    let menu = vec![
        (GitChoice::Commit, free && changed > 0),
        (
            GitChoice::CommitAndPush,
            free && changed > 0 && repo.has_remote,
        ),
        (GitChoice::CommitWithMessage, free && changed > 0),
        (GitChoice::Push, free && can_push),
        (GitChoice::Pull, free && upstream.is_some()),
    ];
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

/// What the button says while `run` runs.
fn running_label(run: &WireGitRun) -> &'static str {
    let committed = run
        .steps
        .iter()
        .any(|step| matches!(step, WireGitStep::Committed { .. }));
    match run.action {
        WireGitAction::Pull => "Pulling…",
        WireGitAction::Push => "Pushing…",
        WireGitAction::CommitAndPush if committed => "Pushing…",
        WireGitAction::Commit | WireGitAction::CommitAndPush => "Committing…",
    }
}

/// What a running action has done, one line a step.
fn progress(run: &WireGitRun) -> Vec<String> {
    run.steps
        .iter()
        .map(|step| match step {
            WireGitStep::BranchCreated { branch } => format!("Moved to {branch}"),
            WireGitStep::Committed { sha, subject } => format!("Committed {sha} · {subject}"),
            WireGitStep::Pushed { remote, branch } => format!("Pushed to {remote}/{branch}"),
            WireGitStep::Pulled { commits } => format!("Pulled {commits} commits"),
        })
        .collect()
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
        git_bar(Some(&status), &WireThreadStatus::Idle, None, None).unwrap()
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
            git_bar(Some(&status), &WireThreadStatus::Idle, None, Some(pull)).unwrap()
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

    #[test]
    fn the_menu_offers_what_can_run() {
        let menu = bar(repo(0, Some((2, 0)), true)).menu;
        assert_eq!(
            menu,
            [
                (GitChoice::Commit, false),
                (GitChoice::CommitAndPush, false),
                (GitChoice::CommitWithMessage, false),
                (GitChoice::Push, true),
                (GitChoice::Pull, true),
            ]
        );
    }

    #[test]
    fn a_turn_or_an_action_running_keeps_the_button_waiting() {
        let status = repo(4, Some((0, 0)), true);
        let in_turn = git_bar(Some(&status), &WireThreadStatus::Running, None, None).unwrap();
        assert_eq!(in_turn.busy.as_deref(), Some(TURN_RUNNING_LABEL));
        assert!(in_turn.menu.iter().all(|(_, can)| !can));
        let run = WireGitRun {
            action: WireGitAction::CommitAndPush,
            started_at_ms: 0,
            steps: vec![WireGitStep::Committed {
                sha: "abc1234".into(),
                subject: "Add x".into(),
            }],
            outcome: WireGitRunState::Running,
        };
        let running = git_bar(Some(&status), &WireThreadStatus::Idle, Some(&run), None).unwrap();
        assert_eq!(running.label, "Pushing…");
        assert_eq!(running.progress, ["Committed abc1234 · Add x"]);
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
        let bar = git_bar(Some(&status), &WireThreadStatus::Idle, Some(&run), None).unwrap();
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
                None
            ),
            None
        );
        assert_eq!(git_bar(None, &WireThreadStatus::Idle, None, None), None);
    }
}
