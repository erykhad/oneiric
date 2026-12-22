//! The foot of the Changes tab (ADR 0017), as Zed's git panel draws it:
//! under the files, the branch row with Zed's remote button (Fetch, ↑2
//! Push, ↓1 Pull, Publish; Fetch, Pull and Push in its menu); then the
//! commit editor, whose split button commits what is staged ("Commit"),
//! or every tracked change when nothing is ("Commit Tracked"), with the
//! message typed or a drafted one; then the commit checked out, which can
//! be undone (Uncommit).
//!
//! The daemon says how the thread's folder stands (its git status) and
//! what git action the thread runs or ran last (its row); this lays the
//! foot out: what the button says and whether it can run, and what its
//! menu offers. How an action went is the conversation's to show.

use oneiric_protocol::WireThreadStatus;
use oneiric_protocol::git::{
    WireChangeKind, WireGitAction, WireGitRun, WireGitRunState, WireGitStatus, WireGitStep,
    WireRepoStatus, WireStaging,
};

use super::changes::DETACHED_LABEL;

/// What the user can ask git for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitChoice {
    Commit,
    CommitAndPush,
    Push,
    Pull,
    Fetch,
    Uncommit,
}

impl GitChoice {
    pub fn label(self) -> &'static str {
        match self {
            Self::Commit => "Commit",
            Self::CommitAndPush => "Commit & push",
            Self::Push => "Push",
            Self::Pull => "Pull",
            Self::Fetch => "Fetch",
            Self::Uncommit => "Uncommit",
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
            Self::Fetch => WireGitAction::Fetch,
            Self::Uncommit => WireGitAction::Uncommit,
        }
    }
}

/// Which way commits go, for a count's arrow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncArrow {
    Up,
    Down,
}

/// The icon Zed's remote button leads with, in place of counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteIcon {
    Fetch,
    /// Publishing a branch the remote does not have (or no longer has).
    Publish,
    /// A fetch, push or pull running.
    Busy,
}

/// Zed's remote button: "Fetch", "↑2 Push", "↓1 ↑2 Pull", "Publish",
/// "Republish", or what it is doing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteButton {
    pub label: String,
    /// The commits behind and ahead, each an arrow and a count, before
    /// the label.
    pub counts: Vec<(SyncArrow, u32)>,
    pub icon: Option<RemoteIcon>,
    /// What a click runs; `None` dims it.
    pub next: Option<GitChoice>,
}

/// The commit button, as Zed's `render_commit_button`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitButton {
    /// "Commit" with something staged, "Commit Tracked" with nothing
    /// staged, "Committing…" while a commit runs.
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
    /// Whether Uncommit is shown (it has a parent) and can run now.
    pub undo: Option<bool>,
}

/// The foot of the Changes tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitBar {
    pub branch: String,
    /// What the branch tracks, for its tooltip ("Tracking origin/main").
    pub upstream: Option<String>,
    /// Zed's remote button, while there is a remote to sync with.
    pub remote: Option<RemoteButton>,
    /// Its menu, as Zed's: Fetch, Pull, Push, each with whether it can
    /// run now.
    pub remote_menu: Vec<(GitChoice, bool)>,
    pub commit: CommitButton,
    /// The commit button's menu: Commit, Commit & push.
    pub menu: Vec<(GitChoice, bool)>,
    /// Why nothing can run now (a turn or a git action runs): staging
    /// waits too.
    pub busy: Option<String>,
    pub last_commit: Option<LastCommit>,
}

/// Why git waits while a turn runs.
pub const TURN_RUNNING_LABEL: &str = "Git waits until the turn ends";
/// The commit button with something staged, and with nothing staged.
pub const COMMIT_LABEL: &str = "Commit";
pub const COMMIT_TRACKED_LABEL: &str = "Commit Tracked";
/// What the commit button does, with something staged or not.
pub const COMMIT_STAGED_TOOLTIP: &str =
    "Commit the staged changes. With no message, one is drafted.";
pub const COMMIT_TRACKED_TOOLTIP: &str =
    "Commit every change to a tracked file. With no message, one is drafted.";
