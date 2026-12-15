//! GPUI views. Keep logic out of here; put it in the view-model.

use std::rc::Rc;

use gpui::{
    Context, Entity, IntoElement, ParentElement, Render, Styled, Subscription, Window, div,
    prelude::*, uniform_list,
};
use gpui_component::ActiveTheme;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use oneiric_protocol::WireCommand;

use crate::elements::{ElementRegistry, Role, frame_complete, selector, tagged};
use crate::view_model::{CommandOutcome, SubmissionId, ThreadListModel};

/// Where views hand commands for the daemon. Views never talk to the daemon
/// themselves; the desktop binary passes a sink wired to its connection
/// thread, tests pass one that records or forwards.
pub trait CommandSink {
    /// Hand `command` over for sending. `Err(reason)` if it cannot be
    /// delivered at all; the outcome of a delivered command arrives later,
    /// reported under `id` (see [`ThreadListView::command_outcome`]).
    fn send(&self, id: SubmissionId, command: WireCommand) -> Result<(), String>;
}

const COMPOSER_PLACEHOLDER: &str = "New thread title";
const NEW_THREAD_LABEL: &str = "New thread";

/// The list of threads with a status header and a composer for new threads.
/// Virtualized with `uniform_list`.
pub struct ThreadListView {
    model: ThreadListModel,
    composer: Entity<InputState>,
    sink: Rc<dyn CommandSink>,
    _subscriptions: Vec<Subscription>,
}

impl ThreadListView {
    pub fn new(
        model: ThreadListModel,
        sink: Rc<dyn CommandSink>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let composer = cx.new(|cx| InputState::new(window, cx).placeholder(COMPOSER_PLACEHOLDER));
        let subscriptions = vec![cx.subscribe_in(
            &composer,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.submit(window, cx);
                }
            },
        )];
        Self {
            model,
            composer,
            sink,
            _subscriptions: subscriptions,
        }
    }

    pub fn model(&self) -> &ThreadListModel {
        &self.model
    }

    pub fn model_mut(&mut self) -> &mut ThreadListModel {
        &mut self.model
    }

    pub fn composer_text(&self, cx: &gpui::App) -> String {
        self.composer.read(cx).value().to_string()
    }

    /// Put text in the composer, as if typed (for gallery fixtures).
    pub fn set_composer_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.composer
            .update(cx, |input, cx| input.set_value(text, window, cx));
    }

    /// Show what became of submission `id`. If it did not go through, its
    /// title goes back into the composer (unless the user has typed since).
    pub fn command_outcome(
        &mut self,
        id: SubmissionId,
        outcome: CommandOutcome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let composer = self.composer_text(cx);
        if let Some(title) = self.model.command_outcome(id, outcome, &composer) {
            self.set_composer_text(&title, window, cx);
        }
        cx.notify();
    }

    /// Hand the composer's text to the sink. The composer is cleared once the
    /// sink takes the command; [`Self::command_outcome`] restores the text if
    /// the command then does not go through.
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.composer_text(cx);
        if let Some((id, command)) = self.model.submit_create_thread(&title) {
            match self.sink.send(id, command) {
                Ok(()) => self.set_composer_text("", window, cx),
                // The composer still holds the text.
                Err(reason) => {
                    self.model
                        .command_outcome(id, CommandOutcome::NotSent(reason), &title);
                }
            }
        }
        cx.notify();
    }
}

impl Render for ThreadListView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        ElementRegistry::begin_frame(cx);
        let theme = cx.theme();
        let status = self.model.status_label();
        let header = div()
            .flex()
            .flex_col()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .child(div().text_lg().child("Threads"))
            .child(tagged(
                selector::STATUS_LINE,
                Role::Text,
                status.clone(),
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(status),
            ));

        let composer = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                tagged(
                    selector::COMPOSER_INPUT,
                    Role::TextInput,
                    COMPOSER_PLACEHOLDER,
                    Input::new(&self.composer),
                )
                .flex_1(),
            )
            .child(tagged(
                selector::NEW_THREAD_BUTTON,
                Role::Button,
                NEW_THREAD_LABEL,
                Button::new("new-thread")
                    .primary()
                    .label(NEW_THREAD_LABEL)
                    .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
            ));

        let body = if self.model.rows().is_empty() {
            div()
                .flex_1()
                .p_3()
                .text_color(theme.muted_foreground)
                .child("No threads yet")
                .into_any_element()
        } else {
            uniform_list(
                "threads",
                self.model.rows().len(),
                cx.processor(|this, range: std::ops::Range<usize>, _window, _cx| {
                    range
                        .filter_map(|index| {
                            let row = this.model.rows().get(index)?;
                            Some(tagged(
                                selector::thread_row(row.id),
                                Role::ListItem,
                                row.title.clone(),
                                div().id(index).px_3().py_1().child(row.title.clone()),
                            ))
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .flex_1()
            .into_any_element()
        };

        frame_complete(div())
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(header)
            .child(composer)
            .child(body)
    }
}
