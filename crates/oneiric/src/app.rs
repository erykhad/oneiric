//! Wiring the thread list view to a connection. `main` and the click-through
//! tests build the window the same way.

use gpui::{App, AppContext as _, Entity, Window};
use oneiric_ui::view_model::{CommandOutcome, ThreadListModel};
use oneiric_ui::views::{ThreadListEvent, ThreadListView};

use crate::connection::{Connection, Update};

/// The thread list, with its [`ThreadListEvent::Submit`]s forwarded to
/// `connection` and the connection's updates applied as they arrive. Both the
/// event subscription and the update task end when the view is dropped.
pub fn thread_list(
    connection: Connection,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ThreadListView> {
    let Connection {
        commands,
        mut updates,
    } = connection;
    let view = cx.new(|cx| {
        cx.spawn_in(window, async move |this, cx| {
            while let Some(update) = updates.recv().await {
                let applied = this.update_in(cx, |view: &mut ThreadListView, window, cx| {
                    match update {
                        Update::Message(message) => view.model_mut().apply(&message),
                        Update::Status(status) => view.model_mut().set_status(status),
                        Update::Outcome(id, outcome) => {
                            view.command_outcome(id, outcome, window, cx);
                        }
                    }
                    cx.notify();
                });
                if applied.is_err() {
                    break;
                }
            }
        })
        .detach();
        ThreadListView::new(ThreadListModel::default(), window, cx)
    });
    window
        .subscribe(
            &view,
            cx,
            move |view, event: &ThreadListEvent, window, cx| {
                let ThreadListEvent::Submit { id, command } = event;
                if let Err(reason) = commands.send(*id, command.clone()) {
                    view.update(cx, |view, cx| {
                        view.command_outcome(*id, CommandOutcome::NotSent(reason), window, cx);
                    });
                }
            },
        )
        .detach();
    view
}
