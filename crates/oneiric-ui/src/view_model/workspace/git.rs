//! The selected thread's git foot (ADR 0017; board 0): what a click on
//! the branch row's or the commit box's button sends, the "Commit straight
//! to main?" question, and the message the daemon drafts for the box.

use oneiric_protocol::git::WireGitStatus;
use oneiric_protocol::{ThreadId, WireCommand};

use super::WorkspaceModel;
use super::submissions::Pending;
use crate::view_model::SubmissionId;
use crate::view_model::changes::Stage;
use crate::view_model::git_bar::{GitBar, GitChoice, git_bar, guards};

/// What a click on a git step leads to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitClick {
    /// Send this command.
    Send(SubmissionId, WireCommand),
    /// Ask the daemon to draft a commit message for this thread.
    Draft(ThreadId),
    /// Nothing to send now: a question opened, or nothing can run.
    Nothing,
}

/// "Commit straight to main?": committing on the default branch in the
/// project's own folder asks first (board 2's guard).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitGuard {
    pub thread_id: ThreadId,
    pub choice: GitChoice,
    /// The commit box's message, sent once the user answers.
    pub message: Option<String>,
    /// The default branch it would commit to.
    pub branch: String,
}

/// The answers to [`GitGuard`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardAnswer {
    /// Move the changes to a branch of the thread's own, and commit there.
    NewBranch,
    Cancel,
    /// Commit to the default branch all the same.
    CommitHere,
}

/// What the commit box's field holds a message for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommitBoxState {
    /// The thread whose message it holds: another thread starts empty.
    thread_id: Option<ThreadId>,
    /// A commit was sent with the field's message, for this thread, over
    /// this commit (`None` before the first): once the last commit is
    /// another, it landed and the field empties. A refused or failed
    /// commit leaves the last commit as it was, and the message with it.
    sent: Option<(ThreadId, Option<String>)>,
}

/// A commit message the daemon was asked to draft for the commit box.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitDraft {
    pub thread_id: ThreadId,
    /// Why no draft came, once it did not; `None` while it is drafted.
    pub problem: Option<String>,
}

impl CommitBoxState {
    /// A box holding a message for `thread_id`'s changes.
    pub(super) fn holding(thread_id: ThreadId) -> Self {
        Self {
            thread_id: Some(thread_id),
            sent: None,
        }
    }

    pub(super) fn thread_id(&self) -> Option<ThreadId> {
        self.thread_id
    }
}

impl WorkspaceModel {
    /// The selected thread's git status, as last read.
    fn git_status(&self) -> Option<&WireGitStatus> {
        self.changes.status()
    }

    fn selected_row(&self) -> Option<&super::ThreadRow> {
        self.thread(self.selected_thread()?)
    }

    /// The foot of the Changes tab for the selected thread: `None` unless
    /// its folder is in a repository.
    pub fn git_bar(&self) -> Option<GitBar> {
        let thread = self.selected_row()?;
        git_bar(self.git_status(), &thread.status, thread.git.as_ref())
    }

    /// The user clicked `choice` (a button or a menu), with `message` in
    /// the commit box (a blank one is drafted by the daemon). Committing
    /// on the default branch in the project's own folder asks first.
    pub fn click_git(&mut self, choice: GitChoice, message: &str) -> GitClick {
        let Some(thread) = self.selected_row() else {
            return GitClick::Nothing;
        };
        let thread_id = thread.id;
        let in_worktree = thread.worktree.is_some();
        let guarded = self.settings.of(thread.project_id).commit_guard;
        let message = choice
            .commits()
            .then(|| message.trim())
            .filter(|message| !message.is_empty())
            .map(str::to_owned);
        if let Some(branch) = guards(choice, self.git_status(), in_worktree).filter(|_| guarded) {
            self.git_guard = Some(GitGuard {
                thread_id,
                choice,
                message,
                branch,
            });
            return GitClick::Nothing;
        }
        self.send_git(thread_id, choice, message, false)
    }

    /// Stage or unstage as a checkbox or Stage All asks (`stage`), in the
    /// selected thread's folder: `None` while git waits (a turn or a git
    /// action runs) or nothing is asked.
    pub fn stage(&self, stage: Option<Stage>) -> Option<(ThreadId, Stage)> {
        let stage = stage?;
        let bar = self.git_bar()?;
        if bar.busy.is_some() {
            return None;
        }
        Some((self.selected_thread()?, stage))
    }

