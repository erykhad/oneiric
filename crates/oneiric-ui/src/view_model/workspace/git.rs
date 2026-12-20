//! The selected thread's git button (ADR 0017): the branch row the
//! Changes tab ends with, what a click sends, the "Commit straight to
//! main?" question, the message a commit can be given first, and board
//! 4's choices for merging the thread's branch locally (ADR 0018).

use oneiric_protocol::git::{WireGitAction, WireGitStatus, WireMergeStrategy};
use oneiric_protocol::{ThreadId, WireCommand, WireWorktreeStatus};

use super::WorkspaceModel;
use super::submissions::Pending;
use crate::view_model::SubmissionId;
use crate::view_model::git_bar::{GitBar, GitChoice, git_bar, guards};

/// What a click on a git step leads to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitClick {
    /// Send this command.
    Send(SubmissionId, WireCommand),
    /// Ask the daemon to draft a message for this thread, for the message
    /// editor that just opened.
    Draft(ThreadId),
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

/// Board 4, "Merge into main": how the thread's branch goes into the
/// default branch, and what happens after, chosen before it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeEditor {
    pub thread_id: ThreadId,
    /// The thread's branch.
    pub branch: String,
    /// The default branch it goes into.
    pub into: String,
    /// The commits it brings.
    pub commits: u32,
    pub strategy: WireMergeStrategy,
    /// Remove the worktree after (board 4: on).
    pub remove_worktree: bool,
    /// Push the default branch after (board 4: off).
    pub push: bool,
    /// Whether there is a remote to push to.
    pub can_push: bool,
}

/// Board 4's strategies, in its menu's order.
const STRATEGIES: [WireMergeStrategy; 3] = [
    WireMergeStrategy::Squash,
    WireMergeStrategy::Rebase,
    WireMergeStrategy::MergeCommit,
];

impl MergeEditor {
    /// "Merge into main".
    pub fn title(&self) -> String {
        format!("Merge into {}", self.into)
    }

    /// "5 commits".
    pub fn count(&self) -> String {
        match self.commits {
            1 => "1 commit".to_owned(),
            n => format!("{n} commits"),
        }
    }

    /// The strategies, each with its label and whether it is chosen.
    pub fn strategies(&self) -> Vec<(WireMergeStrategy, String, bool)> {
        STRATEGIES
            .into_iter()
            .map(|strategy| {
                let label = match strategy {
                    WireMergeStrategy::Squash => "Squash into one commit".to_owned(),
                    WireMergeStrategy::Rebase => format!("Rebase, keep {}", self.count()),
                    WireMergeStrategy::MergeCommit => "Merge commit".to_owned(),
                };
                (strategy, label, strategy == self.strategy)
            })
            .collect()
    }

    /// The button that runs it: "Squash into main".
    pub fn submit_label(&self) -> String {
        match self.strategy {
            WireMergeStrategy::Squash => format!("Squash into {}", self.into),
            WireMergeStrategy::Rebase => format!("Rebase onto {}", self.into),
            WireMergeStrategy::MergeCommit => format!("Merge into {}", self.into),
        }
    }

    /// Whether it makes a commit of its own, whose message can be given.
    pub fn takes_message(&self) -> bool {
        self.strategy != WireMergeStrategy::Rebase
    }

    /// What the message box says while empty: what is used instead.
    pub fn message_placeholder(&self) -> String {
        match self.strategy {
            WireMergeStrategy::MergeCommit => format!("Merge branch '{}'", self.branch),
            _ => format!("Drafted from the {} if left empty", self.count()),
        }
    }

    /// Where the default branch moves, and that nothing reviews it.
    pub fn note(&self) -> String {
        format!(
            "{} is fast-forwarded in place where it is checked out, which needs no local \
             changes there. No pull request, no review.",
            self.into
        )
    }

