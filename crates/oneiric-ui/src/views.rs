//! GPUI views. Keep logic out of here; put it in the view-model.
//!
//! [`WorkspaceView`] is the window, laid out as the design canvas's
//! workspace artboard: three panes side by side, built from
//! [`crate::components`] and sized with gpui-component's resizable panel
//! group. The sidebars keep the width they are given when the window
//! resizes; the centre takes the rest.
//!
//! - Left: the logo, the app's name and the button that collapses the
//!   sidebar, then the projects with their threads ([`SidebarEntry`]),
//!   virtualized, and at its foot who and where the daemon runs
//!   ([`crate::view_model::SidebarFooter`]), whose menu opens the settings.
//!   A project's or thread's row renames it from its context menu, or F2
//!   ([`Rename`]) renames what is selected; the name is edited in the row.
//!   The same menu archives it, or unarchives it; what is archived is
//!   listed under one "Archived" row at the bottom, closed until clicked.
//!   Its last item deletes it, after a dialog that says what goes and what
//!   stays ([`crate::view_model::DeletePrompt`]), as Del ([`Delete`]) does
//!   for the selected thread.
//!   While it is collapsed, the centre's toolbar starts with the button
//!   that expands it.
//! - Centre: the selected thread, or a draft of a new thread with the
//!   composer that creates it; a banner under its toolbar while the daemon
//!   is out of reach or a command did not go through.
//! - Right: an empty toolbar. Nothing the daemon sends belongs there yet
//!   (the design puts a thread's changes, files and pull request there).
//!
//! The three toolbars are the window's title bar, as in the settings
//! window: the window draws its own (the app opens it with a transparent
//! title bar), their empty space moves it, and the right one ends with
//! Windows' caption buttons ([`crate::components::WindowCaptions`]); on
//! macOS the leftmost leaves room for the traffic lights.

pub mod settings;
use gpui::{
    Anchor, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyBinding, ParentElement, PathPromptOptions, Pixels,
    Render, Role, Styled, Subscription, WeakEntity, Window, actions, div,
    prelude::FluentBuilder as _, px, uniform_list,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::dialog::DialogFooter;
use gpui_component::input::{Escape, Input, InputEvent, InputState};
use gpui_component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_component::resizable::{h_resizable, resizable_panel};
use gpui_component::{Icon, IconName, Sizable as _, WindowExt as _};
use oneiric_protocol::{ProjectId, ThreadId, WireCommand, WireMachine, WireProject, WireThread};

use self::settings::OpenSettings;
use crate::components::{
    Bar, FooterButton, IconButton, ListRow, Logo, Pane, SectionHeader, StatusBanner,
};
use crate::elements::{Accessible as _, Tag, selector};
use crate::theme::{
    ActiveColors as _, BarHeight, Color, ControlSize, HEADING_WEIGHT, IconSize,
    StyledTypography as _, TextSize,
};
use crate::view_model::{
    Center, CommandOutcome, ConnectionStatus, DeletePrompt, Group, NO_PROJECT, Restore, Selection,
    SidebarEntry, SubmissionId, Target, WorkspaceModel,
};

/// What the workspace asks of its owner. Views never talk to the daemon:
/// they emit events (GPUI's [`EventEmitter`]) and whoever subscribes acts on
/// them. The desktop app forwards [`WorkspaceEvent::Submit`] to its
/// connection thread; tests subscribe and record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceEvent {
    /// Send `command` to the daemon. The subscriber reports what became of
    /// it under `id` through [`WorkspaceView::command_outcome`], including
    /// [`CommandOutcome::NotSent`] if it cannot be handed over at all.
    Submit {
        id: SubmissionId,
        command: WireCommand,
    },
}

actions!(
    workspace,
    [
        /// Rename what is selected: the thread shown, or the project a new
        /// thread is being written in. Bound to F2.
        Rename,
        /// Delete what is selected, as [`Rename`] picks it, after asking.
        /// Bound to Del.
        Delete
    ]
);

/// The key context of the workspace, for its bindings.
pub const KEY_CONTEXT: &str = "Workspace";

/// The workspace's keys: F2 renames what is selected, Del deletes it
/// (after asking). A field that has focus takes Del first.
pub fn key_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("f2", Rename, Some(KEY_CONTEXT)),
        KeyBinding::new("delete", Delete, Some(KEY_CONTEXT)),
    ]
}

