//! The daemon's settings, as `settings.json` holds them and clients see
//! them (see `docs/adr/0006-settings.md`).
//!
//! Every field has a default, so a file sets only what it changes. Every
//! setting's schema carries `x-oneiric-scope`: `machine` for a setting that
//! belongs to the daemon's machine and never leaves it, `user` for a
//! personal preference that may later sync between daemons. One that a
//! project can override also carries `x-oneiric-project: true`
//! (`docs/adr/0028-project-settings.md`); no other can be set for one.
//!
//! The schema is also where a client finds what it shows for a setting:
//! its title, its description, its scope, the values it can take (each
//! with its own title and description, and whether choosing it is
//! dangerous: `x-oneiric-danger`), and what control it takes
//! (`x-oneiric-control`: `program` for a program to pick, `model` for one
//! of the models its provider reports, `command` for a command line to
//! type, `variables` for names with values, `menu` for a menu of its
//! choices; a boolean is a switch, a string that is none of a few a field,
//! a list of words a line of them, and a number has its unit in
//! `x-oneiric-unit`), and which other setting it goes under, with the
//! values of that one it shows for (`x-oneiric-under`)
//! ([`definitions`]), so no client writes them out again.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::ProjectId;

/// Every setting, as all layers add up to.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Settings {
    /// Git: threads' worktrees and the git button.
    pub git: GitSettings,
    /// The daemon's log.
    pub log: LogSettings,
    /// The coding agents oneiricd runs, one group of settings each.
    pub providers: ProvidersSettings,
    /// The terminals oneiricd runs: a thread's own, and its scripts'.
    pub terminal: TerminalSettings,
    /// Oneiric's own updates.
    pub updates: UpdateSettings,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, rename_all = "camelCase")]
pub struct UpdateSettings {
    /// Checks for a new version every hour and downloads it. It is
    /// installed only when you restart to update.
    #[schemars(title = "Auto update", extend("x-oneiric-scope" = "machine"))]
    pub auto: bool,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self { auto: true }
    }
}

/// How terminals run. How they look is each client's own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, rename_all = "camelCase")]
pub struct TerminalSettings {
    /// The shell new terminals open with.
    #[schemars(
        title = "Shell",
        extend("x-oneiric-scope" = "machine", "x-oneiric-project" = true, "x-oneiric-control" = "menu")
    )]
    pub shell: TerminalShell,
    /// The shell to run.
    #[schemars(
        title = "Program",
        extend(
            "x-oneiric-scope" = "machine", "x-oneiric-project" = true,
            "x-oneiric-control" = "program",
            "x-oneiric-under" = { "setting": "terminal.shell", "values": ["program", "withArguments"] }
        )
    )]
    pub program: Option<String>,
    /// What to start it with, separated by spaces, such as --login.
    #[schemars(
        title = "Arguments",
        extend(
            "x-oneiric-scope" = "machine", "x-oneiric-project" = true,
            "x-oneiric-under" = { "setting": "terminal.shell", "values": ["withArguments"] }
        )
    )]
    pub arguments: Vec<String>,
    /// Where new terminals open.
    #[schemars(
        title = "Working directory",
        extend("x-oneiric-scope" = "user", "x-oneiric-project" = true, "x-oneiric-control" = "menu")
    )]
    pub working_directory: TerminalFolder,
    /// Activates a Python virtual environment in the working directory:
    /// .venv, venv, .env or env.
    #[schemars(
        title = "Detect virtual environment",
        extend("x-oneiric-scope" = "user", "x-oneiric-project" = true)
    )]
    pub detect_venv: bool,
    /// Added to every terminal, script and command Claude runs. Values can
    /// use the variables oneiricd sets itself.
    #[schemars(
        title = "Environment variables",
        extend("x-oneiric-scope" = "machine", "x-oneiric-project" = true, "x-oneiric-control" = "variables")
    )]
    pub env: BTreeMap<String, String>,
    /// Sets what the .env file in the project's folder does in its threads'
    /// terminals and scripts.
    #[schemars(
        title = "Load .env from the project root",
        extend("x-oneiric-scope" = "user", "x-oneiric-project" = true)
    )]
    pub load_dot_env: bool,
    /// Lines kept in each new terminal; 0 keeps none.
    #[schemars(
        title = "Max scroll history lines",
        range(max = 100_000),
        extend("x-oneiric-scope" = "user", "x-oneiric-unit" = "lines")
    )]
    pub max_scroll_history_lines: u32,
    /// Reopens terminals with their scrollback. What was running does not
    /// start again, except a terminal thread's own command.
    #[schemars(
        title = "Restore terminals after a restart",
        extend("x-oneiric-scope" = "user")
    )]
    pub restore: bool,
}

