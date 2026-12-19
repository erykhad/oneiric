//! A thread's `claude` across turns (ADR 0008): one process, started in
//! the thread's working folder (resuming its provider session if it has
//! one), set to the supervised permission mode before its first turn,
//! taking user messages as stream-json and turning what it writes into
//! [`RunEvent`]s, the adapter's canonical events.
//!
//! Approvals are a later slice. Until then every `can_use_tool` request is
//! answered with a denial ([`APPROVALS_NOT_BUILT`]) and reported as
//! [`RunEvent::ToolDenied`], so a turn never hangs waiting for an answer.
//!
//! What is worked out from `claude`'s messages lives in a [`Tracker`],
//! which does no IO, so recordings can drive it line by line.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;

use serde_json::{Map, Value, json};

use crate::binary::{Claude, FindError};
use crate::config::ConfigFeed;
use crate::message::{Message, SessionState};
use crate::session::{Closed, ControlError, Session, SpawnError};
use crate::spawn::SessionOptions;

/// The permission mode every thread starts in: Claude's `default`,
/// supervised (edits, and commands it does not treat as read-only, ask for
/// approval; ADR 0008).
pub const PERMISSION_MODE: &str = "default";

/// What a denied tool call tells Claude until approvals exist.
pub const APPROVALS_NOT_BUILT: &str = "oneiric can't ask for approval yet, so this tool call was denied. Do not retry it or try another way; tell the user what you would have done.";

/// The texts of the messages that mean a plan's usage limit was reached
/// (`USAGE_LIMIT_ERROR_PREFIXES` in `@anthropic-ai/claude-agent-sdk`
/// 0.3.352's `sdk.d.ts`, marked alpha there). A turn that ends in error
/// after an `assistant` message with `error: "rate_limit"` whose text
/// starts with one of these was stopped by a usage limit.
pub const USAGE_LIMIT_ERROR_PREFIXES: [&str; 12] = [
    "You've hit your",
    "You've reached your",
    "You're out of usage credits",
    "Your org is out of usage · add funds to continue",
    "Your org is out of usage · contact your admin",
    "Your seat type doesn't include usage credits",
    "Your seat type doesn't include usage",
    "Your usage allocation has been disabled by your admin",
    "Your group's usage limit is set to $0",
    "Fable 5 requires usage credits",
    "You're out of extra usage",
    "Your seat type doesn't include extra usage",
];

/// How to start a thread's `claude`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RunOptions {
    /// The working folder: the project's root, or `None` for the user's
    /// home folder (a thread in no project, ADR 0008).
    pub cwd: Option<PathBuf>,
    /// The provider session to resume (`--resume`), if the thread has one.
    pub resume: Option<String>,
    /// Passed as the one `--settings` JSON object (a later slice adds
    /// `autoContinueAtUsageLimit` here). Empty is fine.
    pub settings: Map<String, Value>,
}

impl RunOptions {
    /// The flags after the base ones: partial messages, approvals over the
    /// control protocol, the settings, and the session to resume.
    pub fn args(&self) -> Vec<OsString> {
        let mut args: Vec<OsString> = [
            "--include-partial-messages",
            "--permission-prompt-tool",
            "stdio",
            "--settings",
        ]
        .map(OsString::from)
        .into();
        args.push(Value::Object(self.settings.clone()).to_string().into());
        if let Some(session) = &self.resume {
            args.push("--resume".into());
            args.push(session.into());
        }
        args
    }
}

/// What a thread's `claude` did, as the adapter reports it.
#[derive(Debug, Clone, PartialEq)]
pub enum RunEvent {
    /// The provider session is `session_id` (the first one seen, or a new
    /// one).
    SessionStarted { session_id: String },
    /// `claude` began a turn: after a message it was sent, or on its own.
    TurnStarted,
    /// The turn waits for a plan's usage limit to reset, at `resets_at`
    /// (Unix seconds) if `claude` said when.
    WaitingForUsageLimit { resets_at: Option<i64> },
    /// The turn went on after waiting for a usage limit.
    UsageLimitCleared,
    /// `claude` asked to run `tool` and was told no, for `reason`.
    ToolDenied { tool: String, reason: String },
    /// The turn ended.
    TurnEnded(TurnEnd),
    /// `claude` is idle: no turn and no background task. The process may
    /// be stopped and later resumed with `--resume`.
    Idle,
}