const APP_NAME: &str = "Oneiric";
/// The context menu's items that rename, archive and unarchive a project
/// or thread.
const RENAME_ITEM: &str = "Rename";
const ARCHIVE_ITEM: &str = "Archive";
const UNARCHIVE_ITEM: &str = "Unarchive";
const DELETE_THREAD_ITEM: &str = "Delete thread…";
const DELETE_PROJECT_ITEM: &str = "Delete project…";
const CANCEL_LABEL: &str = "Cancel";
/// The delete dialog's width.
const DELETE_DIALOG_WIDTH: Pixels = px(420.);
/// The header of what is archived, at the bottom of the sidebar.
const ARCHIVED_LABEL: &str = "Archived";
/// The footer menu's item that opens the settings window.
const SETTINGS_ITEM: &str = "Settings…";
const COMPOSER_PLACEHOLDER: &str = "New thread title";
const NEW_THREAD_LABEL: &str = "New thread";
const ADD_PROJECT_LABEL: &str = "Add project";
const PROJECTS_LABEL: &str = "Projects";
const SIDEBAR_EMPTY: &str = "No projects or threads yet";
/// Icons bundled in `assets/icons` that gpui-component's own names do not
/// cover.
const FOLDER_ICON: &str = "icons/folder.svg";
const ARCHIVE_ICON: &str = "icons/archive.svg";
const SIDEBAR_ICON: &str = "icons/panel-left.svg";
const COLLAPSE_SIDEBAR_LABEL: &str = "Collapse sidebar";
const EXPAND_SIDEBAR_LABEL: &str = "Expand sidebar";
const SEND_ICON: &str = "icons/send-horizontal.svg";

/// The design's widths: the sidebar 272px, the right pane 420px and no
/// wider than 540; the centre takes the rest. The sidebar may be dragged
/// between Zed's threads-sidebar limits (200 to 800).
const LEFT_WIDTH: Pixels = px(272.);
const LEFT_MIN_WIDTH: Pixels = px(200.);
const LEFT_MAX_WIDTH: Pixels = px(800.);
const RIGHT_WIDTH: Pixels = px(420.);
const RIGHT_MIN_WIDTH: Pixels = px(280.);
const RIGHT_MAX_WIDTH: Pixels = px(540.);
/// The sidebar list's inset from the pane's edges.
const SIDEBAR_LIST_INSET: Pixels = px(6.);

/// The window's three panes over a [`WorkspaceModel`].
pub struct WorkspaceView {
    model: WorkspaceModel,
    composer: Entity<InputState>,
    /// The field in the row being renamed; one rename at a time.
    rename: Entity<InputState>,
    /// Focused when a sidebar row is clicked, so F2 reaches the workspace.
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<WorkspaceEvent> for WorkspaceView {}

impl Focusable for WorkspaceView {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl WorkspaceView {
    pub fn new(model: WorkspaceModel, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let composer = cx.new(|cx| InputState::new(window, cx).placeholder(COMPOSER_PLACEHOLDER));
        let rename = cx.new(|cx| InputState::new(window, cx));
        let subscriptions = vec![
            cx.subscribe_in(
                &composer,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        this.submit(window, cx);
                    }
                },
            ),
            // Enter renames; Esc, or leaving the field, cancels, so only
            // Enter sends a name.
            cx.subscribe_in(
                &rename,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { .. } => this.commit_rename(window, cx),
                    InputEvent::Blur if this.model.renaming().is_some() => {
                        this.cancel_rename(window, cx)
                    }
                    _ => {}
                },
            ),
        ];
        Self {
            model,
            composer,
            rename,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    pub fn model(&self) -> &WorkspaceModel {
        &self.model
    }

    /// Show `projects` and `threads`, replacing every row.
    pub fn show_snapshot(
        &mut self,
        projects: &[WireProject],
        threads: &[WireThread],
        cx: &mut Context<Self>,
    ) {
        self.model.show_snapshot(projects, threads);
        cx.notify();
    }

    /// Replace `project`'s row, or add it last.
    pub fn upsert_project(&mut self, project: &WireProject, cx: &mut Context<Self>) {
        self.model.upsert_project(project);
        cx.notify();
    }

    /// Move `thread`'s row, new or not, to the top of its group.
    pub fn upsert_thread(&mut self, thread: &WireThread, cx: &mut Context<Self>) {
        self.model.upsert_thread(thread);
        cx.notify();
    }

    /// The connection is up, to the daemon on `machine`; with `reset`, drop
    /// the rows (see [`WorkspaceModel::connected`]).
    pub fn connected(&mut self, reset: bool, machine: WireMachine, cx: &mut Context<Self>) {
        self.model.connected(reset);
        self.model.set_machine(machine);
        cx.notify();
    }

    pub fn set_status(&mut self, status: ConnectionStatus, cx: &mut Context<Self>) {
        self.model.set_status(status);
        cx.notify();
    }

    pub fn composer_text(&self, cx: &gpui::App) -> String {
        self.composer.read(cx).value().to_string()
    }

    /// Put text in the composer, as if typed (for gallery fixtures).
    pub fn set_composer_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.composer
            .update(cx, |input, cx| input.set_value(text, window, cx));
    }

