//! Dev-only control surface: an MCP server that lets a coding agent see and
//! drive the live desktop window. It lives in `oneiric-automation`, which the
//! shipped `oneiric` binary never depends on; only `oneiric-dev` starts it.
//!
//! The server ([`server`]) runs on its own thread and tokio runtime, bound to
//! 127.0.0.1 only, and refuses any request with an `Origin` header or a
//! non-loopback `Host` ([`oneiric_loopback`], the rule `oneiricd` uses). Each
//! tool call becomes a [`Request`] to the GPUI main thread, which answers it
//! against the live window, one request at a time: clicks and keystrokes go
//! through [`driver`], i.e. GPUI's real input dispatch, and screenshots come
//! from `Window::render_to_image` (which GPUI gates behind `test-support`;
//! this crate enables it on its own `gpui` dependency).
//!
//! A request carries a [`Ticket`]. The main thread starts an action only by
//! claiming its ticket, and a caller that stops waiting (it timed out, or
//! its HTTP request went away) abandons the ticket first, so an action the
//! caller was told failed never runs later. Clicks and `list_elements` act
//! on a frame drawn after the request ([`driver::fresh_frame`]), never on
//! stale layout, and fail at once while the window is minimised.
//!
//! [`driver`]: crate::driver

mod server;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use gpui::{AnyWindowHandle, App, AppContext as _, AsyncApp, WeakEntity};
use oneiric_ui::view_model::{
    CommandOutcome, ConnectionStatus, Group, Selection, SidebarEntry, Target,
};
use oneiric_ui::views::WorkspaceView;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use crate::driver::{self, Frame, Gesture};

/// Where the server listens unless `--automation-port` says otherwise.
pub const DEFAULT_PORT: u16 = 7879;

/// Where to listen and where screenshots go.
#[derive(Debug, Clone)]
pub struct Options {
    pub port: u16,
    pub shots_dir: PathBuf,
}

/// What a caller is told when the window did not take its request in time.
const NOT_PERFORMED: &str = "the window is busy or not drawing, so the action was not performed \
                             (it will not run later); try again";

const WINDOW_CLOSED: &str = "the desktop window has closed";

const WAITING: u8 = 0;
const STARTED: u8 = 1;
const ABANDONED: u8 = 2;

/// The main thread's half of one request: claim it, then answer it.
struct Ticket<T> {
    reply: oneshot::Sender<Result<T, String>>,
    state: Arc<AtomicU8>,
}

/// The caller's half: wait for the answer, or abandon the request.
struct Waiter<T> {
    answer: oneshot::Receiver<Result<T, String>>,
    state: Arc<AtomicU8>,
}

fn ticket<T>() -> (Ticket<T>, Waiter<T>) {
    let (reply, answer) = oneshot::channel();
    let state = Arc::new(AtomicU8::new(WAITING));
    (
        Ticket {
            reply,
            state: state.clone(),
        },
        Waiter { answer, state },
    )
}

impl<T> Ticket<T> {
    /// Claim the request so it may be performed. `false` if the caller gave
    /// up on it (then do nothing and drop the ticket).
    fn start(&self) -> bool {
        !self.reply.is_closed()
            && self
                .state
                .compare_exchange(WAITING, STARTED, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
    }

    fn answer(self, result: Result<T, String>) {
        let _ = self.reply.send(result);
    }
}

impl<T> Waiter<T> {
    /// The answer, if the main thread claims the request within `queued`
    /// and, once claimed, finishes within `running`. A request not claimed in
    /// time is abandoned: it will not be performed.
    async fn wait(mut self, queued: Duration, running: Duration) -> Result<T, String> {
        match tokio::time::timeout(queued, &mut self.answer).await {
            Ok(answer) => return answer.unwrap_or_else(|_| Err(WINDOW_CLOSED.into())),
            Err(_elapsed) => {}
        }
        if self
            .state
            .compare_exchange(WAITING, ABANDONED, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            return Err(NOT_PERFORMED.into());
        }
        // Claimed in time and still running (typing a long text, say).
        match tokio::time::timeout(running, self.answer).await {
            Ok(answer) => answer.unwrap_or_else(|_| Err(WINDOW_CLOSED.into())),
            Err(_elapsed) => Err(format!(
                "the action started but had not finished after {} s; it may be partly done",
                (queued + running).as_secs()
            )),
        }
    }
}

/// A screenshot and the window's scale factor.
struct Shot {
    image: image::RgbaImage,
    scale_factor: f32,
}

/// One tool call, answered on the GPUI main thread.
enum Request {
    Screenshot(Ticket<Shot>),
    Elements(Ticket<Value>),
    /// A click on, or a hover over, the element `selector`.
    Pointer {
        pointer: Pointer,
        selector: String,
        ticket: Ticket<Value>,
    },
    TypeText {
        text: String,
        gesture: Gesture,
        ticket: Ticket<Value>,
    },
    PressKeys {
        keys: String,
        ticket: Ticket<Value>,
    },
    State(Ticket<Value>),
}

/// What a [`Request::Pointer`] does at its element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pointer {
    /// Move, press and release the primary button.
    Click,
    /// Move there and stay, so hover styles and tooltips show.
    Hover,
}

