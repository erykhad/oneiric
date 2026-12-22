//! One `claude` process speaking stream-json: control requests matched to
//! their answers by `request_id`, everything else passed on as
//! [`Message`]s.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use oneiric_process::{ProcessTree, Spawn, Stopped};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use crate::binary::{Claude, VersionError, VersionStatus};
use crate::control::{self, Initialized, Usage};
use crate::host;
use crate::message::{self, Message};
use crate::spawn::{SessionOptions, with_env};
use crate::transport::{self, StderrTail, Transport};

/// How long a control request waits for its answer by default. `get_usage`
/// asks claude.ai, so it gets more than a local round trip needs.
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// How long `claude` gets to exit after its stdin closes before its tree
/// is killed (ADR 0009: 5 s to exit; turns will add an interrupt and 5 s to
/// end the turn before this).
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

/// Why a control request got no answer it could use.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ControlError {
    /// No answer in time. A late answer arrives as a
    /// [`Message::ControlResponse`].
    #[error("claude did not answer {subtype} within {}s", .after.as_secs())]
    Timeout { subtype: String, after: Duration },
    /// `claude` closed its stdout (it exited) or the session is shutting
    /// down.
    #[error("claude exited before answering {subtype}")]
    Closed { subtype: String },
    /// `claude` answered with an error.
    #[error("claude refused {subtype}: {error}")]
    Refused { subtype: String, error: String },
    /// The answer is not of the shape this request answers with.
    #[error("claude's answer to {subtype} is not an object: {answer}")]
    Malformed { subtype: String, answer: String },
}

/// `claude`'s stdin is closed: the session is shutting down, or its
/// writer stopped because `claude` exited.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("claude's input is closed")]
pub struct Closed;

/// Why a session did not start.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SpawnError {
    #[error(transparent)]
    Version(#[from] VersionError),
    #[error("claude could not be started: {0}")]
    Start(String),
}

type Answer = Result<Value, String>;

/// Requests waiting for their answers. Once `closed`, nothing new waits:
/// no answer can come.
#[derive(Default)]
struct Waiting {
    answers: HashMap<String, oneshot::Sender<Answer>>,
    closed: bool,
}

type Pending = Arc<Mutex<Waiting>>;

fn lock(pending: &Pending) -> std::sync::MutexGuard<'_, Waiting> {
    pending.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The process behind a session started with [`Session::spawn`].
struct Process {
    tree: ProcessTree,
    stderr: StderrTail,
    version: VersionStatus,
}

/// A `claude` session. Dropping it kills the process tree; call
/// [`Session::shutdown`] to let `claude` exit on its own first.
///
/// Must be created inside a Tokio runtime: a task routes what `claude`
/// writes.
pub struct Session {
    /// `None` once shut down (stdin closed).
    outgoing: Option<mpsc::UnboundedSender<String>>,
    pending: Pending,
    next_id: AtomicU64,
    messages: mpsc::UnboundedReceiver<Message>,
    request_timeout: Duration,
    process: Option<Process>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("pid", &self.pid())
            .field("version", &self.version())
            .finish_non_exhaustive()
    }
}

impl Session {
    /// Check `claude`'s version (refusing one older than the tested range)
    /// and start it with [`SessionOptions`] in a process tree of its own.
    pub async fn spawn(claude: &Claude, options: &SessionOptions) -> Result<Self, SpawnError> {
        let version = claude.check_version().await?;
        Self::spawn_checked(claude, options, version)
    }

    /// The same, for a `claude` whose version was already checked.
    pub(crate) fn spawn_checked(
        claude: &Claude,
        options: &SessionOptions,
        version: VersionStatus,
    ) -> Result<Self, SpawnError> {
        let mut spawn = Spawn::background(claude.program()).args(options.command_line());
        if !options.cwd.as_os_str().is_empty() {
            spawn = spawn.current_dir(&options.cwd);
        }
        Self::start(with_env(spawn, &options.env), version)
    }