    /// Show what became of submission `id`. If a new thread did not go
    /// through, its title goes back into the composer (unless the user has
    /// typed since); if a rename did not, it opens again with the name
    /// typed (unless another one is open).
    pub fn command_outcome(
        &mut self,
        id: SubmissionId,
        outcome: CommandOutcome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let composer = self.composer_text(cx);
        match self.model.command_outcome(id, outcome, &composer) {
            Some(Restore::Composer(title)) => self.set_composer_text(&title, window, cx),
            Some(Restore::Rename(name)) => self.edit_name(&name, window, cx),
            None => {}
        }
        cx.notify();
    }

    /// Start renaming `target` in its row, with its name selected in the
    /// field.
    pub fn start_rename(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(name) = self.model.start_rename(target) {
            self.edit_name(&name, window, cx);
        }
        cx.notify();
    }

    /// The name in the rename field as typed so far.
    pub fn rename_text(&self, cx: &gpui::App) -> String {
        self.rename.read(cx).value().to_string()
    }

    /// Put `name` in the rename field, selected, and focus it.
    fn edit_name(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.rename.update(cx, |input, cx| {
            input.set_value(name, window, cx);
            input.select_all(window, cx);
            input.focus(window, cx);
        });
    }

    /// Send the name in the rename field, if it changed. The rename ends
    /// (unless nothing could be sent) and focus goes back to the sidebar.
    fn commit_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.renaming().is_none() {
            return;
        }
        let name = self.rename_text(cx);
        if let Some((id, command)) = self.model.submit_rename(&name) {
            cx.emit(WorkspaceEvent::Submit { id, command });
        }
        if self.model.renaming().is_none() {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    /// Stop renaming; nothing is sent.
    fn cancel_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.model.cancel_rename();
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// F2: rename what is selected, if it has a name to change.
    fn rename_selected(&mut self, _: &Rename, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(target) = self.model.selected_target() {
            self.start_rename(target, window, cx);
        }
    }

    /// Ask the daemon to archive `target`. Its row moves when the daemon
    /// sends it archived.
    pub fn archive(&mut self, target: Target, cx: &mut Context<Self>) {
        let submitted = self.model.submit_archive(target);
        self.emit_submitted(submitted, cx);
    }

    /// Ask the daemon to unarchive `target`, as [`Self::archive`].
    pub fn unarchive(&mut self, target: Target, cx: &mut Context<Self>) {
        let submitted = self.model.submit_unarchive(target);
        self.emit_submitted(submitted, cx);
    }

    /// Hand a submitted command (if it may be sent) to whoever subscribes.
    fn emit_submitted(
        &mut self,
        submitted: Option<(SubmissionId, WireCommand)>,
        cx: &mut Context<Self>,
    ) {
        if let Some((id, command)) = submitted {
            cx.emit(WorkspaceEvent::Submit { id, command });
        }
        cx.notify();
    }

    /// Ask whether to delete `target`, saying what goes and what stays;
    /// the delete is sent only if confirmed. Focus starts on Cancel, so
    /// Enter never deletes unless the delete button has been given focus.
    ///
    /// The dialog binds Enter (on key down) to its own confirm, before a
    /// focused button acts (on key up), so the confirm does what the
    /// focused button would: delete on the delete button, cancel anywhere
    /// else.
    pub fn confirm_delete(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = self.model.delete_prompt(target) else {
            return;
        };
        let view = cx.entity().downgrade();
        let cancel = cx.focus_handle();
        let confirm = cx.focus_handle();
        // The builder runs again whenever the dialog layer is rebuilt; only
        // its first run takes focus.
        let initial_focus = std::cell::Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            if initial_focus.replace(false) {
                cancel.focus(window, cx);
            }
            let delete = {
                let view = view.clone();
                let prompt = prompt.clone();
                move |cx: &mut gpui::App| {
                    let _ = view.update(cx, |this, cx| this.delete(&prompt, cx));
                }
            };
            let on_enter = {
                let delete = delete.clone();
                let confirm = confirm.clone();
                move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut gpui::App| {
                    if confirm.is_focused(window) {
                        delete(cx);
                    }
                    true
                }
            };
            let colors = cx.colors();
            dialog
                .title(
                    div()
                        .typography(TextSize::Title, cx)
                        .font_weight(HEADING_WEIGHT)
                        .child(prompt.title.clone()),
                )
                .on_ok(on_enter)
                .w(DELETE_DIALOG_WIDTH)
                .child(
                    div()
                        .typography(TextSize::Prose, cx)
                        .text_color(colors.text_secondary)
                        .child(prompt.body.clone()),
                )
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new(selector::DELETE_CANCEL)
                                .label(CANCEL_LABEL)
                                .outline()
                                .small()
                                .track_focus(&cancel)
                                .on_click(|_, window, cx| window.close_dialog(cx))
                                .tagged(Tag::new(
                                    selector::DELETE_CANCEL,
                                    Role::Button,
                                    CANCEL_LABEL,
                                )),
                        )
                        .child(
                            Button::new(selector::DELETE_CONFIRM)
                                .label(prompt.confirm.clone())
                                .danger()
                                .small()
                                .track_focus(&confirm)
                                .on_click(move |_, window, cx| {
                                    delete(cx);
                                    window.close_dialog(cx);
                                })
                                .tagged(Tag::new(
                                    selector::DELETE_CONFIRM,
                                    Role::Button,
                                    prompt.confirm.clone(),
                                )),
                        ),
                )
        });
    }

    /// Send the delete `prompt` asked about. Rows go when the daemon sends
    /// them removed.
    fn delete(&mut self, prompt: &DeletePrompt, cx: &mut Context<Self>) {
        if let Some((id, command)) = self.model.submit_delete(prompt) {
            cx.emit(WorkspaceEvent::Submit { id, command });
        }
        cx.notify();
    }

    /// Del: delete the selected thread, after asking. A project is
    /// deleted only from its menu: Del while writing a new thread in it
    /// does nothing.
    fn delete_selected(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if let Selection::Thread(id) = self.model.selection() {
            self.confirm_delete(Target::Thread(id), window, cx);
        }
    }

    /// The daemon deleted the project `id`: its row goes.
    pub fn remove_project(&mut self, id: ProjectId, cx: &mut Context<Self>) {
        self.model.remove_project(id);
        cx.notify();
    }

    /// The daemon deleted the thread `id`: its row goes.
    pub fn remove_thread(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        self.model.remove_thread(id);
        cx.notify();
    }

    fn toggle_archived(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.model.toggle_archived();
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Ask the daemon to add the folder `root` as a project. The "Add
    /// project" button picks the folder with the platform's dialog and
    /// calls this; tests and dev tools call it directly.
    pub fn add_project(&mut self, root: &str, cx: &mut Context<Self>) {
        if let Some((id, command)) = self.model.submit_create_project(root) {
            cx.emit(WorkspaceEvent::Submit { id, command });
        }
        cx.notify();
    }

    /// Pick a folder with the platform's dialog and add it as a project.
    /// The folder is on this machine, which is the daemon's while the
    /// daemon serves loopback only.
    fn pick_project_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(ADD_PROJECT_LABEL.into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(root) = paths
                .first()
                .map(|path| path.to_string_lossy().into_owned())
            else {
                return;
            };
            // The view may be gone by the time the dialog closes.
            let _ = this.update(cx, |this, cx| this.add_project(&root, cx));
        })
        .detach();
    }

    fn select_thread(&mut self, id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        self.model.select_thread(id);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Start a new thread in `group`, with the composer focused.
    fn start_draft(&mut self, group: Group, window: &mut Window, cx: &mut Context<Self>) {
        self.model.start_draft(group);
        self.composer
            .update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    fn toggle_group(&mut self, group: Group, window: &mut Window, cx: &mut Context<Self>) {
        self.model.toggle_group(group);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Emit the composer's text as a [`WorkspaceEvent::Submit`] and clear the
    /// composer; [`Self::command_outcome`] restores the text if the command
    /// then does not go through.
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.composer_text(cx);
        if let Some((id, command)) = self.model.submit_create_thread(&title) {
            self.set_composer_text("", window, cx);
            cx.emit(WorkspaceEvent::Submit { id, command });
        }
        cx.notify();
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> Pane {
        let collapse = self.sidebar_toggle(COLLAPSE_SIDEBAR_LABEL, cx);
        let add_project = IconButton::new(
            Tag::new(
                selector::ADD_PROJECT_BUTTON,
                Role::Button,
                ADD_PROJECT_LABEL,
            ),
            IconName::Plus,
        )
        .size(IconSize::Small)
        .on_click(cx.listener(|this, _, window, cx| this.pick_project_folder(window, cx)));

        let list = if self.model.entries().is_empty() {
            div()
                .px_2()
                .py_1()
                .text_color(cx.colors().color(Color::Muted))
                .child(SIDEBAR_EMPTY)
                .into_any_element()
        } else {
            uniform_list(
                "sidebar-entries",
                self.model.entries().len(),
                cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                    range
                        .filter_map(|index| {
                            let entry = this.model.entries().get(index)?.clone();
                            Some(sidebar_row(entry, &this.rename, cx))
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .flex_1()
            .into_any_element()
        };

        Pane::new()
            .header(
                Bar::toolbar()
                    .window_start()
                    .child(Logo::new(IconSize::Medium))
                    .child(
                        // The canvas sets the name at 600, a weight the
                        // bundled fonts do not have; the heading weight is
                        // the heaviest they do.
                        div()
                            .font_weight(HEADING_WEIGHT)
                            .text_color(cx.colors().text_secondary)
                            .child(APP_NAME),
                    )
                    .end(collapse),
            )
            .body(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .px(SIDEBAR_LIST_INSET)
                    .py_0p5()
                    .child(SectionHeader::new(PROJECTS_LABEL).end(add_project))
                    .child(list),
            )
            .footer(self.render_footer(cx))
    }

    /// The sidebar's foot: who and where the daemon runs; its menu opens
    /// the settings ([`OpenSettings`], which the app handles).
    fn render_footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let footer = self.model.footer();
        let label = match &footer.host {
            Some(host) => format!("{} | {host}", footer.name),
            None => footer.name.clone(),
        };
        let button = FooterButton::new(
            Tag::new(selector::SIDEBAR_FOOTER, Role::Button, label),
            footer.initial,
            footer.name,
        )
        .when_some(footer.host, |button, host| button.place(host))
        .dropdown_menu_with_anchor(Anchor::BottomLeft, |menu, _, _| {
            menu.menu(SETTINGS_ITEM, Box::new(OpenSettings))
        });
        // One grid column: it stretches the menu's trigger wrapper, which
        // gpui-component sizes to its content, across the sidebar.
        div()
            .flex_none()
            .h(BarHeight::Status.height())
            .px(SIDEBAR_LIST_INSET)
            .grid()
            .grid_cols(1)
            .items_center()
            .border_t_1()
            .border_color(cx.colors().border)
            .child(button)
    }

    fn render_center(&self, cx: &mut Context<Self>) -> Pane {
        let banner = self.model.banner().map(|banner| {
            StatusBanner::new(
                Tag::new(
                    selector::STATUS_LINE,
                    Role::Status,
                    self.model.status_label(),
                ),
                banner.tone,
                banner.title,
                banner.detail,
            )
        });
        // Part of the window's title bar; at its left edge while the
        // sidebar is collapsed.
        let toolbar = Bar::toolbar().content().title_bar().map(|bar| {
            if self.model.sidebar_open() {
                bar
            } else {
                bar.window_start()
                    .start(self.sidebar_toggle(EXPAND_SIDEBAR_LABEL, cx))
            }
        });
        let pane = match self.model.center() {
            Center::Thread { title, project } => {
                Pane::new().header(toolbar.title(title).meta(project))
            }
            Center::Draft { project, root } => Pane::new()
                .header(toolbar.title(NEW_THREAD_LABEL).meta(project))
                .footer(self.render_composer(root, cx)),
        };
        pane.body(div().children(banner)).body(div().flex_1())
    }

    /// The button that collapses the sidebar or expands it again; `label`
    /// says which.
    fn sidebar_toggle(&self, label: &'static str, cx: &mut Context<Self>) -> IconButton {
        IconButton::new(
            Tag::new(selector::SIDEBAR_TOGGLE, Role::Button, label),
            Icon::empty().path(SIDEBAR_ICON),
        )
        .on_click(cx.listener(|this, _, _window, cx| this.toggle_sidebar(cx)))
    }

    fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.model.toggle_sidebar();
        cx.notify();
    }

    /// The composer: a borderless field over a bar that says where the
    /// thread will run (the project's folder) and sends it.
    fn render_composer(&self, root: Option<String>, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.colors();
        let place = match root {
            Some(root) => div()
                .min_w_0()
                .flex()
                .items_center()
                .gap_1p5()
                .child(Icon::empty().path(FOLDER_ICON).size(IconSize::Small.px()))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .typography(TextSize::CodeSmall, cx)
                        .text_color(colors.text_secondary)
                        .child(root),
                ),
            None => div().child(NO_PROJECT),
        };
        let send = IconButton::new(
            Tag::new(selector::NEW_THREAD_BUTTON, Role::Button, NEW_THREAD_LABEL),
            Icon::empty().path(SEND_ICON),
        )
        .framed(ControlSize::Medium)
        .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx)));
        div()
            .flex_none()
            .flex()
            .flex_col()
            .child(
                div().px_5().py_1p5().child(
                    Input::new(&self.composer)
                        .appearance(false)
                        // Its text lines up with the bar below.
                        .px_0()
                        .typography(TextSize::Prose, cx)
                        .tagged(Tag::new(
                            selector::COMPOSER_INPUT,
                            Role::TextInput,
                            COMPOSER_PLACEHOLDER,
                        )),
                ),
            )
            .child(
                div()
                    .h(BarHeight::Status.height())
                    .pl_5()
                    .pr_2()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .border_t_1()
                    .border_color(colors.border)
                    .text_color(colors.color(Color::Muted))
                    .child(place)
                    .child(div().flex_1())
                    .child(send),
            )
    }
}

