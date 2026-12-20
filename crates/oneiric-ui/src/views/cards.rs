//! The cards Claude's questions and plans show in the conversation, as
//! the canvas's boards 25–31 draw them. What each says comes from
//! [`crate::view_model::cards`]; the view draws it and routes its clicks.

use gpui::{
    AnyElement, App, Context, InteractiveElement as _, IntoElement, ParentElement, Pixels, Role,
    StatefulInteractiveElement as _, Styled, Window, div, prelude::FluentBuilder as _, px, svg,
};
use gpui_component::text::TextView;

use super::WorkspaceView;
use crate::components::{ActionButton, KeyCap};
use crate::elements::{Accessible as _, Tag, selector};
use crate::theme::{
    ActiveColors as _, Color, ControlSize, IconSize, Radius, StyledTypography as _, TextSize,
};
use crate::view_model::Tone;
use crate::view_model::cards::{
    APPROVE_ASKING_LABEL, APPROVE_EDITS_LABEL, AnsweredCard, AskCard, BACK_LABEL, CONTINUE_LABEL,
    KEEP_PLANNING_LABEL, PLAN_APPROVED_LABEL, PLAN_NOT_REVIEWED_LABEL, PLAN_SENT_BACK_LABEL,
    PlanCard, PlanState, SEND_ANSWERS_LABEL, SKIP_LABEL,
};
use crate::view_model::transcript::Key;
use oneiric_protocol::{WireApprovalDecision, WirePermissionMode};

const CHECK_ICON: &str = "icons/check.svg";
const MINUS_ICON: &str = "icons/minus.svg";
const LIST_ICON: &str = "icons/list.svg";
const UNDO_ICON: &str = "icons/undo-2.svg";
const CHEVRON_RIGHT_ICON: &str = "icons/chevron-right.svg";
const CHEVRON_DOWN_ICON: &str = "icons/chevron-down.svg";

/// The canvas's card rows: its head 34 tall, its foot 36; 12 in from the
/// sides, 6 at the buttons' end.
const HEAD_HEIGHT: Pixels = px(34.);
const FOOT_HEIGHT: Pixels = px(36.);
const INSET: Pixels = px(12.);
const BUTTONS_INSET: Pixels = px(6.);

/// What the plan card's head and foot say.
const PLAN_LABEL: &str = "Plan";
const NEEDS_APPROVAL_LABEL: &str = "Needs approval";
const LEAVES_PLAN_MODE: &str = "Approving leaves plan mode.";