impl Pointer {
    fn gesture(
        self,
        frame: &Frame,
        selector: &str,
    ) -> Result<(gpui::Point<gpui::Pixels>, Gesture), String> {
        match self {
            Pointer::Click => driver::click(frame, selector),
            Pointer::Hover => driver::hover(frame, selector),
        }
    }

    /// The key that names the element in the answer.
    fn done(self) -> &'static str {
        match self {
            Pointer::Click => "clicked",
            Pointer::Hover => "hovered",
        }
    }
}

/// Start the MCP server for `window`, whose root view shows `view`. Returns
/// the address it listens on. Requests stop being answered once the window
/// closes or the view is dropped; the server holds neither alive.
pub fn start(
    options: Options,
    window: AnyWindowHandle,
    view: WeakEntity<WorkspaceView>,
    cx: &mut App,
) -> std::io::Result<SocketAddr> {
    let (requests, receiver) = mpsc::unbounded_channel();
    let addr = server::spawn(options, requests)?;
    cx.spawn(async move |cx| serve(receiver, window, view, cx).await)
        .detach();
    Ok(addr)
}

/// Answer requests one at a time until the window or the view is gone.
async fn serve(
    mut requests: mpsc::UnboundedReceiver<Request>,
    window: AnyWindowHandle,
    view: WeakEntity<WorkspaceView>,
    cx: &mut AsyncApp,
) {
    while let Some(request) = requests.recv().await {
        let open = cx.update_window(window, |_, _, _| ()).is_ok() && view.upgrade().is_some();
        if !open {
            break;
        }
        handle(request, window, &view, cx).await;
    }
}

async fn handle(
    request: Request,
    window: AnyWindowHandle,
    view: &WeakEntity<WorkspaceView>,
    cx: &mut AsyncApp,
) {
    match request {
        Request::Screenshot(ticket) => {
            if !ticket.start() {
                return;
            }
            ticket.answer(screenshot(window, cx).await);
        }
        Request::Elements(ticket) => {
            if !ticket.start() {
                return;
            }
            ticket.answer(
                driver::fresh_frame(window, cx)
                    .await
                    .map(|frame| elements_json(&frame)),
            );
        }
        Request::Pointer {
            pointer,
            selector,
            ticket,
        } => {
            // The target comes from a frame drawn now, before the claim: a
            // caller that gives up while we wait for it gets nothing clicked.
            if ticket.reply.is_closed() {
                return;
            }
            let target = driver::fresh_frame(window, cx)
                .await
                .and_then(|frame| pointer.gesture(&frame, &selector));
            let (point, gesture) = match target {
                Ok(target) => target,
                Err(message) => return ticket.answer(Err(message)),
            };
            if !ticket.start() {
                return;
            }
            let result = driver::perform(gesture, window, cx).await.map(|()| {
                json!({ pointer.done(): selector, "at": { "x": point.x.as_f32(), "y": point.y.as_f32() } })
            });
            ticket.answer(result);
        }
        Request::TypeText {
            text,
            gesture,
            ticket,
        } => {
            if !ticket.start() {
                return;
            }
            let result = driver::perform(gesture, window, cx)
                .await
                .map(|()| json!({ "typed": text }));
            ticket.answer(result);
        }
        Request::PressKeys { keys, ticket } => {
            let gesture = match cx.update(|cx| driver::press_keys(&keys, cx)) {
                Ok(gesture) => gesture,
                Err(message) => return ticket.answer(Err(message)),
            };
            if !ticket.start() {
                return;
            }
            let result = driver::perform(gesture, window, cx)
                .await
                .map(|()| json!({ "pressed": keys }));
            ticket.answer(result);
        }
        Request::State(ticket) => {
            if !ticket.start() {
                return;
            }
            let state = view
                .read_with(cx, state_json)
                .map_err(|_| WINDOW_CLOSED.to_owned());
            ticket.answer(state);
        }
    }
}

