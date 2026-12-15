//! `oneiric`: the desktop app.
//!
//! Connects to a running `oneiricd` (start it with `just dev`), renders what
//! it streams, sends the commands the UI submits, and reconnects with resume
//! when the connection drops.
//!
//! Usage: `oneiric [--daemon ws://127.0.0.1:7878/ws] [--automation-port 7879]`
//!
//! `--automation-port` exists only in builds with the dev-only `automation`
//! feature, which serves an MCP control surface on 127.0.0.1.

use gpui::prelude::*;
use gpui::{App, Bounds, WindowBounds, WindowOptions, px, size};
use gpui_component::Root;

const DEFAULT_DAEMON: &str = "ws://127.0.0.1:7878/ws";

struct Args {
    daemon: String,
    #[cfg(feature = "automation")]
    automation_port: u16,
}

fn main() {
    let args = parse_args();
    let connection = match oneiric::connection::start(args.daemon) {
        Ok(connection) => connection,
        Err(err) => {
            eprintln!("could not start the connection thread: {err}");
            std::process::exit(1);
        }
    };
    #[cfg(feature = "automation")]
    let automation_port = args.automation_port;

    gpui_platform::application().run(move |cx: &mut App| {
        oneiric_ui::init(cx);
        let bounds = Bounds::centered(None, size(px(960.0), px(640.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            move |window, cx| {
                let view = oneiric::app::thread_list(connection, window, cx);
                #[cfg(feature = "automation")]
                start_automation(automation_port, window, view.clone(), cx);
                cx.new(|cx| Root::new(view, window, cx))
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}

#[cfg(feature = "automation")]
fn start_automation(
    port: u16,
    window: &mut gpui::Window,
    view: gpui::Entity<oneiric_ui::views::ThreadListView>,
    cx: &mut App,
) {
    let shots_dir = std::env::current_dir()
        .unwrap_or_default()
        .join(".dev")
        .join("shots");
    let options = oneiric::automation::Options { port, shots_dir };
    let view = view.downgrade();
    match oneiric::automation::start(options, window.window_handle(), view, cx) {
        Ok(addr) => eprintln!("automation: MCP server at http://{addr}/mcp (dev build only)"),
        Err(err) => eprintln!("automation: could not listen on 127.0.0.1:{port}: {err}"),
    }
}

fn usage() -> ! {
    if cfg!(feature = "automation") {
        eprintln!("usage: oneiric [--daemon {DEFAULT_DAEMON}] [--automation-port <port>]");
    } else {
        eprintln!("usage: oneiric [--daemon {DEFAULT_DAEMON}]");
    }
    std::process::exit(2);
}

fn parse_args() -> Args {
    let mut args = std::env::args().skip(1);
    let mut parsed = Args {
        daemon: DEFAULT_DAEMON.to_owned(),
        #[cfg(feature = "automation")]
        automation_port: oneiric::automation::DEFAULT_PORT,
    };
    while let Some(arg) = args.next() {
        match (arg.as_str(), args.next()) {
            ("--daemon", Some(value)) => parsed.daemon = value,
            #[cfg(feature = "automation")]
            ("--automation-port", Some(value)) => {
                parsed.automation_port = value.parse().unwrap_or_else(|_| usage());
            }
            _ => usage(),
        }
    }
    parsed
}