    /// The question a commit asked, while it waits for an answer.
    pub fn git_guard(&self) -> Option<&GitGuard> {
        self.git_guard.as_ref()
    }

    pub fn answer_git_guard(&mut self, answer: GuardAnswer) -> GitClick {
        let Some(guard) = self.git_guard.take() else {
            return GitClick::Nothing;
        };
        let new_branch = match answer {
            GuardAnswer::Cancel => return GitClick::Nothing,
            GuardAnswer::NewBranch => true,
            GuardAnswer::CommitHere => false,
        };
        self.send_git(guard.thread_id, guard.choice, guard.message, new_branch)
    }

    fn send_git(
        &mut self,
        thread_id: ThreadId,
        choice: GitChoice,
        message: Option<String>,
        new_branch: bool,
    ) -> GitClick {
        let with_message = message.is_some();
        let command = WireCommand::RunGitAction {
            thread_id,
            action: choice.action(),
            message,
            new_branch,
        };
        match self.submit(Pending::Git, command) {
            Some((id, command)) => {
                if with_message {
                    self.commit_box.sent = Some((thread_id, self.last_commit_sha()));
                }
                GitClick::Send(id, command)
            }
            None => GitClick::Nothing,
        }
    }

    fn last_commit_sha(&self) -> Option<String> {
        match self.git_status()? {
            WireGitStatus::Repository(repo) => {
                repo.last_commit.as_ref().map(|commit| commit.sha.clone())
            }
            _ => None,
        }
    }

    /// Whether the commit box's field should empty now: another thread is
    /// selected, or the commit sent with its message landed.
    pub fn commit_box_clears(&mut self) -> bool {
        let selected = self.selected_thread();
        if self.commit_box.thread_id != selected {
            self.commit_box = CommitBoxState {
                thread_id: selected,
                sent: None,
            };
            return true;
        }
        let landed = match &self.commit_box.sent {
            Some((thread_id, before)) => {
                Some(*thread_id) == selected && {
                    let now = self.last_commit_sha();
                    now.is_some() && now != *before
                }
            }
            None => false,
        };
        if landed {
            self.commit_box.sent = None;
        }
        landed
    }

    /// The user asked for a drafted message (the box's sparkle button):
    /// ask the daemon, unless a draft for this thread is on its way.
    pub fn generate_commit_message(&mut self) -> GitClick {
        let Some(thread_id) = self.selected_thread() else {
            return GitClick::Nothing;
        };
        if self.commit_drafting() {
            return GitClick::Nothing;
        }
        self.commit_draft = Some(CommitDraft {
            thread_id,
            problem: None,
        });
        GitClick::Draft(thread_id)
    }

    /// Whether a message for the selected thread is being drafted.
    pub fn commit_drafting(&self) -> bool {
        self.selected_draft()
            .is_some_and(|draft| draft.problem.is_none())
    }

    /// Why the selected thread's last draft did not come, if it did not.
    pub fn commit_draft_problem(&self) -> Option<&str> {
        self.selected_draft()?.problem.as_deref()
    }

    fn selected_draft(&self) -> Option<&CommitDraft> {
        self.commit_draft
            .as_ref()
            .filter(|draft| Some(draft.thread_id) == self.selected_thread())
    }

    /// The daemon drafted `subject` and `body` for `thread_id`: the text
    /// for the commit box, if that thread asked and is still selected.
    pub fn commit_drafted(
        &mut self,
        thread_id: ThreadId,
        subject: &str,
        body: &str,
    ) -> Option<String> {
        self.commit_draft
            .take_if(|draft| draft.thread_id == thread_id && draft.problem.is_none())?;
        (self.selected_thread() == Some(thread_id)).then(|| {
            if body.is_empty() {
                subject.to_owned()
            } else {
                format!("{subject}\n\n{body}")
            }
        })
    }

