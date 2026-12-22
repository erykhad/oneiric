//! The open pull request's details (reviewers, assignees, labels,
//! milestone, issues), as the design canvas's board 6 draws them, each with
//! a button that opens a searchable list to pick from. What changed is sent
//! when the list closes, as on GitHub's page: also when its row is scrolled
//! out of sight.

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnyElement, App, AppContext as _, Context, ElementId, IntoElement, ParentElement as _,
    Pixels, Role, Styled as _, Window, div, px, svg,
};
use gpui_component::Icon;
use gpui_component::command::{Command, CommandItem, CommandState};
use gpui_component::popover::Popover;
use oneiric_protocol::pull_requests::WireDetailField;

use super::super::{WorkspaceEvent, WorkspaceView};
use super::{CHECK_ICON, LEFT, avatar};
use crate::components::{IconButton, MenuTrigger, TriggerFace};
use crate::elements::{Tag, selector};
use crate::theme::{ActiveColors as _, Color, Radius, StyledTypography as _, TextSize};
use crate::view_model::Tone;
use crate::view_model::pull_request_panel::editing::{PickerBody, PickerOption, PickerView};
use crate::view_model::pull_request_panel::{Chip, ChipKind, OverviewItem, Standing};

const PLUS_ICON: &str = "icons/plus.svg";
/// A detail's row, and its label's column.
const DETAIL_HEIGHT: Pixels = px(34.);
const DETAIL_LABEL_WIDTH: Pixels = px(74.);
/// The list to pick from.
const PICKER_WIDTH: Pixels = px(280.);
const PICKER_HEIGHT: Pixels = px(260.);

impl WorkspaceView {
    /// A detail's label and its values, wrapping, and the button that
    /// opens its list, by its name and whether it has to wait.
    pub(super) fn render_detail(
        &self,
        field: WireDetailField,
        label: &'static str,
        values: Vec<Chip>,
        edit: Option<(&'static str, bool)>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let button = edit.map(|(edit, locked)| {
            if locked {
                let tag = Tag::new(selector::pull_request_detail(field), Role::Button, edit);
                IconButton::new(tag, Icon::empty().path(PLUS_ICON))
                    .disabled(true)
                    .into_any_element()
            } else {
                self.render_picker(field, edit, cx)
            }
        });
        let colors = cx.colors();
        div()
            .min_h(DETAIL_HEIGHT)
            .pl(LEFT)
            .pr(px(8.))
            .py(px(5.))
            .flex()
            .items_center()
            .gap(px(10.))
            .typography(TextSize::Ui, cx)
            .text_color(colors.text)
            .child(
                div()
                    .flex_none()
                    .w(DETAIL_LABEL_WIDTH)
                    .typography(TextSize::Meta, cx)
                    .text_color(colors.color(Color::Muted))
                    .child(label),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1p5()
                    .children(values.into_iter().map(|value| chip(value, cx))),
            )
            .children(button)
            .into_any_element()
    }

    /// The button that opens `field`'s list, and the list while it is open.
    fn render_picker(
        &self,
        field: WireDetailField,
        label: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selector = selector::pull_request_detail(field);
        let picker = self
            .model
            .pull_request_panel()
            .picker()
            .filter(|picker| picker.field == field);
        let view = cx.entity().downgrade();
        let state = self.pull_request_picker.clone();
        let popover = Popover::new(ElementId::Name(format!("{selector}-list").into()))
            .anchor(Anchor::TopRight)
            .p_0()
            .trigger(MenuTrigger::new(
                Tag::new(selector, Role::Button, label),
                TriggerFace::Icon(Box::new(Icon::empty().path(PLUS_ICON))),
            ))
            .open(picker.is_some())
            .on_open_change({
                let view = view.clone();
                move |open, window, cx| {
                    let _ = view.update(cx, |this, cx| {
                        if *open {
                            this.open_detail_picker(field, window, cx);
                        } else {
                            this.close_detail_picker(cx);
                        }
                    });
                }
            })
            .content(move |_, _window, cx| match (&picker, &state) {
                (Some(picker), Some(state)) => {
                    picker_list(picker.clone(), state, view.clone(), cx).into_any_element()
                }
                _ => div().into_any_element(),
            });
        div().flex_none().child(popover).into_any_element()
    }

    fn open_detail_picker(
        &mut self,
        field: WireDetailField,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(request) = self.model.pull_request_panel_mut().open_picker(field) {
            let state = cx.new(|cx| CommandState::new(window, cx));
            state.update(cx, |state, cx| {
                state.set_loading(true, window, cx);
                state.focus(window, cx);
            });
            self.pull_request_picker = Some(state);
            cx.emit(WorkspaceEvent::ReadPullRequestOptions(request));
        }
        cx.notify();
    }

    fn close_detail_picker(&mut self, cx: &mut Context<Self>) {
        self.pull_request_picker = None;
        let request = self.model.pull_request_panel_mut().close_picker();
        self.act_on_pull_request(request, cx);
    }

    /// The open pull request's list was scrolled, and shows nothing from
    /// row `end` on: a detail's list whose row went out of sight went with
    /// it, so it is closed, and what was picked sent.
    pub(in crate::views) fn close_scrolled_detail_picker(
        &mut self,
        end: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.model.pull_request_panel().picker() else {
            return;
        };
        let row = self.pull_request_rows.iter().position(
            |item| matches!(item, OverviewItem::Detail { field, .. } if *field == open.field),
        );
        let top = self.pull_request_list.logical_scroll_top().item_ix;
        if row.is_none_or(|row| row < top || row >= end) {
            self.close_detail_picker(cx);
        }
    }
}

