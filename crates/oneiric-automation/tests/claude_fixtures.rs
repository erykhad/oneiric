//! The committed Claude Code recordings (`fixtures/claude-code/`, at the
//! workspace root) are well formed and scrubbed: checked again here, not
//! only trusted from the recorder that wrote them.

#![cfg(debug_assertions)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};

use oneiric_automation::claude_record::scenarios;
use oneiric_automation::claude_record::scrub::{Scrubber, leaks};
use serde_json::Value;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/claude-code")
        .canonicalize()
        .expect("fixtures/claude-code exists")
}

/// Every recording, as (path, contents).
fn recordings() -> Vec<(PathBuf, String)> {
    let mut found = Vec::new();
    for version in std::fs::read_dir(fixtures()).unwrap() {
        let version = version.unwrap().path();
        if !version.is_dir() {
            continue;
        }
        for file in std::fs::read_dir(&version).unwrap() {
            let path = file.unwrap().path();
            if path.extension().is_some_and(|e| e == "jsonl") {
                let text = std::fs::read_to_string(&path).unwrap();
                found.push((path, text));
            }
        }
    }
    found.sort();
    found
}

#[test]
fn every_scenario_has_a_recording() {
    let names: Vec<String> = recordings()
        .iter()
        .map(|(path, _)| path.file_stem().unwrap().to_string_lossy().into_owned())
        .collect();
    for scenario in &scenarios::ALL {
        assert!(
            names.iter().any(|n| n == scenario.name),
            "no recording of {}",
            scenario.name
        );
    }
}

#[test]
fn every_line_is_a_record() {
    for (path, text) in recordings() {
        for (i, line) in text.lines().enumerate() {
            let record: Value = serde_json::from_str(line)
                .unwrap_or_else(|err| panic!("{}:{}: {err}", path.display(), i + 1));
            let dir = record["dir"].as_str().unwrap_or_default();
            let ok = match dir {
                "in" => record["line"].is_object(),
                "out" => record["line"].is_object() || record["text"].is_string(),
                "spawn" => record["args"].is_array(),
                "exit" => record["code"].is_i64() || record["code"].is_null(),
                "stderr" | "note" => record["text"].is_string(),
                _ => false,
            };
            assert!(ok, "{}:{}: not a record: {line}", path.display(), i + 1);
        }
        assert!(text.starts_with(r#"{"dir":"spawn""#), "{}", path.display());
    }
}

#[test]
fn recordings_hold_nothing_identifying() {
    for (path, text) in recordings() {
        let found = leaks(&text);
        assert!(found.is_empty(), "{}: {found:?}", path.display());
    }
}

/// Scrubbing again, with whoever runs this test as the identity to hide,
/// changes nothing: no placeholder is renumbered (ids were scrubbed
/// consistently) and this machine's home folder and names are absent.
#[test]
fn scrubbing_a_recording_again_changes_nothing() {
    for (path, text) in recordings() {
        let mut scrubber = Scrubber::new();
        oneiric_automation::claude_record::add_identity(&mut scrubber);
        for (i, line) in text.lines().enumerate() {
            assert_eq!(scrubber.line(line), line, "{}:{}", path.display(), i + 1);
        }
    }
}
