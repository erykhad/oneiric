//! What a turn shows, worked out from `claude`'s messages (ADR 0011):
//! each finished piece of the conversation (a reply's text, a thought, a
//! tool call and its result, a task starting or ending) as a
//! [`TranscriptPiece`], and what streams of the reply or thought in
//! progress as [`Streaming`], which is never kept.
//!
//! Like the rest of the [`crate::run`] tracker it does no IO, so the
//! recordings drive it line by line.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::message::Message;

/// The most of a tool's output (or of a file change's text) kept: a
/// command's last lines matter most, so a longer one keeps its first
/// quarter and its last three quarters, with how much was left out
/// between.
pub const OUTPUT_LIMIT: usize = 16 * 1024;

/// The model `claude` gives a message it wrote itself, not a model.
const SYNTHETIC_MODEL: &str = "<synthetic>";

/// A finished piece of a turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptPiece {
    /// The tool call (a subagent) it belongs to, if any.
    pub parent: Option<String>,
    /// The model that wrote it, as `claude` names it, if it is a
    /// subagent's own message (`task_started` does not say).
    pub model: Option<String>,
    pub kind: PieceKind,
}

/// What a [`TranscriptPiece`] is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PieceKind {
    Text {
        text: String,
    },
    /// A thought; `text` is what `claude` showed of it, often nothing.
    Thinking {
        text: Option<String>,
    },
    ToolCall(ToolUse),
    ToolResult(ToolEnd),
    TaskStarted {
        task_id: String,
        tool_id: Option<String>,
        description: String,
        kind: TaskKind,
        background: bool,
        /// A subagent's type (`general-purpose`), if `claude` says.
        agent_type: Option<String>,
        /// What the subagent was asked, shortened to [`OUTPUT_LIMIT`].
        prompt: Option<String>,
    },
    TaskEnded {
        task_id: String,
        status: TaskOutcome,
        summary: Option<String>,
        /// How many tokens a subagent (or a workflow's agents) used, if
        /// `claude` says; it does not for one that was stopped.
        tokens: Option<u64>,
        /// How long it ran, if `claude` says.
        duration_ms: Option<u64>,
    },
}

/// What a task is (`task_type`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskKind {
    /// `local_agent`.
    Subagent,
    /// A command, or a kind of task `claude` has not shown yet.
    Command,
    /// `local_workflow`: a script that starts agents of its own, with its
    /// `workflow_name`. Its agents have no task events or messages.
    Workflow { name: Option<String> },
}

/// A tool call, in the words a person is shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolUse {
    pub id: String,
    /// The tool's name (`Bash`, `Edit`, `mcp__server__tool`).
    pub tool: String,
    pub kind: ToolKind,
    /// What it acts on: a file (relative to the working folder when it is
    /// inside it), a command, a pattern, a URL.
    pub target: String,
    pub change: Option<Change>,
}

/// What kind of thing a tool does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolKind {
    Read,
    Edit,
    Write,
    Search,
    Command,
    Fetch,
    Agent,
    Plan,
    /// oneiric's own [`crate::CREATE_THREADS`].
    Threads,
    Other,
}

/// A change to a file: the text replaced and its replacement, each
/// shortened to [`OUTPUT_LIMIT`], with their line counts from before.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub removed: String,
    pub added: String,
    pub lines_removed: u32,
    pub lines_added: u32,
}

/// A tool call's result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolEnd {
    pub id: String,
    pub status: ToolOutcome,
    /// What it printed or returned, shortened to [`OUTPUT_LIMIT`].
    pub output: Option<String>,
    /// What came of it in a few words ("64 lines", "exit code 1").
    pub detail: Option<String>,
    /// The tests it ran, for a command whose output sums them up.
    pub tests: Option<TestCounts>,
    /// Where an edit went in its file (`structuredPatch`); none for one too
    /// long to keep, or of a new file.
    pub hunks: Vec<Hunk>,
}

/// How many tests a command ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TestCounts {
    pub passed: u32,
    pub failed: u32,
}

/// Lines of a file an edit changed, with those around them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    pub old_start: u32,
    pub new_start: u32,
    /// Each starts with ` `, `-` or `+`.
    pub lines: Vec<String>,
}

/// The most lines an edit's hunks may have to be kept: one with more shows
/// its text.
const HUNK_LINES: usize = 400;

/// How a tool call went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolOutcome {
    Succeeded,
    Failed,
    Denied,
    Stopped,
}

/// How a task ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskOutcome {
    Completed,
    Stopped,
    Failed,
}

/// The reply or thought `claude` is writing now, as far as it has got.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Streaming {
    /// A thought (`true`) or the reply.
    pub thinking: bool,
    pub text: String,
}

/// What the transcriber worked out from one message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Transcribed {
    Piece(TranscriptPiece),
    /// What streams now; `None` once nothing does.
    Streaming(Option<Streaming>),
}

/// Works out the transcript from `claude`'s messages, one at a time.
#[derive(Debug, Default)]
pub(crate) struct Transcriber {
    /// The working folder `claude` reports (`system/init`), so paths
    /// inside it are shown relative to it.
    cwd: Option<String>,
    /// The block streaming now, if any.
    streaming: Option<Streaming>,
    /// The running tasks whose start was reported, by id, so only their
    /// ends are.
    tasks: HashMap<String, RunningTask>,
    /// The tool calls subagents wait for, in order.
    waiting: Vec<InnerCall>,
    /// Calls reported stopped with their subagent: `claude` sends their
    /// results after the task's end, which would be told twice.
    stopped: HashSet<String>,
}

