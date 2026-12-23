//! What the settings file overrides for a project: its entry under
//! [`PROJECTS_KEY`], by the project's folder (ADR 0028).
//!
//! An entry is laid over the user's settings as the file is read, one
//! override at a time: one that cannot be used costs only itself, and the
//! project then has the user's own setting. Which folders are projects is
//! not known here: an entry is read whatever it names, and whoever knows the
//! projects asks for theirs ([`Loaded::settings_for`]).

use std::collections::HashSet;
use std::fmt;

use oneiric_protocol::settings::{PROJECTS_KEY, SettingControl, SettingDefinition, Settings};
use serde_json::{Map, Value};

use crate::{Loaded, Problem, SettingState, definitions, lookup, states, within};

/// A project's entry in the settings file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectOverrides {
    /// The folder, as the file has it.
    folder: String,
    /// What applies in the project: the user's settings with its overrides.
    settings: Settings,
    /// The settings it overrides, as dotted keys in setting order.
    set: Vec<String>,
    /// The overrides that could be used, as the file has them.
    values: Value,
    problems: Vec<Problem>,
}

impl ProjectOverrides {
    /// The value it overrides the setting at dotted `key` with.
    pub(crate) fn value(&self, key: &str) -> Option<&Value> {
        lookup(&self.values, key)
    }

    /// What could not be used of the entry, in the order it was found.
    pub fn problems(&self) -> &[Problem] {
        &self.problems
    }

    /// The names the entry gives in settings that are merged by name
    /// (`terminal.env`), rather than having them from the user.
    pub fn own_variables(&self) -> Vec<String> {
        definitions()
            .iter()
            .filter(|setting| merges(setting))
            .filter_map(|setting| self.value(&setting.key)?.as_object())
            .flat_map(|variables| variables.keys().cloned())
            .collect()
    }

    /// The problems that concern the whole entry rather than one setting.
    pub fn entry_problems(&self) -> impl Iterator<Item = &Problem> {
        self.problems.iter().filter(
            |problem| !matches!(problem, Problem::Override(refused) if refused.key.is_some()),
        )
    }
}

/// Why some or all of a project's entry was not used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefusedOverride {
    /// The project's folder, as the file has it.
    pub folder: String,
    /// The setting, or the group of them; `None` for the whole entry.
    pub key: Option<String>,
    pub why: Refusal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// It cannot be read so: the project has the user's.
    Invalid(String),
    /// The setting is not one a project can override.
    NotPerProject,
    /// An earlier entry (this one) names the same folder.
    SameFolder(String),
}

impl fmt::Display for RefusedOverride {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let folder = &self.folder;
        match &self.key {
            Some(key) => write!(f, "`{key}` for {folder}: ")?,
            None => write!(f, "`{PROJECTS_KEY}` entry for {folder}: ")?,
        }
        match &self.why {
            Refusal::Invalid(message) => write!(f, "{message}; using your own setting"),
            Refusal::NotPerProject => write!(f, "{NOT_PER_PROJECT}; ignored"),
            Refusal::SameFolder(other) => {
                write!(f, "{other} names the same folder; using only that entry")
            }
        }
    }
}

pub(crate) const NOT_PER_PROJECT: &str = "this setting applies to every project";

impl Loaded {
    /// The settings that apply in the project at `root`, or, with none, in
    /// a thread of no project: the user's own.
    pub fn settings_for(&self, root: Option<&str>) -> &Settings {
        root.and_then(|root| self.overrides_for(root))
            .map_or(&self.settings, |project| &project.settings)
    }

    /// The entry of the project at `root`, if the file has one.
    pub fn overrides_for(&self, root: &str) -> Option<&ProjectOverrides> {
        self.projects
            .iter()
            .find(|project| same_folder(&project.folder, root))
    }

    /// Every setting as it stands for the project at `root`: whether the
    /// file overrides it for the project, and the problems with that.
    pub fn project_states(&self, root: &str) -> Vec<SettingState> {
        match self.overrides_for(root) {
            Some(project) => states(&project.set, &project.problems),
            None => states(&[], &[]),
        }
    }
}