impl WorkspaceView {
    /// A question waiting for an answer (boards 25 and 26): its label and
    /// where it is among the others, the question, its options (numbered,
    /// or ticked when several may be chosen), then how to answer and the
    /// buttons.
    pub(super) fn ask_card(&self, card: AskCard, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.colors().clone();
        let request_id = card.request_id.clone();
        let head = div()
            .flex()
            .items_center()
            .gap_2()
            .child(chip(card.header.clone(), cx))
            .children(card.progress.clone().map(|progress| {
                div()
                    .typography(TextSize::Meta, cx)
                    .text_color(colors.color(Color::Placeholder))
                    .child(progress)
            }));
        let question = div()
            .typography(TextSize::Prose, cx)
            .text_color(colors.color(Color::Default))
            .child(card.question.clone());
        let multi = card.multi;
        let options = div()
            .ml(px(-10.))
            .flex()
            .flex_col()
            .children(card.options.into_iter().map(|option| {
                let request_id = request_id.clone();
                let number = option.number;
                let mark = if multi {
                    checkbox(option.chosen, cx).into_any_element()
                } else {
                    div()
                        .mt(px(1.))
                        .child(KeyCap::new(option.number.to_string()))
                        .into_any_element()
                };
                div()
                    .id(selector::ask_option(&request_id, number))
                    .w_full()
                    .px(px(10.))
                    .py(px(8.))
                    .flex()
                    .items_start()
                    .gap(px(10.))
                    .rounded(Radius::Control.px())
                    .cursor_pointer()
                    .when(option.chosen, |row| row.bg(colors.ghost_element_hover))
                    .hover(|style| style.bg(colors.ghost_element_hover))
                    .child(mark)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .typography(TextSize::Ui, cx)
                            .text_color(colors.color(Color::Default))
                            .child(option.label.clone())
                            .when(!option.description.is_empty(), |text| {
                                text.child(
                                    div()
                                        .typography(TextSize::Meta, cx)
                                        .text_color(colors.color(Color::Muted))
                                        .child(option.description.clone()),
                                )
                            }),
                    )
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        this.model.choose(&request_id, number);
                        cx.notify();
                    }))
                    .tagged(Tag::new(
                        selector::ask_option(&card.request_id, number),
                        if multi {
                            Role::CheckBox
                        } else {
                            Role::RadioButton
                        },
                        option.label,
                    ))
            }));
        let button = |selector: String, label: &'static str| {
            ActionButton::new(Tag::new(selector, Role::Button, label))
                .control_size(ControlSize::Small)
                .disabled(card.waiting)
        };
        let back = card.back.then(|| {
            let request_id = request_id.clone();
            button(selector::ask_back(&request_id), BACK_LABEL)
                .subtle()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.ask_back(&request_id, window, cx);
                }))
        });
        let skip = {
            let request_id = request_id.clone();
            button(selector::ask_skip(&request_id), SKIP_LABEL)
                .subtle()
                .on_click(cx.listener(move |this, _, _window, cx| {
                    let submitted = this.model.submit_ask_skip(&request_id);
                    this.emit_submitted(submitted, cx);
                }))
        };
        let next = {
            button(
                selector::ask_next(&request_id),
                if card.last {
                    SEND_ANSWERS_LABEL
                } else {
                    CONTINUE_LABEL
                },
            )
            .keys("Enter")
            .on_click(cx.listener(move |this, _, window, cx| {
                this.ask_next(&request_id, window, cx);
            }))
        };
        let foot = div()
            .flex()
            .items_center()
            .gap_1()
            .typography(TextSize::Meta, cx)
            .text_color(colors.color(Color::Muted))
            .flex_wrap()
            .child(div().whitespace_nowrap().child(card.hint.clone()))
            .child(
                div()
                    .ml_auto()
                    .flex()
                    .items_center()
                    .gap_1()
                    .children(back)
                    .child(skip)
                    .child(next),
            );
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(head)
            .child(question)
            .child(options)
            .child(foot)
            .tagged(Tag::new(
                selector::ask_card(&card.request_id),
                Role::Group,
                card.question,
            ))
            .into_any_element()
    }

    /// Claude's questions once answered (board 27): a check (or a dash
    /// when nothing was answered), what became of them, then each
    /// question's label and its answer.
    pub(super) fn answered_card(&self, card: AnsweredCard, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.colors();
        let mark = if card.answered {
            icon(CHECK_ICON, colors.tone(Tone::Success))
        } else {
            icon(MINUS_ICON, colors.color(Color::Placeholder))
        };
        let head = div()
            .h(HEAD_HEIGHT)
            .px(INSET)
            .flex()
            .items_center()
            .gap_2()
            .typography(TextSize::Ui, cx)
            .child(mark)
            .child(
                div()
                    .text_color(if card.answered {
                        colors.color(Color::Default)
                    } else {
                        colors.color(Color::Muted)
                    })
                    .child(card.title),
            )
            .children(card.meta.map(|meta| {
                div()
                    .typography(TextSize::Meta, cx)
                    .text_color(colors.color(Color::Placeholder))
                    .child(meta)
            }));
        let lines = (!card.lines.is_empty()).then(|| {
            div()
                .px(INSET)
                .pt(px(8.))
                .pb(px(10.))
                .border_t_1()
                .border_color(colors.border_variant)
                .flex()
                .flex_col()
                .gap_1()
                .typography(TextSize::Ui, cx)
                .children(card.lines.into_iter().map(|(header, answer)| {
                    div()
                        .flex()
                        .gap_3()
                        .child(
                            div()
                                .w(px(80.))
                                .flex_none()
                                .text_color(colors.color(Color::Muted))
                                .child(header),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_color(colors.color(Color::Default))
                                .child(answer),
                        )
                }))
        });
        card_box(cx).child(head).children(lines).into_any_element()
    }

    /// Claude's plan (boards 29–31). While it waits: the plan, and Keep
    /// planning, Approve asking before edits, and Approve with edits
    /// accepted. Once answered: how (approved, in which mode; sent back,
    /// with what the user said), and the plan behind Show plan.
    pub(super) fn plan_card(&self, key: Key, card: PlanCard, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.colors().clone();
        let request_id = card.request_id.clone();
        let toggle = |open: bool, cx: &mut Context<Self>| {
            ActionButton::new(Tag::new(
                selector::conversation_toggle(key.turn, key.index),
                Role::Button,
                if open { "Hide plan" } else { "Show plan" },
            ))
            .subtle()
            .control_size(ControlSize::Small)
            .icon(gpui_component::Icon::empty().path(if open {
                CHEVRON_DOWN_ICON
            } else {
                CHEVRON_RIGHT_ICON
            }))
            .on_click(cx.listener(move |this, _, _window, cx| {
                this.model.transcript_mut().toggle(key);
                cx.notify();
            }))
        };
        let title = |text: String, muted: bool| {
            div()
                .text_color(if muted {
                    colors.color(Color::Muted)
                } else {
                    colors.color(Color::Default)
                })
                .child(text)
        };
        let meta = |text: &str| {
            div()
                .typography(TextSize::Meta, cx)
                .text_color(colors.color(Color::Placeholder))
                .child(text.to_owned())
        };
        let mut head = div()
            .h(HEAD_HEIGHT)
            .pl(INSET)
            .pr(BUTTONS_INSET)
            .flex()
            .items_center()
            .gap_2()
            .typography(TextSize::Ui, cx);
        let mut feedback = None;
        let pending = card.state == PlanState::Pending;
        match &card.state {
            PlanState::Pending => {
                head = head
                    .child(icon(LIST_ICON, colors.color(Color::Muted)))
                    .child(title(PLAN_LABEL.to_owned(), false))
                    .child(div().flex_1())
                    .child(
                        div()
                            .pr(px(6.))
                            .typography(TextSize::Meta, cx)
                            .text_color(colors.tone(Tone::Warning))
                            .child(NEEDS_APPROVAL_LABEL),
                    );
            }
            PlanState::Approved { mode } => {
                head = head
                    .child(icon(CHECK_ICON, colors.tone(Tone::Success)))
                    .child(title(PLAN_APPROVED_LABEL.to_owned(), false))
                    .child(meta(mode))
                    .child(div().flex_1())
                    .child(toggle(card.open, cx));
            }
            PlanState::SentBack { feedback: said } => {
                head = head
                    .child(icon(UNDO_ICON, colors.color(Color::Muted)))
                    .child(title(PLAN_SENT_BACK_LABEL.to_owned(), true))
                    .child(div().flex_1())
                    .child(toggle(card.open, cx));
                feedback = said.clone();
            }
            PlanState::NotReviewed => {
                head = head
                    .child(icon(MINUS_ICON, colors.color(Color::Placeholder)))
                    .child(title(PLAN_NOT_REVIEWED_LABEL.to_owned(), true))
                    .child(meta("The turn ended first"))
                    .child(div().flex_1())
                    .child(toggle(card.open, cx));
            }
        }
        let said = feedback.map(|feedback| {
            div()
                .px(INSET)
                .pt(px(8.))
                .pb(px(10.))
                .border_t_1()
                .border_color(colors.border_variant)
                .typography(TextSize::Ui, cx)
                .text_color(colors.color(Color::Default))
                .child(
                    div()
                        .flex()
                        .gap_1()
                        .child(div().text_color(colors.color(Color::Muted)).child("You:"))
                        .child(feedback),
                )
        });
        let plan = card.open.then(|| {
            div()
                .px(px(14.))
                .py(INSET)
                .border_t_1()
                .border_color(colors.border_variant)
                .typography(TextSize::Prose, cx)
                .text_color(colors.color(Color::Default))
                .child(TextView::markdown(
                    ("plan", key.turn * 10_000 + u64::from(key.index)),
                    card.plan.clone(),
                ))
        });
        let foot = pending.then(|| {
            let button = |selector: String, label: &'static str| {
                ActionButton::new(Tag::new(selector, Role::Button, label))
                    .control_size(ControlSize::Small)
                    .disabled(card.waiting)
            };
            let answer = |decision: WireApprovalDecision| {
                let request_id = request_id.clone();
                cx.listener(move |this, _, _window, cx| {
                    this.answer_approval(&request_id, decision.clone(), cx);
                })
            };
            let buttons = div()
                .ml_auto()
                .flex()
                .flex_wrap()
                .justify_end()
                .items_center()
                .gap(px(2.))
                .child(
                    button(selector::keep_planning(&request_id), KEEP_PLANNING_LABEL)
                        .subtle()
                        .on_click({
                            // What is typed in the composer goes with it.
                            let request_id = request_id.clone();
                            cx.listener(move |this, _, window, cx| {
                                this.keep_planning(&request_id, window, cx);
                            })
                        }),
                )
                .child(
                    button(
                        selector::approve_plan(&request_id, false),
                        APPROVE_ASKING_LABEL,
                    )
                    .subtle()
                    .on_click(answer(WireApprovalDecision::ApprovePlan {
                        mode: WirePermissionMode::Default,
                    })),
                )
                .child(
                    button(
                        selector::approve_plan(&request_id, true),
                        APPROVE_EDITS_LABEL,
                    )
                    .keys("Enter")
                    .on_click(answer(WireApprovalDecision::ApprovePlan {
                        mode: WirePermissionMode::AcceptEdits,
                    })),
                );
            // The buttons go under the line when the card is too narrow
            // for both.
            div()
                .min_h(FOOT_HEIGHT)
                .py(px(4.))
                .pl(INSET)
                .pr(px(2.))
                .border_t_1()
                .border_color(colors.border_variant)
                .flex()
                .flex_wrap()
                .items_center()
                .gap_1()
                .typography(TextSize::Meta, cx)
                .text_color(colors.color(Color::Muted))
                .child(div().whitespace_nowrap().child(LEAVES_PLAN_MODE))
                .child(buttons)
        });
        card_box(cx)
            .child(head)
            .children(said)
            .children(plan)
            .children(foot)
            .tagged(Tag::new(
                selector::plan_card(&card.request_id),
                Role::Group,
                PLAN_LABEL,
            ))
            .into_any_element()
    }

    /// Continue (or Send answers, or Enter in the composer): what the
    /// composer holds is the shown question's answer in the user's words,
    /// and the composer empties for the next one.
    pub(super) fn ask_next(
        &mut self,
        request_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let typed = self.message_text(cx);
        if self.model.answering(request_id) {
            return;
        }
        let submitted = self.model.submit_ask_next(request_id, &typed);
        self.set_message_text("", window, cx);
        self.emit_submitted(submitted, cx);
    }

    /// Keep planning: what the composer holds goes back with the plan, and
    /// Claude plans on with it; with nothing typed, the turn stops.
    fn keep_planning(&mut self, request_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.message_text(cx);
        let feedback = Some(typed.trim().to_owned()).filter(|t| !t.is_empty());
        if let Some((id, command)) = self
            .model
            .submit_approval(request_id, WireApprovalDecision::KeepPlanning { feedback })
        {
            self.set_message_text("", window, cx);
            cx.emit(super::WorkspaceEvent::Submit { id, command });
        }
        cx.notify();
    }

    /// Back: the question before, with what was typed for it back in the
    /// composer if nothing is typed there now.
    fn ask_back(&mut self, request_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(typed) = self.model.ask_back(request_id)
            && self.message_text(cx).trim().is_empty()
        {
            self.set_message_text(&typed, window, cx);
        }
        cx.notify();
    }

    /// A number typed into the empty composer while a question waits
    /// chooses that option; anything else is typed as usual.
    pub(super) fn choose_by_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let Some(crate::view_model::cards::PendingAsk::Question(request_id)) =
            self.model.pending_ask()
        else {
            return false;
        };
        let Some(number) = key.parse::<usize>().ok().filter(|n| (1..=9).contains(n)) else {
            return false;
        };
        if !self.message_text(cx).is_empty() {
            return false;
        }
        self.model.choose(&request_id, number);
        cx.notify();
        true
    }
}

