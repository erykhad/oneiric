//! The settings window's content, in the design system's form-dialog style:
//! a header with the title, the fields, and a footer with the status and
//! Close. Changes are sent as they are made; there is no Save.

use gpui::{
    Context, EventEmitter, FocusHandle, Focusable, IntoElement, KeyDownEvent, ParentElement,
    Render, Role, Styled, Window, div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use oneiric_protocol::settings::{LogLevel, Settings, SettingsProblem};

use crate::elements::{Accessible as _, Tag, selector};
use crate::theme::{
    ActiveColors as _, BarHeight, ControlSize, ControlSized as _, HEADING_WEIGHT, Radius,
    StyledTypography as _, TextSize,
};
use crate::view_model::settings::{LevelOption, SettingWrite, SettingsModel};
use crate::view_model::{CommandOutcome, ConnectionStatus, SubmissionId};

/// What the settings window asks of its owner, which sends writes to the
/// daemon and closes the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsEvent {
    /// Send `write`; report what became of it under `id` through
    /// [`SettingsView::write_outcome`].
    Write {
        id: SubmissionId,
        write: SettingWrite,
    },
    /// Close the window.
    Close,
}

pub const TITLE: &str = "Settings";

/// The settings window's size: the form dialog's width.
pub const SETTINGS_WINDOW: gpui::Size<gpui::Pixels> = gpui::Size {
    width: px(480.),
    height: px(340.),
};
const LOG_LEVEL_LABEL: &str = "Log level";
const LOG_LEVEL_HINT: &str =
    "The most detailed records oneiricd logs. RUST_LOG, when set, wins over this.";
const CLOSE_LABEL: &str = "Close";

pub struct SettingsView {
    model: SettingsModel,
    focus: FocusHandle,
}

impl EventEmitter<SettingsEvent> for SettingsView {}

impl Focusable for SettingsView {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl SettingsView {
    pub fn new(model: SettingsModel, cx: &mut Context<Self>) -> Self {
        Self {
            model,
            focus: cx.focus_handle(),
        }
    }

    pub fn model(&self) -> &SettingsModel {
        &self.model
    }

    pub fn set_status(&mut self, status: ConnectionStatus, cx: &mut Context<Self>) {
        self.model.set_status(status);
        cx.notify();
    }

    /// The daemon's settings, as it sent them.
    pub fn show(
        &mut self,
        settings: Settings,
        problems: Vec<SettingsProblem>,
        version: String,
        cx: &mut Context<Self>,
    ) {
        self.model.show(settings, problems, version);
        cx.notify();
    }

    pub fn write_outcome(
        &mut self,
        id: SubmissionId,
        outcome: CommandOutcome,
        cx: &mut Context<Self>,
    ) {
        self.model.write_outcome(id, outcome);
        cx.notify();
    }

    fn choose(&mut self, level: LogLevel, cx: &mut Context<Self>) {
        if let Some((id, write)) = self.model.choose_log_level(level) {
            cx.emit(SettingsEvent::Write { id, write });
        }
        cx.notify();
    }

    fn level_option(&self, option: LevelOption, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.colors().clone();
        let enabled = self.model.can_change();
        let text = if option.selected {
            colors.text
        } else if enabled {
            colors.text_muted
        } else {
            colors.text_disabled
        };
        let level = option.level;
        let selector = selector::log_level_option(option.level.as_str());
        let item = div()
            .id(gpui::SharedString::from(selector.clone()))
            .h(ControlSize::Medium.height())
            .px_3()
            .flex()
            .items_center()
            .rounded(Radius::Xs.px())
            .typography(TextSize::Ui, cx)
            .text_color(text)
            .when(option.selected, |item| item.bg(colors.element_hover))
            .when(enabled && !option.selected, |item| {
                item.cursor_pointer()
                    .hover(|style| style.bg(colors.element_selected).text_color(colors.text))
                    .on_click(cx.listener(move |this, _, _, cx| this.choose(level, cx)))
            })
            .child(option.label);
        item.tagged(Tag::new(selector, Role::RadioButton, option.label))
    }
}

impl Render for SettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.colors().clone();

        let header = div()
            .h(BarHeight::DialogHeader.height())
            .flex()
            .items_center()
            .px_5()
            .border_b_1()
            .border_color(colors.border_strong)
            .child(
                div()
                    .typography(TextSize::Title, cx)
                    .font_weight(HEADING_WEIGHT)
                    .child(TITLE),
            );

        let options: Vec<_> = self
            .model
            .log_levels()
            .into_iter()
            .map(|option| self.level_option(option, cx).into_any_element())
            .collect();
        let log_level = div()
            .flex()
            .flex_col()
            .gap_1p5()
            .child(
                div()
                    .typography(TextSize::Ui, cx)
                    .text_color(colors.text_muted)
                    .child(LOG_LEVEL_LABEL),
            )
            .child(
                div()
                    .flex()
                    .self_start()
                    .gap(px(2.))
                    .p(px(2.))
                    .rounded(Radius::Md.px())
                    .bg(colors.background)
                    .children(options),
            )
            .child(
                div()
                    .typography(TextSize::Ui, cx)
                    .text_color(colors.text_muted)
                    .child(LOG_LEVEL_HINT),
            );

        let problems = self.model.problems();
        let problems = (!problems.is_empty()).then(|| {
            let summary = problems
                .iter()
                .map(|problem| problem.message.clone())
                .collect::<Vec<_>>()
                .join("\n");
            div()
                .flex()
                .flex_col()
                .gap_1()
                .px_3()
                .py_2()
                .rounded(Radius::Md.px())
                .bg(colors.error_background)
                .typography(TextSize::Ui, cx)
                .child(
                    div()
                        .text_color(colors.error)
                        .child("oneiricd could not use all of settings.json"),
                )
                .children(problems.iter().map(|problem| {
                    div()
                        .text_color(colors.text_secondary)
                        .child(problem.message.clone())
                }))
                .tagged(Tag::new(selector::SETTINGS_PROBLEMS, Role::Status, summary))
        });

        let notice = self.model.notice().map(|notice| {
            div()
                .typography(TextSize::Ui, cx)
                .text_color(colors.error)
                .child(notice.to_owned())
                .tagged(Tag::new(
                    selector::SETTINGS_NOTICE,
                    Role::Status,
                    notice.to_owned(),
                ))
        });

        let body = div()
            .flex_1()
            .flex()
            .flex_col()
            .gap_3p5()
            .px_5()
            .py_4()
            .child(log_level)
            .children(problems)
            .children(notice);

        let status = self.model.status_label();
        let footer = div()
            .flex()
            .items_center()
            .gap_2()
            .px_5()
            .py_3()
            .border_t_1()
            .border_color(colors.border_strong)
            .child(
                div()
                    .typography(TextSize::Ui, cx)
                    .text_color(colors.text_muted)
                    .child(status.clone())
                    .tagged(Tag::new(selector::SETTINGS_STATUS, Role::Status, status))
                    .flex_1(),
            )
            .child(
                Button::new(selector::SETTINGS_CLOSE)
                    .ghost()
                    .control_size(ControlSize::Medium)
                    .label(CLOSE_LABEL)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(SettingsEvent::Close)))
                    .tagged(Tag::new(
                        selector::SETTINGS_CLOSE,
                        Role::Button,
                        CLOSE_LABEL,
                    )),
            );

        div()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.emit(SettingsEvent::Close);
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .bg(colors.surface_raised)
            .text_color(colors.text)
            .typography(TextSize::Ui, cx)
            .child(header)
            .child(body)
            .child(footer)
    }
}