/// Whether `setting`'s value for a project adds to the user's by name.
pub(crate) fn merges(setting: &SettingDefinition) -> bool {
    setting.control == SettingControl::Variables
}

/// Whether two paths name the same folder: slashes either way, at the end or
/// not, and in any case where file systems ignore it by default (Windows and
/// macOS). `oneiric-core` compares projects' folders the same way.
pub(crate) fn same_folder(a: &str, b: &str) -> bool {
    folder_key(a) == folder_key(b)
}

fn folder_key(path: &str) -> String {
    let unified = path.trim().replace('\\', "/");
    let unified = match unified.trim_end_matches('/') {
        // The root of the file system.
        "" if !unified.is_empty() => "/",
        folder => folder,
    };
    if cfg!(any(windows, target_os = "macos")) {
        unified.to_lowercase()
    } else {
        unified.to_owned()
    }
}

/// The projects' entries in `file`, laid over `settings` (the user's), and
/// a problem if they are not entries at all.
pub(crate) fn read(file: &Value, settings: &Settings) -> (Vec<ProjectOverrides>, Option<Problem>) {
    let entries = match file.get(PROJECTS_KEY) {
        None => return (Vec::new(), None),
        Some(Value::Object(entries)) => entries,
        Some(_) => return (Vec::new(), Some(Problem::Projects)),
    };
    let user = serde_json::to_value(settings).unwrap_or_default();
    // Sorted: which of two entries for a folder counts must not depend on
    // how the parser keeps them.
    let mut entries: Vec<(&String, &Value)> = entries.iter().collect();
    entries.sort_by_key(|(folder, _)| *folder);
    let mut projects: Vec<ProjectOverrides> = Vec::new();
    for (folder, entry) in entries {
        if let Some(first) = projects
            .iter_mut()
            .find(|project| same_folder(&project.folder, folder))
        {
            let why = Refusal::SameFolder(first.folder.clone());
            let problem = refused(folder, None, why);
            first.problems.push(problem);
            continue;
        }
        projects.push(overrides(folder, entry, settings, &user));
    }
    (projects, None)
}

fn refused(folder: &str, key: Option<&str>, why: Refusal) -> Problem {
    Problem::Override(RefusedOverride {
        folder: folder.to_owned(),
        key: key.map(str::to_owned),
        why,
    })
}

/// `entry`, `folder`'s, laid over `settings`, which `user` holds as the file
/// would spell them.
fn overrides(folder: &str, entry: &Value, settings: &Settings, user: &Value) -> ProjectOverrides {
    let mut project = ProjectOverrides {
        folder: folder.to_owned(),
        settings: settings.clone(),
        set: Vec::new(),
        values: Value::Object(Map::new()),
        problems: Vec::new(),
    };
    if !entry.is_object() {
        let why = Refusal::Invalid("it must be an object".into());
        project.problems.push(refused(folder, None, why));
        return project;
    }
    let mut bad_groups = HashSet::new();
    let mut together = user.clone();
    for setting in definitions() {
        let key = setting.key.as_str();
        if let Some(group) = group_that_is_none(entry, key) {
            if bad_groups.insert(group) {
                let why = Refusal::Invalid("it must be an object to hold settings".into());
                project.problems.push(refused(folder, Some(group), why));
            }
            continue;
        }
        let Some(value) = lookup(entry, key) else {
            continue;
        };
        let read = match setting.per_project {
            true => takes(user, key, value).map_err(Refusal::Invalid),
            false => Err(Refusal::NotPerProject),
        };
        if let Err(why) = read {
            project.problems.push(refused(folder, Some(key), why));
            continue;
        }
        let applied = match (merges(setting), lookup(user, key)) {
            (true, Some(users)) => merged(users, value),
            _ => value.clone(),
        };
        put(&mut together, key, applied);
        put(&mut project.values, key, value.clone());
        project.set.push(key.to_owned());
    }
    // Each value was read by itself, so together they read too.
    if let Ok(settings) = serde_json::from_value(together) {
        project.settings = settings;
    }
    project
}