    /// What happens, in a line, above the button.
    pub fn summary(&self) -> String {
        if self.remove_worktree {
            "No pull request, no review. The worktree is removed afterwards.".to_owned()
        } else {
            "No pull request, no review. The worktree is kept.".to_owned()
        }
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

    /// The branch row for the selected thread: `None` unless its folder is
    /// in a repository.
    pub fn git_bar(&self) -> Option<GitBar> {
        let thread = self.selected_row()?;
        let in_worktree = match thread.worktree.as_ref().map(|worktree| &worktree.status) {
            // Merged and removed: there is nothing left to run git in.
            Some(WireWorktreeStatus::Removed { .. }) => return None,
            Some(_) => true,
            None => false,
        };
        git_bar(
            self.git_status(),
            &thread.status,
            thread.git.as_ref(),
            in_worktree,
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
        if choice == GitChoice::MergeLocally {
            self.open_merge_editor(thread_id);
            return GitClick::Nothing;
        }
        if choice == GitChoice::CommitWithMessage {
            self.commit_editor = Some(CommitEditor {
                thread_id,
                new_branch,
                draft: None,
                problem: None,
            });
            return GitClick::Draft(thread_id);
        }
        self.send_git(thread_id, choice, None, new_branch)
    }

    fn send_git(
        &mut self,
        thread_id: ThreadId,
        choice: GitChoice,
        message: Option<String>,
        new_branch: bool,
    ) -> GitClick {
        let command = WireCommand::RunGitAction {
            thread_id,
            action: choice.action(),
            message,
            new_branch,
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
        )
    }

    pub fn cancel_commit_message(&mut self) {
        self.commit_editor = None;
    }

    /// Open board 4's choices for `thread_id`, from its git status, with
    /// the board's defaults: squash, remove the worktree, don't push.
    fn open_merge_editor(&mut self, thread_id: ThreadId) {
        let Some(WireGitStatus::Repository(repo)) = self.git_status() else {
            return;
        };
        let (Some(branch), Some(into)) = (repo.branch.clone(), repo.default_branch.clone()) else {
            return;
        };
        self.merge_editor = Some(MergeEditor {
            thread_id,
            branch,
            into,
            commits: repo.ahead_of_default.unwrap_or(0),
            strategy: WireMergeStrategy::Squash,
            remove_worktree: true,
            push: false,
            can_push: repo.has_remote,
        });
    }

    /// Board 4's choices, while they are made.
    pub fn merge_editor(&self) -> Option<&MergeEditor> {
        self.merge_editor.as_ref()
    }

    pub fn choose_merge_strategy(&mut self, strategy: WireMergeStrategy) {
        if let Some(editor) = &mut self.merge_editor {
            editor.strategy = strategy;
        }
    }

    pub fn toggle_merge_remove_worktree(&mut self) {
        if let Some(editor) = &mut self.merge_editor {
            editor.remove_worktree = !editor.remove_worktree;
        }
    }

    /// Push the default branch after, or not; only with a remote.
    pub fn toggle_merge_push(&mut self) {
        if let Some(editor) = self.merge_editor.as_mut().filter(|editor| editor.can_push) {
            editor.push = !editor.push;
        }
    }

    /// Merge as chosen, with `message` if the strategy takes one and it is
    /// not empty (else the daemon drafts it, or git words it).
    pub fn submit_merge(&mut self, message: &str) -> GitClick {
        let Some(editor) = self.merge_editor.take() else {
            return GitClick::Nothing;
        };
        let message = Some(message.trim())
            .filter(|message| editor.takes_message() && !message.is_empty())
            .map(str::to_owned);
        let command = WireCommand::RunGitAction {
            thread_id: editor.thread_id,
            action: WireGitAction::Merge {
                strategy: editor.strategy,
                push: editor.push && editor.can_push,
                remove_worktree: editor.remove_worktree,
            },
            message,
            new_branch: false,
        };
        match self.submit(Pending::Git, command) {
            Some((id, command)) => GitClick::Send(id, command),
            None => GitClick::Nothing,
        }
    }

    pub fn cancel_merge(&mut self) {
        self.merge_editor = None;
    }
}

#[cfg(test)]
mod tests {
    use oneiric_protocol::git::{WireChangeKind, WireChangedFile, WireRepoStatus};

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
                ahead_of_default: None,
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
            }
        );
        assert_eq!(model.commit_editor(), None);