/// Capture after two fresh frames, so layout and text have settled (as the
/// gallery does).
async fn screenshot(window: AnyWindowHandle, cx: &mut AsyncApp) -> Result<Shot, String> {
    driver::fresh_frame(window, cx).await?;
    let frame = driver::fresh_frame(window, cx).await?;
    let image = cx
        .update_window(window, |_, window, _| window.render_to_image())
        .map_err(|_| WINDOW_CLOSED.to_owned())?
        .map_err(|err| format!("{err:#}"))?;
    Ok(Shot {
        image,
        scale_factor: frame.scale_factor,
    })
}

fn elements_json(frame: &Frame) -> Value {
    let elements: Vec<Value> = frame
        .elements
        .iter()
        .map(|element| {
            let bounds = element.bounds;
            json!({
                "selector": element.tag.selector.as_ref(),
                "role": role_name(element.tag.role),
                "label": element.tag.label.as_ref(),
                "bounds": {
                    "x": bounds.origin.x.as_f32(),
                    "y": bounds.origin.y.as_f32(),
                    "width": bounds.size.width.as_f32(),
                    "height": bounds.size.height.as_f32(),
                },
            })
        })
        .collect();
    json!({
        "coordinates": "logical window pixels; multiply by scale_factor for screenshot pixels",
        "scale_factor": frame.scale_factor,
        "elements": elements,
    })
}

/// An AccessKit role in snake_case (`TextInput` is `text_input`), as the
/// rest of the tool output is written.
fn role_name(role: gpui::Role) -> String {
    let mut name = String::new();
    for ch in format!("{role:?}").chars() {
        if ch.is_ascii_uppercase() && !name.is_empty() {
            name.push('_');
        }
        name.push(ch.to_ascii_lowercase());
    }
    name
}

fn state_json(view: &WorkspaceView, cx: &App) -> Value {
    let model = view.model();
    let connection = match model.status() {
        ConnectionStatus::Connecting => json!({ "state": "connecting" }),
        ConnectionStatus::Connected => json!({ "state": "connected" }),
        ConnectionStatus::Disconnected(reason) => {
            json!({ "state": "disconnected", "reason": reason })
        }
    };
    let notice = match model.notice() {
        None | Some(CommandOutcome::Accepted | CommandOutcome::Created(_)) => Value::Null,
        Some(CommandOutcome::Rejected(reason)) => json!({ "rejected": reason }),
        Some(CommandOutcome::Failed(reason)) => json!({ "failed": reason }),
        Some(CommandOutcome::NotSent(reason)) => json!({ "not_sent": reason }),
        Some(CommandOutcome::Unknown(reason)) => json!({ "may_not_have_been_sent": reason }),
    };
    let projects: Vec<Value> = model
        .projects()
        .iter()
        .map(|row| {
            json!({ "id": row.id, "name": row.name, "root": row.root, "archived": row.archived })
        })
        .collect();
    let threads: Vec<Value> = model
        .threads()
        .iter()
        .map(|row| {
            json!({
                "id": row.id,
                "project_id": row.project_id,
                "title": row.title,
                "archived": row.archived,
            })
        })
        .collect();
    let group = |group: Group| group.project_id().map_or(Value::Null, |id| json!(id));
    let selection = match model.selection() {
        Selection::Thread(id) => json!({ "thread": id }),
        Selection::Draft(draft) => json!({ "draft_in_project": group(draft) }),
    };
    // What is being renamed, and the name in its field so far.
    let renaming = match model.renaming() {
        None => Value::Null,
        Some(Target::Project(id)) => json!({ "project": id, "text": view.rename_text(cx) }),
        Some(Target::Thread(id)) => json!({ "thread": id, "text": view.rename_text(cx) }),
    };
    let sidebar: Vec<Value> = model
        .entries()
        .iter()
        .map(|entry| match entry {
            SidebarEntry::Group {
                group: id,
                name,
                collapsed,
                ..
            } => json!({ "project": group(*id), "name": name, "collapsed": collapsed }),
            SidebarEntry::Thread { id, title, .. } => json!({ "thread": id, "title": title }),
            SidebarEntry::NoThreads { group: id } => json!({ "no_threads_in": group(*id) }),
        })
        .collect();
    // The status bar's usage meter as drawn; `null` while it is hidden.
    let usage_meter = model.usage_meter().map_or(Value::Null, |meter| {
        json!({
            "label": meter.label,
            "percent": meter.percent,
            "tone": meter.tone.map(|tone| format!("{tone:?}")),
            "tooltip": meter.tooltip_lines,
        })
    });
    json!({
        "connection": connection,
        "status_line": model.status_label(),
        "notice": notice,
        "projects": projects,
        "threads": threads,
        "selection": selection,
        "sidebar_open": model.sidebar_open(),
        "archived_open": model.archived_open(),
        "right_panel_open": model.right_panel_open(),
        "sidebar": sidebar,
        "renaming": renaming,
        "composer": view.composer_text(cx),
        "usage_meter": usage_meter,
    })
}