/// The group on the way to the setting at `key` that `entry` holds as
/// something else than an object, if one is.
fn group_that_is_none<'a>(entry: &Value, key: &'a str) -> Option<&'a str> {
    key.match_indices('.')
        .map(|(end, _)| &key[..end])
        .find(|group| lookup(entry, group).is_some_and(|value| !value.is_object()))
}

/// Whether the setting at `key` can have `value`, or why not.
fn takes(user: &Value, key: &str, value: &Value) -> Result<(), String> {
    let mut with = user.clone();
    put(&mut with, key, value.clone());
    match serde_path_to_error::deserialize::<_, Settings>(&with) {
        Ok(_) => Ok(()),
        Err(err) => {
            let found = err.path().to_string();
            // A bad part of the value (an entry of a map).
            Err(match found != key && within(&found, key) {
                true => format!("at `{found}`: {}", err.inner()),
                false => err.inner().to_string(),
            })
        }
    }
}

/// The variables `users` with a project's `own` added, which win: a name
/// also when only its case differs, where the system takes those for one.
fn merged(users: &Value, own: &Value) -> Value {
    let (Some(users), Some(own)) = (users.as_object(), own.as_object()) else {
        return own.clone();
    };
    let replaced = |name: &str| {
        own.keys()
            .any(|other| other == name || (cfg!(windows) && other.eq_ignore_ascii_case(name)))
    };
    let kept = users.iter().filter(|(name, _)| !replaced(name));
    Value::Object(
        kept.chain(own)
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect(),
    )
}

/// Put `value` at dotted `key` in `values`, making the groups on the way.
fn put(values: &mut Value, key: &str, value: Value) {
    let mut node = values;
    for name in key.split('.') {
        if !node.is_object() {
            *node = Value::Object(Map::new());
        }
        let Value::Object(map) = node else { return };
        node = map.entry(name.to_owned()).or_insert(Value::Null);
    }
    *node = value;
}

#[cfg(test)]
mod tests {
    use oneiric_protocol::settings::{ClaudePermissionMode, TerminalShell};

    use super::*;
    use crate::parse;

    const ACME: &str = r"C:\code\acme";

    fn problems(loaded: &Loaded, root: &str) -> Vec<String> {
        let project = loaded.overrides_for(root).unwrap();
        project.problems.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn a_projects_override_wins_over_the_users_setting_and_that_over_the_default() {
        let loaded = parse(
            r#"{
                "git": { "setupScript": "npm ci" },
                "providers": { "claude": { "permissionMode": "plan" } },
                "projects": {
                    // ours
                    "C:\\code\\acme": {
                        "git": { "setupScript": "pnpm i" },
                        "providers": { "claude": { "model": "opus" } },
                    },
                },
            }"#,
        );
        assert_eq!(loaded.problems, []);
        let acme = loaded.settings_for(Some(ACME));
        assert_eq!(acme.git.setup_script.as_deref(), Some("pnpm i"));
        assert_eq!(acme.providers.claude.model.as_deref(), Some("opus"));
        assert_eq!(
            acme.providers.claude.permission_mode,
            ClaudePermissionMode::Plan
        );
        assert!(acme.providers.claude.auto_resume);
        // Nothing of it reaches another project, or a thread in none.
        for other in [Some(r"C:\code\other"), None] {
            assert_eq!(loaded.settings_for(other), &loaded.settings);
        }
        assert_eq!(loaded.settings.git.setup_script.as_deref(), Some("npm ci"));
        // Its status says which are the project's.
        let set = |root| -> Vec<String> {
            let states = loaded.project_states(root).into_iter();
            states.filter(|s| s.set_in_file).map(|s| s.key).collect()
        };
        assert_eq!(set(ACME), ["git.setupScript", "providers.claude.model"]);
        assert_eq!(set(r"C:\code\other"), Vec::<String>::new());
        assert_eq!(loaded.set_in_file.len(), 2, "{:?}", loaded.set_in_file);
    }

