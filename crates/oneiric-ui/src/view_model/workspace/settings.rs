//! What the daemon's settings say for threads with no choice of their own,
//! as each project has them (ADR 0028): the daemon puts a project's together
//! with the user's, and a thread follows those of the project it is in.

use std::collections::HashMap;

use oneiric_protocol::ProjectId;
use oneiric_protocol::settings::{ClaudePermissionMode, ProjectSettings, Settings};

use super::{Selection, WorkspaceModel};

/// The settings the workspace shows or goes by, for the threads of one
/// project, or of none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Followed {
    /// `providers.claude.model`, unless blank.
    pub model: Option<String>,
    /// `providers.claude.permissionMode`.
    pub mode: ClaudePermissionMode,
    /// `providers.claude.autoResume`, once the daemon has said.
    pub auto_resume: Option<bool>,
    /// `git.confirmDefaultBranchCommit`: whether the git button asks before
    /// committing on the default branch.
    pub commit_guard: bool,
}

impl Default for Followed {
    /// Before the daemon has sent its settings.
    fn default() -> Self {
        Self {
            auto_resume: None,
            ..Self::from(&Settings::default())
        }
    }
}

impl From<&Settings> for Followed {
    fn from(settings: &Settings) -> Self {
        let claude = &settings.providers.claude;
        let model = claude.model.clone();
        Self {
            model: model.filter(|model| !model.trim().is_empty()),
            mode: claude.permission_mode,
            auto_resume: Some(claude.auto_resume),
            commit_guard: settings.git.confirm_default_branch_commit,
        }
    }
}

/// The user's settings, and each project's.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct ThreadSettings {
    users: Followed,
    projects: HashMap<ProjectId, Followed>,
}

impl ThreadSettings {
    /// What a thread in `project` follows. One the daemon has not sent the
    /// settings of yet has the user's meanwhile.
    pub(super) fn of(&self, project: Option<ProjectId>) -> &Followed {
        project
            .and_then(|id| self.projects.get(&id))
            .unwrap_or(&self.users)
    }
}

impl WorkspaceModel {
    /// The daemon's settings, the user's and as each of `projects` has them.
    pub fn set_settings(&mut self, users: &Settings, projects: &[ProjectSettings]) {
        self.settings = ThreadSettings {
            users: users.into(),
            projects: projects
                .iter()
                .map(|project| (project.project_id, (&project.settings).into()))
                .collect(),
        };
    }

    /// What the selected thread, or the draft's, follows.
    pub(super) fn selected_settings(&self) -> &Followed {
        let project = match self.selection {
            Selection::Draft(group) => group.project_id(),
            Selection::Thread(id) => self.thread(id).and_then(|thread| thread.project_id),
        };
        self.settings.of(project)
    }
}

#[cfg(test)]
mod tests {
    use super::super::Group;
    use super::*;

    /// The composer's pickers and the auto-resume menu show what the
    /// thread's own project has, a draft's too.
    #[test]
    fn a_thread_follows_its_projects_settings() {
        let mut model = WorkspaceModel::fixture_with_projects();
        let (threads, projects) = (model.threads().to_vec(), model.projects().to_vec());
        let inside = threads.iter().find(|t| t.project_id.is_some()).unwrap();
        let project = inside.project_id.unwrap();
        let other = projects.iter().find(|p| p.id != project).unwrap().id;
        let mut own = Settings::default();
        own.providers.claude.permission_mode = ClaudePermissionMode::Plan;
        own.providers.claude.auto_resume = false;
        own.git.confirm_default_branch_commit = false;
        let sent = ProjectSettings {
            project_id: project,
            settings: own,
            status: Vec::new(),
            own_variables: Vec::new(),
            problems: Vec::new(),
        };
        model.set_settings(&Settings::default(), &[sent]);

        for (group, mode) in [
            (Group::Project(project), "Plan"),
            (Group::Project(other), "Supervised"),
            (Group::NoProject, "Supervised"),
        ] {
            model.start_draft(group);
            assert_eq!(model.mode_choice().label, mode, "{group:?}");
        }
        model.select_thread(inside.id);
        assert!(!model.selected_settings().commit_guard);
        let follows = |model: &WorkspaceModel| model.settings.of(Some(project)).auto_resume;
        assert_eq!(follows(&model), Some(false));
        assert_eq!(model.settings.of(None).auto_resume, Some(true));
    }
}