impl Default for TerminalSettings {
    fn default() -> Self {
        Self {
            shell: TerminalShell::default(),
            program: None,
            arguments: Vec::new(),
            working_directory: TerminalFolder::default(),
            detect_venv: true,
            env: BTreeMap::new(),
            load_dot_env: true,
            max_scroll_history_lines: 10_000,
            restore: true,
        }
    }
}

/// Which shell a terminal opens with.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum TerminalShell {
    /// The one your system gives you: PowerShell on Windows, your login
    /// shell elsewhere.
    #[default]
    #[schemars(title = "System")]
    System,
    /// One you choose.
    #[schemars(title = "Program")]
    Program,
    /// One you choose, started the way you say.
    #[schemars(title = "With arguments")]
    WithArguments,
}

/// Where a terminal opens.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum TerminalFolder {
    /// The thread's worktree, or its project's folder if it has none.
    #[default]
    #[schemars(title = "Thread worktree")]
    Worktree,
    /// The project's own folder, which its other threads may use too.
    #[schemars(title = "Project root")]
    Project,
    /// Your home folder.
    #[schemars(title = "Home")]
    Home,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, rename_all = "camelCase")]
pub struct GitSettings {
    /// A command, such as pnpm install, run in each new worktree once its
    /// .worktreeinclude files are copied in. Messages wait until it ends.
    #[schemars(
        title = "Setup script",
        extend("x-oneiric-scope" = "user", "x-oneiric-project" = true, "x-oneiric-control" = "command")
    )]
    pub setup_script: Option<String>,
    /// Ask before the git button commits to the default branch in a
    /// project's own folder.
    #[schemars(
        title = "Confirm before committing to the default branch",
        extend("x-oneiric-scope" = "user", "x-oneiric-project" = true)
    )]
    pub confirm_default_branch_commit: bool,
    /// The default branch of a repository whose origin does not name one.
    /// With no branch of this name it is main or master.
    #[schemars(
        title = "Fallback branch name",
        extend("x-oneiric-scope" = "user", "x-oneiric-project" = true)
    )]
    pub fallback_branch_name: String,
    /// Fetches in the background while a thread is open, so ahead and
    /// behind counts stay true. It never asks for a password.
    #[schemars(
        title = "Auto fetch",
        extend("x-oneiric-scope" = "user", "x-oneiric-project" = true)
    )]
    pub auto_fetch: bool,
    /// How long to wait between two fetches, at least 15 seconds.
    #[serde(deserialize_with = "auto_fetch_interval")]
    #[schemars(
        title = "Fetch every",
        range(min = MIN_AUTO_FETCH_INTERVAL),
        extend(
            "x-oneiric-scope" = "user", "x-oneiric-project" = true, "x-oneiric-unit" = "seconds",
            "x-oneiric-under" = { "setting": "git.autoFetch", "values": [true] }
        )
    )]
    pub auto_fetch_interval: u32,
}

/// The least `git.autoFetchInterval`, in seconds, as Zed's.
pub const MIN_AUTO_FETCH_INTERVAL: u32 = 15;

/// Read `git.autoFetchInterval`: less than the least is the least, so
/// clients see the interval in effect.
fn auto_fetch_interval<'de, D: serde::Deserializer<'de>>(from: D) -> Result<u32, D::Error> {
    u32::deserialize(from).map(|seconds| seconds.max(MIN_AUTO_FETCH_INTERVAL))
}

