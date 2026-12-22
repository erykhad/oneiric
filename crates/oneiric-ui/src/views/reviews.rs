//! Where a review shows (ADR 0024): the Changes header's button that
//! starts one, its row among its parent's subagents, what it was asked and
//! what it found in the conversation, and the title bar's way back to its
//! parent. What each says comes from [`crate::view_model::reviews`] and the
//! workspace model.

use gpui::{
    AnyElement, App, Context, InteractiveElement as _, IntoElement, ParentElement, Role,
    StatefulInteractiveElement as _, Styled, div, prelude::FluentBuilder as _, px, relative, svg,
};
use gpui_component::Icon;
use gpui_component::text::TextView;
use oneiric_protocol::ThreadId;

use super::WorkspaceView;
use super::subagents::{opens_chevron, pane_row};
use crate::components::{ActionButton, IconButton};
use crate::elements::{Accessible as _, Tag, selector};
use crate::theme::{
    ActiveColors as _, Color, ControlSize, Radius, StyledTypography as _, TextSize,
};
use crate::view_model::reviews::{REVIEW_LABEL, ReviewRow};

const CHEVRON_LEFT_ICON: &str = "icons/chevron-left.svg";
const CHEVRON_RIGHT_ICON: &str = "icons/chevron-right.svg";
/// Over what a review found, before the review's name.
const FINDINGS_LABEL: &str = "Findings from";

impl WorkspaceView {
    /// The Changes header's Review button; nothing where a review cannot
    /// apply.
    pub(super) fn render_review_button(&self, cx: &mut Context<Self>) -> Option<ActionButton> {
        let button = self.model.review_button()?;
        Some(
            ActionButton::new(Tag::new(selector::START_REVIEW, Role::Button, REVIEW_LABEL))
                .subtle()
                .control_size(ControlSize::Chip)
                .disabled(!button.enabled)
                .tooltip(button.tooltip)
                .on_click(cx.listener(|this, _, _window, cx| {
                    let submitted = this.model.submit_review();
                    this.emit_submitted(submitted, cx);
                })),
        )
    }

    /// In a review, the title bar's button back to the thread it reviews,
    /// before the title, as the open subagent's header has it.
    pub(super) fn render_review_back(&self, cx: &mut Context<Self>) -> Option<IconButton> {
        let (parent, label) = self.model.back_to_parent()?;
        Some(
            IconButton::new(
                Tag::new(selector::REVIEW_BACK, Role::Button, label.clone()),
                Icon::empty().path(CHEVRON_LEFT_ICON),
            )
            .tooltip(label)
            .tab_stop()
            .on_click(
                cx.listener(move |this, _, window, cx| this.select_thread(parent, window, cx)),
            ),
        )
    }
}

/// A review's row in its parent's subagents pane: how it stands and what
/// it reads, as a task's. A click opens its thread in the centre.
pub(super) fn review_row(review: ReviewRow, cx: &mut Context<WorkspaceView>) -> AnyElement {
    let id = review.thread_id;
    let tag = Tag::new(selector::review(id), Role::Button, review.title);
    pane_row(tag, review.state, review.meta, cx)
        .end(opens_chevron(cx))
        .on_click(cx.listener(move |this, _, window, cx| this.select_thread(id, window, cx)))
        .into_any_element()
}

/// What a review found, as the thread it reviewed was sent it: a line that
/// names the review, and opens it while it exists, over a bubble at the
/// left, as nothing the user wrote is.
pub(super) fn findings(
    turn: u64,
    title: String,
    review: Option<ThreadId>,
    text: String,
    cx: &mut Context<WorkspaceView>,
) -> AnyElement {
    let colors = cx.colors().clone();
    let label = format!("{FINDINGS_LABEL} {title}");
    let selector = selector::findings_review(turn);
    let name = div()
        .id(selector.clone())
        .min_w_0()
        .flex()
        .items_center()
        .gap_1()
        .whitespace_nowrap()
        .typography(TextSize::Meta, cx)
        .text_color(colors.color(Color::Placeholder))
        .child(div().flex_none().child(FINDINGS_LABEL))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(colors.color(Color::Secondary))
                .child(title),
        )
        .when_some(review, |name, id| {
            let hover = colors.text;
            name.cursor_pointer()
                .hover(move |style| style.text_color(hover))
                .child(
                    svg()
                        .flex_none()
                        .path(CHEVRON_RIGHT_ICON)
                        .size(px(11.))
                        .text_color(colors.color(Color::Placeholder)),
                )
                .on_click(
                    cx.listener(move |this, _, window, cx| this.select_thread(id, window, cx)),
                )
        });
    let role = if review.is_some() {
        Role::Button
    } else {
        Role::Label
    };
    div()
        .flex()
        .flex_col()
        .items_start()
        .gap_1()
        .child(name.tagged(Tag::new(selector, role, label)).max_w_full())
        .child(
            div()
                .max_w(relative(0.86))
                .px(px(14.))
                .py(px(10.))
                .rounded_tl(Radius::Bubble.px())
                .rounded_tr(Radius::Bubble.px())
                .rounded_br(Radius::Bubble.px())
                .rounded_bl(Radius::Control.px())
                .bg(colors.surface_raised)
                .typography(TextSize::Prose, cx)
                .text_color(colors.color(Color::Default))
                .child(TextView::markdown(("conversation-findings", turn), text)),
        )
        .into_any_element()
}

/// Before a queued message, the review whose findings it is.
pub(super) fn queued_from(title: String, cx: &App) -> AnyElement {
    div()
        .flex_none()
        .max_w(relative(0.5))
        .truncate()
        .text_color(cx.colors().color(Color::Muted))
        .child(title)
        .into_any_element()
}
