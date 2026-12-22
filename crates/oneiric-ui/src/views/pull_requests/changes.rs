//! The open pull request's Changes tab, as the design canvas's boards 12
//! and 13 draw it: "Files" and how many, each file a row that unfolds to
//! its diff, with a mark for those viewed; lines picked by their numbers
//! to comment on; and at the foot the bar that starts and submits a review.

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnyElement, App, Context, ElementId, InteractiveElement as _, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, ParentElement as _, Pixels, Role, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div, px, relative, svg,
};
use gpui_component::WindowExt as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::dialog::DialogFooter;
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, Sizable as _};
use oneiric_protocol::pull_requests::WireReviewEvent;

use super::super::{WorkspaceView, changes};
use super::threads::{DIFF_LEFT, DIFF_RIGHT, line_colors};
use super::{CHECK_ICON, COMMENT_ICON, LEFT};
use crate::components::{Checkbox, MenuTrigger, SplitButton, TriggerFace};
use crate::elements::{Accessible as _, Tag, selector};
use crate::theme::{ActiveColors as _, Color, IconSize, Radius, StyledTypography as _, TextSize};
use crate::view_model::Tone;
use crate::view_model::changes::CheckState;
use crate::view_model::pull_request_panel::changes::{
    DiffFileRow, DiffLineRow, ReviewBar, ReviewStep,
};
use crate::view_model::pull_request_panel::editing::EditTarget;

const CHEVRON_DOWN_ICON: &str = "icons/chevron-down.svg";
const CHEVRON_RIGHT_ICON: &str = "icons/chevron-right.svg";
const PLUS_ICON: &str = "icons/plus.svg";
const PENCIL_ICON: &str = "icons/pencil.svg";
const REVIEW_MENU_LABEL: &str = "More ways to review";
/// A row of the file list, and a line of a diff: board 12's.
const FILE_HEIGHT: Pixels = px(28.);
const LINE_HEIGHT: Pixels = px(22.);
/// A line's number's column.
const GUTTER: Pixels = px(44.);
/// "1 of 6 viewed"'s bar.
const PROGRESS_WIDTH: Pixels = px(56.);
const PROGRESS_HEIGHT: Pixels = px(4.);
const DISCARD_WIDTH: Pixels = px(380.);

/// "Files" and how many; a click folds them all away.
pub(super) fn files_header(count: u64, open: bool, cx: &mut Context<WorkspaceView>) -> AnyElement {
    let colors = cx.colors().clone();
    div()
        .id(selector::PULL_REQUEST_FILES)
        .w_full()
        .h(FILE_HEIGHT)
        .mt_1()
        .px(px(10.))
        .flex()
        .items_center()
        .gap_1p5()
        .typography(TextSize::Ui, cx)
        .text_color(colors.color(Color::Secondary))
        .cursor_pointer()
        .hover(move |style| style.bg(colors.ghost_element_hover))
        .child(chevron(open, cx))
        .child(div().flex_1().child("Files"))
        .child(
            div()
                .flex_none()
                .px_1()
                .rounded(px(3.))
                .bg(cx.colors().element_hover)
                .typography(TextSize::Hint, cx)
                .child(count.to_string()),
        )
        .on_click(cx.listener(|this, _, _window, cx| {
            this.model.pull_request_panel_mut().toggle_files();
            cx.notify();
        }))
        .tagged(Tag::new(
            selector::PULL_REQUEST_FILES,
            Role::Button,
            if open { "Fold Files" } else { "Unfold Files" },
        ))
        .w_full()
        .into_any_element()
}

fn chevron(open: bool, cx: &App) -> impl IntoElement {
    svg()
        .flex_none()
        .path(if open {
            CHEVRON_DOWN_ICON
        } else {
            CHEVRON_RIGHT_ICON
        })
        .size(IconSize::XSmall.px())
        .text_color(cx.colors().color(Color::Muted))
}

