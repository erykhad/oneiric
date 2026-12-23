//! Changing one setting in the file for a client.
//!
//! The file stays the source of truth and people edit it too, so a write
//! changes only the one value, through a concrete syntax tree that keeps
//! comments, order and formatting, and only if the file is still the one
//! the client saw. One write runs at a time.
//!
//! What a project overrides is written the same way, in the project's
//! entry (ADR 0028), which is found however its folder is written there.

use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use jsonc_parser::cst::{CstInputValue, CstObject, CstObjectProp, CstRootNode};
use oneiric_protocol::settings::PROJECTS_KEY;
use serde_json::Value;
use tokio::sync::watch;

use crate::projects::{NOT_PER_PROJECT, merges, same_folder};
use crate::watch::publish;
use crate::{
    Loaded, Problem, Refusal, RefusedOverride, SCHEMA_REFERENCE, definitions, jsonc, lookup, parse,
    real_file, without_bom,
};

const NOT_AN_OBJECT: &str = "the file must hold one JSON object";

/// Why a setting was not written. The file is unchanged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteError {
    /// The file changed since the version the write named.
    Conflict,
    /// No setting has this key (or it names a group, not a setting).
    UnknownKey(String),
    /// The setting is not one a project can override.
    NotPerProject(String),
    /// The setting cannot take this value.
    Invalid { key: String, message: String },
    /// The file does not parse; it must be fixed by hand first.
    Unusable(String),
    /// The file could not be read or written.
    Io(String),
}

impl fmt::Display for WriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Conflict => write!(
                f,
                "the settings file changed since it was read; read it again and retry"
            ),
            Self::UnknownKey(key) => write!(f, "there is no setting `{key}`"),
            Self::NotPerProject(key) => write!(f, "`{key}`: {NOT_PER_PROJECT}"),
            Self::Invalid { key, message } => write!(f, "`{key}`: {message}"),
            Self::Unusable(message) => {
                write!(
                    f,
                    "the settings file must be fixed by hand first: {message}"
                )
            }
            Self::Io(message) => write!(f, "{message}"),
        }
    }
}

/// Writes settings into the watched file. Clones share one lock, so writes
/// happen one at a time.
#[derive(Clone)]
pub struct SettingsWriter {
    path: PathBuf,
    lock: Arc<Mutex<()>>,
    current: Arc<watch::Sender<Loaded>>,
}

impl SettingsWriter {
    /// The lock writes take, which the file watcher takes too.
    pub(crate) fn lock(&self) -> Arc<Mutex<()>> {
        Arc::clone(&self.lock)
    }

    pub(crate) fn new(path: PathBuf, current: Arc<watch::Sender<Loaded>>) -> Self {
        Self {
            path,
            lock: Arc::new(Mutex::new(())),
            current,
        }
    }

    /// Set the setting at the dotted `key` (`log.level`) to `value`, if the
    /// file is still at `expected_version` (the `version` of the settings
    /// the caller saw). Blocks on file IO. Watchers see the new settings
    /// when it returns.
    pub fn set(&self, key: &str, value: &Value, expected_version: &str) -> Result<(), WriteError> {
        self.change(expected_version, |text| edit(text, None, key, value))
    }

    /// [`Self::set`], for the project whose folder is `project` alone. A
    /// setting that is merged by name (`terminal.env`) is overridden by the
    /// names in `value`; with none left it is no longer overridden.
    pub fn set_for_project(
        &self,
        project: &str,
        key: &str,
        value: &Value,
        expected_version: &str,
    ) -> Result<(), WriteError> {
        let adds_nothing = value.as_object().is_some_and(serde_json::Map::is_empty)
            && definitions().iter().any(|s| s.key == key && merges(s));
        if adds_nothing {
            return self.reset_for_project(project, key, expected_version);
        }
        self.change(expected_version, |text| {
            edit(text, Some(project), key, value)
        })
    }

    /// Remove the setting at the dotted `key` from the file, so it has its
    /// default, if the file is still at `expected_version`. A setting the
    /// file does not set is left as it is.
    /// Blocks on file IO. Watchers see the new settings when it returns.
    pub fn reset(&self, key: &str, expected_version: &str) -> Result<(), WriteError> {
        self.change(expected_version, |text| remove_setting(text, None, key))
    }

