//! The review pane's Changes tab, as Zed's git panel draws it (and the
//! design canvas's board 0): a header with the mode menu, the lines
//! changed, view options and Stage All; the files, each section under its title and count, each file
//! as a 28px row (its kind's mark, its name, its folder muted, the lines
//! it adds and removes) or, in the tree view, under its folder's row, in
//! a virtualized list; or one line saying why there is nothing to list,
//! as Zed's empty panels do; then the git foot ([`super::git`]). Rows do
//! not open or fold, and the canvas's "All changes" menu and staging are
//! left out: they have no data yet.
//!
//! Sizes are Zed's git panel's (`render_changes_header`,
//! `render_list_header`, `render_status_entry`), on the design system's
//! type: file names at its UI size, everything else at its 12px meta.
//!
//! The view only draws rows; what each says comes from
//! [`crate::view_model::changes`].

use gpui::{
    Anchor, AnyElement, App, Context, ElementId, InteractiveElement as _, IntoElement,
    ParentElement, Pixels, Role, StatefulInteractiveElement as _, Styled, Window, div, px, size,
    svg,
};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, v_virtual_list};
use oneiric_protocol::git::WireChangesSource;

use super::{WorkspaceEvent, WorkspaceView};
use crate::components::{Checkbox, EmptyState, MenuTrigger, SplitButton, TriggerFace};
use crate::elements::{Accessible as _, Tag, selector};
use crate::preferences::preferences;
use crate::theme::{
    ActiveColors as _, BarHeight, Color, IconSize, StyledTypography as _, TextSize,
};
use crate::view_model::changes::{
    Badge, COMMIT_SOURCE_LABEL, COMPARE_LABEL, ChangeRow, ChangesBody, ChangesRequest, CheckState,
    FileRow, ModeChoice, ModeMenu, Section, Stage, TURN_SOURCE_LABEL, VIEW_OPTIONS_LABEL,
};
use crate::view_model::git_panel::{GitPanelPreferences, ViewChoice};

const PLUS_ICON: &str = "icons/plus.svg";
const MINUS_ICON: &str = "icons/minus.svg";
const ARROW_RIGHT_ICON: &str = "icons/arrow-right.svg";
const X_ICON: &str = "icons/x.svg";
const FOLDER_ICON: &str = "icons/folder.svg";
const CHEVRON_DOWN_ICON: &str = "icons/chevron-down.svg";
const CHEVRON_RIGHT_ICON: &str = "icons/chevron-right.svg";
const VIEW_OPTIONS_ICON: &str = "icons/settings-2.svg";
const STAGE_MENU_LABEL: &str = "More staging actions";
/// Every row: Zed's `list_item_height`, 1.75rem.
const ROW_HEIGHT: Pixels = px(28.);
/// A row's start: Zed's `pl_2p5`.
const ROW_START: Pixels = px(10.);
/// A row's end: Zed's `pr_1` and its 2px right border.
const ROW_END: Pixels = px(6.);
/// A file's mark: a 14px square, its kind's tone as its outline.
const BADGE_SIZE: Pixels = px(14.);
/// How far each level of the tree is indented: Zed's `TREE_INDENT`.
const TREE_INDENT: f32 = 16.;

