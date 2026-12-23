//! The composer's model picker, beside its send button: a button that says
//! the model in effect, and how hard it thinks, over a list laid out as T3
//! Code's: the providers down its left side, each by its mark; the models
//! of the one chosen, under a search over every provider's; and, for a
//! model that takes one, its effort at the right.
//!
//! What it offers comes from [`crate::view_model::model_choice`], which
//! names each provider; one it names gets its place at the left.

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnyElement, AppContext as _, Context, ElementId, Entity, Focusable as _,
    InteractiveElement as _, IntoElement, ParentElement, Pixels, Role, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div, px,
};
use gpui_component::command::{Command, CommandItem, CommandState};
use gpui_component::popover::Popover;
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, IndexPath};

use super::composer::ComposerKind;
use super::{WorkspaceView, note};
use crate::components::{AgentMark, MenuTrigger, TriggerFace};
use crate::elements::{Accessible as _, Tag, selector};
use crate::theme::{
    ActiveColors as _, Color, IconSize, Radius, RowHeight, StyledTypography as _, TextSize,
};
use crate::view_model::model_choice::{EffortOption, ModelChoice, ModelOption, ModelProvider};
use crate::view_model::{AgentKind, Selection, Tone};

/// The providers' column, as wide as T3 Code's, and a provider's button.
const RAIL_WIDTH: Pixels = px(44.);
const RAIL_BUTTON: Pixels = px(36.);
/// The bar at the chosen provider's side.
const RAIL_BAR_WIDTH: Pixels = px(3.);
const RAIL_BAR_HEIGHT: Pixels = px(20.);
/// The models' column, its rows' height before it scrolls, and the
/// effort's.
const MODELS_WIDTH: Pixels = px(300.);
const MODELS_MAX_HEIGHT: Pixels = px(300.);
const EFFORT_WIDTH: Pixels = px(140.);
const CHECK_ICON: &str = "icons/check.svg";
const SEARCH_PLACEHOLDER: &str = "Search models…";
const NO_MODEL: &str = "No model matches.";
const PROVIDERS_LABEL: &str = "Providers";
const EFFORT_HEADING: &str = "Effort";

/// The picker while it is open.
pub(super) struct OpenModelPicker {
    /// Its search field and highlighted row.
    state: Entity<CommandState>,
    /// The provider whose models are listed.
    provider: AgentKind,
    /// The model in effect is still to be highlighted, once the list has
    /// its rows: else its first one is.
    highlight: bool,
    /// The thread or draft it chooses for.
    choosing_for: Selection,
}

impl WorkspaceView {
    /// The model the thread runs and how hard it thinks, on a button that
    /// opens the models and levels to choose from; nothing while no models
    /// are known.
    pub(super) fn render_model_picker(
        &self,
        kind: ComposerKind,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let choice = self.model.model_choice()?;
        let name = match &choice.effort {
            Some(effort) => format!("Model: {}, {effort} effort", choice.label),
            None => format!("Model: {}", choice.label),
        };
        let trigger = MenuTrigger::new(
            Tag::new(selector::MODEL_PICKER, Role::Button, name),
            TriggerFace::Picker,
        )
        .text(choice.label.clone())
        .note(choice.effort.clone())
        .leading(AgentMark::new(choice.agent));
        let open = self.model_picker.as_ref();
        let view = cx.entity();
        Some(
            Popover::new("model-picker-list")
                .anchor(Anchor::BottomRight)
                .p_0()
                .open(open.is_some())
                .on_open_change({
                    let view = view.downgrade();
                    move |open, window, cx| {
                        let _ = view.update(cx, |this, cx| {
                            if *open {
                                this.open_model_picker(window, cx);
                            } else {
                                this.model_picker = None;
                                cx.notify();
                            }
                        });
                    }
                })
                .when_some(open, |popover, open| {
                    let (state, provider) = (open.state.clone(), open.provider);
                    popover
                        .track_focus(&state.focus_handle(cx))
                        .content(move |_, window, cx| {
                            let (choice, state) = (choice.clone(), state.clone());
                            view.update(cx, |this, cx| {
                                this.highlight_model(&choice, window, cx);
                                picker(kind, choice, provider, &state, cx).into_any_element()
                            })
                        })
                })
                .trigger(trigger)
                .into_any_element(),
        )
    }

