//! The app's root view: the workspace wired to a connection. The shipped
//! binary, `oneiric-dev` and the click-through tests all build it with
//! [`AppView::new`].

use gpui::{
    AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _,
    Subscription, Task, Window,
};
use oneiric_ui::elements::frame_root;
use oneiric_ui::view_model::{CommandOutcome, ConnectionStatus, WorkspaceModel};
use oneiric_ui::views::{WorkspaceEvent, WorkspaceView};

use crate::connection::{CommandSender, Connection, Update};

/// Owns the workspace and its connection: it forwards the workspace's
/// [`WorkspaceEvent::Submit`]s to the connection thread and applies the
/// connection's updates as they arrive. Dropping it drops the subscription
/// and cancels the update task, which drops the connection's ends, so the
/// connection thread stops too.
pub struct AppView {
    workspace: Entity<WorkspaceView>,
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
        let workspace = cx.new(|cx| WorkspaceView::new(WorkspaceModel::default(), window, cx));
        let subscriptions = vec![cx.subscribe_in(&workspace, window, Self::on_workspace_event)];
        let updates = cx.spawn_in(window, async move |this, cx| {
            while let Some(update) = updates.recv().await {
                let applied = this.update_in(cx, |this, window, cx| this.apply(update, window, cx));
                if applied.is_err() {
                    break;
                }
            }
        });
        Self {
            workspace,
            commands,
            _subscriptions: subscriptions,
            _updates: updates,
        }
    }

    pub fn workspace(&self) -> &Entity<WorkspaceView> {
        &self.workspace
    }

    fn apply(&mut self, update: Update, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace.update(cx, |view, cx| match update {
            Update::Connecting => view.set_status(ConnectionStatus::Connecting, cx),
            Update::Connected { reset } => view.connected(reset, cx),
            Update::Disconnected(reason) => {
                view.set_status(ConnectionStatus::Disconnected(reason), cx);
            }
            Update::Snapshot { projects, threads } => view.show_snapshot(&projects, &threads, cx),
            Update::ProjectUpserted(project) => view.upsert_project(&project, cx),
            Update::ThreadUpserted(thread) => view.upsert_thread(&thread, cx),
            Update::Outcome(id, outcome) => view.command_outcome(id, outcome, window, cx),
        });
    }

    fn on_workspace_event(
        &mut self,
        workspace: &Entity<WorkspaceView>,
        event: &WorkspaceEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let WorkspaceEvent::Submit { id, command } = event;
        if let Err(reason) = self.commands.send(*id, command.clone()) {
            workspace.update(cx, |view, cx| {
                view.command_outcome(*id, CommandOutcome::NotSent(reason), window, cx);
            });
        }
    }
}

impl Render for AppView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        frame_root(cx).size_full().child(self.workspace.clone())
    }
}
