//! Whom the window's settings are for (ADR 0028): every project, or one
//! project, whose overrides then show in place of the user's settings.
//!
//! The daemon sends what applies in each project already put together, so
//! nothing is merged here: with a project chosen, rows show its values and
//! its statuses, and a write names the project.

use oneiric_protocol::ProjectId;
use oneiric_protocol::settings::{ProjectSettings, SettingStatus};

use super::{Row, SettingsModel};
use crate::view_model::ProjectRow;

/// What the scope bar and its menu call every project together.
pub const ALL_PROJECTS: &str = "All projects";
/// What the bar says before the machine and the project.
pub const APPLYING: &str = "Applying settings for";
/// The machine's name until the daemon has said it: it serves this one.
const THIS_MACHINE: &str = "this machine";

/// What a page none of whose rows a project can change says at its top, and
/// what such a row says on a page that has others.
pub const EVERY_PROJECT_PAGE: &str = "These settings apply to every project.";
const EVERY_PROJECT_ROW: &str = "Applies to every project.";

/// Whom the settings shown are for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum SettingsScope {
    /// The user's own settings, which every project has unless it
    /// overrides them.
    #[default]
    AllProjects,
    Project(ProjectId),
}

impl SettingsScope {
    pub fn project(self) -> Option<ProjectId> {
        match self {
            Self::AllProjects => None,
            Self::Project(id) => Some(id),
        }
    }
}

/// One choice of scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeOption {
    pub scope: SettingsScope,
    pub label: String,
    pub selected: bool,
}

/// The bar at the top of the page: "Applying settings for ‹machine› /
/// ‹project›".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeBar {
    pub machine: String,
    /// The choice in effect.
    pub label: String,
    /// Every choice, all projects first.
    pub options: Vec<ScopeOption>,
}

/// What a row says of the projects it reaches, besides the scope shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reach {
    /// With a project chosen: no project can have this for itself.
    EveryProject,
    /// With all projects: these have their own value instead, each by its
    /// name.
    OverriddenIn(Vec<ScopeOption>),
}

impl Reach {
    pub fn text(&self) -> String {
        match self {
            Self::EveryProject => EVERY_PROJECT_ROW.to_owned(),
            Self::OverriddenIn(projects) => match &projects[..] {
                [one] => format!("Overridden in {}", one.label),
                [one, other] => format!("Overridden in {} and {}", one.label, other.label),
                many => format!("Overridden in {} projects", many.len()),
            },
        }
    }
}

/// One project's settings, as the daemon last sent them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ProjectShown {
    pub(super) id: ProjectId,
    /// As the file would spell them, to read a setting by its key.
    pub(super) values: serde_json::Value,
    status: Vec<SettingStatus>,
    own_variables: Vec<String>,
    /// About its whole entry in the file.
    pub(super) problems: Vec<String>,
}

impl ProjectShown {
    pub(super) fn status_of(&self, key: &str) -> Option<&SettingStatus> {
        self.status.iter().find(|status| status.key == key)
    }

    /// The variable `name` is the project's own, not the user's.
    pub(super) fn owns(&self, name: &str) -> bool {
        self.own_variables.iter().any(|own| own == name)
    }
}

/// A project the window can show the settings of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Choice {
    id: ProjectId,
    label: String,
}

impl SettingsModel {
    /// The name of the machine the daemon runs on, as it says on
    /// connecting.
    pub fn set_machine(&mut self, host: String) {
        self.machine = Some(host);
    }

    /// The projects there are, as the daemon's rows have them; archived ones
    /// are left out. If the one chosen is not among them any more, the
    /// window goes back to all projects.
    pub fn set_projects(&mut self, projects: &[ProjectRow]) {
        let listed: Vec<&ProjectRow> = projects.iter().filter(|row| !row.archived).collect();
        let same_name = |row: &ProjectRow| {
            let named = listed.iter().filter(|other| other.name == row.name);
            named.count() > 1
        };
        let mut choices: Vec<Choice> = listed
            .iter()
            .map(|row| Choice {
                id: row.id,
                label: if same_name(row) {
                    format!("{} ({})", row.name, row.root)
                } else {
                    row.name.clone()
                },
            })
            .collect();
        choices.sort_by_cached_key(|choice| (choice.label.to_lowercase(), choice.id));
        self.projects = choices;
        self.set_scope(self.scope);
    }