/// Why the commit button is dimmed with nothing to commit (Zed's words).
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
    let staged = repo
        .files
        .iter()
        .any(|file| file.staging != WireStaging::Unstaged);
    let tracked = repo
        .files
        .iter()
        .any(|file| file.kind != WireChangeKind::Untracked);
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
    let can_commit = free && (staged || tracked);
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
        commit: CommitButton {
            label: match running {
                Some(run) if committing(run) => "Committing…".to_owned(),
                _ if staged => COMMIT_LABEL.to_owned(),
                _ => COMMIT_TRACKED_LABEL.to_owned(),
            },
            enabled: can_commit,
            tooltip: match &busy {
                Some(busy) => busy.clone(),
                None if !staged && !tracked => NOTHING_TO_COMMIT_LABEL.to_owned(),
                None if staged => COMMIT_STAGED_TOOLTIP.to_owned(),
                None => COMMIT_TRACKED_TOOLTIP.to_owned(),
            },
        },
        remote: remote_button(repo, running, free, ahead, behind, can_push),
        remote_menu: vec![
            (GitChoice::Fetch, free && repo.has_remote),
            (GitChoice::Pull, free && upstream.is_some()),
            (GitChoice::Push, free && can_push),
        ],
        menu: vec![
            (GitChoice::Commit, can_commit),
            (GitChoice::CommitAndPush, can_commit && repo.has_remote),
        ],
        last_commit: repo.last_commit.as_ref().map(|commit| LastCommit {
            subject: commit.subject.clone(),
            sha: commit.sha.clone(),
            undo: commit.has_parent.then_some(free),
        }),
        busy,
    })
}

