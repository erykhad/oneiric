//! [`Asker`]: the line that says which subagent asks for an approval, over
//! what it asks.

use gpui::{
    App, ClickEvent, InteractiveElement as _, IntoElement, ParentElement, RenderOnce, Role,
    SharedString, StatefulInteractiveElement as _, Styled, Window, div,
    prelude::FluentBuilder as _, px, svg,
};

use super::ClickHandler;
use crate::elements::{Accessible as _, Tag};
use crate::theme::{ActiveColors as _, Color, IconSize, StyledTypography as _, TextSize};
use crate::view_model::asker::AskerLine;

const SUBAGENTS_ICON: &str = "icons/subagents.svg";
const CHEVRON_RIGHT_ICON: &str = "icons/chevron-right.svg";

/// Who asks, as a pane's quiet line has its parts: the subagents mark, the
/// subagent's name, then what it was started to do. One that opens its
/// subagent ([`Asker::on_open`]) ends with the chevron a row that opens
/// has, and is a button.
#[derive(IntoElement)]
pub struct Asker {
    selector: SharedString,
    line: AskerLine,
    on_open: Option<ClickHandler>,
}

impl Asker {
    pub fn new(selector: impl Into<SharedString>, line: AskerLine) -> Self {
        Self {
            selector: selector.into(),
            line,
            on_open: None,
        }
    }

    /// What a click does, if the line opens its subagent.
    pub fn on_open(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_open = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for Asker {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = cx.colors();
        let hover = colors.text;
        let label = self.line.label();
        let opens = self.on_open.filter(|_| self.line.opens.is_some());
        let role = if opens.is_some() {
            Role::Button
        } else {
            Role::Label
        };
        let icon = |path, size, color| {
            svg()
                .flex_none()
                .path(path)
                .size(size)
                .text_color(colors.color(color))
        };
        div()
            .id(self.selector.clone())
            .min_w_0()
            .flex()
            .items_center()
            .gap_1p5()
            .whitespace_nowrap()
            .typography(TextSize::Meta, cx)
            .text_color(colors.color(Color::Muted))
            .child(icon(SUBAGENTS_ICON, IconSize::XSmall.px(), Color::Muted))
            .child(
                div()
                    .flex_none()
                    .text_color(colors.color(Color::Secondary))
                    .child(self.line.name),
            )
            .when_some(self.line.about, |line, about| {
                line.child(
                    div()
                        .flex_none()
                        .text_color(colors.color(Color::Disabled))
                        .child("·"),
                )
                .child(div().min_w_0().truncate().child(about))
            })
            .when_some(opens, |line, open| {
                line.cursor_pointer()
                    .hover(move |style| style.text_color(hover))
                    .child(icon(CHEVRON_RIGHT_ICON, px(11.), Color::Placeholder))
                    .on_click(open)
            })
            .tagged(Tag::new(self.selector, role, label))
            .min_w_0()
    }
}
