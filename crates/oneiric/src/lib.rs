//! The desktop app as a library, so the shipped binary, dev tooling and tests
//! all build the window the same way.
//!
//! - [`connection`]: the connection thread (protocol client, reconnect and
//!   resume, outgoing commands).
//! - [`app`]: the root view, [`AppView`]: the workspace wired to a
//!   connection.
//! - [`keymap_file`]: the user's shortcuts on disk, `keymap.json`.
//! - [`logging`]: where log records (ours and GPUI's) go.
//! - [`preferences`]: what the app keeps on this device itself (the theme),
//!   apart from the daemon's settings.
//! - [`relaunch`]: starting the app again in the version an update made
//!   current.
//! - [`unsent`]: what was written and not sent, kept over that.
//! - [`run`]: open the app. The `oneiric` binary calls it with a no-op hook;
//!   the dev-only `oneiric-dev` (crate `oneiric-automation`) passes a hook that
//!   starts its MCP control surface. Nothing dev-only lives in this crate.
//! - `test_support` (feature `test-support`, enabled only from
//!   `[dev-dependencies]`): the app against an in-process daemon in a GPUI
//!   test window.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{App, Bounds, Entity, TitlebarOptions, Window, WindowBounds, WindowOptions, px, size};
use gpui_component::Root;

pub mod app;
pub mod connection;
pub mod keymap_file;
pub mod logging;
mod pasted;
pub mod preferences;
pub mod relaunch;
#[cfg(feature = "test-support")]
pub mod test_support;
pub mod unsent;

pub use app::AppView;

/// Where the app connects unless told otherwise.
pub const DEFAULT_DAEMON: &str = "ws://127.0.0.1:7878/ws";

/// The main window's title, as the system shows it (taskbar, window list).
const APP_TITLE: &str = "Oneiric";

/// Why the app could not start.
#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error("could not start the connection thread")]
    Connection(#[from] std::io::Error),
    #[error("could not start the UI")]
    Ui(#[from] oneiric_ui::theme::ThemeError),
}

/// Run the desktop app until its window closes: start the connection thread
/// to `daemon`, read this app's preferences from the local config directory
/// (`oneiric_install::default_local_config_dir`: the per-user one when installed,
/// `.dev` in a development build), open the window with an [`AppView`] at
/// its root, and call `on_window_open` once with the window and that view.
/// Fails if the connection thread cannot start or the UI cannot initialise
/// (then no window opens).
pub fn run(
    daemon: String,
    on_window_open: impl FnOnce(&mut Window, Entity<AppView>, &mut App) + 'static,
) -> Result<(), RunError> {
    let connection = connection::start(daemon)?;
    let config_dir = oneiric_install::default_local_config_dir();
    let preferences = preferences::Preferences::load(&config_dir);
    let keymap_file = keymap_file::KeymapFile::load(&config_dir);
    let unsent = unsent::UnsentFile::take(&config_dir);
    // The UI's init runs inside GPUI's event loop; its error comes out here.
    let init_error = Rc::new(RefCell::new(None));
    let init_error_in_loop = init_error.clone();
    gpui_platform::application()
        .with_assets(oneiric_ui::assets::Assets)
        .run(move |cx: &mut App| {
            if let Err(err) = oneiric_ui::init(cx) {
                *init_error_in_loop.borrow_mut() = Some(err);
                cx.quit();
                return;
            }
            app::set_menus(cx);
            // Room for the workspace's three panes: the 264px sidebar and
            // the 400px right pane leave the centre 616px.
            let bounds = Bounds::centered(None, size(px(1280.0), px(800.0)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some(APP_TITLE.into()),
                        // The workspace draws its own title bar.
                        appears_transparent: true,
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                move |window, cx| {
                    let app = cx.new(|cx| {
                        AppView::new(connection, preferences, keymap_file, unsent, window, cx)
                    });
                    on_window_open(window, app.clone(), cx);
                    cx.new(|cx| Root::new(app, window, cx))
                },
            )
            .detach_and_log_err(cx);
            cx.activate(true);
        });
    match init_error.take() {
        Some(err) => Err(err.into()),
        None => Ok(()),
    }
}
