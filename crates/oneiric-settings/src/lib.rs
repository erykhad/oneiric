//! The daemon's settings file, `settings.json` (see
//! `docs/adr/0006-settings.md`).
//!
//! The file is JSONC: JSON with comments and trailing commas. It sets only
//! what it changes; everything else keeps its default. A broken file never
//! stops the daemon: what cannot be used is reported as a [`Problem`] and
//! falls back to its default. A file that does not parse at all gives every
//! default; a setting whose value has the wrong type gives that setting its
//! default and keeps the rest of the file.
//!
//! While the daemon runs, [`Watched`] reads the file again whenever it
//! changes; a file that then cannot be used at all keeps the last good
//! settings ([`reload`]).
//!
//! The daemon changes the file for clients with [`SettingsWriter::set`]: one
//! setting at a time, keeping the rest of the file (comments included) as
//! it was, and only if the file is still the one the client saw
//! ([`Loaded::version`]).
//!
//! The file also holds what each project overrides, by its folder
//! ([`ProjectOverrides`], ADR 0028): [`Loaded::settings_for`] is what
//! applies in one.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use jsonc_parser::ParseOptions;
use oneiric_protocol::settings::{PROJECTS_KEY, SettingDefinition, Settings};
use serde_json::Value;
use serde_path_to_error::Segment;
use sha2::{Digest, Sha256};

mod projects;
mod watch;
mod write;

pub use projects::{ProjectOverrides, Refusal, RefusedOverride};
pub use watch::{Watched, reload};
pub use write::{SettingsWriter, WriteError};

/// The settings file's name in the daemon's config directory.
pub const FILE_NAME: &str = "settings.json";

/// The JSON Schema of the settings file, written next to it for editors.
pub const SCHEMA_FILE_NAME: &str = "settings.schema.json";

/// How a settings file the daemon creates points editors at the schema:
/// relative to the file, so it is right wherever the folder is.
pub(crate) const SCHEMA_REFERENCE: &str = "./settings.schema.json";

/// Write the settings file's JSON Schema into `dir`, so editors complete,
/// check and explain `settings.json`; nothing is written if it is already
/// there as it should be. `true` if it was written.
pub fn write_schema(dir: &Path) -> io::Result<bool> {
    let mut schema = serde_json::to_string_pretty(&oneiric_protocol::settings::json_schema())
        .map_err(io::Error::other)?;
    schema.push('\n');
    let path = dir.join(SCHEMA_FILE_NAME);
    if std::fs::read_to_string(&path).is_ok_and(|existing| existing == schema) {
        return Ok(false);
    }
    oneiric_install::write_atomic(&path, schema.as_bytes())?;
    Ok(true)
}

/// What a settings file amounts to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Loaded {
    pub settings: Settings,
    /// What could not be used, in the order it was found.
    pub problems: Vec<Problem>,
    /// Which contents of the file these are: a hash of its bytes, or empty
    /// when there is no file. A write names the version it changes.
    pub version: String,
    /// The settings the file sets (with a value they can take), as dotted
    /// keys in [`setting_keys`] order; every other setting has its default.
    pub set_in_file: Vec<String>,
    /// What the file has for projects, each by its folder, whether or not
    /// there is a project there ([`Loaded::overrides_for`]).
    pub projects: Vec<ProjectOverrides>,
}

/// How one setting stands in the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingState {
    pub key: String,
    /// The file sets it; otherwise it has its default.
    pub set_in_file: bool,
    /// What could not be used for it.
    pub problems: Vec<Problem>,
}

impl Loaded {
    /// Every setting, in [`setting_keys`] order: whether the file sets it
    /// and the problems that concern it (its own value, or the group that
    /// holds it).
    pub fn setting_states(&self) -> Vec<SettingState> {
        states(&self.set_in_file, &self.problems)
    }

    /// The problems that concern the whole file rather than one setting.
    pub fn file_problems(&self) -> Vec<Problem> {
        self.problems
            .iter()
            .filter(|problem| !matches!(problem, Problem::Invalid { .. }))
            .cloned()
            .collect()
    }
}

/// Every setting, in [`setting_keys`] order, where the file sets those at
/// `set` and `problems` were found.
fn states(set: &[String], problems: &[Problem]) -> Vec<SettingState> {
    setting_keys()
        .into_iter()
        .map(|key| SettingState {
            set_in_file: set.contains(&key),
            problems: problems
                .iter()
                .filter(|problem| problem.concerns(&key))
                .cloned()
                .collect(),
            key,
        })
        .collect()
}

