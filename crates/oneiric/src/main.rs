//! `oneiric`: the desktop app.
//!
//! Connects to a running `oneiricd`, renders what it streams, sends the
//! commands the UI submits, and reconnects with resume when the connection
//! drops. For development use `just dev`, which runs `oneiric-dev`: the same
//! app plus the dev-only MCP control surface.
//!
//! Usage: `oneiric [--daemon ws://127.0.0.1:7878/ws]`, or
//! `oneiric --open <link>`, which Windows runs when a link to a thread is
//! opened (see `oneiric::link`).
//!
//! Release builds are Windows GUI-subsystem programs (no console window, as
//! Zed does); they log to a file instead (see `oneiric::logging`).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use oneiric::Start;
use oneiric::link::{self, OPEN_FLAG};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Before there is a log: starting one ends that of the app that runs,
    // and a link is most often for that one.
    let followed = match args.as_slice() {
        [flag, link] if flag == OPEN_FLAG => match link::follow(link) {
            Some(start) => Some(start),
            None => return,
        },
        // A link that brings options.
        [flag, ..] if flag == OPEN_FLAG => std::process::exit(2),
        _ => None,
    };
    oneiric::logging::init(oneiric::logging::DEFAULT_FILTER);
    let start = followed.unwrap_or_else(|| Start::on(daemon(args)));
    tracing::info!(daemon = start.daemon(), "starting");
    if let Err(err) = oneiric::run(start, |_, _, _| {}) {
        tracing::error!(error = &err as &dyn std::error::Error, "{err}");
        std::process::exit(1);
    }
}

/// The daemon's address, from the command line.
fn daemon(args: Vec<String>) -> String {
    let mut daemon = oneiric::DEFAULT_DAEMON.to_owned();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match (arg.as_str(), args.next()) {
            ("--daemon", Some(value)) => daemon = value,
            _ => {
                // A log record, not plain stderr: release builds have no console.
                tracing::error!("usage: oneiric [--daemon {}]", oneiric::DEFAULT_DAEMON);
                std::process::exit(2);
            }
        }
    }
    daemon
}
