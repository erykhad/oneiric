//! A thread's `claude` across turns (ADR 0008): one process, started in
//! the thread's working folder (resuming its provider session if it has
//! one), set to the supervised permission mode before its first turn,
//! taking user messages as stream-json and turning what it writes into
//! [`RunEvent`]s, the adapter's canonical events.
//!
//! A `can_use_tool` request (Claude asking whether it may run a tool
//! call) is reported as [`RunEvent::ApprovalRequested`] and held, its
//! input kept, until [`Run::answer`] gives the user's answer: allowed, the
//! input goes back as `updatedInput`; denied, Claude gets
//! [`DENIED_MESSAGE`]. A request Claude withdraws
//! (`control_cancel_request`) is reported as [`RunEvent::ApprovalWithdrawn`],
//! and those still held when the turn ends are dropped.
//!
//! A tool call whose `permission_suggestions` the adapter can word as one
//! grant ([`AlwaysAllow`]: accepting edits, or allow rules) offers "always
//! allow" (ADR 0013); [`ApprovalAnswer::AllowAlways`] sends those
//! suggestions back unchanged as `updatedPermissions`, so Claude switches
//! its mode or saves the rule where it suggests.
//!
//! Claude's questions (`AskUserQuestion`) and its plan to accept
//! (`ExitPlanMode`) are held the same way, as [`AskKind::Questions`] and
//! [`AskKind::Plan`]: the answers go back in `updatedInput` (as the Agent
//! SDK's `AskUserQuestionInput.answers`, keyed by the question's text);
//! an accepted plan is allowed and then the mode it leaves plan mode in is
//! set (`set_permission_mode`), as the plan-mode recording's host does; a
//! plan sent back is denied, with the user's words, or with `interrupt`
//! when they had none (Zed's "No, keep planning"). Any other request that
//! needs the user's input rather than a yes or no
//! (`requires_user_interaction`) is denied at once with
//! [`QUESTIONS_NOT_BUILT`] and reported as [`RunEvent::ToolDenied`].
//!
//! A request a subagent makes says so ([`ToolApproval::asked_by`]). One
//! task is stopped alone with [`Run::stop_task`].
//!
//! A thread's `claude` may be given oneiric's own tool, `create_threads`
//! ([`RunOptions::creates_threads`]): a call to it is reported as
//! [`RunEvent::ThreadsAsked`] and held like an approval.
//!
//! What is worked out from `claude`'s messages lives in a [`Tracker`],
//! which does no IO, so recordings can drive it line by line.

use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;

use serde_json::{Map, Value, json};

use crate::asker::{Asker, Askers};
use crate::binary::{Claude, FindError};
use crate::config::{ConfigFeed, PermissionMode};
use crate::host::{self, HeldCall, ThreadsAsked};
use crate::message::{Message, SessionState};
use crate::session::{Closed, ControlError, Session, SpawnError};
use crate::spawn::SessionOptions;
use crate::transcript::{Streaming, Transcribed, Transcriber, TranscriptPiece};

/// What Claude is told when the user denies a tool call.
pub const DENIED_MESSAGE: &str = "The user denied this tool call.";

/// What Claude is told when it asks the user something oneiric cannot
/// show (a request that needs the user's input, other than questions and
/// a plan), which is denied at once.
pub const QUESTIONS_NOT_BUILT: &str = "oneiric can't show this to the user yet, so it was declined. Do not retry it; say in your reply what you wanted to ask or propose.";

/// What Claude is told when the user declines to answer its questions.
pub const QUESTIONS_DECLINED: &str = "The user declined to answer these questions.";

/// The answer Claude reads for a question the user skipped (the Agent
/// SDK: with this text in `answers`, "the model reads that the question
/// got no answer").
pub const NO_PREFERENCE: &str = "[No preference]";

/// What a call for threads is answered when its turn ended first.
const TURN_OVER: &str = "The turn ended before this was answered: no thread was created.";

/// What Claude is told when the user sends its plan back without saying
/// what to change; its turn stops (`interrupt`).
pub const KEEP_PLANNING: &str = "The user chose to keep planning.";

/// The fields of a tool's input that say what it acts on, in the order
/// they are looked for: a command, a file, a notebook, a path, a URL, a
/// search.
const SUBJECT_FIELDS: [&str; 7] = [
    "command",
    "file_path",
    "notebook_path",
    "path",
    "url",
    "query",
    "pattern",
];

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

/// Claude's own setting for waiting out a plan's usage limit inside the
/// turn and going on once it resets (`autoContinueAtUsageLimit` in
/// `@anthropic-ai/claude-agent-sdk` 0.3.352's `Settings`): passed in the
/// `--settings` object at start, and with `apply_flag_settings` after.
pub const AUTO_CONTINUE_SETTING: &str = "autoContinueAtUsageLimit";

/// Claude's own setting for summarizing a conversation before its context
/// is full, passed as [`AUTO_CONTINUE_SETTING`] is. `claude` 2.1.352 takes
/// it both ways, at start and while it runs (its `get_context_usage` then
/// says `isAutoCompactEnabled`).
pub const AUTO_COMPACT_SETTING: &str = "autoCompactEnabled";

/// The variable that has a resumed `claude` re-run its session's
/// interrupted turn by itself (`resume_reason: "interrupted_turn"` on what
/// it then sends).
pub const RESUME_INTERRUPTED_TURN: &str = "CLAUDE_CODE_RESUME_INTERRUPTED_TURN";

/// How to start a thread's `claude`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RunOptions {
    /// The working folder: the project's root, or `None` for the user's
    /// home folder (a thread in no project, ADR 0008).
    pub cwd: Option<PathBuf>,
    /// The provider session to resume (`--resume`), if the thread has one.
    pub resume: Option<String>,
    /// Passed as the one `--settings` JSON object, with
    /// [`AUTO_CONTINUE_SETTING`] added from `auto_resume` and
    /// [`AUTO_COMPACT_SETTING`] from `auto_compact`. Empty is fine.
    pub settings: Map<String, Value>,
    /// Whether a turn a plan's usage limit stops waits for the reset and
    /// goes on (Claude's own wait); `None` leaves it to `claude`.
    pub auto_resume: Option<bool>,
    /// Whether the conversation is summarized before its context is full;
    /// `None` leaves it to `claude`.
    pub auto_compact: Option<bool>,
    /// Re-run the session's interrupted turn by itself
    /// ([`RESUME_INTERRUPTED_TURN`]): the turn was waiting for a usage
    /// limit when the last `claude` for it ended (with the daemon). Only
    /// with `resume`.
    pub resume_interrupted_turn: bool,
    /// The model to start with (`--model`); `None`: `claude`'s own
    /// default.
    pub model: Option<String>,
    /// How hard the model thinks (`--effort`); `None`: as hard as `claude`
    /// has it by itself.
    pub effort: Option<String>,
    /// The mode set before the first turn (supervised unless the settings
    /// choose another; ADR 0008).
    pub permission_mode: PermissionMode,
    /// Whether it is given the tool that creates threads
    /// ([`crate::CREATE_THREADS`]).
    pub creates_threads: bool,
    /// Variables for it and the commands it runs: the user's own, from the
    /// settings, and what oneiric tells every program of a thread.
    pub variables: Vec<(String, String)>,
}

impl RunOptions {
    /// The flags after the base ones: partial messages, approvals over the
    /// control protocol, the settings, the model, the flag the permission
    /// mode needs (bypass alone has one), and the session to resume.
    pub fn args(&self) -> Vec<OsString> {
        let mut args: Vec<OsString> = [
            "--include-partial-messages",
            "--permission-prompt-tool",
            "stdio",
            "--settings",
        ]
        .map(OsString::from)
        .into();
        let mut settings = self.settings.clone();
        if let Some(on) = self.auto_resume {
            settings.insert(AUTO_CONTINUE_SETTING.to_owned(), Value::Bool(on));
        }
        if let Some(on) = self.auto_compact {
            settings.insert(AUTO_COMPACT_SETTING.to_owned(), Value::Bool(on));
        }
        args.push(Value::Object(settings).to_string().into());
        if self.creates_threads {
            args.push("--allowedTools".into());
            args.push(host::CREATE_THREADS.into());
        }
        if let Some(model) = &self.model {
            args.push("--model".into());
            args.push(model.into());
        }
        if let Some(effort) = &self.effort {
            args.push("--effort".into());
            args.push(effort.into());
        }
        if let Some(flag) = self.permission_mode.launch_flag() {
            args.push(flag.into());
        }
        if let Some(session) = &self.resume {
            args.push("--resume".into());
            args.push(session.into());
        }
        args
    }

    /// The variables set for this run on top of the adapter's own.
    pub fn env(&self) -> Vec<(OsString, OsString)> {
        // What the adapter itself sets for every claude is not the user's
        // to change here: its protocol depends on it.
        let mut env: Vec<(OsString, OsString)> = self
            .variables
            .iter()
            .filter(|(name, _)| !crate::spawn::sets(name))
            .map(|(name, value)| (name.into(), value.into()))
            .collect();
        if self.resume_interrupted_turn {
            env.push((RESUME_INTERRUPTED_TURN.into(), "1".into()));
        }
        env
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
    /// `claude` asks whether it may run a tool call; it waits for
    /// [`Run::answer`].
    ApprovalRequested(ToolApproval),
    /// `claude` asks for new threads; it waits for [`Run::answer`] or
    /// [`Run::refuse_threads`].
    ThreadsAsked(ThreadsAsked),
    /// `claude` withdrew its request `request_id`: nobody need answer it.
    ApprovalWithdrawn { request_id: String },
    /// `claude` asked to run `tool` and was told no at once, for `reason`.
    ToolDenied { tool: String, reason: String },
    /// The turn ended.
    TurnEnded(TurnEnd),
    /// `claude` is idle: no turn and no background task. The process may
    /// be stopped and later resumed with `--resume`.
    Idle,
    /// A finished piece of the turn, for its transcript.
    Transcript(TranscriptPiece),
    /// The reply or thought `claude` is writing, as far as it has got;
    /// `None` once nothing streams. Not kept.
    Streaming(Option<Streaming>),
}

/// A tool call `claude` asks to run, in the words a person is shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolApproval {
    /// `claude`'s id for the request; the answer names it.
    pub request_id: String,
    /// The tool, as `claude` shows it (`display_name`, else `tool_name`).
    pub tool: String,
    /// What it acts on: the input's command, file, path, URL or search,
    /// else the whole input as JSON.
    pub subject: String,
    /// What `claude` says the call does (`description`), if it says.
    pub description: Option<String>,
    /// The tool call it asks about (`tool_use_id`), if `claude` says.
    pub tool_call: Option<String>,
    /// The subagent that asks; `None` when the thread's own agent does.
    pub asked_by: Option<Asker>,
    /// What kind of answer it wants.
    pub kind: AskKind,
    /// What [`ApprovalAnswer::AllowAlways`] grants, if Claude suggests a
    /// grant oneiric can word and lets it be kept (a tool call only).
    pub always: Option<AlwaysAllow>,
}

/// What "always allow" grants for a request: Claude's own suggestion
/// (`permission_suggestions`), sent back unchanged when it is chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AlwaysAllow {
    /// Edits go ahead without asking for the rest of the session
    /// (`setMode acceptEdits`, for the session).
    AcceptEdits,
    /// Rules that allow calls like this one (`addRules`), which Claude
    /// keeps where it suggests (a command's: the project's
    /// `.claude/settings.local.json`); `label` words what they cover
    /// (`cargo test`).
    Rules { label: String },
}

