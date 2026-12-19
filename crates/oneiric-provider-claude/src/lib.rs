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
//! Turns (user messages, approvals, interrupts), the provider trait and its
//! canonical events, and the engine's executor come with the slice that
//! runs turns; nothing calls them yet.
//!
//! Rules this crate keeps: it never reads Claude's credentials or config
//! files, never modifies the binary, and kills only the process tree it
//! started (ADR 0008).

mod binary;
mod control;
mod lenient;
mod message;
mod monitor;
mod probe;
#[cfg(test)]
mod replay;
mod session;
mod spawn;
mod transport;
mod usage;

pub use binary::{Claude, FindError, NEWEST_TESTED, OLDEST_TESTED, VersionError, VersionStatus};
pub use control::{
    Account, ExtraUsage, Initialized, ModelScopedWindow, RateLimits, SessionTotals, Usage,
    UsageWindow,
};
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
pub use semver::Version;
pub use session::{ControlError, DEFAULT_REQUEST_TIMEOUT, SHUTDOWN_GRACE, Session, SpawnError};
pub use spawn::SessionOptions;
pub use usage::{PlanUsage, PlanWindow, WindowStatus};
