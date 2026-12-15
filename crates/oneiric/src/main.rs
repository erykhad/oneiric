//! `oneiric`: the desktop app.
//!
//! Connects to a running `oneiricd` (start it with `just dev`), renders what
//! it streams, and reconnects with resume when the connection drops.
//!
//! Usage: `oneiric [--daemon ws://127.0.0.1:7878/ws]`

use std::time::Duration;

use gpui::prelude::*;
use gpui::{App, Bounds, WindowBounds, WindowOptions, px, size};
use gpui_component::Root;
use oneiric_client::{Client, Resume};
use oneiric_protocol::ServerMessage;
use oneiric_ui::view_model::{ConnectionStatus, ThreadListModel};
use oneiric_ui::views::ThreadListView;
use tokio::sync::mpsc;

const DEFAULT_DAEMON: &str = "ws://127.0.0.1:7878/ws";

enum Update {
    Message(ServerMessage),
    Status(ConnectionStatus),
}

fn main() {
    let url = parse_daemon_url();
    let (updates, mut receiver) = mpsc::unbounded_channel();
    start_connection_thread(url, updates);

    gpui_platform::application().run(move |cx: &mut App| {
        oneiric_ui::init(cx);
        let bounds = Bounds::centered(None, size(px(960.0), px(640.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            move |window, cx| {
                let view = cx.new(|cx| {
                    cx.spawn(async move |this, cx| {
                        while let Some(update) = receiver.recv().await {
                            let applied = this.update(cx, |view: &mut ThreadListView, cx| {
                                match update {
                                    Update::Message(message) => view.model_mut().apply(&message),
                                    Update::Status(status) => view.model_mut().set_status(status),
                                }
                                cx.notify();
                            });
                            if applied.is_err() {
                                break;
                            }
                        }
                    })
                    .detach();
                    ThreadListView::new(ThreadListModel::default())
                });
                cx.new(|cx| Root::new(view, window, cx))
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}

fn parse_daemon_url() -> String {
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

/// Runs the protocol client on its own tokio runtime and forwards everything
/// to the UI thread. Reconnects every second, resuming from the last event.
fn start_connection_thread(url: String, updates: mpsc::UnboundedSender<Update>) {
    let spawned = std::thread::Builder::new()
        .name("oneiric-connection".into())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(err) => {
                    let _ = updates.send(Update::Status(ConnectionStatus::Disconnected(format!(
                        "could not start runtime: {err}"
                    ))));
                    return;
                }
            };
            runtime.block_on(connection_loop(url, updates));
        });
    if let Err(err) = spawned {
        eprintln!("could not start connection thread: {err}");
        std::process::exit(1);
    }
}

async fn connection_loop(url: String, updates: mpsc::UnboundedSender<Update>) {
    // First connection loads the whole log; later ones resume where we left off.
    let mut resume = Resume::FromStart;
    loop {
        if updates
            .send(Update::Status(ConnectionStatus::Connecting))
            .is_err()
        {
            return;
        }
        match Client::connect(&url, "oneiric-desktop", resume.clone()).await {
            Ok((mut client, welcome)) => {
                // On reset the view-model drops its rows before the replay arrives.
                resume = client.resume_point();
                let _ = updates.send(Update::Message(ServerMessage::Welcome {
                    protocol_version: welcome.protocol_version,
                    log_id: welcome.log_id,
                    latest_seq: welcome.latest_seq,
                    reset: welcome.reset,
                }));
                loop {
                    match client.next_message().await {
                        Ok(message) => {
                            resume = client.resume_point();
                            if updates.send(Update::Message(message)).is_err() {
                                return;
                            }
                        }
                        Err(err) => {
                            let _ = updates.send(Update::Status(ConnectionStatus::Disconnected(
                                err.to_string(),
                            )));
                            break;
                        }
                    }
                }
            }
            Err(err) => {
                let _ = updates.send(Update::Status(ConnectionStatus::Disconnected(
                    err.to_string(),
                )));
            }
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}