    /// Start `spawn` (already given its arguments and environment).
    pub(crate) fn start(spawn: Spawn, version: VersionStatus) -> Result<Self, SpawnError> {
        let start = |err: std::io::Error| SpawnError::Start(err.to_string());
        let mut tree = spawn.start_tree().map_err(start)?;
        let (transport, stderr) = transport::over_process(&mut tree).map_err(start)?;
        let mut session = Self::over(transport);
        session.process = Some(Process {
            tree,
            stderr,
            version,
        });
        Ok(session)
    }

    /// A session over any transport (a recording, in tests).
    pub(crate) fn over(transport: Transport) -> Self {
        let pending = Pending::default();
        let (messages_tx, messages) = mpsc::unbounded_channel();
        tokio::spawn(route(
            transport.incoming,
            // Weak: `claude`'s input closes when the session lets go of it.
            transport.outgoing.downgrade(),
            Arc::clone(&pending),
            messages_tx,
        ));
        Self {
            outgoing: Some(transport.outgoing),
            pending,
            next_id: AtomicU64::new(1),
            messages,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            process: None,
        }
    }

    /// How long control requests wait for their answers from now on.
    pub fn set_request_timeout(&mut self, timeout: Duration) {
        self.request_timeout = timeout;
    }

    /// The process's PID, if this session runs one.
    pub fn pid(&self) -> Option<u32> {
        self.process.as_ref().map(|p| p.tree.pid())
    }

    /// How `claude`'s version compared with the tested range when it
    /// started: [`VersionStatus::Newer`] is a warning for the caller to
    /// show.
    pub fn version(&self) -> Option<&VersionStatus> {
        self.process.as_ref().map(|p| &p.version)
    }

    /// The last lines `claude` wrote to stderr.
    pub fn stderr_tail(&self) -> Vec<String> {
        self.process
            .as_ref()
            .map(|p| p.stderr.lines())
            .unwrap_or_default()
    }

