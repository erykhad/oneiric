//! The foot of the Changes tab (ADR 0017), as the design canvas's board 0
//! ("Changes and commit panel") and Zed's git panel draw it: under the
//! files, the branch row, whose button syncs the branch with its remote
//! (↑2 Push, ↓1 Pull); then the commit box, whose button commits every
//! change with the message typed (or a drafted one); then the commit
//! checked out.
//!
//! The daemon says how the thread's folder stands (its git status) and
//! what git action the thread runs or ran last (its row); this lays the
//! foot out: what each button says and whether it can run, what each menu
//! offers, what a running action has done, and why the last one stopped.

use oneiric_protocol::WireThreadStatus;
use oneiric_protocol::git::{
    WireGitAction, WireGitRun, WireGitRunState, WireGitStatus, WireGitStep, WireRepoStatus,
};

use super::changes::DETACHED_LABEL;

/// What the user can ask git for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitChoice {
    Commit,
    CommitAndPush,
    Push,
    Pull,
}

impl GitChoice {
    pub fn label(self) -> &'static str {
        match self {
            Self::Commit => "Commit",
            Self::CommitAndPush => "Commit & push",
            Self::Push => "Push",
            Self::Pull => "Pull",
        }
    }

    /// Whether it commits, so it takes the box's message and the
    /// default-branch guard applies.
    pub fn commits(self) -> bool {
        matches!(self, Self::Commit | Self::CommitAndPush)
    }

    pub fn action(self) -> WireGitAction {
        match self {
            Self::Commit => WireGitAction::Commit,
            Self::CommitAndPush => WireGitAction::CommitAndPush,
            Self::Push => WireGitAction::Push,
            Self::Pull => WireGitAction::Pull,
        }
    }
}

/// Which way commits go, for a count's arrow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncArrow {
    Up,
    Down,
}

/// The icon a sync button leads with, in place of counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncIcon {
    /// Publishing a branch the remote does not have.
    Publish,
    /// A push or pull running.
    Busy,
}

/// The branch row's button, as Zed's remote button: "↑2 Push", "↓1 ↑2
/// Pull", "Publish", "Pushing…" or "Up to date".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncButton {
    pub label: String,
    /// The commits behind and ahead, each an arrow and a count, before
    /// the label.
    pub counts: Vec<(SyncArrow, u32)>,
    pub icon: Option<SyncIcon>,
    /// What a click runs; `None` dims it.
    pub next: Option<GitChoice>,
}

/// The commit box's button.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitButton {
    /// "Commit", or "Committing…" while a commit runs.
    pub label: String,
    pub enabled: bool,
    /// What it does, or why it cannot now.
    pub tooltip: String,
}

/// The commit checked out, the panel's last row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastCommit {
    pub subject: String,
    /// Its abbreviated hash, for the row's tooltip.
    pub sha: String,
}

/// The foot of the Changes tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitBar {
    pub branch: String,
    /// What the branch tracks, for its tooltip ("Tracking origin/main").
    pub upstream: Option<String>,
    pub sync: SyncButton,
    /// The sync button's menu: each step, with whether it can run now.
    pub sync_menu: Vec<(GitChoice, bool)>,
    pub commit: CommitButton,
    /// The commit button's menu.
    pub commit_menu: Vec<(GitChoice, bool)>,
    /// Why nothing can run now (a turn or a git action runs).
    pub busy: Option<String>,
    /// While an action runs: what it has done.
    pub progress: Vec<String>,
    /// Why the last action stopped, if it did.
    pub failure: Option<String>,
    pub last_commit: Option<LastCommit>,
}

/// The sync button with nothing to do.
pub const UP_TO_DATE_LABEL: &str = "Up to date";
/// Why git waits while a turn runs.
pub const TURN_RUNNING_LABEL: &str = "Git waits until the turn ends";
/// What the commit button does.
pub const COMMIT_TOOLTIP: &str =
    "Commit every change, new files too. With no message, one is drafted.";
/// Why the commit button is dimmed in a clean folder.
pub const NOTHING_TO_COMMIT_LABEL: &str = "No changes to commit";

