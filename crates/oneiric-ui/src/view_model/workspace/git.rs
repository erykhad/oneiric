//! The selected thread's git button (ADR 0017): the branch row the
//! Changes tab ends with, what a click sends, the "Commit straight to
//! main?" question, the message a commit can be given first, and the
//! title and description a pull request is opened with (ADR 0019; board
//! 3's "New pull request", in a dialog until the Pull requests panel
//! exists).

use oneiric_protocol::git::{WireGitStatus, WirePullRequestText};
use oneiric_protocol::{ThreadId, WireCommand};

use super::WorkspaceModel;
use super::submissions::Pending;
use crate::view_model::SubmissionId;
use crate::view_model::git_bar::{GitBar, GitChoice, OnGithub, git_bar, guards};

/// What a click on a git step leads to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitClick {
    /// Send this command.
    Send(SubmissionId, WireCommand),
    /// Ask the daemon to draft a message for this thread, for the message
    /// editor that just opened.
    Draft(ThreadId),
    /// Ask the daemon to draft this thread's pull request, for the pull
    /// request editor that just opened.
    DraftPullRequest(ThreadId),
    /// Nothing to send now: a question or the editor opened, or nothing
    /// can run.
    Nothing,
}

/// "Commit straight to main?": committing on the default branch in the
/// project's own folder asks first (board 2's guard).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitGuard {
    pub thread_id: ThreadId,
    pub choice: GitChoice,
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

/// A commit's message, written (or edited from a draft) before it is made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitEditor {
    pub thread_id: ThreadId,
    /// Whether the changes move to a branch of the thread's own first.
    pub new_branch: bool,
    /// The drafted message once it came; `None` while it is drafted.
    pub draft: Option<String>,
    /// Why no draft came, if none did (the user writes one).
    pub problem: Option<String>,
}

/// A pull request's title and description, written (or edited from a
/// draft) before it is opened (board 3's "New pull request").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestEditor {
    pub thread_id: ThreadId,
    /// What opening it is the end of: open, push & open, or commit, push
    /// & open.
    pub choice: GitChoice,
    /// Whether the changes move to a branch of the thread's own first.
    pub new_branch: bool,
    /// The drafted title once it came; `None` while it is drafted.
    pub title: Option<String>,
    /// The drafted description, once it came.
    pub body: Option<String>,
    /// The branch it would merge into, once the draft says.
    pub base: Option<String>,
    /// Why no draft came, if none did (the user writes one).
    pub problem: Option<String>,
}

impl WorkspaceModel {
    /// The selected thread's git status, as last read.
    fn git_status(&self) -> Option<&WireGitStatus> {
        self.changes.status()
    }

    fn selected_row(&self) -> Option<&super::ThreadRow> {
        self.thread(self.selected_thread()?)
    }

    /// The branch row for the selected thread: `None` unless its folder is
    /// in a repository.
    pub fn git_bar(&self) -> Option<GitBar> {
        let thread = self.selected_row()?;
        git_bar(
            self.git_status(),
            &thread.status,
            thread.git.as_ref(),
            OnGithub {
                ready: self.on_github(thread.id),
                pull: self.pull_request(thread.id),
            },
        )
    }

    /// The user clicked `choice` (the button or the menu). Committing on
    /// the default branch in the project's own folder asks first; a
    /// message to write opens the editor and asks for a draft.
    pub fn click_git(&mut self, choice: GitChoice) -> GitClick {
        let Some(thread) = self.selected_row() else {
            return GitClick::Nothing;
        };
        let thread_id = thread.id;
        let in_worktree = thread.worktree.is_some();
        if let Some(branch) = guards(choice, self.git_status(), in_worktree) {
            self.git_guard = Some(GitGuard {
                thread_id,
                choice,
                branch,
            });
            return GitClick::Nothing;
        }
        self.go(thread_id, choice, false)
    }

    /// The question the git button asked, while it waits for an answer.
    pub fn git_guard(&self) -> Option<&GitGuard> {
        self.git_guard.as_ref()
    }

