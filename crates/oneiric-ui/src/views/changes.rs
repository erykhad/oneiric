//! The review pane's Changes tab, as Zed's git panel draws it (and the
//! design canvas's board 0): a header with the refresh and view options
//! buttons; the files, each section under its title and count, each file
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
    Anchor, AnyElement, App, Context, InteractiveElement as _, IntoElement, ParentElement, Pixels,
    Role, StatefulInteractiveElement as _, Styled, Window, div, px, size, svg,
};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, v_virtual_list};

use super::{WorkspaceEvent, WorkspaceView};
use crate::components::{EmptyState, IconButton, MenuTrigger, TriggerFace};
use crate::elements::{Accessible as _, Tag, selector};
use crate::theme::{
    ActiveColors as _, BarHeight, Color, IconSize, StyledTypography as _, TextSize,
};
use crate::view_model::changes::{
    Badge, ChangeRow, ChangesBody, FileRow, REFRESH_LABEL, VIEW_OPTIONS_LABEL,
};

const PLUS_ICON: &str = "icons/plus.svg";
const MINUS_ICON: &str = "icons/minus.svg";
const ARROW_RIGHT_ICON: &str = "icons/arrow-right.svg";
const X_ICON: &str = "icons/x.svg";
const FOLDER_ICON: &str = "icons/folder.svg";
const REFRESH_ICON: &str = "icons/refresh-cw.svg";
const FILTER_ICON: &str = "icons/list-filter.svg";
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

    /// Zed's changes header: its buttons at the end, refresh and the view
    /// options menu.
    fn render_changes_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let refresh = IconButton::new(
            Tag::new(selector::CHANGES_REFRESH, Role::Button, REFRESH_LABEL),
            Icon::empty().path(REFRESH_ICON),
        )
        .on_click(cx.listener(|_this, _, _window, cx| {
            cx.emit(WorkspaceEvent::RefreshGitStatus);
        }));
        let view = cx.entity().downgrade();
        let menu_view = self.model.changes().view_menu();
        let view_options = MenuTrigger::new(
            Tag::new(selector::VIEW_OPTIONS, Role::Button, VIEW_OPTIONS_LABEL),
            TriggerFace::Icon(Box::new(Icon::empty().path(FILTER_ICON))),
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
                            let _ = view.update(cx, |this, cx| {
                                this.model.changes_mut().choose(choice);
                                cx.notify();
                            });
                        },
                    ));
                }
            }
            menu
        });
        div()
            .h(BarHeight::Header.height())
            .flex_none()
            .flex()
            .items_center()
            .justify_end()
            .gap_1()
            .pl_1()
            .pr_2()
            .child(refresh)
            .child(view_options)
            .into_any_element()
    }

    /// The files, sections and folders and all, in a virtualized list.
    fn render_change_rows(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let count = self.model.changes().rows().len();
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
                        let rows = this.model.changes().rows();
                        range
                            .filter_map(|index| {
                                Some(match rows.get(index)?.clone() {
                                    ChangeRow::Section { title, count } => {
                                        section(title, count, cx)
                                    }
                                    ChangeRow::Folder { name, depth } => folder(name, depth, cx),
                                    ChangeRow::File(file) => file_row(index, file, cx),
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

/// A section's title and count, as Zed's list header: "Tracked 2".
fn section(title: &'static str, count: usize, cx: &App) -> AnyElement {
    let colors = cx.colors();
    div()
        .h(ROW_HEIGHT)
        .pl(ROW_START)
        .pr(ROW_END)
        .flex()
        .items_center()
        .gap_2()
        .typography(TextSize::Meta, cx)
        .text_color(colors.color(Color::Muted))
        .child(div().flex_1().child(title))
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
                .child(count.to_string()),
        )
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
fn file_row(index: usize, file: FileRow, cx: &App) -> AnyElement {
    let colors = cx.colors();
    let tone = colors.tone(file.badge.tone());
    let deleted = file.badge == Badge::Deleted;
    let mark = match file.badge {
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
    let badge = div()
        .flex_none()
        .size(BADGE_SIZE)
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(3.))
        .border_1()
        .border_color(tone)
        .child(mark);
    let lines = file.lines.map(|(added, removed)| {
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
        .hover(|style| style.bg(colors.ghost_element_hover))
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
        .tagged(Tag::new(
            selector::change_file(index),
            Role::ListItem,
            file.title,
        ))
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