/// What kind of answer a [`ToolApproval`] wants.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum AskKind {
    /// Allow or deny the tool call.
    #[default]
    Tool,
    /// `AskUserQuestion`'s questions, each to answer.
    Questions(Vec<AskedQuestion>),
    /// `ExitPlanMode`'s plan (Markdown), to accept or send back.
    Plan(String),
}

/// One of `AskUserQuestion`'s questions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskedQuestion {
    pub header: String,
    pub question: String,
    pub options: Vec<AskedOption>,
    pub multi_select: bool,
}

/// An option one of `AskUserQuestion`'s questions offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskedOption {
    pub label: String,
    pub description: String,
}

/// The user's answer to one question: the options chosen (by label) and
/// the words they typed; neither, it was skipped.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GivenAnswer {
    pub chosen: Vec<String>,
    pub other: Option<String>,
}

/// The user's answer to a [`ToolApproval`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalAnswer {
    /// Run it, with the input `claude` asked with.
    Allow,
    /// Run it, and grant what its [`ToolApproval::always`] says: Claude's
    /// suggestion goes back unchanged (`updatedPermissions`), so the same
    /// kind of call stops asking.
    AllowAlways,
    /// Do not run it; `claude` is told [`DENIED_MESSAGE`] (or, for
    /// questions, [`QUESTIONS_DECLINED`]).
    Deny,
    /// The answers to the questions, one per question in their order.
    Answer(Vec<GivenAnswer>),
    /// Accept the plan and leave plan mode in this mode.
    ApprovePlan(PermissionMode),
    /// Send the plan back: with the user's words `claude` plans on; with
    /// none its turn stops.
    KeepPlanning(Option<String>),
}

/// How a turn ended, with its final reply and what it used.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnEnd {
    pub outcome: Outcome,
    /// The last `result`'s text: the final reply, or the error.
    pub reply: Option<String>,
    pub usage: Option<TurnUsage>,
    /// The model that answered last, by its full name.
    pub model: Option<String>,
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
    /// How full the model's context was after its last reply.
    pub context: Option<ContextUse>,
}

/// How much of a model's context a session takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextUse {
    pub tokens: u64,
    /// How many the context holds.
    pub window: u64,
}

/// An image sent with a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentImage {
    /// `image/png`, `image/jpeg`, `image/gif` or `image/webp`.
    pub media_type: String,
    /// Its bytes, in base64.
    pub data: String,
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
    /// The turn was interrupted because it waited for a usage limit and
    /// auto-resume went off: it ends usage-limited, as it would have had
    /// `claude` not waited.
    stopped_waiting: bool,
    /// The requests waiting for an answer: each one's input, sent back
    /// when it is allowed, and whether it holds questions.
    pending: HashMap<String, Held>,
    /// The calls for new threads waiting for an answer.
    calls: HashMap<String, HeldCall>,
    /// The subagents named so far, to say which one asks.
    askers: Askers,
}

/// A request held until the user answers it.
#[derive(Debug)]
struct Held {
    input: Value,
    questions: bool,
    /// Claude's suggestions, when they were offered as "always allow".
    suggestions: Option<Value>,
}

/// How to answer a held request: the reply, then the permission mode to
/// set (an accepted plan's).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Answering {
    pub(crate) reply: Reply,
    pub(crate) then_mode: Option<PermissionMode>,
}

impl Answering {
    /// Answer request `request_id` with `payload`, and nothing after it.
    fn with(request_id: &str, payload: Value) -> Self {
        Self {
            reply: Reply::Answer {
                request_id: request_id.to_owned(),
                answer: Ok(payload),
            },
            then_mode: None,
        }
    }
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
    /// The model of the last reply, by its full name.
    model: Option<String>,
    /// How many tokens the last request took of the model's context, its
    /// reply included.
    context_tokens: Option<u64>,
}

