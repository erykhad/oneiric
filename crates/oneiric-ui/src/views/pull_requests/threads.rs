//! Review threads, as the design canvas's board 8 draws them in the
//! activity: a card with where it is and a way to its lines, the lines it
//! is about, everything said in it, and its answer; and as board 13 draws
//! them on their lines, without either; under its file it has both. A
//! resolved one is a line until it
//! is unfolded.

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, Context, Div, ElementId, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, Role, StatefulInteractiveElement as _, Styled as _, div, px, svg,
};
use oneiric_protocol::pull_requests::WireLineKind;

use super::super::WorkspaceView;
use super::{CHECK_ICON, COMMENT_ICON, LEFT, avatar, markdown};
use crate::components::ActionButton;
use crate::elements::{Accessible as _, Tag, selector};
use crate::theme::{
    ActiveColors as _, Color, ControlSize, OneiricColors, Radius, StyledTypography as _, TextSize,
};
use crate::view_model::Tone;
use crate::view_model::pull_request_panel::editing::EditTarget;
use crate::view_model::pull_request_panel::{ExcerptLine, ThreadCard, ThreadCommentRow};

const CHEVRON_DOWN_ICON: &str = "icons/chevron-down.svg";
/// A line of an excerpt, and its number's column.
const EXCERPT_LINE: Pixels = px(19.);
const EXCERPT_GUTTER: Pixels = px(36.);
/// How far what is on a diff's lines is from the panel's edges.
pub(super) const DIFF_LEFT: Pixels = px(24.);
pub(super) const DIFF_RIGHT: Pixels = px(10.);

/// A diff line's fill and its number's colour.
pub(super) fn line_colors(
    kind: WireLineKind,
    colors: &OneiricColors,
) -> (Option<gpui::Hsla>, gpui::Hsla) {
    match kind {
        WireLineKind::Added => (Some(colors.added_background), colors.tone(Tone::Added)),
        WireLineKind::Deleted => (Some(colors.deleted_background), colors.tone(Tone::Deleted)),
        WireLineKind::Context => (None, colors.color(Color::Placeholder)),
    }
}

impl WorkspaceView {
    /// A review thread.
    pub(super) fn render_thread(&self, card: ThreadCard, cx: &mut Context<Self>) -> AnyElement {
        let in_diff = card.in_diff;
        let content = if card.open {
            self.render_open_thread(card, cx)
        } else {
            render_folded_thread(card, cx)
        };
        div()
            .w_full()
            .map(|space| {
                if in_diff {
                    space.pl(DIFF_LEFT).pr(DIFF_RIGHT).py(px(2.))
                } else {
                    space.px(LEFT).pb(px(10.))
                }
            })
            .child(content)
            .into_any_element()
    }

