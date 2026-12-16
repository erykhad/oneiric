//! The app's root view: the thread list wired to a connection. The shipped
//! binary, `oneiric-dev` and the click-through tests all build it with
//! [`AppView::new`].

use gpui::{
    AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _,
    Subscription, Task, Window,
};
use oneiric_ui::elements::frame_root;
use oneiric_ui::view_model::{CommandOutcome, ConnectionStatus, ThreadListModel};
use oneiric_ui::views::{ThreadListEvent, ThreadListView};

use crate::connection::{CommandSender, Connection, Update};

/// Owns the thread list and its connection: it forwards the list's
/// [`ThreadListEvent::Submit`]s to the connection thread and applies the
/// connection's updates as they arrive. Dropping it drops the subscription
/// and cancels the update task, which drops the connection's ends, so the
/// connection thread stops too.
pub struct AppView {
    thread_list: Entity<ThreadListView>,
    commands: CommandSender,
    _subscriptions: Vec<Subscription>,
    _updates: Task<()>,
}

impl AppView {
    pub fn new(connection: Connection, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let Connection {
            commands,
            mut updates,
        } = connection;
        let thread_list = cx.new(|cx| ThreadListView::new(ThreadListModel::default(), window, cx));
        let subscriptions = vec![cx.subscribe_in(&thread_list, window, Self::on_thread_list_event)];
        let updates = cx.spawn_in(window, async move |this, cx| {
            while let Some(update) = updates.recv().await {
                let applied = this.update_in(cx, |this, window, cx| this.apply(update, window, cx));
                if applied.is_err() {
                    break;
                }
            }
        });
        Self {
            thread_list,
            commands,
            _subscriptions: subscriptions,
            _updates: updates,
        }
    }

    pub fn thread_list(&self) -> &Entity<ThreadListView> {
        &self.thread_list
    }

    fn apply(&mut self, update: Update, window: &mut Window, cx: &mut Context<Self>) {
        self.thread_list.update(cx, |view, cx| match update {
            Update::Connecting => view.set_status(ConnectionStatus::Connecting, cx),
            Update::Connected { reset } => view.connected(reset, cx),
            Update::Disconnected(reason) => {
                view.set_status(ConnectionStatus::Disconnected(reason), cx);
            }
            Update::ThreadList(threads) => view.show_threads(&threads, cx),
            Update::ThreadUpserted(thread) => view.upsert(&thread, cx),
            Update::Outcome(id, outcome) => view.command_outcome(id, outcome, window, cx),
        });
    }

    fn on_thread_list_event(
        &mut self,
        thread_list: &Entity<ThreadListView>,
        event: &ThreadListEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ThreadListEvent::Submit { id, command } = event;
        if let Err(reason) = self.commands.send(*id, command.clone()) {
            thread_list.update(cx, |view, cx| {
                view.command_outcome(*id, CommandOutcome::NotSent(reason), window, cx);
            });
        }
    }
}

impl Render for AppView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        frame_root(cx).size_full().child(self.thread_list.clone())
    }
}