impl WorkspaceView {
    /// The Changes tab's body: the header and the files, or why there are
    /// none, then the git foot while the folder is in a repository.
    pub(super) fn render_changes(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.follow_commit_box(window, cx);
        let changes = self.model.changes();
        let header = changes.count().map(|_| self.render_changes_header(cx));
        let body = match changes.body() {
            ChangesBody::Empty(message) => EmptyState::new(message).into_any_element(),
            ChangesBody::Files => self.render_change_rows(cx),
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .children(header)
            .child(body)
            .children(self.render_git_foot(cx))
            .into_any_element()
    }

    /// Whether git waits (a turn or a git action runs), so the checkboxes
    /// and Stage All take no clicks.
    fn git_busy(&self) -> bool {
        self.model.git_bar().is_none_or(|bar| bar.busy.is_some())
    }

    /// Zed's changes header: its mode menu and the lines changed, then
    /// the view options menu and Stage All (Unstage All once all is
    /// staged).
    fn render_changes_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.colors().clone();
        let busy = self.git_busy();
        let changes = self.model.changes();
        let git_panel: GitPanelPreferences = preferences(cx);
        let mode = self.render_mode_menu(cx);
        let diff_stat = changes.diff_stat(&git_panel).map(|(added, removed)| {
            div()
                .flex_none()
                .flex()
                .gap_1()
                .typography(TextSize::Meta, cx)
                .child(
                    div()
                        .text_color(colors.tone(crate::view_model::Tone::Added))
                        .child(added),
                )
                .child(
                    div()
                        .text_color(colors.tone(crate::view_model::Tone::Deleted))
                        .child(removed),
                )
        });
        let stage_all = changes.stage_all().map(|(label, _)| {
            let view = cx.entity().downgrade();
            let items = changes.stage_menu();
            let menu = MenuTrigger::new(
                Tag::new(selector::STAGE_ALL_MENU, Role::Button, STAGE_MENU_LABEL),
                TriggerFace::SplitEnd,
            )
            .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, _, _| {
                for (label, stage) in items.clone() {
                    let view = view.clone();
                    let can = stage.is_some() && !busy;
                    menu = menu.item(PopupMenuItem::new(label).disabled(!can).on_click(
                        move |_, _, cx| {
                            let stage = stage.clone();
                            let _ = view.update(cx, |this, cx| this.stage_files(stage, cx));
                        },
                    ));
                }
                menu
            });
            SplitButton::new(Tag::new(selector::STAGE_ALL, Role::Button, label), menu)
                .disabled(busy)
                .on_click(cx.listener(|this, _, _window, cx| {
                    let stage = this.model.changes().stage_all().map(|(_, stage)| stage);
                    this.stage_files(stage, cx);
                }))
        });
        let view = cx.entity().downgrade();
        let menu_view = git_panel.view_menu();
        let view_options = MenuTrigger::new(
            Tag::new(selector::VIEW_OPTIONS, Role::Button, VIEW_OPTIONS_LABEL),
            TriggerFace::Icon(Box::new(Icon::empty().path(VIEW_OPTIONS_ICON))),
        )
        .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, _, _| {
            for (index, section) in menu_view.iter().enumerate() {
                if index > 0 {
                    menu = menu.separator();
                }
                menu = menu.label(section.header);
                for (choice, chosen) in section.choices.clone() {
                    let view = view.clone();
                    menu = menu.item(PopupMenuItem::new(choice.label()).checked(chosen).on_click(
                        move |_, _, cx| {
                            let _ = view.update(cx, |_, cx| choose_view(choice, cx));
                        },
                    ));
                }
            }
            menu
        });
        // Zed's `render_changes_header`: pl_1, pr_2, its mode menu and
        // diff stat at the start, view options and Stage All at the end.
        div()
            .h(BarHeight::Header.height())
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .gap_1()
            .pl_1()
            .pr_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(mode)
                    .children(diff_stat),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(view_options)
                    .children(stage_all),
            )
            .into_any_element()
    }

    /// Zed's mode menu (`render_changes_mode_menu`): a 12px label and a
    /// muted chevron; in it "Uncommitted" with its check at the end, then
    /// "Compare Against Base" opening the branches, and the branch's
    /// commits and the thread's turns, each opening its own list.
    fn render_mode_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let changes = self.model.changes();
        let view = cx.entity().downgrade();
        MenuTrigger::new(
            Tag::new(selector::CHANGES_MODE, Role::Button, changes.mode_label()),
            TriggerFace::Picker,
        )
        .dropdown_menu_with_anchor(Anchor::TopLeft, move |popup, window, cx| {
            let Some(this) = view.upgrade() else {
                return popup;
            };
            // Kept while it is open, so it is filled again when the sources
            // come: a turn's end snapshot may land after the status that
            // asked for them.
            let menu = cx.entity().downgrade();
            let items = this.update(cx, |this, cx| {
                this.mode_menu = Some(menu);
                this.request_changes(ChangesRequest::Sources, cx);
                this.model.changes().mode_menu()
            });
            fill_mode_menu(popup, items, view.clone(), window, cx)
        })
        .into_any_element()
    }

    /// Show `source`'s changes, asking the daemon for them if they are
    /// another source's.
    fn choose_source(&mut self, source: WireChangesSource, cx: &mut Context<Self>) {
        if let Some(request) = self.model.changes_mut().choose_source(source) {
            self.request_changes(request, cx);
        }
        cx.notify();
    }

    /// Ask the daemon for what `request` names, for the thread shown.
    pub(super) fn request_changes(&self, request: ChangesRequest, cx: &mut Context<Self>) {
        let Some(thread_id) = self.model.changes().thread_id() else {
            return;
        };
        cx.emit(match request {
            ChangesRequest::Sources => WorkspaceEvent::ReadChangeSources { thread_id },
            ChangesRequest::Changes { request_id, source } => WorkspaceEvent::ReadChanges {
                request_id,
                thread_id,
                source,
            },
        });
    }

    /// Stage or unstage as a checkbox or Stage All asks, unless git waits.
    fn stage_files(&mut self, stage: Option<Stage>, cx: &mut Context<Self>) {
        if let Some((thread_id, Stage { paths, staged })) = self.model.stage(stage) {
            cx.emit(WorkspaceEvent::StageFiles {
                thread_id,
                paths,
                staged,
            });
        }
    }

    /// The files, sections and folders and all, in a virtualized list.
    fn render_change_rows(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let count = self.model.changes().rows(&preferences(cx)).len();
        let sizes = std::rc::Rc::new(vec![size(px(0.), ROW_HEIGHT); count]);
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                v_virtual_list(
                    cx.entity(),
                    "change-rows",
                    sizes,
                    move |this, range: std::ops::Range<usize>, _window, cx| {
                        let rows = this.model.changes().rows(&preferences(cx));
                        let busy = this.git_busy();
                        range
                            .filter_map(|index| {
                                Some(match rows.get(index)?.clone() {
                                    ChangeRow::Section {
                                        section: key,
                                        count,
                                        checked,
                                        collapsed,
                                    } => section(key, count, checked, collapsed, busy, cx),
                                    ChangeRow::Folder { name, depth } => folder(name, depth, cx),
                                    ChangeRow::File(file) => file_row(index, file, busy, cx),
                                    ChangeRow::Omitted(text) => omitted(text, cx),
                                })
                            })
                            .collect::<Vec<_>>()
                    },
                )
                .flex_1(),
            )
            .tagged(Tag::new(selector::CHANGES, Role::List, "Changes"))
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .into_any_element()
    }
}