/// The bordered box a card sits in.
fn card_box(cx: &App) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .rounded(Radius::Block.px())
        .border_1()
        .border_color(cx.colors().border_variant)
}

/// A question's short label, as a chip.
fn chip(text: String, cx: &App) -> impl IntoElement {
    let colors = cx.colors();
    div()
        .h(px(20.))
        .px(px(6.))
        .flex()
        .items_center()
        .rounded(Radius::Control.px())
        .bg(colors.element_hover)
        .typography(TextSize::Meta, cx)
        .text_color(colors.color(Color::Default))
        .child(text)
}

/// A tick box, filled in the accent when ticked.
pub(super) fn checkbox(ticked: bool, cx: &App) -> gpui::Div {
    let colors = cx.colors();
    div()
        .mt(px(3.))
        .size(px(14.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(3.))
        .when(ticked, |b| b.bg(colors.accent))
        .when(!ticked, |b| b.border_1().border_color(colors.border_strong))
        .when(ticked, |b| {
            b.child(
                svg()
                    .path(CHECK_ICON)
                    .size(px(10.))
                    .text_color(colors.background),
            )
        })
}

fn icon(path: &'static str, color: gpui::Hsla) -> impl IntoElement {
    svg()
        .flex_none()
        .path(path)
        .size(IconSize::XSmall.px())
        .text_color(color)
}
