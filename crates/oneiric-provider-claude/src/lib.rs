//! The Claude adapter's core (`docs/adr/0008-claude-provider.md`): find the
//! user's own `claude`, check that its version is one the adapter was
//! tested against, start it in a process tree of its own, and speak
//! stream-json and its control protocol over stdin and stdout.
//!
//! - [`Claude::find`] resolves `claude` (refusing `.cmd`/`.bat` launchers)
//!   and [`Claude::check_version`] gates it (older than the tested range:
//!   refused; newer: runs, with a warning).
//! - [`Session`] is one `claude` process: control requests matched to
//!   their answers by `request_id` with a timeout ([`Session::request`],
//!   [`Session::initialize`], [`Session::get_usage`]), every other line
//!   decoded tolerantly into a [`Message`] ([`Session::next_message`]),
//!   and a graceful [`Session::shutdown`].
//! - [`probe_usage`] asks for the plan's usage, start to finish;
//!   [`PlanUsage::from_usage`] works out what to show from the answer, and
//!   [`monitor_usage`] keeps it up to date for whoever follows it
//!   ([`ClaudeUsage`] is the real source).
//!
//! - [`check_claude`] checks how the user's `claude` is set up (where it
//!   is and how it was found, its version, the plan or platform it says it
//!   uses) and [`monitor_status`] keeps that up to date for whoever follows
//!   it. What starts a `claude` reads the daemon's settings for Claude
//!   ([`ClaudeConfig`]: the path to use) as they are at that moment.
//!
//! - [`Run`] is a thread's `claude` across turns: started in its working
//!   folder ([`RunOptions`], resuming its provider session), set to the
//!   supervised permission mode, taking user messages and turning what
//!   `claude` writes into [`RunEvent`]s, the adapter's canonical events.
//!   It holds each tool approval `claude` asks for, with the subagent
//!   that asks ([`Asker`]), until [`Run::answer`] gives the user's answer;
//!   it stops one task alone ([`Run::stop_task`]); and it reports what each turn shows: its
//!   finished pieces ([`TranscriptPiece`]) and what streams meanwhile
//!   ([`Streaming`]). A [`Launcher`] starts one: the user's own
//!   `claude` ([`UsersClaude`]), or, behind `test-support`, a fake that
//!   plays recordings (`testing::FakeClaude`). The daemon's executor
//!   (in `oneiric-server`, the one crate that may reach the engine) drives
//!   it.
//!
//! - [`CommandLister`] lists the commands and skills a folder's messages
//!   can start with ([`SlashCommand`]; ADR 0025), as `initialize` offers
//!   them ([`UsersClaudeCommands`]).
//!
//! - [`CommitDrafter`] drafts a commit message for a working folder's
//!   changes with a small model ([`DRAFT_MODEL`]) in one print-mode run of
//!   the user's own `claude` with no tools ([`UsersClaudeDrafter`]; ADR
//!   0016).
//!
//! Rules this crate keeps: it never reads Claude's credentials or config
//! files, never modifies the binary, and kills only the process tree it
//! started (ADR 0008).

mod asker;
mod binary;
mod commands;
mod config;
mod control;
mod draft;
mod host;
mod lenient;
mod message;
mod monitor;
mod probe;
#[cfg(any(test, feature = "test-support"))]
mod replay;
mod run;
mod session;
mod spawn;
mod status;
#[cfg(feature = "test-support")]
pub mod testing;
mod transcript;
mod transport;
mod usage;

pub use asker::Asker;
pub use binary::{
    Claude, FindError, FoundBy, NEWEST_TESTED, OLDEST_TESTED, VersionError, VersionStatus,
};
pub use commands::{
    CommandLister, CommandOrigin, CommandsError, Listing, SlashCommand, UsersClaudeCommands,
};
pub use config::{ClaudeConfig, ConfigFeed, PermissionMode, fixed_config};
pub use control::{
    Account, DEFAULT_MODEL, ExtraUsage, Initialized, ModelInfo, ModelScopedWindow, RateLimits,
    SessionTotals, Usage, UsageWindow,
};
pub use draft::{
    ChangesToDescribe, CommitDrafter, CommitMessage, DRAFT_MODEL, DRAFT_TIMEOUT, DraftError,
    Drafting, UsersClaudeDrafter,
};
pub use host::{CREATE_THREADS, NewThread, THREADS_NOT_ALLOWED, ThreadsAsked};
pub use message::{
    ApiRetry, Assistant, ControlRequest, ControlResponse, Message, RateLimitEvent, RateLimitInfo,
    RateLimitStatus, SessionState, SessionStateChanged, SystemInit, TurnResult, UnifiedWindow,
    UsageLimit, decode,
};
pub use monitor::{
    ClaudeUsage, MonitorOptions, REFRESH_INTERVAL, UsageFeed, UsageReport, UsageSource,
    monitor_usage,
};
pub use oneiric_process::Stopped;
pub use probe::{ProbeError, UsageProbe, probe_usage};
pub use run::{
    AUTO_COMPACT_SETTING, AUTO_CONTINUE_SETTING, AlwaysAllow, ApprovalAnswer, AskKind, AskedOption,
    AskedQuestion, ContextUse, DENIED_MESSAGE, GivenAnswer, KEEP_PLANNING, Launch, Launcher,
    NO_PREFERENCE, Outcome, QUESTIONS_DECLINED, QUESTIONS_NOT_BUILT, RESUME_INTERRUPTED_TURN, Run,
    RunEvent, RunOptions, SentImage, StartError, ToolApproval, TurnEnd, TurnUsage,
    USAGE_LIMIT_ERROR_PREFIXES, UsersClaude,
};
pub use semver::Version;
pub use session::{
    Closed, ControlError, DEFAULT_REQUEST_TIMEOUT, SHUTDOWN_GRACE, Session, SpawnError,
};
pub use spawn::{SessionOptions, hosted_session_env};
pub use status::{
    ClaudeChecker, ClaudeStatus, Program, SignIn, StatusFeed, StatusOptions, StatusReport,
    StatusSource, check_claude, monitor_status, platform_label,
};
pub use transcript::{
    Change, Hunk, OUTPUT_LIMIT, PieceKind, Streaming, TaskKind, TaskOutcome, TestCounts, ToolEnd,
    ToolKind, ToolOutcome, ToolUse, TranscriptPiece,
};
pub use usage::{PlanUsage, PlanWindow, WindowStatus};
