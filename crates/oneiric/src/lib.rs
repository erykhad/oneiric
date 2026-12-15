//! The desktop app as a library, so the shipped binary, dev tooling and tests
//! all build the window the same way.
//!
//! - [`connection`]: the connection thread (protocol client, reconnect and
//!   resume, outgoing commands).
//! - [`app`]: the thread list view wired to a connection.
//! - [`logging`]: where log records (ours and GPUI's) go.
//! - [`run`]: open the app. The `oneiric` binary calls it with a no-op hook;
//!   the dev-only `oneiric-dev` (crate `oneiric-automation`) passes a hook that
//!   starts its MCP control surface. Nothing dev-only lives in this crate.

use gpui::prelude::*;
use gpui::{App, Bounds, Entity, Window, WindowBounds, WindowOptions, px, size};
use gpui_component::Root;
use oneiric_ui::views::ThreadListView;

pub mod app;
pub mod connection;
pub mod logging;

/// Where the app connects unless told otherwise.
pub const DEFAULT_DAEMON: &str = "ws://127.0.0.1:7878/ws";

/// Run the desktop app until its window closes: start the connection thread
/// to `daemon`, open the window, and call `on_window_open` once with the
/// window and its thread list. Fails only if the connection thread cannot
/// start.
pub fn run(
    daemon: String,
    on_window_open: impl FnOnce(&mut Window, Entity<ThreadListView>, &mut App) + 'static,
) -> std::io::Result<()> {
    let connection = connection::start(daemon)?;
    gpui_platform::application().run(move |cx: &mut App| {
        oneiric_ui::init(cx);
        let bounds = Bounds::centered(None, size(px(960.0), px(640.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            move |window, cx| {
                let view = app::thread_list(connection, window, cx);
                on_window_open(window, view.clone(), cx);
                cx.new(|cx| Root::new(view, window, cx))
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
    Ok(())
}
