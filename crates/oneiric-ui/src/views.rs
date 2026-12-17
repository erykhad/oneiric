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
    Anchor, AppContext as _, Context, Entity, EventEmitter, IntoElement, ParentElement,
    PathPromptOptions, Pixels, Render, Role, Styled, Subscription, Window, div,
    prelude::FluentBuilder as _, px, uniform_list,
};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::DropdownMenu as _;
use gpui_component::resizable::{h_resizable, resizable_panel};
use gpui_component::{Icon, IconName};
use oneiric_protocol::{ThreadId, WireCommand, WireMachine, WireProject, WireThread};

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
    Center, CommandOutcome, ConnectionStatus, Group, NO_PROJECT, SidebarEntry, SubmissionId,
    WorkspaceModel,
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

const APP_NAME: &str = "Oneiric";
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
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<WorkspaceEvent> for WorkspaceView {}

impl WorkspaceView {
    pub fn new(model: WorkspaceModel, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let composer = cx.new(|cx| InputState::new(window, cx).placeholder(COMPOSER_PLACEHOLDER));
        let subscriptions = vec![cx.subscribe_in(
            &composer,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.submit(window, cx);
                }
            },
        )];
        Self {
            model,
            composer,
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
    /// typed since).
    pub fn command_outcome(
        &mut self,
        id: SubmissionId,
        outcome: CommandOutcome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let composer = self.composer_text(cx);
        if let Some(title) = self.model.command_outcome(id, outcome, &composer) {
            self.set_composer_text(&title, window, cx);
        }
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

    fn select_thread(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        self.model.select_thread(id);
        cx.notify();
    }

    /// Start a new thread in `group`, with the composer focused.
    fn start_draft(&mut self, group: Group, window: &mut Window, cx: &mut Context<Self>) {
        self.model.start_draft(group);
        self.composer
            .update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    fn toggle_group(&mut self, group: Group, cx: &mut Context<Self>) {
        self.model.toggle_group(group);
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
                            Some(sidebar_row(entry, cx))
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
/// hover, to start a thread in it) or a thread (click to show it).
fn sidebar_row(entry: SidebarEntry, cx: &mut Context<WorkspaceView>) -> ListRow {
    match entry {
        SidebarEntry::Group {
            group,
            name,
            thread_count,
            new_thread_label,
            drafting,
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
            ListRow::new(Tag::new(selector::group_row(group), Role::ListItem, name))
                .icon(Icon::empty().path(FOLDER_ICON))
                .meta(thread_count.to_string())
                .end_on_hover(new_thread)
                .selected(drafting)
                .on_click(cx.listener(move |this, _, _window, cx| this.toggle_group(group, cx)))
        }
        SidebarEntry::Thread {
            id,
            title,
            selected,
        } => ListRow::new(Tag::new(selector::thread_row(id), Role::ListItem, title))
            .nested()
            .selected(selected)
            .on_click(cx.listener(move |this, _, _window, cx| this.select_thread(id, cx))),
    }
}

impl Render for WorkspaceView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_resizable("workspace")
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
            )
    }
}
