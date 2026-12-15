//! `oneiric`: the desktop app.
//!
//! Connects to a running `oneiricd`, renders what it streams, sends the
//! commands the UI submits, and reconnects with resume when the connection
//! drops. For development use `just dev`, which runs `oneiric-dev`: the same
//! app plus the dev-only MCP control surface.
//!
//! Usage: `oneiric [--daemon ws://127.0.0.1:7878/ws]`

fn main() {
    let mut daemon = oneiric::DEFAULT_DAEMON.to_owned();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match (arg.as_str(), args.next()) {
            ("--daemon", Some(value)) => daemon = value,
            _ => {
                eprintln!("usage: oneiric [--daemon {}]", oneiric::DEFAULT_DAEMON);
                std::process::exit(2);
            }
        }
    }
    if let Err(err) = oneiric::run(daemon, |_, _, _| {}) {
        eprintln!("could not start the connection thread: {err}");
        std::process::exit(1);
    }
}