/// One sidebar row: a project (click to show or hide its threads; `+`, on
/// hover, to start a thread in it unless it is archived), a thread (click
/// to show it), or the "Archived" header (click to show or hide what is
/// archived). A project or thread renames and archives (or unarchives)
/// from its context menu, and while it is being renamed shows the `rename`
/// field in its label's place.
fn sidebar_row(
    entry: SidebarEntry,
    rename: &Entity<InputState>,
    cx: &mut Context<WorkspaceView>,
) -> ListRow {
    let view = cx.entity().downgrade();
    match entry {
        SidebarEntry::Group {
            group,
            name,
            thread_count,
            new_thread_label,
            drafting,
            renaming,
            archived,
            ..
        } => {
            let new_thread = IconButton::new(
                Tag::new(
                    selector::new_thread_in(group),
                    Role::Button,
                    new_thread_label,
                ),
                IconName::Plus,
            )
            .size(IconSize::Small)
            .on_click(cx.listener(move |this, _, window, cx| this.start_draft(group, window, cx)));
            let row = ListRow::new(Tag::new(selector::group_row(group), Role::ListItem, &name))
                .icon(Icon::empty().path(FOLDER_ICON))
                .meta(thread_count.to_string())
                // An archived project takes no new threads.
                .map(|row| {
                    if archived {
                        row.reserve_end()
                    } else {
                        row.end_on_hover(new_thread)
                    }
                })
                .selected(drafting)
                .when(renaming, |row| row.editor(rename_field(rename, &name, cx)))
                .on_click(
                    cx.listener(move |this, _, window, cx| this.toggle_group(group, window, cx)),
                );
            // "No project" is not a project: nothing to rename or archive.
            match group.project_id() {
                Some(id) => row.context_menu(row_menu(
                    view,
                    Target::Project(id),
                    RowState {
                        selected: drafting,
                        archived,
                    },
                )),
                None => row,
            }
        }
        SidebarEntry::Thread {
            id,
            title,
            selected,
            renaming,
            archived,
            meta,
        } => ListRow::new(Tag::new(selector::thread_row(id), Role::ListItem, &title))
            .nested()
            .selected(selected)
            .when_some(meta, |row, meta| row.meta(meta).reserve_end())
            .when(renaming, |row| row.editor(rename_field(rename, &title, cx)))
            .on_click(cx.listener(move |this, _, window, cx| this.select_thread(id, window, cx)))
            .context_menu(row_menu(
                view,
                Target::Thread(id),
                RowState { selected, archived },
            )),
        SidebarEntry::Archived { count, .. } => ListRow::new(Tag::new(
            selector::ARCHIVED_ROW,
            Role::ListItem,
            ARCHIVED_LABEL,
        ))
        .icon(Icon::empty().path(ARCHIVE_ICON))
        .muted()
        .meta(count.to_string())
        .reserve_end()
        .on_click(cx.listener(|this, _, window, cx| this.toggle_archived(window, cx))),
    }
}