    /// [`Self::reset`], for the project whose folder is `project`: it has
    /// the user's setting again.
    pub fn reset_for_project(
        &self,
        project: &str,
        key: &str,
        expected_version: &str,
    ) -> Result<(), WriteError> {
        self.change(expected_version, |text| {
            remove_setting(text, Some(project), key)
        })
    }

    /// Edit the file with `edit`, one change at a time, if it is still at
    /// `expected_version`; an edit that changes nothing writes nothing.
    fn change(
        &self,
        expected_version: &str,
        edit: impl FnOnce(&str) -> Result<String, WriteError>,
    ) -> Result<(), WriteError> {
        let _one_at_a_time = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        let (text, version) = match std::fs::read_to_string(&self.path) {
            Ok(text) => {
                let version = parse(&text).version;
                (text, version)
            }
            // No file: its version is empty (see `Loaded::version`).
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                (String::new(), String::new())
            }
            Err(err) => return Err(WriteError::Io(format!("reading the settings file: {err}"))),
        };
        if expected_version != version {
            // Make sure watchers have the file as it is, so reading again
            // and retrying works even if the watcher missed the change.
            let fresh = if version.is_empty() {
                Loaded::default()
            } else {
                parse(&text)
            };
            publish(&self.current, fresh);
            return Err(WriteError::Conflict);
        }
        // Through a link to the file it names, so the link stays a link.
        let target = real_file(&self.path)
            .map_err(|err| WriteError::Io(format!("following the settings file's link: {err}")))?;
        // A byte order mark stays as it was, outside what is edited.
        let (bom, body) = without_bom(&text);
        // A file this makes points editors at the schema written next to
        // it (so not one made elsewhere, through a link); one that exists
        // is left to its author.
        let new_file = version.is_empty() && target.parent() == self.path.parent();
        let start = format!("{{\n  \"$schema\": \"{SCHEMA_REFERENCE}\"\n}}\n");
        let body = if new_file { start.as_str() } else { body };
        let edited = edit(body)?;
        if edited == body {
            return Ok(());
        }
        let edited = format!("{bom}{edited}");
        if let Some(dir) = target.parent()
            && !dir.as_os_str().is_empty()
        {
            std::fs::create_dir_all(dir)
                .map_err(|err| WriteError::Io(format!("creating {}: {err}", dir.display())))?;
        }
        oneiric_install::write_atomic(&target, edited.as_bytes())
            .map_err(|err| WriteError::Io(format!("writing the settings file: {err}")))?;
        // Tell watchers now rather than when the file watcher notices; it
        // will then find nothing new.
        publish(&self.current, parse(&edited));
        Ok(())
    }
}

/// The way from the root of the file to a value.
struct Way<'a> {
    /// The groups on the way, outermost first.
    groups: Vec<Step<'a>>,
    /// The setting's own name.
    name: &'a str,
}

#[derive(Clone, Copy)]
enum Step<'a> {
    Name(&'a str),
    /// A project's entry, found by its folder.
    Folder(&'a str),
}

impl<'a> Way<'a> {
    /// The way to the setting at `key`, in `project`'s entry if given.
    fn to(project: Option<&'a str>, key: &'a str) -> Result<Self, WriteError> {
        let setting = definitions().iter().find(|setting| setting.key == key);
        let mut names: Vec<&str> = key.split('.').collect();
        let (Some(setting), Some(name)) = (setting, names.pop()) else {
            return Err(WriteError::UnknownKey(key.to_owned()));
        };
        if project.is_some() && !setting.per_project {
            return Err(WriteError::NotPerProject(key.to_owned()));
        }
        let entry = project.map(|folder| [Step::Name(PROJECTS_KEY), Step::Folder(folder)]);
        Ok(Self {
            groups: entry
                .into_iter()
                .flatten()
                .chain(names.into_iter().map(Step::Name))
                .collect(),
            name,
        })
    }
}

impl Step<'_> {
    /// The property of `object` it goes to, if there is one.
    fn find(self, object: &CstObject) -> Result<Option<CstObjectProp>, WriteError> {
        match self {
            Self::Name(name) => Ok(object.get(name)),
            Self::Folder(folder) => {
                let mut found = object.properties().into_iter().filter(|entry| {
                    let written = entry.decoded_name();
                    written.is_some_and(|written| same_folder(&written, folder))
                });
                let entry = found.next();
                match found.next() {
                    Some(_) => Err(WriteError::Unusable(format!(
                        "`{PROJECTS_KEY}` has more than one entry for {folder}; keep one"
                    ))),
                    None => Ok(entry),
                }
            }
        }
    }

    fn name(&self) -> &str {
        match self {
            Self::Name(name) | Self::Folder(name) => name,
        }
    }
}