    /// Send a control request (`{"subtype": …, …}`) and wait for its
    /// answer's payload. Requests are numbered `req_1`, `req_2`, … and may
    /// run concurrently.
    pub async fn request(&self, request: Value) -> Result<Value, ControlError> {
        let subtype = request["subtype"].as_str().unwrap_or("?").to_owned();
        let id = format!("req_{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let (tx, rx) = oneshot::channel();
        {
            let mut waiting = lock(&self.pending);
            if waiting.closed {
                return Err(ControlError::Closed { subtype });
            }
            waiting.answers.insert(id.clone(), tx);
        }
        let line = json!({"type": "control_request", "request_id": id, "request": request});
        let sent = self
            .outgoing
            .as_ref()
            .is_some_and(|out| out.send(line.to_string()).is_ok());
        if !sent {
            lock(&self.pending).answers.remove(&id);
            return Err(ControlError::Closed { subtype });
        }
        match tokio::time::timeout(self.request_timeout, rx).await {
            Ok(Ok(Ok(answer))) => Ok(answer),
            Ok(Ok(Err(error))) => Err(ControlError::Refused { subtype, error }),
            Ok(Err(_)) => Err(ControlError::Closed { subtype }),
            Err(_) => {
                lock(&self.pending).answers.remove(&id);
                Err(ControlError::Timeout {
                    subtype,
                    after: self.request_timeout,
                })
            }
        }
    }

    /// Write one line to `claude` (a user message, an answer to one of its
    /// requests). Fails once stdin is closed.
    pub(crate) fn write(&self, line: &Value) -> Result<(), Closed> {
        let sent = self
            .outgoing
            .as_ref()
            .is_some_and(|out| out.send(line.to_string()).is_ok());
        if sent { Ok(()) } else { Err(Closed) }
    }

    /// Answer `claude`'s control request `request_id`: with `Ok(payload)`
    /// as a success, with `Err(error)` as an error.
    pub(crate) fn respond(
        &self,
        request_id: &str,
        answer: Result<Value, String>,
    ) -> Result<(), Closed> {
        self.write(&control_response(request_id, answer))
    }

    /// Send `initialize` (no hooks): the first request of every session.
    pub async fn initialize(&self) -> Result<Initialized, ControlError> {
        self.initialize_serving(&[]).await
    }

    /// The same, naming the MCP servers the host serves over the pipe.
    /// `claude` shakes hands with them before it answers; the session
    /// answers that by itself ([`host::handshake`]).
    pub(crate) async fn initialize_serving(
        &self,
        servers: &[&str],
    ) -> Result<Initialized, ControlError> {
        let answer = self.request(control::initialize_request(servers)).await?;
        Initialized::decode(answer.clone()).ok_or_else(|| malformed("initialize", &answer))
    }

    /// Ask for the plan's usage (`get_usage`, experimental in the CLI).
    pub async fn get_usage(&self) -> Result<Usage, ControlError> {
        let answer = self.request(control::get_usage_request()).await?;
        Usage::decode(answer.clone()).ok_or_else(|| malformed("get_usage", &answer))
    }

    /// The next message `claude` wrote that is not an answer a request is
    /// waiting for; `None` once its stdout has closed.
    pub async fn next_message(&mut self) -> Option<Message> {
        self.messages.recv().await
    }

    /// Close stdin, give `claude` [`SHUTDOWN_GRACE`] to exit, then kill
    /// whatever of its tree still runs. Returns how it ended (`None` for a
    /// session with no process).
    pub async fn shutdown(self) -> std::io::Result<Option<Stopped>> {
        self.shutdown_within(SHUTDOWN_GRACE).await
    }

    pub(crate) async fn shutdown_within(
        mut self,
        grace: Duration,
    ) -> std::io::Result<Option<Stopped>> {
        // Dropping the sender ends the writer thread, which closes stdin.
        self.outgoing = None;
        let Some(process) = self.process.take() else {
            return Ok(None);
        };
        let tree = process.tree;
        tokio::task::spawn_blocking(move || tree.stop(grace))
            .await
            .map_err(std::io::Error::other)?
            .map(Some)
    }
}

/// The line that answers `claude`'s control request `request_id`.
fn control_response(request_id: &str, answer: Result<Value, String>) -> Value {
    let response = match answer {
        Ok(payload) => {
            json!({"subtype": "success", "request_id": request_id, "response": payload})
        }
        Err(error) => json!({"subtype": "error", "request_id": request_id, "error": error}),
    };
    json!({"type": "control_response", "response": response})
}

fn malformed(subtype: &str, answer: &Value) -> ControlError {
    ControlError::Malformed {
        subtype: subtype.to_owned(),
        answer: answer.to_string(),
    }
}

/// Decode each line; hand an answer to the request waiting for it, answer
/// what `claude` asks the host's MCP server but for calls, and pass
/// everything else on. When the input ends, fail every request still
/// waiting.
async fn route(
    mut incoming: mpsc::UnboundedReceiver<String>,
    outgoing: mpsc::WeakUnboundedSender<String>,
    pending: Pending,
    messages: mpsc::UnboundedSender<Message>,
) {
    while let Some(line) = incoming.recv().await {
        let message = message::decode(&line);
        if let Message::ControlResponse(response) = &message {
            let waiter = response
                .request_id()
                .and_then(|id| lock(&pending).answers.remove(id));
            if let Some(waiter) = waiter {
                let _ = waiter.send(response.outcome());
                continue;
            }
        }
        if let Message::ControlRequest(request) = &message
            && request.subtype() == Some("mcp_message")
            && let Some(request_id) = &request.request_id
            && let Some(answer) = host::handshake(&request.raw["request"]["message"])
        {
            if let Some(outgoing) = outgoing.upgrade() {
                let _ = outgoing.send(control_response(request_id, Ok(answer)).to_string());
            }
            continue;
        }
        tracing::trace!(kind = %message.kind(), "claude");
        // The caller may not be reading messages (a usage probe): fine.
        let _ = messages.send(message);
    }
    let mut waiting = lock(&pending);
    waiting.closed = true;
    // Dropping the senders tells each waiter its answer will not come.
    waiting.answers.clear();
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, Write};

    use semver::Version;

    use super::*;
    use crate::message::Message;
    use crate::replay;

