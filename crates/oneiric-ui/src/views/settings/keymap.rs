//! The Keymap page's own parts (ADR 0029): a command's row with its key
//! caps, the line under it that takes new keys, and Reset all.
//!
//! What pressed keys come to is [`Recording`]'s to say. While one is on,
//! this window's keys go to it alone, before any shortcut or field.

use gpui::{
    AnyElement, App, Context, IntoElement, ParentElement, Role, SharedString, Styled, Subscription,
    Window, div, prelude::*,
};
use gpui_component::Icon;
use gpui_component::tooltip::Tooltip;

use super::{SettingsEvent, SettingsView, dot};
use crate::components::{ActionButton, IconButton};
use crate::elements::{Accessible as _, Tag, selector};
use crate::keymap;
use crate::theme::{ControlSize, IconSize, OneiricColors, Radius, StyledTypography as _, TextSize};
use crate::view_model::keymap::recording::{Press, Pressed, Recording};
use crate::view_model::keymap::{Binding, Keymap, command_at};
use crate::view_model::settings::{Row, SettingsChange};

const PLUS_ICON: &str = "icons/plus.svg";
const NOT_ASSIGNED: &str = "Not assigned";
const PRESS_KEYS: &str = "Press keys…";
const ADD_LABEL: &str = "Add another shortcut";
const UNASSIGN_LABEL: &str = "Unassign";
const CANCEL_LABEL: &str = "Cancel";
const GO_ON_LABEL: &str = "Use anyway";
const RESET_ALL_LABEL: &str = "Reset all";
const RESET_ALL_QUESTION: &str = "Put every shortcut back to its default?";

/// What the page is in the middle of.
#[derive(Default)]
pub(super) struct Editing {
    /// The shortcut being changed, and what sends it this window's keys.
    recording: Option<(Recording, Subscription)>,
    /// Reset all waits for a yes.
    resets_all: bool,
}

impl SettingsView {
    /// Wait for new keys for the command `id`: in the place of its
    /// shortcut `at`, or one more.
    pub fn record(
        &mut self,
        id: &str,
        at: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(command) = command_at(id).filter(|_| self.takes_shortcuts(id, cx)) else {
            return;
        };
        let keymap = keymap::current(cx);
        let replaces = at.and_then(|at| keymap.of(id).nth(at)).cloned();
        self.start(Recording::new(command, replaces), window, cx);
    }

    /// Shortcuts are every project's: with one chosen they only show.
    fn takes_shortcuts(&self, id: &str, cx: &App) -> bool {
        !self.model.read(cx).is_for_every_project(id)
    }

