//! The committed Claude Code recordings (`fixtures/claude-code/`, at the
//! workspace root) are well formed and scrubbed: checked again here, not
//! only trusted from the recorder that wrote them. The hand-written
//! stand-ins in `fixtures/claude-code/synthetic/` get the same checks.

#![cfg(debug_assertions)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};

use oneiric_automation::claude_record::scenarios;
use oneiric_automation::claude_record::scrub::{JOINED_DELTAS, Scrubber, leaks, streamed_blocks};
use serde_json::Value;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/claude-code")
        .canonicalize()
        .expect("fixtures/claude-code exists")
}

/// The first line of every hand-written file in `synthetic/`.
const SYNTHETIC_NOTE: &str = r#"{"dir":"note","t_ms":0,"text":"synthetic: written by hand from @anthropic-ai/claude-agent-sdk 0.3.352 sdk.d.ts, not recorded; replace with a recording"}"#;

fn is_synthetic(path: &Path) -> bool {
    path.parent()
        .and_then(Path::file_name)
        .is_some_and(|folder| folder == "synthetic")
}

/// Every recording and every synthetic file, as (path, contents).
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
            let timed = record["t_ms"].is_u64();
            let ok = timed
                && match dir {
                    "in" => record["line"].is_object(),
                    "out" => record["line"].is_object() || record["text"].is_string(),
                    "spawn" => {
                        record["args"].is_array()
                            && (record["env"].is_null()
                                || record["env"]
                                    .as_object()
                                    .is_some_and(|env| env.values().all(Value::is_string)))
                    }
                    "exit" => record["code"].is_i64() || record["code"].is_null(),
                    "stderr" | "note" => record["text"].is_string(),
                    _ => false,
                };
            assert!(ok, "{}:{}: not a record: {line}", path.display(), i + 1);
        }
        let first_spawn = if is_synthetic(&path) {
            let (note, rest) = text.split_once('\n').unwrap_or_default();
            assert_eq!(note, SYNTHETIC_NOTE, "{}", path.display());
            rest
        } else {
            &text
        };
        assert!(
            first_spawn.starts_with(r#"{"dir":"spawn""#),
            "{}",
            path.display()
        );
    }
}

/// A synthetic file stands in for a scenario not yet recorded: once a
/// recording of it is committed, the synthetic file goes.
#[test]
fn synthetic_files_stand_in_only_for_scenarios_not_yet_recorded() {
    let all = recordings();
    let recorded: Vec<String> = all
        .iter()
        .filter(|(path, _)| !is_synthetic(path))
        .map(|(path, _)| path.file_stem().unwrap().to_string_lossy().into_owned())
        .collect();
    for (path, _) in all.iter().filter(|(path, _)| is_synthetic(path)) {
        let name = path.file_stem().unwrap().to_string_lossy();
        assert!(
            scenarios::ALL.iter().any(|s| s.name == name),
            "{}: names no scenario",
            path.display()
        );
        assert!(
            !recorded.iter().any(|r| *r == name),
            "{}: {name} is recorded now; delete the synthetic file",
            path.display()
        );
    }
}

/// Generic checks only (see [`leaks`]): they do not depend on who runs
/// the test. Each line, and each streamed block's whole text, since a
/// name split across two deltas is in neither delta alone.
#[test]
fn recordings_hold_nothing_identifying() {
    for (path, text) in recordings() {
        for (i, line) in text.lines().enumerate() {
            let found = leaks(line);
            assert!(found.is_empty(), "{}:{}: {found:?}", path.display(), i + 1);
        }
        let lines: Vec<&str> = text.lines().collect();
        for block in streamed_blocks(&lines) {
            let found = leaks(&block.joined());
            assert!(
                found.is_empty(),
                "{}: the block streamed at line {}: {found:?}",
                path.display(),
                block.lines[0] + 1
            );
        }
    }
}