/// The user picked `choice` in the View Options menu: ask for the
/// preference it is, unless it is in effect. The app puts it there.
fn choose_view(choice: ViewChoice, cx: &mut Context<WorkspaceView>) {
    let now: GitPanelPreferences = preferences(cx);
    let chosen = now.chosen(choice);
    if chosen != now {
        cx.emit(WorkspaceEvent::ChangeGitPanel(chosen));
    }
}

/// A section's header, as Zed's list header: a chevron, its title, its
/// count, and a checkbox that stages or unstages all its files. A click
/// folds it or unfolds it.
fn section(
    key: Section,
    count: usize,
    checked: Option<CheckState>,
    collapsed: bool,
    busy: bool,
    cx: &mut Context<WorkspaceView>,
) -> AnyElement {
    let colors = cx.colors().clone();
    let checkbox = checked.map(|checked| {
        Checkbox::new(
            Tag::new(
                selector::change_section_checkbox(key.title()),
                Role::CheckBox,
                format!("{} {}", stage_verb(checked), key.title()),
            ),
            checked,
        )
        .disabled(busy)
        .on_click(cx.listener(move |this, _, _window, cx| {
            let stage = this.model.changes().toggle_section(key);
            this.stage_files(stage, cx);
        }))
    });
    div()
        .id(ElementId::Name(
            selector::change_section(key.title()).into(),
        ))
        .w_full()
        .h(ROW_HEIGHT)
        .pl(ROW_START)
        .pr(ROW_END)
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .cursor_pointer()
        .hover(move |style| style.bg(colors.ghost_element_hover))
        .on_click(cx.listener(move |this, _, _window, cx| {
            this.model.changes_mut().toggle_collapsed(key);
            cx.notify();
        }))
        .child(
            div()
                .flex_1()
                .flex()
                .items_center()
                .gap_1()
                .child(
                    svg()
                        .flex_none()
                        .path(if collapsed {
                            CHEVRON_RIGHT_ICON
                        } else {
                            CHEVRON_DOWN_ICON
                        })
                        .size(IconSize::XSmall.px())
                        .text_color(colors.color(Color::Muted)),
                )
                .child(
                    div()
                        .typography(TextSize::Meta, cx)
                        .text_color(colors.color(Color::Muted))
                        .child(key.title()),
                ),
        )
        .child(
            // Zed's `Chip`.
            div()
                .flex_none()
                .px_1()
                .rounded(px(3.))
                .border_1()
                .border_color(colors.border)
                .bg(colors.element_background)
                .typography(TextSize::Hint, cx)
                .text_color(colors.color(Color::Muted))
                .child(count.to_string()),
        )
        .children(checkbox)
        .tagged(Tag::new(
            selector::change_section(key.title()),
            Role::Button,
            if collapsed {
                format!("Unfold {}", key.title())
            } else {
                format!("Fold {}", key.title())
            },
        ))
        // The tag's wrapper is what the list lays out.
        .w_full()
        .into_any_element()
}