    fn start(&mut self, recording: Recording, window: &mut Window, cx: &mut Context<Self>) {
        let own = window.window_handle();
        let press = cx.listener(|this, event: &gpui::KeystrokeEvent, _, cx| {
            // Nothing else is to act on them, nor a field to type them.
            cx.stop_propagation();
            if !event.keystroke.is_modifier_key() {
                let press = keymap::press(&event.keystroke, cx);
                this.press(&press, cx);
            }
        });
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle() == own {
                press(event, window, cx);
            }
        });
        self.editing = Editing {
            recording: Some((recording, keys)),
            resets_all: false,
        };
        cx.notify();
    }

    /// `press` was pressed while a shortcut is being changed.
    pub fn press(&mut self, press: &Press, cx: &mut Context<Self>) {
        let Some((recording, _)) = &mut self.editing.recording else {
            return;
        };
        match recording.press(press, &keymap::current(cx)) {
            Pressed::Waiting => cx.notify(),
            Pressed::Cancelled => self.stop_editing(cx),
            Pressed::Changed(keymap) => self.put(Some(keymap), cx),
        }
    }

    /// Leave the shortcuts as they are.
    pub(super) fn stop_editing(&mut self, cx: &mut Context<Self>) {
        self.editing = Editing::default();
        cx.notify();
    }

    /// Put `keymap` in effect, if there is one, and stop editing.
    fn put(&mut self, keymap: Option<Keymap>, cx: &mut Context<Self>) {
        self.stop_editing(cx);
        if let Some(keymap) = keymap {
            cx.emit(SettingsEvent::Change(SettingsChange::Keymap(keymap)));
        }
    }

    fn go_on(&mut self, cx: &mut Context<Self>) {
        let recording = self.editing.recording.take();
        let keymap = recording.and_then(|(recording, _)| recording.go_on());
        self.put(keymap, cx);
    }

    fn unassign(&mut self, cx: &mut Context<Self>) {
        let recording = self.editing.recording.take();
        let keymap = recording.and_then(|(it, _)| it.unassign(&keymap::current(cx)));
        self.put(keymap, cx);
    }

    fn reset_shortcut(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let keymap = keymap::current(cx);
        match command_at(id).and_then(|command| Recording::reset(command, &keymap)) {
            Some(Ok(keymap)) => self.put(Some(keymap), cx),
            Some(Err(asking)) => self.start(asking, window, cx),
            None => {}
        }
    }

    /// Over the rows once a shortcut was changed: how many were, and Reset
    /// all, which asks first.
    pub(super) fn reset_all(
        &self,
        changed: usize,
        colors: &OneiricColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let asks = self.editing.resets_all;
        let text = match changed {
            _ if asks => RESET_ALL_QUESTION.to_owned(),
            1 => "1 command has other shortcuts than by default.".to_owned(),
            changed => format!("{changed} commands have other shortcuts than by default."),
        };
        let button = |selector: &'static str, label: &'static str| {
            ActionButton::new(Tag::new(selector, Role::Button, label))
        };
        let buttons = if asks {
            vec![
                button(selector::SETTINGS_RESET_ALL_CANCEL, CANCEL_LABEL)
                    .subtle()
                    .on_click(cx.listener(|this, _, _, cx| this.stop_editing(cx))),
                button(selector::SETTINGS_RESET_ALL_CONFIRM, RESET_ALL_LABEL)
                    .on_click(cx.listener(|this, _, _, cx| this.put(Some(Keymap::default()), cx))),
            ]
        } else {
            vec![
                button(selector::SETTINGS_RESET_ALL, RESET_ALL_LABEL)
                    .subtle()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.stop_editing(cx);
                        this.editing.resets_all = true;
                    })),
            ]
        };
        note_line(colors)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(if asks { colors.text } else { colors.text_muted })
                    .child(text),
            )
            .children(buttons)
            .into_any_element()
    }

    /// A command: its name and what it does, its key caps, and under them,
    /// while one is being changed, what to do.
    pub(super) fn shortcut_row(
        &self,
        row: &Row,
        bindings: &[Binding],
        colors: &OneiricColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = row.key.clone();
        let recording = self
            .editing
            .recording
            .as_ref()
            .map(|(recording, _)| recording)
            .filter(|recording| recording.command().id == id);
        let takes_keys = |binding: Option<&Binding>| {
            recording.is_some_and(|it| !it.is_asking() && it.replaces() == binding)
        };
        let mut caps: Vec<AnyElement> = bindings
            .iter()
            .enumerate()
            .map(|(at, binding)| {
                let face = Face {
                    label: binding.keys.label().into(),
                    tooltip: Some(format!("Works {}", binding.context.place()).into()),
                    recording: takes_keys(Some(binding)),
                };
                self.cap(&id, Some(at), face, colors, cx)
            })
            .collect();
        // Beside the caps, so that every row's end in one line.
        let mut add = None;
        let enabled = row.enabled;
        if bindings.is_empty() || takes_keys(None) {
            let face = Face {
                label: NOT_ASSIGNED.into(),
                tooltip: None,
                recording: takes_keys(None),
            };
            caps.push(self.cap(&id, None, face, colors, cx));
        } else if enabled {
            let id = id.clone();
            add = Some(
                IconButton::new(
                    Tag::new(selector::settings_add(&id), Role::Button, ADD_LABEL),
                    Icon::empty().path(PLUS_ICON),
                )
                .icon_size(IconSize::XSmall)
                .tooltip(ADD_LABEL)
                .reveal_in(hover_group(&id))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.record(&id, None, window, cx);
                })),
            );
        }
        let reset = (row.modified && enabled).then(|| {
            let id = id.clone();
            ActionButton::new(Tag::new(
                selector::settings_reset(&id),
                Role::Button,
                "Reset",
            ))
            .subtle()
            .on_click(cx.listener(move |this, _, window, cx| {
                this.reset_shortcut(&id, window, cx);
            }))
        });
        div()
            .group(hover_group(&id))
            .flex()
            .flex_col()
            .gap_2()
            .py_2p5()
            .border_t_1()
            .border_color(colors.border)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x_6()
                    .gap_y_2()
                    .child(about(row, self.reach(row, colors, cx), colors, cx))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_1p5()
                            .children(reset)
                            .children(add)
                            .children(caps),
                    ),
            )
            .when_some(recording, |line, recording| {
                line.child(prompt(recording, colors, cx))
                    // Clicking elsewhere leaves it, as Esc does.
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| this.stop_editing(cx)))
            })
            .into_any_element()
    }

    /// A key cap that takes new keys when clicked: the command `id`'s
    /// shortcut `at`, or where it has none.
    fn cap(
        &self,
        id: &str,
        at: Option<usize>,
        face: Face,
        colors: &OneiricColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selector = selector::settings_keys(id, at.unwrap_or_default());
        let hover = colors.element_selected;
        let label = if face.recording {
            PRESS_KEYS.into()
        } else {
            face.label
        };
        let id = id.to_owned();
        div()
            .id(SharedString::from(selector.clone()))
            .flex_none()
            .h(ControlSize::Small.height())
            .px_2()
            .flex()
            .items_center()
            .rounded(Radius::Control.px())
            .border_1()
            .typography(TextSize::Meta, cx)
            .when(self.takes_shortcuts(&id, cx), |cap| {
                cap.cursor_pointer().hover(move |style| style.bg(hover))
            })
            .map(|cap| match (face.recording, at) {
                (true, _) => cap.border_color(colors.accent).text_color(colors.accent),
                (false, Some(_)) => cap
                    .border_color(colors.border_strong)
                    .bg(colors.element_background)
                    .text_color(colors.text),
                (false, None) => cap
                    .border_color(colors.border_variant)
                    .text_color(colors.text_muted),
            })
            .on_click(cx.listener(move |this, _, window, cx| this.record(&id, at, window, cx)))
            .when_some(face.tooltip, |cap, tooltip| {
                cap.tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            })
            .child(label.clone())
            .tagged(Tag::new(selector, Role::Button, label))
            .into_any_element()
    }
}

