//! How the user set `claude` up for oneiric: the daemon's settings for
//! Claude, as the adapter uses them. The daemon keeps them current in a
//! `tokio::sync::watch` channel, so what starts a `claude` (a thread's run,
//! the usage probe, the status check) reads them as they are at that
//! moment.

use std::path::PathBuf;

use tokio::sync::watch;

/// The daemon's settings for Claude.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudeConfig {
    /// Where `claude` is, instead of looking for it on `PATH` and in
    /// `~/.local/bin` ([`crate::Claude::find`]).
    pub path: Option<PathBuf>,
    /// The model a thread's `claude` starts with (`--model`); `None`:
    /// `claude`'s own default.
    pub model: Option<String>,
    /// The permission mode a thread's `claude` is set to before its first
    /// turn.
    pub permission_mode: PermissionMode,
    /// Whether a turn a plan's usage limit stops waits for the reset and
    /// goes on (Claude's own `autoContinueAtUsageLimit`), for threads that
    /// follow the setting. On by default.
    pub auto_resume: bool,
    /// Whether a thread's conversation is summarized before its context is
    /// full (Claude's own `autoCompactEnabled`). On by default.
    pub auto_compact: bool,
}

impl Default for ClaudeConfig {
    fn default() -> Self {
        Self {
            path: None,
            model: None,
            permission_mode: PermissionMode::default(),
            auto_resume: true,
            auto_compact: true,
        }
    }
}

/// Claude's permission modes (ADR 0008), by the names `claude` takes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum PermissionMode {
    /// Supervised: edits, and commands `claude` does not treat as
    /// read-only, ask for approval.
    #[default]
    Default,
    AcceptEdits,
    Plan,
    Auto,
    DontAsk,
    /// Every tool call runs without asking. `claude` takes it only when
    /// started with [`PermissionMode::launch_flag`].
    BypassPermissions,
}

impl PermissionMode {
    /// What `set_permission_mode` takes.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::AcceptEdits => "acceptEdits",
            Self::Plan => "plan",
            Self::Auto => "auto",
            Self::DontAsk => "dontAsk",
            Self::BypassPermissions => "bypassPermissions",
        }
    }

    /// The flag `claude` must be started with to be set to this mode, if
    /// any: only bypass needs one (the Agent SDK's
    /// `allowDangerouslySkipPermissions`), and it is passed for nothing
    /// else.
    pub fn launch_flag(self) -> Option<&'static str> {
        match self {
            Self::BypassPermissions => Some("--allow-dangerously-skip-permissions"),
            _ => None,
        }
    }
}

/// The settings for Claude as they change.
pub type ConfigFeed = watch::Receiver<ClaudeConfig>;

/// Settings that never change from `config` (tests, and whatever has no
/// settings to follow).
pub fn fixed_config(config: ClaudeConfig) -> ConfigFeed {
    // The receiver keeps the value after the sender is gone; `changed`
    // then reports the channel closed, which followers treat as "no more
    // changes".
    watch::channel(config).1
}
