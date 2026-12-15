//! Wiring the thread list view to a connection. `main` and the click-through
//! tests build the window the same way.

use std::rc::Rc;

use gpui::{App, AppContext as _, Entity, Window};
use oneiric_ui::view_model::ThreadListModel;
use oneiric_ui::views::ThreadListView;

use crate::connection::{Connection, Update};

/// The thread list, sending its commands to `connection` and applying the
/// connection's updates as they arrive. The update task holds the view
/// weakly and ends when the view is dropped.
pub fn thread_list(
    connection: Connection,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ThreadListView> {
    let Connection {
        commands,
        mut updates,
    } = connection;
    cx.new(|cx| {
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
        ThreadListView::new(ThreadListModel::default(), Rc::new(commands), window, cx)
    })
}