/// A file: its kind, name and folder, how many threads wait on it, the
/// lines it changes, and whether it is viewed. A click unfolds its diff.
pub(super) fn diff_file(row: DiffFileRow, cx: &mut Context<WorkspaceView>) -> AnyElement {
    let colors = cx.colors().clone();
    let index = row.index;
    let selector = selector::pull_request_file(index);
    let title: SharedString = row.file.title.clone().into();
    let tooltip = title.clone();
    let threads = (row.threads > 0).then(|| {
        let warning = colors.tone(Tone::Warning);
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap_1()
            .typography(TextSize::Meta, cx)
            .text_color(warning)
            .child(svg().path(COMMENT_ICON).size(px(12.)).text_color(warning))
            .child(row.threads.to_string())
    });
    let viewed = Checkbox::new(
        Tag::new(
            selector::pull_request_file_viewed(index),
            Role::CheckBox,
            format!("Viewed {}", row.file.path),
        ),
        if row.viewed {
            CheckState::Checked
        } else {
            CheckState::Unchecked
        },
    )
    .filled()
    .on_click(cx.listener(move |this, _, _window, cx| {
        let request = this.model.pull_request_panel_mut().toggle_viewed(index);
        this.act_on_pull_request(request, cx);
    }));
    div()
        .id(ElementId::Name(selector.clone().into()))
        .w_full()
        .h(FILE_HEIGHT)
        .pl_2()
        .pr(DIFF_RIGHT)
        .flex()
        .items_center()
        .gap_2()
        .typography(TextSize::Ui, cx)
        .text_color(colors.text)
        .cursor_pointer()
        .hover(move |style| style.bg(colors.ghost_element_hover))
        .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
        .child(chevron(row.open, cx))
        .child(changes::badge(row.file.badge, cx))
        .child(div().min_w_0().truncate().child(row.file.name))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(cx.colors().color(Color::Muted))
                .child(row.file.folder),
        )
        .children(threads)
        .children(row.file.lines.map(|lines| changes::line_counts(lines, cx)))
        .child(viewed)
        .on_click(cx.listener(move |this, _, _window, cx| {
            this.model.pull_request_panel_mut().toggle_file(index);
            cx.notify();
        }))
        .tagged(Tag::new(selector, Role::Button, title))
        .w_full()
        .into_any_element()
}

/// Lines left out, and what the next ones are in.
pub(super) fn hunk_gap(context: &str, cx: &App) -> AnyElement {
    div()
        .h(LINE_HEIGHT)
        .pl(DIFF_LEFT + px(14.))
        .pr(DIFF_RIGHT)
        .flex()
        .items_center()
        .typography(TextSize::Meta, cx)
        .text_color(cx.colors().color(Color::Placeholder))
        .child(div().min_w_0().truncate().child(format!("⋯ {context}")))
        .into_any_element()
}