impl Default for GitSettings {
    fn default() -> Self {
        Self {
            setup_script: None,
            confirm_default_branch_commit: true,
            fallback_branch_name: "main".to_owned(),
            auto_fetch: false,
            auto_fetch_interval: 60,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct ProvidersSettings {
    /// Claude: the user's own claude, signed in on its own.
    pub claude: ClaudeSettings,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, rename_all = "camelCase")]
pub struct ClaudeSettings {
    /// Where oneiricd finds claude. Unset, it looks on PATH, then in
    /// ~/.local/bin.
    #[schemars(
        title = "Claude path",
        extend("x-oneiric-scope" = "machine", "x-oneiric-control" = "program")
    )]
    pub path: Option<String>,
    /// The model threads use unless they have one of their own. Unset,
    /// claude picks its own default.
    #[schemars(
        title = "Default model",
        extend("x-oneiric-scope" = "user", "x-oneiric-project" = true, "x-oneiric-control" = "model")
    )]
    pub model: Option<String>,
    /// Which tool calls need your approval. Applies the next time a
    /// thread's claude starts.
    #[schemars(title = "Default permission mode", extend("x-oneiric-scope" = "user", "x-oneiric-project" = true))]
    pub permission_mode: ClaudePermissionMode,
    /// When your plan's usage limit stops a turn, Claude goes on by itself
    /// once the limit resets. A thread can choose for itself.
    #[schemars(
        title = "Auto-resume after usage limit",
        extend("x-oneiric-scope" = "user", "x-oneiric-project" = true)
    )]
    pub auto_resume: bool,
    /// Claude summarizes a long conversation before its context is full.
    /// This applies instead of Claude's own auto-compact setting.
    #[schemars(
        title = "Auto-compact",
        extend("x-oneiric-scope" = "user", "x-oneiric-project" = true)
    )]
    pub auto_compact: bool,
}

impl Default for ClaudeSettings {
    fn default() -> Self {
        Self {
            path: None,
            model: None,
            permission_mode: ClaudePermissionMode::default(),
            auto_resume: true,
            auto_compact: true,
        }
    }
}

/// Claude's permission modes, by the names claude gives them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ClaudePermissionMode {
    /// Edits, and commands claude does not treat as read-only, ask for
    /// your approval.
    #[default]
    #[schemars(title = "Supervised")]
    Default,
    /// File edits go ahead without asking; other commands still ask.
    #[schemars(title = "Accept edits")]
    AcceptEdits,
    /// Claude reads and plans without changing anything.
    #[schemars(title = "Plan")]
    Plan,
    /// Claude decides which tool calls need your approval. A thread does
    /// not start where the account or model does not offer it.
    #[schemars(title = "Auto")]
    Auto,
    /// Anything your own Claude settings do not already allow is denied,
    /// without asking.
    #[schemars(title = "Don't ask")]
    DontAsk,
    /// Dangerous: every tool call runs without asking, commands that
    /// change or delete files included, inside the project or out.
    #[schemars(title = "Bypass (dangerous)", extend("x-oneiric-danger" = true))]
    BypassPermissions,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct LogSettings {
    /// The most detailed records oneiricd logs. The libraries it uses log
    /// info at most. RUST_LOG, when set, wins over this.
    #[schemars(title = "Log level", extend("x-oneiric-scope" = "machine"))]
    pub level: LogLevel,
}

/// How much the daemon logs, least to most.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Error,
    Warn,
    #[default]
    Info,
    Debug,
    Trace,
}

impl LogLevel {
    /// The level's name, as the file spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warn => "warn",
            Self::Info => "info",
            Self::Debug => "debug",
            Self::Trace => "trace",
        }
    }
}

/// How one setting stands, beyond its value: what a client shows next to
/// it. The daemon sends one for every setting, for the user's settings and
/// again for each project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SettingStatus {
    /// The setting, as a dotted path (`log.level`).
    pub key: String,
    /// The settings file sets it; otherwise it has its default. In a
    /// project's settings: the file sets it for that project; otherwise it
    /// is as the user has it.
    pub set_in_file: bool,
    /// What the daemon could not use from the file for this setting, and
    /// what it does instead, for people.
    pub problems: Vec<String>,
    /// Something outranks the file for this setting, so the value the
    /// settings hold is not the one in effect.
    pub overridden_by: Option<SettingOverride>,
}

/// What outranks the settings file for one setting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SettingOverride {
    /// Where it comes from: an environment variable's name (`RUST_LOG`).
    pub source: String,
    /// What it is set to there, as written.
    pub value: String,
}

