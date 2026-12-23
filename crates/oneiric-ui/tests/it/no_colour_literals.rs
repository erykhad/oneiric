//! Views never write a literal colour: every colour comes from the theme.
//! This test reads the crate's sources (`src/` and `tests/`) and fails on a
//! colour literal anywhere outside `src/theme/`: a call to gpui's `rgb(`,
//! `rgba(` or `hsla(`, or a `#` hex colour (`#rgb`, `#rgba`, `#rrggbb`,
//! `#rrggbbaa`, the forms gpui parses). This file is skipped: its fixtures
//! are colour literals.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};

/// The colour constructors gpui exports.
const CALLS: [&str; 3] = ["rgb(", "rgba(", "hsla("];

/// The hex digit counts gpui's colour parser accepts.
const HEX_LENGTHS: [usize; 4] = [3, 4, 6, 8];

fn is_identifier(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The colour literals on `line`, as written.
fn colour_literals(line: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let preceded_by_identifier =
        |at: usize| line[..at].chars().next_back().is_some_and(is_identifier);
    for call in CALLS {
        for (at, _) in line.match_indices(call) {
            // `to_rgb(` is a method, not the free function; `gpui::rgb(` is
            // the function. Only an identifier character directly before
            // the name tells them apart.
            if !preceded_by_identifier(at) {
                found.push(&line[at..at + call.len()]);
            }
        }
    }
    for (at, _) in line.match_indices('#') {
        if preceded_by_identifier(at) {
            continue;
        }
        let rest = &line[at + 1..];
        let digits = rest.chars().take_while(char::is_ascii_hexdigit).count();
        let ends_word = !rest[digits..].chars().next().is_some_and(is_identifier);
        if HEX_LENGTHS.contains(&digits) && ends_word {
            found.push(&line[at..=at + digits]);
        }
    }
    found
}

/// Every file under `dir`, recursively.
pub(super) fn files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let entries = std::fs::read_dir(&dir).unwrap_or_else(|err| panic!("{dir:?}: {err}"));
        for entry in entries {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                found.push(path);
            }
        }
    }
    found
}

#[test]
fn finds_gpui_colour_calls() {
    assert_eq!(colour_literals("div().bg(rgb(0x1f2023))"), ["rgb("]);
    assert_eq!(colour_literals("gpui::rgba(0x1f2023ff)"), ["rgba("]);
    assert_eq!(colour_literals("let c = hsla(0., 0., 0.5, 1.);"), ["hsla("]);
}

#[test]
fn finds_hex_colours_of_every_length_gpui_parses() {
    for literal in ["#fff", "#ffff", "#1f2023", "#1F2023AA"] {
        let line = format!("let color = \"{literal}\";");
        assert_eq!(colour_literals(&line), [literal]);
    }
}

#[test]
fn ignores_what_only_looks_like_a_colour() {
    for line in [
        "#[derive(Debug)]",
        "#![allow(clippy::unwrap_used)]",
        "let s = r#\"raw\"#;",
        "format!(\"#{id}\")",
        "color.to_rgb()",
        "let issue = \"#12345\";",
        "let hash = \"#1f2023ab9\";",
        "let ident = \"#abcdefg\";",
    ] {
        assert_eq!(colour_literals(line), Vec::<&str>::new(), "{line}");
    }
}

#[test]
fn no_colour_literal_outside_the_theme() {
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let theme_dir = crate_dir.join("src").join("theme");
    let this_file = crate_dir
        .join("tests")
        .join("it")
        .join("no_colour_literals.rs");
    let mut offences = Vec::new();
    for dir in ["src", "tests"] {
        let dir = crate_dir.join(dir);
        if !dir.exists() {
            continue;
        }
        for path in files(&dir) {
            if path.starts_with(&theme_dir) || path == this_file {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            for (number, line) in text.lines().enumerate() {
                for literal in colour_literals(line) {
                    let path = path.strip_prefix(crate_dir).unwrap_or(&path).display();
                    offences.push(format!("{path}:{}: {literal}", number + 1));
                }
            }
        }
    }
    assert!(
        offences.is_empty(),
        "colour literals outside src/theme/ (use a theme token: Color, cx.colors() or cx.theme()):\n{}",
        offences.join("\n")
    );
}