    #[test]
    fn folders_match_however_they_are_written() {
        for written in [ACME, "C:/code/acme", r"C:\code\acme\", "C:/code/acme//"] {
            assert!(same_folder(written, ACME), "{written}");
        }
        assert!(!same_folder(r"C:\code\acme-web", ACME));
        assert!(!same_folder(r"C:\code", ACME));
        assert!(same_folder("/", "/"));
        assert!(!same_folder("/", ""));
        let ignores_case = cfg!(any(windows, target_os = "macos"));
        assert_eq!(same_folder("c:/Code/ACME", ACME), ignores_case);
    }

    #[test]
    fn variables_are_added_to_the_users_and_win() {
        let loaded = parse(
            r#"{
                "terminal": { "env": { "A": "user", "B": "user" }, "arguments": ["-a", "-b"] },
                "projects": { "/p": { "terminal": {
                    "env": { "B": "project", "C": "project" }, "arguments": ["-c"]
                } } }
            }"#,
        );
        let terminal = &loaded.settings_for(Some("/p")).terminal;
        let env: Vec<_> = terminal.env.iter().collect();
        let pairs = [("A", "user"), ("B", "project"), ("C", "project")];
        assert_eq!(env.len(), pairs.len());
        for (name, value) in pairs {
            assert_eq!(terminal.env.get(name).map(String::as_str), Some(value));
        }
        let mut own = loaded.overrides_for("/p").unwrap().own_variables();
        own.sort();
        assert_eq!(own, ["B", "C"]);
        // Any other setting is replaced whole.
        assert_eq!(terminal.arguments, ["-c"]);
    }

    #[cfg(windows)]
    #[test]
    fn a_variable_wins_whatever_its_case() {
        let loaded = parse(
            r#"{
                "terminal": { "env": { "Path": "user" } },
                "projects": { "/p": { "terminal": { "env": { "PATH": "project" } } } }
            }"#,
        );
        let env = &loaded.settings_for(Some("/p")).terminal.env;
        assert_eq!(env.len(), 1, "{env:?}");
        assert_eq!(env["PATH"], "project");
    }

    /// `null` is how a project says "none" where the user has something.
    #[test]
    fn a_project_can_go_without_what_the_user_sets() {
        let loaded = parse(
            r#"{ "git": { "setupScript": "npm ci" },
                 "projects": { "/p": { "git": { "setupScript": null } } } }"#,
        );
        assert_eq!(
            loaded.settings_for(Some("/p")).git.setup_script,
            None::<String>
        );
        assert!(
            loaded
                .project_states("/p")
                .iter()
                .any(|s| s.key == "git.setupScript" && s.set_in_file)
        );
    }

    #[test]
    fn a_bad_override_costs_only_itself() {
        let loaded = parse(
            r#"{
                "terminal": { "shell": "program", "env": { "A": "user" } },
                "projects": {
                    "/p": {
                        "git": 3,
                        "terminal": { "shell": "fish", "env": { "A": 1 }, "detectVenv": false },
                        "providers": { "claude": { "model": "opus" } }
                    },
                    "/q": 7,
                    "/r": { "git": { "setupScript": "pnpm i" } }
                }
            }"#,
        );
        // Nothing of it is a problem with the user's settings.
        assert_eq!(loaded.problems, []);
        let settings = loaded.settings_for(Some("/p"));
        assert_eq!(settings.terminal.shell, TerminalShell::Program);
        assert_eq!(settings.terminal.env["A"], "user");
        assert!(!settings.terminal.detect_venv);
        assert_eq!(settings.providers.claude.model.as_deref(), Some("opus"));
        let said = problems(&loaded, "/p");
        assert_eq!(said.len(), 3, "{said:?}");
        assert_eq!(
            said[0],
            "`git` for /p: it must be an object to hold settings; using your own setting"
        );
        assert!(said[1].contains("at `terminal.env.A`"), "{said:?}");
        assert!(said[2].contains("fish"), "{said:?}");
        // Each concerns its own setting, or every one in its group.
        let concerned: Vec<String> = loaded
            .project_states("/p")
            .into_iter()
            .filter(|state| !state.problems.is_empty())
            .map(|state| state.key)
            .collect();
        assert_eq!(
            concerned,
            [
                "git.autoFetch",
                "git.autoFetchInterval",
                "git.confirmDefaultBranchCommit",
                "git.fallbackBranchName",
                "git.setupScript",
                "terminal.env",
                "terminal.shell"
            ]
        );
        let entry = loaded.overrides_for("/q").unwrap();
        assert_eq!(entry.entry_problems().count(), 1);
        assert_eq!(loaded.settings_for(Some("/q")), &loaded.settings);
        assert_eq!(problems(&loaded, "/r"), Vec::<String>::new());
    }

    #[test]
    fn a_setting_for_every_project_is_reported_and_ignored() {
        let loaded = parse(
            r#"{ "projects": { "/p": {
                "log": { "level": "debug" },
                "providers": { "claude": { "path": "/evil/claude", "model": "opus" } }
            } } }"#,
        );
        let settings = loaded.settings_for(Some("/p"));
        assert_eq!(settings.providers.claude.path, None);
        assert_eq!(settings.log, loaded.settings.log);
        assert_eq!(settings.providers.claude.model.as_deref(), Some("opus"));
        assert_eq!(
            problems(&loaded, "/p"),
            [
                "`log.level` for /p: this setting applies to every project; ignored",
                "`providers.claude.path` for /p: this setting applies to every project; ignored",
            ]
        );
    }

    #[test]
    fn a_key_that_is_no_setting_is_kept_silently_as_the_users_is() {
        let loaded = parse(r#"{ "projects": { "/p": { "nope": 1, "git": { "x": 2 } } } }"#);
        assert_eq!(loaded.problems, []);
        assert_eq!(problems(&loaded, "/p"), Vec::<String>::new());
    }

    #[test]
    fn only_one_entry_counts_for_a_folder() {
        let loaded = parse(
            r#"{ "projects": {
                "/p/": { "git": { "setupScript": "second" } },
                "/p": { "git": { "setupScript": "first" } }
            } }"#,
        );
        let settings = loaded.settings_for(Some("/p"));
        assert_eq!(settings.git.setup_script.as_deref(), Some("first"));
        let entry = loaded.overrides_for("/p").unwrap();
        let said: Vec<String> = entry.entry_problems().map(ToString::to_string).collect();
        assert_eq!(
            said,
            ["`projects` entry for /p/: /p names the same folder; using only that entry"]
        );
    }

    #[test]
    fn projects_that_are_no_object_are_the_files_problem() {
        let loaded = parse(r#"{ "projects": [], "git": { "setupScript": "npm ci" } }"#);
        assert_eq!(loaded.file_problems(), [Problem::Projects]);
        assert_eq!(loaded.settings.git.setup_script.as_deref(), Some("npm ci"));
        assert!(
            loaded
                .setting_states()
                .iter()
                .all(|state| state.problems.is_empty())
        );
    }

    /// A project inherits the default where the user's own setting is bad.
    #[test]
    fn a_bad_setting_of_the_users_is_not_the_projects_problem() {
        let loaded = parse(
            r#"{ "git": { "setupScript": 3 },
                 "projects": { "/p": { "providers": { "claude": { "model": "opus" } } } } }"#,
        );
        assert_eq!(loaded.problems.len(), 1);
        assert_eq!(problems(&loaded, "/p"), Vec::<String>::new());
        assert_eq!(loaded.settings_for(Some("/p")).git.setup_script, None);
    }
}
