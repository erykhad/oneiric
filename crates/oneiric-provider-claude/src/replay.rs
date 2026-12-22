//! Play a recording from `fixtures/claude-code/` as the `claude` at the
//! other end of a [`Transport`]. Its `out` lines are fed in order; at each
//! `in` line the player waits for the session to write a line.
//!
//! - [`play`] (this crate's tests) compares each line the session writes
//!   with the recorded one, as JSON, and stops at the first difference.
//! - [`play_leniently`] (also behind `test-support`, for
//!   [`crate::testing::FakeClaude`]) waits for a line of the recorded kind,
//!   answers requests the recording does not have, and gives the session's
//!   own request ids to the recorded answers, so a host that words its
//!   messages differently, or asks for more, still gets the recording.
//!   Where the recorder closed `claude`'s input it waits for the session
//!   to close its end, and at the recorded `exit` it closes its own, as
//!   the process did, so a recording (or a synthetic file) can end with
//!   `claude` exiting mid-turn.

// Test helpers: a recording that is missing or not JSON is a broken
// fixture, and failing the test at once is the point.
#![allow(clippy::unwrap_used)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
#[cfg(test)]
use std::time::Duration;

use serde_json::Value;
use tokio::task::JoinHandle;

use crate::transport::Transport;

/// How long the player waits for the session's next line.
#[cfg(test)]
const WAIT: Duration = Duration::from_secs(5);

/// One line of a recording the player acts on.
#[derive(Debug, Clone)]
pub(crate) enum Step {
    /// `claude` wrote this.
    Out(String),
    /// The host wrote this.
    In(Value),
    /// The recorder closed `claude`'s input here.
    CloseStdin,
    /// The recorder killed the process tree here (an `exit` follows).
    Killed,
    /// Wait for the host to close its end, as a process the host kills
    /// does: [`held_at_kill`] puts it where the recorder killed it.
    #[cfg_attr(
        not(feature = "test-support"),
        expect(dead_code, reason = "only other crates' tests hold a fake at its kill")
    )]
    Hold,
    /// The process exited here.
    Exit,
}

/// `steps` with the recorder's kill left to the host: the fake goes on
/// running (answering requests) until the host closes it, instead of
/// exiting by itself, as a `claude` a restarting daemon kills does.
#[cfg_attr(
    not(feature = "test-support"),
    expect(dead_code, reason = "only other crates' tests hold a fake at its kill")
)]
pub(crate) fn held_at_kill(steps: Vec<Step>) -> Vec<Step> {
    steps
        .into_iter()
        .map(|step| match step {
            Step::Killed => Step::Hold,
            step => step,
        })
        .collect()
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
            Some("note") if record["text"] == "recorder closes stdin" => {
                steps.push(Step::CloseStdin);
            }
            Some("note")
                if record["text"]
                    .as_str()
                    .is_some_and(|text| text.starts_with("recorder kills the process tree")) =>
            {
                steps.push(Step::Killed);
            }
            Some("exit") => steps.push(Step::Exit),
            _ => {}
        }
    }
    steps
}

/// How many processes recording `name` holds.
#[cfg(test)]
pub(crate) fn processes(version: &str, name: &str) -> usize {
    let text = std::fs::read_to_string(dir(version).join(format!("{name}.jsonl"))).unwrap();
    text.lines()
        .filter(|record| record.starts_with(r#"{"dir":"spawn""#))
        .count()
}

/// The names of every recording of CLI `version`.
#[cfg(test)]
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
#[cfg(test)]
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
#[cfg(test)]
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
                Step::CloseStdin | Step::Killed | Step::Hold | Step::Exit => {}
            }
        }
        report.unreached += steps.filter(|s| matches!(s, Step::In(_))).count();
        report
    });
    (session_end, player)
}

/// Play `steps` leniently against the returned transport end (see the
/// module's documentation), then answer the session's requests until it
/// closes its end. Returns the lines the session wrote.
#[cfg(test)]
pub(crate) fn play_leniently(steps: Vec<Step>) -> (Transport, JoinHandle<Vec<Value>>) {
    let written = Written::default();
    let (session_end, player) = play_into(steps, written.clone());
    let player = tokio::spawn(async move {
        let _ = player.await;
        written.lines()
    });
    (session_end, player)
}