/// The foot for a thread whose folder stands as `status` says, in the
/// state `thread_status` says, running or having run `run`. `None` unless
/// the folder is in a repository.
pub fn git_bar(
    status: Option<&WireGitStatus>,
    thread_status: &WireThreadStatus,
    run: Option<&WireGitRun>,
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
    let can_commit = free && changed > 0;
    Some(GitBar {
        branch: repo
            .branch
            .clone()
            .unwrap_or_else(|| DETACHED_LABEL.to_owned()),
        upstream: repo.upstream.as_ref().map(|upstream| {
            if upstream.gone {
                format!("{} is gone", upstream.name)
            } else {
                format!("Tracking {}", upstream.name)
            }
        }),
        sync: sync_button(running, free, behind, ahead, can_push),
        sync_menu: vec![
            (GitChoice::Pull, free && upstream.is_some()),
            (GitChoice::Push, free && can_push),
        ],
        commit: CommitButton {
            label: match running {
                Some(run) if committing(run) => "Committing…".to_owned(),
                _ => GitChoice::Commit.label().to_owned(),
            },
            enabled: can_commit,
            tooltip: match &busy {
                Some(busy) => busy.clone(),
                None if changed == 0 => NOTHING_TO_COMMIT_LABEL.to_owned(),
                None => COMMIT_TOOLTIP.to_owned(),
            },
        },
        commit_menu: vec![
            (GitChoice::Commit, can_commit),
            (GitChoice::CommitAndPush, can_commit && repo.has_remote),
        ],
        busy,
        progress: running.map(progress).unwrap_or_default(),
        failure: run.and_then(|run| match &run.outcome {
            WireGitRunState::Failed { message } => Some(message.clone()),
            _ => None,
        }),
        last_commit: repo.last_commit.as_ref().map(|commit| LastCommit {
            subject: commit.subject.clone(),
            sha: commit.sha.clone(),
        }),
    })
}