/// The value `loaded` has at `key`, in `project`'s entry if given.
fn value_in(loaded: &Loaded, project: Option<&str>, key: &str) -> Option<Value> {
    match project {
        None => {
            let settings = serde_json::to_value(&loaded.settings).ok()?;
            lookup(&settings, key).cloned()
        }
        Some(project) => loaded.overrides_for(project)?.value(key).cloned(),
    }
}

/// Why `loaded` does not have the value the file gives the setting at `key`,
/// in `project`'s entry if given.
fn refusal(loaded: &Loaded, project: Option<&str>, key: &str) -> Option<String> {
    let problems = match project {
        None => &loaded.problems[..],
        Some(project) => loaded.overrides_for(project)?.problems(),
    };
    problems.iter().find_map(|problem| match problem {
        Problem::Invalid {
            key: found,
            message,
        } if found == key => Some(message.clone()),
        Problem::Override(RefusedOverride {
            key: Some(found),
            why: Refusal::Invalid(message),
            ..
        }) if found == key => Some(message.clone()),
        _ => None,
    })
}

/// The file's text with the setting at `key` set to `value` (for `project`
/// alone, if given), everything else kept as it was.
fn edit(text: &str, project: Option<&str>, key: &str, value: &Value) -> Result<String, WriteError> {
    let way = Way::to(project, key)?;
    let root =
        CstRootNode::parse(text, &jsonc()).map_err(|err| WriteError::Unusable(err.to_string()))?;
    // Never replace what the file holds when it is not an object: reading
    // it reports it, and it must be fixed by hand.
    let Some(mut object) = root.object_value_or_create() else {
        return Err(WriteError::Unusable(NOT_AN_OBJECT.to_owned()));
    };
    for step in way.groups {
        let group = match step.find(&object)? {
            Some(prop) => prop.object_value(),
            None => object
                .append(step.name(), CstInputValue::Object(Vec::new()))
                .object_value(),
        };
        // Likewise a group: `"log": "debug"` is reported, never replaced.
        object = group.ok_or_else(|| {
            WriteError::Unusable(format!(
                "`{}` must be an object to hold settings",
                step.name()
            ))
        })?;
    }
    match object.get(way.name) {
        Some(prop) => prop.set_value(input(value)),
        None => {
            object.append(way.name, input(value));
        }
    }
    let edited = root.to_string();
    let read_back = parse(&edited);
    // The value must be one the setting takes; other problems the file
    // already had are not this write's to fix.
    match refusal(&read_back, project, key) {
        Some(message) => Err(WriteError::Invalid {
            key: key.to_owned(),
            message,
        }),
        // A file that names a group or setting twice is read by its last
        // one, while the edit changed the first: refuse rather than report
        // a write that changed nothing.
        None if value_in(&read_back, project, key).as_ref() != Some(value) => {
            Err(WriteError::Unusable(twice(key)))
        }
        None => Ok(edited),
    }
}

/// Why a setting the file holds twice is not changed.
fn twice(key: &str) -> String {
    format!("`{key}` (or a group holding it) appears more than once; keep one")
}