/// The lines a session wrote to its player so far.
#[derive(Debug, Clone, Default)]
pub(crate) struct Written(Arc<Mutex<Vec<Value>>>);

impl Written {
    fn push(&self, line: Value) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(line);
    }

    pub(crate) fn lines(&self) -> Vec<Value> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// [`play_leniently`], adding each line to `written` as it comes.
pub(crate) fn play_into(steps: Vec<Step>, written: Written) -> (Transport, JoinHandle<()>) {
    let (session_end, mut claude) = Transport::pair();
    let player = tokio::spawn(async move {
        // Recorded request ids of the session's requests, and the ids the
        // session gave them.
        let mut ids: HashMap<String, String> = HashMap::new();
        // Answers to `claude`'s requests the session gave before the
        // recorded host did (it had a message to send first).
        let mut early: Vec<Value> = Vec::new();
        for step in steps {
            match step {
                Step::Out(line) => {
                    let line = with_session_ids(line, &ids);
                    if claude.outgoing.send(line).is_err() {
                        return;
                    }
                }
                Step::In(expected) if early.iter().any(|line| same_kind(line, &expected)) => {}
                Step::In(expected) => loop {
                    let Some(line) = claude.incoming.recv().await else {
                        return;
                    };
                    let line: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
                    written.push(line.clone());
                    if same_kind(&line, &expected) {
                        if let (Some(recorded), Some(given)) =
                            (expected["request_id"].as_str(), line["request_id"].as_str())
                        {
                            ids.insert(recorded.to_owned(), given.to_owned());
                        }
                        break;
                    }
                    answer_unrecorded(&claude, &line);
                    if line["type"] == "control_response" {
                        early.push(line);
                    }
                },
                Step::Killed => {}
                Step::CloseStdin | Step::Hold => {
                    while let Some(line) = claude.incoming.recv().await {
                        let line: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
                        answer_unrecorded(&claude, &line);
                        written.push(line);
                    }
                }
                // Dropping our end closes the session's stdout.
                Step::Exit => return,
            }
        }
        // The recording is over; stay until the session closes its end.
        while let Some(line) = claude.incoming.recv().await {
            let line: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
            answer_unrecorded(&claude, &line);
            written.push(line);
        }
    });
    (session_end, player)
}

/// Whether the session's `line` is the kind of line the recording has
/// next: the same type, and for a request the same subtype, for an answer
/// the same request.
fn same_kind(line: &Value, expected: &Value) -> bool {
    line["type"] == expected["type"]
        && match expected["type"].as_str() {
            Some("control_request") => line["request"]["subtype"] == expected["request"]["subtype"],
            Some("control_response") => {
                line["response"]["request_id"] == expected["response"]["request_id"]
            }
            _ => true,
        }
}

/// Answer a request of the session's that the recording does not have
/// (`set_permission_mode`, an interrupt after the end): a success, but
/// for `stop_task`, which is refused, since the recording's task goes on.
fn answer_unrecorded(claude: &Transport, line: &Value) {
    if line["type"] == "control_request" {
        let request_id = &line["request_id"];
        let response = if line["request"]["subtype"] == "stop_task" {
            serde_json::json!({"subtype": "error", "request_id": request_id,
                               "error": "the recording stops no task"})
        } else {
            serde_json::json!({"subtype": "success", "request_id": request_id, "response": {}})
        };
        let answer = serde_json::json!({"type": "control_response", "response": response});
        let _ = claude.outgoing.send(answer.to_string());
    }
}

/// A recorded answer to one of the session's requests, under the id the
/// session gave it.
fn with_session_ids(line: String, ids: &HashMap<String, String>) -> String {
    let Ok(mut value) = serde_json::from_str::<Value>(&line) else {
        return line;
    };
    if value["type"] != "control_response" {
        return line;
    }
    let given = value["response"]["request_id"]
        .as_str()
        .and_then(|recorded| ids.get(recorded));
    match given {
        Some(given) => {
            value["response"]["request_id"] = Value::String(given.clone());
            value.to_string()
        }
        None => line,
    }
}