/// One project's settings (ADR 0028): the user's, with what the settings
/// file overrides for its folder, already put together.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectSettings {
    pub project_id: ProjectId,
    /// What applies in the project's threads.
    pub settings: Settings,
    /// Every setting's status for this project.
    pub status: Vec<SettingStatus>,
    /// The variables of `terminal.env` the project sets itself; the others
    /// it has are the user's. A write of `terminal.env` for the project
    /// holds these alone.
    pub own_variables: Vec<String>,
    /// What concerns the project's whole entry in the file rather than one
    /// setting, for people.
    pub problems: Vec<String>,
}

/// The key of `settings.json` that holds what each project overrides, by
/// its folder. It is no setting: [`Settings`] does not have it.
pub const PROJECTS_KEY: &str = "projects";

/// JSON Schema of `settings.json`, for editors: the settings, and what a
/// project can override of them ([`PROJECTS_KEY`]).
pub fn json_schema() -> serde_json::Value {
    let mut schema = settings_schema();
    let overrides = overridable(&schema, &schema, "#");
    if let Some(properties) = schema
        .get_mut("properties")
        .and_then(|properties| properties.as_object_mut())
    {
        properties.insert(
            PROJECTS_KEY.to_owned(),
            serde_json::json!({
                "type": "object",
                "description": "What a project has instead of the settings above, by the \
                                project's folder.",
                "additionalProperties": overrides.unwrap_or_default(),
            }),
        );
    }
    schema
}

fn settings_schema() -> serde_json::Value {
    serde_json::json!(schemars::schema_for!(Settings))
}

/// The groups of `node` (at `pointer` in `root`) with only the settings a
/// project can override, each a reference to the setting itself; `None` if
/// it holds none.
fn overridable(
    root: &serde_json::Value,
    node: &serde_json::Value,
    pointer: &str,
) -> Option<serde_json::Value> {
    let (node, pointer) = match node.get("$ref").and_then(|reference| reference.as_str()) {
        Some(reference) => (resolve(root, node), reference),
        None => (node, pointer),
    };
    let mut found = serde_json::Map::new();
    for (name, property) in node.get("properties")?.as_object()? {
        let at = format!("{pointer}/properties/{name}");
        let schema = if property.get("x-oneiric-scope").is_none() {
            overridable(root, property, &at)
        } else {
            per_project(property).then(|| serde_json::json!({ "$ref": at }))
        };
        found.extend(schema.map(|schema| (name.clone(), schema)));
    }
    (!found.is_empty()).then(|| serde_json::json!({ "type": "object", "properties": found }))
}

/// Whether a project can override the setting `property` describes.
fn per_project(property: &serde_json::Value) -> bool {
    property.get("x-oneiric-project").and_then(|v| v.as_bool()) == Some(true)
}

/// Where a setting applies: its `x-oneiric-scope`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// The daemon's machine; the setting never leaves it.
    Machine,
    /// A personal preference.
    User,
}

/// One setting as the schema describes it: what a client shows for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingDefinition {
    /// Its dotted path (`log.level`).
    pub key: String,
    /// Its name, for people (`Log level`).
    pub title: String,
    /// What it does, for people, as one paragraph.
    pub description: String,
    pub scope: Scope,
    /// A project can override it (`x-oneiric-project`).
    pub per_project: bool,
    /// The values it can take, in the schema's order, when it takes one of
    /// a fixed few; empty otherwise.
    pub choices: Vec<SettingChoice>,
    /// The control it takes (`x-oneiric-control`).
    pub control: SettingControl,
    /// It means something only while another setting is so
    /// (`x-oneiric-under`), so clients show it then, under that one.
    pub under: Option<Under>,
}

/// Another setting, and the values of it that give a setting a meaning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Under {
    pub setting: String,
    /// As the settings hold them: a choice's name, or whether a switch is
    /// on.
    pub values: Vec<serde_json::Value>,
}

/// One value a setting can take, as the schema describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingChoice {
    /// As the file spells it.
    pub value: String,
    /// Its name, for people, when the schema gives one.
    pub title: Option<String>,
    /// What choosing it means, for people, when the schema says.
    pub description: Option<String>,
    /// Choosing it is dangerous (`x-oneiric-danger`): clients say so.
    pub danger: bool,
}

impl SettingChoice {
    /// A value with nothing more said about it.
    pub fn plain(value: &str) -> Self {
        Self {
            value: value.to_owned(),
            title: None,
            description: None,
            danger: false,
        }
    }
}