        model.click_git(GitChoice::CommitWithMessage);
        model.commit_draft_failed(thread_id, "claude is not signed in");
        let editor = model.commit_editor().unwrap();
        assert_eq!(editor.draft.as_deref(), Some(""));
        assert_eq!(editor.problem.as_deref(), Some("claude is not signed in"));
    }

    /// Thread 4 in a worktree of its own on `oneiric/thread-4`, whose
    /// state is `worktree`, every change committed, 5 commits ahead of
    /// `main`.
    fn in_worktree(worktree: WireWorktreeStatus) -> WorkspaceModel {
        let mut model = WorkspaceModel::fixture_with_worktree(worktree);
        model.set_status(ConnectionStatus::Connected);
        model.follow_selected();
        model.changes_mut().set(
            ThreadId::new(4),
            WireGitStatus::Repository(WireRepoStatus {
                branch: Some("oneiric/thread-4".into()),
                upstream: None,
                files: Vec::new(),
                omitted: 0,
                default_branch: Some("main".into()),
                has_remote: true,
                ahead_of_default: Some(5),
            }),
        );
        model
    }

    fn ready_to_merge() -> WorkspaceModel {
        in_worktree(WireWorktreeStatus::Ready {
            path: "C:/wt/app/thread-4".into(),
        })
    }

    /// Board 4: "Merge locally…" asks how first, with the board's
    /// defaults, and sends what was chosen.
    #[test]
    fn merging_locally_asks_how_then_sends_it() {
        let mut model = ready_to_merge();
        let thread_id = model.selected_thread().unwrap();
        assert!(
            model
                .git_bar()
                .unwrap()
                .menu
                .contains(&(GitChoice::MergeLocally, true))
        );
        assert_eq!(model.click_git(GitChoice::MergeLocally), GitClick::Nothing);
        let editor = model.merge_editor().unwrap();
        assert_eq!(editor.title(), "Merge into main");
        assert_eq!(editor.count(), "5 commits");
        assert_eq!(editor.submit_label(), "Squash into main");
        assert!(editor.remove_worktree && !editor.push);
        assert_eq!(
            editor.strategies(),
            [
                (
                    WireMergeStrategy::Squash,
                    "Squash into one commit".into(),
                    true
                ),
                (
                    WireMergeStrategy::Rebase,
                    "Rebase, keep 5 commits".into(),
                    false
                ),
                (WireMergeStrategy::MergeCommit, "Merge commit".into(), false),
            ]
        );
        assert_eq!(
            editor.message_placeholder(),
            "Drafted from the 5 commits if left empty"
        );
        model.toggle_merge_push();
        model.toggle_merge_remove_worktree();
        assert_eq!(
            sent(model.submit_merge("  ")),
            WireCommand::RunGitAction {
                thread_id,
                action: WireGitAction::Merge {
                    strategy: WireMergeStrategy::Squash,
                    push: true,
                    remove_worktree: false,
                },
                message: None,
                new_branch: false,
            },
            "an empty message is drafted by the daemon"
        );
        assert_eq!(model.merge_editor(), None);

        model.click_git(GitChoice::MergeLocally);
        model.choose_merge_strategy(WireMergeStrategy::Rebase);
        let editor = model.merge_editor().unwrap();
        assert_eq!(editor.submit_label(), "Rebase onto main");
        assert!(!editor.takes_message());
        assert!(matches!(
            sent(model.submit_merge("ignored")),
            WireCommand::RunGitAction { message: None, .. }
        ));
    }

    /// Once merged and removed, the thread has no git button.
    #[test]
    fn a_removed_worktree_has_no_git_button() {
        let model = in_worktree(WireWorktreeStatus::Removed {
            path: "C:/wt/app/thread-4".into(),
        });
        assert_eq!(model.git_bar(), None);
        assert_eq!(
            model.worktree_hint().unwrap().text,
            "oneiric/thread-4 · merged, worktree removed"
        );
    }
}
