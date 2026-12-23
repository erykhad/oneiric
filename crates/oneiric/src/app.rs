//! The app's root view: the workspace wired to a connection, the settings
//! window, and this app's own preferences (the theme). The shipped binary,
//! `oneiric-dev` and the click-through tests all build it with
//! [`AppView::new`].

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    App, AppContext as _, Bounds, Context, Entity, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, Styled as _, Subscription, Task, TitlebarOptions,
    Window, WindowBounds, WindowHandle, WindowOptions,
};
use gpui_component::Root;
use oneiric_protocol::{ThreadId, WireThread};
use oneiric_ui::elements::frame_root;
use oneiric_ui::keymap;
use oneiric_ui::preferences::{preferences, set_preferences};
use oneiric_ui::terminal::GridSize;
use oneiric_ui::theme;
use oneiric_ui::view_model::git_panel::GitPanelPreferences;
use oneiric_ui::view_model::keymap::Keymap;
use oneiric_ui::view_model::notifications::{
    About, Looking, NotificationPreferences, NotificationsModel,
};
use oneiric_ui::view_model::settings::scope::SettingsScope;
use oneiric_ui::view_model::settings::{SettingsChange, SettingsModel};
use oneiric_ui::view_model::terminal_preferences::TerminalPreferences;
use oneiric_ui::view_model::title_bar::TitleBarPreferences;
use oneiric_ui::view_model::updates::{AskedIn, InstallOutcome};
use oneiric_ui::view_model::{CommandOutcome, ConnectionStatus, ThemeId, WorkspaceModel};
use oneiric_ui::views::settings::{
    OpenSettings, SETTINGS_WINDOW, SETTINGS_WINDOW_MIN, SettingsEvent, SettingsView, TITLE,
    write_outcome,
};
use oneiric_ui::views::updates::confirm_restart;
use oneiric_ui::views::{self, WorkspaceEvent, WorkspaceView};

use crate::connection::{CommandSender, Connection, Update};
use crate::keymap_file::{KeymapError, KeymapFile};
use crate::notify;
use crate::pasted;
use crate::preferences::{Preferences, Save, SaveError};
use crate::relaunch::Relaunch;
use crate::unsent::UnsentFile;

/// Set the app's menus ([`views::app_menus`]: the title bar draws them on
/// Windows, macOS's menu bar shows them) and handle their Exit
/// ([`views::Quit`]), which needs no window.
pub fn set_menus(cx: &mut App) {
    cx.set_menus(views::app_menus());
    cx.on_action(|_: &views::Quit, cx| cx.quit());
}

/// The open settings window.
struct SettingsWindow {
    handle: WindowHandle<Root>,
    _events: [Subscription; 2],
}

/// Owns the workspace, the daemon's settings, the settings window, this
/// app's preferences and the connection: it forwards what the views ask
/// for to the connection thread, applies the connection's updates as they
/// arrive, and applies and keeps the theme the settings window chooses.
/// Once an update it was told of has gone through, it starts the app again
/// in the new version ([`Relaunch`]), which puts back what was written and
/// not sent ([`UnsentFile`]).
/// Dropping it drops
/// the subscriptions and cancels the update task, which drops the
/// connection's ends, so the connection thread stops too.
pub struct AppView {
    workspace: Entity<WorkspaceView>,
    /// The daemon's settings, kept while the window is closed, so it opens
    /// up to date.
    settings: Entity<SettingsModel>,
    settings_window: Option<SettingsWindow>,
    /// The threads' notifications.
    notifications: NotificationsModel,
    /// The daemon has sent its threads.
    loaded: bool,
    /// The thread to show once it has.
    opening: Option<ThreadId>,
    /// The settings window is being opened.
    opening_settings: bool,
    preferences: Preferences,
    /// The user's shortcuts as their file last had them.
    keymap_file: KeymapFile,
    /// How often a shortcut was changed here: what is read of the file
    /// from before the last change is out of date.
    keymap_changes: u64,
    /// The last write of the preferences or the shortcuts, which the next one waits for, so
    /// the file ends with the last choice.
    saving: Option<Task<()>>,
    commands: CommandSender,
    relaunch: Relaunch,
    /// What was written and not sent, over that.
    unsent: UnsentFile,
    /// The new version could not be started, and the user was asked to do
    /// it: what is not sent is kept as this window closes.
    restart_by_hand: bool,
    /// The new version was started and this one is quitting, which takes a
    /// moment: whatever comes in it starts no other.
    restarted: bool,
    _subscriptions: Vec<Subscription>,
    _updates: Task<()>,
}