    pub fn answer_git_guard(&mut self, answer: GuardAnswer) -> GitClick {
        let Some(guard) = self.git_guard.take() else {
            return GitClick::Nothing;
        };
        match answer {
            GuardAnswer::Cancel => GitClick::Nothing,
            GuardAnswer::NewBranch => self.go(guard.thread_id, guard.choice, true),
            GuardAnswer::CommitHere => self.go(guard.thread_id, guard.choice, false),
        }
    }

    fn go(&mut self, thread_id: ThreadId, choice: GitChoice, new_branch: bool) -> GitClick {
        if choice == GitChoice::CommitWithMessage {
            self.commit_editor = Some(CommitEditor {
                thread_id,
                new_branch,
                draft: None,
                problem: None,
            });
            return GitClick::Draft(thread_id);
        }
        if choice.opens_pull_request() {
            self.pull_request_editor = Some(PullRequestEditor {
                thread_id,
                choice,
                new_branch,
                title: None,
                body: None,
                base: None,
                problem: None,
            });
            return GitClick::DraftPullRequest(thread_id);
        }
        self.send_git(thread_id, choice, None, new_branch, None)
    }

    fn send_git(
        &mut self,
        thread_id: ThreadId,
        choice: GitChoice,
        message: Option<String>,
        new_branch: bool,
        pull_request: Option<WirePullRequestText>,
    ) -> GitClick {
        let command = WireCommand::RunGitAction {
            thread_id,
            action: choice.action(),
            message,
            new_branch,
            pull_request,
        };
        match self.submit(Pending::Git, command) {
            Some((id, command)) => GitClick::Send(id, command),
            None => GitClick::Nothing,
        }
    }

    /// The commit message editor, while it is open.
    pub fn commit_editor(&self) -> Option<&CommitEditor> {
        self.commit_editor.as_ref()
    }

    /// The daemon drafted `subject` and `body` for `thread_id`: the editor
    /// starts from it, if it is still open for that thread.
    pub fn commit_drafted(&mut self, thread_id: ThreadId, subject: &str, body: &str) {
        if let Some(editor) = self
            .commit_editor
            .as_mut()
            .filter(|editor| editor.thread_id == thread_id)
        {
            editor.draft = Some(if body.is_empty() {
                subject.to_owned()
            } else {
                format!("{subject}\n\n{body}")
            });
        }
    }

    /// No draft came for `thread_id`, for `reason`: the user writes one.
    pub fn commit_draft_failed(&mut self, thread_id: ThreadId, reason: &str) {
        if let Some(editor) = self
            .commit_editor
            .as_mut()
            .filter(|editor| editor.thread_id == thread_id)
        {
            editor.draft = Some(String::new());
            editor.problem = Some(reason.to_owned());
        }
    }

    /// Commit with `message` (the editor's text). Nothing is sent for an
    /// empty one; the editor stays open.
    pub fn submit_commit_message(&mut self, message: &str) -> GitClick {
        if message.trim().is_empty() {
            return GitClick::Nothing;
        }
        let Some(editor) = self.commit_editor.take() else {
            return GitClick::Nothing;
        };
        self.send_git(
            editor.thread_id,
            GitChoice::CommitWithMessage,
            Some(message.trim().to_owned()),
            editor.new_branch,
            None,
        )
    }

    pub fn cancel_commit_message(&mut self) {
        self.commit_editor = None;
    }

    /// The pull request editor, while it is open.
    pub fn pull_request_editor(&self) -> Option<&PullRequestEditor> {
        self.pull_request_editor.as_ref()
    }

    /// The daemon drafted `title` and `body` for `thread_id`'s pull
    /// request into `base`: the editor starts from it, if it is still open
    /// for that thread.
    pub fn pull_request_drafted(
        &mut self,
        thread_id: ThreadId,
        title: &str,
        base: &str,
        body: &str,
    ) {
        if let Some(editor) = self.open_pull_request_editor(thread_id) {
            editor.title = Some(title.to_owned());
            editor.body = Some(body.to_owned());
            editor.base = Some(base.to_owned());
        }
    }