/// What control a setting takes, beyond its type.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum SettingControl {
    /// What its type and choices make of it.
    #[default]
    Plain,
    /// A program on the daemon's machine, picked as a file
    /// (`x-oneiric-control: program`).
    Program,
    /// One of the models its provider (`providers.<id>.*`) reports
    /// (`x-oneiric-control: model`).
    Model,
    /// One of its choices, in a menu (`x-oneiric-control: menu`).
    Menu,
    /// On or off: a setting whose value is a boolean.
    Switch,
    /// Words typed as they are, never none: left blank it is `default`. A
    /// setting whose value is a string that is none of a few.
    Text { default: String },
    /// A whole number, at least `min` and no more than `max`, of `unit`
    /// (`x-oneiric-unit`).
    Number {
        min: u64,
        max: Option<u64>,
        unit: Option<String>,
    },
    /// A list of words, written on one line.
    Words,
    /// Names, each with a value (`x-oneiric-control: variables`).
    Variables,
    /// A command line, typed as text, that a shell on the daemon's machine
    /// runs (`x-oneiric-control: command`).
    Command,
}

/// Every setting, sorted by key: each property of [`Settings`]' schema that
/// carries `x-oneiric-scope`. Any other property is a group of settings,
/// so a setting may hold an object or a map and still be one setting.
pub fn definitions() -> Vec<SettingDefinition> {
    let mut found = Found::default();
    let schema = settings_schema();
    walk(&schema, &schema, "", &mut found);
    found.settings.sort_by(|a, b| a.key.cmp(&b.key));
    found.settings
}

#[derive(Default)]
struct Found {
    settings: Vec<SettingDefinition>,
    /// Properties that are neither a setting nor a group of them.
    unscoped: Vec<String>,
}

/// Collect the settings among `node`'s properties, `prefix` being `node`'s
/// own dotted path.
fn walk(root: &serde_json::Value, node: &serde_json::Value, prefix: &str, found: &mut Found) {
    let Some(properties) = resolve(root, node)
        .get("properties")
        .and_then(|value| value.as_object())
    else {
        return;
    };
    for (name, property) in properties {
        let key = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}.{name}")
        };
        let scope = match property.get("x-oneiric-scope").and_then(|v| v.as_str()) {
            Some("machine") => Some(Scope::Machine),
            Some("user") => Some(Scope::User),
            _ => None,
        };
        let target = resolve(root, property);
        let choices = choices(target);
        let bound = |name: &str| {
            let given = target.get(name).or_else(|| property.get(name));
            given.and_then(serde_json::Value::as_u64)
        };
        match scope {
            Some(scope) => found.settings.push(SettingDefinition {
                title: text(property, target, "title").unwrap_or_else(|| key.clone()),
                description: text(property, target, "description").unwrap_or_default(),
                scope,
                per_project: per_project(property),
                under: property.get("x-oneiric-under").and_then(under),
                control: match property.get("x-oneiric-control").and_then(|v| v.as_str()) {
                    Some("program") => SettingControl::Program,
                    Some("model") => SettingControl::Model,
                    Some("command") => SettingControl::Command,
                    Some("menu") => SettingControl::Menu,
                    Some("variables") => SettingControl::Variables,
                    _ => match target.get("type").and_then(|v| v.as_str()) {
                        Some("boolean") => SettingControl::Switch,
                        Some("string") if choices.is_empty() => SettingControl::Text {
                            default: text(property, target, "default").unwrap_or_default(),
                        },
                        Some("integer") => SettingControl::Number {
                            min: bound("minimum").unwrap_or_default(),
                            max: bound("maximum"),
                            unit: text(property, target, "x-oneiric-unit"),
                        },
                        Some("array") => SettingControl::Words,
                        _ => SettingControl::Plain,
                    },
                },
                choices,
                key,
            }),
            None if target.get("properties").is_some() => walk(root, property, &key, found),
            None => found.unscoped.push(key),
        }
    }
}

/// The setting `value` names and the values of it that matter.
fn under(value: &serde_json::Value) -> Option<Under> {
    Some(Under {
        setting: value.get("setting")?.as_str()?.to_owned(),
        values: value.get("values")?.as_array()?.clone(),
    })
}

