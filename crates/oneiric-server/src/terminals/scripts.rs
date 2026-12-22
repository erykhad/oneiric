//! A project's scripts: `oneiric.json` in its folder (ADR 0026).
//!
//! ```jsonc
//! {
//!   // Run from the terminal panel, in the thread's folder.
//!   "scripts": { "dev": "pnpm dev" }
//! }
//! ```
//!
//! A thread in a worktree uses the worktree's file, as it uses the rest of
//! its branch, or the project's when the branch has none.

use std::io;
use std::path::{Path, PathBuf};

use jsonc_parser::ast::{ObjectPropName, Value};
use jsonc_parser::{CollectOptions, ParseOptions, parse_to_ast};
use oneiric_protocol::terminal::WireScript;

pub(super) const FILE_NAME: &str = "oneiric.json";

/// What a new file holds.
const NEW_FILE: &str = r#"{
  // Scripts to run from oneiric's terminal panel, in the thread's folder.
  // Each thread has ten ports of its own, from $ONEIRIC_PORT.
  // "dev": "npm run dev -- --port $ONEIRIC_PORT"
  "scripts": {}
}
"#;

/// The file the scripts of a thread in `folder`, of the project at
/// `project`, are in; it may not be there yet.
pub(super) fn file(folder: &Path, project: &Path) -> PathBuf {
    let own = folder.join(FILE_NAME);
    if own.is_file() {
        own
    } else {
        project.join(FILE_NAME)
    }
}

/// The scripts `file` lists, in its order; none if it is not there. Fails
/// with what is wrong with it, for people.
pub(super) fn read(file: &Path) -> Result<Vec<WireScript>, String> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(format!("cannot read {FILE_NAME}: {err}")),
    };
    parse(text.trim_start_matches('\u{feff}')).map_err(|why| format!("{FILE_NAME}: {why}"))
}

fn parse(text: &str) -> Result<Vec<WireScript>, String> {
    let parsed = parse_to_ast(text, &CollectOptions::default(), &ParseOptions::default())
        .map_err(|err| err.to_string())?;
    let Some(value) = parsed.value else {
        return Ok(Vec::new());
    };
    let Value::Object(file) = value else {
        return Err("it must hold one object".into());
    };
    let Some(scripts) = file.properties.iter().find(|p| name(&p.name) == "scripts") else {
        return Ok(Vec::new());
    };
    let Value::Object(scripts) = &scripts.value else {
        return Err("`scripts` must be an object of names and commands".into());
    };
    scripts
        .properties
        .iter()
        .map(|script| match &script.value {
            Value::StringLit(command) if !command.value.trim().is_empty() => Ok(WireScript {
                name: name(&script.name).to_owned(),
                command: command.value.trim().to_owned(),
            }),
            _ => Err(format!("`{}` must be a command", name(&script.name))),
        })
        .collect()
}

fn name<'a>(name: &'a ObjectPropName<'_>) -> &'a str {
    name.as_str()
}

/// Make sure `file` is there.
pub(super) fn ensure(file: &Path) -> io::Result<()> {
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(file)
    {
        Ok(mut new) => io::Write::write_all(&mut new, NEW_FILE.as_bytes()),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn script(name: &str, command: &str) -> WireScript {
        WireScript {
            name: name.into(),
            command: command.into(),
        }
    }

    #[test]
    fn scripts_are_listed_in_the_files_order() {
        assert_eq!(
            parse(
                r#"{ // mine
                "other": 1,
                "scripts": { "test:watch": "pnpm vitest", "dev": " pnpm dev ", }
            }"#
            ),
            Ok(vec![
                script("test:watch", "pnpm vitest"),
                script("dev", "pnpm dev"),
            ])
        );
        assert_eq!(parse(NEW_FILE), Ok(Vec::new()));
        assert_eq!(parse(""), Ok(Vec::new()));
        assert_eq!(parse("{}"), Ok(Vec::new()));
    }

    #[test]
    fn a_file_that_cannot_be_used_says_why() {
        assert!(parse("{").is_err());
        assert_eq!(
            parse(r#"{"scripts":{"dev":1}}"#),
            Err("`dev` must be a command".into())
        );
        assert!(
            parse(r#"{"scripts":["dev"]}"#)
                .unwrap_err()
                .contains("object")
        );
    }

    #[test]
    fn a_worktree_without_the_file_uses_its_projects() {
        let dir = tempfile::tempdir().unwrap();
        let (project, worktree) = (dir.path().join("app"), dir.path().join("wt"));
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&worktree).unwrap();
        let found = file(&worktree, &project);
        assert_eq!(found, project.join(FILE_NAME));
        assert_eq!(read(&found), Ok(Vec::new()));
        ensure(&found).unwrap();
        std::fs::write(&found, r#"{"scripts":{"a":"b"}}"#).unwrap();
        // What is there is left as it is.
        ensure(&found).unwrap();
        assert_eq!(read(&found), Ok(vec![script("a", "b")]));
        std::fs::write(worktree.join(FILE_NAME), "{}").unwrap();
        assert_eq!(file(&worktree, &project), worktree.join(FILE_NAME));
    }
}