    const VERSION: &str = "2.1.352";

    #[tokio::test]
    async fn initialize_replays_against_a_recording() {
        let (transport, player) = replay::play(replay::load(VERSION, "plain-turn", 0));
        let session = Session::over(transport);
        let init = session.initialize().await.unwrap();
        let account = init.account.as_ref().unwrap();
        assert_eq!(account.subscription_type.as_deref(), Some("Claude Pro"));
        assert_eq!(account.api_provider.as_deref(), Some("firstParty"));
        assert_eq!(init.pid, Some(8360));
        assert_eq!(init.claude_code_version.as_deref(), Some(VERSION));
        assert!(
            init.capabilities
                .as_ref()
                .unwrap()
                .iter()
                .any(|c| c == "get_usage_detached_v1")
        );
        assert_eq!(session.shutdown().await.unwrap(), None);
        let report = player.await.unwrap();
        assert_eq!(report.mismatch, None);
        assert_eq!(report.matched, 1);
    }

    /// Every recorded process gets the `initialize` the adapter sends and
    /// answers it. A recorded host that serves tools of its own names them
    /// there (`sdkMcpServers`), which only a thread's run does: this plain
    /// request must differ from that host's in nothing else.
    #[tokio::test]
    async fn every_recorded_process_initializes_as_recorded() {
        for name in replay::recordings(VERSION) {
            for process in 0..replay::processes(VERSION, &name) {
                let (transport, player) = replay::play(replay::load(VERSION, &name, process));
                let session = Session::over(transport);
                let init = session.initialize().await;
                if init.is_err() {
                    session.shutdown().await.unwrap();
                    let report = player.await.unwrap();
                    let (mut recorded, written) = report
                        .mismatch
                        .unwrap_or_else(|| panic!("{name} #{process}: {init:?}"));
                    let servers = recorded["request"]
                        .as_object_mut()
                        .unwrap()
                        .remove("sdkMcpServers");
                    assert!(servers.is_some(), "{name} #{process}: {written}");
                    let written: Value = serde_json::from_str(&written).unwrap();
                    assert_eq!(written, recorded, "{name} #{process}");
                    continue;
                }
                session.shutdown().await.unwrap();
                let report = player.await.unwrap();
                assert_eq!(report.mismatch, None, "{name} #{process}");
                assert_eq!(report.matched, 1, "{name} #{process}");
            }
        }
    }

    /// A session and the `claude` end of its transport, driven by hand.
    fn by_hand() -> (Session, Transport) {
        let (session_end, claude) = Transport::pair();
        (Session::over(session_end), claude)
    }

    async fn next_request(claude: &mut Transport) -> Value {
        let line = claude.incoming.recv().await.unwrap();
        serde_json::from_str(&line).unwrap()
    }

    fn answer(claude: &Transport, id: &str, payload: Value) {
        let line = json!({"type": "control_response",
                          "response": {"subtype": "success", "request_id": id, "response": payload}});
        claude.outgoing.send(line.to_string()).unwrap();
    }

    #[tokio::test]
    async fn answers_reach_their_requests_in_any_order() {
        let (session, mut claude) = by_hand();
        let fake = async {
            let first = next_request(&mut claude).await;
            let second = next_request(&mut claude).await;
            assert_eq!(first["type"], "control_request");
            assert_eq!(first["request_id"], "req_1");
            assert_eq!(second["request_id"], "req_2");
            // An answer nobody asked for, then the second, then the first.
            answer(&claude, "req_99", json!({"stray": true}));
            answer(&claude, "req_2", json!({"n": second["request"]["n"]}));
            answer(&claude, "req_1", json!({"n": first["request"]["n"]}));
            claude
        };
        let (one, two, claude) = tokio::join!(
            session.request(json!({"subtype": "echo", "n": 1})),
            session.request(json!({"subtype": "echo", "n": 2})),
            fake
        );
        assert_eq!(one.unwrap(), json!({"n": 1}));
        assert_eq!(two.unwrap(), json!({"n": 2}));
        // The stray answer is passed on.
        let mut session = session;
        let Some(Message::ControlResponse(stray)) = session.next_message().await else {
            panic!("the stray answer was not passed on");
        };
        assert_eq!(stray.request_id(), Some("req_99"));
        drop(claude);
    }