#[derive(Debug)]
struct RunningTask {
    /// The tool call that started it: its subagent's `parent`.
    tool_id: Option<String>,
    description: String,
}

/// A subagent's tool call.
#[derive(Debug)]
struct InnerCall {
    id: String,
    parent: String,
}

impl Transcriber {
    pub(crate) fn observe(&mut self, message: &Message) -> Vec<Transcribed> {
        match message {
            Message::SystemInit(init) => {
                self.cwd.clone_from(&init.cwd);
                Vec::new()
            }
            Message::Assistant(assistant) if assistant.error.is_none() => {
                self.assistant(&assistant.raw, assistant.parent_tool_use_id.clone())
            }
            Message::Unknown(value) => match (value["type"].as_str(), value["subtype"].as_str()) {
                (Some("stream_event"), _) => self.stream(value),
                (Some("user"), _) => self.tool_results(value),
                (Some("system"), Some("task_started")) => self.task_started(value),
                (Some("system"), Some("task_notification")) => self.task_ended(value),
                _ => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    /// A partial message: what the reply or thought in progress says so
    /// far. A subagent's (it has a parent) is not shown as it streams.
    fn stream(&mut self, value: &Value) -> Vec<Transcribed> {
        if !value["parent_tool_use_id"].is_null() {
            return Vec::new();
        }
        let event = &value["event"];
        match event["type"].as_str() {
            Some("content_block_start") => {
                self.streaming = match event["content_block"]["type"].as_str() {
                    Some("thinking") => Some(Streaming {
                        thinking: true,
                        text: String::new(),
                    }),
                    Some("text") => Some(Streaming {
                        thinking: false,
                        text: String::new(),
                    }),
                    _ => None,
                };
                // A thought shows at once ("Thinking"); a reply once it
                // has words.
                match &self.streaming {
                    Some(streaming) if streaming.thinking => {
                        vec![Transcribed::Streaming(Some(streaming.clone()))]
                    }
                    _ => Vec::new(),
                }
            }
            Some("content_block_delta") => {
                let delta = &event["delta"];
                let more = match delta["type"].as_str() {
                    Some("text_delta") => delta["text"].as_str(),
                    Some("thinking_delta") => delta["thinking"].as_str(),
                    _ => None,
                };
                match (&mut self.streaming, more) {
                    (Some(streaming), Some(more)) if !more.is_empty() => {
                        streaming.text.push_str(more);
                        vec![Transcribed::Streaming(Some(streaming.clone()))]
                    }
                    _ => Vec::new(),
                }
            }
            Some("message_stop") => self.stop_streaming(),
            _ => Vec::new(),
        }
    }

    fn stop_streaming(&mut self) -> Vec<Transcribed> {
        match self.streaming.take() {
            Some(_) => vec![Transcribed::Streaming(None)],
            None => Vec::new(),
        }
    }

    /// A finished `assistant` message: its blocks, each a piece.
    fn assistant(&mut self, raw: &Value, parent: Option<String>) -> Vec<Transcribed> {
        let mut out = Vec::new();
        if parent.is_none() {
            out.extend(self.stop_streaming());
        }
        // What `claude` writes itself names no real model.
        let model = parent
            .as_ref()
            .and_then(|_| text_of(&raw["message"]["model"]))
            .filter(|model| model != SYNTHETIC_MODEL);
        let blocks = raw["message"]["content"].as_array().into_iter().flatten();
        for block in blocks {
            let kind = match block["type"].as_str() {
                Some("text") => match block["text"].as_str().map(str::trim) {
                    Some(text) if !text.is_empty() => PieceKind::Text {
                        text: text.to_owned(),
                    },
                    _ => continue,
                },
                Some("thinking") => PieceKind::Thinking {
                    text: block["thinking"]
                        .as_str()
                        .map(str::trim)
                        .filter(|text| !text.is_empty())
                        .map(str::to_owned),
                },
                Some("tool_use") => match tool_use(block, self.cwd.as_deref()) {
                    Some(call) => {
                        if let Some(parent) = &parent {
                            self.waiting.push(InnerCall {
                                id: call.id.clone(),
                                parent: parent.clone(),
                            });
                        }
                        PieceKind::ToolCall(call)
                    }
                    None => continue,
                },
                _ => continue,
            };
            out.push(Transcribed::Piece(TranscriptPiece {
                parent: parent.clone(),
                model: model.clone(),
                kind,
            }));
        }
        out
    }

    /// A subagent, a workflow, or a command run in the background,
    /// started. A command run in the foreground is a task too, but its
    /// tool call already shows it. `claude` does not say whether a
    /// workflow runs in the background; it does.
    fn task_started(&mut self, value: &Value) -> Vec<Transcribed> {
        let Some(task_id) = value["task_id"].as_str() else {
            return Vec::new();
        };
        let kind = match value["task_type"].as_str() {
            Some("local_agent") => TaskKind::Subagent,
            Some("local_workflow") => TaskKind::Workflow {
                name: text_of(&value["workflow_name"]),
            },
            _ => TaskKind::Command,
        };
        let workflow = matches!(kind, TaskKind::Workflow { .. });
        let background = value["is_backgrounded"].as_bool().unwrap_or(workflow);
        if kind == TaskKind::Command && !background {
            return Vec::new();
        }
        // A workflow's is its script, which nobody was asked.
        let prompt = text_of(&value["prompt"])
            .filter(|_| !workflow)
            .map(|prompt| shorten(&prompt));
        let tool_id = value["tool_use_id"].as_str().map(str::to_owned);
        let description = value["description"].as_str().unwrap_or_default().to_owned();
        self.tasks.insert(
            task_id.to_owned(),
            RunningTask {
                tool_id: tool_id.clone(),
                description: description.clone(),
            },
        );
        vec![Transcribed::Piece(TranscriptPiece {
            parent: None,
            model: None,
            kind: PieceKind::TaskStarted {
                task_id: task_id.to_owned(),
                tool_id,
                description,
                kind,
                background,
                agent_type: text_of(&value["subagent_type"]),
                prompt,
            },
        })]
    }

    /// A task ended. One stopped takes the call its subagent was making
    /// with it: that is reported first, so everything the subagent showed
    /// comes before its end.
    fn task_ended(&mut self, value: &Value) -> Vec<Transcribed> {
        let Some(task_id) = value["task_id"].as_str() else {
            return Vec::new();
        };
        let Some(task) = self.tasks.remove(task_id) else {
            return Vec::new();
        };
        let status = match value["status"].as_str() {
            Some("completed") => TaskOutcome::Completed,
            Some("stopped" | "killed") => TaskOutcome::Stopped,
            _ => TaskOutcome::Failed,
        };
        let (ended, waiting) = std::mem::take(&mut self.waiting)
            .into_iter()
            .partition::<Vec<_>, _>(|call| task.tool_id.as_ref() == Some(&call.parent));
        self.waiting = waiting;
        let mut out = Vec::new();
        if status == TaskOutcome::Stopped {
            for call in ended {
                self.stopped.insert(call.id.clone());
                out.push(Transcribed::Piece(TranscriptPiece {
                    parent: Some(call.parent),
                    model: None,
                    kind: PieceKind::ToolResult(ToolEnd {
                        id: call.id,
                        status: ToolOutcome::Stopped,
                        output: None,
                        detail: None,
                        tests: None,
                        hunks: Vec::new(),
                    }),
                }));
            }
        }
        // A stopped task's only repeats what it was started to do: it
        // reported nothing.
        let summary = text_of(&value["summary"])
            .filter(|summary| status != TaskOutcome::Stopped || summary != task.description.trim());
        out.push(Transcribed::Piece(TranscriptPiece {
            parent: None,
            model: None,
            kind: PieceKind::TaskEnded {
                task_id: task_id.to_owned(),
                status,
                summary,
                tokens: value["usage"]["total_tokens"].as_u64(),
                // A subagent's is in its usage, a command's beside it.
                duration_ms: value["usage"]["duration_ms"]
                    .as_u64()
                    .or_else(|| value["duration_ms"].as_u64()),
            },
        }));
        out
    }

    /// The tool results in a `user` message, but for those already told
    /// with their stopped subagent.
    fn tool_results(&mut self, value: &Value) -> Vec<Transcribed> {
        let mut results = tool_results(value);
        results.retain(|result| {
            let Transcribed::Piece(TranscriptPiece {
                kind: PieceKind::ToolResult(ToolEnd { id, .. }),
                ..
            }) = result
            else {
                return true;
            };
            self.waiting.retain(|call| call.id != *id);
            !self.stopped.remove(id)
        });
        results
    }
}

/// A string field's text, if it has any.
pub(crate) fn text_of(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// The tool results in a `user` message.
fn tool_results(value: &Value) -> Vec<Transcribed> {
    let parent = value["parent_tool_use_id"].as_str().map(str::to_owned);
    let meta = value["tool_result_meta"].as_array();
    let results: Vec<&Value> = value["message"]["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|block| block["type"] == "tool_result")
        .collect();
    // What the tool returned besides its text is the message's: it can only
    // be told whose it is with one result.
    let returned = match results[..] {
        [_] => &value["tool_use_result"],
        _ => &Value::Null,
    };
    results
        .into_iter()
        .filter_map(|block| {
            let id = block["tool_use_id"].as_str()?;
            let meta = meta
                .into_iter()
                .flatten()
                .find(|meta| meta["id"].as_str() == Some(id));
            let status = match meta {
                Some(meta) if meta["permission_decision"]["decision"] == "reject" => {
                    ToolOutcome::Denied
                }
                Some(meta) if was_stopped(meta) => ToolOutcome::Stopped,
                _ if block["is_error"].as_bool() == Some(true) => ToolOutcome::Failed,
                _ => ToolOutcome::Succeeded,
            };
            let text = result_text(&block["content"]);
            let tests = text
                .as_deref()
                .filter(|_| returned["stdout"].is_string() || status == ToolOutcome::Failed)
                .and_then(tests_in);
            let exit_code = text
                .as_deref()
                .filter(|_| status == ToolOutcome::Failed)
                .and_then(|text| text.lines().next()?.strip_prefix("Exit code "))
                .and_then(|code| code.trim().parse::<i32>().ok());
            let detail = match (tests, exit_code) {
                (Some(tests), _) => Some(tests.words()),
                (None, Some(code)) => Some(format!("exit code {code}")),
                (None, None) => detail_of(returned),
            };
            Some(Transcribed::Piece(TranscriptPiece {
                parent: parent.clone(),
                model: None,
                kind: PieceKind::ToolResult(ToolEnd {
                    id: id.to_owned(),
                    status,
                    output: text.map(|text| shorten(&text)),
                    detail,
                    tests,
                    hunks: hunks_of(&returned["structuredPatch"]),
                }),
            }))
        })
        .collect()
}

/// Whether a tool call's result says it was stopped: by an interrupt
/// (`non_execution_kind` `user-rejected`), with the subagent that made it
/// (`stop_kind`), or, for the Agent call the turn waited for, with its
/// subagent (`interrupted`).
fn was_stopped(meta: &Value) -> bool {
    meta["stop_kind"] == "user-rejected"
        || matches!(
            meta["non_execution_kind"].as_str(),
            Some("user-rejected" | "interrupted")
        )
}

impl TestCounts {
    /// `6 passed`, or `1 failed · 5 passed`.
    fn words(self) -> String {
        match (self.failed, self.passed) {
            (0, passed) => format!("{passed} passed"),
            (failed, 0) => format!("{failed} failed"),
            (failed, passed) => format!("{failed} failed · {passed} passed"),
        }
    }
}

/// `n` of `what`, in words: `1 line`, `64 lines`.
fn count(n: u64, what: &str) -> String {
    match (n, what.strip_suffix("ch")) {
        (1, _) => format!("1 {what}"),
        (_, Some(_)) => format!("{n} {what}es"),
        (_, None) => format!("{n} {what}s"),
    }
}

/// What a tool returned, in a few words: how many lines were read, or how
/// many matches or files a search found.
fn detail_of(returned: &Value) -> Option<String> {
    if let Some(lines) = returned["file"]["numLines"].as_u64() {
        return Some(count(lines, "line"));
    }
    let files = returned["numFiles"].as_u64();
    let matches = returned["numMatches"]
        .as_u64()
        .or_else(|| (returned["mode"] == "content").then(|| returned["numLines"].as_u64())?);
    match (matches, files) {
        (Some(matches), Some(files)) if files > 0 => Some(format!(
            "{} in {}",
            count(matches, "match"),
            count(files, "file")
        )),
        (Some(matches), _) => Some(count(matches, "match")),
        (None, Some(files)) => Some(count(files, "file")),
        (None, None) => None,
    }
}

/// How many tests `output` says ran, from the lines test runners sum up
/// with: vitest's and Jest's `Tests`, Cargo's `test result:` (one per
/// binary, added up), nextest's `Summary` and pytest's last line. `None`
/// when none does.
fn tests_in(output: &str) -> Option<TestCounts> {
    let mut found: Option<TestCounts> = None;
    for line in output.lines() {
        let line = without_colours(line);
        let line = line.trim().trim_matches('=').trim();
        let cargo = line.starts_with("test result:");
        let pytest = line.contains(" in ") && line.ends_with('s') && starts_with_count(line);
        let sums_up = cargo
            || pytest
            || line.starts_with("Tests ")
            || line.starts_with("Tests:")
            || (line.starts_with("Summary [") && line.contains("tests run:"));
        if !sums_up {
            continue;
        }
        let words: Vec<&str> = line
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect();
        let before = |what: &str| {
            words
                .windows(2)
                .find(|pair| pair[1] == what)
                .and_then(|pair| pair[0].parse::<u32>().ok())
        };
        let (passed, failed) = (before("passed"), before("failed"));
        if passed.is_none() && failed.is_none() {
            continue;
        }
        let ran = TestCounts {
            passed: passed.unwrap_or(0),
            failed: failed.unwrap_or(0),
        };
        found = Some(match found.filter(|_| cargo) {
            Some(sum) => TestCounts {
                passed: sum.passed.saturating_add(ran.passed),
                failed: sum.failed.saturating_add(ran.failed),
            },
            None => ran,
        });
    }
    found.filter(|tests| tests.passed + tests.failed > 0)
}

/// Whether `line` starts with a number and what it counts (pytest's
/// `5 passed, 1 failed in 0.12s`).
fn starts_with_count(line: &str) -> bool {
    let mut words = line.split_whitespace();
    let counted = words.next().is_some_and(|n| n.parse::<u32>().is_ok());
    counted
        && words
            .next()
            .is_some_and(|w| matches!(w.trim_end_matches(','), "passed" | "failed"))
}

/// `line` without the escape sequences that colour it in a terminal.
fn without_colours(line: &str) -> String {
    let mut plain = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            plain.push(c);
            continue;
        }
        // `ESC [ … letter`.
        for c in chars.by_ref() {
            if c.is_ascii_alphabetic() {
                break;
            }
        }
    }
    plain
}

/// An edit's hunks (`structuredPatch`), all of them, or none when they
/// have more than [`HUNK_LINES`] lines.
fn hunks_of(patch: &Value) -> Vec<Hunk> {
    let number = |value: &Value| value.as_u64().and_then(|n| u32::try_from(n).ok());
    let hunks: Option<Vec<Hunk>> = patch
        .as_array()
        .into_iter()
        .flatten()
        .map(|hunk| {
            let lines: Vec<String> = hunk["lines"]
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                // "\ No newline at end of file" is no line of the file.
                .filter(|line| !line.starts_with('\\'))
                .map(str::to_owned)
                .collect();
            Some(Hunk {
                old_start: number(&hunk["oldStart"])?,
                new_start: number(&hunk["newStart"])?,
                lines,
            })
        })
        .collect();
    hunks
        .filter(|hunks| hunks.iter().map(|hunk| hunk.lines.len()).sum::<usize>() <= HUNK_LINES)
        .unwrap_or_default()
}

/// A tool result's text: a string, or its text blocks joined.
fn result_text(content: &Value) -> Option<String> {
    let text = match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|block| block["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => return None,
    };
    let text = text.trim_end();
    (!text.is_empty()).then(|| text.to_owned())
}

/// A `tool_use` block, worded.
fn tool_use(block: &Value, cwd: Option<&str>) -> Option<ToolUse> {
    let id = block["id"].as_str()?.to_owned();
    let tool = block["name"].as_str()?.to_owned();
    let input = &block["input"];
    let field = |name: &str| input[name].as_str().unwrap_or_default().to_owned();
    let path = |name: &str| relative(&field(name), cwd);
    let (kind, target, change) = match tool.as_str() {
        "Read" => (ToolKind::Read, path("file_path"), None),
        "Edit" => (
            ToolKind::Edit,
            path("file_path"),
            Some(change(&field("old_string"), &field("new_string"))),
        ),
        "MultiEdit" => {
            let edits = input["edits"].as_array().into_iter().flatten();
            let (removed, added): (Vec<_>, Vec<_>) = edits
                .map(|edit| {
                    (
                        edit["old_string"].as_str().unwrap_or_default(),
                        edit["new_string"].as_str().unwrap_or_default(),
                    )
                })
                .unzip();
            (
                ToolKind::Edit,
                path("file_path"),
                Some(change(&removed.join("\n"), &added.join("\n"))),
            )
        }
        "Write" => (
            ToolKind::Write,
            path("file_path"),
            Some(change("", &field("content"))),
        ),
        "NotebookEdit" => (ToolKind::Edit, path("notebook_path"), None),
        "Grep" | "Glob" => (ToolKind::Search, field("pattern"), None),
        "WebSearch" => (ToolKind::Search, field("query"), None),
        "WebFetch" => (ToolKind::Fetch, field("url"), None),
        "Bash" => (ToolKind::Command, field("command"), None),
        "Agent" | "Task" => (ToolKind::Agent, field("description"), None),
        "TodoWrite" | "ExitPlanMode" => (ToolKind::Plan, String::new(), None),
        crate::CREATE_THREADS => (ToolKind::Threads, thread_titles(input), None),
        _ => (ToolKind::Other, crate::run::subject_of(input), None),
    };
    Some(ToolUse {
        id,
        tool,
        kind,
        target: one_line(&target),
        change,
    })
}

/// The titles of the threads a [`crate::CREATE_THREADS`] call asks for.
fn thread_titles(input: &Value) -> String {
    let threads = input["threads"].as_array().into_iter().flatten();
    let titles: Vec<&str> = threads
        .filter_map(|thread| thread["title"].as_str())
        .collect();
    titles.join(", ")
}

fn change(removed: &str, added: &str) -> Change {
    let lines = |text: &str| u32::try_from(text.lines().count()).unwrap_or(u32::MAX);
    Change {
        removed: shorten(removed),
        added: shorten(added),
        lines_removed: lines(removed),
        lines_added: lines(added),
    }
}

/// `path` relative to `cwd` when it is inside it, with `/` separators.
fn relative(path: &str, cwd: Option<&str>) -> String {
    let unify = |path: &str| path.replace('\\', "/");
    let path = unify(path);
    if let Some(cwd) = cwd.map(unify) {
        let cwd = cwd.trim_end_matches('/');
        // Windows paths compare without case.
        if path.len() > cwd.len()
            && path.as_bytes()[cwd.len()] == b'/'
            && path[..cwd.len()].eq_ignore_ascii_case(cwd)
        {
            return path[cwd.len() + 1..].to_owned();
        }
    }
    path
}

/// The first line of `text`, with `…` if there was more.
fn one_line(text: &str) -> String {
    let mut lines = text.trim().lines();
    let first = lines.next().unwrap_or_default().to_owned();
    if lines.next().is_some() {
        format!("{first} …")
    } else {
        first
    }
}

/// `text` cut to about [`OUTPUT_LIMIT`]: its first quarter and its last
/// three quarters, at line ends where it can, with how many lines were
/// left out between.
pub(crate) fn shorten(text: &str) -> String {
    if text.len() <= OUTPUT_LIMIT {
        return text.to_owned();
    }
    let floor = |mut at: usize| {
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        at
    };
    let head_end = floor(OUTPUT_LIMIT / 4);
    let head_end = text[..head_end].rfind('\n').unwrap_or(head_end);
    let mut tail_start = floor(text.len() - OUTPUT_LIMIT * 3 / 4);
    // Start at a line, if one starts soon: a line longer than that is cut.
    let near = floor((tail_start + 256).min(text.len()));
    if let Some(newline) = text[tail_start..near].find('\n') {
        tail_start += newline + 1;
    }
    let skipped = text[head_end..tail_start].lines().count();
    format!(
        "{}\n… {skipped} lines not shown …\n{}",
        &text[..head_end],
        &text[tail_start..]
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message;
    use crate::replay::{self, Step};

    fn transcribe(version: &str, name: &str) -> Vec<Transcribed> {
        let mut transcriber = Transcriber::default();
        replay::load(version, name, 0)
            .into_iter()
            .filter_map(|step| match step {
                Step::Out(line) => Some(message::decode(&line)),
                _ => None,
            })
            .flat_map(|message| transcriber.observe(&message))
            .collect()
    }

    fn pieces(all: &[Transcribed]) -> Vec<&TranscriptPiece> {
        all.iter()
            .filter_map(|t| match t {
                Transcribed::Piece(piece) => Some(piece),
                Transcribed::Streaming(_) => None,
            })
            .collect()
    }

    #[test]
    fn a_plain_turn_is_its_reply_streamed_then_kept() {
        let all = transcribe("2.1.352", "plain-turn");
        assert_eq!(
            pieces(&all),
            [&TranscriptPiece {
                parent: None,
                model: None,
                kind: PieceKind::Text {
                    text: "hello".into()
                }
            }]
        );
        // It streamed, and the streaming ended when the reply was kept.
        assert!(all.contains(&Transcribed::Streaming(Some(Streaming {
            thinking: false,
            text: "hello".into()
        }))));
        let kept = all
            .iter()
            .position(|t| matches!(t, Transcribed::Piece(_)))
            .unwrap();
        assert_eq!(all[kept - 1], Transcribed::Streaming(None));
    }

    #[test]
    fn a_denied_edit_is_a_call_and_a_denied_result() {
        let all = transcribe("2.1.352", "tool-denied");
        let pieces = pieces(&all);
        let PieceKind::ToolCall(call) = &pieces[0].kind else {
            panic!("{pieces:?}")
        };
        assert_eq!(call.kind, ToolKind::Edit);
        assert_eq!(call.target, "README.md");
        assert_eq!(
            call.change
                .as_ref()
                .map(|c| (c.lines_removed, c.lines_added)),
            Some((1, 1))
        );
        assert!(matches!(
            &pieces[1].kind,
            PieceKind::ToolResult(ToolEnd {
                status: ToolOutcome::Denied,
                ..
            })
        ));
        // Haiku shows nothing of its thought.
        assert!(
            pieces
                .iter()
                .any(|p| p.kind == PieceKind::Thinking { text: None })
        );
    }

    #[test]
    fn an_interrupted_command_is_stopped() {
        let all = transcribe("2.1.352", "interrupt");
        let pieces = pieces(&all);
        assert!(matches!(
            &pieces[0].kind,
            PieceKind::ToolCall(ToolUse { kind: ToolKind::Command, target, .. }) if target == "sleep 60"
        ));
        assert!(matches!(
            &pieces[1].kind,
            PieceKind::ToolResult(ToolEnd {
                status: ToolOutcome::Stopped,
                ..
            })
        ));
        // A foreground command's task is its tool call: no task pieces.
        assert_eq!(pieces.len(), 2);
    }

    #[test]
    fn a_background_subagent_starts_ends_and_keeps_its_own_items_apart() {
        let all = transcribe("2.1.352", "subagent-background");
        let pieces = pieces(&all);
        let started = pieces
            .iter()
            .find_map(|p| match &p.kind {
                PieceKind::TaskStarted {
                    description,
                    kind,
                    background,
                    tool_id,
                    agent_type,
                    prompt,
                    ..
                } => Some((
                    description.clone(),
                    kind.clone(),
                    *background,
                    tool_id.clone(),
                    agent_type.clone(),
                    prompt
                        .as_deref()
                        .is_some_and(|p| p.starts_with("In the project")),
                )),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            started,
            (
                "Count project files".into(),
                TaskKind::Subagent,
                true,
                Some("toolu_000000000000000000000002".into()),
                Some("general-purpose".into()),
                true,
            )
        );
        assert!(pieces.iter().any(|p| p.kind
            == PieceKind::TaskEnded {
                task_id: "00000000000000002".into(),
                status: TaskOutcome::Completed,
                summary: Some("2".into()),
                tokens: Some(12_715),
                duration_ms: Some(3_338),
            }));
        let inner: Vec<_> = pieces
            .iter()
            .filter(|p| p.parent.as_deref() == Some("toolu_000000000000000000000002"))
            .collect();
        assert!(
            inner
                .iter()
                .any(|p| matches!(&p.kind, PieceKind::ToolCall(c) if c.kind == ToolKind::Search))
        );
        assert!(
            inner
                .iter()
                .any(|p| matches!(&p.kind, PieceKind::ToolCall(c) if c.kind == ToolKind::Command))
        );
    }

    #[test]
    fn a_background_command_starts_and_ends_with_how_long_it_ran() {
        let all = transcribe("synthetic", "background-command");
        let pieces = pieces(&all);
        assert!(pieces.iter().any(|p| p.kind
            == PieceKind::TaskStarted {
                task_id: "b4k2x9q7m".into(),
                tool_id: Some("toolu_000000000000000000000002".into()),
                description: "Sleep, then say done".into(),
                kind: TaskKind::Command,
                background: true,
                agent_type: None,
                prompt: None,
            }));
        assert!(pieces.iter().any(|p| matches!(
            &p.kind,
            PieceKind::TaskEnded {
                status: TaskOutcome::Completed,
                duration_ms: Some(3_014),
                tokens: None,
                ..
            }
        )));
    }

    /// A workflow is a background task of its own kind, though `claude`
    /// does not say it is in the background; nothing of its agents shows.
    #[test]
    fn a_workflow_starts_and_ends_with_its_name_and_how_long_it_ran() {
        let all = transcribe("2.1.352", "workflow");
        let tasks: Vec<_> = pieces(&all)
            .into_iter()
            .filter(|p| {
                matches!(
                    p.kind,
                    PieceKind::TaskStarted { .. } | PieceKind::TaskEnded { .. }
                )
            })
            .cloned()
            .collect();
        let task = |kind| TranscriptPiece {
            parent: None,
            model: None,
            kind,
        };
        let what =
            "Run two agents in parallel: one replies red, one writes hello.txt and replies blue";
        assert_eq!(
            tasks,
            [
                task(PieceKind::TaskStarted {
                    task_id: "walqouuso".into(),
                    tool_id: Some("toolu_000000000000000000000005".into()),
                    description: what.into(),
                    kind: TaskKind::Workflow {
                        name: Some("red-blue".into())
                    },
                    background: true,
                    agent_type: None,
                    prompt: None,
                }),
                task(PieceKind::TaskEnded {
                    task_id: "walqouuso".into(),
                    status: TaskOutcome::Completed,
                    summary: Some(format!("Dynamic workflow \"{what}\" completed")),
                    tokens: Some(24_078),
                    duration_ms: Some(3_074),
                }),
            ]
        );
        assert!(pieces(&all).iter().all(|p| p.parent.is_none()));
    }

    /// A subagent's own messages name its model; its tools' results and
    /// the thread's own messages do not.
    #[test]
    fn a_subagents_pieces_name_its_model() {
        let all = transcribe("2.1.352", "subagent-background");
        for piece in pieces(&all) {
            let written = !matches!(piece.kind, PieceKind::ToolResult { .. });
            let model = (piece.parent.is_some() && written).then_some("claude-haiku-5-5");
            assert_eq!(piece.model.as_deref(), model, "{piece:?}");
        }
        assert!(pieces(&all).iter().any(|p| p.model.is_some()));
        // One `claude` wrote itself is no model's.
        let line = r#"{"type":"assistant","parent_tool_use_id":"t1","message":{
            "model":"<synthetic>","content":[{"type":"text","text":"No response"}]}}"#;
        let said = Transcriber::default().observe(&message::decode(line));
        assert_eq!(pieces(&said)[0].model, None);
    }

    /// Each kind of task that can be stopped alone ends stopped, once, and
    /// so does the tool call it was in the middle of.
    #[test]
    fn a_task_stopped_alone_ends_stopped_with_the_call_it_was_making() {
        for (name, task, duration_ms, stopped_calls) in [
            ("stop-subagent", "00000000000000002", None, 1),
            ("stop-subagent-idle", "00000000000000002", None, 1),
            // Its own command, and the Agent call the turn waited for.
            ("stop-subagent-foreground", "00000000000000002", None, 2),
            ("stop-subagent-asking", "00000000000000002", None, 1),
            ("stop-background-command", "by1css0cc", Some(641), 0),
        ] {
            let all = transcribe("2.1.352", name);
            let pieces = pieces(&all);
            let ends: Vec<_> = pieces
                .iter()
                .filter_map(|p| match &p.kind {
                    PieceKind::TaskEnded {
                        task_id,
                        status,
                        summary,
                        tokens,
                        duration_ms,
                    } => Some((
                        task_id.as_str(),
                        *status,
                        summary.as_deref(),
                        *tokens,
                        *duration_ms,
                    )),
                    _ => None,
                })
                .collect();
            // `claude`'s summary of it is only its description.
            assert_eq!(
                ends,
                [(task, TaskOutcome::Stopped, None, None, duration_ms)],
                "{name}"
            );
            let calls: Vec<_> = pieces
                .iter()
                .filter_map(|p| match &p.kind {
                    PieceKind::ToolResult(ToolEnd { status, .. }) => Some(*status),
                    _ => None,
                })
                .collect();
            let stopped = calls.iter().filter(|s| **s == ToolOutcome::Stopped).count();
            assert_eq!(stopped, stopped_calls, "{name}: {calls:?}");
            assert!(!calls.contains(&ToolOutcome::Failed), "{name}: {calls:?}");
            // Nothing of its subagent comes after its end.
            let end = pieces
                .iter()
                .position(|p| matches!(p.kind, PieceKind::TaskEnded { .. }));
            let last = pieces.iter().rposition(|p| p.parent.is_some());
            assert!(last < end, "{name}: {pieces:?}");
        }
    }

    #[test]
    fn thinking_streams_as_a_thought() {
        let all = transcribe("2.1.352", "plan-mode");
        assert!(all.iter().any(|t| matches!(
            t,
            Transcribed::Streaming(Some(Streaming { thinking: true, .. }))
        )));
    }

    #[test]
    fn a_long_output_keeps_its_ends() {
        let text: String = (0..5_000).map(|i| format!("line {i}\n")).collect();
        let short = shorten(&text);
        assert!(short.len() <= OUTPUT_LIMIT + 64, "{}", short.len());
        assert!(short.starts_with("line 0\n"));
        assert!(short.ends_with("line 4999\n"));
        assert!(short.contains("lines not shown"));
        assert_eq!(shorten("short"), "short");
    }

    #[test]
    fn a_path_in_the_working_folder_is_shown_relative_to_it() {
        assert_eq!(relative("C:\\p\\src\\a.rs", Some("C:\\P")), "src/a.rs");
        assert_eq!(relative("/elsewhere/a.rs", Some("/p")), "/elsewhere/a.rs");
        assert_eq!(relative("/p2/a.rs", Some("/p")), "/p2/a.rs");
    }

    /// The one result in a `user` message that says `content`, whose tool
    /// returned `returned` besides.
    fn result(content: &str, is_error: bool, returned: Value) -> ToolEnd {
        let message = serde_json::json!({
            "type": "user",
            "message": {"content": [{
                "type": "tool_result", "tool_use_id": "t1", "content": content, "is_error": is_error,
            }]},
            "tool_use_result": returned,
        });
        match tool_results(&message).remove(0) {
            Transcribed::Piece(TranscriptPiece {
                kind: PieceKind::ToolResult(end),
                ..
            }) => end,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_result_says_what_came_of_it_in_a_few_words() {
        let detail = |content: &str, is_error, returned| result(content, is_error, returned).detail;
        let says = |words: &str| Some(words.to_owned());
        let read = serde_json::json!({"type": "text", "file": {"numLines": 64}});
        assert_eq!(detail("…", false, read), says("64 lines"));
        let grep = serde_json::json!({"mode": "content", "numFiles": 0, "numLines": 1});
        assert_eq!(detail("…", false, grep), says("1 match"));
        let grep = serde_json::json!({"mode": "count", "numFiles": 3, "numMatches": 4});
        assert_eq!(detail("…", false, grep), says("4 matches in 3 files"));
        let glob = serde_json::json!({"numFiles": 2, "filenames": []});
        assert_eq!(detail("…", false, glob), says("2 files"));
        assert_eq!(
            detail("Exit code 3\nhi", true, Value::String("Error".into())),
            says("exit code 3")
        );
        assert_eq!(
            detail("hi", false, serde_json::json!({"stdout": "hi"})),
            None
        );
    }

    #[test]
    fn a_commands_output_says_how_many_tests_ran() {
        let ran = |output: &str| {
            result(output, false, serde_json::json!({"stdout": output}))
                .tests
                .map(|tests| (tests.passed, tests.failed))
        };
        assert_eq!(
            ran(" Test Files  1 passed (1)\n      Tests  1 failed | 5 passed (6)"),
            Some((5, 1)),
            "vitest"
        );
        assert_eq!(
            ran("Tests:       2 failed, 5 passed, 7 total"),
            Some((5, 2)),
            "Jest"
        );
        assert_eq!(
            ran(
                "test result: ok. 3 passed; 0 failed; 0 ignored\ntest result: ok. 4 passed; 0 failed; 1 ignored"
            ),
            Some((7, 0)),
            "Cargo, a line per binary"
        );
        assert_eq!(
            ran(
                "\u{1b}[32m     Summary\u{1b}[0m [   1.7s] 157 tests run: 156 passed, 1 failed, 0 skipped"
            ),
            Some((156, 1)),
            "nextest, in colour"
        );
        assert_eq!(
            ran("===== 5 passed, 1 failed in 0.12s ====="),
            Some((5, 1)),
            "pytest"
        );
        assert_eq!(ran("2 checks passed\nTests are in tests/"), None);
        // A file that quotes a runner is not a run of it.
        let quoted = serde_json::json!({"type": "text", "file": {"numLines": 1}});
        assert_eq!(result("Tests  6 passed (6)", false, quoted).tests, None);
        assert_eq!(
            result(
                "Exit code 1\nTests  1 failed | 5 passed (6)",
                true,
                Value::Null
            )
            .detail,
            Some("1 failed · 5 passed".to_owned())
        );
    }

    #[test]
    fn an_edits_result_says_where_it_went_unless_it_is_too_long() {
        let patch = |lines: Vec<&str>| {
            serde_json::json!({"structuredPatch": [
                {"oldStart": 3, "oldLines": 1, "newStart": 3, "newLines": 2, "lines": lines},
            ]})
        };
        let edited = result(
            "ok",
            false,
            patch(vec![" a", "+b", "\\ No newline at end of file"]),
        );
        assert_eq!(
            edited.hunks,
            [Hunk {
                old_start: 3,
                new_start: 3,
                lines: vec![" a".into(), "+b".into()],
            }]
        );
        let long = result("ok", false, patch(vec!["+x"; HUNK_LINES + 1]));
        assert_eq!(long.hunks, []);
    }
}
