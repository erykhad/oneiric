//! The review pane's Changes tab, as the design canvas's ConvEdits board
//! draws it: a row with the thread's branch, how far it is from its
//! upstream and how many files differ, and a refresh button; then the
//! tracked and untracked files, each section under its title and count,
//! each file as a 28px row (its kind's mark, its name, its folder muted,
//! the lines it adds and removes), in a virtualized list; or one line
//! saying why there is nothing to list, as Zed's empty panels do. The
//! canvas's "All changes" menu, staging and diffs are left out: they have
//! no data yet.
//!
//! The view only draws rows; what each says comes from
//! [`crate::view_model::changes`].

use gpui::{
    AnyElement, App, Context, InteractiveElement as _, IntoElement, ParentElement, Pixels, Role,
    StatefulInteractiveElement as _, Styled, div, px, size, svg,
};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, v_virtual_list};

use super::{WorkspaceEvent, WorkspaceView};
use crate::components::{EmptyState, IconButton};
use crate::elements::{Accessible as _, Tag, selector};
use crate::theme::{ActiveColors as _, Color, IconSize, StyledTypography as _, TextSize};
use crate::view_model::changes::{Badge, ChangeRow, ChangesBody, FileRow, REFRESH_LABEL};

const GIT_BRANCH_ICON: &str = "icons/git-branch.svg";
const REFRESH_ICON: &str = "icons/refresh-cw.svg";
const PLUS_ICON: &str = "icons/plus.svg";
const MINUS_ICON: &str = "icons/minus.svg";
const ARROW_RIGHT_ICON: &str = "icons/arrow-right.svg";
const X_ICON: &str = "icons/x.svg";
const CHEVRON_DOWN_ICON: &str = "icons/chevron-down.svg";
/// The row over the files: 36, as the canvas's toolbar row.
const TOOLBAR_HEIGHT: Pixels = px(36.);
/// A section's title row and a file's row: 28, as the canvas draws them.
const ROW_HEIGHT: Pixels = px(28.);
/// A file's mark: a 14px square, its kind's tone as its outline.
const BADGE_SIZE: Pixels = px(14.);

impl WorkspaceView {
    /// The Changes tab's body: its toolbar while the folder is in a
    /// repository, then the files or why there are none.
    pub(super) fn render_changes(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let changes = self.model.changes();
        let toolbar = changes.header().map(|header| {
            let colors = cx.colors();
            let count = changes.count().unwrap_or(0);
            let branch = div()
                .id("changes-branch")
                .min_w_0()
                .flex()
                .items_center()
                .gap_1p5()
                .child(
                    svg()
                        .flex_none()
                        .path(GIT_BRANCH_ICON)
                        .size(IconSize::Small.px())
                        .text_color(colors.color(Color::Muted)),
                )
                .child(div().min_w_0().truncate().child(header.branch.clone()))
                .children(header.sync.clone().map(|sync| {
                    div()
                        .flex_none()
                        .typography(TextSize::Meta, cx)
                        .text_color(colors.color(Color::Muted))
                        .child(sync)
                }));
            let branch = match header.upstream {
                Some(upstream) => branch
                    .tooltip(move |window, cx| {
                        Tooltip::new(format!("Tracking {upstream}")).build(window, cx)
                    })
                    .into_any_element(),
                None => branch.into_any_element(),
            };
            let refresh = IconButton::new(
                Tag::new(selector::CHANGES_REFRESH, Role::Button, REFRESH_LABEL),
                Icon::empty().path(REFRESH_ICON),
            )
            .on_click(cx.listener(|_this, _, _window, cx| {
                cx.emit(WorkspaceEvent::RefreshGitStatus);
            }));
            div()
                .h(TOOLBAR_HEIGHT)
                .flex_none()
                .flex()
                .items_center()
                .gap_2()
                .pl_3()
                .pr(px(6.))
                .typography(TextSize::Ui, cx)
                .text_color(colors.text)
                .child(branch)
                .child(div().flex_1())
                .children((count > 0).then(|| {
                    div()
                        .flex_none()
                        .typography(TextSize::Meta, cx)
                        .text_color(colors.color(Color::Muted))
                        .child(if count == 1 {
                            "1 file".to_owned()
                        } else {
                            format!("{count} files")
                        })
                }))
                .child(refresh)
        });
        let body = match changes.body() {
            ChangesBody::Empty(message) => EmptyState::new(message).into_any_element(),
            ChangesBody::Files => self.render_change_rows(cx),
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .children(toolbar)
            .child(body)
            .children(self.render_git_bar(cx))
            .into_any_element()
    }

    /// The files, sections and all, in a virtualized list.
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

/// A section's title and count, under an open chevron: "Tracked 2".
pub(super) fn section(title: &'static str, count: usize, cx: &App) -> AnyElement {
    let colors = cx.colors();
    div()
        .h(ROW_HEIGHT)
        .px(px(10.))
        .flex()
        .items_center()
        .gap_1p5()
        .typography(TextSize::Ui, cx)
        .text_color(colors.color(Color::Muted))
        .child(
            svg()
                .flex_none()
                .path(CHEVRON_DOWN_ICON)
                .size(IconSize::XSmall.px())
                .text_color(colors.color(Color::Placeholder)),
        )
        .child(div().flex_1().child(title))
        .child(
            div()
                .flex_none()
                .min_w(px(16.))
                .h(px(16.))
                .px_1()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(3.))
                .bg(colors.element_filled)
                .typography(TextSize::Meta, cx)
                .child(count.to_string()),
        )
        .into_any_element()
}

/// A file's row: its kind's mark, its name, its folder, its line counts;
/// its whole path and kind in a tooltip.
fn file_row(index: usize, file: FileRow, cx: &App) -> AnyElement {
    let colors = cx.colors();
    let tone = colors.tone(file.badge.tone());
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
    div()
        .id(("change-file", index))
        .h(ROW_HEIGHT)
        .pl_2()
        .pr(px(10.))
        .flex()
        .items_center()
        .gap_2()
        .typography(TextSize::Ui, cx)
        .text_color(colors.text)
        .hover(|style| style.bg(colors.ghost_element_hover))
        .tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx))
        .child(badge)
        .child(div().flex_none().child(file.name.clone()))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(colors.color(Color::Muted))
                .child(file.folder),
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
        .px(px(10.))
        .flex()
        .items_center()
        .typography(TextSize::Meta, cx)
        .text_color(cx.colors().color(Color::Placeholder))
        .child(text)
        .into_any_element()
}