impl Problem {
    /// Whether this is about the setting at dotted `key`: its value, the
    /// group that holds it, or a part of its value.
    pub fn concerns(&self, key: &str) -> bool {
        let found = match self {
            Self::Invalid { key, .. } => key,
            Self::Override(RefusedOverride { key: Some(key), .. }) => key,
            _ => return false,
        };
        within(key, found) || within(found, key)
    }
}

/// Whether the dotted path `inner` is `outer` or lies inside it.
fn within(inner: &str, outer: &str) -> bool {
    inner
        .strip_prefix(outer)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('.') || rest.starts_with('['))
}

/// The setting the value at dotted `path` belongs to: the setting itself,
/// or one whose value (a map, say) holds it.
fn setting_holding(path: &str, keys: &[String]) -> Option<String> {
    keys.iter().find(|key| within(path, key)).cloned()
}

/// Every setting's dotted key (`log.level`), sorted: the settings the
/// schema defines, not the groups that hold them.
pub fn setting_keys() -> Vec<String> {
    definitions()
        .iter()
        .map(|definition| definition.key.clone())
        .collect()
}

/// What the schema says of every setting, in [`setting_keys`] order.
pub(crate) fn definitions() -> &'static [SettingDefinition] {
    // Built from the schema once, not on every read of the file.
    static DEFINITIONS: std::sync::LazyLock<Vec<SettingDefinition>> =
        std::sync::LazyLock::new(oneiric_protocol::settings::definitions);
    &DEFINITIONS
}

/// The value at dotted `key` in `value`, if there is one.
pub(crate) fn lookup<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    key.split('.')
        .try_fold(value, |node, name| node.as_object()?.get(name))
}

/// Why some or all of a settings file was not used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// The file exists but could not be read; every setting has its default.
    Unreadable(String),
    /// The file is not JSONC holding one object; every setting has its
    /// default.
    Syntax(String),
    /// One setting's value is not one it can take; that setting has its
    /// default.
    Invalid { key: String, message: String },
    /// What the file has for projects is not one object; every project has
    /// the user's settings.
    Projects,
    /// A project's override cannot be used; the project has the user's own
    /// setting. Kept with the project's entry
    /// ([`ProjectOverrides::problems`]), not with the file's problems.
    Override(RefusedOverride),
    /// The file is read once and changes need a restart.
    NotWatched(String),
    /// A change left the file unusable (the problem inside, `Unreadable`
    /// or `Syntax`): the settings it last had are kept, not the defaults.
    KeptLastGood(Box<Problem>),
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable(message) => {
                write!(f, "cannot read the file: {message}; using every default")
            }
            Self::Syntax(message) => write!(f, "{message}; using every default"),
            Self::KeptLastGood(inner) => {
                let what = match &**inner {
                    Self::Unreadable(message) => format!("cannot read the file: {message}"),
                    Self::Syntax(message) => message.clone(),
                    other => other.to_string(),
                };
                write!(f, "{what}; keeping the settings it last had")
            }
            Self::Invalid { key, message } => write!(f, "`{key}`: {message}; using its default"),
            Self::Projects => write!(
                f,
                "`{PROJECTS_KEY}` must be an object of projects' folders; no project overrides \
                 a setting"
            ),
            Self::Override(refused) => refused.fmt(f),
            Self::NotWatched(message) => {
                write!(f, "{message}; changes take effect at the next start")
            }
        }
    }
}

/// The file `path` names after following symbolic links, without making it
/// canonical; `path` itself when it is not a link (or does not exist). A
/// link to a file that does not exist yet gives that file.
pub(crate) fn real_file(path: &Path) -> io::Result<PathBuf> {
    let mut current = path.to_owned();
    // As many as the systems allow before they give up.
    for _ in 0..40 {
        match std::fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                let target = std::fs::read_link(&current)?;
                current = match current.parent() {
                    Some(dir) if target.is_relative() => dir.join(target),
                    _ => target,
                };
            }
            _ => return Ok(current),
        }
    }
    Err(io::Error::other(format!(
        "{} links in a loop",
        path.display()
    )))
}

/// Read the settings file at `path`. A missing file is no problem: it means
/// every default.
pub fn load(path: &Path) -> Loaded {
    match std::fs::read_to_string(path) {
        Ok(text) => parse(&text),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Loaded::default(),
        Err(err) => Loaded {
            problems: vec![Problem::Unreadable(err.to_string())],
            ..Loaded::default()
        },
    }
}

/// Turn the text of a settings file into settings and problems. A leading
/// byte order mark (Notepad's "UTF-8 with BOM") is not part of the JSON; the
/// version is of the text as it is.
pub fn parse(text: &str) -> Loaded {
    Loaded {
        version: version(text),
        ..interpret(without_bom(text).1)
    }
}