    #[tokio::test]
    async fn a_request_with_no_answer_times_out_and_its_late_answer_is_passed_on() {
        let (mut session, mut claude) = by_hand();
        session.set_request_timeout(Duration::from_millis(100));
        let err = session
            .request(json!({"subtype": "slow"}))
            .await
            .unwrap_err();
        assert_eq!(
            err,
            ControlError::Timeout {
                subtype: "slow".into(),
                after: Duration::from_millis(100)
            }
        );
        let request = next_request(&mut claude).await;
        answer(&claude, request["request_id"].as_str().unwrap(), json!({}));
        let Some(Message::ControlResponse(late)) = session.next_message().await else {
            panic!("the late answer was not passed on");
        };
        assert_eq!(late.request_id(), Some("req_1"));
    }

    #[tokio::test]
    async fn an_error_answer_is_a_refusal() {
        let (session, mut claude) = by_hand();
        let fake = async {
            let request = next_request(&mut claude).await;
            let line = json!({"type": "control_response", "response": {
                "subtype": "error", "request_id": request["request_id"], "error": "Unknown subtype"}});
            claude.outgoing.send(line.to_string()).unwrap();
        };
        let (result, ()) = tokio::join!(session.request(json!({"subtype": "nope"})), fake);
        assert_eq!(
            result,
            Err(ControlError::Refused {
                subtype: "nope".into(),
                error: "Unknown subtype".into()
            })
        );
    }

    #[tokio::test]
    async fn requests_fail_once_claude_closes_its_output() {
        let (mut session, claude) = by_hand();
        session.set_request_timeout(Duration::from_secs(10));
        let Transport {
            outgoing: stdout,
            incoming: mut stdin,
        } = claude;
        let fake = async {
            stdin.recv().await.unwrap();
            // claude closes its stdout (it is exiting); its stdin is still
            // open, so a write would still succeed.
            drop(stdout);
        };
        let (result, ()) = tokio::join!(session.request(json!({"subtype": "a"})), fake);
        assert_eq!(
            result,
            Err(ControlError::Closed {
                subtype: "a".into()
            })
        );
        // And any request after that, at once, not after its timeout.
        let started = std::time::Instant::now();
        let after = session.request(json!({"subtype": "b"})).await;
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(
            after,
            Err(ControlError::Closed {
                subtype: "b".into()
            })
        );
    }

    #[tokio::test]
    async fn get_usage_is_typed() {
        let (session, mut claude) = by_hand();
        let fake = async {
            let request = next_request(&mut claude).await;
            assert_eq!(
                request["request"],
                json!({"subtype": "get_usage", "skip_behaviors": true})
            );
            answer(
                &claude,
                request["request_id"].as_str().unwrap(),
                control::tests::usage_answer(),
            );
        };
        let (usage, ()) = tokio::join!(session.get_usage(), fake);
        let usage = usage.unwrap();
        assert_eq!(usage.subscription_type.as_deref(), Some("pro"));
        let five = usage.rate_limits.unwrap().five_hour.unwrap();
        assert_eq!(five.utilization, Some(42.0));
    }

    #[tokio::test]
    async fn an_answer_of_the_wrong_shape_is_malformed() {
        let (session, mut claude) = by_hand();
        let fake = async {
            let request = next_request(&mut claude).await;
            let line = json!({"type": "control_response", "response": {
                "subtype": "success", "request_id": request["request_id"], "response": "?"}});
            claude.outgoing.send(line.to_string()).unwrap();
        };
        let (result, ()) = tokio::join!(session.get_usage(), fake);
        assert!(
            matches!(result, Err(ControlError::Malformed { .. })),
            "{result:?}"
        );
    }