/// A line of a diff: its number, which picks it to comment on (dragging or
/// Shift picks more), and its text.
pub(super) fn diff_line(line: DiffLineRow, cx: &mut Context<WorkspaceView>) -> AnyElement {
    let colors = cx.colors().clone();
    let (fill, number) = line_colors(line.kind, &colors);
    let at = line.at;
    let group: SharedString = format!("diff-line-{}-{}-{}", at.file, at.hunk, at.line).into();
    let selector = selector::diff_line(at.file, at.hunk, at.line);
    let add = div()
        .absolute()
        .left(px(4.))
        .top(px(3.))
        .size(px(16.))
        .rounded(px(3.))
        .flex()
        .items_center()
        .justify_center()
        .bg(colors.accent)
        .when(!line.starts_selection, |add| {
            add.invisible()
                .group_hover(group.clone(), |style| style.visible())
        })
        .child(
            svg()
                .path(PLUS_ICON)
                .size(px(10.))
                .text_color(colors.window_background),
        );
    let gutter = div()
        .id(ElementId::Name(selector.clone().into()))
        .relative()
        .w(GUTTER)
        .h(LINE_HEIGHT)
        .pr(px(12.))
        .flex()
        .items_center()
        .justify_end()
        .text_color(number)
        .cursor_pointer()
        .child(add)
        .children(line.number.map(|number| number.to_string()))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                this.model
                    .pull_request_panel_mut()
                    .press_line(at, event.modifiers.shift);
                cx.notify();
            }),
        )
        .tagged(Tag::new(
            selector,
            Role::Button,
            format!("Comment on line {}", line.number.unwrap_or_default()),
        ))
        .flex_none();
    div()
        .group(group)
        .w_full()
        .pl(DIFF_LEFT)
        .pr(DIFF_RIGHT)
        .when(line.last, |row| row.pb(px(2.)))
        .on_mouse_move(
            cx.listener(move |this, event: &MouseMoveEvent, _window, cx| {
                if event.pressed_button == Some(MouseButton::Left)
                    && this.model.pull_request_panel().is_dragging()
                    && this.model.pull_request_boxes().drag_line(at)
                {
                    // Which lines are picked changed: draw them again.
                    this.model.pull_request_panel_mut();
                    cx.notify();
                }
            }),
        )
        .child(
            div()
                .relative()
                .h(LINE_HEIGHT)
                .flex()
                .items_center()
                .overflow_hidden()
                .bg(colors.window_background)
                .border_color(colors.border)
                .border_l_1()
                .border_r_1()
                .when(line.first, |row| {
                    row.border_t_1().rounded_t(Radius::Control.px())
                })
                .when(line.last, |row| {
                    row.border_b_1().rounded_b(Radius::Control.px())
                })
                .typography(TextSize::Code, cx)
                .text_color(colors.text)
                .child(
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .map(|row| {
                            if line.selected {
                                row.bg(colors.accent.opacity(0.16))
                            } else {
                                row.when_some(fill, |row, fill| row.bg(fill))
                            }
                        })
                        .child(gutter)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(SharedString::from(line.text)),
                        ),
                )
                .when(line.selected, |row| {
                    row.child(
                        div()
                            .absolute()
                            .left_0()
                            .top_0()
                            .w(px(2.))
                            .h_full()
                            .bg(colors.accent),
                    )
                }),
        )
        .into_any_element()
}

/// That a review is started, with a way out of it.
pub(super) fn review_banner(
    text: String,
    busy: bool,
    cx: &mut Context<WorkspaceView>,
) -> AnyElement {
    let colors = cx.colors().clone();
    let accent = colors.accent;
    let discard = div()
        .id(selector::PULL_REQUEST_REVIEW_DISCARD)
        .flex_none()
        .map(|discard| {
            if busy {
                return discard.text_color(colors.color(Color::Disabled));
            }
            discard
                .text_color(colors.color(Color::Muted))
                .cursor_pointer()
                .hover(move |style| style.text_color(colors.text))
                .on_click(cx.listener(|this, _, window, cx| this.ask_to_discard_review(window, cx)))
        })
        .child("Discard")
        .tagged(Tag::new(
            selector::PULL_REQUEST_REVIEW_DISCARD,
            Role::Button,
            "Discard the review",
        ))
        .flex_none();
    div()
        .px(LEFT)
        .pt_2()
        .child(
            div()
                .px(px(10.))
                .py_2()
                .flex()
                .items_center()
                .gap_2()
                .rounded(Radius::Block.px())
                .border_1()
                .border_color(accent.opacity(0.2))
                .bg(accent.opacity(0.07))
                .typography(TextSize::Meta, cx)
                .text_color(cx.colors().color(Color::Secondary))
                .child(div().flex_none().size(px(7.)).rounded_full().bg(accent))
                .child(div().flex_1().min_w_0().truncate().child(text))
                .child(discard),
        )
        .into_any_element()
}