#[cfg(test)]
mod tests {
    use gpui::{Role, TestAppContext, VisualContext as _};
    use oneiric_ui::elements::selector;
    use oneiric_ui::test_support::open;
    use oneiric_ui::view_model::WorkspaceModel;

    use super::*;

    #[test]
    fn roles_are_named_in_snake_case() {
        assert_eq!(role_name(Role::Button), "button");
        assert_eq!(role_name(Role::TextInput), "text_input");
        assert_eq!(role_name(Role::ListItem), "list_item");
    }

    #[test]
    fn a_ticket_whose_caller_went_away_cannot_start() {
        let (ticket, waiter) = ticket::<()>();
        drop(waiter);
        assert!(!ticket.start());
    }

    #[tokio::test]
    async fn a_caller_that_times_out_abandons_the_request() {
        let (ticket, waiter) = ticket::<()>();
        let error = waiter
            .wait(Duration::from_millis(10), Duration::from_secs(1))
            .await
            .unwrap_err();
        assert_eq!(error, NOT_PERFORMED);
        assert!(!ticket.start(), "an abandoned request must not run later");
    }

    #[tokio::test]
    async fn a_started_request_is_waited_for_past_the_queue_timeout() {
        let (ticket, waiter) = ticket::<u32>();
        assert!(ticket.start());
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            ticket.answer(Ok(5));
        });
        let answer = waiter
            .wait(Duration::from_millis(10), Duration::from_secs(5))
            .await;
        assert_eq!(answer, Ok(5));
    }

    fn click(selector: &str) -> (Request, Waiter<Value>) {
        let (ticket, waiter) = ticket();
        let request = Request::Pointer {
            pointer: Pointer::Click,
            selector: selector.to_owned(),
            ticket,
        };
        (request, waiter)
    }

    #[gpui::test]
    async fn the_window_skips_a_click_its_caller_gave_up_on(cx: &mut TestAppContext) {
        let (view, recorder, cx) = open(cx, WorkspaceModel::fixture(0));
        let (requests, receiver) = mpsc::unbounded_channel();
        let window = cx.window_handle();
        let weak = view.downgrade();
        cx.spawn(move |mut cx| async move { serve(receiver, window, weak, &mut cx).await })
            .detach();

        let (abandoned, waiter) = click(selector::NEW_THREAD_BUTTON);
        drop(waiter);
        requests.send(abandoned).ok();
        cx.run_until_parked();
        assert!(recorder.sent().is_empty(), "an abandoned click ran");

        let (live, waiter) = click(selector::NEW_THREAD_BUTTON);
        requests.send(live).ok();
        cx.run_until_parked();
        assert_eq!(recorder.sent().len(), 1);
        let answer = waiter.answer.await.unwrap();
        assert!(answer.is_ok(), "{answer:?}");
    }
}
