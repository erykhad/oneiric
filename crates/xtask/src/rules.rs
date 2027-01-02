use crate::shell::{git, root};
use anyhow::{Result, bail};
use std::{fs, path::Path};

/// Agents read whole files, and two agents in one file conflict.
const MAX_LINES: usize = 800;

/// Their manifests say `test = false`.
const NO_UNIT_TESTS: [&str; 2] = ["crates/oneiric-ui/src/", "crates/oneiric/src/"];

pub fn check() -> Result<()> {
    let files = git(&[
        // Otherwise Git puts names like żółw.md in quotes.
        "-c",
        "core.quotePath=false",
        "ls-files",
        "--cached",
        "--others",
        "--exclude-standard",
    ])?;
    let mut problems = Vec::new();
    for file in files.lines() {
        // A deleted file is listed until the deletion is committed.
        let Ok(text) = fs::read_to_string(root().join(file)) else {
            continue;
        };
        if file.ends_with(".rs") {
            problems.extend(too_long(file, &text));
            problems.extend(never_compiled(file));
            problems.extend(never_run(file, &text));
        }
        if file.ends_with("Cargo.toml") {
            problems.extend(other_name_than_folder(file, &text));
        }
        if file.ends_with(".md") {
            problems.extend(dead_links(file, &text));
        }
    }
    if !problems.is_empty() {
        bail!("{}\nFAILED rules", problems.join("\n"));
    }
    say!("ok    rules");
    Ok(())
}

fn too_long(file: &str, text: &str) -> Option<String> {
    let lines = text.lines().count();
    (lines > MAX_LINES).then(|| {
        format!(
            "{file}: {lines} lines, {MAX_LINES} at most. Move one whole concept to its own file."
        )
    })
}

/// Rust ignores a file without a word if no `mod` names it.
fn never_compiled(file: &str) -> Option<String> {
    let path = Path::new(file);
    let name = path.file_stem()?.to_str()?;
    let folder = path.parent()?;
    let is_program = ["benches", "examples", "tests"]
        .iter()
        .any(|name| folder.ends_with(name));
    if is_program || matches!(name, "build" | "lib" | "main") {
        return None;
    }
    let parents = [
        folder.join("lib.rs"),
        folder.join("main.rs"),
        folder.with_extension("rs"),
    ];
    let is_named = parents.iter().any(|parent| {
        fs::read_to_string(root().join(parent)).is_ok_and(|text| names_module(&text, name))
    });
    (!is_named).then(|| {
        let parent = parents.iter().find(|parent| root().join(parent).exists());
        let parent = parent.map_or("the file above it".into(), |path| path.to_string_lossy());
        let parent = parent.replace('\\', "/");
        format!("{file}: nothing compiles it. Add `mod {name};` to {parent}.")
    })
}

fn names_module(text: &str, name: &str) -> bool {
    text.lines().any(|line| {
        line.trim()
            .strip_suffix(';')
            .and_then(|line| line.strip_suffix(name))
            .is_some_and(|line| line.ends_with("mod "))
    })
}

fn never_run(file: &str, text: &str) -> Option<String> {
    let has_test = ["#[cfg(test)]", "#[test]", "::test]"]
        .iter()
        .any(|test| text.contains(test));
    (has_test && NO_UNIT_TESTS.iter().any(|folder| file.starts_with(folder))).then(|| {
        format!(
            "{file}: a test here never runs. Move it to crates/oneiric-ui/tests/it/, or the logic to oneiric-core."
        )
    })
}

/// `setup` tells the crates of this workspace from others by their folders.
fn other_name_than_folder(file: &str, text: &str) -> Option<String> {
    let folder = file.strip_prefix("crates/")?.strip_suffix("/Cargo.toml")?;
    (!text.contains(&format!("name = \"{folder}\"")))
        .then(|| format!("{file}: give the crate the name of its folder, {folder}."))
}

fn dead_links(file: &str, text: &str) -> Vec<String> {
    let folder = Path::new(file).parent().unwrap_or(Path::new(""));
    links(text)
        .filter(|link| !root().join(folder).join(link).exists())
        .map(|link| format!("{file}: links to {link}, which does not exist. Correct or remove it."))
        .collect()
}

fn links(text: &str) -> impl Iterator<Item = &str> {
    text.split("](")
        .skip(1)
        .filter_map(|rest| rest.split(')').next())
        .filter(|link| !link.contains("://") && !link.starts_with('#'))
        .filter_map(|link| link.split('#').next())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_files_only() {
        let text = "[a](docs/a.md) [b](https://b.c) [c](#c) [d](d.md#part)";
        assert_eq!(links(text).collect::<Vec<_>>(), ["docs/a.md", "d.md"]);
    }

    #[test]
    fn a_module_is_named_by_its_whole_name() {
        assert!(names_module("mod a;\npub(crate) mod zoom;\n", "zoom"));
        assert!(!names_module("mod my_zoom;\n// mod zoom\n", "zoom"));
    }

    #[test]
    fn a_file_may_have_the_maximum_length_but_no_more() {
        assert_eq!(too_long("a.rs", &"\n".repeat(MAX_LINES)), None);
        assert!(too_long("a.rs", &"\n".repeat(MAX_LINES + 1)).is_some());
    }
}