/// How a turn ended, with its final reply and what it used.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnEnd {
    pub outcome: Outcome,
    /// The last `result`'s text: the final reply, or the error.
    pub reply: Option<String>,
    pub usage: Option<TurnUsage>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Completed,
    /// Stopped by [`Run::interrupt`].
    Interrupted,
    /// A plan's usage limit stopped it; it resets at `resets_at` (Unix
    /// seconds) if `claude` said when.
    UsageLimited {
        resets_at: Option<i64>,
    },
    Failed {
        message: String,
    },
}

/// What a turn used, summed over its `result`s.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TurnUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_creation_input_tokens: u64,
    pub cache_read_input_tokens: u64,
    /// In US dollars: the sum of `model_usage_since_last_result`'s
    /// `costUSD` (a `result`'s `total_cost_usd` is the session's running
    /// total, not the turn's).
    pub cost_usd: Option<f64>,
}

/// What the tracker needs done on `claude`'s pipe.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Reply {
    /// Answer control request `request_id`.
    Answer {
        request_id: String,
        answer: Result<Value, String>,
    },
}

/// Works out [`RunEvent`]s from `claude`'s messages, one at a time.
#[derive(Debug, Default)]
pub(crate) struct Tracker {
    session_id: Option<String>,
    /// `claude` reports `session_state_changed` (it does with
    /// `CLAUDE_CODE_SDK_READS_SESSION_STATE=1`, which the adapter sets).
    /// Without it, a turn ends at its `result`.
    reports_state: bool,
    state: Option<SessionState>,
    in_turn: bool,
    /// How many background tasks run (`system/background_tasks_changed`).
    background: usize,
    turn: TurnSoFar,
    /// [`Run::interrupt`] was asked during this turn.
    interrupted: bool,
}

/// What the current turn has shown so far.
#[derive(Debug, Default)]
struct TurnSoFar {
    waiting: bool,
    /// When the usage limit resets, from `rate_limit_event` or
    /// `api_retry`, Unix seconds.
    resets_at: Option<i64>,
    /// An `assistant` message said a usage limit was reached.
    usage_limit_reached: bool,
    /// The last `result`: whether it was an error, and its text.
    result: Option<(bool, Option<String>, Option<String>)>,
    usage: Option<TurnUsage>,
}

impl Tracker {
    /// Take one message; returns what it means and what to answer.
    pub(crate) fn observe(&mut self, message: &Message) -> (Vec<RunEvent>, Vec<Reply>) {
        let mut events = Vec::new();
        let mut replies = Vec::new();
        if let Some(session_id) = session_of(message)
            && self.session_id.as_deref() != Some(session_id)
        {
            self.session_id = Some(session_id.to_owned());
            events.push(RunEvent::SessionStarted {
                session_id: session_id.to_owned(),
            });
        }
        match message {
            Message::SessionStateChanged(changed) => {
                self.reports_state = true;
                self.state = changed.state.clone();
                match changed.state {
                    Some(SessionState::Running) if !self.in_turn => {
                        self.in_turn = true;
                        events.push(RunEvent::TurnStarted);
                    }
                    Some(SessionState::Idle) => {
                        if self.in_turn {
                            events.push(self.end_turn());
                        }
                        if self.background == 0 {
                            events.push(RunEvent::Idle);
                        }
                    }
                    _ => {}
                }
            }
            Message::ApiRetry(retry) => {
                if let Some(limit) = &retry.usage_limit {
                    self.turn.resets_at = limit.resets_at.or(self.turn.resets_at);
                    if !self.turn.waiting {
                        self.turn.waiting = true;
                        events.push(RunEvent::WaitingForUsageLimit {
                            resets_at: self.turn.resets_at,
                        });
                    }
                }
            }
            Message::RateLimit(event) => {
                if let Some(info) = &event.rate_limit_info
                    && info.status == Some(crate::RateLimitStatus::Rejected)
                    && info.resets_at.is_some()
                {
                    self.turn.resets_at = info.resets_at;
                }
            }
            Message::Assistant(assistant) => {
                if assistant.error.as_deref() == Some("rate_limit") {
                    let text = assistant_text(&assistant.raw);
                    if USAGE_LIMIT_ERROR_PREFIXES
                        .iter()
                        .any(|prefix| text.starts_with(prefix))
                    {
                        self.turn.usage_limit_reached = true;
                    }
                } else if self.turn.waiting && assistant.error.is_none() {
                    self.turn.waiting = false;
                    events.push(RunEvent::UsageLimitCleared);
                }
            }
            Message::Result(result) => {
                let text = result.raw["result"].as_str().map(str::to_owned);
                self.turn.result = Some((result.is_error, text, result.subtype.clone()));
                if let Some(usage) = usage_of(&result.raw) {
                    let sum = self.turn.usage.get_or_insert_with(TurnUsage::default);
                    sum.input_tokens += usage.input_tokens;
                    sum.output_tokens += usage.output_tokens;
                    sum.cache_creation_input_tokens += usage.cache_creation_input_tokens;
                    sum.cache_read_input_tokens += usage.cache_read_input_tokens;
                    sum.cost_usd = match (sum.cost_usd, usage.cost_usd) {
                        (Some(a), Some(b)) => Some(a + b),
                        (a, b) => a.or(b),
                    };
                }
                if !self.reports_state {
                    events.push(self.end_turn());
                    events.push(RunEvent::Idle);
                }
            }
            Message::ControlRequest(request) => {
                let Some(request_id) = request.request_id.clone() else {
                    return (events, replies);
                };
                match request.subtype() {
                    Some("can_use_tool") => {
                        let tool = request.raw["request"]["tool_name"]
                            .as_str()
                            .unwrap_or("a tool")
                            .to_owned();
                        replies.push(Reply::Answer {
                            request_id,
                            answer: Ok(json!({"behavior": "deny", "message": APPROVALS_NOT_BUILT})),
                        });
                        events.push(RunEvent::ToolDenied {
                            tool,
                            reason: APPROVALS_NOT_BUILT.to_owned(),
                        });
                    }
                    // The adapter registers no hooks and no SDK MCP
                    // servers, so nothing else should come; say so rather
                    // than leave claude waiting.
                    subtype => replies.push(Reply::Answer {
                        request_id,
                        answer: Err(format!(
                            "oneiric does not handle {} requests",
                            subtype.unwrap_or("these")
                        )),
                    }),
                }
            }
            Message::Unknown(value)
                if value["type"] == "system" && value["subtype"] == "background_tasks_changed" =>
            {
                self.background = value["tasks"].as_array().map_or(0, Vec::len);
                if self.background == 0 && self.state == Some(SessionState::Idle) && !self.in_turn {
                    events.push(RunEvent::Idle);
                }
            }
            _ => {}
        }
        (events, replies)
    }

