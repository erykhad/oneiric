//! How the user set `claude` up for oneiric: the daemon's settings for
//! Claude, as the adapter uses them. The daemon keeps them current in a
//! `tokio::sync::watch` channel, so what starts a `claude` (a thread's run,
//! the usage probe, the status check) reads them as they are at that
//! moment.

use std::path::PathBuf;

use tokio::sync::watch;

/// The daemon's settings for Claude.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClaudeConfig {
    /// Where `claude` is, instead of looking for it on `PATH` and in
    /// `~/.local/bin` ([`crate::Claude::find`]).
    pub path: Option<PathBuf>,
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