    /// What applies in each project, as the daemon sent it with the
    /// settings ([`Self::show`]).
    pub fn show_projects(&mut self, projects: Vec<ProjectSettings>) {
        if let Some(shown) = &mut self.shown {
            let project = |project: ProjectSettings| ProjectShown {
                id: project.project_id,
                values: serde_json::to_value(&project.settings).unwrap_or_default(),
                status: project.status,
                own_variables: project.own_variables,
                problems: project.problems,
            };
            shown.projects = projects.into_iter().map(project).collect();
        }
    }

    pub fn scope(&self) -> SettingsScope {
        self.scope
    }

    /// Show the settings for `scope`; all projects', if it is a project
    /// there is not.
    pub fn set_scope(&mut self, scope: SettingsScope) {
        let there = scope
            .project()
            .is_none_or(|id| self.projects.iter().any(|choice| choice.id == id));
        self.scope = if there {
            scope
        } else {
            SettingsScope::AllProjects
        };
    }

    pub fn scope_bar(&self) -> ScopeBar {
        let all = ScopeOption {
            scope: SettingsScope::AllProjects,
            label: ALL_PROJECTS.to_owned(),
            selected: self.scope == SettingsScope::AllProjects,
        };
        let options: Vec<ScopeOption> = std::iter::once(all)
            .chain(self.projects.iter().map(|choice| self.option(choice)))
            .collect();
        let selected = options.iter().find(|option| option.selected);
        ScopeBar {
            machine: self.machine.as_deref().unwrap_or(THIS_MACHINE).to_owned(),
            label: selected.map_or_else(String::new, |option| option.label.clone()),
            options,
        }
    }

    fn option(&self, choice: &Choice) -> ScopeOption {
        let scope = SettingsScope::Project(choice.id);
        ScopeOption {
            scope,
            label: choice.label.clone(),
            selected: self.scope == scope,
        }
    }

    /// With a project chosen: its settings, once the daemon has sent them.
    pub(super) fn chosen_project(&self) -> Option<&ProjectShown> {
        self.project_shown(self.scope.project()?)
    }

    fn project_shown(&self, id: ProjectId) -> Option<&ProjectShown> {
        self.shown.as_ref()?.project(id)
    }

    /// The projects whose settings concern what is shown: the one chosen, or
    /// every one.
    pub(super) fn projects_in_scope(&self) -> impl Iterator<Item = &ProjectShown> {
        self.projects
            .iter()
            .filter(|choice| self.scope.project().is_none_or(|id| id == choice.id))
            .filter_map(|choice| self.project_shown(choice.id))
    }

    /// Whether the row at `key` cannot be changed for the project chosen: it
    /// is this app's, or a setting no project can override.
    pub fn is_for_every_project(&self, key: &str) -> bool {
        let can_differ = self.definition(key).is_some_and(|def| def.per_project);
        self.scope.project().is_some() && !can_differ
    }

    /// `row` as it stands in the scope shown: with a project chosen, one it
    /// cannot override only shows.
    pub(super) fn in_scope(&self, mut row: Row) -> Row {
        if self.is_for_every_project(&row.key) {
            row.enabled = false;
            row.modified = false;
            row.reach = Some(Reach::EveryProject);
        } else if self.scope == SettingsScope::AllProjects {
            let overriding: Vec<ScopeOption> = self
                .projects
                .iter()
                .filter(|choice| {
                    self.project_shown(choice.id)
                        .and_then(|project| project.status_of(&row.key))
                        .is_some_and(|status| status.set_in_file)
                })
                .map(|choice| self.option(choice))
                .collect();
            row.reach = (!overriding.is_empty()).then_some(Reach::OverriddenIn(overriding));
        }
        row
    }

    /// What the page of `rows` says at its top, if no project can change any
    /// of them: said once, so no row says it too.
    pub(super) fn page_note(&self, rows: &mut [Row]) -> Option<&'static str> {
        let every = Some(Reach::EveryProject);
        if self.scope.project().is_none() || rows.iter().any(|row| row.reach != every) {
            return None;
        }
        for row in rows {
            row.reach = None;
        }
        Some(EVERY_PROJECT_PAGE)
    }
}

