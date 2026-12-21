//! A new worktree's setup over the selected thread's composer (ADR 0021):
//! a raised box like the composer's, the steps one row each (as the
//! conversation's tool rows: the state's icon, the step, what it works
//! on), the failed step's reason and the end of its output in a well, and
//! Retry, with "Continue without setup" for a failed script.

use gpui::{
    AnyElement, App, Context, IntoElement, ParentElement, Pixels, Role, Styled, div, px, svg,
};
use gpui_component::{Icon, Sizable as _, spinner::Spinner};

use super::WorkspaceView;
use crate::components::ActionButton;
use crate::elements::{Accessible as _, Tag, selector};
use crate::theme::{
    ActiveColors as _, Color, ControlSize, IconSize, Radius, StyledTypography as _, TextSize,
};
use crate::view_model::{
    RETRY_SETUP_LABEL, SKIP_SETUP_LABEL, SetupStepRow, SetupSteps, StepState, Tone,
};

const CHECK_ICON: &str = "icons/check.svg";
const X_ICON: &str = "icons/x.svg";
const CIRCLE_ICON: &str = "icons/circle.svg";
const SPINNER_ICON: &str = "icons/loader-circle.svg";

/// A step's row, as tall as the conversation's tool rows.
const STEP_ROW_HEIGHT: Pixels = px(26.);
/// Where a step's error starts: under its label, past the icon.
const ERROR_INDENT: Pixels = px(20.);

/// The setup box over the composer.
pub(super) fn setup_steps(steps: SetupSteps, cx: &mut Context<WorkspaceView>) -> AnyElement {
    let rows = steps
        .steps
        .iter()
        .map(|step| step_row(step, cx))
        .collect::<Vec<_>>();
    let colors = cx.colors();
    let header = div()
        .flex()
        .items_center()
        .gap_2()
        .typography(TextSize::Meta, cx)
        .child(
            div()
                .text_color(
                    steps
                        .tone
                        .map_or(colors.color(Color::Muted), |tone| colors.tone(tone)),
                )
                .child(steps.title),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .typography(TextSize::CodeSmall, cx)
                .text_color(colors.color(Color::Placeholder))
                .child(steps.branch.clone()),
        );
    let actions = (steps.can_retry || steps.can_skip).then(|| {
        let skip = steps.can_skip.then(|| {
            ActionButton::new(Tag::new(
                selector::SKIP_SETUP_BUTTON,
                Role::Button,
                SKIP_SETUP_LABEL,
            ))
            .subtle()
            .control_size(ControlSize::Small)
            .disabled(steps.waiting)
            .on_click(cx.listener(|this, _, _, cx| {
                let submitted = this.model.submit_skip_setup();
                this.emit_submitted(submitted, cx);
            }))
        });
        let retry = steps.can_retry.then(|| {
            ActionButton::new(Tag::new(
                selector::RETRY_SETUP_BUTTON,
                Role::Button,
                RETRY_SETUP_LABEL,
            ))
            .control_size(ControlSize::Small)
            .disabled(steps.waiting)
            .on_click(cx.listener(|this, _, _, cx| {
                let submitted = this.model.submit_retry_setup();
                this.emit_submitted(submitted, cx);
            }))
        });
        div()
            .pt_1()
            .flex()
            .justify_end()
            .gap_1()
            .children(skip)
            .children(retry)
    });
    div()
        .px_3()
        .py_2()
        .flex()
        .flex_col()
        .rounded(Radius::Surface.px())
        .bg(colors.surface_raised)
        .border_1()
        .border_color(colors.border_variant)
        .child(header)
        .child(div().pt_1().flex().flex_col().children(rows))
        .children(actions)
        .tagged(Tag::new(selector::SETUP_STEPS, Role::List, steps.title))
        .into_any_element()
}

/// One step: its state's icon, its label and what it works on, then, if
/// it failed, why and the end of its output.
fn step_row(step: &SetupStepRow, cx: &App) -> AnyElement {
    let colors = cx.colors();
    let size = IconSize::XSmall.px();
    let icon = |path: &'static str, color| {
        svg()
            .flex_none()
            .path(path)
            .size(size)
            .text_color(color)
            .into_any_element()
    };
    let marker = match step.state {
        StepState::Pending => icon(CIRCLE_ICON, colors.color(Color::Placeholder)),
        StepState::Running => Spinner::new()
            .icon(Icon::empty().path(SPINNER_ICON))
            .with_size(gpui_component::Size::Size(size))
            .color(colors.tone(Tone::Accent))
            .into_any_element(),
        StepState::Done => icon(CHECK_ICON, colors.tone(Tone::Success)),
        StepState::Failed => icon(X_ICON, colors.tone(Tone::Error)),
    };
    let label_color = match step.state {
        StepState::Pending => colors.color(Color::Placeholder),
        StepState::Failed => colors.tone(Tone::Error),
        StepState::Running | StepState::Done => colors.text,
    };
    let line = div()
        .h(STEP_ROW_HEIGHT)
        .flex()
        .items_center()
        .gap_2()
        .typography(TextSize::Ui, cx)
        .child(div().w(px(12.)).flex().justify_center().child(marker))
        .child(div().flex_none().text_color(label_color).child(step.label))
        .children(step.detail.clone().map(|detail| {
            div()
                .min_w_0()
                .truncate()
                .typography(TextSize::CodeSmall, cx)
                .text_color(colors.color(Color::Muted))
                .child(detail)
        }));
    let error = step.error.as_ref().map(|error| {
        let output = (!error.output.is_empty()).then(|| {
            div()
                .mt_1()
                .px_2()
                .py_1()
                .rounded(Radius::Control.px())
                .bg(colors.element_background)
                .typography(TextSize::CodeSmall, cx)
                .text_color(colors.color(Color::Secondary))
                .children(
                    error
                        .output
                        .iter()
                        .map(|line| div().truncate().child(line.clone())),
                )
        });
        div()
            .pl(ERROR_INDENT)
            .pb_1()
            .flex()
            .flex_col()
            .child(
                div()
                    .typography(TextSize::Meta, cx)
                    .text_color(colors.color(Color::Secondary))
                    .child(error.message.clone()),
            )
            .children(output)
    });
    div()
        .flex()
        .flex_col()
        .child(line)
        .children(error)
        .into_any_element()
}