    fn render_open_thread(&self, card: ThreadCard, cx: &mut Context<Self>) -> Div {
        let colors = cx.colors().clone();
        let header = card.headed.then(|| thread_header(&card, cx));
        let excerpt = (!card.excerpt.is_empty()).then(|| excerpt(card.excerpt.clone(), cx));
        let comments: Vec<AnyElement> = card
            .comments
            .into_iter()
            .map(|comment| self.render_thread_comment(comment, card.busy, cx))
            .collect();
        let more = card.more.map(|more| {
            div()
                .px(px(10.))
                .pt_1p5()
                .typography(TextSize::Meta, cx)
                .text_color(colors.color(Color::Placeholder))
                .child(more)
        });
        let (reply_to, resolve) = (card.id.clone(), card.id.clone());
        let resolved = card.resolved.is_some();
        let buttons = (card.can_reply || card.can_resolve).then(|| {
            div()
                .flex()
                .items_center()
                .gap_1()
                .children(card.can_reply.then(|| {
                    ActionButton::new(Tag::new(
                        selector::thread_reply(&card.id),
                        Role::Button,
                        "Reply",
                    ))
                    .control_size(ControlSize::Chip)
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        this.model
                            .pull_request_panel_mut()
                            .edit(EditTarget::Reply(reply_to.clone()));
                        cx.notify();
                    }))
                }))
                .child(div().flex_1())
                .children(card.can_resolve.then(|| {
                    let label = if resolved { "Unresolve" } else { "Resolve" };
                    ActionButton::new(Tag::new(
                        selector::thread_resolve(&card.id),
                        Role::Button,
                        label,
                    ))
                    .control_size(ControlSize::Chip)
                    .subtle()
                    .disabled(card.busy)
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        let request = this
                            .model
                            .pull_request_panel_mut()
                            .resolve(&resolve, !resolved);
                        this.act_on_pull_request(request, cx);
                    }))
                }))
        });
        let foot = match card.reply {
            Some(editor) => Some(self.render_editor(editor, cx)),
            None => buttons.map(IntoElement::into_any_element),
        };
        div()
            .rounded(Radius::Block.px())
            .border_1()
            .border_color(colors.border)
            .when(card.in_diff, |card| card.bg(colors.surface_raised))
            .overflow_hidden()
            .children(header)
            .children(excerpt)
            .children(comments)
            .children(more)
            .map(|card| match foot {
                Some(foot) => card.child(div().px(px(10.)).py_2().child(foot)),
                None => card.pb_2(),
            })
    }

    /// A comment: who and when over what it says; the user's own, not yet
    /// submitted, can still be changed.
    fn render_thread_comment(
        &self,
        comment: ThreadCommentRow,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = cx.colors().clone();
        let warning = colors.tone(Tone::Warning);
        let head = div()
            .flex()
            .items_center()
            .gap_1p5()
            .typography(TextSize::Meta, cx)
            .text_color(colors.color(Color::Muted))
            .child(avatar(comment.initial, cx))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(colors.text)
                    .child(comment.author),
            )
            .children(
                comment
                    .age
                    .map(|age| div().flex_none().child(format!("· {age}"))),
            )
            .child(div().flex_1())
            .children(comment.pending.then(|| {
                div()
                    .flex_none()
                    .h(px(18.))
                    .px_1p5()
                    .flex()
                    .items_center()
                    .rounded(Radius::Full.px())
                    .bg(warning.opacity(0.13))
                    .text_color(warning)
                    .typography(TextSize::Hint, cx)
                    .child("Pending")
            }));
        let (edit, delete) = (comment.id.clone(), comment.id.clone());
        let own = (comment.pending && comment.editor.is_none()).then(|| {
            div()
                .flex()
                .gap_1()
                .child(
                    ActionButton::new(Tag::new(
                        selector::review_comment_edit(&comment.id),
                        Role::Button,
                        "Edit",
                    ))
                    .control_size(ControlSize::Chip)
                    .subtle()
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        this.model
                            .pull_request_panel_mut()
                            .edit(EditTarget::ReviewComment(edit.clone()));
                        cx.notify();
                    })),
                )
                .child(
                    ActionButton::new(Tag::new(
                        selector::review_comment_delete(&comment.id),
                        Role::Button,
                        "Delete",
                    ))
                    .control_size(ControlSize::Chip)
                    .subtle()
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        let request = this
                            .model
                            .pull_request_panel_mut()
                            .delete_review_comment(&delete);
                        this.act_on_pull_request(request, cx);
                    })),
                )
        });
        let body = match comment.editor {
            Some(editor) => self.render_editor(editor, cx),
            None => markdown(format!("{}-body", comment.id), comment.body, cx),
        };
        div()
            .px(px(10.))
            .pt_2()
            .flex()
            .flex_col()
            .gap_1()
            .child(head)
            .child(body)
            .children(own)
            .into_any_element()
    }
}

