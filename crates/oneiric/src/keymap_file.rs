//! The user's shortcuts on disk (ADR 0029): [`FILE_NAME`] in the app's
//! local config directory, beside `desktop.json`. It is Zed's keymap file,
//! JSON with comments and trailing commas, and holds only what differs from
//! the default shortcuts:
//!
//! ```jsonc
//! [
//!   {
//!     "context": "Workspace && !Terminal",
//!     "bindings": {
//!       "ctrl-j": "workspace::CommandPalette",
//!       "ctrl-k": null // does nothing
//!     }
//!   }
//! ]
//! ```
//!
//! It is edited by hand as well as by the settings window, so the window
//! changes only the lines it must and keeps the rest, comments and lines it
//! cannot use included. A file that does not parse, or that someone changed
//! since it was read, is never overwritten.

use std::io;
use std::path::{Path, PathBuf};

use jsonc_parser::ParseOptions;
use jsonc_parser::cst::{CstArray, CstInputValue, CstObject, CstObjectProp, CstRootNode};
use oneiric_ui::view_model::keymap::{Change, Context, Keymap, Keys, command_at};

/// The keymap file's name in the local config directory.
pub const FILE_NAME: &str = "keymap.json";

/// Why a change could not be kept.
#[derive(Debug, thiserror::Error)]
pub enum KeymapError {
    #[error("{FILE_NAME} cannot be read")]
    Unreadable,
    #[error("{FILE_NAME} is not valid; fix or delete it")]
    Invalid,
    #[error("{FILE_NAME} was changed meanwhile; this shows it as it is now")]
    Changed,
    #[error("could not write {FILE_NAME}: {0}")]
    Write(#[from] io::Error),
}

/// What became of reading the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Loaded {
    /// Read, or missing (which reads as empty): it can be written.
    Usable,
    Unreadable,
    Invalid,
}

/// The keymap file as it was last read or written.
#[derive(Debug)]
pub struct KeymapFile {
    path: PathBuf,
    /// What it holds; `None` if it is not there.
    text: Option<String>,
    loaded: Loaded,
    keymap: Keymap,
    problems: Vec<String>,
}

/// A write of the file, to run off the UI thread ([`Save::run`]).
#[derive(Debug)]
#[must_use = "a save does nothing until it runs"]
pub struct Save {
    path: PathBuf,
    /// What the file must hold still.
    before: Option<String>,
    text: String,
}

impl Save {
    /// Write the file atomically, creating its directory, unless someone
    /// else changed it.
    pub fn run(self) -> Result<(), KeymapError> {
        if text(&self.path)? != self.before {
            return Err(KeymapError::Changed);
        }
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        oneiric_install::write_atomic(&self.path, self.text.as_bytes())?;
        Ok(())
    }
}

/// The file's text, `None` if there is no file.
fn text(path: &Path) -> io::Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

impl KeymapFile {
    /// Read [`FILE_NAME`] in `dir`. Never fails: what cannot be used is a
    /// problem and leaves the default shortcuts.
    pub fn load(dir: &Path) -> Self {
        Self::read(dir.join(FILE_NAME))
    }