/// What a key cap shows.
struct Face {
    label: SharedString,
    tooltip: Option<SharedString>,
    /// It waits for keys.
    recording: bool,
}

/// The hover group of a command's row, for what shows while it is pointed
/// at.
fn hover_group(id: &str) -> SharedString {
    format!("shortcut-{id}").into()
}

/// A command's name, what it does, and which of its keys does something
/// else.
fn about(
    row: &Row,
    reach: Option<AnyElement>,
    colors: &OneiricColors,
    cx: &App,
) -> impl IntoElement {
    let muted = |text: SharedString| {
        div()
            .typography(TextSize::Meta, cx)
            .text_color(colors.text_muted)
            .child(text)
    };
    div()
        .flex_1()
        .min_w(super::ABOUT_MIN_WIDTH)
        .flex()
        .flex_col()
        .children(row.section.map(|section| muted(section.into())))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .typography(TextSize::Ui, cx)
                .child(row.title.clone())
                .when(row.modified, |name| name.child(dot(colors.accent))),
        )
        .when(!row.description.is_empty(), |about| {
            about.child(muted(row.description.clone().into()))
        })
        .children(
            row.note
                .clone()
                .map(|note| super::choice_note(&row.key, note, colors, cx)),
        )
        .children(reach)
}

/// The line under a command being changed: what to do, or what new keys
/// would cost, and the ways on.
fn prompt(
    recording: &Recording,
    colors: &OneiricColors,
    cx: &mut Context<SettingsView>,
) -> impl IntoElement {
    let (text, warns) = recording.prompt();
    let button = |selector: &'static str, label: &'static str| {
        ActionButton::new(Tag::new(selector, Role::Button, label))
    };
    let unassign = recording.replaces().filter(|_| !recording.is_asking());
    note_line(colors)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_color(if warns { colors.warning } else { colors.text })
                .child(div().child(text.clone()).tagged(Tag::new(
                    selector::SETTINGS_RECORDING,
                    Role::Status,
                    text,
                ))),
        )
        .children(unassign.map(|_| {
            button(selector::SETTINGS_RECORDING_UNASSIGN, UNASSIGN_LABEL)
                .subtle()
                .on_click(cx.listener(|this, _, _, cx| this.unassign(cx)))
        }))
        .child(
            button(selector::SETTINGS_RECORDING_CANCEL, CANCEL_LABEL)
                .subtle()
                .on_click(cx.listener(|this, _, _, cx| this.stop_editing(cx))),
        )
        .when(recording.is_asking(), |line| {
            line.child(
                button(selector::SETTINGS_RECORDING_GO_ON, GO_ON_LABEL)
                    .on_click(cx.listener(|this, _, _, cx| this.go_on(cx))),
            )
        })
}

/// A line with something to say and buttons at its end.
fn note_line(colors: &OneiricColors) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .pl_3()
        .pr_1p5()
        .py_1p5()
        .rounded(Radius::Block.px())
        .bg(colors.element_background)
}