    /// Open the model picker on the provider of the model in effect.
    pub fn open_model_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(choice) = self.model.model_choice() else {
            return;
        };
        let state = cx.new(|cx| CommandState::new(window, cx));
        state.update(cx, |state, cx| state.focus(window, cx));
        self.model_picker = Some(OpenModelPicker {
            state,
            provider: choice.agent,
            highlight: true,
            choosing_for: self.model.selection(),
        });
        cx.notify();
    }

    /// Highlight the model in effect in the list just opened, so that Enter
    /// keeps it.
    fn highlight_model(
        &mut self,
        choice: &ModelChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.model_picker.as_mut().filter(|open| open.highlight) else {
            return;
        };
        open.highlight = false;
        let models = choice.listed(open.provider, false);
        let Some(row) = models.iter().position(|option| option.checked) else {
            return;
        };
        let state = open.state.clone();
        // The list has its rows once this frame is drawn.
        window.defer(cx, move |window, cx| {
            state.update(cx, |state, cx| {
                state.set_selected_index(Some(IndexPath::new(row)), window, cx);
            });
        });
    }

    /// Close it once another thread or draft is shown.
    pub(super) fn sync_model_picker(&mut self) {
        let selection = self.model.selection();
        self.model_picker
            .take_if(|open| open.choosing_for != selection);
    }

    /// Close it and go back to the composer.
    fn close_model_picker(
        &mut self,
        kind: ComposerKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model_picker = None;
        let field = match kind {
            ComposerKind::Draft { .. } => &self.composer,
            ComposerKind::Message => &self.message,
        };
        field.update(cx, |field, cx| field.focus(window, cx));
        cx.notify();
    }
}

/// The open picker: the providers, the models of `provider` (or, while
/// something is searched for, everyone's), and the levels.
fn picker(
    kind: ComposerKind,
    choice: ModelChoice,
    provider: AgentKind,
    state: &Entity<CommandState>,
    cx: &mut Context<WorkspaceView>,
) -> impl IntoElement + use<> {
    let border = cx.colors().border_variant;
    let searching = !state.read(cx).query(cx).trim().is_empty();
    let shown: Vec<ModelOption> = choice.listed(provider, searching);
    let values: Vec<String> = shown.iter().map(|option| option.value.clone()).collect();
    let view = cx.entity().downgrade();
    let (on_query, on_cancel) = (view.clone(), view.clone());
    let models = Command::new(state)
        .bordered(false)
        .placeholder(SEARCH_PLACEHOLDER)
        .max_h(MODELS_MAX_HEIGHT)
        .items(shown.into_iter().map(model_item))
        .empty(|_, _, cx| note(NO_MODEL.into(), cx))
        // Searching looks through every provider's.
        .on_query(move |_, _, cx| {
            let _ = on_query.update(cx, |_, cx| cx.notify());
        })
        .on_confirm(move |path: IndexPath, window, cx| {
            let Some(value) = values.get(path.row) else {
                return;
            };
            let _ = view.update(cx, |this, cx| {
                this.choose_model(value, cx);
                this.close_model_picker(kind, window, cx);
            });
        })
        .on_cancel(move |window, cx| {
            let _ = on_cancel.update(cx, |this, cx| this.close_model_picker(kind, window, cx));
        });
    let rail = choice
        .providers
        .iter()
        .map(|entry| provider_button(entry, !searching && entry.agent == provider, cx))
        .collect::<Vec<_>>();
    let efforts = choice
        .efforts
        .into_iter()
        .map(|option| effort_row(kind, option, cx))
        .collect::<Vec<_>>();
    div()
        .flex()
        .child(
            div()
                .flex_none()
                .w(RAIL_WIDTH)
                .p_1()
                .flex()
                .flex_col()
                .gap_1()
                .bg(cx.colors().background)
                .rounded_l(Radius::Surface.px())
                .border_r_1()
                .border_color(border)
                .children(rail)
                .tagged(Tag::new(
                    selector::MODEL_PROVIDERS,
                    Role::Toolbar,
                    PROVIDERS_LABEL,
                ))
                .flex(),
        )
        .child(div().w(MODELS_WIDTH).child(models))
        .when(!efforts.is_empty(), |picker| {
            picker.child(
                div()
                    .flex_none()
                    .w(EFFORT_WIDTH)
                    .p_1()
                    .flex()
                    .flex_col()
                    .border_l_1()
                    .border_color(border)
                    .child(
                        div()
                            .px_2()
                            .py_1p5()
                            .typography(TextSize::Meta, cx)
                            .text_color(cx.colors().color(Color::Muted))
                            .child(EFFORT_HEADING),
                    )
                    .children(efforts),
            )
        })
}