/// The values `target` can take: its `enum`, or the `const` of each of its
/// `oneOf` (where each value has its own title and description).
fn choices(target: &serde_json::Value) -> Vec<SettingChoice> {
    let list = |field: &str| {
        target
            .get(field)
            .and_then(|values| values.as_array())
            .into_iter()
            .flatten()
    };
    let plain = list("enum")
        .filter_map(|value| value.as_str())
        .map(SettingChoice::plain);
    let described = list("oneOf").filter_map(|variant| {
        Some(SettingChoice {
            value: variant.get("const")?.as_str()?.to_owned(),
            title: text(variant, variant, "title"),
            description: text(variant, variant, "description"),
            danger: variant.get("x-oneiric-danger").and_then(|v| v.as_bool()) == Some(true),
        })
    });
    plain.chain(described).collect()
}

/// The definition `node` refers to (`$ref`), or `node` itself.
fn resolve<'a>(root: &'a serde_json::Value, node: &'a serde_json::Value) -> &'a serde_json::Value {
    node.get("$ref")
        .and_then(|reference| reference.as_str())
        .and_then(|reference| reference.strip_prefix('#'))
        .and_then(|pointer| root.pointer(pointer))
        .unwrap_or(node)
}

/// The property's own `field`, else its definition's, as one paragraph.
fn text(property: &serde_json::Value, target: &serde_json::Value, field: &str) -> Option<String> {
    let value = property
        .get(field)
        .or_else(|| target.get(field))?
        .as_str()?;
    Some(value.split_whitespace().collect::<Vec<_>>().join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_schema_matches_snapshot() {
        insta::with_settings!({ sort_maps => true }, {
            insta::assert_json_snapshot!("settings_schema", json_schema());
        });
    }

    #[test]
    fn every_setting_is_defined_from_the_schema() {
        let definitions = definitions();
        let keys: Vec<&str> = definitions.iter().map(|def| def.key.as_str()).collect();
        assert_eq!(
            keys,
            [
                "git.autoFetch",
                "git.autoFetchInterval",
                "git.confirmDefaultBranchCommit",
                "git.fallbackBranchName",
                "git.setupScript",
                "log.level",
                "providers.claude.autoCompact",
                "providers.claude.autoResume",
                "providers.claude.model",
                "providers.claude.path",
                "providers.claude.permissionMode",
                "terminal.arguments",
                "terminal.detectVenv",
                "terminal.env",
                "terminal.loadDotEnv",
                "terminal.maxScrollHistoryLines",
                "terminal.program",
                "terminal.restore",
                "terminal.shell",
                "terminal.workingDirectory",
                "updates.auto",
            ]
        );
        let control = |key: &str| {
            let found = definitions.iter().find(|def| def.key == key).unwrap();
            found.control.clone()
        };
        assert_eq!(control("terminal.arguments"), SettingControl::Words);
        assert_eq!(control("terminal.env"), SettingControl::Variables);
        assert_eq!(
            control("terminal.maxScrollHistoryLines"),
            SettingControl::Number {
                min: 0,
                max: Some(100_000),
                unit: Some("lines".into()),
            }
        );
        let find = |key: &str| definitions.iter().find(|def| def.key == key).unwrap();
        assert_eq!(
            *find("log.level"),
            SettingDefinition {
                key: "log.level".into(),
                title: "Log level".into(),
                description: "The most detailed records oneiricd logs. The libraries it uses \
                              log info at most. RUST_LOG, when set, wins over this."
                    .into(),
                scope: Scope::Machine,
                per_project: false,
                choices: ["error", "warn", "info", "debug", "trace"]
                    .map(SettingChoice::plain)
                    .into(),
                control: SettingControl::Plain,
                under: None,
            }
        );
        let auto_resume = find("providers.claude.autoResume");
        assert_eq!(
            (
                auto_resume.title.as_str(),
                auto_resume.scope,
                auto_resume.control.clone()
            ),
            (
                "Auto-resume after usage limit",
                Scope::User,
                SettingControl::Switch
            )
        );
        let model = find("providers.claude.model");
        assert_eq!(model.title, "Default model");
        assert_eq!(model.scope, Scope::User);
        assert_eq!(model.control, SettingControl::Model);
        assert!(model.choices.is_empty());
        let path = find("providers.claude.path");
        assert_eq!(
            (path.title.as_str(), path.scope, path.control.clone()),
            ("Claude path", Scope::Machine, SettingControl::Program)
        );
    }

    /// The Git settings: a setup script typed as a command, and the
    /// guard before committing to the default branch, on by default.
    #[test]
    fn git_settings_are_a_setup_command_and_the_guards_switch() {
        let definitions = definitions();
        let find = |key: &str| definitions.iter().find(|def| def.key == key).unwrap();
        let script = find("git.setupScript");
        assert_eq!(
            (script.title.as_str(), script.scope, script.control.clone()),
            ("Setup script", Scope::User, SettingControl::Command)
        );
        assert!(script.choices.is_empty());
        let guard = find("git.confirmDefaultBranchCommit");
        assert_eq!(
            (guard.title.as_str(), guard.scope, guard.control.clone()),
            (
                "Confirm before committing to the default branch",
                Scope::User,
                SettingControl::Switch
            )
        );
        let defaults = Settings::default().git;
        assert_eq!(defaults.setup_script, None);
        assert!(defaults.confirm_default_branch_commit);
        let set: Settings = serde_json::from_str(r#"{"git":{"setupScript":"pnpm i"}}"#).unwrap();
        assert_eq!(set.git.setup_script.as_deref(), Some("pnpm i"));
        assert!(set.git.confirm_default_branch_commit);
    }

    /// Fetching by itself is off until the user turns it on, and how often
    /// means something only then: never more often than every 15 seconds.
    #[test]
    fn auto_fetch_is_a_switch_with_its_interval_under_it() {
        let definitions = definitions();
        let find = |key: &str| definitions.iter().find(|def| def.key == key).unwrap();
        assert_eq!(find("git.autoFetch").control, SettingControl::Switch);
        let interval = find("git.autoFetchInterval");
        assert_eq!(interval.title, "Fetch every");
        assert_eq!(
            interval.control,
            SettingControl::Number {
                min: 15,
                max: None,
                unit: Some("seconds".into()),
            }
        );
        assert_eq!(
            interval.under,
            Some(Under {
                setting: "git.autoFetch".into(),
                values: vec![true.into()],
            })
        );
        let git = |json: &str| {
            let settings: Settings = serde_json::from_str(json).unwrap();
            settings.git
        };
        let defaults = git("{}");
        assert_eq!(
            (defaults.auto_fetch, defaults.auto_fetch_interval),
            (false, 60)
        );
        let often = git(r#"{"git":{"autoFetch":true,"autoFetchInterval":1}}"#);
        assert_eq!((often.auto_fetch, often.auto_fetch_interval), (true, 15));
        let rarely = git(r#"{"git":{"autoFetchInterval":600}}"#);
        assert_eq!(rarely.auto_fetch_interval, 600);
    }

    #[test]
    fn the_fallback_branch_is_a_name_to_type() {
        let definitions = definitions();
        let fallback = definitions
            .iter()
            .find(|def| def.key == "git.fallbackBranchName")
            .unwrap();
        assert_eq!(fallback.title, "Fallback branch name");
        assert_eq!(
            fallback.control,
            SettingControl::Text {
                default: "main".into()
            }
        );
        assert_eq!(Settings::default().git.fallback_branch_name, "main");
        let texts = definitions
            .iter()
            .filter(|def| matches!(def.control, SettingControl::Text { .. }));
        assert_eq!(texts.count(), 1, "no setting with choices is one");
    }

    #[test]
    fn auto_update_is_a_switch_of_the_machine_on_by_default() {
        let definitions = definitions();
        let auto = definitions
            .iter()
            .find(|def| def.key == "updates.auto")
            .unwrap();
        assert_eq!(
            (auto.title.as_str(), auto.scope, auto.control.clone()),
            ("Auto update", Scope::Machine, SettingControl::Switch)
        );
        assert!(Settings::default().updates.auto);
        let off: Settings = serde_json::from_str(r#"{"updates":{"auto":false}}"#).unwrap();
        assert!(!off.updates.auto);
    }

    #[test]
    fn permission_modes_are_claudes_names_each_with_its_title() {
        let definitions = definitions();
        let mode = definitions
            .iter()
            .find(|def| def.key == "providers.claude.permissionMode")
            .unwrap();
        assert_eq!(mode.title, "Default permission mode");
        assert_eq!(mode.scope, Scope::User);
        let values: Vec<&str> = mode.choices.iter().map(|c| c.value.as_str()).collect();
        assert_eq!(
            values,
            [
                "default",
                "acceptEdits",
                "plan",
                "auto",
                "dontAsk",
                "bypassPermissions"
            ]
        );
        let titles: Vec<&str> = mode
            .choices
            .iter()
            .filter_map(|c| c.title.as_deref())
            .collect();
        assert_eq!(
            titles,
            [
                "Supervised",
                "Accept edits",
                "Plan",
                "Auto",
                "Don't ask",
                "Bypass (dangerous)"
            ]
        );
        let dangerous: Vec<&str> = mode
            .choices
            .iter()
            .filter(|c| c.danger)
            .map(|c| c.value.as_str())
            .collect();
        assert_eq!(dangerous, ["bypassPermissions"]);
        assert!(mode.choices.iter().all(|c| c.description.is_some()));
        // As the file spells them.
        assert_eq!(
            serde_json::to_string(&ClaudePermissionMode::BypassPermissions).unwrap(),
            r#""bypassPermissions""#
        );
        assert_eq!(
            ClaudePermissionMode::default(),
            ClaudePermissionMode::Default
        );
    }

    #[test]
    fn every_property_is_a_setting_or_a_group_of_them() {
        let mut found = Found::default();
        let schema = settings_schema();
        walk(&schema, &schema, "", &mut found);
        assert_eq!(
            found.unscoped,
            Vec::<String>::new(),
            "give each setting an x-oneiric-scope"
        );
    }

    /// A project overrides what its code and its threads need; what belongs
    /// to the machine's programs or the whole daemon applies to them all.
    #[test]
    fn some_settings_can_be_overridden_by_a_project() {
        let shared: Vec<String> = definitions()
            .into_iter()
            .filter(|def| !def.per_project)
            .map(|def| def.key)
            .collect();
        assert_eq!(
            shared,
            [
                "log.level",
                "providers.claude.path",
                "terminal.maxScrollHistoryLines",
                "terminal.restore",
                "updates.auto",
            ]
        );
    }

    /// Editors are told what goes under a project's folder: the settings it
    /// can override, each as it is described for the user.
    #[test]
    fn the_schema_describes_what_a_project_overrides() {
        let schema = json_schema();
        let project = schema
            .pointer("/properties/projects/additionalProperties/properties")
            .unwrap();
        let claude = project.pointer("/providers/properties/claude/properties");
        let claude = claude.unwrap().as_object().unwrap();
        let mut keys: Vec<&str> = claude.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            ["autoCompact", "autoResume", "model", "permissionMode"]
        );
        let script = project.pointer("/git/properties/setupScript").unwrap();
        assert_eq!(resolve(&schema, script)["title"], "Setup script");
        assert!(project.get("log").is_none());
    }

    #[test]
    fn a_setting_may_hold_a_map() {
        let schema = serde_json::json!({
            "properties": {
                "env": {
                    "type": "object",
                    "additionalProperties": { "type": "string" },
                    "x-oneiric-scope": "user",
                },
                "group": { "$ref": "#/$defs/Group" },
            },
            "$defs": {
                "Group": {
                    "properties": {
                        "opt": { "type": ["string", "null"], "x-oneiric-scope": "machine" },
                    },
                },
            },
        });
        let mut found = Found::default();
        walk(&schema, &schema, "", &mut found);
        let keys: Vec<&str> = found.settings.iter().map(|s| s.key.as_str()).collect();
        assert_eq!(keys, ["env", "group.opt"]);
        assert!(found.unscoped.is_empty());
    }

    #[test]
    fn an_empty_file_means_every_default() {
        let settings: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(settings, Settings::default());
        assert_eq!(settings.log.level, LogLevel::Info);
    }

    #[test]
    fn claudes_path_is_read_from_its_group() {
        let settings: Settings =
            serde_json::from_str(r#"{"providers":{"claude":{"path":"C:/bin/claude.exe"}}}"#)
                .unwrap();
        assert_eq!(
            settings.providers.claude.path.as_deref(),
            Some("C:/bin/claude.exe")
        );
    }

    #[test]
    fn levels_are_spelled_as_the_file_spells_them() {
        for level in [
            LogLevel::Error,
            LogLevel::Warn,
            LogLevel::Info,
            LogLevel::Debug,
            LogLevel::Trace,
        ] {
            let json = serde_json::to_string(&level).unwrap();
            assert_eq!(json, format!("\"{}\"", level.as_str()));
        }
    }
}
