//! Dev-only control surface: an MCP server that lets a coding agent see and
//! drive the live desktop window.
//!
//! Compiled only with the `automation` feature (off by default; `just dev`
//! turns it on) and never without debug assertions (`lib.rs` refuses to
//! compile that combination), so it cannot reach a release build.
//!
//! The server ([`server`]) runs on its own thread and tokio runtime, bound to
//! 127.0.0.1 only, and refuses any request with an `Origin` header or a
//! non-loopback `Host` ([`oneiric_loopback`], the rule `oneiricd` uses). Each
//! tool call becomes a [`Request`] to the GPUI main thread, which answers it
//! against the live window: clicks and keystrokes go through [`driver`],
//! i.e. GPUI's real input dispatch, and screenshots come from
//! `Window::render_to_image` (which GPUI gates behind `test-support`; the
//! feature enables it through `oneiric-ui/capture`).
//!
//! [`driver`]: crate::driver

mod server;

use std::net::SocketAddr;
use std::path::PathBuf;

use gpui::{AnyWindowHandle, App, AppContext as _, Entity, Window};
use oneiric_ui::view_model::{CommandNotice, ConnectionStatus};
use oneiric_ui::views::ThreadListView;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use crate::driver;

/// Where the server listens unless `--automation-port` says otherwise.
pub const DEFAULT_PORT: u16 = 7879;

/// Where to listen and where screenshots go.
#[derive(Debug, Clone)]
pub struct Options {
    pub port: u16,
    pub shots_dir: PathBuf,
}

type Reply<T> = oneshot::Sender<Result<T, String>>;

/// One tool call, answered on the GPUI main thread.
enum Request {
    Screenshot(Reply<image::RgbaImage>),
    Elements(Reply<Value>),
    Click {
        selector: String,
        reply: Reply<Value>,
    },
    TypeText {
        text: String,
        reply: Reply<Value>,
    },
    PressKeys {
        keys: String,
        reply: Reply<Value>,
    },
    State(Reply<Value>),
}

/// Start the MCP server for `window`, whose root view shows `view`. Returns
/// the address it listens on. Requests stop being answered once the window
/// closes.
pub fn start(
    options: Options,
    window: AnyWindowHandle,
    view: Entity<ThreadListView>,
    cx: &mut App,
) -> std::io::Result<SocketAddr> {
    let (requests, mut receiver) = mpsc::unbounded_channel();
    let addr = server::spawn(options, requests)?;
    cx.spawn(async move |cx| {
        while let Some(request) = receiver.recv().await {
            let handled = cx.update_window(window, |_, window, cx| {
                handle(request, &view, window, cx);
            });
            if handled.is_err() {
                break;
            }
        }
    })
    .detach();
    Ok(addr)
}

fn handle(request: Request, view: &Entity<ThreadListView>, window: &mut Window, cx: &mut App) {
    match request {
        Request::Screenshot(reply) => {
            // Draw a fresh frame, then capture after the next one so layout
            // and text have settled (as the gallery does).
            window.refresh();
            window.on_next_frame(move |window, _| {
                window.on_next_frame(move |window, _| {
                    let _ = reply.send(window.render_to_image().map_err(|err| format!("{err:#}")));
                });
            });
        }
        Request::Elements(reply) => {
            let _ = reply.send(Ok(elements_json(cx)));
        }
        Request::Click { selector, reply } => {
            let result = driver::click(&selector, window, cx).map(|point| {
                json!({ "clicked": selector, "at": { "x": point.x.as_f32(), "y": point.y.as_f32() } })
            });
            let _ = reply.send(result);
        }
        Request::TypeText { text, reply } => {
            driver::type_text(&text, window, cx);
            let _ = reply.send(Ok(json!({ "typed": text })));
        }
        Request::PressKeys { keys, reply } => {
            let result = driver::press_keys(&keys, window, cx).map(|()| json!({ "pressed": keys }));
            let _ = reply.send(result);
        }
        Request::State(reply) => {
            let _ = reply.send(Ok(state_json(view.read(cx), cx)));
        }
    }
}

fn elements_json(cx: &App) -> Value {
    let elements: Vec<Value> = driver::elements(cx)
        .into_iter()
        .map(|element| {
            let bounds = element.bounds;
            json!({
                "selector": element.selector,
                "role": element.role.as_str(),
                "label": element.label,
                "bounds": {
                    "x": bounds.origin.x.as_f32(),
                    "y": bounds.origin.y.as_f32(),
                    "width": bounds.size.width.as_f32(),
                    "height": bounds.size.height.as_f32(),
                },
            })
        })
        .collect();
    json!({ "coordinates": "logical window pixels", "elements": elements })
}

fn state_json(view: &ThreadListView, cx: &App) -> Value {
    let model = view.model();
    let connection = match model.status() {
        ConnectionStatus::Connecting => json!({ "state": "connecting" }),
        ConnectionStatus::Connected => json!({ "state": "connected" }),
        ConnectionStatus::Disconnected(reason) => {
            json!({ "state": "disconnected", "reason": reason })
        }
    };
    let notice = match model.notice() {
        None => Value::Null,
        Some(CommandNotice::Rejected(reason)) => json!({ "rejected": reason }),
        Some(CommandNotice::NotSent(reason)) => json!({ "not_sent": reason }),
    };
    let threads: Vec<Value> = model
        .rows()
        .iter()
        .map(|row| json!({ "id": row.id, "title": row.title }))
        .collect();
    json!({
        "connection": connection,
        "status_line": model.status_label(),
        "notice": notice,
        "threads": threads,
        "composer": view.composer_text(cx),
    })
}
