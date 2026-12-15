//! `oneiric`: the desktop app.
//!
//! Connects to a running `oneiricd` (start it with `just dev`), renders what
//! it streams, sends the commands the UI submits, and reconnects with resume
//! when the connection drops.
//!
//! Usage: `oneiric [--daemon ws://127.0.0.1:7878/ws]`

use gpui::prelude::*;
use gpui::{App, Bounds, WindowBounds, WindowOptions, px, size};
use gpui_component::Root;

const DEFAULT_DAEMON: &str = "ws://127.0.0.1:7878/ws";

fn main() {
    let url = parse_args();
    let connection = match oneiric::connection::start(url) {
        Ok(connection) => connection,
        Err(err) => {
            eprintln!("could not start the connection thread: {err}");
            std::process::exit(1);
        }
    };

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
                cx.new(|cx| Root::new(view, window, cx))
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}

fn parse_args() -> String {
    let mut args = std::env::args().skip(1);
    let mut url = DEFAULT_DAEMON.to_owned();
    while let Some(arg) = args.next() {
        match (arg.as_str(), args.next()) {
            ("--daemon", Some(value)) => url = value,
            _ => {
                eprintln!("usage: oneiric [--daemon {DEFAULT_DAEMON}]");
                std::process::exit(2);
            }
        }
    }
    url
}