impl AppView {
    /// The app over `connection`, in the theme `preferences` name and with
    /// the shortcuts of `keymap_file` (applied here, before the first
    /// frame); what `unsent` holds is put back once the threads are here.
    pub fn new(
        connection: Connection,
        preferences: Preferences,
        keymap_file: KeymapFile,
        unsent: UnsentFile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let Connection {
            commands,
            mut updates,
        } = connection;
        theme::set_theme(preferences.theme(), cx);
        set_preferences(preferences.terminal(), cx);
        set_preferences(preferences.title_bar(), cx);
        set_preferences(preferences.git_panel(), cx);
        set_preferences(preferences.notifications(), cx);
        let workspace = cx.new(|cx| WorkspaceView::new(WorkspaceModel::default(), window, cx));
        keymap::set(keymap_file.keymap().clone(), cx);
        let settings = cx.new(|_| {
            let mut settings = SettingsModel::default();
            settings.show_keymap_problems(keymap_file.problems().to_vec());
            settings
        });
        let subscriptions = vec![
            cx.subscribe_in(&workspace, window, Self::on_workspace_event),
            // Whatever selected another thread, the daemon follows it.
            cx.observe(&workspace, |this, workspace, cx| {
                if let Some(thread_id) = workspace.update(cx, |view, cx| view.follow_selected(cx)) {
                    this.commands.watch_transcript(thread_id);
                }
                // And whatever opened a subagent (or closed it).
                if let Some(subagent) = workspace.update(cx, |view, _| view.follow_subagent()) {
                    this.commands.watch_subagent(subagent);
                }
                // And whoever's terminals can be seen now.
                if let Some(thread_id) = workspace.update(cx, |view, cx| view.follow_terminals(cx))
                {
                    this.commands.watch_terminals(thread_id);
                }
                // And whatever showed the Pull requests panel, or opened
                // one of them (or hid it, or went back).
                if let Some(followed) = workspace.update(cx, |view, _| view.follow_pull_requests())
                {
                    this.commands.watch_pull_requests(followed);
                }
                // And whatever showed another project.
                if let Some(project_id) = workspace.update(cx, |view, _| view.follow_open_items()) {
                    this.commands.watch_open_items(project_id);
                }
            }),
            // Which key a shortcut is depends on the keyboard's layout.
            cx.on_keyboard_layout_change(|cx| keymap::set(keymap::current(cx), cx)),
            // Back from an editor, perhaps the keymap file's.
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.read_keymap_again(cx);
                }
            }),
            // A thread the user has come to see needs no notification.
            cx.observe_in(&workspace, window, |this, _, window, cx| {
                this.see_thread(window, cx);
            }),
            cx.observe_window_activation(window, Self::see_thread),
            // Quitting waits for the last save (within GPUI's shutdown
            // timeout), so a theme chosen just before is kept.
            cx.on_app_quit(|this: &mut Self, cx| {
                this.keep_for_restart_by_hand(cx);
                finish(this.saving.take())
            }),
        ];
        let app = cx.weak_entity();
        notify::on_click(window, cx, move |thread_id, window, cx| {
            let _ = app.update(cx, |this, cx| this.open_thread(thread_id, window, cx));
        });
        if let Some(earlier) = notify::earlier(cx) {
            cx.spawn_in(window, async move |this, cx| {
                if let Ok(threads) = earlier.await {
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.earlier_notifications(threads, window, cx);
                    });
                }
            })
            .detach();
        }
        let updates = cx.spawn_in(window, async move |this, cx| {
            while let Some(update) = updates.recv().await {
                let applied = this.update_in(cx, |this, window, cx| this.apply(update, window, cx));
                if applied.is_err() {
                    break;
                }
            }
        });
        // The settings window works through this view: without it, it
        // would show settings nobody updates and send writes nowhere.
        cx.on_release(|this: &mut Self, cx| {
            this.keep_for_restart_by_hand(cx);
            if let Some(open) = this.settings_window.take() {
                let handle = open.handle;
                cx.defer(move |cx| {
                    let _ = handle.update(cx, |_, window, _| window.remove_window());
                });
            }
            // The window closed before the app quit: a save still running
            // outlives this view, and quitting waits for it.
            if let Some(saving) = this.saving.take() {
                let mut saving = Some(saving);
                cx.on_app_quit(move |_| finish(saving.take())).detach();
            }
        })
        .detach();
        // So the app's keys work before anything is clicked: they are bound
        // where the workspace is.
        window.focus(&workspace.focus_handle(cx), cx);
        Self {
            workspace,
            settings,
            settings_window: None,
            notifications: NotificationsModel::default(),
            loaded: false,
            opening: None,
            opening_settings: false,
            preferences,
            keymap_file,
            keymap_changes: 0,
            saving: None,
            commands,
            relaunch: Relaunch::of_this_app(),
            unsent,
            restart_by_hand: false,
            restarted: false,
            _subscriptions: subscriptions,
            _updates: updates,
        }
    }

    /// Start the app again with `relaunch`, for a test that must not start
    /// one.
    pub fn set_relaunch(&mut self, relaunch: Relaunch) {
        self.relaunch = relaunch;
    }

    pub fn workspace(&self) -> &Entity<WorkspaceView> {
        &self.workspace
    }

    /// The daemon's settings, as the settings window shows them.
    pub fn settings(&self) -> &Entity<SettingsModel> {
        &self.settings
    }

    /// The settings window, if it is open.
    pub fn settings_window(&self) -> Option<WindowHandle<Root>> {
        self.settings_window.as_ref().map(|open| open.handle)
    }

    /// Open thread `id` where the user can see it, as soon as the daemon has
    /// sent it: they clicked its notification.
    pub fn open_thread(&mut self, id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        if !self.loaded {
            self.opening = Some(id);
            return;
        }
        self.workspace
            .update(cx, |view, cx| view.bring_up_thread(id, window, cx));
        notify::apply(self.notifications.seen(id), window, cx);
    }

    /// Open the settings window, or bring it forward if it is open.
    pub fn open_settings(&mut self, cx: &mut Context<Self>) {
        if self.opening_settings {
            return;
        }
        if let Some(open) = &self.settings_window
            && open
                .handle
                .update(cx, |_, window, _| window.activate_window())
                .is_ok()
        {
            return;
        }
        // Closed from its title bar: start again.
        self.settings_window = None;
        let model = self.settings.clone();
        // It opens on the user's own settings, whatever it last showed.
        model.update(cx, |model, _| model.set_scope(SettingsScope::AllProjects));
        let bounds = Bounds::centered(None, SETTINGS_WINDOW, cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(SETTINGS_WINDOW_MIN),
            titlebar: Some(TitlebarOptions {
                title: Some(TITLE.into()),
                // The window draws its own title bar.
                appears_transparent: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        // Its events are wired as the view is made, so nothing it asks for
        // before the window has finished opening is lost.
        let events = Rc::new(RefCell::new(None));
        let events_in_window = events.clone();
        let app = cx.weak_entity();
        let opening = cx.open_window(options, move |window, cx| {
            let view = cx.new(|cx| SettingsView::new(model, window, cx));
            window.focus(&view.focus_handle(cx), cx);
            let activated = app.clone();
            let activation = view.update(cx, |_, cx| {
                cx.observe_window_activation(window, move |_, window, cx| {
                    if window.is_window_active() {
                        let _ = activated.update(cx, |this, cx| this.read_keymap_again(cx));
                    }
                })
            });
            let asked = cx.subscribe(&view, move |view, event, cx| {
                let _ = app.update(cx, |this, cx| this.on_settings_event(view, event, cx));
            });
            *events_in_window.borrow_mut() = Some([asked, activation]);
            cx.new(|cx| Root::new(view, window, cx))
        });
        self.opening_settings = true;
        cx.spawn(async move |this, cx| {
            let opened = opening.await;
            let handle = opened.as_ref().ok().copied();
            let kept = this.update(cx, |this, _| {
                this.opening_settings = false;
                match (opened, events.borrow_mut().take()) {
                    (Ok(handle), Some(events)) => {
                        this.settings_window = Some(SettingsWindow {
                            handle,
                            _events: events,
                        });
                    }
                    (Ok(_), None) => tracing::error!("the settings window opened without its view"),
                    (Err(err), _) => {
                        tracing::error!("could not open the settings window: {err:#}");
                    }
                }
            });
            // The main window closed while this one opened: it has no owner.
            if kept.is_err()
                && let Some(handle) = handle
            {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            }
        })
        .detach();
    }

    /// Apply `theme` to every window and keep it for the next start. It
    /// applies even when it cannot be kept; the settings window says why
    /// until a theme is kept. Saves run in order, so the last one's result
    /// is the one shown.
    fn choose_theme(&mut self, theme: ThemeId, cx: &mut Context<Self>) {
        theme::set_theme(theme, cx);
        let save = self.preferences.set_theme(theme);
        self.keep(save, SettingsModel::theme_saved, cx);
    }

    /// Apply `preferences` to every terminal and keep them, as the theme.
    fn choose_terminal(&mut self, preferences: TerminalPreferences, cx: &mut Context<Self>) {
        let save = self.preferences.set_terminal(&preferences);
        set_preferences(preferences, cx);
        self.keep(save, SettingsModel::terminal_saved, cx);
    }

    /// Apply `preferences` to the title bar and keep them, as the theme.
    fn choose_title_bar(&mut self, preferences: TitleBarPreferences, cx: &mut Context<Self>) {
        let save = self.preferences.set_title_bar(&preferences);
        set_preferences(preferences, cx);
        self.keep(save, SettingsModel::window_layout_saved, cx);
    }

    /// Apply `preferences` to the git panel and keep them, as the theme:
    /// the settings window chose them, or the panel's View Options menu.
    fn choose_git_panel(&mut self, preferences: GitPanelPreferences, cx: &mut Context<Self>) {
        let save = self.preferences.set_git_panel(&preferences);
        set_preferences(preferences, cx);
        self.keep(save, SettingsModel::window_layout_saved, cx);
    }

    /// Put `keymap` in effect in every window and keep it, as the theme. A
    /// file changed by hand meanwhile wins: its shortcuts are used instead.
    fn choose_keymap(&mut self, keymap: Keymap, cx: &mut Context<Self>) {
        let save = self.keymap_file.set(&keymap);
        use_keymap(keymap, cx);
        self.keymap_changes += 1;
        let save = match save {
            Ok(save) => save,
            Err(err) => return self.keymap_saved(&Err(err), cx),
        };
        let (changes, path) = (self.keymap_changes, self.keymap_file.path().to_path_buf());
        let previous = self.saving.take();
        self.saving = Some(cx.spawn(async move |this, cx| {
            if let Some(previous) = previous {
                previous.await;
            }
            let (result, file) = cx
                .background_spawn(async move {
                    let result = save.run();
                    let file = result.is_err().then(|| KeymapFile::read(path));
                    (result, file)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.keymap_saved(&result, cx);
                let Some(file) = file.filter(|_| this.keymap_changes == changes) else {
                    return;
                };
                if matches!(result, Err(KeymapError::Changed)) {
                    this.use_keymap_file(file, cx);
                } else {
                    // The shortcuts stay as chosen; the next change is one
                    // of the file as it is.
                    this.keymap_file = file;
                }
            });
        }));
    }

    fn keymap_saved(&mut self, result: &Result<(), KeymapError>, cx: &mut Context<Self>) {
        if let Err(err) = result {
            tracing::warn!("a shortcut was not saved: {err}");
        }
        let result = result.as_ref().map_err(ToString::to_string).copied();
        self.settings.update(cx, |model, cx| {
            model.keymap_saved(result);
            cx.notify();
        });
    }

    /// Use the keymap file if it was changed by hand since it was read.
    fn read_keymap_again(&mut self, cx: &mut Context<Self>) {
        let (changes, path) = (self.keymap_changes, self.keymap_file.path().to_path_buf());
        let previous = self.saving.take();
        self.saving = Some(cx.spawn(async move |this, cx| {
            if let Some(previous) = previous {
                previous.await;
            }
            let file = cx
                .background_spawn(async move { KeymapFile::read(path) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.keymap_changes == changes && !file.is_same(&this.keymap_file) {
                    this.use_keymap_file(file, cx);
                }
            });
        }));
    }

    fn use_keymap_file(&mut self, file: KeymapFile, cx: &mut Context<Self>) {
        use_keymap(file.keymap().clone(), cx);
        self.settings.update(cx, |model, cx| {
            model.show_keymap_problems(file.problems().to_vec());
            cx.notify();
        });
        self.keymap_file = file;
    }

    /// Show the notifications `preferences` ask for and keep them, as the
    /// theme. Turned off, those already shown go.
    fn choose_notifications(
        &mut self,
        preferences: NotificationPreferences,
        cx: &mut Context<Self>,
    ) {
        if !preferences.show {
            for change in self.notifications.dismiss_all() {
                notify::show(change, false, cx);
            }
        }
        let save = self.preferences.set_notifications(&preferences);
        set_preferences(preferences, cx);
        self.keep(save, SettingsModel::notifications_saved, cx);
    }

    /// What the user can see of the app now.
    fn looking(&self, window: &Window, cx: &mut Context<Self>) -> Looking {
        let active = window.is_window_active();
        let settings = self.settings_window.as_ref().is_some_and(|open| {
            let active = open
                .handle
                .update(cx, |_, window, _| window.is_window_active());
            active.unwrap_or(false)
        });
        let on_screen = self.workspace.read(cx).model().thread_on_screen();
        Looking {
            in_front: active || settings,
            at: on_screen.filter(|_| active),
        }
    }

    /// The system still shows an earlier run's notifications of `threads`.
    fn earlier_notifications(
        &mut self,
        threads: Vec<ThreadId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let model = self.workspace.read(cx).model();
        let changes = self
            .notifications
            .left_by_earlier_run(threads, |id| model.in_archive(id));
        notify::apply(changes, window, cx);
        // Turned off, or come to see, before the system said so.
        if !preferences::<NotificationPreferences>(cx).show {
            notify::apply(self.notifications.dismiss_all(), window, cx);
        }
        self.see_thread(window, cx);
    }

    /// Take back the notification of the thread the user looks at.
    fn see_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let seen = self.looking(window, cx).at;
        let dismissed = seen.and_then(|id| self.notifications.seen(id));
        notify::apply(dismissed, window, cx);
    }

    /// Tell the user of what is new in `thread`, whose row the workspace
    /// has by now.
    fn tell_of(&mut self, thread: &WireThread, window: &mut Window, cx: &mut Context<Self>) {
        let looking = self.looking(window, cx);
        let about = about(self.workspace.read(cx).model(), thread.thread_id);
        let preferences = preferences(cx);
        let change = self
            .notifications
            .thread_changed(thread, about, looking, &preferences);
        notify::apply(change, window, cx);
    }

    /// [`Self::tell_of`] for every thread at once.
    fn tell_of_all(&mut self, threads: &[WireThread], window: &mut Window, cx: &mut Context<Self>) {
        let looking = self.looking(window, cx);
        let preferences = preferences(cx);
        let model = self.workspace.read(cx).model();
        let changes =
            self.notifications
                .show_snapshot(threads, |id| about(model, id), looking, &preferences);
        notify::apply(changes, window, cx);
    }

    /// Write this app's preferences, after any write still running, and
    /// have `told` say how that went.
    fn keep(
        &mut self,
        save: Result<Save, SaveError>,
        told: fn(&mut SettingsModel, Result<(), String>),
        cx: &mut Context<Self>,
    ) {
        let save = match save {
            Ok(save) => save,
            Err(err) => return self.preferences_saved(Err(err), told, cx),
        };
        let previous = self.saving.take();
        self.saving = Some(cx.spawn(async move |this, cx| {
            if let Some(previous) = previous {
                previous.await;
            }
            let result = cx.background_spawn(async move { save.run() }).await;
            let _ = this.update(cx, |this, cx| this.preferences_saved(result, told, cx));
        }));
    }

    fn preferences_saved(
        &mut self,
        result: Result<(), SaveError>,
        told: fn(&mut SettingsModel, Result<(), String>),
        cx: &mut Context<Self>,
    ) {
        if let Err(err) = &result {
            tracing::warn!("a preference was not saved: {err}");
        }
        self.settings.update(cx, |model, cx| {
            told(model, result.map_err(|err| err.to_string()));
            cx.notify();
        });
    }

    fn close_settings(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = self.settings_window.take() {
            let _ = open
                .handle
                .update(cx, |_, window, _| window.remove_window());
        }
    }

    /// Restart to update, as asked for in `asked_in`; with `ask`, the
    /// daemon first says whether that interrupts anything.
    fn install_update(&mut self, asked_in: AskedIn, ask: bool) {
        self.commands.install_update(asked_in, ask);
    }

    /// What became of a restart to update: said, or asked about, in the
    /// window it was asked for in.
    fn install_answered(
        &mut self,
        asked_in: AskedIn,
        outcome: InstallOutcome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match outcome {
            // The daemon says so to every window.
            InstallOutcome::Started => {}
            // Not known, because the daemon went for it: no failure.
            InstallOutcome::NotStarted(_) if self.updating(cx) => {}
            InstallOutcome::NotStarted(reason) => match asked_in {
                AskedIn::Workspace => self
                    .workspace
                    .update(cx, |view, cx| view.update_not_started(&reason, cx)),
                AskedIn::Settings => self.settings.update(cx, |model, cx| {
                    model.update_not_started(&reason);
                    cx.notify();
                }),
            },
            InstallOutcome::WouldInterrupt(threads) => {
                let app = cx.weak_entity();
                let confirmed = move |cx: &mut App| {
                    let _ = app.update(cx, |this, _| this.install_update(asked_in, false));
                };
                let settings = self
                    .settings_window
                    .as_ref()
                    .filter(|_| asked_in == AskedIn::Settings);
                let asked = settings.is_some_and(|open| {
                    let confirmed = confirmed.clone();
                    open.handle
                        .update(cx, |_, window, cx| {
                            confirm_restart(threads, confirmed, window, cx);
                        })
                        .is_ok()
                });
                // Asked for here, or in a window closed since.
                if !asked {
                    confirm_restart(threads, confirmed, window, cx);
                }
            }
        }
    }

    fn updating(&self, cx: &App) -> bool {
        let view = self.workspace.read(cx);
        view.model().updates().installing().is_some()
    }

    /// While an update is under way: once it has gone through, start the
    /// app again in the new version and quit. What is not sent goes along;
    /// if it cannot be written down, this window stays, which has it.
    fn follow_update(&mut self, cx: &mut Context<Self>) {
        if self.restarted || !self.updating(cx) {
            return;
        }
        let keep = || self.unsent.keep(&self.workspace.read(cx).unsent(cx));
        match self.relaunch.into_current_version(keep) {
            Ok(true) => {
                self.restarted = true;
                cx.quit();
            }
            Ok(false) => {}
            Err(err) => {
                self.restart_by_hand = true;
                self.unsent.forget();
                tracing::error!("the app was not started again: {err}");
                self.workspace
                    .update(cx, |view, cx| view.not_restarted(&err.to_string(), cx));
            }
        }
    }

    fn keep_for_restart_by_hand(&self, cx: &App) {
        if self.restart_by_hand
            && let Err(err) = self.unsent.keep(&self.workspace.read(cx).unsent(cx))
        {
            tracing::error!("what was not sent is lost: {err}");
        }
    }

    fn apply(&mut self, update: Update, window: &mut Window, cx: &mut Context<Self>) {
        // Before what it says: a daemon of the new version ends the update.
        if matches!(
            update,
            Update::Connected { .. } | Update::Disconnected(_) | Update::Oneiric(_)
        ) {
            self.follow_update(cx);
        }
        match update {
            Update::Settings {
                settings,
                version,
                status,
                problems,
                projects,
            } => {
                self.workspace
                    .update(cx, |view, cx| view.set_settings(&settings, &projects, cx));
                self.settings.update(cx, |model, cx| {
                    model.show(settings, version, status, problems);
                    model.show_projects(projects);
                    cx.notify();
                });
            }
            Update::SettingOutcome(id, outcome) => write_outcome(&self.settings, id, outcome, cx),
            Update::Connecting => self.set_status(ConnectionStatus::Connecting, cx),
            Update::Connected { reset, machine } => {
                let host = machine.host.clone();
                self.settings.update(cx, |model, _| model.set_machine(host));
                if reset {
                    notify::apply(self.notifications.reset(), window, cx);
                }
                self.workspace
                    .update(cx, |view, cx| view.connected(reset, machine, cx));
                self.set_settings_status(ConnectionStatus::Connected, cx);
            }
            Update::Disconnected(reason) => {
                self.set_status(ConnectionStatus::Disconnected(reason), cx);
            }
            Update::Snapshot { projects, threads } => {
                self.workspace.update(cx, |view, cx| {
                    view.show_snapshot(&projects, &threads, window, cx);
                    self.unsent
                        .restore(|unsent| view.restore_unsent(unsent, window, cx));
                });
                self.list_projects(cx);
                self.tell_of_all(&threads, window, cx);
                self.loaded = true;
                if let Some(id) = self.opening.take() {
                    self.open_thread(id, window, cx);
                }
            }
            Update::ProjectUpserted(project) => {
                self.workspace
                    .update(cx, |view, cx| view.upsert_project(&project, cx));
                self.list_projects(cx);
                let model = self.workspace.read(cx).model();
                let changes = self
                    .notifications
                    .project_changed(|id| model.in_archive(id));
                notify::apply(changes, window, cx);
            }
            Update::ThreadUpserted(thread) => {
                self.workspace
                    .update(cx, |view, cx| view.upsert_thread(&thread, window, cx));
                self.tell_of(&thread, window, cx);
            }
            Update::ProjectRemoved(id) => {
                self.workspace
                    .update(cx, |view, cx| view.remove_project(id, cx));
                self.list_projects(cx);
            }
            Update::ThreadRemoved(id) => {
                self.workspace
                    .update(cx, |view, cx| view.remove_thread(id, cx));
                notify::apply(self.notifications.remove(id), window, cx);
            }
            Update::Outcome(id, outcome) => self.workspace.update(cx, |view, cx| {
                view.command_outcome(id, outcome, window, cx);
            }),
            Update::CommitDraft { thread_id, draft } => self.workspace.update(cx, |view, cx| {
                view.commit_draft(thread_id, draft, window, cx);
            }),
            Update::StartPoints { search, found } => self
                .workspace
                .update(cx, |view, cx| view.start_points(search, found, cx)),
            Update::FilesFound { id, found } => self
                .workspace
                .update(cx, |view, cx| view.files_found(id, found, cx)),
            Update::CommandsListed { id, found } => self
                .workspace
                .update(cx, |view, cx| view.commands_listed(id, found, cx)),
            Update::ImageSaved { id, saved } => self
                .workspace
                .update(cx, |view, cx| view.image_saved(id, saved, cx)),
            Update::Usage(usage) => self
                .workspace
                .update(cx, |view, cx| view.set_usage(usage, cx)),
            Update::Providers(providers) => {
                self.workspace
                    .update(cx, |view, cx| view.set_providers(&providers, cx));
                self.settings.update(cx, |model, cx| {
                    model.show_providers(providers);
                    cx.notify();
                });
            }
            Update::Github(github) => {
                self.workspace
                    .update(cx, |view, cx| view.set_github(&github, cx));
                self.settings.update(cx, |model, cx| {
                    model.show_github(github);
                    cx.notify();
                });
            }
            Update::Oneiric(update) => {
                self.workspace
                    .update(cx, |view, cx| view.show_update(&update, cx));
                self.settings.update(cx, |model, cx| {
                    model.show_update(update);
                    cx.notify();
                });
            }
            Update::InstallUpdate(asked_in, outcome) => {
                self.install_answered(asked_in, outcome, window, cx);
            }
            Update::TranscriptPage {
                thread_id,
                before,
                seq,
                turns,
                earlier,
            } => self.workspace.update(cx, |view, cx| {
                view.transcript_page(thread_id, before, seq, turns, earlier, cx);
            }),
            Update::TranscriptChanged {
                thread_id,
                seq,
                change,
            } => self.workspace.update(cx, |view, cx| {
                view.transcript_changed(thread_id, seq, *change, cx);
            }),
            Update::TranscriptStreaming {
                thread_id,
                turn,
                streaming,
            } => self.workspace.update(cx, |view, cx| {
                view.transcript_streaming(thread_id, turn, streaming, cx);
            }),
            Update::Tasks {
                thread_id,
                seq,
                tasks,
            } => self
                .workspace
                .update(cx, |view, cx| view.tasks(thread_id, seq, tasks, cx)),
            Update::GitStatus { thread_id, status } => self
                .workspace
                .update(cx, |view, cx| view.git_status(thread_id, status, cx)),
            Update::Changes {
                request_id,
                thread_id,
                source,
                changes,
            } => self.workspace.update(cx, |view, cx| {
                view.changes_read(request_id, thread_id, source, changes, cx);
            }),
            Update::ChangeSources { thread_id, sources } => {
                self.workspace.update(cx, |view, cx| {
                    view.change_sources(thread_id, sources, window, cx)
                })
            }
            Update::TaskChanged {
                thread_id,
                seq,
                task,
            } => self
                .workspace
                .update(cx, |view, cx| view.task_changed(thread_id, seq, task, cx)),
            Update::PullRequests { thread_id, list } => self
                .workspace
                .update(cx, |view, cx| view.pull_requests(thread_id, list, cx)),
            Update::OpenItems { project_id, items } => self
                .workspace
                .update(cx, |view, cx| view.set_open_items(project_id, items, cx)),
            Update::PullRequestActed { key, id, outcome } => {
                self.workspace.update(cx, |view, cx| {
                    view.pull_request_acted(key, id, outcome, cx);
                })
            }
            Update::PullRequestOptions { id, options } => self.workspace.update(cx, |view, cx| {
                view.pull_request_options(id, options, window, cx);
            }),
            Update::PullRequestChanges {
                thread_id,
                number,
                changes,
            } => self.workspace.update(cx, |view, cx| {
                view.pull_request_changes(thread_id, number, *changes, cx);
            }),
            Update::PullRequest {
                thread_id,
                number,
                view,
            } => self.workspace.update(cx, |workspace, cx| {
                workspace.pull_request(thread_id, number, *view, cx);
            }),
            Update::SubagentTranscript {
                thread_id,
                task_id,
                seq,
                prompt,
                entries,
            } => self.workspace.update(cx, |view, cx| {
                view.subagent_transcript(thread_id, &task_id, seq, prompt, entries, cx);
            }),
            Update::SubagentChanged {
                thread_id,
                task_id,
                seq,
                entry,
            } => self.workspace.update(cx, |view, cx| {
                view.subagent_changed(thread_id, &task_id, seq, entry, cx);
            }),
            Update::Terminals {
                thread_id,
                terminals,
            } => self.workspace.update(cx, |view, cx| {
                view.terminals(thread_id, terminals, window, cx);
            }),
            Update::TerminalScreen {
                terminal_id,
                columns,
                lines,
                scrollback,
                text,
                blocks,
            } => self.workspace.update(cx, |view, cx| {
                let size = GridSize { columns, lines };
                view.terminal_screen(terminal_id, size, scrollback, &text, blocks, cx);
            }),
            Update::TerminalOutput {
                terminal_id,
                text,
                blocks,
                bell,
            } => self.workspace.update(cx, |view, cx| {
                view.terminal_output(terminal_id, &text, blocks, bell, window, cx);
            }),
            Update::TerminalReply { thread_id, reply } => {
                self.workspace.update(cx, |view, cx| {
                    view.terminal_reply(thread_id, reply, window, cx);
                });
            }
            Update::Scripts {
                thread_id,
                scripts,
                problem,
            } => self
                .workspace
                .update(cx, |view, cx| view.scripts(thread_id, scripts, problem, cx)),
        }
    }

    /// The projects changed: the settings window offers those there are now.
    fn list_projects(&mut self, cx: &mut Context<Self>) {
        let projects = self.workspace.read(cx).model().projects().to_vec();
        self.settings.update(cx, |model, cx| {
            model.set_projects(&projects);
            cx.notify();
        });
    }

    fn set_status(&mut self, status: ConnectionStatus, cx: &mut Context<Self>) {
        self.workspace
            .update(cx, |view, cx| view.set_status(status.clone(), cx));
        self.set_settings_status(status, cx);
    }

    fn set_settings_status(&mut self, status: ConnectionStatus, cx: &mut Context<Self>) {
        self.settings.update(cx, |model, cx| {
            model.set_status(status);
            cx.notify();
        });
    }

    fn on_workspace_event(
        &mut self,
        workspace: &Entity<WorkspaceView>,
        event: &WorkspaceEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            WorkspaceEvent::Submit { id, command } => {
                if let Err(reason) = self.commands.send(*id, command.clone()) {
                    workspace.update(cx, |view, cx| {
                        view.command_outcome(*id, CommandOutcome::NotSent(reason), window, cx);
                    });
                }
            }
            WorkspaceEvent::Terminal(request) => self.commands.terminal(request.clone()),
            WorkspaceEvent::DraftCommitMessage { thread_id } => {
                self.commands.draft_commit_message(*thread_id);
            }
            WorkspaceEvent::RefreshPullRequests => self.commands.refresh_pull_requests(),
            WorkspaceEvent::ReadMoreOpenItems { project_id, kind } => {
                self.commands.read_more_open_items(*project_id, *kind);
            }
            WorkspaceEvent::ActOnPullRequest(request) => {
                if let Err(reason) = self.commands.act_on_pull_request(request.clone()) {
                    let (key, id) = ((request.thread_id, request.number), request.id);
                    workspace.update(cx, |view, cx| {
                        view.pull_request_acted(key, id, CommandOutcome::NotSent(reason), cx);
                    });
                }
            }
            WorkspaceEvent::ReadPullRequestOptions(request) => {
                if let Err(reason) = self.commands.read_pull_request_options(request.clone()) {
                    let options = Err(CommandOutcome::NotSent(reason));
                    workspace.update(cx, |view, cx| {
                        view.pull_request_options(request.id, options, window, cx);
                    });
                }
            }
            WorkspaceEvent::FindStartPoints {
                search,
                project_id,
                kind,
                query,
            } => {
                self.commands
                    .find_start_points(*search, *project_id, *kind, query.clone());
            }
            WorkspaceEvent::FindFiles { id, place, query } => {
                self.commands.find_files(*id, *place, query.clone());
            }
            WorkspaceEvent::ListCommands { id, place } => {
                self.commands.list_commands(*id, *place);
            }
            WorkspaceEvent::SaveImage {
                id,
                media_type,
                bytes,
            } => {
                let (id, media_type, bytes) = (*id, media_type.clone(), bytes.clone());
                let commands = self.commands.clone();
                let workspace = workspace.downgrade();
                cx.spawn(async move |_, cx| {
                    let ready = cx
                        .background_spawn(async move { pasted::ready(media_type, bytes) })
                        .await;
                    match ready {
                        Ok((media_type, bytes)) => commands.save_image(id, media_type, bytes),
                        Err(problem) => {
                            let _ = workspace
                                .update(cx, |view, cx| view.image_saved(id, Err(problem), cx));
                        }
                    }
                })
                .detach();
            }
            WorkspaceEvent::Reconnect => self.commands.reconnect(),
            WorkspaceEvent::ChangeGitPanel(preferences) => {
                self.choose_git_panel(*preferences, cx);
            }
            WorkspaceEvent::InstallUpdate => self.install_update(AskedIn::Workspace, true),
            WorkspaceEvent::ReadTranscript { thread_id, before } => {
                self.commands.read_transcript(*thread_id, *before);
            }
            WorkspaceEvent::ReadChanges {
                request_id,
                thread_id,
                source,
            } => {
                self.commands
                    .read_changes(*request_id, *thread_id, source.clone());
            }
            WorkspaceEvent::ReadChangeSources { thread_id } => {
                self.commands.read_change_sources(*thread_id);
            }
            WorkspaceEvent::StageFiles {
                thread_id,
                paths,
                staged,
            } => self
                .commands
                .stage_files(*thread_id, paths.clone(), *staged),
        }
    }

    fn on_settings_event(
        &mut self,
        _view: Entity<SettingsView>,
        event: &SettingsEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            SettingsEvent::Change(SettingsChange::Write { id, write }) => {
                if let Err(reason) = self.commands.send_setting(*id, write.clone()) {
                    write_outcome(&self.settings, *id, CommandOutcome::NotSent(reason), cx);
                }
            }
            SettingsEvent::Change(SettingsChange::Theme(theme)) => self.choose_theme(*theme, cx),
            SettingsEvent::Change(SettingsChange::Terminal(preferences)) => {
                self.choose_terminal(preferences.clone(), cx);
            }
            SettingsEvent::Change(SettingsChange::TitleBar(preferences)) => {
                self.choose_title_bar(*preferences, cx);
            }
            SettingsEvent::Change(SettingsChange::GitPanel(preferences)) => {
                self.choose_git_panel(*preferences, cx);
            }
            SettingsEvent::Change(SettingsChange::Keymap(keymap)) => {
                self.choose_keymap(keymap.clone(), cx);
            }
            SettingsEvent::Change(SettingsChange::Notifications(preferences)) => {
                self.choose_notifications(*preferences, cx);
            }
            SettingsEvent::Change(SettingsChange::CheckProviders) => {
                // A stopped connection thread is already reported as
                // disconnected, which the card says.
                if let Err(reason) = self.commands.check_providers() {
                    tracing::debug!(reason, "check again not sent");
                }
            }
            SettingsEvent::Change(SettingsChange::CheckForUpdates) => {
                self.commands.check_for_updates();
            }
            SettingsEvent::Change(SettingsChange::InstallUpdate) => {
                self.install_update(AskedIn::Settings, true);
            }
            SettingsEvent::Close => self.close_settings(cx),
        }
    }
}

/// Put `keymap` in effect, also in macOS's menu bar, which shows each
/// item's keys as they were when it was set.
fn use_keymap(keymap: Keymap, cx: &mut App) {
    keymap::set(keymap, cx);
    if cfg!(target_os = "macos") {
        cx.set_menus(views::app_menus());
    }
}

/// What `model` knows of thread `id` that a notification needs.
fn about(model: &WorkspaceModel, id: ThreadId) -> About {
    About {
        project: model.project_of(id),
        archived: model.in_archive(id),
    }
}

/// A future that ends when `saving` has, for a quit handler.
async fn finish(saving: Option<Task<()>>) {
    if let Some(saving) = saving {
        saving.await;
    }
}

impl Render for AppView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        frame_root(cx)
            .size_full()
            .on_action(cx.listener(|this, _: &OpenSettings, _, cx| this.open_settings(cx)))
            .child(self.workspace.clone())
    }
}
