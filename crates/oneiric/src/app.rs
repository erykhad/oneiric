//! Wiring the thread list view to a connection. `main` and the click-through
//! tests build the window the same way.

use std::rc::Rc;

use gpui::{App, AppContext as _, Entity, Window};
use oneiric_ui::view_model::ThreadListModel;
use oneiric_ui::views::ThreadListView;

use crate::connection::{Connection, Update};

/// The thread list, sending its commands to `connection` and applying the
/// connection's updates as they arrive.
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
        cx.spawn(async move |this, cx| {
            while let Some(update) = updates.recv().await {
                let applied = this.update(cx, |view: &mut ThreadListView, cx| {
                    let model = view.model_mut();
                    match update {
                        Update::Message(message) => model.apply(&message),
                        Update::Status(status) => model.set_status(status),
                        Update::NotSent(reason) => model.command_not_sent(reason),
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