impl WorkspaceView {
    /// Discarding takes the comments along: ask first.
    fn ask_to_discard_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _window, cx| {
            let view = view.clone();
            dialog
                .title(
                    div()
                        .typography(TextSize::Ui, cx)
                        .child("Discard your review?"),
                )
                .w(DISCARD_WIDTH)
                .child(
                    div()
                        .typography(TextSize::Ui, cx)
                        .text_color(cx.colors().text_muted)
                        .child("Its pending comments are deleted. Nobody else has seen them."),
                )
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new("discard-review-cancel")
                                .label("Keep it")
                                .outline()
                                .small()
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("discard-review-confirm")
                                .label("Discard")
                                .danger()
                                .small()
                                .on_click(move |_, window, cx| {
                                    let _ = view.update(cx, |this, cx| {
                                        let request =
                                            this.model.pull_request_panel_mut().discard_review();
                                        this.act_on_pull_request(request, cx);
                                    });
                                    window.close_dialog(cx);
                                }),
                        ),
                )
        });
    }

    fn review_pull_request(&mut self, step: ReviewStep, cx: &mut Context<Self>) {
        let text = self.pull_request_editor.text(cx);
        let request = self.model.pull_request_panel_mut().review(step, &text);
        self.act_on_pull_request(request, cx);
    }

    /// The bar at the Changes tab's foot: what it is about, how much is
    /// viewed, and the review's main button with the other verdicts.
    pub(super) fn render_review_bar(&self, bar: ReviewBar, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.colors().clone();
        let summary = self
            .model
            .pull_request_panel()
            .summary_editor()
            .map(|editor| self.render_editor(editor, cx));
        let (label, tone, step) = bar.main;
        let tag = Tag::new(selector::PULL_REQUEST_REVIEW, Role::Button, label);
        let button = if bar.menu.is_empty() {
            SplitButton::alone(tag)
        } else {
            let view = cx.entity().downgrade();
            let (items, busy) = (bar.menu.clone(), bar.busy);
            let menu = MenuTrigger::new(
                Tag::new(
                    selector::PULL_REQUEST_REVIEW_MENU,
                    Role::Button,
                    REVIEW_MENU_LABEL,
                ),
                TriggerFace::FilledEnd,
            )
            .dropdown_menu_with_anchor(Anchor::BottomRight, move |mut menu, _, _| {
                for (label, step) in items.clone() {
                    let view = view.clone();
                    menu = menu.item(PopupMenuItem::new(label).disabled(busy).on_click(
                        move |_, _, cx| {
                            let _ = view.update(cx, |this, cx| this.review_pull_request(step, cx));
                        },
                    ));
                }
                menu
            });
            SplitButton::new(tag, menu)
        }
        .fill(tone)
        .when(
            step == ReviewStep::Submit(WireReviewEvent::Approve),
            |button| button.icon(Icon::empty().path(CHECK_ICON)),
        )
        .disabled(bar.busy)
        .on_click(cx.listener(move |this, _, _window, cx| this.review_pull_request(step, cx)));
        let viewed = bar.viewed.map(|(said, (viewed, of))| {
            let share = viewed as f32 / of.max(1) as f32;
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_none()
                        .w(PROGRESS_WIDTH)
                        .h(PROGRESS_HEIGHT)
                        .rounded(px(2.))
                        .overflow_hidden()
                        .bg(colors.element_filled)
                        .child(
                            div()
                                .h_full()
                                .w(relative(share))
                                .bg(colors.tone(Tone::Success)),
                        ),
                )
                .child(div().flex_none().child(said))
        });
        let add_summary = bar.summary.then(|| {
            div()
                .id(selector::PULL_REQUEST_REVIEW_SUMMARY)
                .flex()
                .items_center()
                .gap_1p5()
                .cursor_pointer()
                .hover(move |style| style.text_color(colors.text))
                .on_click(cx.listener(|this, _, _window, cx| {
                    this.model
                        .pull_request_panel_mut()
                        .edit(EditTarget::Summary);
                    cx.notify();
                }))
                .child(Icon::empty().path(PENCIL_ICON).size(IconSize::XSmall.px()))
                .child("Add a summary")
                .tagged(Tag::new(
                    selector::PULL_REQUEST_REVIEW_SUMMARY,
                    Role::Button,
                    "Add a summary",
                ))
        });
        div()
            .flex_none()
            .px_3()
            .py_2p5()
            .flex()
            .flex_col()
            .gap_2()
            .border_t_1()
            .border_color(cx.colors().border)
            .typography(TextSize::Meta, cx)
            .text_color(cx.colors().color(Color::Secondary))
            .child(
                div()
                    .text_color(cx.colors().color(Color::Placeholder))
                    .child(bar.note),
            )
            .children(summary)
            .child(
                div()
                    .min_h(px(26.))
                    .flex()
                    // In the narrowest panel the button goes under the rest.
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .children(viewed)
                    .children(add_summary)
                    .child(div().flex_1())
                    .child(button),
            )
            .into_any_element()
    }
}
