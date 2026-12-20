//! The review pane's Changes tab, as the design canvas's ConvEdits board
//! draws it: a row with the thread's branch, how far it is from its
//! upstream and how many files differ, and a refresh button; then the
//! tracked and untracked files, each section under its title and count,
//! each file as a 28px row (its kind's mark, its name, its folder muted,
//! the lines it adds and removes), in a virtualized list; or one line
//! saying why there is nothing to list, as Zed's empty panels do. The
//! canvas's "All changes" menu and staging are left out: they have no
//! data yet.
//!
//! Clicking a file opens its diff under it, as the GitReviewChanges board
//! draws it: a code well, a 22px row per line with its old and new
//! numbers in two gutters, added and removed lines in their tones, each
//! hunk under its header, in the same virtualized list. Clicking a line
//! selects it, shift-clicking extends the selection, drawn in the accent
//! with a bar at its left edge. The board's comment box is left out until
//! pull requests exist.
//!
//! The view only draws rows; what each says comes from
//! [`crate::view_model::changes`].

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, ClickEvent, Context, InteractiveElement as _, IntoElement, ParentElement,
    Pixels, Role, StatefulInteractiveElement as _, Styled, div, px, size, svg,
};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, v_virtual_list};

use super::{WorkspaceEvent, WorkspaceView};
use crate::components::{EmptyState, IconButton};
use crate::elements::{Accessible as _, Tag, selector};
use crate::theme::{ActiveColors as _, Color, IconSize, StyledTypography as _, TextSize};
use crate::view_model::changes::{
    Badge, ChangeRow, ChangesBody, DiffLineRow, DiffRow, DiffRowKind, FileRow, REFRESH_LABEL,
};
use oneiric_protocol::git::WireLineKind;

const GIT_BRANCH_ICON: &str = "icons/git-branch.svg";
const REFRESH_ICON: &str = "icons/refresh-cw.svg";
const PLUS_ICON: &str = "icons/plus.svg";
const MINUS_ICON: &str = "icons/minus.svg";
const ARROW_RIGHT_ICON: &str = "icons/arrow-right.svg";
const X_ICON: &str = "icons/x.svg";
const CHEVRON_DOWN_ICON: &str = "icons/chevron-down.svg";
const CHEVRON_RIGHT_ICON: &str = "icons/chevron-right.svg";
/// The row over the files: 36, as the canvas's toolbar row.
const TOOLBAR_HEIGHT: Pixels = px(36.);
/// A section's title row and a file's row: 28, as the canvas draws them.
const ROW_HEIGHT: Pixels = px(28.);
/// A file's mark: a 14px square, its kind's tone as its outline.
const BADGE_SIZE: Pixels = px(14.);
/// A diff's line, hunk header or note: 22, the code style's line height.
const DIFF_ROW_HEIGHT: Pixels = px(22.);
/// The diff's well sits 2 below its file's row and 8 above the next,
/// inset 24 from the left (past the chevron) and 10 from the right, with
/// 2 inside its edges, as the board draws it.
const WELL_GAP_ABOVE: Pixels = px(2.);
const WELL_GAP_BELOW: Pixels = px(8.);
const WELL_INSET: Pixels = px(2.);
/// A gutter's width per digit of the widest line number (the code font's
/// digits are about 7.8 wide), and the room around its numbers.
const GUTTER_DIGIT: Pixels = px(8.);
const GUTTER_PAD: Pixels = px(10.);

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

    /// The files, sections and all, with each open file's diff, in a
    /// virtualized list.
    fn render_change_rows(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let sizes = std::rc::Rc::new(
            self.model
                .changes()
                .rows()
                .iter()
                .map(|row| size(px(0.), row_height(row)))
                .collect::<Vec<_>>(),
        );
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
                                    ChangeRow::Diff(row) => diff_row(index, row, cx),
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
fn section(title: &'static str, count: usize, cx: &App) -> AnyElement {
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

/// How tall `row` is: a diff's first and last rows carry its well's gaps
/// and insets.
fn row_height(row: &ChangeRow) -> Pixels {
    match row {
        ChangeRow::Diff(row) => diff_row_height(row.top, row.bottom),
        ChangeRow::Section { .. } | ChangeRow::File(_) | ChangeRow::Omitted(_) => ROW_HEIGHT,
    }
}

/// How tall a diff's row is, with the well's gap and inset above it if it
/// is the first and below it if it is the last.
fn diff_row_height(top: bool, bottom: bool) -> Pixels {
    let mut height = DIFF_ROW_HEIGHT;
    if top {
        height += WELL_GAP_ABOVE + WELL_INSET;
    }
    if bottom {
        height += WELL_INSET + WELL_GAP_BELOW;
    }
    height
}

/// A file's row: a chevron (open or closed), its kind's mark, its name,
/// its folder, its line counts; its whole path and kind in a tooltip.
/// Clicking it opens or closes its diff.
fn file_row(index: usize, file: FileRow, cx: &Context<WorkspaceView>) -> AnyElement {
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
    let path = file.path.clone();
    let chevron = svg()
        .flex_none()
        .path(if file.open {
            CHEVRON_DOWN_ICON
        } else {
            CHEVRON_RIGHT_ICON
        })
        .size(IconSize::XSmall.px())
        .text_color(colors.color(Color::Placeholder));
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
        .cursor_pointer()
        .hover(|style| style.bg(colors.ghost_element_hover))
        .tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx))
        .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
            if let Some(request) = this.model.changes_mut().toggle_file(&path) {
                cx.emit(WorkspaceEvent::ReadFileDiff(request));
            }
            cx.notify();
        }))
        .child(chevron)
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

