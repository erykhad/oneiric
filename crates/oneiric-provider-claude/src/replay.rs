//! Tests only: play a recording from `fixtures/claude-code/` as the
//! `claude` at the other end of a [`Transport`]. Its `out` lines are fed
//! in order; at each `in` line it waits for the session to write that line
//! and compares the two as JSON.
//!
//! Private to this crate's tests for now. When another crate needs it (the
//! engine's provider executor), it moves behind `test-support` or into
//! `oneiric-provider-replay` (ADR 0008).

use std::path::PathBuf;
use std::time::Duration;

use serde_json::Value;
use tokio::task::JoinHandle;

use crate::transport::Transport;

/// How long the player waits for the session's next line.
const WAIT: Duration = Duration::from_secs(5);

/// One line of a recording the player acts on.
#[derive(Debug, Clone)]
pub(crate) enum Step {
    /// `claude` wrote this.
    Out(String),
    /// The host wrote this.
    In(Value),
}

/// The steps of process number `process` (0 for the first `spawn`) of
/// recording `name` (`plain-turn`) of CLI `version`.
pub(crate) fn load(version: &str, name: &str, process: usize) -> Vec<Step> {
    let path = dir(version).join(format!("{name}.jsonl"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("{path:?}: {err}"));
    let mut spawns = 0usize;
    let mut steps = Vec::new();
    for record in text.lines() {
        let record: Value = serde_json::from_str(record).unwrap();
        match record["dir"].as_str() {
            Some("spawn") => spawns += 1,
            _ if spawns != process + 1 => {}
            Some("out") => steps.push(Step::Out(match &record["line"] {
                Value::Null => record["text"].as_str().unwrap_or_default().to_owned(),
                line => line.to_string(),
            })),
            Some("in") => steps.push(Step::In(record["line"].clone())),
            _ => {}
        }
    }
    steps
}

/// How many processes recording `name` holds.
pub(crate) fn processes(version: &str, name: &str) -> usize {
    let text = std::fs::read_to_string(dir(version).join(format!("{name}.jsonl"))).unwrap();
    text.lines()
        .filter(|record| record.starts_with(r#"{"dir":"spawn""#))
        .count()
}

/// The names of every recording of CLI `version`.
pub(crate) fn recordings(version: &str) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir(version))
        .unwrap()
        .filter_map(|entry| {
            let path = entry.unwrap().path();
            (path.extension()? == "jsonl").then(|| path.file_stem()?.to_str().map(str::to_owned))?
        })
        .collect();
    names.sort();
    names
}

fn dir(version: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/claude-code")
        .join(version)
}

/// What the player saw.
#[derive(Debug, Default)]
pub(crate) struct Report {
    /// `in` lines the session wrote as recorded.
    pub(crate) matched: usize,
    /// The first line the session wrote that differs: (expected, written).
    pub(crate) mismatch: Option<(Value, String)>,
    /// `in` lines never reached (the session stopped writing, or the test
    /// ended before them).
    pub(crate) unreached: usize,
}

/// Play `steps` against the returned transport end.
pub(crate) fn play(steps: Vec<Step>) -> (Transport, JoinHandle<Report>) {
    let (session_end, mut claude) = Transport::pair();
    let player = tokio::spawn(async move {
        let mut report = Report::default();
        let mut steps = steps.into_iter();
        for step in steps.by_ref() {
            match step {
                Step::Out(line) => {
                    if claude.outgoing.send(line).is_err() {
                        break;
                    }
                }
                Step::In(expected) => {
                    let Ok(Some(line)) = tokio::time::timeout(WAIT, claude.incoming.recv()).await
                    else {
                        report.unreached += 1;
                        break;
                    };
                    let written: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
                    if written != expected {
                        report.mismatch = Some((expected, line));
                        break;
                    }
                    report.matched += 1;
                }
            }
        }
        report.unreached += steps.filter(|s| matches!(s, Step::In(_))).count();
        report
    });
    (session_end, player)
}
