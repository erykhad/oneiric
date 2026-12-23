//! The open pull requests and issues at the sidebar's foot, as the design
//! canvas draws them ([`crate::view_model::open_items`] says what each row
//! is): under a line that is dragged to give them more room, a title per
//! kind that folds it, then a row per item (its icon in its state's tone,
//! its title, its number), and "Show more" while there are others.

use gpui::{
    AnyElement, Context, IntoElement, ParentElement, Pixels, Role, Styled, Window, div, px,
    uniform_list,
};
use gpui_component::spinner::Spinner;
use gpui_component::{Icon, Sizable as _};

use super::pull_requests::PULL_REQUEST_ICON;
use super::{WorkspaceEvent, WorkspaceView, chevron};
use crate::components::ListRow;
use crate::elements::{Accessible as _, Tag, selector};
use crate::theme::{
    ActiveColors as _, BarHeight, Color, IconSize, RowHeight, StyledTypography as _, TextSize,
};
use crate::view_model::Tone;
use crate::view_model::open_items::{
    LOADING_MORE_LABEL, OPEN_ITEMS_LABEL, OpenItemRow, OpenedItem, SHOW_MORE_LABEL, section_title,
};
use oneiric_protocol::open_items::WireOpenItemKind;

/// The list's height at first (both titles, five rows and its padding),
/// and the least it can be dragged to: both titles.
pub(super) const HEIGHT: Pixels = px(190.);
pub(super) const LEAST: Pixels = px(60.);
/// What the threads over it keep.
const THREADS_LEAST: Pixels = px(100.);
/// The space over and under the rows.
const PADDING_Y: Pixels = px(4.);
const ISSUE_ICON: &str = "icons/circle.svg";
const SPINNER_ICON: &str = "icons/loader-circle.svg";

/// How tall the list can be in `window`: it ends over the sidebar's footer
/// however small the window gets, and leaves the threads some room.
pub(super) fn most(window: &Window) -> Pixels {
    let bars = BarHeight::TitleBar.height() + BarHeight::Header.height();
    let around = bars + BarHeight::Status.height() + THREADS_LEAST;
    (window.viewport_size().height - around).max(LEAST)
}

impl WorkspaceView {
    /// The open items of the project shown; nothing while it has none to
    /// list.
    pub(super) fn render_open_items(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let project = self.model.open_items_project()?;
        let rows = std::rc::Rc::new(self.model.open_item_rows()?);
        let colors = cx.colors();
        Some(
            div()
                .size_full()
                .py(PADDING_Y)
                .text_color(colors.text_secondary)
                .child(
                    uniform_list(
                        // Each project's is scrolled by itself.
                        ("open-items", project.get()),
                        rows.len(),
                        cx.processor(move |_, range: std::ops::Range<usize>, _window, cx| {
                            range
                                .filter_map(|index| Some(row(rows.get(index)?.clone(), cx)))
                                .collect::<Vec<_>>()
                        }),
                    )
                    .size_full(),
                )
                .tagged(Tag::new(selector::OPEN_ITEMS, Role::List, OPEN_ITEMS_LABEL))
                .size_full()
                .into_any_element(),
        )
    }

    /// Show the item clicked: in the Pull requests panel, or its page.
    fn open_item(
        &mut self,
        kind: WireOpenItemKind,
        number: u64,
        url: &str,
        cx: &mut Context<Self>,
    ) {
        match self.model.open_item(kind, number, url) {
            OpenedItem::Panel => cx.notify(),
            OpenedItem::Page(url) => cx.open_url(&url),
        }
    }
}

/// One row, [`RowHeight::List`] tall, its columns those of the threads'
/// rows over it.
fn row(row: OpenItemRow, cx: &mut Context<WorkspaceView>) -> AnyElement {
    let colors = cx.colors().clone();
    match row {
        OpenItemRow::Section {
            kind,
            count,
            collapsed,
        } => {
            let title = ListRow::new(Tag::new(
                selector::open_items_section(kind),
                Role::ListItem,
                section_title(kind),
            ))
            .height(RowHeight::List)
            .nested()
            .marker(chevron(collapsed).size(IconSize::XSmall.px()))
            .on_click(cx.listener(move |this, _, _window, cx| {
                this.model.toggle_open_items(kind);
                cx.notify();
            }));
            let title = match count {
                Some(count) => title.meta(count.to_string()),
                None => title,
            };
            div()
                .typography(TextSize::Meta, cx)
                .text_color(colors.color(Color::Muted))
                .child(title)
                .into_any_element()
        }
        OpenItemRow::Item {
            kind,
            number,
            title,
            number_label,
            tone,
            url,
        } => {
            let icon = match kind {
                WireOpenItemKind::PullRequest => PULL_REQUEST_ICON,
                WireOpenItemKind::Issue => ISSUE_ICON,
            };
            let icon_color = tone.map_or(colors.color(Color::Muted), |tone| colors.tone(tone));
            ListRow::new(Tag::new(
                selector::open_item(kind, number),
                Role::ListItem,
                title,
            ))
            .height(RowHeight::List)
            .nested()
            .marker(
                Icon::empty()
                    .path(icon)
                    .size(IconSize::Small.px())
                    .text_color(icon_color),
            )
            .end(
                div()
                    .typography(TextSize::CodeSmall, cx)
                    .text_color(colors.color(Color::Muted))
                    .child(number_label),
            )
            .on_click(
                cx.listener(move |this, _, _window, cx| this.open_item(kind, number, &url, cx)),
            )
            .into_any_element()
        }
        OpenItemRow::More { kind, loading } => {
            let label = if loading {
                LOADING_MORE_LABEL
            } else {
                SHOW_MORE_LABEL
            };
            let more = ListRow::new(Tag::new(
                selector::open_items_more(kind),
                Role::ListItem,
                label,
            ))
            .height(RowHeight::List)
            .nested();
            let more = if loading {
                more.marker(
                    Spinner::new()
                        .icon(Icon::empty().path(SPINNER_ICON))
                        .with_size(gpui_component::Size::Size(IconSize::XSmall.px()))
                        .color(colors.color(Color::Muted)),
                )
            } else {
                more.on_click(cx.listener(move |this, _, _window, cx| {
                    if let Some(project_id) = this.model.read_more_open_items(kind) {
                        cx.emit(WorkspaceEvent::ReadMoreOpenItems { project_id, kind });
                        cx.notify();
                    }
                }))
            };
            div()
                .typography(TextSize::Meta, cx)
                .text_color(colors.color(Color::Muted))
                .child(more)
                .into_any_element()
        }
        OpenItemRow::Problem(text) => div()
            .h(RowHeight::List.height())
            .px_2()
            .flex()
            .items_center()
            .typography(TextSize::Meta, cx)
            .text_color(colors.tone(Tone::Warning))
            .child(div().min_w_0().truncate().child(text))
            .into_any_element(),
    }
}