/// The file's text without the setting at `key` (for `project` alone, if
/// given), and without the groups that held only it; everything else kept
/// as it was.
fn remove_setting(text: &str, project: Option<&str>, key: &str) -> Result<String, WriteError> {
    let way = Way::to(project, key)?;
    let root =
        CstRootNode::parse(text, &jsonc()).map_err(|err| WriteError::Unusable(err.to_string()))?;
    let Some(mut object) = root.object_value() else {
        return match root.value() {
            None => Ok(text.to_owned()),
            Some(_) => Err(WriteError::Unusable(NOT_AN_OBJECT.to_owned())),
        };
    };
    // Each group's property, outermost first, to drop the ones left empty.
    let mut group_props = Vec::new();
    for step in way.groups {
        let Some(prop) = step.find(&object)? else {
            return Ok(text.to_owned());
        };
        let Some(inner) = prop.object_value() else {
            return Ok(text.to_owned());
        };
        group_props.push((prop, inner.clone()));
        object = inner;
    }
    let Some(prop) = object.get(way.name) else {
        return Ok(text.to_owned());
    };
    prop.remove();
    for (prop, inner) in group_props.into_iter().rev() {
        // A group left with only a comment keeps it, and so stays.
        let bare: String = inner
            .to_string()
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        if bare != "{}" {
            break;
        }
        prop.remove();
    }
    let edited = root.to_string();
    let read_back = parse(&edited);
    let still_set = match project {
        None => read_back.set_in_file.iter().any(|set| set == key),
        Some(project) => value_in(&read_back, Some(project), key).is_some(),
    };
    if still_set {
        return Err(WriteError::Unusable(twice(key)));
    }
    Ok(edited)
}

