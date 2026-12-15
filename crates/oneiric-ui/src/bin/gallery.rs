//! Renders one UI component from fixture data, for humans and agents.
//!
//! ```text
//! gallery <component> [--out <file.png>]
//! components: thread-list, thread-list-empty, thread-list-long,
//!             composer-typed, composer-rejected, composer-not-sent
//! ```
//!
//! With `--out` (requires `--features capture`) the window is captured after
//! it has rendered, saved as PNG, and the process exits.

use std::path::PathBuf;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{App, Bounds, WindowBounds, WindowOptions, px, size};
use gpui_component::Root;
use oneiric_protocol::{ServerMessage, WireCommand};
use oneiric_ui::view_model::{ConnectionStatus, SubmissionId, ThreadListModel};
use oneiric_ui::views::{CommandSink, ThreadListView};

const COMPONENTS: &str = "thread-list, thread-list-empty, thread-list-long, \
                          composer-typed, composer-rejected, composer-not-sent";

/// A model and the text already typed into the composer.
fn fixture(component: &str) -> Option<(ThreadListModel, &'static str)> {
    let disconnected = || {
        let mut model = ThreadListModel::default();
        model.set_status(ConnectionStatus::Disconnected("connection refused".into()));
        model
    };
    match component {
        "thread-list" => Some((ThreadListModel::fixture(5), "")),
        "thread-list-long" => Some((ThreadListModel::fixture(10_000), "")),
        "thread-list-empty" => Some((disconnected(), "")),
        "composer-typed" => Some((ThreadListModel::fixture(3), "Fix the login redirect")),
        "composer-rejected" => {
            let mut model = ThreadListModel::fixture(3);
            model.apply(&ServerMessage::Rejected {
                request_id: 1,
                reason: "command rejected: thread title must not be empty".into(),
            });
            Some((model, ""))
        }
        "composer-not-sent" => {
            let mut model = disconnected();
            let _ = model.submit_create_thread("Fix the login redirect");
            Some((model, "Fix the login redirect"))
        }
        _ => None,
    }
}

/// The gallery renders fixtures only; it has no daemon to send to.
struct NoDaemon;

impl CommandSink for NoDaemon {
    fn send(&self, _id: SubmissionId, _command: WireCommand) -> Result<(), String> {
        Err("the gallery has no daemon".into())
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let component = args.next().unwrap_or_default();
    let mut out: Option<PathBuf> = None;
    while let Some(arg) = args.next() {
        match (arg.as_str(), args.next()) {
            ("--out", Some(path)) => out = Some(path.into()),
            _ => exit_with(&format!("unknown argument: {arg}")),
        }
    }
    let Some((model, composer_text)) = fixture(&component) else {
        exit_with(&format!(
            "usage: gallery <component> [--out file.png]; components: {COMPONENTS}"
        ));
    };
    if out.is_some() && !cfg!(feature = "capture") {
        exit_with("--out needs `--features capture` (just gallery does this)");
    }

    gpui_platform::application().run(move |cx: &mut App| {
        oneiric_ui::init(cx);
        let bounds = Bounds::centered(None, size(px(480.0), px(360.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            move |window, cx| {
                if let Some(path) = out {
                    schedule_capture(window, path);
                }
                let view = cx.new(|cx| {
                    let mut view = ThreadListView::new(model, Rc::new(NoDaemon), window, cx);
                    view.set_composer_text(composer_text, window, cx);
                    view
                });
                cx.new(|cx| Root::new(view, window, cx))
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}

/// Capture two frames from now, so layout and text have settled.
#[cfg(feature = "capture")]
fn schedule_capture(window: &mut gpui::Window, path: PathBuf) {
    window.on_next_frame(move |window, _cx| {
        window.on_next_frame(move |window, cx| {
            let result = window.render_to_image().and_then(|image| {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                image.save(&path).map_err(Into::into)
            });
            match result {
                Ok(()) => {
                    println!("saved {}", path.display());
                    cx.quit();
                }
                Err(err) => exit_with(&format!("capture failed: {err:#}")),
            }
        });
    });
}

#[cfg(not(feature = "capture"))]
fn schedule_capture(_window: &mut gpui::Window, _path: PathBuf) {}

fn exit_with(message: &str) -> ! {
    eprintln!("{message}");
    std::process::exit(2);
}
