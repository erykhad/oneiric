//! One `claude` process driven over stream-json, with every line in both
//! directions appended to a [`Recording`].

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use oneiric_process::{ProcessTree, Spawn};
use serde_json::{Value, json};

/// The flags every recorded process gets, before the scenario's own.
pub const BASE_ARGS: [&str; 13] = [
    "-p",
    "--input-format",
    "stream-json",
    "--output-format",
    "stream-json",
    "--verbose",
    "--include-partial-messages",
    "--permission-prompt-tool",
    "stdio",
    // Only the sample project's settings (it has none): the user's own
    // settings, hooks and plugins stay out.
    "--setting-sources",
    "project",
    // No MCP server but the (empty) list given here.
    "--strict-mcp-config",
    "--mcp-config",
];

/// The value for `--mcp-config`.
pub const EMPTY_MCP_CONFIG: &str = r#"{"mcpServers":{}}"#;

/// Environment variables the recorder's own environment may carry (it is
/// often run from inside a Claude Code session) that must not reach the
/// recorded process. Prefixes; `CLAUDE_CONFIG_DIR` and
/// `CLAUDE_CODE_GIT_BASH_PATH` are kept, since they are the user's setup.
const REMOVED_ENV_PREFIXES: [&str; 2] = ["CLAUDE", "T3CODE_"];
const KEPT_ENV: [&str; 2] = ["CLAUDE_CONFIG_DIR", "CLAUDE_CODE_GIT_BASH_PATH"];

/// How long the recorder waits for the last lines of a process that has
/// exited or been killed.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(5);

/// How long a turn may take before the scenario fails.
pub const TURN_TIMEOUT: Duration = Duration::from_secs(240);

/// When something happened, by the recorder's clock: a sequence number
/// (the order) and milliseconds since the recording started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Stamp {
    seq: u64,
    t_ms: u64,
}

/// The clock a recording and its reader threads share.
#[derive(Debug)]
pub struct Clock {
    start: Instant,
    next: AtomicU64,
}

impl Clock {
    /// Now. Each call gets a later sequence number than the one before,
    /// from whichever thread.
    pub fn stamp(&self) -> Stamp {
        let seq = self.next.fetch_add(1, Ordering::SeqCst);
        let t_ms = u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX);
        Stamp { seq, t_ms }
    }
}

/// Every line of one scenario as record lines (`{"dir":…,"t_ms":…,…}`),
/// not yet scrubbed. Lines are kept in the order they were received or
/// sent: an `out`
/// line is stamped when its reader thread received it, an `in` line just
/// before it is written, so a line the process wrote before the recorder
/// wrote its next one comes first even if the recorder read it later.
#[derive(Debug)]
pub struct Recording {
    clock: Arc<Clock>,
    records: Vec<(Stamp, String)>,
}

impl Default for Recording {
    fn default() -> Self {
        Self {
            clock: Arc::new(Clock {
                start: Instant::now(),
                next: AtomicU64::new(0),
            }),
            records: Vec::new(),
        }
    }
}

impl Recording {
    /// The record lines, in the order they happened.
    pub fn lines(&self) -> Vec<String> {
        let mut records: Vec<&(Stamp, String)> = self.records.iter().collect();
        records.sort_by_key(|(stamp, _)| *stamp);
        records.into_iter().map(|(_, line)| line.clone()).collect()
    }