/// The branch row's button: what a running push or pull is doing, else
/// the step that brings the branch level with its remote.
fn sync_button(
    running: Option<&WireGitRun>,
    free: bool,
    behind: u32,
    ahead: u32,
    can_push: bool,
) -> SyncButton {
    let button = |label: &str, counts, icon, next| SyncButton {
        label: label.to_owned(),
        counts,
        icon,
        next,
    };
    if let Some(run) = running.filter(|run| !committing(run)) {
        let label = match run.action {
            WireGitAction::Pull => "Pulling…",
            _ => "Pushing…",
        };
        return button(label, Vec::new(), Some(SyncIcon::Busy), None);
    }
    let next = |choice| free.then_some(choice);
    if behind > 0 {
        let mut counts = vec![(SyncArrow::Down, behind)];
        if ahead > 0 {
            counts.push((SyncArrow::Up, ahead));
        }
        button("Pull", counts, None, next(GitChoice::Pull))
    } else if can_push && ahead > 0 {
        button(
            "Push",
            vec![(SyncArrow::Up, ahead)],
            None,
            next(GitChoice::Push),
        )
    } else if can_push {
        button(
            "Publish",
            Vec::new(),
            Some(SyncIcon::Publish),
            next(GitChoice::Push),
        )
    } else {
        button(UP_TO_DATE_LABEL, Vec::new(), None, None)
    }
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

/// Whether `run` is in its commit part: a commit until it ends, a commit
/// and push until its commit is made.
fn committing(run: &WireGitRun) -> bool {
    match run.action {
        WireGitAction::Commit => true,
        WireGitAction::CommitAndPush => !run
            .steps
            .iter()
            .any(|step| matches!(step, WireGitStep::Committed { .. })),
        WireGitAction::Push | WireGitAction::Pull => false,
    }
}

/// What the busy buttons say while `run` runs.
fn running_label(run: &WireGitRun) -> &'static str {
    match run.action {
        _ if committing(run) => "Committing…",
        WireGitAction::Pull => "Pulling…",
        WireGitAction::Push | WireGitAction::Commit | WireGitAction::CommitAndPush => "Pushing…",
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
    use oneiric_protocol::git::{WireChangeKind, WireChangedFile, WireCommit, WireUpstream};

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
            last_commit: Some(WireCommit {
                sha: "9f3c2d1".into(),
                subject: "Add tests".into(),
            }),
        })
    }

    fn bar(status: WireGitStatus) -> GitBar {
        git_bar(Some(&status), &WireThreadStatus::Idle, None).unwrap()
    }

    fn sync(status: WireGitStatus) -> (String, Vec<(SyncArrow, u32)>, Option<GitChoice>) {
        let SyncButton {
            label,
            counts,
            next,
            ..
        } = bar(status).sync;
        (label, counts, next)
    }

    /// Board 0: the branch row's button brings the branch level with its
    /// remote, whatever the files are doing.
    #[test]
    fn the_sync_button_is_the_step_to_the_remote() {
        use SyncArrow::{Down, Up};
        assert_eq!(
            sync(repo(4, Some((2, 0)), true)),
            ("Push".into(), vec![(Up, 2)], Some(GitChoice::Push))
        );
        assert_eq!(
            sync(repo(0, Some((2, 1)), true)),
            (
                "Pull".into(),
                vec![(Down, 1), (Up, 2)],
                Some(GitChoice::Pull)
            ),
            "pull first: a push would be refused"
        );
        assert_eq!(
            sync(repo(0, None, true)),
            ("Publish".into(), Vec::new(), Some(GitChoice::Push))
        );
        assert_eq!(bar(repo(0, None, true)).sync.icon, Some(SyncIcon::Publish));
        assert_eq!(
            sync(repo(0, Some((0, 0)), true)),
            (UP_TO_DATE_LABEL.into(), Vec::new(), None)
        );
        assert_eq!(
            sync(repo(0, None, false)),
            (UP_TO_DATE_LABEL.into(), Vec::new(), None),
            "no remote to push to"
        );
    }

    #[test]
    fn the_commit_button_commits_whatever_changed() {
        let changed = bar(repo(4, Some((0, 0)), true));
        assert_eq!(changed.commit.label, "Commit");
        assert!(changed.commit.enabled);
        assert_eq!(changed.commit.tooltip, COMMIT_TOOLTIP);
        assert_eq!(
            changed.commit_menu,
            [(GitChoice::Commit, true), (GitChoice::CommitAndPush, true)]
        );
        let clean = bar(repo(0, Some((0, 0)), true));
        assert!(!clean.commit.enabled);
        assert_eq!(clean.commit.tooltip, NOTHING_TO_COMMIT_LABEL);
        assert_eq!(
            bar(repo(1, None, false)).commit_menu,
            [(GitChoice::Commit, true), (GitChoice::CommitAndPush, false)],
            "nowhere to push"
        );
    }

    #[test]
    fn the_branch_row_names_the_branch_and_what_it_tracks() {
        let bar = bar(repo(0, Some((0, 0)), true));
        assert_eq!(bar.branch, "eng-412");
        assert_eq!(bar.upstream.as_deref(), Some("Tracking origin/eng-412"));
        assert_eq!(
            bar.last_commit,
            Some(LastCommit {
                subject: "Add tests".into(),
                sha: "9f3c2d1".into(),
            })
        );
        let mut gone = repo(0, Some((0, 0)), true);
        let mut detached = repo(0, None, true);
        if let (WireGitStatus::Repository(gone), WireGitStatus::Repository(detached)) =
            (&mut gone, &mut detached)
        {
            if let Some(upstream) = &mut gone.upstream {
                upstream.gone = true;
            }
            detached.branch = None;
        }
        assert_eq!(
            super::git_bar(Some(&gone), &WireThreadStatus::Idle, None)
                .unwrap()
                .upstream
                .as_deref(),
            Some("origin/eng-412 is gone")
        );
        assert_eq!(
            super::git_bar(Some(&detached), &WireThreadStatus::Idle, None)
                .unwrap()
                .branch,
            DETACHED_LABEL
        );
    }

    #[test]
    fn a_turn_or_an_action_running_keeps_both_buttons_waiting() {
        let status = repo(4, Some((1, 0)), true);
        let in_turn = git_bar(Some(&status), &WireThreadStatus::Running, None).unwrap();
        assert_eq!(in_turn.busy.as_deref(), Some(TURN_RUNNING_LABEL));
        assert_eq!(in_turn.sync.next, None);
        assert!(!in_turn.commit.enabled);
        assert_eq!(in_turn.commit.tooltip, TURN_RUNNING_LABEL);
        assert!(
            in_turn
                .sync_menu
                .iter()
                .chain(&in_turn.commit_menu)
                .all(|(_, can)| !can)
        );

        let mut run = WireGitRun {
            action: WireGitAction::CommitAndPush,
            started_at_ms: 0,
            steps: Vec::new(),
            outcome: WireGitRunState::Running,
        };
        let committing = git_bar(Some(&status), &WireThreadStatus::Idle, Some(&run)).unwrap();
        assert_eq!(committing.commit.label, "Committing…");
        assert_eq!(committing.sync.label, "Push", "not pushing yet");
        assert_eq!(committing.sync.next, None);

        run.steps.push(WireGitStep::Committed {
            sha: "abc1234".into(),
            subject: "Add x".into(),
        });
        let pushing = git_bar(Some(&status), &WireThreadStatus::Idle, Some(&run)).unwrap();
        assert_eq!(pushing.commit.label, "Commit");
        assert_eq!(pushing.sync.label, "Pushing…");
        assert_eq!(pushing.sync.icon, Some(SyncIcon::Busy));
        assert_eq!(pushing.progress, ["Committed abc1234 · Add x"]);
        assert_eq!(pushing.busy.as_deref(), Some("Pushing…"));
    }

    #[test]
    fn a_plain_commit_never_says_it_pushes() {
        let status = repo(4, Some((1, 0)), true);
        let run = WireGitRun {
            action: WireGitAction::Commit,
            started_at_ms: 0,
            steps: vec![WireGitStep::Committed {
                sha: "abc1234".into(),
                subject: "Add x".into(),
            }],
            outcome: WireGitRunState::Running,
        };
        let bar = git_bar(Some(&status), &WireThreadStatus::Idle, Some(&run)).unwrap();
        assert_eq!(bar.commit.label, "Committing…");
        assert_eq!(bar.busy.as_deref(), Some("Committing…"));
        assert_eq!(bar.sync.label, "Push");
        assert_eq!(bar.sync.icon, None);
        assert_eq!(bar.sync.next, None, "waits for the commit");
    }

    #[test]
    fn a_branch_with_nowhere_to_push_is_up_to_date() {
        let mut detached = repo(0, None, true);
        let mut default = repo(0, None, true);
        let mut gone = repo(0, Some((3, 0)), true);
        if let (
            WireGitStatus::Repository(detached),
            WireGitStatus::Repository(default),
            WireGitStatus::Repository(gone),
        ) = (&mut detached, &mut default, &mut gone)
        {
            detached.branch = None;
            default.branch = Some("main".into());
            if let Some(upstream) = &mut gone.upstream {
                upstream.gone = true;
            }
        }
        assert_eq!(
            sync(detached),
            (UP_TO_DATE_LABEL.into(), Vec::new(), None),
            "a detached head"
        );
        assert_eq!(
            sync(default),
            (UP_TO_DATE_LABEL.into(), Vec::new(), None),
            "the default branch, tracked nowhere"
        );
        assert_eq!(
            sync(gone),
            ("Publish".into(), Vec::new(), Some(GitChoice::Push)),
            "its upstream was deleted: publish it again"
        );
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
        let bar = git_bar(Some(&status), &WireThreadStatus::Idle, Some(&run)).unwrap();
        assert_eq!(bar.failure.as_deref(), Some("rejected"));
        assert_eq!(bar.sync.next, Some(GitChoice::Push), "ready again");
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
    fn no_repository_has_no_git_bar() {
        assert_eq!(
            git_bar(
                Some(&WireGitStatus::NotARepository),
                &WireThreadStatus::Idle,
                None
            ),
            None
        );
        assert_eq!(git_bar(None, &WireThreadStatus::Idle, None), None);
    }
}