    /// Whether `claude` is in a turn.
    pub(crate) fn in_turn(&self) -> bool {
        self.in_turn
    }

    /// The turn is being interrupted: however it ends, it ends interrupted.
    pub(crate) fn interrupting(&mut self) {
        self.interrupted = true;
    }

    /// End the current turn, from what it showed.
    fn end_turn(&mut self) -> RunEvent {
        let turn = std::mem::take(&mut self.turn);
        let interrupted = std::mem::take(&mut self.interrupted);
        self.in_turn = false;
        let (is_error, reply, subtype) = turn.result.unwrap_or((true, None, None));
        let outcome = if interrupted {
            Outcome::Interrupted
        } else if is_error && turn.usage_limit_reached {
            Outcome::UsageLimited {
                resets_at: turn.resets_at,
            }
        } else if is_error {
            Outcome::Failed {
                message: reply
                    .clone()
                    .or(subtype)
                    .unwrap_or_else(|| "claude ended the turn without a result".to_owned()),
            }
        } else {
            Outcome::Completed
        };
        RunEvent::TurnEnded(TurnEnd {
            outcome,
            reply,
            usage: turn.usage,
        })
    }
}

/// The provider session a message names, if it is one of `claude`'s own
/// (the user messages the adapter writes say `default`).
fn session_of(message: &Message) -> Option<&str> {
    match message {
        Message::SystemInit(init) => init.session_id.as_deref(),
        Message::SessionStateChanged(changed) => changed.session_id.as_deref(),
        Message::Result(result) => result.session_id.as_deref(),
        _ => None,
    }
}

