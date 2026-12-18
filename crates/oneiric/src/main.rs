//! `oneiric`: the desktop app.
//!
//! Connects to a running `oneiricd`, renders what it streams, sends the
//! commands the UI submits, and reconnects with resume when the connection
//! drops. For development use `just dev`, which runs `oneiric-dev`: the same
//! app plus the dev-only MCP control surface.
//!
//! Usage: `oneiric [--daemon ws://127.0.0.1:7878/ws] [--config-dir <dir>]`
//!
//! The config directory holds this app's preferences (see
//! `oneiric::preferences`); by default the per-user one for an installed
//! build and `.dev` for a development build.
//!
//! Release builds are Windows GUI-subsystem programs (no console window, as
//! Zed does); they log to a file instead (see `oneiric::logging`).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    oneiric::logging::init(oneiric::logging::DEFAULT_FILTER);
    let mut daemon = oneiric::DEFAULT_DAEMON.to_owned();
    let mut config_dir = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match (arg.as_str(), args.next()) {
            ("--daemon", Some(value)) => daemon = value,
            ("--config-dir", Some(value)) => config_dir = Some(value.into()),
            _ => {
                // A log record, not plain stderr: release builds have no console.
                tracing::error!(
                    "usage: oneiric [--daemon {}] [--config-dir <dir>]",
                    oneiric::DEFAULT_DAEMON
                );
                std::process::exit(2);
            }
        }
    }
    let config_dir = config_dir.unwrap_or_else(oneiric::preferences::default_config_dir);
    tracing::info!(daemon, config_dir = %config_dir.display(), "starting");
    if let Err(err) = oneiric::run(daemon, config_dir, |_, _, _| {}) {
        tracing::error!(error = &err as &dyn std::error::Error, "{err}");
        std::process::exit(1);
    }
}
