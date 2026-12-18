//! One `claude` process driven over stream-json, with every line in both
//! directions appended to a [`Recording`].

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use oneiric_process::{Child, Piped, Spawn};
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

/// How long a turn may take before the scenario fails.
pub const TURN_TIMEOUT: Duration = Duration::from_secs(240);

/// Every line of one scenario, in order, as record lines
/// (`{"dir":…,…}`), not yet scrubbed.
#[derive(Debug, Default)]
pub struct Recording {
    pub lines: Vec<String>,
}

impl Recording {
    fn push(&mut self, dir: &str, key: &str, raw_json: &str) {
        self.lines
            .push(format!(r#"{{"dir":"{dir}","{key}":{raw_json}}}"#));
    }

    /// A line the process wrote to stdout, kept verbatim when it is JSON.
    fn out(&mut self, line: &str) {
        if serde_json::from_str::<Value>(line).is_ok() {
            self.push("out", "line", line);
        } else {
            self.push("out", "text", &Value::String(line.to_owned()).to_string());
        }
    }

    /// A note from the recorder, such as how long it waited.
    pub fn note(&mut self, text: &str) {
        self.push("note", "text", &Value::String(text.to_owned()).to_string());
    }
}

enum Event {
    Out(String),
    Err(String),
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
    child: Option<Child>,
    stdin: Option<std::process::ChildStdin>,
    events: Receiver<Event>,
    stdout_closed: bool,
    next_request: u32,
    /// The latest `session_id` the process reported.
    pub session_id: Option<String>,
}

impl<'r> Process<'r> {
    /// Start `claude` in `dir` with [`BASE_ARGS`] and then `extra`.
    pub fn start(
        rec: &'r mut Recording,
        claude: &Path,
        dir: &Path,
        extra: &[&str],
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
        let spawn = spawn
            .env("CLAUDE_CODE_SDK_READS_SESSION_STATE", "1")
            .env("DISABLE_AUTOUPDATER", "1");
        rec.push("spawn", "args", &json!(args).to_string());
        let Piped {
            child,
            stdin,
            stdout,
            stderr,
        } = spawn
            .start_piped()
            .with_context(|| format!("starting {}", claude.display()))?;
        let (tx, events) = mpsc::channel();
        let out_tx = tx.clone();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let line = String::from_utf8_lossy(&buf).trim_end().to_owned();
                        if !line.is_empty() && out_tx.send(Event::Out(line)).is_err() {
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
                let text = String::from_utf8_lossy(&buf).trim_end().to_owned();
                buf.clear();
                if !text.is_empty() && tx.send(Event::Err(text)).is_err() {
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
            session_id: None,
        })
    }

    /// Write one JSON line to the process and record it.
    pub fn send(&mut self, message: &Value) -> Result<()> {
        let line = message.to_string();
        let stdin = self.stdin.as_mut().context("stdin is already closed")?;
        stdin.write_all(line.as_bytes())?;
        stdin.write_all(b"\n")?;
        stdin.flush()?;
        self.rec.push("in", "line", &line);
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
                Ok(Event::Out(line)) => {
                    self.rec.out(&line);
                    let Ok(value) = serde_json::from_str::<Value>(&line) else {
                        continue;
                    };
                    if let Some(id) = value["session_id"].as_str().filter(|id| !id.is_empty()) {
                        self.session_id = Some(id.to_owned());
                    }
                    return Ok(Some(value));
                }
                Ok(Event::Err(text)) => {
                    self.rec
                        .push("stderr", "text", &Value::String(text).to_string());
                }
                Ok(Event::StdoutClosed) | Err(RecvTimeoutError::Disconnected) => {
                    self.stdout_closed = true;
                    return Ok(None);
                }
                Err(RecvTimeoutError::Timeout) => bail!("timed out waiting for the process"),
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
            if handler(self, &line)? == Step::Done {
                return Ok(());
            }
        }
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
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => return Ok(()),
            }
        }
        Ok(())
    }

    /// Send `initialize` (no hooks) and wait for its response.
    pub fn initialize(&mut self) -> Result<Value> {
        self.call(json!({"subtype": "initialize", "hooks": null}))
    }

    /// End the process the way a host would: wait briefly for stragglers,
    /// close stdin, record everything up to the end of stdout, and reap the
    /// process (killing it, only it, if it does not exit).
    pub fn finish(mut self) -> Result<()> {
        // Nothing should ask now; a request that does is recorded unanswered.
        self.idle(Duration::from_secs(2), |_, _| Ok(()))?;
        self.rec.note("recorder closes stdin");
        self.stdin = None;
        let deadline = Instant::now() + Duration::from_secs(30);
        while self.next(deadline)?.is_some() {}
        self.reap()
    }

    fn reap(&mut self) -> Result<()> {
        let Some(mut child) = self.child.take() else {
            return Ok(());
        };
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(exited) = child.try_wait()? {
                self.rec
                    .push("exit", "code", &json!(exited.code).to_string());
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
        // A scenario that failed midway: never leave our child running.
        if let Some(child) = self.child.take() {
            let _ = child.kill();
        }
    }
}

/// Whether `line` is the CLI asking to use a tool.
pub fn is_tool_request(line: &Value) -> bool {
    line["type"] == "control_request" && line["request"]["subtype"] == "can_use_tool"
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