/// A provider in the picker's left column: its mark, with a bar at its side
/// while its models are listed.
fn provider_button(
    entry: &ModelProvider,
    listed: bool,
    cx: &mut Context<WorkspaceView>,
) -> AnyElement {
    let colors = cx.colors().clone();
    let (agent, name) = (entry.agent, entry.name);
    let selector = SharedString::from(selector::model_provider(name));
    div()
        .id(ElementId::Name(selector.clone()))
        .relative()
        .size(RAIL_BUTTON)
        .flex()
        .items_center()
        .justify_center()
        .rounded(Radius::Control.px())
        .cursor_pointer()
        .hover(|style| style.bg(colors.ghost_element_hover))
        .tab_index(0)
        .focus_visible(|style| style.border_1().border_color(colors.accent))
        .child(AgentMark::new(agent).size(IconSize::Medium))
        .when(listed, |button| {
            button.child(
                div()
                    .absolute()
                    .right_0()
                    .top((RAIL_BUTTON - RAIL_BAR_HEIGHT) / 2.)
                    .w(RAIL_BAR_WIDTH)
                    .h(RAIL_BAR_HEIGHT)
                    .rounded(Radius::Full.px())
                    .bg(colors.accent),
            )
        })
        .tooltip(move |window, cx| Tooltip::new(name).build(window, cx))
        .on_click(cx.listener(move |this, _, window, cx| {
            if let Some(open) = &mut this.model_picker {
                open.provider = agent;
                open.highlight = true;
                // What was searched for hid whose models are listed.
                open.state.update(cx, |state, cx| {
                    state.set_query("", window, cx);
                    state.focus(window, cx);
                });
                cx.notify();
            }
        }))
        .tagged(Tag::new(selector, Role::Button, name))
        .into_any_element()
}

/// A model: its name over what its provider says of it.
fn model_item(option: ModelOption) -> CommandItem {
    CommandItem::new()
        .label(option.label.clone())
        .keywords(
            [option.value.clone(), option.provider.to_owned()]
                .into_iter()
                .chain(option.description.clone()),
        )
        .checked(option.checked)
        .child(move |_, cx| {
            let colors = cx.colors();
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap_2()
                .child(AgentMark::new(option.agent))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .typography(TextSize::Ui, cx)
                                .child(option.label.clone()),
                        )
                        .children(option.description.clone().map(|description| {
                            div()
                                .truncate()
                                .typography(TextSize::Meta, cx)
                                .text_color(colors.color(Color::Muted))
                                .child(description)
                        })),
                )
        })
}

/// A level of effort, checked when it is the one in effect.
fn effort_row(
    kind: ComposerKind,
    option: EffortOption,
    cx: &mut Context<WorkspaceView>,
) -> AnyElement {
    let colors = cx.colors().clone();
    let selector = SharedString::from(selector::model_effort(option.value.as_deref()));
    let value = option.value;
    div()
        .id(ElementId::Name(selector.clone()))
        .h(RowHeight::Menu.height())
        .px_2()
        .flex()
        .items_center()
        .gap_2()
        .rounded(Radius::Control.px())
        .cursor_pointer()
        .hover(|style| style.bg(colors.ghost_element_hover))
        .tab_index(0)
        .focus_visible(|style| style.border_1().border_color(colors.accent))
        .typography(TextSize::Ui, cx)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(option.label.clone()),
        )
        .when(option.checked, |row| {
            row.child(
                Icon::empty()
                    .path(CHECK_ICON)
                    .size(IconSize::XSmall.px())
                    .text_color(colors.tone(Tone::Accent)),
            )
        })
        .on_click(cx.listener(move |this, _, window, cx| {
            this.choose_effort(value.as_deref(), cx);
            this.close_model_picker(kind, window, cx);
        }))
        .tagged(Tag::new(selector, Role::Button, option.label))
        .into_any_element()
}