#[cfg(test)]
mod tests {
    use oneiric_protocol::settings::{Settings, TerminalShell};
    use serde_json::{Value, json};

    use super::super::{
        ClientPreferences, Page, PathValue, RowControl, SectionId, SettingWrite, SettingsChange,
        THEME_KEY,
    };
    use super::*;
    use crate::view_model::{ConnectionStatus, ThemeId};

    const WEB: ProjectId = ProjectId::new(1);
    const API: ProjectId = ProjectId::new(2);
    const SCRIPT: &str = "git.setupScript";
    const GUARD: &str = "git.confirmDefaultBranchCommit";
    const MODEL: &str = "providers.claude.model";
    const ENV: &str = "terminal.env";

    fn page(model: &SettingsModel, section: SectionId) -> Page {
        model.page(section, "", ClientPreferences::default())
    }

    fn row(model: &SettingsModel, section: SectionId, key: &str) -> Row {
        let rows = page(model, section).rows;
        rows.into_iter().find(|row| row.key == key).unwrap()
    }

    fn write_of(change: Option<SettingsChange>) -> SettingWrite {
        match change {
            Some(SettingsChange::Write { write, .. }) => write,
            other => panic!("expected a write, got {other:?}"),
        }
    }

    fn acme() -> SettingsModel {
        SettingsModel::fixture_with_projects()
    }

    /// The same with acme-web chosen, whose setup script, model and one
    /// variable are its own.
    fn chosen() -> SettingsModel {
        let mut model = acme();
        model.set_scope(SettingsScope::Project(WEB));
        model
    }

    #[test]
    fn the_bar_names_the_machine_and_offers_every_project_by_name() {
        let mut model = SettingsModel::default();
        assert_eq!(model.scope_bar().machine, "this machine");
        model.set_machine("STUDIO".into());
        let row = |id, name: &str, archived| ProjectRow {
            id: ProjectId::new(id),
            name: name.into(),
            root: format!("C:/code/{id}"),
            archived,
            new_threads_in_worktree: false,
        };
        model.set_projects(&[
            row(1, "web", false),
            row(2, "Api", false),
            row(3, "old", true),
            row(4, "web", false),
        ]);
        let bar = model.scope_bar();
        assert_eq!(bar.machine, "STUDIO");
        assert_eq!(bar.label, ALL_PROJECTS);
        let labels: Vec<&str> = bar.options.iter().map(|o| o.label.as_str()).collect();
        // Two of a name are told apart.
        assert_eq!(
            labels,
            [ALL_PROJECTS, "Api", "web (C:/code/1)", "web (C:/code/4)"]
        );
        model.set_scope(SettingsScope::Project(ProjectId::new(2)));
        let bar = model.scope_bar();
        assert_eq!(bar.label, "Api");
        assert!(bar.options[1].selected && !bar.options[0].selected);
    }

    #[test]
    fn a_project_that_goes_leaves_all_projects() {
        let mut model = chosen();
        assert_eq!(model.scope(), SettingsScope::Project(WEB));
        model.set_projects(&[]);
        assert_eq!(model.scope(), SettingsScope::AllProjects);
        model.set_scope(SettingsScope::Project(WEB));
        assert_eq!(model.scope(), SettingsScope::AllProjects);
    }

    #[test]
    fn with_a_project_chosen_rows_show_what_applies_there() {
        let model = chosen();
        let script = row(&model, SectionId::SourceControl, SCRIPT);
        let set = |line: &str| RowControl::Command(PathValue::Set(line.into()));
        assert_eq!(script.control, set("pnpm install"));
        assert!(script.modified && script.enabled);
        assert_eq!(script.reach, None);
        // Inherited: not modified, though the user's own is.
        let guard = row(&model, SectionId::SourceControl, GUARD);
        assert_eq!(guard.control, RowControl::Switch(Some(false)));
        assert!(!guard.modified && guard.enabled);

        let model = acme();
        let script = row(&model, SectionId::SourceControl, SCRIPT);
        assert_eq!(script.control, set("npm ci"));
        assert!(row(&model, SectionId::SourceControl, GUARD).modified);
    }