impl Tracker {
    /// Take one message; returns what it means and what to answer.
    pub(crate) fn observe(&mut self, message: &Message) -> (Vec<RunEvent>, Vec<Reply>) {
        let mut events = Vec::new();
        let mut replies = Vec::new();
        self.askers.observe(message);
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
                            events.push(self.end_turn(&mut replies));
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
                // The thread's own replies: a subagent has a context of its
                // own.
                if assistant.error.is_none() && assistant.parent_tool_use_id.is_none() {
                    let reply = &assistant.raw["message"];
                    // `<synthetic>` ones are `claude`'s, not a model's.
                    if let Some(model) = reply["model"].as_str().filter(|m| !m.starts_with('<')) {
                        self.turn.model = Some(model.to_owned());
                        self.turn.context_tokens = context_tokens(&reply["usage"]);
                    }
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
                    let window = self.turn.model.as_deref().and_then(|model| {
                        result.raw["modelUsage"][model]["contextWindow"].as_u64()
                    });
                    if let (Some(tokens), Some(window)) = (self.turn.context_tokens, window) {
                        sum.context = Some(ContextUse { tokens, window });
                    }
                }
                if !self.reports_state {
                    events.push(self.end_turn(&mut replies));
                    events.push(RunEvent::Idle);
                }
            }
            Message::ControlRequest(request) => {
                let Some(request_id) = request.request_id.clone() else {
                    return (events, replies);
                };
                match request.subtype() {
                    Some("can_use_tool") => {
                        let asked = &request.raw["request"];
                        let kind = ask_kind(asked);
                        if asked["requires_user_interaction"] == true && kind.is_none() {
                            replies.push(Reply::Answer {
                                request_id,
                                answer: Ok(
                                    json!({"behavior": "deny", "message": QUESTIONS_NOT_BUILT}),
                                ),
                            });
                            events.push(RunEvent::ToolDenied {
                                tool: tool_of(asked),
                                reason: QUESTIONS_NOT_BUILT.to_owned(),
                            });
                        } else {
                            let input = asked["input"].clone();
                            let kind = kind.unwrap_or_default();
                            let questions = matches!(kind, AskKind::Questions(_));
                            let always = (kind == AskKind::Tool)
                                .then(|| always_allow(asked))
                                .flatten();
                            let suggestions = always
                                .is_some()
                                .then(|| asked["permission_suggestions"].clone());
                            events.push(RunEvent::ApprovalRequested(ToolApproval {
                                request_id: request_id.clone(),
                                tool: tool_of(asked),
                                subject: match &kind {
                                    AskKind::Questions(asked) => asked
                                        .first()
                                        .map(|q| q.question.clone())
                                        .unwrap_or_default(),
                                    AskKind::Plan(_) => "Plan".to_owned(),
                                    AskKind::Tool => subject_of(&input),
                                },
                                description: asked["description"]
                                    .as_str()
                                    .filter(|d| !d.is_empty())
                                    .map(str::to_owned),
                                tool_call: asked["tool_use_id"].as_str().map(str::to_owned),
                                asked_by: self.askers.asker(asked),
                                kind,
                                always,
                            }));
                            self.pending.insert(
                                request_id,
                                Held {
                                    input,
                                    questions,
                                    suggestions,
                                },
                            );
                        }
                    }
                    // The session answered the rest of what `claude` asks
                    // oneiric's MCP server.
                    Some("mcp_message") => {
                        let message = &request.raw["request"]["message"];
                        if let Some(id) = host::cancelled(message) {
                            let call = self.calls.iter().find(|(_, call)| call.is(id));
                            if let Some(held) = call.map(|(held, _)| held.clone()) {
                                self.calls.remove(&held);
                                events.push(RunEvent::ApprovalWithdrawn { request_id: held });
                            }
                            replies.push(Reply::Answer {
                                request_id,
                                answer: Ok(host::noted()),
                            });
                            return (events, replies);
                        }
                        match host::threads_asked(&request_id, &request.raw["request"]["message"]) {
                            Ok((asked, held)) => {
                                self.calls.insert(request_id, held);
                                events.push(RunEvent::ThreadsAsked(asked));
                            }
                            Err(wrong) => replies.push(Reply::Answer {
                                request_id,
                                answer: Ok(wrong),
                            }),
                        }
                    }
                    // The adapter registers no hooks, so nothing else
                    // should come; say so rather than leave claude waiting.
                    subtype => replies.push(Reply::Answer {
                        request_id,
                        answer: Err(format!(
                            "oneiric does not handle {} requests",
                            subtype.unwrap_or("these")
                        )),
                    }),
                }
            }
            // The conversation was summarized: what is left of it.
            Message::Unknown(value) if value["subtype"] == "compact_boundary" => {
                if let Some(tokens) = value["compact_metadata"]["post_tokens"].as_u64() {
                    self.turn.context_tokens = Some(tokens);
                }
            }
            Message::Unknown(value) if value["type"] == "control_cancel_request" => {
                if let Some(request_id) = value["request_id"].as_str()
                    && (self.pending.remove(request_id).is_some()
                        || self.calls.remove(request_id).is_some())
                {
                    events.push(RunEvent::ApprovalWithdrawn {
                        request_id: request_id.to_owned(),
                    });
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

    /// How to answer held request `request_id`, if it is held. A plan
    /// sent back without words stops the turn: it ends interrupted.
    pub(crate) fn answer(&mut self, request_id: &str, answer: ApprovalAnswer) -> Option<Answering> {
        if let Some(call) = self.calls.remove(request_id) {
            let payload = match answer {
                ApprovalAnswer::Allow => call.created(),
                _ => call.refused(host::THREADS_NOT_ALLOWED),
            };
            return Some(Answering::with(request_id, payload));
        }
        let Held {
            input,
            questions,
            suggestions,
        } = self.pending.remove(request_id)?;
        let mut then_mode = None;
        let payload = match answer {
            ApprovalAnswer::Allow => json!({"behavior": "allow", "updatedInput": input}),
            ApprovalAnswer::AllowAlways => match suggestions {
                Some(suggestions) => json!({
                    "behavior": "allow",
                    "updatedInput": input,
                    "updatedPermissions": suggestions,
                    "decisionClassification": "user_permanent",
                }),
                // Nothing was offered to keep: allowed this once.
                None => json!({"behavior": "allow", "updatedInput": input}),
            },
            ApprovalAnswer::Deny if questions => {
                json!({"behavior": "deny", "message": QUESTIONS_DECLINED})
            }
            ApprovalAnswer::Deny => json!({"behavior": "deny", "message": DENIED_MESSAGE}),
            ApprovalAnswer::Answer(answers) => {
                json!({"behavior": "allow", "updatedInput": answered(input, &answers)})
            }
            ApprovalAnswer::ApprovePlan(mode) => {
                then_mode = Some(mode);
                json!({"behavior": "allow", "updatedInput": input})
            }
            ApprovalAnswer::KeepPlanning(Some(feedback)) => json!({
                "behavior": "deny",
                "message": format!("The user kept planning and said:\n{feedback}"),
            }),
            ApprovalAnswer::KeepPlanning(None) => {
                self.interrupting();
                json!({"behavior": "deny", "message": KEEP_PLANNING, "interrupt": true})
            }
        };
        Some(Answering {
            reply: Reply::Answer {
                request_id: request_id.to_owned(),
                answer: Ok(payload),
            },
            then_mode,
        })
    }

    /// How to say why the threads request `request_id` asked for were not
    /// created, if it is held.
    pub(crate) fn refuse_threads(&mut self, request_id: &str, why: &str) -> Option<Answering> {
        let call = self.calls.remove(request_id)?;
        Some(Answering::with(request_id, call.refused(why)))
    }

    /// The turn is being interrupted: however it ends, it ends interrupted.
    pub(crate) fn interrupting(&mut self) {
        self.interrupted = true;
    }

    /// Whether the turn waits for a usage limit to reset.
    pub(crate) fn waiting(&self) -> bool {
        self.turn.waiting
    }

    /// The turn this `claude` re-runs (it was reopened for it) was
    /// waiting for a usage limit: it still is until its first reply.
    pub(crate) fn resuming_wait(&mut self) {
        self.turn.waiting = true;
    }

    /// If the turn waits for a usage limit, it is being interrupted for
    /// it: it ends usage-limited. Whether it was waiting.
    pub(crate) fn stop_waiting(&mut self) -> bool {
        if !self.turn.waiting {
            return false;
        }
        self.interrupted = true;
        self.stopped_waiting = true;
        true
    }

    /// End the current turn, from what it showed.
    fn end_turn(&mut self, replies: &mut Vec<Reply>) -> RunEvent {
        let turn = std::mem::take(&mut self.turn);
        let interrupted = std::mem::take(&mut self.interrupted);
        let stopped_waiting = std::mem::take(&mut self.stopped_waiting);
        // Nobody can answer them now: claude has gone on without them.
        self.pending.clear();
        // A call still held would leave whoever made it waiting for good.
        replies.extend(self.calls.drain().map(|(request_id, call)| Reply::Answer {
            request_id,
            answer: Ok(call.refused(TURN_OVER)),
        }));
        self.in_turn = false;
        let (is_error, reply, subtype) = turn.result.unwrap_or((true, None, None));
        let outcome = if stopped_waiting {
            Outcome::UsageLimited {
                resets_at: turn.resets_at,
            }
        } else if interrupted {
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
            model: turn.model,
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

/// What kind of answer a `can_use_tool` request wants, if it is one
/// oneiric shows: `AskUserQuestion`'s questions (when they read), or
/// `ExitPlanMode`'s plan. `None` for anything else that needs the user.
fn ask_kind(request: &Value) -> Option<AskKind> {
    match request["tool_name"].as_str()? {
        "AskUserQuestion" => {
            let questions: Vec<AskedQuestion> = request["input"]["questions"]
                .as_array()?
                .iter()
                .map(|q| {
                    Some(AskedQuestion {
                        header: q["header"].as_str().unwrap_or_default().to_owned(),
                        question: q["question"].as_str()?.to_owned(),
                        options: q["options"]
                            .as_array()?
                            .iter()
                            .map(|o| {
                                Some(AskedOption {
                                    label: o["label"].as_str()?.to_owned(),
                                    description: o["description"]
                                        .as_str()
                                        .unwrap_or_default()
                                        .to_owned(),
                                })
                            })
                            .collect::<Option<_>>()?,
                        multi_select: q["multiSelect"].as_bool().unwrap_or(false),
                    })
                })
                .collect::<Option<_>>()?;
            (!questions.is_empty()).then_some(AskKind::Questions(questions))
        }
        "ExitPlanMode" => Some(AskKind::Plan(
            request["input"]["plan"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
        )),
        _ => None,
    }
}

/// `AskUserQuestion`'s input with the user's answers, as the Agent SDK
/// sends them (`answers`, keyed by each question's text). Several
/// choices, and what was typed with them, are joined with ", " (an item
/// holding ", " or a quote is quoted, as Zed's adapter does); for one
/// choice, the option chosen, with what was typed as its note
/// (`annotations`), or else what was typed; [`NO_PREFERENCE`] for a
/// skipped question.
fn answered(mut input: Value, answers: &[GivenAnswer]) -> Value {
    let mut by_question = Map::new();
    let mut notes = Map::new();
    let questions = input["questions"].as_array().cloned().unwrap_or_default();
    for (question, answer) in questions.iter().zip(answers) {
        let Some(text) = question["question"].as_str() else {
            continue;
        };
        let other = answer
            .other
            .as_deref()
            .map(str::trim)
            .filter(|o| !o.is_empty());
        let value = if question["multiSelect"].as_bool().unwrap_or(false) {
            answer
                .chosen
                .iter()
                .map(String::as_str)
                .chain(other)
                .map(|item| {
                    if item.contains(", ") || item.contains('"') {
                        Value::String(item.to_owned()).to_string()
                    } else {
                        item.to_owned()
                    }
                })
                .collect::<Vec<_>>()
                .join(", ")
        } else {
            match (answer.chosen.first(), other) {
                (Some(chosen), note) => {
                    if let Some(note) = note {
                        notes.insert(text.to_owned(), json!({"notes": note}));
                    }
                    chosen.clone()
                }
                (None, Some(other)) => other.to_owned(),
                (None, None) => String::new(),
            }
        };
        let value = if value.is_empty() {
            NO_PREFERENCE.to_owned()
        } else {
            value
        };
        by_question.insert(text.to_owned(), Value::String(value));
    }
    if let Some(object) = input.as_object_mut() {
        object.insert("answers".to_owned(), Value::Object(by_question));
        if !notes.is_empty() {
            object.insert("annotations".to_owned(), Value::Object(notes));
        }
    }
    input
}

/// What "always allow" grants for `request`, from Claude's
/// `permission_suggestions`: edits accepted for the session, when every
/// suggestion is that; allow rules, when every one adds those to the
/// folder's own settings (`localSettings`, where the settings window
/// lists them); else nothing. Nothing, too, when Claude says the request must not offer a
/// lasting grant (`suppress_always_allow_rule`), would drop one
/// (`auto_mode_unchecked`), or asks because of the user's own ask rule
/// (`matched_ask_rule`).
fn always_allow(request: &Value) -> Option<AlwaysAllow> {
    if request["suppress_always_allow_rule"] == true
        || request["auto_mode_unchecked"] == true
        || !request["matched_ask_rule"].is_null()
    {
        return None;
    }
    let suggestions = request["permission_suggestions"]
        .as_array()
        .filter(|s| !s.is_empty())?;
    let accept_edits = |s: &Value| {
        s["type"] == "setMode" && s["mode"] == "acceptEdits" && s["destination"] == "session"
    };
    if suggestions.iter().all(accept_edits) {
        return Some(AlwaysAllow::AcceptEdits);
    }
    let mut rules = Vec::new();
    for suggestion in suggestions {
        if suggestion["type"] != "addRules"
            || suggestion["behavior"] != "allow"
            || suggestion["destination"] != "localSettings"
        {
            return None;
        }
        rules.extend(suggestion["rules"].as_array()?.iter().cloned());
    }
    rules_label(&rules).map(|label| AlwaysAllow::Rules { label })
}

/// What allow rules (`{toolName, ruleContent}`) cover, in a few words:
/// each rule's content without its trailing wildcard (`npm test:*` and
/// `cargo test *` are commands that start so), a domain for a fetch, or
/// the tool's name when the rule has no content; each once, joined with
/// commas. `None` for no rules, or one with no tool.
fn rules_label(rules: &[Value]) -> Option<String> {
    let mut labels: Vec<String> = Vec::new();
    for rule in rules {
        let tool = rule["toolName"].as_str().filter(|t| !t.trim().is_empty())?;
        let label = rule_label(tool, rule["ruleContent"].as_str());
        if !labels.contains(&label) {
            labels.push(label);
        }
    }
    (!labels.is_empty()).then(|| labels.join(", "))
}

/// What one rule (`tool`, and its content if it has one) covers: the
/// content without its trailing wildcard (`npm test:*`, `cargo test *`,
/// `src/**`) or `domain:` prefix, else the tool's name.
fn rule_label(tool: &str, content: Option<&str>) -> String {
    let tool = tool.trim();
    let Some(content) = content.map(str::trim).filter(|c| !c.is_empty()) else {
        return tool.to_owned();
    };
    let content = content.strip_prefix("domain:").unwrap_or(content);
    let content = content
        .strip_suffix(":*")
        .unwrap_or(content)
        .trim_end_matches('*')
        .trim_end_matches(['/', '\\'])
        .trim_end();
    if content.is_empty() { tool } else { content }.to_owned()
}

/// The tool a `can_use_tool` request names, as `claude` shows it.
fn tool_of(request: &Value) -> String {
    request["display_name"]
        .as_str()
        .or_else(|| request["tool_name"].as_str())
        .unwrap_or("a tool")
        .to_owned()
}

/// What a tool call acts on: the first of [`SUBJECT_FIELDS`] its input
/// has, else the input as JSON.
pub(crate) fn subject_of(input: &Value) -> String {
    SUBJECT_FIELDS
        .iter()
        .find_map(|field| input[*field].as_str().filter(|value| !value.is_empty()))
        .map_or_else(|| input.to_string(), str::to_owned)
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

/// How many tokens a reply's request took of its model's context, the
/// reply included.
fn context_tokens(usage: &Value) -> Option<u64> {
    usage.is_object().then(|| {
        [
            "input_tokens",
            "cache_creation_input_tokens",
            "cache_read_input_tokens",
            "output_tokens",
        ]
        .iter()
        .filter_map(|field| usage[*field].as_u64())
        .sum()
    })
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
        // From the reply before it.
        context: None,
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
    /// What each turn shows, for its transcript.
    transcript: Transcriber,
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
                env: options.env(),
            },
        )
        .await?;
        Self::begin_with(session, options).await
    }

    /// [`Run::begin`] with what `options` say of the turn to come: a turn
    /// re-run after the daemon stopped while it waited for a usage limit
    /// still waits until its first reply.
    pub(crate) async fn begin_with(
        session: Session,
        options: &RunOptions,
    ) -> Result<Self, StartError> {
        let servers: &[&str] = if options.creates_threads {
            &[host::SERVER]
        } else {
            &[]
        };
        let mut run = Self::begin_serving(session, options.permission_mode, servers).await?;
        if options.resume_interrupted_turn {
            run.tracker.resuming_wait();
        }
        Ok(run)
    }

    /// `initialize`, then set the permission mode, before any turn. A mode
    /// `claude` refuses (`auto` where it is not offered, say) fails the
    /// start with its reason; nothing falls back to another mode.
    #[cfg(test)]
    pub(crate) async fn begin(session: Session, mode: PermissionMode) -> Result<Self, StartError> {
        Self::begin_serving(session, mode, &[]).await
    }

    /// The same, with the MCP servers oneiric serves named in `servers`.
    async fn begin_serving(
        session: Session,
        mode: PermissionMode,
        servers: &[&str],
    ) -> Result<Self, StartError> {
        let control = |error| StartError::Control {
            error,
            stderr: session.stderr_tail(),
        };
        let initialized = session.initialize_serving(servers).await.map_err(control)?;
        tracing::debug!(
            mode = ?initialized.current_permission_mode,
            wanted = mode.as_str(),
            "claude initialized; setting the thread's permission mode"
        );
        session
            .request(json!({"subtype": "set_permission_mode", "mode": mode.as_str()}))
            .await
            .map_err(control)?;
        Ok(Self {
            session,
            tracker: Tracker::default(),
            transcript: Transcriber::default(),
            events: VecDeque::new(),
        })
    }

    /// Write a user message, as the Agent SDKs do: its text, and any
    /// images as content blocks after it.
    pub fn send(&self, text: &str, images: &[SentImage]) -> Result<(), Closed> {
        self.session.write(&json!({
            "type": "user",
            "message": {"role": "user", "content": content(text, images)},
            "parent_tool_use_id": null,
            "session_id": "default",
        }))
    }

    /// The next thing `claude` did; `None` once it has exited (its stdout
    /// closed). Refuses on the way what it asks that oneiric cannot
    /// answer (questions, hooks).
    pub async fn next_event(&mut self) -> Option<RunEvent> {
        loop {
            if let Some(event) = self.events.pop_front() {
                return Some(event);
            }
            let message = self.session.next_message().await?;
            // What the message shows comes before what it does (a turn's
            // last reply before the turn's end).
            self.events.extend(
                self.transcript
                    .observe(&message)
                    .into_iter()
                    .map(|t| match t {
                        Transcribed::Piece(piece) => RunEvent::Transcript(piece),
                        Transcribed::Streaming(streaming) => RunEvent::Streaming(streaming),
                    }),
            );
            let (events, replies) = self.tracker.observe(&message);
            for Reply::Answer { request_id, answer } in replies {
                if self.session.respond(&request_id, answer).is_err() {
                    tracing::debug!(%request_id, "claude's input closed before it was answered");
                }
            }
            self.events.extend(events);
        }
    }

    /// Give the user's answer to held request `request_id`. `Ok(false)`
    /// if it is not held (it was answered, withdrawn, or its turn ended).
    /// An accepted plan then sets the mode it leaves plan mode in; one
    /// `claude` refuses is logged, and the plan stays accepted.
    pub async fn answer(
        &mut self,
        request_id: &str,
        answer: ApprovalAnswer,
    ) -> Result<bool, Closed> {
        let Some(Answering {
            reply: Reply::Answer { request_id, answer },
            then_mode,
        }) = self.tracker.answer(request_id, answer)
        else {
            return Ok(false);
        };
        self.session.respond(&request_id, answer)?;
        if let Some(mode) = then_mode
            && let Err(err) = self
                .session
                .request(json!({"subtype": "set_permission_mode", "mode": mode.as_str()}))
                .await
        {
            tracing::warn!(%err, mode = mode.as_str(), "claude did not leave plan mode");
        }
        Ok(true)
    }

    /// Tell `claude` why the threads that held request `request_id` asks
    /// for were not created. `Ok(false)` if it is not held.
    pub fn refuse_threads(&mut self, request_id: &str, why: &str) -> Result<bool, Closed> {
        let Some(Answering {
            reply: Reply::Answer { request_id, answer },
            ..
        }) = self.tracker.refuse_threads(request_id, why)
        else {
            return Ok(false);
        };
        self.session.respond(&request_id, answer)?;
        Ok(true)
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

    /// Ask `claude` to stop its task `task_id` alone (`stop_task`): a
    /// subagent, in the background or the foreground, or a background
    /// command; its turn and its other tasks go on. The task ends as
    /// `claude` then reports it ([`PieceKind::TaskEnded`], stopped), with
    /// an approval it waited for withdrawn first; keep reading
    /// [`Run::next_event`] for it. `claude` may go on by itself afterwards,
    /// as after any background subagent's end.
    ///
    /// [`PieceKind::TaskEnded`]: crate::PieceKind::TaskEnded
    pub async fn stop_task(&self, task_id: &str) -> Result<(), ControlError> {
        self.session
            .request(json!({"subtype": "stop_task", "task_id": task_id}))
            .await
            .map(|_| ())
    }

    /// Whether the turn waits for a usage limit to reset (Claude's own
    /// wait, with auto-resume on).
    pub fn waiting_for_usage_limit(&self) -> bool {
        self.tracker.waiting()
    }

    /// Tell `claude` whether to wait out a usage limit and go on
    /// (`apply_flag_settings` with [`AUTO_CONTINUE_SETTING`]). Turned off
    /// while the turn waits, the turn is interrupted too and ends
    /// [`Outcome::UsageLimited`], as it would have had `claude` not
    /// waited; keep reading [`Run::next_event`] for it. Whether `claude`
    /// takes the setting mid-wait is not known (no recording has it), so
    /// the interrupt is sent even if it refuses; the first error is
    /// returned.
    pub async fn set_auto_resume(&mut self, on: bool) -> Result<(), ControlError> {
        let applied = self
            .session
            .request(json!({"subtype": "apply_flag_settings",
                            "settings": {AUTO_CONTINUE_SETTING: on}}))
            .await
            .map(|_| ());
        if !on && self.tracker.stop_waiting() {
            let interrupted = self
                .session
                .request(json!({"subtype": "interrupt"}))
                .await
                .map(|_| ());
            return applied.and(interrupted);
        }
        applied
    }

    /// Tell `claude` whether to summarize the conversation before its
    /// context is full (`apply_flag_settings` with
    /// [`AUTO_COMPACT_SETTING`]).
    pub async fn set_auto_compact(&mut self, on: bool) -> Result<(), ControlError> {
        self.session
            .request(json!({"subtype": "apply_flag_settings",
                            "settings": {AUTO_COMPACT_SETTING: on}}))
            .await
            .map(|_| ())
    }

    /// Switch `claude` to `model`, by the name it lists it under, for its
    /// next turns (`set_model`).
    pub async fn set_model(&mut self, model: &str) -> Result<(), ControlError> {
        self.session
            .request(json!({"subtype": "set_model", "model": model}))
            .await
            .map(|_| ())
    }

    /// Have `claude`'s model think as hard as `effort` says from its next
    /// turn on, or as hard as it does by itself (`apply_flag_settings` with
    /// `effortLevel`).
    pub async fn set_effort(&mut self, effort: Option<&str>) -> Result<(), ControlError> {
        self.session
            .request(json!({"subtype": "apply_flag_settings",
                            "settings": {"effortLevel": effort}}))
            .await
            .map(|_| ())
    }

    /// Switch `claude` to permission mode `mode` at once
    /// (`set_permission_mode`). It refuses bypass unless it was started
    /// with [`PermissionMode::launch_flag`].
    pub async fn set_permission_mode(&mut self, mode: PermissionMode) -> Result<(), ControlError> {
        self.session
            .request(json!({"subtype": "set_permission_mode", "mode": mode.as_str()}))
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

/// A user message's content: its text alone, or with images its blocks (no
/// text block when nothing was typed: an empty one is refused).
fn content(text: &str, images: &[SentImage]) -> Value {
    if images.is_empty() {
        return Value::String(text.to_owned());
    }
    let text = (!text.trim().is_empty()).then(|| json!({"type": "text", "text": text}));
    let images = images.iter().map(|image| {
        json!({
            "type": "image",
            "source": {
                "type": "base64",
                "media_type": image.media_type,
                "data": image.data,
            },
        })
    });
    text.into_iter().chain(images).collect()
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
    use crate::replay::{self, Report, Step};
    use crate::{PieceKind, TaskOutcome};

    const VERSION: &str = "2.1.352";

    /// The `out` lines of process `process` of a recording (or of a
    /// synthetic stand-in: `version` "synthetic").
    fn outs(version: &str, name: &str, process: usize) -> Vec<Message> {
        replay::load(version, name, process)
            .into_iter()
            .filter_map(|step| match step {
                Step::Out(line) => Some(message::decode(&line)),
                _ => None,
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
                    model: Some("claude-haiku-5-5".into()),
                    outcome: Outcome::Completed,
                    reply: Some("hello".into()),
                    usage: Some(TurnUsage {
                        context: Some(ContextUse {
                            tokens: 19_229,
                            window: 1_000_000,
                        }),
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

    /// The messages of a recording up to and including its first
    /// `can_use_tool` request, and the rest.
    fn split_at_approval(messages: &[Message]) -> (&[Message], &[Message]) {
        let at = messages
            .iter()
            .position(
                |m| matches!(m, Message::ControlRequest(r) if r.subtype() == Some("can_use_tool")),
            )
            .unwrap();
        messages.split_at(at + 1)
    }

    const WRITE_REQUEST: &str = "00000000-0000-0000-0000-000000000032";

    #[test]
    fn a_tool_approval_is_reported_and_held_until_it_is_answered() {
        let messages = outs(VERSION, "tool-allowed", 0);
        let (asking, rest) = split_at_approval(&messages);
        let mut tracker = Tracker::default();
        let (events, replies) = track(&mut tracker, asking);
        assert_eq!(replies, []);
        assert_eq!(
            events.last(),
            Some(&RunEvent::ApprovalRequested(ToolApproval {
                request_id: WRITE_REQUEST.into(),
                tool: "Write".into(),
                subject: "<project>\\hello.txt".into(),
                description: Some("hello.txt".into()),
                tool_call: Some("toolu_000000000000000000000002".into()),
                asked_by: None,
                kind: AskKind::Tool,
                always: Some(AlwaysAllow::AcceptEdits),
            }))
        );
        assert_eq!(
            reply_of(tracker.answer(WRITE_REQUEST, ApprovalAnswer::Allow)),
            Some(Reply::Answer {
                request_id: WRITE_REQUEST.into(),
                answer: Ok(json!({"behavior": "allow", "updatedInput":
                    {"file_path": "<project>\\hello.txt", "content": "hi"}})),
            })
        );
        // Answered once only.
        assert_eq!(tracker.answer(WRITE_REQUEST, ApprovalAnswer::Deny), None);
        let (events, _) = track(&mut tracker, rest);
        assert_eq!(ended(&events)[0].outcome, Outcome::Completed);
    }

    /// The reply an answer writes, if the request was held.
    fn reply_of(answering: Option<Answering>) -> Option<Reply> {
        answering.map(|answering| answering.reply)
    }

    #[test]
    fn a_denial_tells_claude_the_user_declined() {
        let messages = outs(VERSION, "tool-denied", 0);
        let (asking, _) = split_at_approval(&messages);
        let mut tracker = Tracker::default();
        track(&mut tracker, asking);
        assert_eq!(
            reply_of(tracker.answer("00000000-0000-0000-0000-000000000037", ApprovalAnswer::Deny)),
            Some(Reply::Answer {
                request_id: "00000000-0000-0000-0000-000000000037".into(),
                answer: Ok(json!({"behavior": "deny", "message": DENIED_MESSAGE})),
            })
        );
    }

    #[test]
    fn always_allowing_an_edit_sends_claudes_accept_edits_suggestion_back() {
        let messages = outs(VERSION, "tool-allowed", 0);
        let (asking, _) = split_at_approval(&messages);
        let mut tracker = Tracker::default();
        let (events, _) = track(&mut tracker, asking);
        let Some(RunEvent::ApprovalRequested(approval)) = events.last() else {
            panic!("no approval in {events:?}");
        };
        assert_eq!(approval.always, Some(AlwaysAllow::AcceptEdits));
        assert_eq!(
            reply_of(tracker.answer(WRITE_REQUEST, ApprovalAnswer::AllowAlways)),
            Some(Reply::Answer {
                request_id: WRITE_REQUEST.into(),
                answer: Ok(json!({
                    "behavior": "allow",
                    "updatedInput": {"file_path": "<project>\\hello.txt", "content": "hi"},
                    "updatedPermissions":
                        [{"type": "setMode", "mode": "acceptEdits", "destination": "session"}],
                    "decisionClassification": "user_permanent",
                })),
            })
        );
    }

    #[test]
    fn always_allowing_a_command_sends_claudes_rule_back_where_claude_keeps_it() {
        let mut tracker = Tracker::default();
        let (events, _) = track(&mut tracker, &outs(VERSION, "plan-mode", 0));
        let bash = events
            .iter()
            .find_map(|e| match e {
                RunEvent::ApprovalRequested(approval) if approval.tool == "Bash" => Some(approval),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            bash.always,
            Some(AlwaysAllow::Rules {
                label: "cargo test".into()
            })
        );
        let answering = Tracker {
            pending: HashMap::from([(
                bash.request_id.clone(),
                Held {
                    input: json!({"command": "cargo test"}),
                    questions: false,
                    suggestions: Some(json!([{"type": "addRules",
                        "rules": [{"toolName": "Bash", "ruleContent": "cargo test *"}],
                        "behavior": "allow", "destination": "localSettings"}])),
                },
            )]),
            ..Tracker::default()
        }
        .answer(&bash.request_id, ApprovalAnswer::AllowAlways);
        let Some(Reply::Answer {
            answer: Ok(answer), ..
        }) = reply_of(answering)
        else {
            panic!("not answered");
        };
        assert_eq!(
            answer["updatedPermissions"],
            json!([{"type": "addRules",
                "rules": [{"toolName": "Bash", "ruleContent": "cargo test *"}],
                "behavior": "allow", "destination": "localSettings"}])
        );
    }

    #[test]
    fn always_allow_is_offered_only_for_what_claude_suggests_and_lets_it_keep() {
        let asked = |extra: Value| {
            let mut request = json!({"subtype": "can_use_tool", "tool_name": "Bash",
                "input": {"command": "rm -rf build"}, "tool_use_id": "t1"});
            if let (Some(request), Some(extra)) = (request.as_object_mut(), extra.as_object()) {
                request.extend(extra.clone());
            }
            let line = json!({"type": "control_request", "request_id": "r1", "request": request});
            let (events, _) = track(
                &mut Tracker::default(),
                &[message::decode(&line.to_string())],
            );
            match events.as_slice() {
                [RunEvent::ApprovalRequested(approval)] => approval.always.clone(),
                other => panic!("{other:?}"),
            }
        };
        let rule = json!([{"type": "addRules", "rules": [{"toolName": "Bash",
            "ruleContent": "rm:*"}], "behavior": "allow", "destination": "localSettings"}]);
        assert_eq!(
            asked(json!({"permission_suggestions": rule})),
            Some(AlwaysAllow::Rules { label: "rm".into() })
        );
        // Nothing suggested, or Claude says not to offer it.
        assert_eq!(asked(json!({})), None);
        assert_eq!(asked(json!({"permission_suggestions": []})), None);
        for flag in [
            json!({"suppress_always_allow_rule": true}),
            json!({"auto_mode_unchecked": true}),
            json!({"matched_ask_rule": {"source": "userSettings", "tool_name": "Bash"}}),
        ] {
            let mut extra = flag.clone();
            extra["permission_suggestions"] = rule.clone();
            assert_eq!(asked(extra), None, "{flag}");
        }
        // Suggestions oneiric cannot word as one grant are not offered.
        for suggestions in [
            json!([{"type": "addDirectories", "directories": ["C:\\elsewhere"],
                "destination": "session"}]),
            json!([{"type": "setMode", "mode": "acceptEdits", "destination": "localSettings"}]),
            json!([{"type": "setMode", "mode": "bypassPermissions", "destination": "session"}]),
            json!([{"type": "addRules", "rules": [{"toolName": "Bash"}], "behavior": "deny",
                "destination": "localSettings"}]),
            json!([{"type": "setMode", "mode": "acceptEdits", "destination": "session"},
                {"type": "addRules", "rules": [{"toolName": "Read"}], "behavior": "allow",
                "destination": "session"}]),
            // A rule kept anywhere but the folder's own settings: the
            // session alone, or files the settings window does not list.
            json!([{"type": "addRules", "rules": [{"toolName": "Bash", "ruleContent": "ls:*"}],
                "behavior": "allow", "destination": "session"}]),
            json!([{"type": "addRules", "rules": [{"toolName": "Bash", "ruleContent": "ls:*"}],
                "behavior": "allow", "destination": "userSettings"}]),
            json!([{"type": "addRules", "rules": [{"toolName": "Bash", "ruleContent": "ls:*"}],
                "behavior": "allow", "destination": "projectSettings"}]),
        ] {
            assert_eq!(
                asked(json!({"permission_suggestions": suggestions})),
                None,
                "{suggestions}"
            );
        }
    }

    #[test]
    fn a_rule_is_worded_as_what_it_covers() {
        let label = |rules: Value| rules_label(rules.as_array().unwrap());
        assert_eq!(
            label(json!([{"toolName": "Bash", "ruleContent": "npm test:*"}])),
            Some("npm test".into())
        );
        assert_eq!(
            label(json!([{"toolName": "Bash", "ruleContent": "cargo test *"}])),
            Some("cargo test".into())
        );
        assert_eq!(
            label(json!([{"toolName": "WebFetch", "ruleContent": "domain:docs.rs"}])),
            Some("docs.rs".into())
        );
        assert_eq!(
            label(json!([{"toolName": "WebSearch"}])),
            Some("WebSearch".into())
        );
        assert_eq!(
            label(json!([{"toolName": "Read", "ruleContent": "//c/src/**"}])),
            Some("//c/src".into())
        );
        assert_eq!(
            label(json!([
                {"toolName": "Bash", "ruleContent": "git add:*"},
                {"toolName": "Bash", "ruleContent": "git commit:*"},
                {"toolName": "Bash", "ruleContent": "git add *"},
            ])),
            Some("git add, git commit".into())
        );
        assert_eq!(label(json!([])), None);
        assert_eq!(label(json!([{"ruleContent": "x"}])), None);
    }

    #[test]
    fn a_commands_approval_shows_the_command_and_what_claude_says_it_does() {
        let (events, _) = track(&mut Tracker::default(), &outs(VERSION, "plan-mode", 0));
        let bash = events
            .iter()
            .find_map(|e| match e {
                RunEvent::ApprovalRequested(approval) if approval.tool == "Bash" => Some(approval),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            bash.subject,
            "cd \"<project>\" && cargo test 2>&1 | tail -n 30"
        );
        assert_eq!(
            bash.description.as_deref(),
            Some("Run cargo test in project directory")
        );
    }

    #[test]
    fn a_tool_without_a_known_subject_shows_its_input() {
        assert_eq!(subject_of(&json!({"command": "ls"})), "ls");
        assert_eq!(
            subject_of(&json!({"url": "https://example.com"})),
            "https://example.com"
        );
        assert_eq!(subject_of(&json!({"a": 1})), r#"{"a":1}"#);
        // An empty field says nothing: the input instead (one key, so the
        // order of keys does not depend on serde_json's features).
        assert_eq!(subject_of(&json!({"command": ""})), r#"{"command":""}"#);
    }

    /// The request a recording's host answered, and its answer as the
    /// host wrote it.
    fn host_answer(steps: &[Step], tool: &str) -> (String, Value) {
        let request_id = steps
            .iter()
            .find_map(|step| match step {
                Step::Out(line) => serde_json::from_str::<Value>(line).ok().filter(|line| {
                    line["request"]["subtype"] == "can_use_tool"
                        && line["request"]["tool_name"] == tool
                }),
                _ => None,
            })
            .and_then(|line| line["request_id"].as_str().map(str::to_owned))
            .unwrap();
        let answer = steps
            .iter()
            .find_map(|step| match step {
                Step::In(line) if line["response"]["request_id"] == request_id.as_str() => {
                    Some(line["response"]["response"].clone())
                }
                _ => None,
            })
            .unwrap();
        (request_id, answer)
    }

    /// Claude's questions are held, not declined, and the answer goes
    /// back as the recording's host wrote it: the questions with
    /// `answers`, keyed by each question's text.
    #[test]
    fn a_question_is_held_and_answered_with_its_answers() {
        let messages = outs(VERSION, "ask-user-question", 0);
        let (asking, _) = split_at_approval(&messages);
        let mut tracker = Tracker::default();
        let (events, replies) = track(&mut tracker, asking);
        assert_eq!(replies, []);
        let Some(RunEvent::ApprovalRequested(asked)) = events.last() else {
            panic!("no request: {events:?}");
        };
        assert_eq!(asked.subject, "Which language do you prefer?");
        assert_eq!(
            asked.tool_call.as_deref(),
            Some("toolu_000000000000000000000002")
        );
        let AskKind::Questions(questions) = &asked.kind else {
            panic!("not questions: {asked:?}");
        };
        assert_eq!(questions.len(), 1);
        assert_eq!(questions[0].header, "Language");
        assert!(!questions[0].multi_select);
        assert_eq!(
            questions[0]
                .options
                .iter()
                .map(|option| option.label.as_str())
                .collect::<Vec<_>>(),
            ["Rust", "Go"]
        );
        let (request_id, wanted) = host_answer(
            &replay::load(VERSION, "ask-user-question", 0),
            "AskUserQuestion",
        );
        let answer = ApprovalAnswer::Answer(vec![GivenAnswer {
            chosen: vec!["Rust".into()],
            other: None,
        }]);
        assert_eq!(
            reply_of(tracker.answer(&request_id, answer)),
            Some(Reply::Answer {
                request_id,
                answer: Ok(wanted),
            })
        );
    }

    /// Several choices join with ", " (quoting one that holds ", "); one
    /// choice keeps what was typed as its note; typed words alone are the
    /// answer; a skipped question reads [`NO_PREFERENCE`].
    #[test]
    fn answers_are_worded_as_the_agent_sdk_sends_them() {
        let question = |text: &str, multi: bool| json!({"question": text, "header": "h", "options": [], "multiSelect": multi});
        let input = json!({"questions": [
            question("Which routes?", true),
            question("Where?", false),
            question("Why?", false),
            question("When?", false),
        ]});
        let given = |chosen: &[&str], other: Option<&str>| GivenAnswer {
            chosen: chosen.iter().map(|c| (*c).to_owned()).collect(),
            other: other.map(str::to_owned),
        };
        let out = answered(
            input,
            &[
                given(&["/a", "b, c"], Some("also /d")),
                given(&["Redis"], Some("cluster mode")),
                given(&[], Some("speed")),
                given(&[], Some("  ")),
            ],
        );
        assert_eq!(
            out["answers"],
            json!({
                "Which routes?": "/a, \"b, c\", also /d",
                "Where?": "Redis",
                "Why?": "speed",
                "When?": NO_PREFERENCE,
            })
        );
        assert_eq!(
            out["annotations"],
            json!({"Where?": {"notes": "cluster mode"}})
        );
    }

    /// A plan is held; sent back with words, claude is told them and plans
    /// on; without, the deny stops the turn (`interrupt`) and it ends
    /// interrupted; declined questions say so.
    #[test]
    fn a_plan_is_held_and_sent_back_with_or_without_words() {
        let messages = outs(VERSION, "plan-mode", 0);
        let at = messages
            .iter()
            .position(|m| matches!(m, Message::ControlRequest(r) if r.raw["request"]["tool_name"] == "ExitPlanMode"))
            .unwrap();
        let mut tracker = Tracker::default();
        let (events, replies) = track(&mut tracker, &messages[..=at]);
        assert_eq!(replies, []);
        let Some(RunEvent::ApprovalRequested(asked)) = events.last() else {
            panic!("no request: {events:?}");
        };
        let AskKind::Plan(plan) = &asked.kind else {
            panic!("not a plan: {asked:?}");
        };
        assert!(plan.starts_with("Add `pub fn add(a: i32, b: i32) -> i32"));
        let id = asked.request_id.clone();
        let held = || {
            let mut copy = Tracker::default();
            track(&mut copy, &messages[..=at]);
            copy
        };
        let mut back = held();
        assert_eq!(
            reply_of(back.answer(&id, ApprovalAnswer::KeepPlanning(Some("No Redis.".into())))),
            Some(Reply::Answer {
                request_id: id.clone(),
                answer: Ok(
                    json!({"behavior": "deny", "message": "The user kept planning and said:\nNo Redis."})
                ),
            })
        );
        assert!(!back.interrupted);
        let mut stop = held();
        let answering = stop
            .answer(&id, ApprovalAnswer::KeepPlanning(None))
            .unwrap();
        assert_eq!(
            answering.reply,
            Reply::Answer {
                request_id: id.clone(),
                answer: Ok(
                    json!({"behavior": "deny", "message": KEEP_PLANNING, "interrupt": true})
                ),
            }
        );
        assert!(stop.interrupted);
        let approve = held().answer(
            &id,
            ApprovalAnswer::ApprovePlan(PermissionMode::AcceptEdits),
        );
        assert_eq!(
            approve.unwrap().then_mode,
            Some(PermissionMode::AcceptEdits)
        );
        // Questions declined as a whole.
        let messages = outs(VERSION, "ask-user-question", 0);
        let (asking, _) = split_at_approval(&messages);
        let mut questions = Tracker::default();
        track(&mut questions, asking);
        let (request_id, _) = host_answer(
            &replay::load(VERSION, "ask-user-question", 0),
            "AskUserQuestion",
        );
        assert_eq!(
            reply_of(questions.answer(&request_id, ApprovalAnswer::Deny)),
            Some(Reply::Answer {
                request_id,
                answer: Ok(json!({"behavior": "deny", "message": QUESTIONS_DECLINED})),
            })
        );
    }

    /// Anything else that needs the user's input is declined at once.
    #[test]
    fn another_request_that_needs_the_user_is_declined_at_once() {
        let line = json!({"type": "control_request", "request_id": "r1", "request": {
            "subtype": "can_use_tool", "tool_name": "SomethingNew", "input": {},
            "requires_user_interaction": true}});
        let (events, replies) = track(
            &mut Tracker::default(),
            &[message::decode(&line.to_string())],
        );
        assert!(matches!(
            &replies[..],
            [Reply::Answer { answer: Ok(answer), .. }]
                if *answer == json!({"behavior": "deny", "message": QUESTIONS_NOT_BUILT})
        ));
        assert_eq!(
            events,
            [RunEvent::ToolDenied {
                tool: "SomethingNew".into(),
                reason: QUESTIONS_NOT_BUILT.into(),
            }]
        );
    }

    #[test]
    fn a_withdrawn_request_is_reported_once_and_no_longer_answered() {
        let mut tracker = Tracker::default();
        let lines = [
            json!({"type": "system", "subtype": "session_state_changed", "state": "running"}),
            json!({"type": "control_request", "request_id": "r1", "request": {
                "subtype": "can_use_tool", "tool_name": "Bash",
                "input": {"command": "rm -rf build"}, "tool_use_id": "t1"}}),
            json!({"type": "control_cancel_request", "request_id": "r1"}),
            json!({"type": "control_cancel_request", "request_id": "r1"}),
        ];
        let messages: Vec<_> = lines
            .iter()
            .map(|l| message::decode(&l.to_string()))
            .collect();
        let (events, _) = track(&mut tracker, &messages);
        let withdrawn: Vec<_> = events
            .iter()
            .filter(|e| matches!(e, RunEvent::ApprovalWithdrawn { .. }))
            .collect();
        assert_eq!(
            withdrawn,
            [&RunEvent::ApprovalWithdrawn {
                request_id: "r1".into()
            }]
        );
        assert_eq!(tracker.answer("r1", ApprovalAnswer::Allow), None);
    }

    #[test]
    fn requests_still_held_when_the_turn_ends_are_dropped() {
        let mut tracker = Tracker::default();
        let (events, _) = track(&mut tracker, &outs(VERSION, "tool-allowed", 0));
        assert!(!ended(&events).is_empty());
        assert_eq!(tracker.answer(WRITE_REQUEST, ApprovalAnswer::Allow), None);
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

    /// It asks with the turn's `result` in and no idle since: the turn
    /// still runs, so the request is held for an answer.
    #[test]
    fn a_background_subagent_that_asks_after_the_result_asks_during_the_turn() {
        let messages = outs(VERSION, "subagent-approval-background", 0);
        let (asking, rest) = split_at_approval(&messages);
        assert!(asking.iter().any(|m| matches!(m, Message::Result(_))));
        let mut tracker = Tracker::default();
        let (events, replies) = track(&mut tracker, asking);
        assert_eq!(replies, []);
        let Some(RunEvent::ApprovalRequested(approval)) = events.last() else {
            panic!("no approval in {events:?}");
        };
        assert_eq!(
            approval.asked_by.as_ref().map(|asker| &asker.agent_id[..]),
            Some("00000000000000002")
        );
        assert!(tracker.in_turn());
        assert!(ended(&events).is_empty());
        let request_id = approval.request_id.clone();
        assert!(tracker.answer(&request_id, ApprovalAnswer::Allow).is_some());
        let (events, _) = track(&mut tracker, rest);
        assert_eq!(ended(&events).len(), 1);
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
    fn a_model_is_passed_and_only_bypass_adds_its_launch_flag() {
        let with = |model: Option<&str>, permission_mode| RunOptions {
            model: model.map(str::to_owned),
            permission_mode,
            ..RunOptions::default()
        };
        let args = |options: RunOptions| -> Vec<String> {
            options
                .args()
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect()
        };
        let flag = "--allow-dangerously-skip-permissions";
        let opus = args(with(Some("opus"), PermissionMode::Default));
        let at = opus.iter().position(|a| a == "--model").unwrap();
        assert_eq!(opus[at + 1], "opus");
        assert!(!opus.contains(&flag.to_owned()));
        for mode in [
            PermissionMode::Default,
            PermissionMode::AcceptEdits,
            PermissionMode::Plan,
            PermissionMode::Auto,
            PermissionMode::DontAsk,
        ] {
            let args = args(with(None, mode));
            assert!(!args.contains(&flag.to_owned()), "{mode:?}");
            assert!(!args.contains(&"--model".to_owned()), "{mode:?}");
        }
        let bypass = args(with(None, PermissionMode::BypassPermissions));
        assert_eq!(bypass.iter().filter(|a| *a == flag).count(), 1);
    }

    /// The run sets the mode the options name, and nothing else: one
    /// `claude` refuses fails the start, with no fallback.
    #[tokio::test]
    async fn a_run_sets_the_mode_it_is_given() {
        for mode in [
            PermissionMode::AcceptEdits,
            PermissionMode::BypassPermissions,
        ] {
            let (session_end, mut claude) = crate::transport::Transport::pair();
            let fake = async move {
                let mut asked = Vec::new();
                for _ in 0..2 {
                    let line: Value =
                        serde_json::from_str(&claude.incoming.recv().await.unwrap()).unwrap();
                    asked.push(line["request"].clone());
                    let id = line["request_id"].clone();
                    let response = json!({"subtype": "success", "request_id": id, "response": {}});
                    claude
                        .outgoing
                        .send(json!({"type": "control_response", "response": response}).to_string())
                        .unwrap();
                }
                (asked, claude)
            };
            let (started, (asked, _claude)) =
                tokio::join!(Run::begin(Session::over(session_end), mode), fake);
            assert!(started.is_ok());
            assert_eq!(
                asked[1],
                json!({"subtype": "set_permission_mode", "mode": mode.as_str()})
            );
        }
    }

    #[test]
    fn a_run_asks_for_partial_messages_approvals_over_stdio_one_settings_object_and_its_session() {
        let mut settings = Map::new();
        settings.insert("autoContinueAtUsageLimit".into(), json!(true));
        let options = RunOptions {
            cwd: None,
            resume: Some("s-1".into()),
            settings,
            ..RunOptions::default()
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

    #[test]
    fn auto_resume_and_auto_compact_go_in_the_one_settings_object() {
        let mut settings = Map::new();
        settings.insert("other".into(), json!(1));
        let options = RunOptions {
            settings,
            auto_resume: Some(false),
            auto_compact: Some(true),
            ..RunOptions::default()
        };
        let args: Vec<String> = options
            .args()
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args.iter().filter(|a| *a == "--settings").count(), 1);
        let at = args.iter().position(|a| a == "--settings").unwrap();
        let given: Value = serde_json::from_str(&args[at + 1]).unwrap();
        assert_eq!(
            given,
            json!({"other": 1, "autoContinueAtUsageLimit": false, "autoCompactEnabled": true})
        );
    }

    #[test]
    fn only_a_run_resuming_an_interrupted_turn_sets_claudes_variable_for_it() {
        assert_eq!(RunOptions::default().env(), []);
        let with_variables = RunOptions {
            variables: [("EDITOR", "vi"), ("disable_autoupdater", "0")]
                .map(|(name, value)| (name.to_owned(), value.to_owned()))
                .into(),
            ..RunOptions::default()
        };
        assert_eq!(with_variables.env(), [("EDITOR".into(), "vi".into())]);
        let resuming = RunOptions {
            resume: Some("s".into()),
            resume_interrupted_turn: true,
            ..RunOptions::default()
        };
        assert_eq!(
            resuming.env(),
            [(
                OsString::from("CLAUDE_CODE_RESUME_INTERRUPTED_TURN"),
                OsString::from("1")
            )]
        );
    }

    /// A turn reopened after the daemon stopped while it waited for a
    /// usage limit was waiting before it began: its first reply ends the
    /// wait.
    #[test]
    fn a_reopened_turn_that_was_waiting_ends_its_wait_at_its_first_reply() {
        let mut tracker = Tracker::default();
        tracker.resuming_wait();
        let (events, _) = track(&mut tracker, &outs("synthetic", "usage-limit-resume", 1));
        let kinds: Vec<_> = events
            .iter()
            .filter(|e| !matches!(e, RunEvent::SessionStarted { .. }))
            .collect();
        assert!(
            matches!(
                &kinds[..],
                [
                    RunEvent::TurnStarted,
                    RunEvent::UsageLimitCleared,
                    RunEvent::TurnEnded(TurnEnd {
                        outcome: Outcome::Completed,
                        ..
                    }),
                    RunEvent::Idle,
                ]
            ),
            "{events:?}"
        );
    }

    /// `lines` as `claude`'s messages.
    fn decoded(lines: &[Value]) -> Vec<Message> {
        lines
            .iter()
            .map(|l| message::decode(&l.to_string()))
            .collect()
    }

    fn waiting_lines() -> [Value; 2] {
        [
            json!({"type": "system", "subtype": "session_state_changed", "state": "running"}),
            json!({"type": "system", "subtype": "api_retry", "attempt": 1, "error": "rate_limit",
                   "usage_limit": {"rate_limit_type": "five_hour", "resets_at": 100}}),
        ]
    }

    fn interrupted_lines() -> [Value; 2] {
        [
            json!({"type": "result", "subtype": "error_during_execution", "is_error": true}),
            json!({"type": "system", "subtype": "session_state_changed", "state": "idle"}),
        ]
    }

    #[test]
    fn a_wait_stopped_because_auto_resume_went_off_ends_usage_limited() {
        let mut tracker = Tracker::default();
        track(&mut tracker, &decoded(&waiting_lines()));
        assert!(tracker.waiting());
        assert!(tracker.stop_waiting());
        let (events, _) = track(&mut tracker, &decoded(&interrupted_lines()));
        assert_eq!(
            ended(&events)[0].outcome,
            Outcome::UsageLimited {
                resets_at: Some(100)
            }
        );
        // Nothing waits now: the next turn starts afresh.
        assert!(!tracker.waiting());
        assert!(!tracker.stop_waiting());
    }

    /// Answer the run's two start requests, then send `lines`; returns
    /// the fake's end, to read what the run writes next.
    async fn begun_with(lines: &[Value]) -> (Run, crate::transport::Transport) {
        let (session_end, mut claude) = crate::transport::Transport::pair();
        let fake = async move {
            for _ in 0..2 {
                let line: Value =
                    serde_json::from_str(&claude.incoming.recv().await.unwrap()).unwrap();
                let id = line["request_id"].clone();
                let response = json!({"subtype": "success", "request_id": id, "response": {}});
                claude
                    .outgoing
                    .send(json!({"type": "control_response", "response": response}).to_string())
                    .unwrap();
            }
            claude
        };
        let (run, claude) = tokio::join!(
            Run::begin(Session::over(session_end), PermissionMode::Default),
            fake
        );
        for line in lines {
            claude.outgoing.send(line.to_string()).unwrap();
        }
        (run.unwrap(), claude)
    }

    /// Answer the next request the run writes, and return it.
    async fn answer_next(claude: &mut crate::transport::Transport) -> Value {
        let line: Value = serde_json::from_str(&claude.incoming.recv().await.unwrap()).unwrap();
        let response =
            json!({"subtype": "success", "request_id": line["request_id"], "response": {}});
        claude
            .outgoing
            .send(json!({"type": "control_response", "response": response}).to_string())
            .unwrap();
        line["request"].clone()
    }

    #[tokio::test]
    async fn turning_auto_resume_off_while_waiting_tells_claude_and_stops_the_wait() {
        let (mut run, mut claude) = begun_with(&waiting_lines()).await;
        while !matches!(
            run.next_event().await,
            Some(RunEvent::WaitingForUsageLimit { .. })
        ) {}
        let (set, asked) = tokio::join!(run.set_auto_resume(false), async {
            let apply = answer_next(&mut claude).await;
            let interrupt = answer_next(&mut claude).await;
            (apply, interrupt)
        });
        set.unwrap();
        assert_eq!(
            asked,
            (
                json!({"subtype": "apply_flag_settings",
                       "settings": {"autoContinueAtUsageLimit": false}}),
                json!({"subtype": "interrupt"})
            )
        );
        for line in interrupted_lines() {
            claude.outgoing.send(line.to_string()).unwrap();
        }
        let events = until_idle(&mut run).await;
        assert_eq!(
            ended(&events)[0].outcome,
            Outcome::UsageLimited {
                resets_at: Some(100)
            }
        );
    }

    #[tokio::test]
    async fn turning_auto_resume_on_only_tells_claude() {
        let (mut run, mut claude) = begun_with(&waiting_lines()).await;
        while !matches!(
            run.next_event().await,
            Some(RunEvent::WaitingForUsageLimit { .. })
        ) {}
        let (set, asked) = tokio::join!(run.set_auto_resume(true), answer_next(&mut claude));
        set.unwrap();
        assert_eq!(
            asked,
            json!({"subtype": "apply_flag_settings",
                   "settings": {"autoContinueAtUsageLimit": true}})
        );
        assert!(run.waiting_for_usage_limit());
        assert!(claude.incoming.try_recv().is_err());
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
        let mut run = Run::begin(Session::over(transport), PermissionMode::Default)
            .await
            .unwrap();
        run.send("Reply with exactly the word: hello", &[]).unwrap();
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

    /// The prompt a recording's host wrote.
    fn prompt_of(steps: &[Step]) -> String {
        steps
            .iter()
            .find_map(|step| match step {
                Step::In(line) if line["type"] == "user" => {
                    line["message"]["content"].as_str().map(str::to_owned)
                }
                _ => None,
            })
            .unwrap()
    }

    /// Run a recording that asks one approval, answering it with `answer`
    /// as soon as it is asked; the events until idle.
    async fn answering(steps: Vec<Step>, answer: ApprovalAnswer) -> (Vec<RunEvent>, Report) {
        let prompt = prompt_of(&steps);
        let (transport, player) = replay::play(steps);
        let mut run = Run::begin(Session::over(transport), PermissionMode::Default)
            .await
            .unwrap();
        run.send(&prompt, &[]).unwrap();
        let mut events = Vec::new();
        while let Some(event) = run.next_event().await {
            if let RunEvent::ApprovalRequested(approval) = &event {
                assert!(
                    run.answer(&approval.request_id, answer.clone())
                        .await
                        .unwrap()
                );
            }
            let idle = event == RunEvent::Idle;
            events.push(event);
            if idle {
                break;
            }
        }
        run.shutdown().await;
        (events, player.await.unwrap())
    }

    #[tokio::test]
    async fn a_run_writes_an_allowed_approval_as_claude_expects_it() {
        let steps = with_permission_mode(replay::load(VERSION, "tool-allowed", 0));
        let (events, report) = answering(steps, ApprovalAnswer::Allow).await;
        assert_eq!(ended(&events)[0].reply.as_deref(), Some("done"));
        assert_eq!(report.mismatch, None);
        assert_eq!(report.unreached, 0);
    }

    #[tokio::test]
    async fn a_run_writes_a_denied_approval_as_claude_expects_it() {
        let mut steps = with_permission_mode(replay::load(VERSION, "tool-denied", 0));
        // The recorder declined with words of its own.
        for step in &mut steps {
            if let Step::In(line) = step
                && line["response"]["response"]["behavior"] == "deny"
            {
                line["response"]["response"]["message"] = json!(DENIED_MESSAGE);
            }
        }
        let (events, report) = answering(steps, ApprovalAnswer::Deny).await;
        assert_eq!(ended(&events)[0].reply.as_deref(), Some("denied"));
        assert_eq!(report.mismatch, None);
        assert_eq!(report.unreached, 0);
    }

    #[tokio::test]
    async fn a_run_writes_its_answers_to_claudes_questions_as_claude_expects_them() {
        let steps = with_permission_mode(replay::load(VERSION, "ask-user-question", 0));
        let answer = ApprovalAnswer::Answer(vec![GivenAnswer {
            chosen: vec!["Rust".into()],
            other: None,
        }]);
        let (events, report) = answering(steps, answer).await;
        assert_eq!(ended(&events)[0].reply.as_deref(), Some("Rust"));
        assert_eq!(report.mismatch, None);
        assert_eq!(report.unreached, 0);
    }

    /// Accepting a plan allows it, then sets the mode it leaves plan mode
    /// in, as the recording's host did; claude goes on in that mode.
    #[tokio::test]
    async fn a_run_leaves_plan_mode_in_the_mode_the_plan_was_accepted_in() {
        let steps = replay::load(VERSION, "plan-mode", 0);
        let prompt = prompt_of(&steps);
        let (transport, player) = replay::play(steps);
        let mut run = Run::begin(Session::over(transport), PermissionMode::Plan)
            .await
            .unwrap();
        run.send(&prompt, &[]).unwrap();
        let mut events = Vec::new();
        while let Some(event) = run.next_event().await {
            if let RunEvent::ApprovalRequested(approval) = &event {
                let answer = match approval.kind {
                    AskKind::Plan(_) => ApprovalAnswer::ApprovePlan(PermissionMode::AcceptEdits),
                    _ => ApprovalAnswer::Allow,
                };
                assert!(run.answer(&approval.request_id, answer).await.unwrap());
            }
            let idle = event == RunEvent::Idle;
            events.push(event);
            if idle {
                break;
            }
        }
        run.shutdown().await;
        let report = player.await.unwrap();
        assert_eq!(ended(&events)[0].outcome, Outcome::Completed);
        assert_eq!(report.mismatch, None);
        assert_eq!(report.unreached, 0);
    }

    #[tokio::test]
    async fn a_run_interrupts_its_turn() {
        let (transport, _player) = replay::play_leniently(replay::load(VERSION, "interrupt", 0));
        let mut run = Run::begin(Session::over(transport), PermissionMode::Default)
            .await
            .unwrap();
        run.send(
            "Run this exact Bash command and nothing else: sleep 60",
            &[],
        )
        .unwrap();
        // Until claude reports the tool running.
        while run.next_event().await != Some(RunEvent::TurnStarted) {}
        run.interrupt().await.unwrap();
        let events = until_idle(&mut run).await;
        assert_eq!(ended(&events)[0].outcome, Outcome::Interrupted);
        run.shutdown().await;
    }

    /// Run a recording that stops a task, stopping `task` once `when` says
    /// so, as its host did; how `claude` answered, the events until idle,
    /// and what the run wrote.
    async fn stopping(
        name: &str,
        task: &str,
        when: fn(&RunEvent) -> bool,
    ) -> (Result<(), ControlError>, Vec<RunEvent>, Vec<Value>) {
        let (transport, player) = replay::play_leniently(replay::load(VERSION, name, 0));
        let mut run = Run::begin(Session::over(transport), PermissionMode::Default)
            .await
            .unwrap();
        run.send("go", &[]).unwrap();
        let mut events = Vec::new();
        while let Some(event) = run.next_event().await {
            let now = when(&event);
            events.push(event);
            if now {
                break;
            }
        }
        let stopped = run.stop_task(task).await;
        events.extend(until_idle(&mut run).await);
        run.shutdown().await;
        (stopped, events, player.await.unwrap())
    }

    fn starts_a_task(event: &RunEvent) -> bool {
        matches!(event, RunEvent::Transcript(piece)
            if matches!(piece.kind, PieceKind::TaskStarted { .. }))
    }

    /// How the tasks in `events` ended, and where.
    fn task_ends(events: &[RunEvent]) -> Vec<(usize, TaskOutcome)> {
        events
            .iter()
            .enumerate()
            .filter_map(|(at, event)| match event {
                RunEvent::Transcript(piece) => match &piece.kind {
                    PieceKind::TaskEnded { status, .. } => Some((at, *status)),
                    _ => None,
                },
                _ => None,
            })
            .collect()
    }

    /// Any task stops alone, and its turn completes as it would have. A
    /// background subagent stopped after the turn's `result` has `claude`
    /// go on by itself ("noted") before it reports idle, so that is still
    /// the same turn.
    #[tokio::test]
    async fn a_run_stops_one_task_and_its_turn_goes_on() {
        for (name, task, reply) in [
            ("stop-subagent", "00000000000000002", "done\n\nThe"),
            ("stop-subagent-idle", "00000000000000002", "noted"),
            (
                "stop-subagent-foreground",
                "00000000000000002",
                "The subagent",
            ),
            ("stop-subagent-asking", "00000000000000002", "noted"),
            ("stop-background-command", "by1css0cc", "noted"),
        ] {
            let when = if name == "stop-subagent-asking" {
                |event: &RunEvent| matches!(event, RunEvent::ApprovalRequested(_))
            } else {
                starts_a_task
            };
            let (stopped, events, written) = stopping(name, task, when).await;
            assert_eq!(stopped, Ok(()), "{name}");
            let asked: Vec<_> = written
                .iter()
                .filter(|line| line["request"]["subtype"] == "stop_task")
                .map(|line| line["request"].clone())
                .collect();
            assert_eq!(
                asked,
                [json!({"subtype": "stop_task", "task_id": task})],
                "{name}"
            );
            let task_ends = task_ends(&events);
            let [(task_end, TaskOutcome::Stopped)] = task_ends[..] else {
                panic!("{name}: {task_ends:?}")
            };
            let ends = ended(&events);
            assert_eq!(ends.len(), 1, "{name}");
            assert_eq!(ends[0].outcome, Outcome::Completed, "{name}");
            let said = ends[0].reply.as_deref().unwrap();
            assert!(said.starts_with(reply), "{name}: {said}");
            // What it waited for is withdrawn before it ends.
            let withdrawn: Vec<_> = events
                .iter()
                .enumerate()
                .filter(|(_, event)| matches!(event, RunEvent::ApprovalWithdrawn { .. }))
                .map(|(at, _)| at < task_end)
                .collect();
            let expected: &[bool] = if name == "stop-subagent-asking" {
                &[true]
            } else {
                &[]
            };
            assert_eq!(withdrawn, expected, "{name}");
        }
    }

    /// Refused while its subagent waits for an approval, the task still
    /// waits for the answer and ends as it would have.
    #[tokio::test]
    async fn a_task_claude_refuses_to_stop_goes_on() {
        let steps = replay::load(VERSION, "subagent-approval-background", 0);
        let (transport, _player) = replay::play_leniently(steps);
        let mut run = Run::begin(Session::over(transport), PermissionMode::Default)
            .await
            .unwrap();
        run.send("go", &[]).unwrap();
        let asked = loop {
            if let RunEvent::ApprovalRequested(approval) = run.next_event().await.unwrap() {
                break approval;
            }
        };
        let stopped = run.stop_task("00000000000000002").await;
        assert!(
            matches!(&stopped, Err(ControlError::Refused { subtype, .. }) if subtype == "stop_task"),
            "{stopped:?}"
        );
        let answered = run.answer(&asked.request_id, ApprovalAnswer::Allow).await;
        assert_eq!(answered, Ok(true));
        let events = until_idle(&mut run).await;
        let ends: Vec<_> = task_ends(&events).iter().map(|(_, how)| *how).collect();
        assert_eq!(ends, [TaskOutcome::Completed]);
        run.shutdown().await;
    }

    #[tokio::test]
    async fn a_resumed_run_goes_on_in_the_same_session() {
        let (transport, player) = replay::play_leniently(replay::load(VERSION, "resume", 1));
        let mut run = Run::begin(Session::over(transport), PermissionMode::Default)
            .await
            .unwrap();
        run.send("What was the code word? Reply with only the word.", &[])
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
        let (started, _claude) = tokio::join!(
            Run::begin(Session::over(session_end), PermissionMode::Default),
            fake
        );
        assert!(matches!(
            started,
            Err(StartError::Control {
                error: ControlError::Refused { .. },
                ..
            })
        ));
    }

    /// A mode `claude` refuses (`auto` where it is not offered) fails the
    /// start, saying what `claude` said; nothing is tried in its place.
    #[tokio::test]
    async fn a_mode_claude_refuses_fails_the_start_with_its_reason() {
        let (session_end, mut claude) = crate::transport::Transport::pair();
        let fake = async move {
            let mut asked = Vec::new();
            for _ in 0..2 {
                let line: Value =
                    serde_json::from_str(&claude.incoming.recv().await.unwrap()).unwrap();
                asked.push(line["request"].clone());
                let id = line["request_id"].clone();
                let response = if line["request"]["subtype"] == "initialize" {
                    json!({"subtype": "success", "request_id": id, "response": {}})
                } else {
                    json!({"subtype": "error", "request_id": id,
                           "error": "auto mode is not available for this account"})
                };
                claude
                    .outgoing
                    .send(json!({"type": "control_response", "response": response}).to_string())
                    .unwrap();
            }
            (asked, claude)
        };
        let (started, (asked, mut claude)) = tokio::join!(
            Run::begin(Session::over(session_end), PermissionMode::Auto),
            fake
        );
        let Err(err) = started else {
            panic!("the start went on");
        };
        assert!(
            err.to_string()
                .contains("auto mode is not available for this account"),
            "{err}"
        );
        assert_eq!(asked[1]["mode"], "auto");
        // Nothing more was asked: no other mode was tried.
        assert!(claude.incoming.try_recv().is_err());
    }

    /// The path comes from the settings as they are at each launch. Both
    /// paths here fail before anything is spawned.
    #[tokio::test]
    async fn users_claude_looks_where_the_settings_say_at_each_launch() {
        let dir = tempfile::tempdir().unwrap();
        let absent = dir.path().join("no-claude.exe");
        let wrapper = dir.path().join("claude.cmd");
        std::fs::write(&wrapper, "").unwrap();
        let (settings, config) = tokio::sync::watch::channel(crate::ClaudeConfig {
            path: Some(absent),
            ..crate::ClaudeConfig::default()
        });
        let launcher = UsersClaude::new(config);
        let options = || RunOptions {
            cwd: Some(dir.path().to_owned()),
            ..RunOptions::default()
        };
        let err = launcher.launch(options()).await.unwrap_err();
        assert!(
            matches!(err, StartError::Find(FindError::NotInstalled)),
            "{err:?}"
        );
        settings
            .send(crate::ClaudeConfig {
                path: Some(wrapper.clone()),
                ..crate::ClaudeConfig::default()
            })
            .unwrap();
        let err = launcher.launch(options()).await.unwrap_err();
        assert!(
            matches!(err, StartError::Find(FindError::RefusedWrapper(ref path)) if *path == wrapper),
            "{err:?}"
        );
    }

    #[test]
    fn a_turns_end_says_which_model_answered_and_how_full_its_context_is() {
        let (events, _) = track(&mut Tracker::default(), &outs(VERSION, "subagent", 0));
        let end = ended(&events)[0];
        assert_eq!(end.model.as_deref(), Some("claude-haiku-5-5"));
        // The thread's own last request, not its subagent's.
        assert_eq!(
            end.usage.unwrap().context,
            Some(ContextUse {
                tokens: 2 + 528 + 19_268 + 3,
                window: 1_000_000,
            })
        );
    }

    #[test]
    fn a_message_with_images_is_its_text_then_each_image() {
        assert_eq!(content("hi", &[]), json!("hi"));
        let image = SentImage {
            media_type: "image/png".into(),
            data: "aGk=".into(),
        };
        let block = json!({"type": "image", "source": {
            "type": "base64", "media_type": "image/png", "data": "aGk=",
        }});
        assert_eq!(
            content("see", std::slice::from_ref(&image)),
            json!([{"type": "text", "text": "see"}, block])
        );
        assert_eq!(content(" ", &[image]), json!([block]));
    }

    #[test]
    fn effort_is_a_flag_only_when_the_thread_chose_one() {
        let args = |effort: Option<&str>| {
            RunOptions {
                effort: effort.map(str::to_owned),
                ..RunOptions::default()
            }
            .args()
        };
        assert!(!args(None).contains(&"--effort".into()));
        let args = args(Some("high"));
        let at = args.iter().position(|arg| arg == "--effort").unwrap();
        assert_eq!(args[at + 1], "high");
    }

    /// A run given oneiric's tool, playing recording `name`, up to its call
    /// for threads.
    async fn asked_for_threads(
        name: &str,
    ) -> (Run, ThreadsAsked, tokio::task::JoinHandle<Vec<Value>>) {
        let options = RunOptions {
            creates_threads: true,
            ..RunOptions::default()
        };
        let (transport, player) = replay::play_leniently(replay::load(VERSION, name, 0));
        let mut run = Run::begin_with(Session::over(transport), &options)
            .await
            .unwrap();
        run.send("go", &[]).unwrap();
        loop {
            if let RunEvent::ThreadsAsked(asked) = run.next_event().await.unwrap() {
                return (run, asked, player);
            }
        }
    }

    async fn turn_end(run: &mut Run) -> TurnEnd {
        loop {
            if let RunEvent::TurnEnded(end) = run.next_event().await.unwrap() {
                return end;
            }
        }
    }

    /// What was answered to `request_id`'s call: its words, and whether it
    /// is an error.
    fn call_answer(written: &[Value], request_id: &str) -> (String, bool) {
        let line = written
            .iter()
            .find(|line| line["response"]["request_id"] == request_id)
            .unwrap();
        let result = &line["response"]["response"]["mcp_response"]["result"];
        (
            result["content"][0]["text"].as_str().unwrap().to_owned(),
            result["isError"] == true,
        )
    }

    #[tokio::test]
    async fn claude_calls_for_threads_and_goes_on_once_they_are_there() {
        let (mut run, asked, player) = asked_for_threads("create-threads").await;
        assert_eq!(asked.threads.len(), 2);
        assert!(
            run.answer(&asked.request_id, ApprovalAnswer::Allow)
                .await
                .unwrap()
        );
        let end = turn_end(&mut run).await;
        assert_eq!(end.outcome, Outcome::Completed);
        assert_eq!(end.reply.as_deref(), Some("done"));
        // Answered once.
        assert!(
            !run.answer(&asked.request_id, ApprovalAnswer::Allow)
                .await
                .unwrap()
        );
        run.shutdown().await;
        let written = player.await.unwrap();
        let (said, is_error) = call_answer(&written, &asked.request_id);
        assert!(
            said.starts_with("Created 2 threads: \"Greeting\", \"Farewell\"."),
            "{said}"
        );
        assert!(!is_error);
        assert_eq!(written[0]["request"]["sdkMcpServers"], json!(["oneiric"]));
    }

    #[tokio::test]
    async fn claude_is_told_why_there_are_no_threads() {
        let (mut run, asked, player) = asked_for_threads("create-threads").await;
        assert!(
            run.refuse_threads(&asked.request_id, "no such project")
                .unwrap()
        );
        turn_end(&mut run).await;
        run.shutdown().await;
        let written = player.await.unwrap();
        assert_eq!(
            call_answer(&written, &asked.request_id),
            ("no such project".to_owned(), true)
        );

        let (mut run, asked, player) = asked_for_threads("create-threads").await;
        run.answer(&asked.request_id, ApprovalAnswer::Deny)
            .await
            .unwrap();
        turn_end(&mut run).await;
        run.shutdown().await;
        let written = player.await.unwrap();
        assert_eq!(
            call_answer(&written, &asked.request_id),
            (crate::THREADS_NOT_ALLOWED.to_owned(), true)
        );
    }

    /// A call `claude` gives up on, as its turn is interrupted or its
    /// subagent stopped, waits for nobody any more.
    #[tokio::test]
    async fn a_call_claude_gives_up_on_is_withdrawn() {
        for name in [
            "create-threads-interrupted",
            "create-threads-subagent-stopped",
        ] {
            let mut tracker = Tracker::default();
            let mut asked = None;
            let mut withdrawn = Vec::new();
            for message in outs(VERSION, name, 0) {
                if let Message::ControlRequest(request) = &message
                    && host::handshake(&request.raw["request"]["message"]).is_some()
                {
                    continue;
                }
                let (events, replies) = tracker.observe(&message);
                for event in events {
                    match event {
                        RunEvent::ThreadsAsked(call) => asked = Some(call.request_id),
                        RunEvent::ApprovalWithdrawn { request_id } => {
                            // The notice itself is answered.
                            assert_eq!(replies.len(), 1, "{name}");
                            withdrawn.push(request_id);
                        }
                        _ => {}
                    }
                }
            }
            let asked = asked.unwrap();
            assert_eq!(withdrawn, std::slice::from_ref(&asked), "{name}");
            let late = tracker.answer(&asked, ApprovalAnswer::Allow);
            assert_eq!(late, None, "{name}");
        }
    }

    /// A call its turn leaves behind is answered, so nothing waits for it.
    #[test]
    fn a_call_its_turn_leaves_is_refused() {
        let mut tracker = Tracker::default();
        let mut replies = Vec::new();
        for message in outs(VERSION, "create-threads", 0) {
            if let Message::ControlRequest(request) = &message
                && host::handshake(&request.raw["request"]["message"]).is_some()
            {
                continue;
            }
            replies.extend(tracker.observe(&message).1);
        }
        let [
            Reply::Answer {
                answer: Ok(answer), ..
            },
        ] = &replies[..]
        else {
            panic!("{replies:?}")
        };
        let result = &answer["mcp_response"]["result"];
        assert_eq!(result["isError"], true);
        assert_eq!(result["content"][0]["text"], TURN_OVER);
    }

    /// Only a run that may create threads is given the tool.
    #[test]
    fn the_tool_is_allowed_only_where_it_is_given() {
        let flag = OsString::from("--allowedTools");
        assert!(!RunOptions::default().args().contains(&flag));
        let args = RunOptions {
            creates_threads: true,
            ..RunOptions::default()
        }
        .args();
        let at = args.iter().position(|arg| *arg == flag).unwrap();
        assert_eq!(args[at + 1], crate::CREATE_THREADS);
        // It takes every value up to the next flag, so one must follow, or
        // nothing.
        let next = args.get(at + 2).and_then(|arg| arg.to_str());
        assert!(next.is_none_or(|next| next.starts_with("--")), "{args:?}");
    }
}