/// A folder of the tree view, as Zed's directory entry: its icon and its
/// name, muted. It does not fold.
fn folder(name: String, depth: usize, cx: &App) -> AnyElement {
    let colors = cx.colors();
    div()
        .h(ROW_HEIGHT)
        .pl(ROW_START + px(depth as f32 * TREE_INDENT))
        .pr(ROW_END)
        .flex()
        .items_center()
        .gap_1()
        .typography(TextSize::Ui, cx)
        .text_color(colors.color(Color::Muted))
        .child(
            svg()
                .flex_none()
                .path(FOLDER_ICON)
                .size(IconSize::Small.px())
                .text_color(colors.color(Color::Muted)),
        )
        .child(div().min_w_0().truncate().child(name))
        .into_any_element()
}

/// A file's row, as Zed's status entry: its kind's mark, its name, its
/// folder, its line counts; its whole path and kind in a tooltip. A
/// deleted file is struck through, its folder dimmed, as Zed has it.
fn file_row(
    index: usize,
    file: FileRow,
    busy: bool,
    cx: &mut Context<WorkspaceView>,
) -> AnyElement {
    let colors = cx.colors().clone();
    let deleted = file.badge == Badge::Deleted;
    let badge = badge(file.badge, cx);
    let lines = file.lines.map(|lines| line_counts(lines, cx));
    let path = file.path.clone();
    let checkbox = file.checked.map(|checked| {
        Checkbox::new(
            Tag::new(
                selector::change_file_checkbox(index),
                Role::CheckBox,
                format!("{} {}", stage_verb(checked), file.path),
            ),
            checked,
        )
        .disabled(busy)
        .on_click(cx.listener(move |this, _, _window, cx| {
            let stage = this.model.changes().toggle_file(&path);
            this.stage_files(stage, cx);
        }))
    });
    let title = file.title.clone();
    let name = div().flex_none().child(file.name.clone());
    let name = if deleted { name.line_through() } else { name };
    let folder = div()
        .flex_1()
        .min_w_0()
        .truncate()
        .text_color(colors.color(if deleted {
            Color::Disabled
        } else {
            Color::Muted
        }))
        .child(file.folder);
    div()
        .id(("change-file", index))
        .h(ROW_HEIGHT)
        .pl(ROW_START + px(file.depth as f32 * TREE_INDENT))
        .pr(ROW_END)
        .flex()
        .items_center()
        .gap_1p5()
        .typography(TextSize::Ui, cx)
        .text_color(colors.text)
        .hover(move |style| style.bg(colors.ghost_element_hover))
        .tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap_1()
                .child(badge)
                .child(name)
                .child(folder),
        )
        .children(lines)
        .children(checkbox)
        .tagged(Tag::new(
            selector::change_file(index),
            Role::ListItem,
            file.title,
        ))
        .into_any_element()
}

