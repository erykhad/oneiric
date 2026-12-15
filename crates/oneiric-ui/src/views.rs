//! GPUI views. Keep logic out of here; put it in the view-model.

use gpui::{
    Context, IntoElement, ParentElement, Render, Styled, Window, div, prelude::*, uniform_list,
};
use gpui_component::ActiveTheme;

use crate::view_model::ThreadListModel;

/// The list of threads with a status header. Virtualized with `uniform_list`.
pub struct ThreadListView {
    model: ThreadListModel,
}

impl ThreadListView {
    pub fn new(model: ThreadListModel) -> Self {
        Self { model }
    }

    pub fn model_mut(&mut self) -> &mut ThreadListModel {
        &mut self.model
    }
}

impl Render for ThreadListView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let header = div()
            .flex()
            .flex_col()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .child(div().text_lg().child("Threads"))
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(self.model.status_label()),
            );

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
                            Some(div().id(index).px_3().py_1().child(row.title.clone()))
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .flex_1()
            .into_any_element()
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(header)
            .child(body)
    }
}
