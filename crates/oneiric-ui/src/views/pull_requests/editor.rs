//! Writing in place in the open pull request: one text field, moved to
//! where the panel says text is being written, with its buttons under it,
//! as the design canvas's boards 8 and 12 draw them.

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, IntoElement, ParentElement as _, Pixels,
    Role, Styled as _, Subscription, Window, div, px,
};
use gpui_component::Sizable as _;
use gpui_component::input::{InputEvent, Textarea, TextareaState};

use super::super::WorkspaceView;
use super::put;
use crate::components::ActionButton;
use crate::elements::{Accessible as _, Tag, selector};
use crate::theme::{
    ActiveColors as _, Color, ControlSize, Radius, StyledTypography as _, TextSize,
};
use crate::view_model::pull_request_panel::editing::{EditTarget, EditorBox};

/// How tall the field is: a description's, and everything else's.
const DESCRIPTION_HEIGHT: Pixels = px(260.);
const COMMENT_HEIGHT: Pixels = px(72.);

/// The field that moves between the places text is written.
pub(in crate::views) struct InlineEditor {
    input: Entity<TextareaState>,
    placeholder: &'static str,
    _changed: Subscription,
}

impl InlineEditor {
    pub(in crate::views) fn new(window: &mut Window, cx: &mut Context<WorkspaceView>) -> Self {
        let input = cx.new(|cx| TextareaState::new(window, cx).rows(3));
        // Its main button is dimmed while it is blank.
        let changed = cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                cx.notify();
            }
        });
        Self {
            input,
            placeholder: "",
            _changed: changed,
        }
    }

    pub(in crate::views) fn text(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }
}

impl WorkspaceView {
    /// Keep the field where text is being written, and put the cursor in
    /// it when it moves there.
    pub(super) fn follow_inline_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.pull_request_editor.text(cx);
        let Some(text) = self.model.pull_request_boxes().follow_editor(&text) else {
            return;
        };
        let placeholder = match self.model.pull_request_panel().editing() {
            Some(EditTarget::Description) => "Describe the change",
            Some(EditTarget::Reply(_)) => "Reply",
            Some(EditTarget::Summary) => "Sum up your review",
            _ => "Leave a comment",
        };
        let moved = self.pull_request_editor.placeholder != placeholder;
        self.pull_request_editor.placeholder = placeholder;
        let field = self.pull_request_editor.input.clone();
        put(&field, &text, window, cx);
        field.update(cx, |field, cx| {
            if moved {
                field.set_placeholder(placeholder, window, cx);
            }
            field.focus(window, cx);
        });
    }

    /// Where text is written: its title, the field, its buttons.
    pub(super) fn render_editor(&self, editor: EditorBox, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.colors().clone();
        let blank = self.pull_request_editor.text(cx).trim().is_empty();
        let whole = editor.target == EditTarget::Description;
        let field = div()
            .size_full()
            .child(
                Textarea::new(&self.pull_request_editor.input)
                    .appearance(false)
                    .small()
                    .disabled(editor.busy)
                    .h_full()
                    .typography(TextSize::Ui, cx),
            )
            .tagged(Tag::new(
                selector::PULL_REQUEST_EDITOR,
                Role::TextInput,
                editor.placeholder,
            ))
            // The tag's wrapper is what the box lays out.
            .w_full()
            .h(if whole {
                DESCRIPTION_HEIGHT
            } else {
                COMMENT_HEIGHT
            });
        let title = editor.title.map(|title| {
            div()
                .h(px(26.))
                .px(px(10.))
                .flex()
                .items_center()
                .border_b_1()
                .border_color(colors.border)
                .typography(TextSize::Meta, cx)
                .text_color(colors.color(Color::Muted))
                .child(title)
        });
        let save = (!editor.save.is_empty()).then(|| {
            ActionButton::new(Tag::new(
                selector::PULL_REQUEST_EDITOR_SAVE,
                Role::Button,
                editor.save,
            ))
            .control_size(ControlSize::Chip)
            // A description may be emptied.
            .disabled(editor.busy || editor.waits || (blank && !whole))
            .on_click(cx.listener(|this, _, _window, cx| this.submit_inline_editor(false, cx)))
        });
        let also = editor.also.map(|also| {
            ActionButton::new(Tag::new(
                selector::PULL_REQUEST_EDITOR_ALSO,
                Role::Button,
                also,
            ))
            .control_size(ControlSize::Chip)
            .subtle()
            .disabled(editor.busy || editor.waits || blank)
            .on_click(cx.listener(|this, _, _window, cx| this.submit_inline_editor(true, cx)))
        });
        let cancel = ActionButton::new(Tag::new(
            selector::PULL_REQUEST_EDITOR_CANCEL,
            Role::Button,
            "Cancel",
        ))
        .control_size(ControlSize::Chip)
        .subtle()
        .disabled(editor.busy)
        .on_click(cx.listener(|this, _, _window, cx| {
            this.model.pull_request_panel_mut().cancel_edit();
            cx.notify();
        }));
        div()
            .w_full()
            .flex()
            .flex_col()
            .rounded(Radius::Block.px())
            .border_1()
            .border_color(colors.accent)
            .bg(colors.surface_raised)
            .children(title)
            .child(div().pt_1().px_1().child(field))
            .child(
                // Three buttons are wider than the narrowest panel.
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .px(px(10.))
                    .pt_1()
                    .pb_2()
                    .children(save)
                    .children(also)
                    .when(!whole, |buttons| buttons.child(div().flex_1()))
                    .child(cancel),
            )
            .into_any_element()
    }

    fn submit_inline_editor(&mut self, also: bool, cx: &mut Context<Self>) {
        let text = self.pull_request_editor.text(cx);
        let request = self.model.pull_request_panel_mut().submit_edit(&text, also);
        self.act_on_pull_request(request, cx);
    }
}
