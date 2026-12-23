//! Where the selected thread works, for the title bar
//! ([`crate::view_model::title_bar`]).

use oneiric_protocol::WireWorktreeStatus;
use oneiric_protocol::git::WireGitStatus;

use super::WorkspaceModel;
use crate::view_model::title_bar::{Checkout, TitleBarPreferences};

impl WorkspaceModel {
    /// The selected thread's worktree and branch as `preferences` show
    /// them; `None` for a draft, until its git status is known, in no
    /// repository, and while it has no worktree to work in yet.
    pub fn checkout(&self, preferences: &TitleBarPreferences) -> Option<Checkout> {
        let id = self.selected_thread()?;
        let thread = self.thread(id)?;
        if self.changes.thread_id() != Some(id) {
            return None;
        }
        let WireGitStatus::Repository(repo) = self.changes.status()? else {
            return None;
        };
        let (folder, own_worktree) = match &thread.worktree {
            Some(worktree) => match &worktree.status {
                WireWorktreeStatus::Ready { path } | WireWorktreeStatus::SettingUp { path, .. } => {
                    (path.as_str(), true)
                }
                WireWorktreeStatus::Creating | WireWorktreeStatus::Failed { .. } => return None,
            },
            None => (self.project(thread.project_id?)?.root.as_str(), false),
        };
        Checkout::new(folder, own_worktree, repo, preferences)
    }
}

#[cfg(test)]
mod tests {
    use oneiric_protocol::ThreadId;

    use super::*;
    use crate::view_model::changes::fixture_status;

    const FOLDER: &str = "C:\\oneiric\\worktrees\\app\\thread-4";

    fn worktree(model: &WorkspaceModel) -> Option<String> {
        let checkout = model.checkout(&TitleBarPreferences::default())?;
        Some(checkout.worktree.unwrap().text)
    }

    /// `model`'s selected thread, its git status read.
    fn with_status(mut model: WorkspaceModel, status: WireGitStatus) -> WorkspaceModel {
        let id = model.selected_thread().unwrap();
        model.changes_mut().show(Some(id));
        model.changes_mut().set(id, status);
        model
    }

    fn in_worktree(status: WireWorktreeStatus) -> WorkspaceModel {
        with_status(
            WorkspaceModel::fixture_with_worktree(status),
            fixture_status(),
        )
    }

    #[test]
    fn a_thread_says_where_it_works_once_its_status_is_known() {
        let mut model = WorkspaceModel::fixture_with_projects();
        assert_eq!(worktree(&model), None, "a draft");
        model.select_thread(ThreadId::new(4));
        assert_eq!(worktree(&model), None, "nothing read yet");
        let model = with_status(model, fixture_status());
        assert_eq!(worktree(&model).as_deref(), Some("main"));
        let model = with_status(model, WireGitStatus::NotARepository);
        assert_eq!(worktree(&model), None, "no repository");
    }

    #[test]
    fn a_worktree_shows_from_when_it_is_there() {
        let path = FOLDER.to_owned();
        let ready = WireWorktreeStatus::Ready { path: path.clone() };
        assert_eq!(worktree(&in_worktree(ready)).as_deref(), Some("thread-4"));
        let script = "pnpm install".to_owned();
        let setting_up = WireWorktreeStatus::SettingUp { path, script };
        assert_eq!(
            worktree(&in_worktree(setting_up)).as_deref(),
            Some("thread-4")
        );
        assert_eq!(worktree(&in_worktree(WireWorktreeStatus::Creating)), None);
    }
}
