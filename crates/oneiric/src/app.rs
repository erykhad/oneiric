//! The app's root view: the thread list wired to a connection, and the
//! settings window. The shipped binary, `oneiric-dev` and the click-through
//! tests all build it with [`AppView::new`].

use gpui::{
    App, AppContext as _, Bounds, Context, Entity, Focusable as _, IntoElement, ParentElement as _,
    Render, Styled as _, Subscription, Task, TitlebarOptions, Window, WindowBounds, WindowHandle,
    WindowOptions, actions,
};
use gpui::{FocusHandle, InteractiveElement as _, KeyBinding};
use gpui_component::Root;
use oneiric_ui::elements::frame_root;
use oneiric_ui::view_model::settings::SettingsModel;
use oneiric_ui::view_model::{CommandOutcome, ConnectionStatus, ThreadListModel};
use oneiric_ui::views::settings::{SETTINGS_WINDOW, SettingsEvent, SettingsView, TITLE};
use oneiric_ui::views::{ThreadListEvent, ThreadListView};

use crate::connection::{CommandSender, Connection, Update};

actions!(oneiric, [OpenSettings]);

/// The keystroke that opens the settings, as platforms have it.
pub const OPEN_SETTINGS_KEY: &str = if cfg!(target_os = "macos") {
    "cmd-,"
} else {
    "ctrl-,"
};

/// Bind the app's keys: [`OPEN_SETTINGS_KEY`] opens the settings.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new(OPEN_SETTINGS_KEY, OpenSettings, None)]);
}

/// Owns the thread list, the settings window's view and the connection: it
/// forwards what the views ask for to the connection thread and applies
/// the connection's updates as they arrive. Dropping it drops the
/// subscriptions and cancels the update task, which drops the connection's
/// ends, so the connection thread stops too.
pub struct AppView {
    thread_list: Entity<ThreadListView>,
    /// Kept while the settings window is closed, so it opens up to date.
    settings: Entity<SettingsView>,
    settings_window: Option<WindowHandle<Root>>,
    /// The settings window is being opened.
    opening_settings: bool,
    commands: CommandSender,
    /// Focused when the window opens, so the app's keys work before
    /// anything is clicked.
    focus: FocusHandle,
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
        let settings = cx.new(|cx| SettingsView::new(SettingsModel::default(), cx));
        let subscriptions = vec![
            cx.subscribe_in(&thread_list, window, Self::on_thread_list_event),
            cx.subscribe(&settings, Self::on_settings_event),
        ];
        let updates = cx.spawn_in(window, async move |this, cx| {
            while let Some(update) = updates.recv().await {
                let applied = this.update_in(cx, |this, window, cx| this.apply(update, window, cx));
                if applied.is_err() {
                    break;
                }
            }
        });
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self {
            thread_list,
            settings,
            focus,
            settings_window: None,
            opening_settings: false,
            commands,
            _subscriptions: subscriptions,
            _updates: updates,
        }
    }

    pub fn thread_list(&self) -> &Entity<ThreadListView> {
        &self.thread_list
    }

    pub fn settings(&self) -> &Entity<SettingsView> {
        &self.settings
    }

    /// The settings window, if it is open.
    pub fn settings_window(&self) -> Option<WindowHandle<Root>> {
        self.settings_window
    }

    /// Open the settings window, or bring it forward if it is open.
    pub fn open_settings(&mut self, cx: &mut Context<Self>) {
        if self.opening_settings {
            return;
        }
        if let Some(handle) = self.settings_window
            && handle
                .update(cx, |_, window, _| window.activate_window())
                .is_ok()
        {
            return;
        }
        let view = self.settings.clone();
        let bounds = Bounds::centered(None, SETTINGS_WINDOW, cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some(TITLE.into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let opening = cx.open_window(options, |window, cx| {
            window.focus(&view.focus_handle(cx), cx);
            cx.new(|cx| Root::new(view, window, cx))
        });
        self.opening_settings = true;
        cx.spawn(async move |this, cx| {
            let opened = opening.await;
            let _ = this.update(cx, |this, _| {
                this.opening_settings = false;
                match opened {
                    Ok(handle) => this.settings_window = Some(handle),
                    Err(err) => tracing::error!("could not open the settings window: {err:#}"),
                }
            });
        })
        .detach();
    }

    fn close_settings(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.settings_window.take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    }

    fn apply(&mut self, update: Update, window: &mut Window, cx: &mut Context<Self>) {
        match update {
            Update::Settings {
                settings,
                problems,
                version,
                ..
            } => self.settings.update(cx, |view, cx| {
                view.show(settings, problems, version, cx);
            }),
            Update::SettingOutcome(id, outcome) => self.settings.update(cx, |view, cx| {
                view.write_outcome(id, outcome, cx);
            }),
            Update::Connecting => self.set_status(ConnectionStatus::Connecting, cx),
            Update::Connected { reset } => {
                self.thread_list
                    .update(cx, |view, cx| view.connected(reset, cx));
                self.settings.update(cx, |view, cx| {
                    view.set_status(ConnectionStatus::Connected, cx);
                });
            }
            Update::Disconnected(reason) => {
                self.set_status(ConnectionStatus::Disconnected(reason), cx);
            }
            Update::ThreadList(threads) => self
                .thread_list
                .update(cx, |view, cx| view.show_threads(&threads, cx)),
            Update::ThreadUpserted(thread) => self
                .thread_list
                .update(cx, |view, cx| view.upsert(&thread, cx)),
            Update::Outcome(id, outcome) => self.thread_list.update(cx, |view, cx| {
                view.command_outcome(id, outcome, window, cx);
            }),
        }
    }

    fn set_status(&mut self, status: ConnectionStatus, cx: &mut Context<Self>) {
        self.thread_list
            .update(cx, |view, cx| view.set_status(status.clone(), cx));
        self.settings
            .update(cx, |view, cx| view.set_status(status, cx));
    }

    fn on_thread_list_event(
        &mut self,
        thread_list: &Entity<ThreadListView>,
        event: &ThreadListEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            ThreadListEvent::Submit { id, command } => {
                if let Err(reason) = self.commands.send(*id, command.clone()) {
                    thread_list.update(cx, |view, cx| {
                        view.command_outcome(*id, CommandOutcome::NotSent(reason), window, cx);
                    });
                }
            }
            ThreadListEvent::OpenSettings => self.open_settings(cx),
        }
    }

    fn on_settings_event(
        &mut self,
        settings: Entity<SettingsView>,
        event: &SettingsEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            SettingsEvent::Write { id, write } => {
                if let Err(reason) = self.commands.send_setting(*id, write.clone()) {
                    settings.update(cx, |view, cx| {
                        view.write_outcome(*id, CommandOutcome::NotSent(reason), cx);
                    });
                }
            }
            SettingsEvent::Close => self.close_settings(cx),
        }
    }
}

impl Render for AppView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        frame_root(cx)
            .track_focus(&self.focus)
            .size_full()
            .on_action(cx.listener(|this, _: &OpenSettings, _, cx| this.open_settings(cx)))
            .child(self.thread_list.clone())
    }
}