    /// [`Self::load`], of the file at `path`.
    pub fn read(path: PathBuf) -> Self {
        let (text, loaded, keymap, problems) = match text(&path) {
            Ok(text) => match parse(text.as_deref().unwrap_or_default()) {
                Ok((changes, problems)) => {
                    let keymap = Keymap::with_changes(&changes);
                    (text, Loaded::Usable, keymap, problems)
                }
                Err(err) => {
                    let problem = format!("The default shortcuts are in use: {err}");
                    (text, Loaded::Invalid, Keymap::default(), vec![problem])
                }
            },
            Err(err) => {
                let problem = format!("It cannot be read: {err}");
                let problems = vec![problem];
                (None, Loaded::Unreadable, Keymap::default(), problems)
            }
        };
        for problem in &problems {
            tracing::warn!(path = %path.display(), "{FILE_NAME}: {problem}");
        }
        Self {
            path,
            text,
            loaded,
            keymap,
            problems,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// `other` was read from a file that holds the same.
    pub fn is_same(&self, other: &Self) -> bool {
        (self.loaded, &self.text) == (other.loaded, &other.text)
    }

    /// The default shortcuts with the file's changes over them.
    pub fn keymap(&self) -> &Keymap {
        &self.keymap
    }

    /// What of it could not be used, for people.
    pub fn problems(&self) -> &[String] {
        &self.problems
    }

    /// Have the file say `keymap`, returning the write that keeps it.
    pub fn set(&mut self, keymap: &Keymap) -> Result<Save, KeymapError> {
        match self.loaded {
            Loaded::Usable => {}
            Loaded::Unreadable => return Err(KeymapError::Unreadable),
            Loaded::Invalid => return Err(KeymapError::Invalid),
        }
        let text =
            edit(self.text.as_deref().unwrap_or_default(), keymap).ok_or(KeymapError::Invalid)?;
        self.keymap = keymap.clone();
        Ok(Save {
            path: self.path.clone(),
            before: self.text.replace(text.clone()),
            text,
        })
    }
}

/// JSONC as Zed reads it: comments and trailing commas, and none of the
/// parser's other extras.
fn jsonc() -> ParseOptions {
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

/// A part of the file with its `context`.
struct Section {
    object: CstObject,
    context: Context,
    bindings: CstObject,
}

/// A shortcut in the file: its keys and what they do.
struct Line {
    prop: CstObjectProp,
    change: Change,
}

/// What the file holds, as far as it can be used, and what is wrong with
/// the rest.
#[derive(Default)]
struct Contents {
    sections: Vec<Section>,
    lines: Vec<Line>,
    problems: Vec<String>,
}

/// The changes `text` makes to the default shortcuts, and its problems; or
/// why nothing of it can be used.
fn parse(text: &str) -> Result<(Vec<Change>, Vec<String>), String> {
    let root = CstRootNode::parse(without_bom(text), &jsonc()).map_err(|err| err.to_string())?;
    let array = root.array_value();
    if array.is_none() && root.value().is_some() {
        return Err("the file must hold one JSON array.".to_owned());
    }
    let contents = array.map(|array| contents(&array)).unwrap_or_default();
    let changes = contents.lines.into_iter().map(|line| line.change);
    Ok((changes.collect(), contents.problems))
}

fn without_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

/// Every section and line of the file, each bad one costing only itself.
fn contents(array: &CstArray) -> Contents {
    let mut contents = Contents::default();
    for (at, element) in array.elements().into_iter().enumerate() {
        let section = element.as_object().ok_or("it must be an object".to_owned());
        match section.and_then(section_of) {
            Ok(section) => {
                for prop in section.bindings.properties() {
                    match change(&prop, section.context) {
                        Ok(change) => contents.lines.push(Line { prop, change }),
                        Err(problem) => contents.problems.push(problem),
                    }
                }
                contents.sections.push(section);
            }
            Err(problem) => {
                let problem = format!("Section {}: {problem}.", at + 1);
                contents.problems.push(problem);
            }
        }
    }
    contents
}

fn section_of(object: CstObject) -> Result<Section, String> {
    let context = match object.get("context").and_then(|prop| prop.value()) {
        None => None,
        Some(value) => {
            let text = value.as_string_lit().and_then(|it| it.decoded_value().ok());
            Some(text.ok_or("its context must be text")?)
        }
    };
    let context = Context::from_predicate(context.as_deref()).ok_or_else(|| {
        let context = context.unwrap_or_default();
        format!("no shortcut works in the context “{context}”")
    })?;
    let bindings = object
        .object_value("bindings")
        .ok_or("it needs its bindings, an object")?;
    Ok(Section {
        object,
        context,
        bindings,
    })
}

fn change(prop: &CstObjectProp, context: Context) -> Result<Change, String> {
    let written = prop.decoded_name().unwrap_or_default();
    let keys = Keys::parse(&written).ok_or_else(|| format!("“{written}” is no shortcut."))?;
    let value = prop.value();
    let id = value
        .as_ref()
        .and_then(|value| value.as_string_lit())
        .and_then(|text| text.decoded_value().ok());
    let command = match id {
        Some(id) => {
            let command = command_at(&id);
            Some(command.ok_or_else(|| format!("“{written}”: there is no command “{id}”."))?)
        }
        None if value.is_some_and(|value| value.as_null_keyword().is_some()) => None,
        None => {
            return Err(format!(
                "“{written}” must be a command’s name, or null for nothing."
            ));
        }
    };
    Ok(Change {
        context,
        keys,
        command,
    })
}

fn same_keys(one: &Change, other: &Change) -> bool {
    one.context == other.context && one.keys == other.keys
}

/// `text` with its lines changed to say `keymap`; `None` if they cannot be.
fn edit(text: &str, keymap: &Keymap) -> Option<String> {
    let (now, _) = parse(text).ok()?;
    let now = Keymap::with_changes(&now).changes();
    let wanted = keymap.changes();
    // First only the lines about what changes, so that a line that says no
    // more than the default stays the user's; if that will not do, all.
    [false, true].into_iter().find_map(|all| {
        let edited = rewrite(text, &wanted, |line| {
            let find = |changes: &[Change]| {
                let mut changes = changes.iter();
                changes.find(|change| same_keys(change, line)).cloned()
            };
            all || find(&now) != find(&wanted)
        })?;
        let (read_back, _) = parse(&edited).ok()?;
        (Keymap::with_changes(&read_back) == *keymap).then_some(edited)
    })
}

/// `text` saying `wanted`: of its lines those `changes` picks are set, or
/// taken out, and what no line says is added.
fn rewrite(text: &str, wanted: &[Change], changes: impl Fn(&Change) -> bool) -> Option<String> {
    let root = CstRootNode::parse(without_bom(text), &jsonc()).ok()?;
    let array = root.array_value_or_create()?;
    let Contents {
        sections, lines, ..
    } = contents(&array);
    let mut missing: Vec<&Change> = wanted.iter().collect();
    for line in lines {
        let says = wanted.iter().find(|wanted| same_keys(wanted, &line.change));
        if let Some(says) = says {
            missing.retain(|change| !same_keys(change, says));
        }
        if !changes(&line.change) {
            continue;
        }
        match says {
            Some(says) => line.prop.set_value(value(says)),
            None => line.prop.remove(),
        }
    }
    for change in missing {
        let (keys, value) = (change.keys.to_string(), value(change));
        // Sections made here are found too.
        let sections = contents(&array).sections;
        let mut same = sections.iter().rev();
        if let Some(section) = same.find(|section| section.context == change.context) {
            section.bindings.append(&keys, value);
            continue;
        }
        let bindings = CstInputValue::Object(vec![(keys, value)]);
        let mut section = Vec::new();
        if let Some(context) = change.context.predicate() {
            section.push(("context".to_owned(), CstInputValue::String(context.into())));
        }
        section.push(("bindings".to_owned(), bindings));
        array.ensure_multiline();
        array.append(CstInputValue::Object(section));
    }
    // What this emptied goes; a section with a comment in it stays.
    for section in sections {
        let bare = |object: &CstObject| -> String {
            let text = object.to_string();
            text.chars().filter(|c| !c.is_whitespace()).collect()
        };
        let commented = ["//", "/*"]
            .iter()
            .any(|comment| section.object.to_string().contains(comment));
        if bare(&section.bindings) == "{}" && !commented {
            section.object.remove();
        }
    }
    let mut edited = if text.starts_with('\u{feff}') {
        "\u{feff}".to_owned()
    } else {
        String::new()
    };
    edited.push_str(&root.to_string());
    if !edited.ends_with('\n') {
        edited.push('\n');
    }
    Some(edited)
}

fn value(change: &Change) -> CstInputValue {
    match change.command {
        Some(command) => CstInputValue::String(command.id.to_owned()),
        None => CstInputValue::Null,
    }
}

#[cfg(test)]
mod tests {
    use oneiric_ui::view_model::keymap::Binding;
    use oneiric_ui::view_model::keymap::commands::{COMMAND_PALETTE, NEW_THREAD, OPEN_SETTINGS};

    use super::*;

    const OUTSIDE: &str = "Workspace && !Terminal";

    fn keys(text: &str) -> Keys {
        Keys::parse(text).unwrap()
    }

    /// The keys the palette has by default, as the file spells them.
    fn palette_keys() -> String {
        first(&Keymap::default(), COMMAND_PALETTE).keys.to_string()
    }

    fn first(keymap: &Keymap, id: &str) -> Binding {
        keymap.of(id).next().unwrap().clone()
    }

    fn in_file(text: &str) -> (tempfile::TempDir, KeymapFile) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(FILE_NAME), text).unwrap();
        let file = KeymapFile::load(dir.path());
        (dir, file)
    }

    fn on_disk(dir: &tempfile::TempDir) -> String {
        std::fs::read_to_string(dir.path().join(FILE_NAME)).unwrap()
    }

    /// The default shortcuts with `keys` for the palette instead of its own.
    fn palette_at(text: &str) -> Keymap {
        let change = |keys: Keys, command| Change {
            context: Context::OutsideTerminals,
            keys,
            command,
        };
        Keymap::with_changes(&[
            change(keys(&palette_keys()), None),
            change(keys(text), command_at(COMMAND_PALETTE)),
        ])
    }

    #[test]
    fn with_no_file_the_shortcuts_are_the_default() {
        let dir = tempfile::tempdir().unwrap();
        let file = KeymapFile::load(dir.path());
        assert_eq!(file.keymap(), &Keymap::default());
        assert_eq!(file.problems(), Vec::<String>::new());
    }

    /// Only what differs is kept, as Zed's file has it, for the next start.
    #[test]
    fn a_changed_shortcut_is_kept_for_the_next_start() {
        let dir = tempfile::tempdir().unwrap();
        let mut file = KeymapFile::load(&dir.path().join("nested"));
        let keymap = palette_at("ctrl-alt-j");
        file.set(&keymap).unwrap().run().unwrap();
        let text = std::fs::read_to_string(dir.path().join("nested").join(FILE_NAME)).unwrap();
        let old = palette_keys();
        assert_eq!(
            text,
            format!(
                "[\n  {{\n    \"context\": \"{OUTSIDE}\",\n    \"bindings\": {{\n      \
                 \"{old}\": null,\n      \"ctrl-alt-j\": \"{COMMAND_PALETTE}\"\n    }}\n  }}\n]\n"
            )
        );
        let again = KeymapFile::load(&dir.path().join("nested"));
        assert_eq!(again.keymap(), &keymap);
        assert!(again.is_same(&file));

        // Back at the default, nothing is left.
        file.set(&Keymap::default()).unwrap().run().unwrap();
        let text = std::fs::read_to_string(dir.path().join("nested").join(FILE_NAME)).unwrap();
        assert_eq!(text.split_whitespace().collect::<String>(), "[]");
    }

    /// A change by the window keeps what the user wrote.
    #[test]
    fn a_change_keeps_the_rest_of_the_file() {
        let old = palette_keys();
        let (dir, mut file) = in_file(&format!(
            r#"// My keys
[
  {{
    "context": "{OUTSIDE}",
    "bindings": {{
      "ctrl-alt-n": "workspace::NewThread", // new
      "{old}": "{COMMAND_PALETTE}",
      "ctrl-alt-x": "someone::Else",
    }},
  }},
]
"#
        ));
        assert_eq!(file.problems().len(), 1);
        let mut settings = file.keymap().changes();
        settings.push(Change {
            context: Context::Anywhere,
            keys: keys("ctrl-alt-s"),
            command: command_at(OPEN_SETTINGS),
        });
        let keymap = Keymap::with_changes(&settings);
        file.set(&keymap).unwrap().run().unwrap();
        let text = on_disk(&dir);
        for kept in [
            "// My keys".to_owned(),
            "\"ctrl-alt-n\": \"workspace::NewThread\", // new".to_owned(),
            // It says no more than the default, but the user said it.
            format!("\"{old}\": \"{COMMAND_PALETTE}\""),
            "\"ctrl-alt-x\": \"someone::Else\"".to_owned(),
        ] {
            assert!(text.contains(&kept), "no {kept} in {text}");
        }
        assert!(text.contains("\"ctrl-alt-s\": \"oneiric::OpenSettings\""));
        assert_eq!(KeymapFile::load(dir.path()).keymap(), &keymap);
    }

    /// Keys written twice, or taken out of a wider context, still end as
    /// the window says.
    #[test]
    fn a_file_of_any_shape_can_be_changed() {
        let old = palette_keys();
        let texts = [
            String::new(),
            "// nothing yet\n".to_owned(),
            "[]".to_owned(),
            format!(r#"[{{ "context": "Workspace", "bindings": {{ "{old}": null }} }}]"#),
            format!(
                r#"[
                {{ "context": "{OUTSIDE}", "bindings": {{ "{old}": "{NEW_THREAD}" }} }},
                {{ "context": "{OUTSIDE}", "bindings": {{ "{old}": null }} }}
                ]"#
            ),
            format!("\u{feff}[{{ \"bindings\": {{ \"{old}\": \"{NEW_THREAD}\" }} }}]"),
        ];
        for text in texts {
            for keymap in [Keymap::default(), palette_at("ctrl-alt-j")] {
                let (dir, mut file) = in_file(&text);
                assert_eq!(file.problems(), Vec::<String>::new(), "{text}");
                file.set(&keymap).unwrap().run().unwrap();
                assert_eq!(KeymapFile::load(dir.path()).keymap(), &keymap, "{text}");
            }
        }
    }

    /// One bad entry costs only itself, and is said for people.
    #[test]
    fn a_bad_entry_costs_only_itself() {
        let (_dir, file) = in_file(
            r#"[
                1,
                { "context": "Editor", "bindings": { "ctrl-1": "workspace::NewThread" } },
                { "context": 2, "bindings": {} },
                { "context": "Workspace" },
                {
                    "context": "Workspace",
                    "bindings": {
                        "ctrl-": "workspace::NewThread",
                        "ctrl-k ctrl-s": "workspace::NewThread",
                        "ctrl-2": "workspace::Fly",
                        "ctrl-3": ["workspace::NewThread", {}],
                        "ctrl-4": "workspace::NewThread"
                    }
                }
            ]"#,
        );
        assert_eq!(
            file.problems(),
            [
                "Section 1: it must be an object.",
                "Section 2: no shortcut works in the context “Editor”.",
                "Section 3: its context must be text.",
                "Section 4: it needs its bindings, an object.",
                "“ctrl-” is no shortcut.",
                "“ctrl-k ctrl-s” is no shortcut.",
                "“ctrl-2”: there is no command “workspace::Fly”.",
                "“ctrl-3” must be a command’s name, or null for nothing.",
            ]
        );
        let new_thread = first(file.keymap(), NEW_THREAD);
        assert_eq!(new_thread.keys, keys("ctrl-4"));
        assert_eq!(new_thread.context, Context::Workspace);
    }