/// A row of an open file's diff, in the file's code well: its part of the
/// well's edge, then a line, a hunk's header or a note.
fn diff_row(index: usize, row: DiffRow, cx: &Context<WorkspaceView>) -> AnyElement {
    let colors = cx.colors();
    let content = match row.kind {
        DiffRowKind::Line(line) => diff_line(index, line, cx),
        DiffRowKind::Hunk { header } => div()
            .h(DIFF_ROW_HEIGHT)
            .px(px(10.))
            .flex()
            .items_center()
            .typography(TextSize::CodeSmall, cx)
            .text_color(colors.text_gutter)
            .child(div().min_w_0().truncate().child(header))
            .into_any_element(),
        DiffRowKind::Note { text, error } => div()
            .h(DIFF_ROW_HEIGHT)
            .px(px(10.))
            .flex()
            .items_center()
            .typography(TextSize::Meta, cx)
            .text_color(if error {
                colors.tone(crate::view_model::Tone::Error)
            } else {
                colors.color(Color::Muted)
            })
            .child(div().min_w_0().truncate().child(text))
            .into_any_element(),
    };
    let mut well = div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .bg(colors.window_background)
        .border_l_1()
        .border_r_1()
        .border_color(colors.border_variant)
        .child(content);
    if row.top {
        well = well.border_t_1().rounded_t(px(4.)).pt(WELL_INSET);
    }
    if row.bottom {
        well = well.border_b_1().rounded_b(px(4.)).pb(WELL_INSET);
    }
    div()
        .w_full()
        .h(diff_row_height(row.top, row.bottom))
        .pl(px(24.))
        .pr(px(10.))
        .when(row.top, |this| this.pt(WELL_GAP_ABOVE))
        .when(row.bottom, |this| this.pb(WELL_GAP_BELOW))
        .flex()
        .child(well)
        .into_any_element()
}

/// One line of a diff: its old and new numbers, its text, tinted by its
/// kind, or in the accent with a bar at its left while selected. Clicking
/// selects it; shift-clicking extends the selection to it.
fn diff_line(index: usize, line: DiffLineRow, cx: &Context<WorkspaceView>) -> AnyElement {
    let colors = cx.colors();
    let (background, gutter) = match line.kind {
        WireLineKind::Added => (Some(colors.added_background), colors.added_gutter),
        WireLineKind::Removed => (Some(colors.deleted_background), colors.deleted_gutter),
        WireLineKind::Context => (None, colors.text_gutter),
    };
    let digits = line.digits.max(2);
    let gutter_width = GUTTER_DIGIT * digits as f32 + GUTTER_PAD;
    let number = |number: String| {
        div()
            .w(gutter_width)
            .flex_none()
            .pr(px(8.))
            .flex()
            .justify_end()
            .text_color(gutter)
            .child(number)
    };
    let label = match (line.old.is_empty(), line.new.is_empty()) {
        (false, true) => format!("Line {} removed", line.old),
        (true, false) => format!("Line {} added", line.new),
        _ => format!("Line {}", line.new),
    };
    let (path, at) = (line.path.clone(), line.index);
    div()
        .id(("diff-line", index))
        .relative()
        .w_full()
        .h(DIFF_ROW_HEIGHT)
        .flex()
        .items_center()
        .typography(TextSize::Code, cx)
        .whitespace_nowrap()
        .cursor_pointer()
        .when_some(background, |this, background| this.bg(background))
        .when(line.selected, |this| {
            this.bg(colors.accent_background).child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .bottom_0()
                    .w(px(2.))
                    .bg(colors.accent),
            )
        })
        .on_click(cx.listener(move |this, event: &ClickEvent, _window, cx| {
            this.model
                .changes_mut()
                .click_line(&path, at, event.modifiers().shift);
            cx.notify();
        }))
        .child(number(line.old))
        .child(number(line.new))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(colors.text_code)
                .child(if line.text.is_empty() {
                    " ".to_owned()
                } else {
                    line.text
                }),
        )
        .tagged(Tag::new(selector::diff_line(index), Role::ListItem, label))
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