/// The text blocks of an `assistant` message, joined.
fn assistant_text(raw: &Value) -> String {
    raw["message"]["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| block["text"].as_str())
        .collect()
}

/// A `result`'s usage: its token counts, and the turn's cost from
/// `model_usage_since_last_result`.
fn usage_of(result: &Value) -> Option<TurnUsage> {
    let usage = result.get("usage").filter(|u| u.is_object())?;
    let count = |key: &str| usage[key].as_u64().unwrap_or(0);
    let cost_usd = result["model_usage_since_last_result"]
        .as_object()
        .map(|models| {
            models
                .values()
                .filter_map(|model| model["costUSD"].as_f64())
                .sum()
        });
    Some(TurnUsage {
        input_tokens: count("input_tokens"),
        output_tokens: count("output_tokens"),
        cache_creation_input_tokens: count("cache_creation_input_tokens"),
        cache_read_input_tokens: count("cache_read_input_tokens"),
        cost_usd,
    })
}

/// Why a thread's `claude` did not start.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StartError {
    #[error(transparent)]
    Find(#[from] FindError),
    #[error(transparent)]
    Spawn(#[from] SpawnError),
    /// `initialize` or `set_permission_mode` failed; `stderr` is what
    /// `claude` last wrote there.
    #[error("{error}")]
    Control {
        error: ControlError,
        stderr: Vec<String>,
    },
    /// No working folder: a thread in no project, and no home folder.
    #[error("there is no home folder to run claude in")]
    NoHome,
}

/// A thread's `claude`, across turns. Dropping it kills the process tree;
/// [`Run::shutdown`] lets it exit first.
#[derive(Debug)]
pub struct Run {
    session: Session,
    tracker: Tracker,
    events: VecDeque<RunEvent>,
}

impl Run {
    /// Start `claude` for a thread: in its working folder, resuming its
    /// session if it has one, with the turn flags, then `initialize` and
    /// the supervised permission mode.
    pub async fn start(claude: &Claude, options: &RunOptions) -> Result<Self, StartError> {
        let cwd = match &options.cwd {
            Some(cwd) => cwd.clone(),
            None => dirs::home_dir().ok_or(StartError::NoHome)?,
        };
        let session = Session::spawn(
            claude,
            &SessionOptions {
                cwd,
                args: options.args(),
                env: Vec::new(),
            },
        )
        .await?;
        Self::begin(session).await
    }

    /// `initialize`, then set the permission mode, before any turn.
    pub(crate) async fn begin(session: Session) -> Result<Self, StartError> {
        let control = |error| StartError::Control {
            error,
            stderr: session.stderr_tail(),
        };
        let initialized = session.initialize().await.map_err(control)?;
        tracing::debug!(
            mode = ?initialized.current_permission_mode,
            "claude initialized; setting the thread's permission mode"
        );
        session
            .request(json!({"subtype": "set_permission_mode", "mode": PERMISSION_MODE}))
            .await
            .map_err(control)?;
        Ok(Self {
            session,
            tracker: Tracker::default(),
            events: VecDeque::new(),
        })
    }

    /// Write a user message, as the Agent SDKs do.
    pub fn send(&self, text: &str) -> Result<(), Closed> {
        self.session.write(&json!({
            "type": "user",
            "message": {"role": "user", "content": text},
            "parent_tool_use_id": null,
            "session_id": "default",
        }))
    }

    /// The next thing `claude` did; `None` once it has exited (its stdout
    /// closed). Answers its tool approvals (with a denial) on the way.
    pub async fn next_event(&mut self) -> Option<RunEvent> {
        loop {
            if let Some(event) = self.events.pop_front() {
                return Some(event);
            }
            let message = self.session.next_message().await?;
            let (events, replies) = self.tracker.observe(&message);
            for Reply::Answer { request_id, answer } in replies {
                if self.session.respond(&request_id, answer).is_err() {
                    tracing::debug!(%request_id, "claude's input closed before it was answered");
                }
            }
            self.events.extend(events);
        }
    }

    /// Whether `claude` is in a turn.
    pub fn in_turn(&self) -> bool {
        self.tracker.in_turn()
    }

    /// Ask `claude` to stop its turn; the turn then ends
    /// [`Outcome::Interrupted`]. Keep reading [`Run::next_event`] for it.
    pub async fn interrupt(&mut self) -> Result<(), ControlError> {
        self.tracker.interrupting();
        self.session
            .request(json!({"subtype": "interrupt"}))
            .await
            .map(|_| ())
    }

    /// The last lines `claude` wrote to stderr.
    pub fn stderr_tail(&self) -> Vec<String> {
        self.session.stderr_tail()
    }

    /// The process's PID, if this run has one.
    pub fn pid(&self) -> Option<u32> {
        self.session.pid()
    }

    /// Close stdin, give `claude` its grace period to exit, then kill
    /// what is left of its tree.
    pub async fn shutdown(self) {
        if let Err(err) = self.session.shutdown().await {
            tracing::warn!(%err, "stopping claude failed");
        }
    }
}

/// What a boxed launch resolves to.
pub type Launch = Pin<Box<dyn Future<Output = Result<Run, StartError>> + Send>>;

/// Starts a thread's `claude`: the user's own ([`UsersClaude`]), or a fake
/// in tests.
pub trait Launcher: Send + Sync + 'static {
    fn launch(&self, options: RunOptions) -> Launch;
}

/// The user's own `claude`, found again at every launch (so one installed
/// or updated after the daemon started is used, and the path the settings
/// name as they now are), its version checked every time (ADR 0008).
#[derive(Debug, Clone)]
pub struct UsersClaude {
    config: ConfigFeed,
}

impl UsersClaude {
    pub fn new(config: ConfigFeed) -> Self {
        Self { config }
    }
}

impl Launcher for UsersClaude {
    fn launch(&self, options: RunOptions) -> Launch {
        let explicit = self.config.borrow().path.clone();
        Box::pin(async move {
            let claude = Claude::find(explicit.as_deref())?;
            Run::start(&claude, &options).await
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::message;
    use crate::replay::{self, Step};

    const VERSION: &str = "2.1.352";

    /// The `out` lines of process `process` of a recording (or of a
    /// synthetic stand-in: `version` "synthetic").
    fn outs(version: &str, name: &str, process: usize) -> Vec<Message> {
        replay::load(version, name, process)
            .into_iter()
            .filter_map(|step| match step {
                Step::Out(line) => Some(message::decode(&line)),
                Step::In(_) => None,
            })
            .collect()
    }

    /// Everything a tracker makes of `messages`, and what it answered.
    fn track(tracker: &mut Tracker, messages: &[Message]) -> (Vec<RunEvent>, Vec<Reply>) {
        let mut events = Vec::new();
        let mut replies = Vec::new();
        for message in messages {
            let (e, r) = tracker.observe(message);
            events.extend(e);
            replies.extend(r);
        }
        (events, replies)
    }

    fn ended(events: &[RunEvent]) -> Vec<&TurnEnd> {
        events
            .iter()
            .filter_map(|event| match event {
                RunEvent::TurnEnded(end) => Some(end),
                _ => None,
            })
            .collect()
    }

    const SESSION: &str = "00000000-0000-0000-0000-000000000003";

    #[test]
    fn a_plain_turn_starts_ends_with_its_reply_and_usage_and_goes_idle() {
        let (events, replies) = track(&mut Tracker::default(), &outs(VERSION, "plain-turn", 0));
        assert_eq!(replies, []);
        assert_eq!(
            events,
            [
                RunEvent::SessionStarted {
                    session_id: SESSION.into()
                },
                RunEvent::TurnStarted,
                RunEvent::TurnEnded(TurnEnd {
                    outcome: Outcome::Completed,
                    reply: Some("hello".into()),
                    usage: Some(TurnUsage {
                        input_tokens: 2,
                        output_tokens: 4,
                        cache_creation_input_tokens: 19_223,
                        cache_read_input_tokens: 0,
                        cost_usd: Some(0.0038468),
                    }),
                }),
                RunEvent::Idle,
            ]
        );
    }

    #[test]
    fn each_of_two_turns_ends_with_its_own_reply_and_cost() {
        let (events, _) = track(&mut Tracker::default(), &outs(VERSION, "two-turns", 0));
        let ends = ended(&events);
        let replies: Vec<_> = ends.iter().map(|end| end.reply.as_deref()).collect();
        assert_eq!(replies, [Some("one"), Some("two")]);
        // The second result's total_cost_usd is the session's running
        // total; the turn's own cost is what it added.
        let cost = ends[1].usage.unwrap().cost_usd.unwrap();
        assert!((cost - 0.000_202_15).abs() < 1e-9, "{cost}");
        assert_eq!(
            events
                .iter()
                .filter(|e| **e == RunEvent::TurnStarted)
                .count(),
            2
        );
        assert_eq!(events.last(), Some(&RunEvent::Idle));
    }

    #[test]
    fn an_interrupted_turn_ends_interrupted() {
        let messages = outs(VERSION, "interrupt", 0);
        let mut tracker = Tracker::default();
        // Up to the moment the host interrupts: a tool is running.
        let before = messages
            .iter()
            .position(|m| matches!(m, Message::ControlResponse(_)) && m != &messages[0])
            .unwrap();
        let (events, _) = track(&mut tracker, &messages[..before]);
        assert!(ended(&events).is_empty());
        assert!(tracker.in_turn());
        tracker.interrupting();
        let (events, _) = track(&mut tracker, &messages[before..]);
        let ends = ended(&events);
        assert_eq!(ends.len(), 1);
        assert_eq!(ends[0].outcome, Outcome::Interrupted);
        assert_eq!(events.last(), Some(&RunEvent::Idle));
    }

    #[test]
    fn an_error_result_nobody_asked_for_is_a_failure() {
        let (events, _) = track(&mut Tracker::default(), &outs(VERSION, "interrupt", 0));
        assert_eq!(
            ended(&events)[0].outcome,
            Outcome::Failed {
                message: "error_during_execution".into()
            }
        );
    }

    #[test]
    fn a_tool_approval_is_denied_and_reported_and_the_turn_goes_on() {
        let (events, replies) = track(&mut Tracker::default(), &outs(VERSION, "tool-denied", 0));
        assert_eq!(
            replies,
            [Reply::Answer {
                request_id: "00000000-0000-0000-0000-000000000037".into(),
                answer: Ok(json!({"behavior": "deny", "message": APPROVALS_NOT_BUILT})),
            }]
        );
        assert!(events.contains(&RunEvent::ToolDenied {
            tool: "Edit".into(),
            reason: APPROVALS_NOT_BUILT.into(),
        }));
        let ends = ended(&events);
        assert_eq!(ends[0].outcome, Outcome::Completed);
        assert_eq!(ends[0].reply.as_deref(), Some("denied"));
    }

    #[test]
    fn a_turn_a_usage_limit_stops_is_usage_limited_until_its_reset() {
        let (events, _) = track(
            &mut Tracker::default(),
            &outs("synthetic", "usage-limit-stop", 0),
        );
        let ends = ended(&events);
        assert_eq!(
            ends[0].outcome,
            Outcome::UsageLimited {
                resets_at: Some(946_684_800)
            }
        );
        assert!(
            ends[0]
                .reply
                .as_deref()
                .unwrap()
                .starts_with("You've hit your")
        );
    }

    #[test]
    fn a_rate_limit_error_that_is_not_a_usage_limit_is_a_failure() {
        let mut tracker = Tracker::default();
        let lines = [
            json!({"type": "system", "subtype": "session_state_changed", "state": "running"}),
            json!({"type": "assistant", "error": "rate_limit", "message": {"content": [
                {"type": "text", "text": "API Error: 429 too many requests"}]}}),
            json!({"type": "result", "subtype": "success", "is_error": true,
                   "result": "API Error: 429 too many requests"}),
            json!({"type": "system", "subtype": "session_state_changed", "state": "idle"}),
        ];
        let messages: Vec<_> = lines
            .iter()
            .map(|l| message::decode(&l.to_string()))
            .collect();
        let (events, _) = track(&mut tracker, &messages);
        assert_eq!(
            ended(&events)[0].outcome,
            Outcome::Failed {
                message: "API Error: 429 too many requests".into()
            }
        );
    }

    #[test]
    fn a_turn_waits_for_a_usage_limit_once_then_goes_on() {
        let (events, _) = track(
            &mut Tracker::default(),
            &outs("synthetic", "usage-limit-wait", 0),
        );
        let waits: Vec<_> = events
            .iter()
            .filter(|e| matches!(e, RunEvent::WaitingForUsageLimit { .. }))
            .collect();
        assert_eq!(
            waits,
            [&RunEvent::WaitingForUsageLimit {
                resets_at: Some(946_684_800)
            }]
        );
        let cleared = events
            .iter()
            .position(|e| *e == RunEvent::UsageLimitCleared)
            .unwrap();
        let end = events
            .iter()
            .position(|e| matches!(e, RunEvent::TurnEnded(_)))
            .unwrap();
        assert!(cleared < end);
        assert_eq!(ended(&events)[0].outcome, Outcome::Completed);
    }

    #[test]
    fn a_background_subagent_keeps_the_turn_running_until_claude_is_idle() {
        let (events, _) = track(
            &mut Tracker::default(),
            &outs(VERSION, "subagent-background", 0),
        );
        // Two results (the reply, then claude going on with the subagent's
        // answer) and one idle: one turn.
        let ends = ended(&events);
        assert_eq!(ends.len(), 1, "{events:?}");
        assert_eq!(events.last(), Some(&RunEvent::Idle));
        assert_eq!(
            events
                .iter()
                .filter(|e| **e == RunEvent::TurnStarted)
                .count(),
            1
        );
    }

    #[test]
    fn idle_waits_for_background_tasks_to_finish() {
        let mut tracker = Tracker::default();
        let lines = [
            json!({"type": "system", "subtype": "session_state_changed", "state": "running"}),
            json!({"type": "system", "subtype": "background_tasks_changed", "tasks": [{"task_id": "a"}]}),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "ok"}),
            json!({"type": "system", "subtype": "session_state_changed", "state": "idle"}),
        ];
        let messages: Vec<_> = lines
            .iter()
            .map(|l| message::decode(&l.to_string()))
            .collect();
        let (events, _) = track(&mut tracker, &messages);
        assert!(matches!(events.last(), Some(RunEvent::TurnEnded(_))));
        let done = json!({"type": "system", "subtype": "background_tasks_changed", "tasks": []});
        let (events, _) = tracker.observe(&message::decode(&done.to_string()));
        assert_eq!(events, [RunEvent::Idle]);
    }

    #[test]
    fn without_session_state_a_turn_ends_at_its_result() {
        let mut tracker = Tracker::default();
        let result = json!({"type": "result", "subtype": "success", "is_error": false,
                            "result": "hi", "session_id": "s"});
        let (events, _) = tracker.observe(&message::decode(&result.to_string()));
        assert!(matches!(
            &events[..],
            [
                RunEvent::SessionStarted { .. },
                RunEvent::TurnEnded(TurnEnd {
                    outcome: Outcome::Completed,
                    ..
                }),
                RunEvent::Idle
            ]
        ));
    }

    #[test]
    fn other_requests_from_claude_are_refused_not_left_waiting() {
        let request = json!({"type": "control_request", "request_id": "r1",
                             "request": {"subtype": "hook_callback"}});
        let (_, replies) = Tracker::default().observe(&message::decode(&request.to_string()));
        assert!(matches!(
            &replies[..],
            [Reply::Answer { request_id, answer: Err(_) }] if request_id == "r1"
        ));
    }

    #[test]
    fn a_run_asks_for_partial_messages_approvals_over_stdio_one_settings_object_and_its_session() {
        let mut settings = Map::new();
        settings.insert("autoContinueAtUsageLimit".into(), json!(true));
        let options = RunOptions {
            cwd: None,
            resume: Some("s-1".into()),
            settings,
        };
        assert_eq!(
            options.args(),
            [
                "--include-partial-messages",
                "--permission-prompt-tool",
                "stdio",
                "--settings",
                r#"{"autoContinueAtUsageLimit":true}"#,
                "--resume",
                "s-1"
            ]
            .map(OsString::from)
        );
        let fresh = RunOptions::default().args();
        assert_eq!(fresh.len(), 5);
        assert_eq!(fresh[4], "{}");
    }

    /// `steps` with the permission mode the run sets after `initialize`
    /// (no recording has it), answered as `claude` answers a request it
    /// takes.
    fn with_permission_mode(mut steps: Vec<Step>) -> Vec<Step> {
        let after_initialize = steps
            .iter()
            .position(|step| matches!(step, Step::Out(line) if line.contains("\"req_1\"")))
            .unwrap()
            + 1;
        let request = json!({"type": "control_request", "request_id": "req_2",
                             "request": {"subtype": "set_permission_mode", "mode": "default"}});
        let answer = json!({"type": "control_response", "response": {
            "subtype": "success", "request_id": "req_2", "response": {}}});
        steps.splice(
            after_initialize..after_initialize,
            [Step::In(request), Step::Out(answer.to_string())],
        );
        steps
    }

    /// Read `run`'s events until it is idle.
    async fn until_idle(run: &mut Run) -> Vec<RunEvent> {
        let mut events = Vec::new();
        while let Some(event) = run.next_event().await {
            let idle = event == RunEvent::Idle;
            events.push(event);
            if idle {
                break;
            }
        }
        events
    }

    #[tokio::test]
    async fn a_run_sets_supervised_mode_and_writes_a_turn_as_the_sdk_does() {
        let steps = with_permission_mode(replay::load(VERSION, "plain-turn", 0));
        let (transport, player) = replay::play(steps);
        let mut run = Run::begin(Session::over(transport)).await.unwrap();
        run.send("Reply with exactly the word: hello").unwrap();
        let events = until_idle(&mut run).await;
        assert!(matches!(
            ended(&events)[..],
            [TurnEnd {
                outcome: Outcome::Completed,
                ..
            }]
        ));
        run.shutdown().await;
        let report = player.await.unwrap();
        assert_eq!(report.mismatch, None);
        assert_eq!(report.matched, 3);
        assert_eq!(report.unreached, 0);
    }

    #[tokio::test]
    async fn a_run_answers_an_approval_with_a_denial_on_the_pipe() {
        let mut steps = with_permission_mode(replay::load(VERSION, "tool-denied", 0));
        // The recorder declined with words of its own.
        for step in &mut steps {
            if let Step::In(line) = step
                && line["response"]["response"]["behavior"] == "deny"
            {
                line["response"]["response"]["message"] = json!(APPROVALS_NOT_BUILT);
            }
        }
        let prompt = steps
            .iter()
            .find_map(|step| match step {
                Step::In(line) if line["type"] == "user" => {
                    line["message"]["content"].as_str().map(str::to_owned)
                }
                _ => None,
            })
            .unwrap();
        let (transport, player) = replay::play(steps);
        let mut run = Run::begin(Session::over(transport)).await.unwrap();
        run.send(&prompt).unwrap();
        let events = until_idle(&mut run).await;
        assert!(
            events
                .iter()
                .any(|e| matches!(e, RunEvent::ToolDenied { tool, .. } if tool == "Edit"))
        );
        run.shutdown().await;
        let report = player.await.unwrap();
        assert_eq!(report.mismatch, None);
        assert_eq!(report.unreached, 0);
    }

    #[tokio::test]
    async fn a_run_interrupts_its_turn() {
        let (transport, _player) = replay::play_leniently(replay::load(VERSION, "interrupt", 0));
        let mut run = Run::begin(Session::over(transport)).await.unwrap();
        run.send("Run this exact Bash command and nothing else: sleep 60")
            .unwrap();
        // Until claude reports the tool running.
        while run.next_event().await != Some(RunEvent::TurnStarted) {}
        run.interrupt().await.unwrap();
        let events = until_idle(&mut run).await;
        assert_eq!(ended(&events)[0].outcome, Outcome::Interrupted);
        run.shutdown().await;
    }

    #[tokio::test]
    async fn a_resumed_run_goes_on_in_the_same_session() {
        let (transport, player) = replay::play_leniently(replay::load(VERSION, "resume", 1));
        let mut run = Run::begin(Session::over(transport)).await.unwrap();
        run.send("What was the code word? Reply with only the word.")
            .unwrap();
        let events = until_idle(&mut run).await;
        assert_eq!(
            events[0],
            RunEvent::SessionStarted {
                session_id: SESSION.into()
            }
        );
        assert_eq!(ended(&events)[0].reply.as_deref(), Some("pineapple"));
        run.shutdown().await;
        let written = player.await.unwrap();
        let kinds: Vec<_> = written
            .iter()
            .map(|line| {
                line["request"]["subtype"]
                    .as_str()
                    .unwrap_or(line["type"].as_str().unwrap_or("?"))
                    .to_owned()
            })
            .collect();
        assert_eq!(kinds, ["initialize", "set_permission_mode", "user"]);
    }

    #[tokio::test]
    async fn a_run_whose_permission_mode_is_refused_does_not_start() {
        let (session_end, mut claude) = crate::transport::Transport::pair();
        let fake = async move {
            for _ in 0..2 {
                let line: Value =
                    serde_json::from_str(&claude.incoming.recv().await.unwrap()).unwrap();
                let id = line["request_id"].clone();
                let response = if line["request"]["subtype"] == "initialize" {
                    json!({"subtype": "success", "request_id": id, "response": {}})
                } else {
                    json!({"subtype": "error", "request_id": id, "error": "not allowed"})
                };
                claude
                    .outgoing
                    .send(json!({"type": "control_response", "response": response}).to_string())
                    .unwrap();
            }
            claude
        };
        let (started, _claude) = tokio::join!(Run::begin(Session::over(session_end)), fake);
        assert!(matches!(
            started,
            Err(StartError::Control {
                error: ControlError::Refused { .. },
                ..
            })
        ));
    }

    /// The path comes from the settings as they are at each launch. Both
    /// paths here fail before anything is spawned.
    #[tokio::test]
    async fn users_claude_looks_where_the_settings_say_at_each_launch() {
        let dir = tempfile::tempdir().unwrap();
        let absent = dir.path().join("no-claude.exe");
        let wrapper = dir.path().join("claude.cmd");
        std::fs::write(&wrapper, "").unwrap();
        let (settings, config) =
            tokio::sync::watch::channel(crate::ClaudeConfig { path: Some(absent) });
        let launcher = UsersClaude::new(config);
        let options = || RunOptions {
            cwd: Some(dir.path().to_owned()),
            resume: None,
            settings: Map::new(),
        };
        let err = launcher.launch(options()).await.unwrap_err();
        assert!(
            matches!(err, StartError::Find(FindError::NotInstalled)),
            "{err:?}"
        );
        settings
            .send(crate::ClaudeConfig {
                path: Some(wrapper.clone()),
            })
            .unwrap();
        let err = launcher.launch(options()).await.unwrap_err();
        assert!(
            matches!(err, StartError::Find(FindError::RefusedWrapper(ref path)) if *path == wrapper),
            "{err:?}"
        );
    }
}