fn input(value: &Value) -> CstInputValue {
    match value {
        Value::Null => CstInputValue::Null,
        Value::Bool(value) => CstInputValue::Bool(*value),
        Value::Number(number) => CstInputValue::Number(number.to_string()),
        Value::String(text) => CstInputValue::String(text.clone()),
        Value::Array(items) => CstInputValue::Array(items.iter().map(input).collect()),
        Value::Object(map) => CstInputValue::Object(
            map.iter()
                .map(|(name, value)| (name.clone(), input(value)))
                .collect(),
        ),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use oneiric_protocol::settings::LogLevel;
    use serde_json::json;

    use super::*;
    use crate::{FILE_NAME, load};

    struct Fixture {
        _dir: tempfile::TempDir,
        path: PathBuf,
        writer: SettingsWriter,
        current: watch::Receiver<Loaded>,
    }

    fn fixture(file: Option<&str>) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        if let Some(text) = file {
            std::fs::write(&path, text).unwrap();
        }
        let (tx, current) = watch::channel(load(&path));
        let writer = SettingsWriter::new(path.clone(), Arc::new(tx));
        Fixture {
            _dir: dir,
            path,
            writer,
            current,
        }
    }

    impl Fixture {
        fn text(&self) -> String {
            std::fs::read_to_string(&self.path).unwrap()
        }

        /// The file's version now.
        fn version(&self) -> String {
            load(&self.path).version
        }
    }

    #[test]
    fn a_missing_file_is_created_with_the_setting() {
        let f = fixture(None);
        f.writer.set("log.level", &json!("debug"), "").unwrap();
        // It points editors at the schema written next to it.
        assert!(
            f.text().contains(r#""$schema": "./settings.schema.json""#),
            "{}",
            f.text()
        );
        assert_eq!(load(&f.path).settings.log.level, LogLevel::Debug);
        assert_eq!(f.current.borrow().settings.log.level, LogLevel::Debug);
    }

    #[test]
    fn the_rest_of_the_file_is_kept_as_it_was() {
        let before = r#"{
  // why: chasing a bug in the engine
  "log": {
    "level": "debug", // for now
  },
  "unknown": [1, 2],
}
"#;
        let f = fixture(Some(before));
        f.writer
            .set("log.level", &json!("trace"), &f.version())
            .unwrap();
        assert_eq!(f.text(), before.replace("\"debug\"", "\"trace\""));
    }

    /// A setting two groups deep, which the file has neither of, takes a
    /// path (a Windows one keeps its backslashes) and resets away.
    #[test]
    fn claudes_path_is_written_into_new_groups_and_reset() {
        let f = fixture(Some("{\n  // mine\n}\n"));
        let path = r"C:\Users\u\.local\bin\claude.exe";
        f.writer
            .set("providers.claude.path", &json!(path), &f.version())
            .unwrap();
        let text = f.text();
        assert!(text.contains("// mine"), "{text}");
        let loaded = parse(&text);
        assert_eq!(loaded.settings.providers.claude.path.as_deref(), Some(path));
        assert_eq!(loaded.set_in_file, ["providers.claude.path"]);
        f.writer
            .reset("providers.claude.path", &f.version())
            .unwrap();
        assert_eq!(parse(&f.text()).settings.providers.claude.path, None);
    }

    #[test]
    fn a_setting_in_a_group_the_file_lacks_is_added() {
        let f = fixture(Some("{\n  // mine\n  \"other\": true\n}\n"));
        f.writer
            .set("log.level", &json!("warn"), &f.version())
            .unwrap();
        let text = f.text();
        assert!(text.contains("// mine"), "{text}");
        assert!(text.contains("\"other\": true"), "{text}");
        assert_eq!(parse(&text).settings.log.level, LogLevel::Warn);
    }

    #[test]
    fn a_stale_version_is_a_conflict() {
        let f = fixture(Some(r#"{ "log": { "level": "debug" } }"#));
        let seen = f.current.borrow().version.clone();
        std::fs::write(&f.path, r#"{ "log": { "level": "error" } }"#).unwrap();
        assert_eq!(
            f.writer.set("log.level", &json!("trace"), &seen),
            Err(WriteError::Conflict)
        );
        assert!(f.text().contains("error"));

        let now = load(&f.path).version;
        f.writer.set("log.level", &json!("trace"), &now).unwrap();
        assert!(f.text().contains("trace"));
    }

    #[test]
    fn only_settings_can_be_written() {
        let f = fixture(Some("{}"));
        for key in ["log.levle", "log", "", "log.level.more", "nope"] {
            assert_eq!(
                f.writer.set(key, &json!("debug"), &f.version()),
                Err(WriteError::UnknownKey(key.into())),
                "{key}"
            );
        }
        assert_eq!(f.text(), "{}");
    }

    #[test]
    fn a_value_the_setting_cannot_take_is_refused() {
        let f = fixture(Some("{}"));
        for value in [json!("loud"), json!(3), json!(null), json!({ "a": 1 })] {
            let refused = f.writer.set("log.level", &value, &f.version());
            assert!(
                matches!(&refused, Err(WriteError::Invalid { key, .. }) if key == "log.level"),
                "{value}: {refused:?}"
            );
        }
        assert_eq!(f.text(), "{}");
    }

    #[test]
    fn a_file_that_does_not_parse_is_left_alone() {
        let f = fixture(Some(r#"{ "log": "#));
        assert!(matches!(
            f.writer.set("log.level", &json!("debug"), &f.version()),
            Err(WriteError::Unusable(_))
        ));
        assert_eq!(f.text(), r#"{ "log": "#);
    }

    #[test]
    fn a_file_that_is_not_an_object_is_left_alone() {
        let text = r#"[ { "log": { "level": "debug" } } ]"#;
        let f = fixture(Some(text));
        assert!(matches!(
            f.writer.set("log.level", &json!("trace"), &f.version()),
            Err(WriteError::Unusable(_))
        ));
        assert!(matches!(
            f.writer.reset("log.level", &f.version()),
            Err(WriteError::Unusable(_))
        ));
        assert_eq!(f.text(), text);
    }

    #[test]
    fn a_group_that_is_not_an_object_is_left_alone() {
        let text = r#"{ "log": "debug" }"#;
        let f = fixture(Some(text));
        assert!(matches!(
            f.writer.set("log.level", &json!("trace"), &f.version()),
            Err(WriteError::Unusable(_))
        ));
        assert_eq!(f.text(), text);
    }

    #[test]
    fn a_setting_named_twice_is_not_changed() {
        for text in [
            r#"{ "log": { "level": "debug" }, "log": { "level": "warn" } }"#,
            r#"{ "log": { "level": "debug", "level": "warn" } }"#,
        ] {
            let f = fixture(Some(text));
            assert_eq!(
                f.writer.set("log.level", &json!("trace"), &f.version()),
                Err(WriteError::Unusable(twice("log.level"))),
                "{text}"
            );
            assert_eq!(
                f.writer.reset("log.level", &f.version()),
                Err(WriteError::Unusable(twice("log.level"))),
                "{text}"
            );
            assert_eq!(f.text(), text);
        }
    }

    #[test]
    fn a_byte_order_mark_is_kept() {
        let f = fixture(Some("\u{feff}{ \"log\": { \"level\": \"debug\" } }"));
        f.writer
            .set("log.level", &json!("trace"), &f.version())
            .unwrap();
        let text = f.text();
        assert!(text.starts_with('\u{feff}'), "{text:?}");
        assert_eq!(parse(&text).settings.log.level, LogLevel::Trace);
        f.writer.reset("log.level", &f.version()).unwrap();
        assert!(f.text().starts_with('\u{feff}'));
    }

    #[test]
    fn a_conflict_brings_watchers_up_to_date() {
        let f = fixture(Some(r#"{ "log": { "level": "debug" } }"#));
        // Changed behind the watcher's back (none runs in this fixture).
        std::fs::write(&f.path, r#"{ "log": { "level": "error" } }"#).unwrap();
        let seen = f.current.borrow().version.clone();
        assert_eq!(
            f.writer.set("log.level", &json!("trace"), &seen),
            Err(WriteError::Conflict)
        );
        let now = f.current.borrow().clone();
        assert_eq!(now.settings.log.level, LogLevel::Error);
        f.writer
            .set("log.level", &json!("trace"), &now.version)
            .unwrap();
    }

    /// Make `link` a symbolic link to `target`; `false` where the system does
    /// not let this process (Windows without Developer Mode).
    pub(crate) fn symlink(target: &std::path::Path, link: &std::path::Path) -> bool {
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(target, link);
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file(target, link);
        match made {
            Ok(()) => true,
            Err(err) => {
                eprintln!("skipped: cannot make a symbolic link here: {err}");
                false
            }
        }
    }

    #[test]
    fn a_write_through_a_link_keeps_the_link() {
        let dir = tempfile::tempdir().unwrap();
        let dotfiles = dir.path().join("dotfiles");
        std::fs::create_dir_all(&dotfiles).unwrap();
        let target = dotfiles.join("oneiric.json");
        std::fs::write(&target, "{\n  // mine\n}\n").unwrap();
        let link = dir.path().join(FILE_NAME);
        if !symlink(&target, &link) {
            return;
        }
        let (tx, _current) = watch::channel(load(&link));
        let writer = SettingsWriter::new(link.clone(), Arc::new(tx));
        writer
            .set("log.level", &json!("debug"), &load(&link).version)
            .unwrap();
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        let written = std::fs::read_to_string(&target).unwrap();
        assert!(
            written.contains("// mine") && written.contains("debug"),
            "{written}"
        );
        // A link to a file not made yet: the write makes it.
        std::fs::remove_file(&target).unwrap();
        writer
            .set("log.level", &json!("trace"), &load(&link).version)
            .unwrap();
        assert!(std::fs::read_to_string(&target).unwrap().contains("trace"));
        // Made away from the schema, so it does not point at one.
        assert!(
            !std::fs::read_to_string(&target)
                .unwrap()
                .contains("$schema")
        );
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    #[test]
    fn a_reset_removes_the_setting_and_its_empty_group() {
        let f = fixture(Some(
            "{\n  // mine\n  \"log\": { \"level\": \"debug\" },\n  \"other\": true\n}\n",
        ));
        let seen = f.current.borrow().version.clone();
        f.writer.reset("log.level", &seen).unwrap();
        let text = f.text();
        assert!(!text.contains("log"), "{text}");
        assert!(text.contains("// mine"), "{text}");
        assert!(text.contains("\"other\": true"), "{text}");
        let current = f.current.borrow().clone();
        assert_eq!(current.settings.log.level, LogLevel::Info);
        assert_eq!(current.set_in_file, Vec::<String>::new());
    }

    #[test]
    fn a_reset_keeps_a_group_that_holds_a_comment() {
        let f = fixture(Some(
            "{\n  \"log\": {\n    // why: chasing a bug\n    \"level\": \"debug\"\n  }\n}\n",
        ));
        f.writer.reset("log.level", &f.version()).unwrap();
        let text = f.text();
        assert!(text.contains("// why: chasing a bug"), "{text}");
        assert!(!text.contains("level"), "{text}");
    }

    #[test]
    fn resetting_what_the_file_does_not_set_writes_nothing() {
        for text in ["{}", r#"{ "log": {} }"#, r#"{ "log": 3 }"#] {
            let f = fixture(Some(text));
            f.writer.reset("log.level", &f.version()).unwrap();
            assert_eq!(f.text(), text);
        }
        let f = fixture(None);
        f.writer.reset("log.level", "").unwrap();
        assert!(!f.path.exists());
    }

    #[test]
    fn a_reset_checks_the_key_and_the_version() {
        let f = fixture(Some(r#"{ "log": { "level": "debug" } }"#));
        assert_eq!(
            f.writer.reset("log", &f.version()),
            Err(WriteError::UnknownKey("log".into()))
        );
        assert_eq!(
            f.writer.reset("log.level", "stale"),
            Err(WriteError::Conflict)
        );
        assert!(f.text().contains("debug"));
    }

    #[test]
    fn strings_are_escaped() {
        let text = edit("{}", None, "log.level", &json!("a\"b\\c")).unwrap_err();
        // The value is refused (not a level), but only after it was
        // written as valid JSON and read back.
        assert!(matches!(text, WriteError::Invalid { message, .. } if message.contains("a\"b\\c")));
    }

    const ACME: &str = r"C:\code\acme";

    #[test]
    fn a_projects_override_is_written_into_its_entry() {
        let f = fixture(Some(
            "{\n  // mine\n  \"git\": { \"setupScript\": \"npm ci\" }\n}\n",
        ));
        f.writer
            .set_for_project(ACME, "git.setupScript", &json!("pnpm i"), &f.version())
            .unwrap();
        let text = f.text();
        assert!(text.contains("// mine"), "{text}");
        assert!(text.contains(r#""C:\\code\\acme""#), "{text}");
        let loaded = f.current.borrow().clone();
        assert_eq!(loaded.settings.git.setup_script.as_deref(), Some("npm ci"));
        let script = |root| loaded.settings_for(Some(root)).git.setup_script.clone();
        assert_eq!(script(ACME).as_deref(), Some("pnpm i"));
        assert_eq!(script(r"C:\code\other").as_deref(), Some("npm ci"));
    }

    /// The entry the user wrote is the one that changes, comments and all.
    #[test]
    fn an_entry_is_found_however_its_folder_is_written() {
        let before = r#"{
  "projects": {
    // the shop
    "C:/code/acme/": {
      "git": { "setupScript": "pnpm i" }, // slow
    },
    "/elsewhere": { "git": { "setupScript": "make" } },
  },
}
"#;
        let f = fixture(Some(before));
        f.writer
            .set_for_project(ACME, "git.setupScript", &json!("bun i"), &f.version())
            .unwrap();
        assert_eq!(f.text(), before.replace("pnpm i", "bun i"));
        f.writer
            .set_for_project(ACME, "providers.claude.model", &json!("opus"), &f.version())
            .unwrap();
        let text = f.text();
        assert!(!text.contains(r"C:\\code"), "{text}");
        assert!(
            text.contains("// the shop") && text.contains("// slow"),
            "{text}"
        );
    }

    #[test]
    fn resetting_a_projects_last_override_removes_its_empty_objects() {
        let before = "{\n  // mine\n  \"log\": { \"level\": \"warn\" }\n}\n";
        let f = fixture(Some(before));
        let keys = ["git.setupScript", "providers.claude.model"];
        for key in keys {
            f.writer
                .set_for_project(ACME, key, &json!("x"), &f.version())
                .unwrap();
        }
        f.writer
            .reset_for_project("C:/code/acme", keys[0], &f.version())
            .unwrap();
        let text = f.text();
        assert!(!text.contains("git"), "{text}");
        assert!(text.contains("providers"), "{text}");
        f.writer
            .reset_for_project(ACME, keys[1], &f.version())
            .unwrap();
        let text = f.text();
        assert!(!text.contains("projects"), "{text}");
        assert!(text.contains("// mine"), "{text}");
        assert_eq!(
            parse(&text),
            Loaded {
                version: parse(&text).version,
                ..parse(before)
            }
        );
        // Nothing left to remove: nothing is written.
        f.writer
            .reset_for_project(ACME, keys[1], &f.version())
            .unwrap();
        assert_eq!(f.text(), text);
    }

    /// Resetting the user's own setting leaves a project's alone, and the
    /// other way round.
    #[test]
    fn the_users_setting_and_a_projects_are_reset_apart() {
        let f = fixture(Some(
            r#"{ "git": { "setupScript": "a" },
                 "projects": { "/p": { "git": { "setupScript": "b" } } } }"#,
        ));
        f.writer.reset("git.setupScript", &f.version()).unwrap();
        let loaded = f.current.borrow().clone();
        assert_eq!(loaded.settings.git.setup_script, None);
        let script = |root| loaded.settings_for(Some(root)).git.setup_script.clone();
        assert_eq!(script("/p").as_deref(), Some("b"));
    }

    #[test]
    fn only_what_a_project_can_override_is_written_for_one() {
        let f = fixture(Some("{}"));
        let write =
            |key: &str, value: Value| f.writer.set_for_project(ACME, key, &value, &f.version());
        for key in ["providers.claude.path", "log.level", "terminal.restore"] {
            assert_eq!(
                write(key, json!("x")),
                Err(WriteError::NotPerProject(key.into()))
            );
        }
        assert_eq!(
            write("git", json!({})),
            Err(WriteError::UnknownKey("git".into()))
        );
        let refused = write("terminal.shell", json!("fish"));
        assert!(
            matches!(&refused, Err(WriteError::Invalid { message, .. }) if message.contains("fish")),
            "{refused:?}"
        );
        let refused = write("terminal.env", json!({ "A": 1 }));
        assert!(
            matches!(refused, Err(WriteError::Invalid { .. })),
            "{refused:?}"
        );
        assert_eq!(f.text(), "{}");
    }

    #[test]
    fn a_projects_write_checks_the_version_and_never_guesses() {
        let f = fixture(Some(
            r#"{ "projects": { "/p": { "git": 3 }, "/q": {}, "/q/": {} } }"#,
        ));
        let before = f.text();
        let write = |root: &str, version: &str| {
            f.writer
                .set_for_project(root, "git.setupScript", &json!("x"), version)
        };
        assert_eq!(write("/r", "stale"), Err(WriteError::Conflict));
        for root in ["/p", "/q"] {
            assert!(
                matches!(write(root, &f.version()), Err(WriteError::Unusable(_))),
                "{root}"
            );
        }
        assert_eq!(f.text(), before);
        let f = fixture(Some(r#"{ "projects": [] }"#));
        assert!(matches!(
            f.writer
                .set_for_project("/p", "git.setupScript", &json!("x"), &f.version()),
            Err(WriteError::Unusable(_))
        ));
    }

    /// With no variable of its own left, a project overrides nothing.
    #[test]
    fn a_projects_last_variable_removed_removes_the_override() {
        let f = fixture(Some(r#"{ "terminal": { "env": { "A": "a" } } }"#));
        let before = f.text();
        let write = |value: Value| {
            f.writer
                .set_for_project("/p", "terminal.env", &value, &f.version())
                .unwrap();
        };
        write(json!({ "B": "b" }));
        let loaded = f.current.borrow().clone();
        assert_eq!(loaded.settings_for(Some("/p")).terminal.env.len(), 2);
        write(json!({}));
        assert_eq!(parse(&f.text()).projects, []);
        assert_eq!(parse(&f.text()).settings, parse(&before).settings);
    }
}