/// Zed's remote button for `repo`: what a running fetch, push or pull is
/// doing, else the step to its remote (Fetch while level with it). `None`
/// with no remote, or no branch to sync.
fn remote_button(
    repo: &WireRepoStatus,
    running: Option<&WireGitRun>,
    free: bool,
    ahead: u32,
    behind: u32,
    can_push: bool,
) -> Option<RemoteButton> {
    if !repo.has_remote || repo.branch.is_none() {
        return None;
    }
    let button = |label: &str, counts, icon, next| RemoteButton {
        label: label.to_owned(),
        counts,
        icon,
        next,
    };
    let busy = |label| Some(button(label, Vec::new(), Some(RemoteIcon::Busy), None));
    match running.map(|run| (run.action, committing(run))) {
        Some((WireGitAction::Fetch, _)) => return busy("Fetching…"),
        Some((WireGitAction::Pull, _)) => return busy("Pulling…"),
        Some((WireGitAction::Push, _)) | Some((WireGitAction::CommitAndPush, false)) => {
            return busy("Pushing…");
        }
        _ => {}
    }
    let next = |choice| free.then_some(choice);
    let gone = repo.upstream.as_ref().is_some_and(|upstream| upstream.gone);
    Some(match &repo.upstream {
        Some(_) if gone && can_push => button(
            "Republish",
            Vec::new(),
            Some(RemoteIcon::Publish),
            next(GitChoice::Push),
        ),
        Some(_) if behind > 0 => {
            let mut counts = vec![(SyncArrow::Down, behind)];
            if ahead > 0 {
                counts.push((SyncArrow::Up, ahead));
            }
            button("Pull", counts, None, next(GitChoice::Pull))
        }
        Some(_) if ahead > 0 => button(
            "Push",
            vec![(SyncArrow::Up, ahead)],
            None,
            next(GitChoice::Push),
        ),
        Some(_) => button(
            "Fetch",
            Vec::new(),
            Some(RemoteIcon::Fetch),
            next(GitChoice::Fetch),
        ),
        None if can_push => button(
            "Publish",
            Vec::new(),
            Some(RemoteIcon::Publish),
            next(GitChoice::Push),
        ),
        None => button(
            "Fetch",
            Vec::new(),
            Some(RemoteIcon::Fetch),
            next(GitChoice::Fetch),
        ),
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

/// Whether `run` is in its commit part: a commit until it ends, a commit
/// and push until its commit is made.
fn committing(run: &WireGitRun) -> bool {
    match run.action {
        WireGitAction::Commit => true,
        WireGitAction::CommitAndPush => !run
            .steps
            .iter()
            .any(|step| matches!(step, WireGitStep::Committed { .. })),
        WireGitAction::Push
        | WireGitAction::Pull
        | WireGitAction::Fetch
        | WireGitAction::Uncommit
        | WireGitAction::UndoTurn { .. } => false,
    }
}

/// What the busy button says, as its tooltip, while `run` runs.
fn running_label(run: &WireGitRun) -> &'static str {
    match run.action {
        _ if committing(run) => "Committing…",
        WireGitAction::Pull => "Pulling…",
        WireGitAction::Fetch => "Fetching…",
        WireGitAction::Uncommit => "Uncommitting…",
        WireGitAction::UndoTurn { .. } => "Undoing…",
        WireGitAction::Push | WireGitAction::Commit | WireGitAction::CommitAndPush => "Pushing…",
    }
}

#[cfg(test)]
mod tests {
    use oneiric_protocol::git::{WireChangedFile, WireCommit, WireUpstream};

    use super::*;

    fn file(path: &str, kind: WireChangeKind, staging: WireStaging) -> WireChangedFile {
        WireChangedFile {
            path: path.into(),
            from: None,
            kind,
            added: None,
            removed: None,
            staging,
        }
    }

    fn repo(files: usize, upstream: Option<(u32, u32)>, has_remote: bool) -> WireGitStatus {
        with_files(
            (0..files)
                .map(|i| {
                    file(
                        &format!("f{i}"),
                        WireChangeKind::Modified,
                        WireStaging::Unstaged,
                    )
                })
                .collect(),
            upstream,
            has_remote,
        )
    }

    fn with_files(
        files: Vec<WireChangedFile>,
        upstream: Option<(u32, u32)>,
        has_remote: bool,
    ) -> WireGitStatus {
        WireGitStatus::Repository(WireRepoStatus {
            branch: Some("eng-412".into()),
            upstream: upstream.map(|(ahead, behind)| WireUpstream {
                name: "origin/eng-412".into(),
                ahead,
                behind,
                gone: false,
            }),
            files,
            omitted: 0,
            default_branch: Some("main".into()),
            has_remote,
            last_commit: Some(WireCommit {
                sha: "9f3c2d1".into(),
                subject: "Add tests".into(),
                has_parent: true,
            }),
            commits: None,
            commits_unavailable: None,
        })
    }

    fn bar(status: WireGitStatus) -> GitBar {
        git_bar(Some(&status), &WireThreadStatus::Idle, None).unwrap()
    }

    fn can(bar: &GitBar, choice: GitChoice) -> bool {
        bar.menu
            .iter()
            .chain(&bar.remote_menu)
            .find(|(item, _)| *item == choice)
            .is_some_and(|(_, can)| *can)
    }

    /// Zed's commit button: "Commit" commits what is staged, "Commit
    /// Tracked" every tracked change while nothing is.
    #[test]
    fn the_commit_button_says_what_it_commits() {
        let tracked = bar(repo(4, Some((0, 0)), true));
        assert_eq!(tracked.commit.label, COMMIT_TRACKED_LABEL);
        assert!(tracked.commit.enabled);
        assert_eq!(tracked.commit.tooltip, COMMIT_TRACKED_TOOLTIP);

        let staged = bar(with_files(
            vec![
                file("a", WireChangeKind::Modified, WireStaging::Partial),
                file("b", WireChangeKind::Untracked, WireStaging::Unstaged),
            ],
            None,
            true,
        ));
        assert_eq!(staged.commit.label, COMMIT_LABEL);
        assert_eq!(staged.commit.tooltip, COMMIT_STAGED_TOOLTIP);

        let new_only = bar(with_files(
            vec![file("b", WireChangeKind::Untracked, WireStaging::Unstaged)],
            None,
            true,
        ));
        assert!(!new_only.commit.enabled, "a new file must be staged first");
        assert_eq!(new_only.commit.tooltip, NOTHING_TO_COMMIT_LABEL);
        assert!(!bar(repo(0, Some((0, 0)), true)).commit.enabled);
    }

    /// A remote button's label, counts and step.
    type Remote = (String, Vec<(SyncArrow, u32)>, Option<GitChoice>);

    fn remote(status: WireGitStatus) -> Option<Remote> {
        bar(status)
            .remote
            .map(|button| (button.label, button.counts, button.next))
    }

    /// Zed's remote button: the step to the remote, Fetch when level.
    #[test]
    fn the_remote_button_is_the_step_to_the_remote() {
        use SyncArrow::{Down, Up};
        assert_eq!(
            remote(repo(4, Some((2, 0)), true)),
            Some(("Push".into(), vec![(Up, 2)], Some(GitChoice::Push)))
        );
        assert_eq!(
            remote(repo(0, Some((2, 1)), true)),
            Some((
                "Pull".into(),
                vec![(Down, 1), (Up, 2)],
                Some(GitChoice::Pull)
            ))
        );
        assert_eq!(
            remote(repo(0, Some((0, 0)), true)),
            Some(("Fetch".into(), Vec::new(), Some(GitChoice::Fetch)))
        );
        assert_eq!(
            remote(repo(0, None, true)),
            Some(("Publish".into(), Vec::new(), Some(GitChoice::Push)))
        );
        assert_eq!(remote(repo(0, None, false)), None, "no remote");
        let mut gone = repo(0, Some((3, 0)), true);
        if let WireGitStatus::Repository(repo) = &mut gone
            && let Some(upstream) = &mut repo.upstream
        {
            upstream.gone = true;
        }
        assert_eq!(
            remote(gone),
            Some(("Republish".into(), Vec::new(), Some(GitChoice::Push)))
        );
        let ahead = bar(repo(1, Some((2, 0)), true));
        assert_eq!(
            ahead.remote_menu,
            [
                (GitChoice::Fetch, true),
                (GitChoice::Pull, true),
                (GitChoice::Push, true),
            ]
        );
        assert_eq!(
            ahead.menu,
            [(GitChoice::Commit, true), (GitChoice::CommitAndPush, true)]
        );
    }

    #[test]
    fn a_running_sync_says_what_it_is_doing() {
        let status = repo(0, Some((1, 0)), true);
        let run = |action| WireGitRun {
            action,
            started_at_ms: 0,
            steps: Vec::new(),
            outcome: WireGitRunState::Running,
        };
        for (action, label) in [
            (WireGitAction::Fetch, "Fetching…"),
            (WireGitAction::Pull, "Pulling…"),
            (WireGitAction::Push, "Pushing…"),
        ] {
            let bar = git_bar(Some(&status), &WireThreadStatus::Idle, Some(&run(action))).unwrap();
            let button = bar.remote.unwrap();
            assert_eq!(button.label, label);
            assert_eq!(button.icon, Some(RemoteIcon::Busy));
            assert_eq!(button.next, None);
        }
        let committing = git_bar(
            Some(&status),
            &WireThreadStatus::Idle,
            Some(&run(WireGitAction::CommitAndPush)),
        )
        .unwrap();
        assert_eq!(committing.remote.unwrap().label, "Push", "not pushing yet");
    }

    #[test]
    fn the_last_commit_can_be_undone_unless_it_is_the_first() {
        let bar_with = |has_parent, thread| {
            let mut status = repo(0, Some((0, 0)), true);
            if let WireGitStatus::Repository(repo) = &mut status
                && let Some(commit) = &mut repo.last_commit
            {
                commit.has_parent = has_parent;
            }
            git_bar(Some(&status), &thread, None).unwrap()
        };
        assert_eq!(
            bar_with(true, WireThreadStatus::Idle)
                .last_commit
                .unwrap()
                .undo,
            Some(true)
        );
        assert_eq!(
            bar_with(true, WireThreadStatus::Running)
                .last_commit
                .unwrap()
                .undo,
            Some(false),
            "shown, waiting"
        );
        assert_eq!(
            bar_with(false, WireThreadStatus::Idle)
                .last_commit
                .unwrap()
                .undo,
            None,
            "the first commit"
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
                undo: Some(true),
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
            git_bar(Some(&gone), &WireThreadStatus::Idle, None)
                .unwrap()
                .upstream
                .as_deref(),
            Some("origin/eng-412 is gone")
        );
        assert_eq!(
            git_bar(Some(&detached), &WireThreadStatus::Idle, None)
                .unwrap()
                .branch,
            DETACHED_LABEL
        );
    }

    #[test]
    fn a_turn_or_an_action_running_keeps_git_waiting() {
        let status = repo(4, Some((1, 0)), true);
        let in_turn = git_bar(Some(&status), &WireThreadStatus::Running, None).unwrap();
        assert_eq!(in_turn.busy.as_deref(), Some(TURN_RUNNING_LABEL));
        assert!(!in_turn.commit.enabled);
        assert_eq!(in_turn.commit.tooltip, TURN_RUNNING_LABEL);
        assert!(in_turn.menu.iter().all(|(_, can)| !can));

        let mut run = WireGitRun {
            action: WireGitAction::CommitAndPush,
            started_at_ms: 0,
            steps: Vec::new(),
            outcome: WireGitRunState::Running,
        };
        let committing = git_bar(Some(&status), &WireThreadStatus::Idle, Some(&run)).unwrap();
        assert_eq!(committing.commit.label, "Committing…");
        assert_eq!(committing.busy.as_deref(), Some("Committing…"));

        run.steps.push(WireGitStep::Committed {
            sha: "abc1234".into(),
            subject: "Add x".into(),
        });
        let pushing = git_bar(Some(&status), &WireThreadStatus::Idle, Some(&run)).unwrap();
        assert_eq!(pushing.commit.label, COMMIT_TRACKED_LABEL);
        assert_eq!(pushing.busy.as_deref(), Some("Pushing…"));
        assert!(!pushing.commit.enabled);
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
    }

    #[test]
    fn after_a_failure_git_is_ready_again() {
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
        assert_eq!(bar.busy, None);
        assert!(can(&bar, GitChoice::Push));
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