    /// What goes with a choice goes by the project's choice.
    #[test]
    fn a_projects_shell_brings_up_its_program() {
        let mut model = acme();
        let program = |model: &SettingsModel| {
            let rows = page(model, SectionId::Terminal).rows;
            rows.iter().any(|row| row.key == "terminal.program")
        };
        let mut settings = Settings::default();
        settings.terminal.shell = TerminalShell::Program;
        model.show_projects(vec![ProjectSettings {
            project_id: WEB,
            settings,
            status: Vec::new(),
            own_variables: Vec::new(),
            problems: Vec::new(),
        }]);
        assert!(!program(&model));
        model.set_scope(SettingsScope::Project(WEB));
        assert!(program(&model));
        // Still, while the daemon is away.
        model.set_status(ConnectionStatus::Disconnected("gone".into()));
        assert!(program(&model));
    }

    #[test]
    fn a_choice_and_a_reset_are_the_projects() {
        let mut model = chosen();
        assert_eq!(
            write_of(model.set_text(SCRIPT, "bun install")),
            SettingWrite {
                key: SCRIPT.into(),
                value: Some("bun install".into()),
                project: Some(WEB),
                expected_version: "v1".into(),
            }
        );
        let mut model = chosen();
        let write = write_of(model.reset(SCRIPT, ClientPreferences::default()));
        assert_eq!((write.project, write.value), (Some(WEB), None));
        // Nothing of the project's to reset, whatever the user has.
        let mut model = chosen();
        assert_eq!(model.reset(GUARD, ClientPreferences::default()), None);
        let mut model = acme();
        let write = write_of(model.reset(GUARD, ClientPreferences::default()));
        assert_eq!((write.project, write.value), (None, None));
    }

    /// Cleared where the user has a value, a setting is none for the
    /// project; Reset is what goes back to the user's.
    #[test]
    fn a_project_can_go_without_the_users_value() {
        let mut model = chosen();
        let write = write_of(model.set_text(SCRIPT, " "));
        assert_eq!(write.value, Some(Value::Null));
        // Where the user has none there is nothing to go without.
        let mut model = chosen();
        assert_eq!(write_of(model.set_text(MODEL, "")).value, None);
        // For the user, cleared is unset.
        let mut model = acme();
        assert_eq!(write_of(model.set_text(SCRIPT, "")).value, None);
    }

    #[test]
    fn what_no_project_can_override_only_shows() {
        let mut model = chosen();
        let path = row(&model, SectionId::Providers, "providers.claude.path");
        assert!(!path.enabled && !path.modified);
        assert_eq!(path.reach.unwrap().text(), "Applies to every project.");
        assert!(row(&model, SectionId::Providers, MODEL).enabled);
        assert_eq!(page(&model, SectionId::Providers).note, None);
        let current = ClientPreferences::default();
        for (key, value) in [
            ("providers.claude.path", "C:/claude.exe"),
            (THEME_KEY, ThemeId::Graphite.id()),
        ] {
            assert_eq!(model.choose(key, value, current.clone()), None, "{key}");
            assert_eq!(model.reset(key, current.clone()), None, "{key}");
        }
        for key in ["terminal.copyOnSelect", "terminal.restore"] {
            for on in [true, false] {
                assert_eq!(model.set_switch(key, on, &current), None, "{key}");
            }
        }
        for key in ["terminal.fontSize", "terminal.maxScrollHistoryLines"] {
            assert_eq!(model.type_value(key, "20", &current), None, "{key}");
        }
        assert_eq!(model.notice(), None);
    }

    /// A page of nothing else says so once, at its top.
    #[test]
    fn a_page_for_every_project_says_so_once() {
        let model = chosen();
        let appearance = page(&model, SectionId::Appearance);
        assert_eq!(appearance.note, Some(EVERY_PROJECT_PAGE));
        assert!(
            appearance
                .rows
                .iter()
                .all(|row| row.reach.is_none() && !row.enabled)
        );
        assert_eq!(page(&acme(), SectionId::Appearance).note, None);
        let search = |query| model.page(SectionId::General, query, ClientPreferences::default());
        assert_eq!(search("scrollback").note, Some(EVERY_PROJECT_PAGE));
        // One that finds nothing has nothing to say it of.
        assert_eq!(search("nothing like it").note, None);
    }