    /// No draft came for `thread_id`, for `reason`.
    pub fn commit_draft_failed(&mut self, thread_id: ThreadId, reason: &str) {
        if let Some(draft) = self
            .commit_draft
            .as_mut()
            .filter(|draft| draft.thread_id == thread_id)
        {
            draft.problem = Some(reason.to_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use oneiric_protocol::git::{WireChangeKind, WireChangedFile, WireGitAction, WireRepoStatus};
    use oneiric_protocol::settings::Settings;

    use super::*;
    use crate::view_model::ConnectionStatus;

    /// The selected thread 1, in project 1's folder, on `branch` with one
    /// change; the repository's default branch is `main`.
    fn on_branch(branch: &str) -> WorkspaceModel {
        let mut model = WorkspaceModel::fixture_with_projects();
        model.set_status(ConnectionStatus::Connected);
        let thread = ThreadId::new(4);
        model.select_thread(thread);
        model.follow_selected();
        model.changes_mut().set(
            thread,
            WireGitStatus::Repository(WireRepoStatus {
                branch: Some(branch.into()),
                upstream: None,
                files: vec![WireChangedFile {
                    path: "a.rs".into(),
                    from: None,
                    kind: WireChangeKind::Modified,
                    added: None,
                    removed: None,
                    staging: oneiric_protocol::git::WireStaging::Unstaged,
                }],
                omitted: 0,
                default_branch: Some("main".into()),
                has_remote: true,
                last_commit: None,
                commits: None,
                commits_unavailable: None,
            }),
        );
        model
    }

    fn sent(click: GitClick) -> WireCommand {
        match click {
            GitClick::Send(_, command) => command,
            other => panic!("expected a command, got {other:?}"),
        }
    }

    /// Board 0: Commit sends the box's message; a blank one is left to
    /// the daemon to draft.
    #[test]
    fn commit_sends_the_boxs_message_for_the_selected_thread() {
        let mut model = on_branch("eng-412");
        let thread_id = model.selected_thread().unwrap();
        assert_eq!(
            sent(model.click_git(GitChoice::Commit, "  Add x\n")),
            WireCommand::RunGitAction {
                thread_id,
                action: WireGitAction::Commit,
                message: Some("Add x".into()),
                new_branch: false,
            }
        );
        let mut model = on_branch("eng-412");
        assert!(matches!(
            sent(model.click_git(GitChoice::CommitAndPush, " ")),
            WireCommand::RunGitAction {
                action: WireGitAction::CommitAndPush,
                message: None,
                ..
            }
        ));
    }

    #[test]
    fn push_takes_no_message() {
        let mut model = on_branch("eng-412");
        assert!(matches!(
            sent(model.click_git(GitChoice::Push, "Add x")),
            WireCommand::RunGitAction {
                action: WireGitAction::Push,
                message: None,
                ..
            }
        ));
    }

    /// Board 2's guard: on main in the project's own folder, a commit asks
    /// first, and can move the changes to a branch of the thread's own,
    /// keeping the box's message.
    #[test]
    fn a_commit_to_the_default_branch_asks_first() {
        let mut model = on_branch("main");
        assert_eq!(model.click_git(GitChoice::Commit, ""), GitClick::Nothing);
        assert_eq!(model.git_guard().unwrap().branch, "main");
        assert_eq!(
            model.answer_git_guard(GuardAnswer::Cancel),
            GitClick::Nothing
        );
        assert_eq!(model.git_guard(), None);

        model.click_git(GitChoice::CommitAndPush, "Add x");
        assert!(matches!(
            sent(model.answer_git_guard(GuardAnswer::NewBranch)),
            WireCommand::RunGitAction {
                new_branch: true,
                action: WireGitAction::CommitAndPush,
                message: Some(message),
                ..
            } if message == "Add x"
        ));
    }

    #[test]
    fn here_commits_to_the_default_branch_all_the_same() {
        let mut model = on_branch("main");
        model.click_git(GitChoice::Commit, "");
        assert!(matches!(
            sent(model.answer_git_guard(GuardAnswer::CommitHere)),
            WireCommand::RunGitAction {
                new_branch: false,
                ..
            }
        ));
    }

    /// With `git.confirmDefaultBranchCommit` off, a commit to the default
    /// branch goes without asking.
    #[test]
    fn the_guard_can_be_turned_off_in_the_settings() {
        let mut model = on_branch("main");
        let set = |model: &mut WorkspaceModel, on| {
            let mut settings = Settings::default();
            settings.git.confirm_default_branch_commit = on;
            model.set_settings(&settings, &[]);
        };
        set(&mut model, false);
        assert!(matches!(
            sent(model.click_git(GitChoice::Commit, "Add x")),
            WireCommand::RunGitAction {
                new_branch: false,
                ..
            }
        ));
        assert_eq!(model.git_guard(), None);
        set(&mut model, true);
        assert_eq!(
            model.click_git(GitChoice::Commit, "Add x"),
            GitClick::Nothing
        );
        assert!(model.git_guard().is_some());
    }

    fn land_commit(model: &mut WorkspaceModel, sha: &str) {
        let thread = model.selected_thread().unwrap();
        let mut status = model.changes().status().unwrap().clone();
        if let WireGitStatus::Repository(repo) = &mut status {
            repo.last_commit = Some(oneiric_protocol::git::WireCommit {
                sha: sha.into(),
                subject: "Add x".into(),
                has_parent: true,
            });
        }
        model.changes_mut().set(thread, status);
    }

    /// The field empties once the commit sent with its message is the
    /// last commit, and not before: a failed one keeps the message.
    #[test]
    fn the_commit_box_empties_once_its_commit_lands() {
        let mut model = on_branch("eng-412");
        assert!(model.commit_box_clears(), "first shown");
        assert!(!model.commit_box_clears());
        land_commit(&mut model, "1111111");
        model.click_git(GitChoice::Commit, "Add x");
        assert!(!model.commit_box_clears(), "not landed yet");
        land_commit(&mut model, "1111111");
        assert!(!model.commit_box_clears(), "refused or failed: kept");
        land_commit(&mut model, "2222222");
        assert!(model.commit_box_clears(), "landed");
        land_commit(&mut model, "3333333");
        assert!(!model.commit_box_clears(), "a commit made elsewhere");
    }

    #[test]
    fn a_blank_commit_leaves_the_box_alone() {
        let mut model = on_branch("eng-412");
        model.commit_box_clears();
        model.click_git(GitChoice::Commit, "  ");
        land_commit(&mut model, "2222222");
        assert!(!model.commit_box_clears());
    }

    #[test]
    fn another_thread_starts_with_an_empty_box() {
        let mut model = on_branch("eng-412");
        model.commit_box_clears();
        model.select_thread(ThreadId::new(1));
        assert!(model.commit_box_clears());
        assert!(!model.commit_box_clears());
    }

    #[test]
    fn a_draft_for_a_thread_no_longer_selected_is_dropped() {
        let mut model = on_branch("eng-412");
        let thread_id = model.selected_thread().unwrap();
        model.generate_commit_message();
        model.select_thread(ThreadId::new(1));
        assert_eq!(model.commit_drafted(thread_id, "Add x", ""), None);
        model.select_thread(thread_id);
        assert!(!model.commit_drafting(), "it came and went");
    }

    #[test]
    fn staging_goes_to_the_selected_thread_unless_git_waits() {
        let mut model = on_branch("eng-412");
        let thread_id = model.selected_thread().unwrap();
        let stage = model.changes().toggle_file("a.rs");
        assert_eq!(
            model.stage(stage.clone()),
            Some((
                thread_id,
                Stage {
                    paths: vec!["a.rs".into()],
                    staged: true
                }
            ))
        );
        model.click_git(GitChoice::Commit, "");
        if let Some(thread) = model.threads.iter_mut().find(|row| row.id == thread_id) {
            thread.status = oneiric_protocol::WireThreadStatus::Running;
        }
        assert_eq!(model.stage(stage), None, "a turn runs");
    }

    /// The sparkle button asks for a draft once, and the draft goes into
    /// the box; a failure says why.
    #[test]
    fn a_drafted_message_fills_the_box() {
        let mut model = on_branch("eng-412");
        let thread_id = model.selected_thread().unwrap();
        assert_eq!(model.generate_commit_message(), GitClick::Draft(thread_id));
        assert!(model.commit_drafting());
        assert_eq!(
            model.generate_commit_message(),
            GitClick::Nothing,
            "one on its way"
        );
        assert_eq!(
            model.commit_drafted(thread_id, "Add x", "Because."),
            Some("Add x\n\nBecause.".into())
        );
        assert!(!model.commit_drafting());
        assert_eq!(
            model.commit_drafted(thread_id, "Again", ""),
            None,
            "not asked for"
        );

        model.generate_commit_message();
        model.commit_draft_failed(thread_id, "claude is not signed in");
        assert!(!model.commit_drafting());
        assert_eq!(
            model.commit_draft_problem(),
            Some("claude is not signed in")
        );
        assert_eq!(model.generate_commit_message(), GitClick::Draft(thread_id));
        assert_eq!(model.commit_draft_problem(), None, "asked again");
    }
}