/// `text` split into its byte order mark, if it starts with one, and the
/// rest.
pub(crate) fn without_bom(text: &str) -> (&str, &str) {
    match text.strip_prefix('\u{feff}') {
        Some(rest) => ("\u{feff}", rest),
        None => ("", text),
    }
}

/// The version of a settings file with this text.
fn version(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// [`parse`], without the version.
fn interpret(text: &str) -> Loaded {
    let mut value = match jsonc_parser::parse_to_serde_value::<Option<Value>>(text, &jsonc()) {
        Ok(Some(value @ Value::Object(_))) => value,
        // Empty, or only comments; the serde parser reads that as `null`
        // too, so ask the plain one which it was.
        Ok(None) if matches!(jsonc_parser::parse_to_value(text, &jsonc()), Ok(None)) => {
            return Loaded::default();
        }
        Ok(_) => return syntax("the file must hold one JSON object".into()),
        Err(err) => return syntax(err.to_string()),
    };
    let mut problems = Vec::new();
    // Each round drops the value that failed, so this ends: at the latest
    // when nothing is left but defaults.
    loop {
        match serde_path_to_error::deserialize::<_, Settings>(&value) {
            Ok(settings) => {
                let set_in_file = setting_keys()
                    .into_iter()
                    .filter(|key| lookup(&value, key).is_some())
                    .collect();
                let (projects, problem) = projects::read(&value, &settings);
                problems.extend(problem);
                return Loaded {
                    settings,
                    problems,
                    version: String::new(),
                    set_in_file,
                    projects,
                };
            }
            Err(err) => {
                let found = err.path().to_string();
                // A bad part of a setting's value (an entry of a map) costs
                // the whole setting: it has its default, never a part.
                let (dropped, problem) = match setting_holding(&found, &setting_keys()) {
                    Some(setting) if setting != found => (
                        remove_key(&mut value, &setting),
                        Problem::Invalid {
                            message: format!("at `{found}`: {}", err.inner()),
                            key: setting,
                        },
                    ),
                    _ => (
                        remove(&mut value, err.path()),
                        Problem::Invalid {
                            key: found,
                            message: err.inner().to_string(),
                        },
                    ),
                };
                problems.push(problem);
                if !dropped {
                    return Loaded {
                        problems,
                        ..Loaded::default()
                    };
                }
            }
        }
    }
}

/// JSONC as VS Code and Zed read it: JSON plus comments and trailing
/// commas, and none of the parser's other JSON5 extras.
pub(crate) fn jsonc() -> ParseOptions {
    ParseOptions {
        allow_comments: true,
        allow_trailing_commas: true,
        allow_loose_object_property_names: false,
        allow_missing_commas: false,
        allow_single_quoted_strings: false,
        allow_hexadecimal_numbers: false,
        allow_unary_plus_numbers: false,
        allow_bare_decimal_point_numbers: false,
        allow_non_finite_numbers: false,
        allow_extended_string_escapes: false,
    }
}

fn syntax(message: String) -> Loaded {
    Loaded {
        problems: vec![Problem::Syntax(message)],
        ..Loaded::default()
    }
}

/// Remove the value at dotted `key` from `value`; false if there is none.
fn remove_key(value: &mut Value, key: &str) -> bool {
    let names: Vec<&str> = key.split('.').collect();
    let Some((last, parents)) = names.split_last() else {
        return false;
    };
    let mut current = value;
    for name in parents {
        match current.as_object_mut().and_then(|map| map.get_mut(*name)) {
            Some(next) => current = next,
            None => return false,
        }
    }
    current
        .as_object_mut()
        .is_some_and(|map| map.remove(*last).is_some())
}

/// Remove the value at `path` from `value`; false if there is none.
fn remove(value: &mut Value, path: &serde_path_to_error::Path) -> bool {
    let segments: Vec<&Segment> = path.iter().collect();
    let Some((last, parents)) = segments.split_last() else {
        return false;
    };
    let mut current = value;
    for segment in parents {
        let next = match (segment, current) {
            (Segment::Map { key }, Value::Object(map)) => map.get_mut(key),
            (Segment::Seq { index }, Value::Array(items)) => items.get_mut(*index),
            _ => None,
        };
        match next {
            Some(next) => current = next,
            None => return false,
        }
    }
    match (last, current) {
        (Segment::Map { key }, Value::Object(map)) => map.remove(key).is_some(),
        (Segment::Seq { index }, Value::Array(items)) if *index < items.len() => {
            items.remove(*index);
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use oneiric_protocol::settings::LogLevel;
    use serde_json::json;

    use super::*;

    fn level(loaded: &Loaded) -> LogLevel {
        loaded.settings.log.level
    }

    #[test]
    fn a_bad_part_of_a_value_is_charged_to_its_setting() {
        let keys = ["env".to_owned(), "log.level".to_owned()];
        assert_eq!(setting_holding("env.A", &keys).as_deref(), Some("env"));
        assert_eq!(setting_holding("env[0]", &keys).as_deref(), Some("env"));
        assert_eq!(
            setting_holding("log.level", &keys).as_deref(),
            Some("log.level")
        );
        assert_eq!(setting_holding("envy", &keys), None);
        assert_eq!(setting_holding("log", &keys), None);
    }

    #[test]
    fn a_whole_setting_can_be_removed_by_key() {
        let mut value = json!({ "env": { "A": 3, "B": "b" }, "log": { "level": "x" } });
        assert!(remove_key(&mut value, "env"));
        assert!(remove_key(&mut value, "log.level"));
        assert!(!remove_key(&mut value, "log.level"));
        assert_eq!(value, json!({ "log": {} }));
    }

    #[test]
    fn comments_and_trailing_commas_are_allowed() {
        let loaded = parse(
            r#"{
                // more detail while chasing a bug
                "log": { "level": "debug", },
            }"#,
        );
        assert_eq!(loaded.problems, []);
        assert_eq!(level(&loaded), LogLevel::Debug);
    }

    #[test]
    fn an_empty_file_means_every_default() {
        for text in ["", "  \n", "{}", "// nothing yet\n"] {
            let loaded = parse(text);
            assert_eq!(loaded.settings, Settings::default(), "{text:?}");
            assert_eq!(loaded.problems, [], "{text:?}");
        }
    }

    #[test]
    fn each_setting_gets_the_problems_that_concern_it() {
        for (text, concerned) in [
            (r#"{ "log": { "level": "loud" } }"#, true),
            (r#"{ "log": 3 }"#, true),
            (r#"{ "log": { "level": "debug" } }"#, false),
        ] {
            let loaded = parse(text);
            let states = loaded.setting_states();
            assert_eq!(states.len(), setting_keys().len(), "{text}");
            let level = log_level_state(&states);
            assert_eq!(!level.problems.is_empty(), concerned, "{text}");
            for other in states.iter().filter(|state| state.key != "log.level") {
                assert!(other.problems.is_empty(), "{text}: {other:?}");
            }
            assert_eq!(loaded.file_problems(), [], "{text}");
        }
        let states = parse(r#"{ "log": { "level": "debug" } }"#).setting_states();
        assert!(log_level_state(&states).set_in_file);
        // A key that only starts the same is another setting.
        let lookalike = Problem::Invalid {
            key: "lo".into(),
            message: "no".into(),
        };
        assert!(!lookalike.concerns("log.level"));
        // A file that does not parse concerns the file, not a setting.
        let broken = parse(r#"{ "log": "#);
        assert_eq!(broken.file_problems().len(), 1);
        assert!(
            log_level_state(&broken.setting_states())
                .problems
                .is_empty()
        );
    }

    /// `log.level`'s state among `states`.
    fn log_level_state(states: &[SettingState]) -> &SettingState {
        states
            .iter()
            .find(|state| state.key == "log.level")
            .unwrap()
    }

    #[test]
    fn the_schema_is_written_once_for_editors() {
        let dir = tempfile::tempdir().unwrap();
        assert!(write_schema(dir.path()).unwrap());
        assert!(!write_schema(dir.path()).unwrap());
        let text = std::fs::read_to_string(dir.path().join(SCHEMA_FILE_NAME)).unwrap();
        let schema: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(schema, oneiric_protocol::settings::json_schema());
        // A file pointing at it is still read as before.
        let loaded = parse(&format!(r#"{{ "$schema": "{SCHEMA_REFERENCE}" }}"#));
        assert_eq!(loaded.problems, []);
        assert_eq!(loaded.set_in_file, Vec::<String>::new());
    }

    #[test]
    fn a_byte_order_mark_is_not_part_of_the_json() {
        let loaded = parse("\u{feff}{ \"log\": { \"level\": \"debug\" } }");
        assert_eq!(loaded.problems, []);
        assert_eq!(level(&loaded), LogLevel::Debug);
    }

    #[test]
    fn the_settings_the_file_sets_are_listed() {
        assert_eq!(
            setting_keys(),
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
        assert_eq!(
            parse(r#"{ "providers": { "claude": { "autoResume": false } } }"#).set_in_file,
            ["providers.claude.autoResume"]
        );
        assert_eq!(
            parse(r#"{ "log": { "level": "info" } }"#).set_in_file,
            ["log.level"]
        );
        assert_eq!(
            parse(r#"{ "providers": { "claude": { "path": "C:/bin/claude.exe" } } }"#).set_in_file,
            ["providers.claude.path"]
        );
        // Groups, unknown keys and values that were dropped are not.
        for text in [
            "{}",
            r#"{ "log": {} }"#,
            r#"{ "other": 1 }"#,
            r#"{ "log": { "level": "loud" } }"#,
        ] {
            assert_eq!(parse(text).set_in_file, Vec::<String>::new(), "{text}");
        }
    }

    #[test]
    fn the_version_follows_the_bytes_of_the_file() {
        let a = parse("{}");
        assert_eq!(a.version, parse("{}").version);
        assert_ne!(a.version, parse("{ }").version);
        assert_ne!(a.version, parse("{} // same settings").version);
        assert_ne!(a.version, "");
        assert_eq!(a.version.len(), 64);
    }

    #[test]
    fn a_file_that_does_not_parse_gives_every_default_and_says_where() {
        let loaded = parse("{\n  \"log\": { \"level\": \"debug\" \n");
        assert_eq!(loaded.settings, Settings::default());
        let [Problem::Syntax(message)] = &loaded.problems[..] else {
            panic!("{:?}", loaded.problems);
        };
        assert!(message.contains("line"), "{message}");
    }

    #[test]
    fn only_strict_jsonc_is_accepted() {
        // JSON5 extras the parser could take, which a JSON editor would flag.
        for text in [
            "{ log: { level: \"debug\" } }",
            "{ \"log\": { \"level\": 'debug' } }",
            "{ \"log\": { \"level\": \"debug\" } \"x\": 1 }",
        ] {
            let loaded = parse(text);
            assert!(
                matches!(&loaded.problems[..], [Problem::Syntax(_)]),
                "{text}: {:?}",
                loaded.problems
            );
        }
    }

    #[test]
    fn a_file_that_is_not_an_object_gives_every_default() {
        for text in ["[]", "\"debug\"", "null", "3"] {
            let loaded = parse(text);
            assert_eq!(loaded.settings, Settings::default(), "{text}");
            assert!(
                matches!(&loaded.problems[..], [Problem::Syntax(_)]),
                "{text}: {:?}",
                loaded.problems
            );
        }
    }

    #[test]
    fn auto_resume_is_on_unless_the_file_turns_it_off() {
        assert!(parse("{}").settings.providers.claude.auto_resume);
        let off = parse(r#"{ "providers": { "claude": { "autoResume": false } } }"#);
        assert!(!off.settings.providers.claude.auto_resume);
        let bad =
            parse(r#"{ "providers": { "claude": { "autoResume": "no", "model": "opus" } } }"#);
        assert!(bad.settings.providers.claude.auto_resume);
        assert_eq!(bad.settings.providers.claude.model.as_deref(), Some("opus"));
        assert!(
            matches!(&bad.problems[..], [Problem::Invalid { key, .. }] if key == "providers.claude.autoResume"),
            "{:?}",
            bad.problems
        );
    }

    #[test]
    fn a_value_of_the_wrong_kind_falls_back_to_its_default_alone() {
        let loaded = parse(r#"{ "log": { "level": "verbose" } }"#);
        assert_eq!(level(&loaded), LogLevel::Info);
        let [Problem::Invalid { key, message }] = &loaded.problems[..] else {
            panic!("{:?}", loaded.problems);
        };
        assert_eq!(key, "log.level");
        assert!(message.contains("verbose"), "{message}");

        let loaded = parse(r#"{ "log": 3 }"#);
        assert_eq!(level(&loaded), LogLevel::Info);
        assert!(
            matches!(&loaded.problems[..], [Problem::Invalid { key, .. }] if key == "log"),
            "{:?}",
            loaded.problems
        );
    }

    #[test]
    fn a_missing_file_means_every_default() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load(&dir.path().join(FILE_NAME)), Loaded::default());
    }

    #[test]
    fn load_reads_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        std::fs::write(&path, r#"{ "log": { "level": "trace" } }"#).unwrap();
        assert_eq!(level(&load(&path)), LogLevel::Trace);
    }

    #[test]
    fn a_file_that_cannot_be_read_gives_every_default() {
        // A directory where the file should be cannot be read as one.
        let dir = tempfile::tempdir().unwrap();
        let loaded = load(dir.path());
        assert_eq!(loaded.settings, Settings::default());
        assert!(
            matches!(&loaded.problems[..], [Problem::Unreadable(_)]),
            "{:?}",
            loaded.problems
        );
    }
}