    #[test]
    fn a_row_says_which_projects_override_it() {
        let model = acme();
        let reach = |key| row(&model, SectionId::SourceControl, key).reach;
        assert_eq!(reach(GUARD), None);
        let script = reach(SCRIPT).unwrap();
        assert_eq!(script.text(), "Overridden in acme-web");
        let model = row(&model, SectionId::Providers, MODEL).reach.unwrap();
        assert_eq!(model.text(), "Overridden in acme-web and billing-api");
        let Reach::OverriddenIn(projects) = script else {
            panic!("overridden");
        };
        assert_eq!(projects[0].scope, SettingsScope::Project(WEB));
        let several = |labels: &[&str]| {
            let option = |label: &&str| ScopeOption {
                label: (*label).to_owned(),
                ..projects[0].clone()
            };
            Reach::OverriddenIn(labels.iter().map(option).collect()).text()
        };
        assert_eq!(several(&["a", "b", "c"]), "Overridden in 3 projects");
    }

    /// The project's variables are its own to change; the user's show
    /// beside them.
    #[test]
    fn a_projects_variables_are_written_without_the_users() {
        let variables = |model: &SettingsModel| match row(model, SectionId::Terminal, ENV).control {
            RowControl::Variables(Some(variables)) => variables,
            other => panic!("no variables: {other:?}"),
        };
        let pair = |name: &str, value: &str| (name.to_owned(), value.to_owned());
        let mut model = chosen();
        let shown = variables(&model);
        assert_eq!(shown.own, [pair("NODE_ENV", "development")]);
        assert_eq!(shown.inherited, [pair("EDITOR", "zed --wait")]);
        let write = write_of(model.set_variable(ENV, "PORT", Some("3000")));
        assert_eq!(
            write.value,
            Some(json!({ "NODE_ENV": "development", "PORT": "3000" }))
        );
        // The user's is not the project's to remove.
        let mut model = chosen();
        assert_eq!(model.set_variable(ENV, "EDITOR", None), None);
        let users = variables(&acme());
        assert_eq!(users.own, [pair("EDITOR", "zed --wait")]);
        assert_eq!(users.inherited, []);
    }

    /// What is wrong with a project's override shows with it chosen, and,
    /// since the file is the user's, with all projects; not in another's.
    #[test]
    fn a_projects_problem_shows_in_its_scope_and_in_all() {
        let mut model = acme();
        let problem = "`git.setupScript` for C:/code/acme-web: 3";
        let project = |project_id, problems: Vec<String>| ProjectSettings {
            project_id,
            settings: Settings::default(),
            status: vec![SettingStatus {
                key: SCRIPT.into(),
                set_in_file: false,
                problems,
                overridden_by: None,
            }],
            own_variables: Vec::new(),
            problems: Vec::new(),
        };
        model.show_projects(vec![
            project(WEB, vec![problem.into()]),
            project(API, Vec::new()),
        ]);
        let shows = |model: &SettingsModel| {
            let place = (SectionId::General, None);
            let sections = model.sections(place, &Default::default(), "");
            let dotted = sections.iter().any(|section| section.has_problem);
            (page(model, SectionId::SourceControl).problems, dotted)
        };
        assert_eq!(shows(&model), (vec![problem.to_owned()], true));
        model.set_scope(SettingsScope::Project(WEB));
        assert_eq!(shows(&model), (vec![problem.to_owned()], true));
        model.set_scope(SettingsScope::Project(API));
        assert_eq!(shows(&model), (Vec::new(), false));
    }

    /// Until the daemon has sent a new project's settings, nothing is known
    /// of them, and nothing is taken for the user's.
    #[test]
    fn a_project_with_no_settings_yet_shows_none() {
        let mut model = chosen();
        model.show_projects(Vec::new());
        let script = row(&model, SectionId::SourceControl, SCRIPT);
        assert_eq!(script.control, RowControl::Command(PathValue::Unknown));
        assert!(!script.enabled);
        assert_eq!(model.set_text(SCRIPT, "x"), None);
    }

    #[test]
    fn a_search_works_in_a_project_too() {
        let found = chosen().page(
            SectionId::General,
            "setup scr",
            ClientPreferences::default(),
        );
        assert_eq!(found.rows.len(), 1);
        assert_eq!(
            found.rows[0].control,
            RowControl::Command(PathValue::Set("pnpm install".into()))
        );
    }
}
