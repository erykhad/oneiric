//! `oneiric-dev`: the desktop app plus the dev-only MCP control surface.
//!
//! The same app as the shipped `oneiric` binary (both call `oneiric::run`
//! and log through `oneiric::logging`, to stderr in this debug-only build);
//! the only difference is the hook that starts the MCP server once the
//! window exists.
//!
//! Usage: `oneiric-dev [--daemon ws://127.0.0.1:7878/ws] [--automation-port 7879]`,
//! or `oneiric-dev --open <link>`, which Windows runs when a link to a thread
//! is opened: it hands the link to the running app and ends.

#[cfg(debug_assertions)]
fn main() {
    use oneiric::link;
    use oneiric_automation::mcp;

    // rmcp logs every MCP request at info.
    oneiric::logging::init("info,rmcp=warn");
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [flag, link] = args.as_slice()
        && flag == link::OPEN_FLAG
    {
        // A development build never starts for one.
        if link::follow(link).is_none() {
            return;
        }
    }
    let mut daemon = oneiric::DEFAULT_DAEMON.to_owned();
    let mut port = mcp::DEFAULT_PORT;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match (arg.as_str(), args.next()) {
            ("--daemon", Some(value)) => daemon = value,
            ("--automation-port", Some(value)) => match value.parse() {
                Ok(value) => port = value,
                Err(_) => usage(),
            },
            _ => usage(),
        }
    }
    let shots_dir = std::env::current_dir()
        .unwrap_or_default()
        .join(".dev")
        .join("shots");

    tracing::info!(daemon, "starting");
    let result = oneiric::run(oneiric::Start::on(daemon), move |window, app, cx| {
        let options = mcp::Options { port, shots_dir };
        let workspace = app.read(cx).workspace().downgrade();
        match mcp::start(options, window.window_handle(), workspace, cx) {
            Ok(addr) => {
                tracing::info!("automation: MCP server at http://{addr}/mcp (dev build only)")
            }
            Err(err) => tracing::error!("automation: could not listen on 127.0.0.1:{port}: {err}"),
        }
    });
    if let Err(err) = result {
        tracing::error!(error = &err as &dyn std::error::Error, "{err}");
        std::process::exit(1);
    }
}

#[cfg(debug_assertions)]
fn usage() -> ! {
    tracing::error!(
        "usage: oneiric-dev [--daemon {}] [--automation-port <port>]",
        oneiric::DEFAULT_DAEMON
    );
    std::process::exit(2);
}

#[cfg(not(debug_assertions))]
fn main() {
    eprintln!("oneiric-dev is a dev-only binary; build it without --release (or use `just dev`)");
    std::process::exit(2);
}