/// The field that edits `name` in its row: borderless, in the row's own
/// text size, so the name stays where it was.
fn rename_field(rename: &Entity<InputState>, name: &str, cx: &gpui::App) -> impl IntoElement {
    Input::new(rename)
        .appearance(false)
        .px_0()
        .typography(TextSize::Ui, cx)
        .tagged(Tag::new(
            selector::RENAME_INPUT,
            Role::TextInput,
            format!("Rename {name}"),
        ))
}

/// What a row's context menu depends on: whether the row is the
/// selection (the one F2 acts on, so the menu shows F2 only there) and
/// whether it is archived (Unarchive instead of Archive).
#[derive(Clone, Copy)]
struct RowState {
    selected: bool,
    archived: bool,
}

/// A project's or thread's context menu: Rename, then Archive, or
/// Unarchive for what is archived, then, last and in the error colour,
/// Delete…, which asks first. The view may be gone by the time the menu is
/// used, so each item checks.
fn row_menu(
    view: WeakEntity<WorkspaceView>,
    target: Target,
    RowState { selected, archived }: RowState,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
    move |menu, _, _| {
        let rename = view.clone();
        let archive = view.clone();
        let delete = view.clone();
        let delete_item = match target {
            Target::Project(_) => DELETE_PROJECT_ITEM,
            Target::Thread(_) => DELETE_THREAD_ITEM,
        };
        menu.item(
            PopupMenuItem::new(RENAME_ITEM)
                .when(selected, |item| item.action(Box::new(Rename)))
                .on_click(move |_, window, cx| {
                    let _ = rename.update(cx, |this, cx| this.start_rename(target, window, cx));
                }),
        )
        .item(
            PopupMenuItem::new(if archived {
                UNARCHIVE_ITEM
            } else {
                ARCHIVE_ITEM
            })
            .on_click(move |_, _, cx| {
                let _ = archive.update(cx, |this, cx| {
                    if archived {
                        this.unarchive(target, cx);
                    } else {
                        this.archive(target, cx);
                    }
                });
            }),
        )
        .separator()
        .item(
            PopupMenuItem::new(delete_item)
                // Del deletes the selected thread, so it shows only there.
                .when(selected && matches!(target, Target::Thread(_)), |item| {
                    item.action(Box::new(Delete))
                })
                .danger()
                .on_click(move |_, window, cx| {
                    let _ = delete.update(cx, |this, cx| this.confirm_delete(target, window, cx));
                }),
        )
    }
}

impl Render for WorkspaceView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panes = h_resizable("workspace")
            .child(
                resizable_panel()
                    .size(LEFT_WIDTH)
                    .size_range(LEFT_MIN_WIDTH..LEFT_MAX_WIDTH)
                    .fixed()
                    .visible(self.model.sidebar_open())
                    .child(self.render_sidebar(cx)),
            )
            .child(resizable_panel().child(self.render_center(cx)))
            .child(
                resizable_panel()
                    .size(RIGHT_WIDTH)
                    .size_range(RIGHT_MIN_WIDTH..RIGHT_MAX_WIDTH)
                    .fixed()
                    .child(Pane::new().header(Bar::toolbar().window_end())),
            );
        div()
            .size_full()
            .track_focus(&self.focus)
            .key_context(KEY_CONTEXT)
            .on_action(cx.listener(Self::rename_selected))
            .on_action(cx.listener(Self::delete_selected))
            // Esc in the rename field (which lets it through) cancels.
            .on_action(cx.listener(|this, _: &Escape, window, cx| {
                if this.model.renaming().is_some() {
                    this.cancel_rename(window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .child(panes)
    }
}