/// Where a thread is, and the way to its lines.
fn thread_header(card: &ThreadCard, cx: &mut Context<WorkspaceView>) -> Div {
    let colors = cx.colors().clone();
    let id = card.id.clone();
    let link = card.in_changes.then(|| {
        let selector = selector::thread_in_changes(&card.id);
        div()
            .id(ElementId::Name(selector.clone().into()))
            .flex_none()
            .text_color(colors.color(Color::Placeholder))
            .cursor_pointer()
            .hover(move |style| style.text_color(colors.text))
            .on_click(cx.listener(move |this, _, _window, cx| {
                this.model.pull_request_panel_mut().show_in_changes(&id);
                cx.notify();
            }))
            .child("open in Changes")
            .tagged(Tag::new(selector, Role::Link, "Open in Changes"))
            .flex_none()
    });
    let resolved = card.resolved.clone().map(|resolved| {
        let id = card.id.clone();
        let selector = selector::thread_fold(&card.id);
        div()
            .id(ElementId::Name(selector.clone().into()))
            .flex_none()
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _window, cx| {
                this.model.pull_request_panel_mut().toggle_resolved(&id);
                cx.notify();
            }))
            .child(resolved)
            .tagged(Tag::new(selector, Role::Button, "Fold"))
            .flex_none()
    });
    place(card.place.clone(), COMMENT_ICON, None, cx)
        .h(px(28.))
        .px(px(10.))
        .border_b_1()
        .border_color(cx.colors().border)
        .children(resolved)
        .children(link)
}

/// An icon and a file's line, taking the width that is left.
fn place(text: String, icon: &'static str, tone: Option<Tone>, cx: &App) -> Div {
    let colors = cx.colors();
    div()
        .flex()
        .items_center()
        .gap_2()
        .typography(TextSize::Meta, cx)
        .text_color(colors.color(Color::Muted))
        .child(
            svg().flex_none().path(icon).size(px(12.)).text_color(
                tone.map_or(colors.color(Color::Placeholder), |tone| colors.tone(tone)),
            ),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .typography(TextSize::CodeSmall, cx)
                .text_color(colors.color(Color::Secondary))
                .child(text),
        )
}

/// A resolved thread: where it is and who settled it; a click unfolds it.
fn render_folded_thread(card: ThreadCard, cx: &mut Context<WorkspaceView>) -> Div {
    let colors = cx.colors().clone();
    let id = card.id.clone();
    let selector = selector::thread_fold(&card.id);
    let resolved = card.resolved.unwrap_or_default();
    let label = format!("{}: {resolved}", card.place);
    let row = place(card.place, CHECK_ICON, Some(Tone::Success), cx)
        .id(ElementId::Name(selector.clone().into()))
        .w_full()
        .h(px(32.))
        .px(px(10.))
        .rounded(Radius::Block.px())
        .border_1()
        .border_color(colors.border)
        .cursor_pointer()
        .hover(move |style| style.bg(colors.ghost_element_hover))
        .child(div().flex_none().child(resolved))
        .child(
            svg()
                .flex_none()
                .path(CHEVRON_DOWN_ICON)
                .size(px(11.))
                .text_color(cx.colors().color(Color::Placeholder)),
        )
        .on_click(cx.listener(move |this, _, _window, cx| {
            this.model.pull_request_panel_mut().toggle_resolved(&id);
            cx.notify();
        }))
        .tagged(Tag::new(selector, Role::Button, label))
        .w_full();
    div().child(row)
}

/// The lines a thread is about.
fn excerpt(lines: Vec<ExcerptLine>, cx: &App) -> Div {
    let colors = cx.colors();
    div()
        .py(px(3.))
        .bg(colors.window_background)
        .typography(TextSize::CodeSmall, cx)
        .text_color(colors.text)
        .children(lines.into_iter().map(|line| {
            let (fill, number) = line_colors(line.kind, colors);
            div()
                .h(EXCERPT_LINE)
                .flex()
                .items_center()
                .when_some(fill, |row, fill| row.bg(fill))
                .child(
                    div()
                        .flex_none()
                        .w(EXCERPT_GUTTER)
                        .pr_2()
                        .flex()
                        .justify_end()
                        .text_color(number)
                        .children(line.number.map(|number| number.to_string())),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(line.text),
                )
        }))
}