/// Every `tool_use` input the CLI reported whole (in an `assistant`
/// message or a `can_use_tool` request), by tool use id.
fn tool_inputs(lines: &[&str]) -> Vec<(String, &'static str, Value)> {
    let mut found = Vec::new();
    for line in lines {
        let record: Value = serde_json::from_str(line).unwrap();
        let line = &record["line"];
        if record["dir"] != "out" {
            continue;
        }
        if line["type"] == "assistant" {
            for block in line["message"]["content"].as_array().into_iter().flatten() {
                if block["type"] == "tool_use" {
                    let id = block["id"].as_str().unwrap().to_owned();
                    found.push((id, "assistant", block["input"].clone()));
                }
            }
        }
        let request = &line["request"];
        if line["type"] == "control_request" && request["subtype"] == "can_use_tool" {
            let id = request["tool_use_id"].as_str().unwrap().to_owned();
            found.push((id, "can_use_tool", request["input"].clone()));
        }
    }
    found
}

/// A streamed tool input, joined, is the input the CLI then reports whole
/// (in the `assistant` message and any `can_use_tool` request): scrubbing
/// treated the deltas and the whole input alike. The CLI adds fields the
/// model did not stream (defaults such as Edit's `replace_all`;
/// ExitPlanMode streams `{}` and is reported with `plan` and
/// `planFilePath`), so every streamed field must be there with the same
/// value.
#[test]
fn streamed_tool_inputs_match_the_inputs_reported_whole() {
    let mut checked = 0;
    for (path, text) in recordings() {
        let lines: Vec<&str> = text.lines().collect();
        let whole = tool_inputs(&lines);
        for block in streamed_blocks(&lines) {
            if block.kind.as_deref() != Some("tool_use") {
                continue;
            }
            let id = block.tool_use_id.clone().unwrap();
            let joined = block.joined();
            let streamed: Value = if joined.is_empty() {
                Value::Object(Default::default())
            } else {
                serde_json::from_str(&joined)
                    .unwrap_or_else(|err| panic!("{}: {id}: {err}: {joined}", path.display()))
            };
            let mut seen = false;
            for (_, source, input) in whole.iter().filter(|(i, _, _)| *i == id) {
                seen = true;
                for (key, value) in streamed.as_object().unwrap() {
                    assert_eq!(
                        &input[key],
                        value,
                        "{}: {id} ({source}): {key}",
                        path.display()
                    );
                }
            }
            assert!(seen, "{}: {id} never reported whole", path.display());
            checked += 1;
        }
    }
    assert!(checked > 0, "no streamed tool input in any recording");
}

/// Scrubbing again changes nothing: no placeholder is renumbered (ids
/// were scrubbed consistently). The identity to hide is left empty, so the
/// test does not depend on who runs it; the recorder checks the recording
/// machine's identity before it writes a file.
#[test]
fn scrubbing_a_recording_again_changes_nothing() {
    for (path, text) in recordings() {
        let mut scrubber = Scrubber::new();
        scrubber.seed(&text);
        let lines: Vec<&str> = text.lines().collect();
        let again = scrubber.file(&lines).unwrap();
        for (i, (before, after)) in lines.iter().zip(&again).enumerate() {
            assert_eq!(after, before, "{}:{}", path.display(), i + 1);
        }
    }
}

/// Every delta type is one the scrubber joins per block, or
/// `signature_delta` (opaque, no text): a new text-bearing delta type
/// would otherwise be scrubbed one line at a time, where a name split
/// across two deltas gets through.
#[test]
fn every_delta_type_is_joined_or_a_signature() {
    for (path, text) in recordings() {
        for (i, line) in text.lines().enumerate() {
            let record: Value = serde_json::from_str(line).unwrap();
            let event = &record["line"]["event"];
            if record["dir"] != "out" || event["type"] != "content_block_delta" {
                continue;
            }
            let kind = event["delta"]["type"].as_str().unwrap_or_default();
            assert!(
                kind == "signature_delta" || JOINED_DELTAS.iter().any(|(k, _)| *k == kind),
                "{}:{}: delta type {kind:?}",
                path.display(),
                i + 1
            );
        }
    }
}