/// A file's kind, as its mark: a square in its tone.
pub(super) fn badge(badge: Badge, cx: &App) -> AnyElement {
    let tone = cx.colors().tone(badge.tone());
    let mark = match badge {
        Badge::Modified => div()
            .size(px(4.))
            .rounded(px(2.))
            .bg(tone)
            .into_any_element(),
        badge => svg()
            .path(match badge {
                Badge::Added => PLUS_ICON,
                Badge::Deleted => MINUS_ICON,
                Badge::Renamed => ARROW_RIGHT_ICON,
                Badge::Modified | Badge::Conflicted => X_ICON,
            })
            .size(px(10.))
            .text_color(tone)
            .into_any_element(),
    };
    div()
        .flex_none()
        .size(BADGE_SIZE)
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(3.))
        .border_1()
        .border_color(tone)
        .child(mark)
        .into_any_element()
}

/// The lines a file adds and removes.
pub(super) fn line_counts((added, removed): (String, String), cx: &App) -> AnyElement {
    let colors = cx.colors();
    div()
        .flex_none()
        .flex()
        .gap_1()
        .typography(TextSize::Meta, cx)
        .child(
            div()
                .text_color(colors.tone(crate::view_model::Tone::Added))
                .child(added),
        )
        .child(
            div()
                .text_color(colors.tone(crate::view_model::Tone::Deleted))
                .child(removed),
        )
        .into_any_element()
}

/// How many files the daemon left out.
fn omitted(text: String, cx: &App) -> AnyElement {
    div()
        .h(ROW_HEIGHT)
        .pl(ROW_START)
        .pr(ROW_END)
        .flex()
        .items_center()
        .typography(TextSize::Meta, cx)
        .text_color(cx.colors().color(Color::Placeholder))
        .child(text)
        .into_any_element()
}

/// What a checkbox in `state` does when clicked, for its label.
fn stage_verb(state: CheckState) -> &'static str {
    match state {
        CheckState::Checked => "Unstage",
        CheckState::Unchecked | CheckState::Indeterminate => "Stage",
    }
}

/// A scrollable submenu of `items` (a label, whether it is the one shown,
/// what choosing it does), checks at the end, as Zed's lists are.
fn choose_list<F>(
    window: &mut Window,
    cx: &mut App,
    items: impl Iterator<Item = (String, bool, F)>,
) -> gpui::Entity<gpui_component::menu::PopupMenu>
where
    F: Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
{
    let items: Vec<(String, bool, F)> = items.collect();
    gpui_component::menu::PopupMenu::build(window, cx, move |mut menu, _, _| {
        menu = menu
            .check_side(gpui_component::Side::Right)
            .scrollable(true)
            .max_h(px(360.));
        for (label, chosen, on_click) in items {
            menu = menu.item(PopupMenuItem::new(label).checked(chosen).on_click(on_click));
        }
        menu
    })
}

/// Zed's mode menu's items from `menu`: "Uncommitted" with its check at
/// the end, then each non-empty list as a submenu.
pub(super) fn fill_mode_menu(
    popup: gpui_component::menu::PopupMenu,
    menu: ModeMenu,
    view: gpui::WeakEntity<WorkspaceView>,
    window: &mut Window,
    cx: &mut Context<gpui_component::menu::PopupMenu>,
) -> gpui_component::menu::PopupMenu {
    let choose = |choice: &ModeChoice| {
        let view = view.clone();
        let source = choice.source.clone();
        move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
            let source = source.clone();
            let _ = view.update(cx, |this, cx| this.choose_source(source, cx));
        }
    };
    let mut popup = popup.check_side(gpui_component::Side::Right).item(
        PopupMenuItem::new(menu.uncommitted.label.clone())
            .checked(menu.uncommitted.chosen)
            .on_click(choose(&menu.uncommitted)),
    );
    for (label, choices) in [
        (COMPARE_LABEL, &menu.branches),
        (COMMIT_SOURCE_LABEL, &menu.commits),
        (TURN_SOURCE_LABEL, &menu.turns),
    ] {
        if choices.is_empty() {
            continue;
        }
        let items: Vec<_> = choices
            .iter()
            .map(|choice| (choice.label.clone(), choice.chosen, choose(choice)))
            .collect();
        let list = choose_list(window, cx, items.into_iter());
        popup = popup.item(PopupMenuItem::submenu(label, list));
    }
    popup
}