    fn push_at(&mut self, stamp: Stamp, dir: &str, key: &str, raw_json: &str) {
        let t_ms = stamp.t_ms;
        self.records.push((
            stamp,
            format!(r#"{{"dir":"{dir}","t_ms":{t_ms},"{key}":{raw_json}}}"#),
        ));
    }

    fn push(&mut self, dir: &str, key: &str, raw_json: &str) {
        let stamp = self.clock.stamp();
        self.push_at(stamp, dir, key, raw_json);
    }

    /// A line the process wrote to stdout, kept verbatim when it is JSON.
    fn out(&mut self, stamp: Stamp, line: &str) {
        if serde_json::from_str::<Value>(line).is_ok() {
            self.push_at(stamp, "out", "line", line);
        } else {
            let text = Value::String(line.to_owned()).to_string();
            self.push_at(stamp, "out", "text", &text);
        }
    }

    /// A process started with `args` and, on top of what every recorded
    /// process gets, the environment variables `env` (left out if none).
    fn spawn(&mut self, args: &[String], env: &[(&str, &str)]) {
        let mut raw = json!(args).to_string();
        if !env.is_empty() {
            let env: serde_json::Map<String, Value> = env
                .iter()
                .map(|(k, v)| ((*k).to_owned(), Value::String((*v).to_owned())))
                .collect();
            raw.push_str(&format!(r#","env":{}"#, Value::Object(env)));
        }
        self.push("spawn", "args", &raw);
    }

    /// A note from the recorder, such as how long it waited.
    pub fn note(&mut self, text: &str) {
        self.push("note", "text", &Value::String(text.to_owned()).to_string());
    }
}

enum Event {
    Out(Stamp, String),
    Err(Stamp, String),
    StdoutClosed,
}

/// What a handler wants after seeing a line.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    Continue,
    Done,
}

/// A running `claude` process.
pub struct Process<'r> {
    rec: &'r mut Recording,
    child: Option<ProcessTree>,
    stdin: Option<std::process::ChildStdin>,
    events: Receiver<Event>,
    stdout_closed: bool,
    next_request: u32,
    /// The MCP server the recorder is to this process, if any.
    host: Option<Host>,
    /// The latest `session_id` the process reported.
    pub session_id: Option<String>,
}

/// An MCP server served over the control protocol (`sdkMcpServers`): what
/// it answers one JSON-RPC message with; null leaves it unanswered.
type Host = fn(&Value) -> Value;

impl<'r> Process<'r> {
    /// Start `claude` in `dir` with [`BASE_ARGS`] and then `extra`, and the
    /// environment variables `env` set (recorded on the `spawn` line).
    pub fn start(
        rec: &'r mut Recording,
        claude: &Path,
        dir: &Path,
        extra: &[&str],
        env: &[(&str, &str)],
    ) -> Result<Self> {
        let mut args: Vec<String> = BASE_ARGS.iter().map(|a| (*a).to_owned()).collect();
        args.push(EMPTY_MCP_CONFIG.to_owned());
        args.extend(extra.iter().map(|a| (*a).to_owned()));
        let mut spawn = Spawn::background(claude).args(&args).current_dir(dir);
        for (key, _) in std::env::vars_os() {
            let name = key.to_string_lossy();
            if REMOVED_ENV_PREFIXES.iter().any(|p| name.starts_with(p))
                && !KEPT_ENV.contains(&name.as_ref())
            {
                spawn = spawn.env_remove(key);
            }
        }
        // As the Agent SDKs do: `system/session_state_changed` frames.
        let mut spawn = spawn
            .env("CLAUDE_CODE_SDK_READS_SESSION_STATE", "1")
            .env("DISABLE_AUTOUPDATER", "1");
        for (key, value) in env {
            spawn = spawn.env(*key, *value);
        }
        rec.spawn(&args, env);
        // A process tree: whatever `claude` starts (shells, MCP servers)
        // dies with it.
        let mut child = spawn
            .start_tree()
            .with_context(|| format!("starting {}", claude.display()))?;
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.take_stdin(), child.take_stdout(), child.take_stderr())
        else {
            bail!("the process's standard streams were not piped");
        };
        let (tx, events) = mpsc::channel();
        let out_tx = tx.clone();
        let out_clock = Arc::clone(&rec.clock);
        let err_clock = Arc::clone(&rec.clock);
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let stamp = out_clock.stamp();
                        let line = String::from_utf8_lossy(&buf).trim_end().to_owned();
                        if !line.is_empty() && out_tx.send(Event::Out(stamp, line)).is_err() {
                            return;
                        }
                    }
                }
            }
            let _ = out_tx.send(Event::StdoutClosed);
        });
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stderr);
            let mut buf = Vec::new();
            while let Ok(n) = reader.read_until(b'\n', &mut buf) {
                if n == 0 {
                    break;
                }
                let stamp = err_clock.stamp();
                let text = String::from_utf8_lossy(&buf).trim_end().to_owned();
                buf.clear();
                if !text.is_empty() && tx.send(Event::Err(stamp, text)).is_err() {
                    return;
                }
            }
        });
        Ok(Self {
            rec,
            child: Some(child),
            stdin: Some(stdin),
            events,
            stdout_closed: false,
            next_request: 0,
            host: None,
            session_id: None,
        })
    }

    /// Write one JSON line to the process and record it.
    pub fn send(&mut self, message: &Value) -> Result<()> {
        let line = message.to_string();
        let stdin = self.stdin.as_mut().context("stdin is already closed")?;
        let stamp = self.rec.clock.stamp();
        stdin.write_all(line.as_bytes())?;
        stdin.write_all(b"\n")?;
        stdin.flush()?;
        self.rec.push_at(stamp, "in", "line", &line);
        Ok(())
    }

    /// Send a user message.
    pub fn user(&mut self, text: &str) -> Result<()> {
        self.send(&json!({
            "type": "user",
            "message": {"role": "user", "content": text},
            "parent_tool_use_id": null,
            "session_id": "default",
        }))
    }

    /// Send a control request; returns its request id.
    pub fn request(&mut self, request: Value) -> Result<String> {
        self.next_request += 1;
        let id = format!("req_{}", self.next_request);
        self.send(&json!({"type": "control_request", "request_id": id, "request": request}))?;
        Ok(id)
    }

    /// Send a control request and wait for its response, handling nothing
    /// else on the way. Returns the response's inner body.
    pub fn call(&mut self, request: Value) -> Result<Value> {
        let id = self.request(request)?;
        let mut body = Value::Null;
        self.until(Duration::from_secs(60), |_, line| {
            if is_response_to(line, &id) {
                body = line["response"].clone();
                return Ok(Step::Done);
            }
            Ok(Step::Continue)
        })?;
        if body["subtype"] == "error" {
            bail!("control request {id} failed: {body}");
        }
        Ok(body["response"].clone())
    }

    /// Reply to a control request the process sent.
    pub fn respond(&mut self, request_id: &str, response: Value) -> Result<()> {
        self.send(&json!({
            "type": "control_response",
            "response": {"subtype": "success", "request_id": request_id, "response": response},
        }))
    }

    /// Allow a `can_use_tool` request, with `input` as the tool input.
    pub fn allow(&mut self, request: &Value, input: Value) -> Result<()> {
        let id = request_id(request)?;
        self.respond(&id, json!({"behavior": "allow", "updatedInput": input}))
    }

    /// Deny a `can_use_tool` request.
    pub fn deny(&mut self, request: &Value, message: &str) -> Result<()> {
        let id = request_id(request)?;
        self.respond(&id, json!({"behavior": "deny", "message": message}))
    }

    /// The next line from stdout within `timeout`, recorded. `None` once
    /// stdout has closed; an error on timeout.
    fn next(&mut self, deadline: Instant) -> Result<Option<Value>> {
        loop {
            if self.stdout_closed {
                return Ok(None);
            }
            let wait = deadline.saturating_duration_since(Instant::now());
            match self.events.recv_timeout(wait) {
                Ok(event) => {
                    if let Some(value) = self.record(event) {
                        return Ok(Some(value));
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    self.stdout_closed = true;
                    return Ok(None);
                }
                Err(RecvTimeoutError::Timeout) => bail!("timed out waiting for the process"),
            }
        }
    }

    /// Record `event`; a JSON line from stdout is also returned.
    fn record(&mut self, event: Event) -> Option<Value> {
        match event {
            Event::Out(stamp, line) => {
                self.rec.out(stamp, &line);
                let value = serde_json::from_str::<Value>(&line).ok()?;
                if let Some(id) = value["session_id"].as_str().filter(|id| !id.is_empty()) {
                    self.session_id = Some(id.to_owned());
                }
                Some(value)
            }
            Event::Err(stamp, text) => {
                let text = Value::String(text).to_string();
                self.rec.push_at(stamp, "stderr", "text", &text);
                None
            }
            Event::StdoutClosed => {
                self.stdout_closed = true;
                None
            }
        }
    }

    /// Record every line still to come from both pipes, until both reader
    /// threads have ended (the process's pipes closed) or `deadline`.
    fn drain(&mut self, deadline: Instant) {
        loop {
            let wait = deadline.saturating_duration_since(Instant::now());
            match self.events.recv_timeout(wait) {
                Ok(event) => {
                    self.record(event);
                }
                Err(_) => return,
            }
        }
    }

    /// Feed each line to `handler` until it says [`Step::Done`]. Fails on
    /// timeout or if stdout closes first.
    pub fn until(
        &mut self,
        timeout: Duration,
        mut handler: impl FnMut(&mut Self, &Value) -> Result<Step>,
    ) -> Result<()> {
        let deadline = Instant::now() + timeout;
        loop {
            let Some(line) = self.next(deadline)? else {
                bail!("the process closed stdout");
            };
            self.serve(&line)?;
            if handler(self, &line)? == Step::Done {
                return Ok(());
            }
        }
    }

    /// Feed each line to `handler` until it says [`Step::Done`] (`true`),
    /// or until `cap` passes or stdout closes (`false`, with a note saying
    /// which). For waits that may rightly end either way.
    pub fn watch(
        &mut self,
        cap: Duration,
        mut handler: impl FnMut(&mut Self, &Value) -> Result<Step>,
    ) -> Result<bool> {
        let deadline = Instant::now() + cap;
        loop {
            match self.next(deadline) {
                Ok(Some(line)) => {
                    self.serve(&line)?;
                    if handler(self, &line)? == Step::Done {
                        return Ok(true);
                    }
                }
                Ok(None) => {
                    self.rec.note("the process closed stdout");
                    return Ok(false);
                }
                // Its only error is reaching the deadline.
                Err(_) => {
                    self.rec.note(&format!(
                        "recorder stops waiting after {} ms",
                        cap.as_millis()
                    ));
                    return Ok(false);
                }
            }
        }
    }

    /// Kill the process tree now, as a host that dies or restarts would,
    /// saying `why`; record its exit code if it had already exited, else
    /// `null`, and the lines still to come.
    pub fn kill(mut self, why: &str) -> Result<()> {
        self.rec
            .note(&format!("recorder kills the process tree: {why}"));
        self.stdin = None;
        if let Some(mut child) = self.child.take() {
            let code = child.try_wait()?.map(|exited| exited.code());
            child.kill()?;
            self.rec
                .push("exit", "code", &json!(code.flatten()).to_string());
        }
        self.drain(Instant::now() + DRAIN_TIMEOUT);
        Ok(())
    }

    /// Run until a `result` arrives, passing every `can_use_tool` request
    /// to `on_tool`. Returns the result.
    pub fn turn(
        &mut self,
        mut on_tool: impl FnMut(&mut Self, &Value) -> Result<()>,
    ) -> Result<Value> {
        let mut result = Value::Null;
        self.until(TURN_TIMEOUT, |p, line| {
            if is_tool_request(line) {
                on_tool(p, line)?;
            } else if line["type"] == "result" {
                result = line.clone();
                return Ok(Step::Done);
            }
            Ok(Step::Continue)
        })?;
        Ok(result)
    }

    /// Record whatever arrives for `quiet`, passing any `can_use_tool`
    /// request to `on_tool`.
    pub fn idle(
        &mut self,
        quiet: Duration,
        mut on_tool: impl FnMut(&mut Self, &Value) -> Result<()>,
    ) -> Result<()> {
        self.rec
            .note(&format!("recorder waits {} ms", quiet.as_millis()));
        let deadline = Instant::now() + quiet;
        while Instant::now() < deadline {
            // Its only error is reaching the deadline: the quiet period ended.
            match self.next(deadline) {
                Ok(Some(line)) if is_tool_request(&line) => on_tool(self, &line)?,
                Ok(Some(line)) => self.serve(&line)?,
                Ok(None) | Err(_) => return Ok(()),
            }
        }
        Ok(())
    }

    /// Send `initialize` (no hooks) and wait for its response.
    pub fn initialize(&mut self) -> Result<Value> {
        self.call(json!({"subtype": "initialize", "hooks": null}))
    }

    /// Send `initialize` naming one MCP server the recorder serves itself,
    /// and wait for its response. From here on every `mcp_message` the
    /// process sends, those before that response included, is answered
    /// with what `host` says.
    pub fn initialize_with_host(&mut self, server: &str, host: Host) -> Result<Value> {
        self.host = Some(host);
        self.call(json!({"subtype": "initialize", "hooks": null, "sdkMcpServers": [server]}))
    }

    /// Answer `line` if it is an `mcp_message` for the server the recorder
    /// is ([`Process::initialize_with_host`]).
    fn serve(&mut self, line: &Value) -> Result<()> {
        let Some(host) = self.host.filter(|_| is_mcp_message(line)) else {
            return Ok(());
        };
        let id = request_id(line)?;
        let answer = host(&line["request"]["message"]);
        // Nothing to say: the call stays open.
        if answer.is_null() {
            return Ok(());
        }
        self.respond(&id, json!({"mcp_response": answer}))
    }

    /// End the process the way a host would: wait briefly for stragglers,
    /// close stdin, record everything up to the end of stdout, reap the
    /// process (killing it, only it, if it does not exit), and record what
    /// stderr still had.
    pub fn finish(mut self) -> Result<()> {
        // Nothing should ask now; a request that does is recorded unanswered.
        self.idle(Duration::from_secs(2), |_, _| Ok(()))?;
        self.rec.note("recorder closes stdin");
        self.stdin = None;
        let deadline = Instant::now() + Duration::from_secs(30);
        while self.next(deadline)?.is_some() {}
        self.reap()?;
        self.drain(Instant::now() + DRAIN_TIMEOUT);
        Ok(())
    }

    fn reap(&mut self) -> Result<()> {
        let Some(mut child) = self.child.take() else {
            return Ok(());
        };
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(exited) = child.try_wait()? {
                self.rec
                    .push("exit", "code", &json!(exited.code()).to_string());
                // Kill what it left behind, if anything.
                child.kill()?;
                return Ok(());
            }
            if Instant::now() > deadline {
                self.rec.note("recorder kills the process: it did not exit");
                child.kill()?;
                self.rec.push("exit", "code", "null");
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Process<'_> {
    fn drop(&mut self) {
        // A scenario that failed midway: never leave our child running,
        // and keep the lines it had sent that were not read yet.
        if let Some(child) = self.child.take() {
            let _ = child.kill();
        }
        self.drain(Instant::now() + DRAIN_TIMEOUT);
    }
}

/// Whether `line` is the CLI asking to use a tool.
pub fn is_tool_request(line: &Value) -> bool {
    line["type"] == "control_request" && line["request"]["subtype"] == "can_use_tool"
}

/// Whether `line` is the CLI talking to an MCP server its host serves.
fn is_mcp_message(line: &Value) -> bool {
    line["type"] == "control_request" && line["request"]["subtype"] == "mcp_message"
}

fn is_response_to(line: &Value, id: &str) -> bool {
    line["type"] == "control_response" && line["response"]["request_id"] == id
}

fn request_id(request: &Value) -> Result<String> {
    request["request_id"]
        .as_str()
        .map(str::to_owned)
        .context("control request without a request_id")
}

/// The tool a `can_use_tool` request names.
pub fn tool_name(request: &Value) -> &str {
    request["request"]["tool_name"].as_str().unwrap_or_default()
}

/// The input a `can_use_tool` request carries.
pub fn tool_input(request: &Value) -> Value {
    request["request"]["input"].clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_keep_the_order_they_arrived_in_not_the_order_they_were_read() {
        let mut rec = Recording::default();
        // The reader thread receives a line, then the recorder writes,
        // then records the line it had not read yet.
        let received = rec.clock.stamp();
        rec.push("in", "line", r#"{"n":2}"#);
        rec.out(received, r#"{"n":1}"#);
        rec.note("done");
        let lines = rec.lines();
        assert!(lines[0].starts_with(r#"{"dir":"out","t_ms":"#), "{lines:?}");
        assert!(lines[0].ends_with(r#""line":{"n":1}}"#), "{lines:?}");
        assert!(lines[1].contains(r#""dir":"in""#), "{lines:?}");
        assert!(lines[2].contains(r#""dir":"note""#), "{lines:?}");
    }

    /// A process with no child, fed `events` (then disconnected).
    fn process(rec: &mut Recording, events: Vec<Event>) -> Process<'_> {
        let (tx, rx) = mpsc::channel();
        for event in events {
            tx.send(event).unwrap();
        }
        process_on(rec, rx)
    }

    /// A process with no child, reading `events`.
    fn process_on(rec: &mut Recording, events: Receiver<Event>) -> Process<'_> {
        Process {
            rec,
            child: None,
            stdin: None,
            events,
            stdout_closed: false,
            next_request: 0,
            host: None,
            session_id: None,
        }
    }

    #[test]
    fn a_spawn_record_carries_the_environment_it_set_if_any() {
        let mut rec = Recording::default();
        rec.spawn(&["-p".to_owned()], &[]);
        rec.spawn(
            &["--resume".to_owned(), "s".to_owned()],
            &[("CLAUDE_CODE_RESUME_INTERRUPTED_TURN", "1")],
        );
        let lines = rec.lines();
        assert!(lines[0].ends_with(r#","args":["-p"]}"#), "{lines:?}");
        assert!(
            lines[1].ends_with(
                r#","args":["--resume","s"],"env":{"CLAUDE_CODE_RESUME_INTERRUPTED_TURN":"1"}}"#
            ),
            "{lines:?}"
        );
    }

    #[test]
    fn watch_says_whether_the_handler_finished() {
        let mut rec = Recording::default();
        let clock = Arc::clone(&rec.clock);
        let mut p = process(
            &mut rec,
            vec![
                Event::Out(clock.stamp(), r#"{"n":1}"#.to_owned()),
                Event::Out(clock.stamp(), r#"{"type":"result"}"#.to_owned()),
            ],
        );
        let done = p
            .watch(Duration::from_secs(5), |_, line| {
                Ok(if line["type"] == "result" {
                    Step::Done
                } else {
                    Step::Continue
                })
            })
            .unwrap();
        assert!(done);
        // Then stdout closes: not finished, and noted.
        let done = p
            .watch(Duration::from_secs(5), |_, _| Ok(Step::Continue))
            .unwrap();
        assert!(!done);
        drop(p);
        let lines = rec.lines();
        assert!(
            lines.last().unwrap().contains("the process closed stdout"),
            "{lines:?}"
        );
    }

    #[test]
    fn watch_stops_at_its_cap_without_failing() {
        let mut rec = Recording::default();
        let (tx, rx) = mpsc::channel();
        let mut p = process_on(&mut rec, rx);
        let done = p
            .watch(Duration::from_millis(50), |_, _| Ok(Step::Continue))
            .unwrap();
        assert!(!done);
        // Disconnected, so dropping it does not wait to drain.
        drop(tx);
        drop(p);
        let lines = rec.lines();
        assert!(
            lines
                .iter()
                .any(|l| l.contains("recorder stops waiting after 50 ms")),
            "{lines:?}"
        );
    }

    #[test]
    fn kill_says_why_and_keeps_the_lines_not_yet_read() {
        let mut rec = Recording::default();
        let clock = Arc::clone(&rec.clock);
        let p = process(
            &mut rec,
            vec![Event::Out(clock.stamp(), r#"{"n":1}"#.to_owned())],
        );
        p.kill("a host restart").unwrap();
        let lines = rec.lines();
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[0].ends_with(r#""line":{"n":1}}"#), "{lines:?}");
        assert!(
            lines[1].ends_with(r#""text":"recorder kills the process tree: a host restart"}"#),
            "{lines:?}"
        );
    }

    #[test]
    fn stderr_after_stdout_closed_is_kept_on_finish() {
        let mut rec = Recording::default();
        let clock = Arc::clone(&rec.clock);
        let p = process(
            &mut rec,
            vec![
                Event::Out(clock.stamp(), r#"{"type":"result"}"#.to_owned()),
                Event::StdoutClosed,
                Event::Err(clock.stamp(), "late".to_owned()),
            ],
        );
        p.finish().unwrap();
        let lines = rec.lines();
        assert!(
            lines.iter().any(|l| l.contains(r#""dir":"stderr""#)),
            "{lines:?}"
        );
    }

    #[test]
    fn lines_not_yet_read_are_kept_when_a_scenario_fails() {
        let mut rec = Recording::default();
        let clock = Arc::clone(&rec.clock);
        let p = process(
            &mut rec,
            vec![
                Event::Out(clock.stamp(), r#"{"n":1}"#.to_owned()),
                Event::Err(clock.stamp(), "oops".to_owned()),
            ],
        );
        drop(p);
        let lines = rec.lines();
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[0].ends_with(r#""line":{"n":1}}"#), "{lines:?}");
        assert!(lines[1].contains(r#""dir":"stderr""#), "{lines:?}");
    }
}
