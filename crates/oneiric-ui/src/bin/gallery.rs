//! Renders one UI component from fixture data, for humans and agents.
//!
//! ```text
//! gallery <component> [--out <file.png>]
//! components: thread-list, thread-list-empty, thread-list-long,
//!             composer-typed, composer-rejected, composer-not-sent,
//!             tokens
//! ```
//!
//! `tokens` is the theme's token sheet (`oneiric_ui::theme::preview`).
//!
//! With `--out` (requires `--features capture`) the window is captured after
//! it has rendered, saved as PNG, and the process exits.

use gpui::prelude::*;
use gpui::{AnyElement, App, Bounds, Context, Window, WindowBounds, WindowOptions, px, size};
use gpui_component::Root;
use oneiric_protocol::ServerMessage;
use oneiric_ui::view_model::{ConnectionStatus, ThreadListModel};
use oneiric_ui::views::ThreadListView;
use std::path::PathBuf;

const COMPONENTS: &str = "thread-list, thread-list-empty, thread-list-long, \
                          composer-typed, composer-rejected, composer-not-sent, tokens";

/// A stateless preview function (`preview` in a component's module).
type PreviewFn = fn(&mut Window, &mut App) -> AnyElement;

/// What the gallery renders.
enum Component {
    /// The thread list over a model, with text already in its composer.
    ThreadList(ThreadListModel, &'static str),
    /// A preview function's sheet.
    Preview(PreviewFn),
}

fn component(name: &str) -> Option<Component> {
    match name {
        "tokens" => Some(Component::Preview(oneiric_ui::theme::preview::tokens)),
        _ => fixture(name).map(|(model, text)| Component::ThreadList(model, text)),
    }
}

/// The window root around a preview function.
struct Preview(PreviewFn);

impl Render for Preview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        (self.0)(window, cx)
    }
}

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

fn main() {
    let mut args = std::env::args().skip(1);
    let name = args.next().unwrap_or_default();
    let mut out: Option<PathBuf> = None;
    while let Some(arg) = args.next() {
        match (arg.as_str(), args.next()) {
            ("--out", Some(path)) => out = Some(path.into()),
            _ => exit_with(&format!("unknown argument: {arg}")),
        }
    }
    let Some(component) = self::component(&name) else {
        exit_with(&format!(
            "usage: gallery <component> [--out file.png]; components: {COMPONENTS}"
        ));
    };
    if out.is_some() && !cfg!(feature = "capture") {
        exit_with("--out needs `--features capture` (just gallery does this)");
    }

    gpui_platform::application()
        .with_assets(oneiric_ui::assets::Assets)
        .run(move |cx: &mut App| {
            if let Err(err) = oneiric_ui::init(cx) {
                exit_with(&format!("cannot start the UI: {err}"));
            }
            let window_size = match component {
                Component::ThreadList(..) => size(px(480.0), px(360.0)),
                Component::Preview(_) => size(px(1280.0), px(980.0)),
            };
            let bounds = Bounds::centered(None, window_size, cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                move |window, cx| {
                    if let Some(path) = out {
                        schedule_capture(window, path);
                    }
                    match component {
                        Component::ThreadList(model, composer_text) => {
                            let view = cx.new(|cx| {
                                let mut view = ThreadListView::new(model, window, cx);
                                view.set_composer_text(composer_text, window, cx);
                                view
                            });
                            cx.new(|cx| Root::new(view, window, cx))
                        }
                        Component::Preview(preview) => {
                            let view = cx.new(|_| Preview(preview));
                            cx.new(|cx| Root::new(view, window, cx))
                        }
                    }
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