/// The list: a search field over the options, those set checked.
fn picker_list(
    picker: PickerView,
    state: &gpui::Entity<CommandState>,
    view: gpui::WeakEntity<WorkspaceView>,
    cx: &mut App,
) -> impl IntoElement {
    let note = |text: String, tone: Option<Tone>, cx: &App| {
        let colors = cx.colors();
        div()
            .px_3()
            .py_2()
            .typography(TextSize::Meta, cx)
            .text_color(tone.map_or(colors.color(Color::Muted), |tone| colors.tone(tone)))
            .child(text)
    };
    let (options, said) = match picker.body {
        PickerBody::Options(options) => (options, None),
        PickerBody::Loading => (Vec::new(), None),
        PickerBody::Problem(problem) => (Vec::new(), Some(note(problem, Some(Tone::Error), cx))),
    };
    let ids: Vec<String> = options.iter().map(|option| option.id.clone()).collect();
    let cancel = view.clone();
    let list = Command::new(state)
        .items(options.into_iter().map(option_item))
        .placeholder(picker.placeholder)
        .bordered(false)
        .max_h(PICKER_HEIGHT)
        .on_confirm(move |path, _window, cx| {
            let Some(id) = ids.get(path.row).cloned() else {
                return;
            };
            let _ = view.update(cx, |this, cx| {
                if this.model.pull_request_panel_mut().pick(&id) {
                    this.close_detail_picker(cx);
                }
                cx.notify();
            });
        })
        .on_cancel(move |_window, cx| {
            let _ = cancel.update(cx, |this, cx| this.close_detail_picker(cx));
        });
    div()
        .w(PICKER_WIDTH)
        .flex()
        .flex_col()
        .children(said)
        .child(list)
        .children(picker.note.map(|text| note(text.to_owned(), None, cx)))
}

/// An option: a label's dot, its name, what else is known of it, and a
/// check when it is set.
fn option_item(option: PickerOption) -> CommandItem {
    let mut item = CommandItem::new().label(option.name.clone());
    if let Some(detail) = &option.detail {
        item = item.keywords([detail.clone()]);
    }
    item.child(move |_window, cx| {
        let colors = cx.colors();
        div()
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .gap_2()
            .typography(TextSize::Ui, cx)
            .children(option.dot.map(|tone| {
                div()
                    .flex_none()
                    .size(px(8.))
                    .rounded_full()
                    .bg(tone.map_or(colors.color(Color::Muted), |tone| colors.tone(tone)))
            }))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(colors.text)
                    .child(option.name.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .typography(TextSize::Meta, cx)
                    .text_color(colors.color(Color::Placeholder))
                    .children(option.detail.clone()),
            )
            .when(option.chosen, |row| {
                row.child(
                    svg()
                        .flex_none()
                        .path(CHECK_ICON)
                        .size(px(12.))
                        .text_color(colors.accent),
                )
            })
    })
}

/// A value of a detail.
fn chip(chip: Chip, cx: &App) -> AnyElement {
    let colors = cx.colors();
    let quiet = colors.color(Color::Placeholder);
    match chip.kind {
        ChipKind::Person { initial, verdict } => div()
            .flex()
            .items_center()
            .gap(px(5.))
            .child(avatar(initial, cx))
            .child(chip.text)
            .children(verdict.map(|standing| {
                match standing {
                    Standing::Approved => svg()
                        .path(CHECK_ICON)
                        .size(px(11.))
                        .text_color(colors.tone(Tone::Success))
                        .into_any_element(),
                    Standing::Word(word, tone) => div()
                        .typography(TextSize::Meta, cx)
                        .text_color(tone.map_or(quiet, |tone| colors.tone(tone)))
                        .child(word)
                        .into_any_element(),
                }
            }))
            .into_any_element(),
        ChipKind::Label(tone) => div()
            .h(px(20.))
            .px(px(7.))
            .flex()
            .items_center()
            .gap(px(5.))
            .rounded(Radius::Full.px())
            .border_1()
            .border_color(colors.border_strong)
            .typography(TextSize::Meta, cx)
            .text_color(colors.color(Color::Secondary))
            .child(
                div()
                    .flex_none()
                    .size(px(6.))
                    .rounded_full()
                    .bg(tone.map_or(colors.color(Color::Muted), |tone| colors.tone(tone))),
            )
            .child(chip.text)
            .into_any_element(),
        ChipKind::Text => div().min_w_0().child(chip.text).into_any_element(),
        ChipKind::Aside => div()
            .typography(TextSize::Meta, cx)
            .text_color(quiet)
            .child(chip.text)
            .into_any_element(),
    }
}