    /// A broken file is the person's to fix: it is never overwritten.
    #[test]
    fn a_file_that_does_not_parse_is_never_overwritten() {
        for text in ["[ { \"bindings\": ", "{ \"ctrl-k\": null }"] {
            let (dir, mut file) = in_file(text);
            assert_eq!(file.keymap(), &Keymap::default());
            assert_eq!(file.problems().len(), 1, "{text}");
            assert!(file.problems()[0].starts_with("The default shortcuts are in use:"));
            let err = file.set(&palette_at("ctrl-alt-j")).unwrap_err();
            assert!(matches!(err, KeymapError::Invalid), "{err}");
            assert_eq!(on_disk(&dir), text);
        }
    }

    /// Nor is one that was changed by hand since it was read.
    #[test]
    fn a_file_changed_meanwhile_is_not_overwritten() {
        let (dir, mut file) = in_file("[]");
        let save = file.set(&palette_at("ctrl-alt-j")).unwrap();
        let theirs = r#"[{ "bindings": { "ctrl-alt-n": "workspace::NewThread" } }]"#;
        std::fs::write(dir.path().join(FILE_NAME), theirs).unwrap();
        let err = save.run().unwrap_err();
        assert!(matches!(err, KeymapError::Changed), "{err}");
        assert_eq!(on_disk(&dir), theirs);
        let again = KeymapFile::read(file.path().to_path_buf());
        assert!(!again.is_same(&file));
        assert_eq!(first(again.keymap(), NEW_THREAD).keys, keys("ctrl-alt-n"));
    }
}