    /// No draft came for `thread_id`, for `reason`: the user writes one.
    pub fn pull_request_draft_failed(&mut self, thread_id: ThreadId, reason: &str) {
        if let Some(editor) = self.open_pull_request_editor(thread_id) {
            editor.title = Some(String::new());
            editor.body = Some(String::new());
            editor.problem = Some(reason.to_owned());
        }
    }

    fn open_pull_request_editor(&mut self, thread_id: ThreadId) -> Option<&mut PullRequestEditor> {
        self.pull_request_editor
            .as_mut()
            .filter(|editor| editor.thread_id == thread_id)
    }

    /// Open the pull request with `title` and `body` (the editor's text),
    /// as a draft when `draft`. Nothing is sent without a title; the
    /// editor stays open.
    pub fn submit_pull_request(&mut self, title: &str, body: &str, draft: bool) -> GitClick {
        if title.trim().is_empty() {
            return GitClick::Nothing;
        }
        let Some(editor) = self.pull_request_editor.take() else {
            return GitClick::Nothing;
        };
        self.send_git(
            editor.thread_id,
            editor.choice,
            None,
            editor.new_branch,
            Some(WirePullRequestText {
                title: title.trim().to_owned(),
                body: body.trim().to_owned(),
                draft,
            }),
        )
    }

    pub fn cancel_pull_request(&mut self) {
        self.pull_request_editor = None;
    }
}