    #[tokio::test]
    async fn other_lines_are_passed_on_in_order() {
        let (mut session, claude) = by_hand();
        for line in [
            r#"{"type":"control_request","request_id":"x","request":{"subtype":"can_use_tool"}}"#,
            r#"{"type":"system","subtype":"session_state_changed","state":"idle"}"#,
            "not json",
        ] {
            claude.outgoing.send(line.to_owned()).unwrap();
        }
        drop(claude);
        let mut kinds = Vec::new();
        while let Some(message) = session.next_message().await {
            kinds.push(message.kind());
        }
        assert_eq!(
            kinds,
            [
                "control_request",
                "system/session_state_changed",
                "not-json"
            ]
        );
    }

    /// Helper process: a fake `claude` that answers `initialize` (with its
    /// PID and what it saw of its environment) and `get_usage`, and exits
    /// when its stdin closes. Runs only when a test starts this binary
    /// with `--ignored --exact`.
    #[test]
    #[ignore = "helper process for the session process tests"]
    fn helper_fake_claude() {
        let stdin = std::io::stdin();
        // Not println!, which the test harness captures.
        let mut out = std::io::stdout().lock();
        for line in stdin.lock().lines() {
            let request: Value = serde_json::from_str(&line.unwrap()).unwrap();
            let id = request["request_id"].clone();
            let payload = match request["request"]["subtype"].as_str() {
                Some("initialize") => json!({
                    "account": {"subscriptionType": "Claude Pro", "apiProvider": "firstParty"},
                    "pid": std::process::id(),
                    "env": {
                        "session_state": std::env::var("CLAUDE_CODE_SDK_READS_SESSION_STATE").ok(),
                        "autoupdater": std::env::var("DISABLE_AUTOUPDATER").ok(),
                        "extra": std::env::var("ONEIRIC_TEST_EXTRA").ok(),
                    }
                }),
                Some("get_usage") => control::tests::usage_answer(),
                _ => json!({}),
            };
            let response = json!({"type": "control_response",
                "response": {"subtype": "success", "request_id": id, "response": payload}});
            writeln!(out, "{response}").unwrap();
            out.flush().unwrap();
        }
    }

    /// Helper process: never reads stdin and never exits on its own.
    #[test]
    #[ignore = "helper process for the session process tests"]
    fn helper_ignores_stdin() {
        std::thread::sleep(Duration::from_secs(60));
    }

    fn helper(name: &str) -> Spawn {
        let exe = std::env::current_exe().unwrap();
        let spawn = Spawn::background(exe).args(["--ignored", "--exact", name]);
        with_env(spawn, &[("ONEIRIC_TEST_EXTRA".into(), "yes".into())])
    }

    fn tested() -> VersionStatus {
        VersionStatus::Tested(Version::new(2, 1, 352))
    }

    #[tokio::test]
    async fn a_process_session_initializes_reads_usage_and_exits_when_stdin_closes() {
        let session =
            Session::start(helper("session::tests::helper_fake_claude"), tested()).unwrap();
        assert_eq!(session.version(), Some(&tested()));
        let init = session.initialize().await.unwrap();
        assert_eq!(init.pid, session.pid());
        assert_eq!(
            init.raw["env"],
            json!({"session_state": "1", "autoupdater": "1", "extra": "yes"})
        );
        let usage = session.get_usage().await.unwrap();
        assert!(usage.rate_limits_available);
        let stopped = session.shutdown().await.unwrap();
        assert!(
            matches!(stopped, Some(Stopped::Exited(status)) if status.success()),
            "{stopped:?}"
        );
    }

    #[tokio::test]
    async fn a_process_that_does_not_exit_is_killed_after_the_grace_period() {
        let session =
            Session::start(helper("session::tests::helper_ignores_stdin"), tested()).unwrap();
        let pid = session.pid().unwrap();
        let stopped = session
            .shutdown_within(Duration::from_millis(500))
            .await
            .unwrap();
        assert!(
            matches!(
                stopped,
                Some(Stopped::Killed {
                    root_exited_first: false,
                    ..
                })
            ),
            "{stopped:?}"
        );
        assert!(oneiric_process::wait_for_exit(pid, Duration::from_secs(5)).unwrap());
    }
}