#[cfg(test)]
mod tests {
    use oneiric_protocol::git::{WireChangeKind, WireChangedFile, WireGitAction, WireRepoStatus};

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
                }],
                omitted: 0,
                default_branch: Some("main".into()),
                has_remote: true,
            }),
        );
        model
    }

    /// The pull request is opened from its editor, with the drafted text
    /// the user kept or wrote; a commit from the default branch asks
    /// first, as any commit does.
    #[test]
    fn opening_a_pull_request_writes_its_text_first() {
        let mut model = on_branch("eng-412");
        let thread = ThreadId::new(4);
        assert_eq!(
            model.click_git(GitChoice::CommitPushAndOpenPullRequest),
            GitClick::DraftPullRequest(thread)
        );
        model.pull_request_drafted(thread, "Rate-limit exports", "main", "## Summary");
        let editor = model.pull_request_editor().unwrap();
        assert_eq!(editor.title.as_deref(), Some("Rate-limit exports"));
        assert_eq!(editor.base.as_deref(), Some("main"));
        assert_eq!(
            model.submit_pull_request("  ", "body", false),
            GitClick::Nothing,
            "a title is needed"
        );
        assert_eq!(
            sent(model.submit_pull_request(" Rate-limit exports ", "## Summary\n", true)),
            WireCommand::RunGitAction {
                thread_id: thread,
                action: WireGitAction::CommitPushAndOpenPullRequest,
                message: None,
                new_branch: false,
                pull_request: Some(WirePullRequestText {
                    title: "Rate-limit exports".into(),
                    body: "## Summary".into(),
                    draft: true,
                }),
            }
        );
        assert_eq!(model.pull_request_editor(), None);

        let mut main = on_branch("main");
        assert_eq!(
            main.click_git(GitChoice::CommitPushAndOpenPullRequest),
            GitClick::Nothing
        );
        assert_eq!(
            main.answer_git_guard(GuardAnswer::NewBranch),
            GitClick::DraftPullRequest(thread)
        );
        main.pull_request_draft_failed(thread, "claude is not signed in");
        let editor = main.pull_request_editor().unwrap();
        assert!(editor.new_branch);
        assert_eq!(editor.problem.as_deref(), Some("claude is not signed in"));
        main.cancel_pull_request();
        assert_eq!(main.pull_request_editor(), None);
    }

    /// Updating and merging send at once; they need no text.
    #[test]
    fn updating_and_merging_send_at_once() {
        let mut model = on_branch("eng-412");
        for (choice, action) in [
            (GitChoice::UpdateBranch, WireGitAction::UpdateBranch),
            (
                GitChoice::UpdateBranchByMerge,
                WireGitAction::UpdateBranchByMerge,
            ),
            (GitChoice::SquashAndMerge, WireGitAction::SquashAndMerge),
        ] {
            let command = sent(model.click_git(choice));
            assert!(
                matches!(command, WireCommand::RunGitAction { action: a, pull_request: None, .. } if a == action),
                "{command:?}"
            );
            // The next waits for the outcome of this one.
            model = on_branch("eng-412");
        }
    }

    fn sent(click: GitClick) -> WireCommand {
        match click {
            GitClick::Send(_, command) => command,
            other => panic!("expected a command, got {other:?}"),
        }
    }

    #[test]
    fn the_button_sends_its_step_for_the_selected_thread() {
        let mut model = on_branch("eng-412");
        let thread_id = model.selected_thread().unwrap();
        assert_eq!(model.git_bar().unwrap().label, "Commit & push");
        assert_eq!(
            sent(model.click_git(GitChoice::CommitAndPush)),
            WireCommand::RunGitAction {
                thread_id,
                action: WireGitAction::CommitAndPush,
                message: None,
                new_branch: false,
                pull_request: None,
            }
        );
    }

    /// Board 2's guard: on main in the project's own folder, a commit asks
    /// first, and can move the changes to a branch of the thread's own.
    #[test]
    fn a_commit_to_the_default_branch_asks_first() {
        let mut model = on_branch("main");
        assert_eq!(model.click_git(GitChoice::Commit), GitClick::Nothing);
        assert_eq!(model.git_guard().unwrap().branch, "main");
        assert_eq!(
            model.answer_git_guard(GuardAnswer::Cancel),
            GitClick::Nothing
        );
        assert_eq!(model.git_guard(), None);

        model.click_git(GitChoice::CommitAndPush);
        assert!(matches!(
            sent(model.answer_git_guard(GuardAnswer::NewBranch)),
            WireCommand::RunGitAction {
                new_branch: true,
                action: WireGitAction::CommitAndPush,
                ..
            }
        ));
        model.click_git(GitChoice::Commit);
        assert!(matches!(
            sent(model.answer_git_guard(GuardAnswer::CommitHere)),
            WireCommand::RunGitAction {
                new_branch: false,
                ..
            }
        ));
    }

    /// "Commit with message…" asks for a draft, lets the user edit it, and
    /// commits with what they wrote.
    #[test]
    fn a_message_can_be_written_from_the_draft() {
        let mut model = on_branch("eng-412");
        let thread_id = model.selected_thread().unwrap();
        assert_eq!(
            model.click_git(GitChoice::CommitWithMessage),
            GitClick::Draft(thread_id)
        );
        assert_eq!(model.commit_editor().unwrap().draft, None, "drafting");
        model.commit_drafted(thread_id, "Add x", "Because.");
        assert_eq!(
            model.commit_editor().unwrap().draft.as_deref(),
            Some("Add x\n\nBecause.")
        );
        assert_eq!(model.submit_commit_message("  "), GitClick::Nothing);
        assert!(
            model.commit_editor().is_some(),
            "an empty message is not sent"
        );
        assert_eq!(
            sent(model.submit_commit_message("Add y\n")),
            WireCommand::RunGitAction {
                thread_id,
                action: WireGitAction::Commit,
                message: Some("Add y".into()),
                new_branch: false,
                pull_request: None,
            }
        );
        assert_eq!(model.commit_editor(), None);

        model.click_git(GitChoice::CommitWithMessage);
        model.commit_draft_failed(thread_id, "claude is not signed in");
        let editor = model.commit_editor().unwrap();
        assert_eq!(editor.draft.as_deref(), Some(""));
        assert_eq!(editor.problem.as_deref(), Some("claude is not signed in"));
    }
}
