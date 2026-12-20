//! What a draft's own worktree starts from (ADR 0019; the canvas's Git &
//! GitHub page, board 1): tabs for a new branch, an existing branch, a
//! pull request or an issue; for the last three a search field over what
//! the daemon found, one row each; then where the worktree starts and on
//! what branch, and for an issue the box that puts it in the first
//! message.
//!
//! The words and what can be picked come from
//! [`crate::view_model::start_from`]; the view draws them, waits for
//! typing to pause before it searches, and emits
//! [`WorkspaceEvent::FindStartPoints`].

use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement, Pixels, Role, Size,
    StatefulInteractiveElement as _, Styled, Window, div, px, size, svg,
};
use gpui_component::input::Input;
use gpui_component::v_virtual_list;
use oneiric_protocol::start::WireStartKind;

use super::{WorkspaceEvent, WorkspaceView};
use crate::elements::{Accessible as _, Tag, selector};
use crate::theme::{
    ActiveColors as _, Color, ControlSize, IconSize, Radius, StyledTypography as _, TextSize,
};
use crate::view_model::start_from::{StartSearch, StartSummary, StartTab};

const SEARCH_ICON: &str = "icons/search.svg";
const GIT_BRANCH_ICON: &str = "icons/git-branch.svg";
const PULL_REQUEST_ICON: &str = "icons/git-pull-request.svg";
const SEED_LABEL: &str = "Put the issue in the first message";
/// A row of the list, and the most rows shown before it scrolls.
const ROW_HEIGHT: Pixels = px(34.);
const MAX_ROWS: usize = 5;
/// How long typing must pause before the daemon is asked: a search costs
/// the user a `gh` call.
const SEARCH_PAUSE: Duration = Duration::from_millis(300);

impl WorkspaceView {
    /// The picker, under the draft's "Work in" while it works in its own
    /// worktree. The first time it shows, it asks where a new branch
    /// starts.
    pub(super) fn render_start_from(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if let Some((project_id, search)) = self.model.first_start_search() {
            emit_search(project_id, search, cx);
        }
        let picker = self.model.start_picker().clone();
        let colors = cx.colors();
        let tabs = div()
            .flex()
            .gap(px(2.))
            .p(px(2.))
            .rounded(Radius::Block.px())
            .bg(colors.window_background)
            .children(StartTab::ALL.map(|tab| {
                let selected = picker.tab() == tab;
                div()
                    .id(selector::start_tab(tab))
                    .w_full()
                    .h(ControlSize::Small.height())
                    .px_2p5()
                    .flex()
                    .items_center()
                    .justify_center()
                    .whitespace_nowrap()
                    .rounded(Radius::Control.px())
                    .typography(TextSize::Meta, cx)
                    .text_color(if selected {
                        colors.text
                    } else {
                        colors.text_muted
                    })
                    .when(selected, |item| item.bg(colors.element_filled))
                    .when(!selected, |item| {
                        item.cursor_pointer()
                            .hover(|style| {
                                style.bg(colors.element_selected).text_color(colors.text)
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.select_start_tab(tab, window, cx);
                            }))
                    })
                    .child(tab.label())
                    .tagged(Tag::new(selector::start_tab(tab), Role::Tab, tab.label()))
                    // Equal widths, as the board's tabs.
                    .flex_1()
                    .min_w_0()
            }));
        let list = picker.tab().placeholder().map(|placeholder| {
            let search = div()
                .h(px(32.))
                .px_2()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    svg()
                        .flex_none()
                        .path(SEARCH_ICON)
                        .size(IconSize::Small.px())
                        .text_color(colors.color(Color::Muted)),
                )
                .child(
                    div().flex_1().min_w_0().child(
                        Input::new(&self.start_search)
                            .appearance(false)
                            .px_0()
                            .typography(TextSize::Ui, cx)
                            .tagged(Tag::new(
                                selector::START_SEARCH,
                                Role::SearchInput,
                                placeholder,
                            )),
                    ),
                );
            let rows = picker.rows();
            let body = match picker.empty_text() {
                Some(text) => div()
                    .h(ROW_HEIGHT)
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .typography(TextSize::Meta, cx)
                    .text_color(colors.color(Color::Muted))
                    .child(text)
                    .into_any_element(),
                None => {
                    let shown = rows.len().min(MAX_ROWS);
                    let sizes: Vec<Size<Pixels>> =
                        rows.iter().map(|_| size(px(0.), ROW_HEIGHT)).collect();
                    v_virtual_list(
                        cx.entity(),
                        "start-points",
                        std::rc::Rc::new(sizes),
                        move |this, range: std::ops::Range<usize>, _window, cx| {
                            let rows = this.model.start_picker().rows();
                            range
                                .filter_map(|index| {
                                    Some(start_row(index, rows.get(index)?.clone(), cx))
                                })
                                .collect::<Vec<_>>()
                        },
                    )
                    .track_scroll(&self.start_scroll)
                    .h(ROW_HEIGHT * shown as f32)
                    .into_any_element()
                }
            };
            div()
                .p_1()
                .rounded(Radius::Block.px())
                .border_1()
                .border_color(colors.border_variant)
                .child(search)
                .child(body)
        });
        let summary = summary(&picker.summary(), cx);
        let seed = picker.offers_seed().then(|| {
            let on = picker.seed();
            div()
                .id(selector::START_SEED)
                .flex()
                .items_center()
                .gap_2()
                .cursor_pointer()
                .typography(TextSize::Ui, cx)
                .text_color(colors.color(Color::Secondary))
                .child(super::cards::checkbox(on, cx).mt_0())
                .child(SEED_LABEL)
                .on_click(cx.listener(move |this, _, _window, cx| {
                    this.model.set_start_seed(!on);
                    cx.notify();
                }))
                .tagged(Tag::new(selector::START_SEED, Role::CheckBox, SEED_LABEL))
        });
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(12.))
            .text_left()
            .child(tabs)
            .children(list)
            .children(summary)
            .children(seed)
            .into_any_element()
    }

    /// Give the search field its tab's placeholder, when the tab changed.
    pub(super) fn sync_start_placeholder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let placeholder = self
            .model
            .start_picker()
            .tab()
            .placeholder()
            .unwrap_or_default();
        if placeholder != self.start_placeholder {
            self.start_placeholder = placeholder;
            self.start_search.update(cx, |input, cx| {
                input.set_placeholder(placeholder, window, cx)
            });
        }
    }

    /// Show the picker's `tab`, with an empty search, and search at once.
    fn select_start_tab(&mut self, tab: StartTab, window: &mut Window, cx: &mut Context<Self>) {
        self.start_search
            .update(cx, |input, cx| input.set_value("", window, cx));
        if let Some((project_id, search)) = self.model.select_start_tab(tab) {
            emit_search(project_id, search, cx);
        }
        cx.notify();
    }

    /// The picker's search field changed: search once typing pauses.
    pub(super) fn start_query_changed(&mut self, cx: &mut Context<Self>) {
        let query = self.start_search.read(cx).value().to_string();
        let generation = self.model.set_start_query(&query);
        self._start_search_timer = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_PAUSE).await;
            let _ = this.update(cx, |this, cx| {
                if let Some((project_id, search)) = this.model.start_search_for(generation) {
                    emit_search(project_id, search, cx);
                    cx.notify();
                }
            });
        });
        cx.notify();
    }
}

fn emit_search(
    project_id: oneiric_protocol::ProjectId,
    search: StartSearch,
    cx: &mut Context<WorkspaceView>,
) {
    cx.emit(WorkspaceEvent::FindStartPoints {
        search: search.id,
        project_id,
        kind: search.kind,
        query: search.query,
    });
}

/// Row `index` of the list.
fn start_row(
    index: usize,
    row: crate::view_model::start_from::StartRow,
    cx: &mut Context<WorkspaceView>,
) -> AnyElement {
    let colors = cx.colors();
    let icon = match row.kind {
        WireStartKind::Branch => Some(GIT_BRANCH_ICON),
        WireStartKind::PullRequest => Some(PULL_REQUEST_ICON),
        WireStartKind::Issue => None,
    };
    let label = row.label.clone();
    div()
        .id(selector::start_point(index))
        .h(ROW_HEIGHT)
        .px(px(10.))
        .flex()
        .items_center()
        .gap(px(10.))
        .rounded(Radius::Control.px())
        .typography(TextSize::Ui, cx)
        .text_color(if row.enabled {
            colors.color(Color::Default)
        } else {
            colors.color(Color::Placeholder)
        })
        .when(row.selected, |item| item.bg(colors.ghost_element_hover))
        .when(row.enabled, |item| {
            item.cursor_pointer()
                .hover(|style| style.bg(colors.ghost_element_hover))
                .on_click(cx.listener(move |this, _, _window, cx| {
                    this.model.select_start(index);
                    cx.notify();
                }))
        })
        .children(icon.map(|path| {
            svg()
                .flex_none()
                .path(path)
                .size(IconSize::Small.px())
                .text_color(colors.color(Color::Muted))
        }))
        .children(row.number.map(|number| {
            div()
                .flex_none()
                .typography(TextSize::CodeSmall, cx)
                .text_color(colors.color(Color::Secondary))
                .child(number)
        }))
        .child(div().flex_1().min_w_0().truncate().child(row.label))
        .child(
            div()
                .flex_none()
                .max_w(px(200.))
                .truncate()
                .typography(TextSize::Meta, cx)
                .text_color(colors.color(Color::Muted))
                .child(row.meta),
        )
        .tagged(Tag::new(
            selector::start_point(index),
            Role::ListBoxOption,
            label,
        ))
        .into_any_element()
}

/// Where the worktree starts and on what branch: two fields side by side
/// for a new branch, one for a branch checked out.
fn summary(summary: &StartSummary, cx: &Context<WorkspaceView>) -> Option<AnyElement> {
    let field = |label: &'static str, value: Option<String>, note: &'static str| {
        let colors = cx.colors();
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(5.))
            .child(
                div()
                    .typography(TextSize::Meta, cx)
                    .text_color(colors.color(Color::Secondary))
                    .child(label),
            )
            .child(
                div()
                    .h(px(30.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded(Radius::Control.px())
                    .bg(colors.element_background)
                    .border_1()
                    .border_color(colors.border_variant)
                    .child(
                        svg()
                            .flex_none()
                            .path(GIT_BRANCH_ICON)
                            .size(IconSize::Small.px())
                            .text_color(colors.color(Color::Muted)),
                    )
                    .child(match value {
                        Some(value) => div()
                            .min_w_0()
                            .truncate()
                            .typography(TextSize::Code, cx)
                            .text_color(colors.color(Color::Default))
                            .child(value),
                        None => div()
                            .typography(TextSize::Ui, cx)
                            .text_color(colors.color(Color::Placeholder))
                            .child("A branch of its own"),
                    }),
            )
            .child(
                div()
                    .typography(TextSize::Meta, cx)
                    .text_color(colors.color(Color::Muted))
                    .child(note),
            )
    };
    let fields = match summary {
        StartSummary::NewBranch {
            from,
            from_note,
            branch,
            branch_note,
        } => vec![
            field("Branch from", Some(from.clone()), from_note),
            field("New branch", branch.clone(), branch_note),
        ],
        StartSummary::CheckOut { branch, note } => {
            vec![field("Checks out", Some(branch.clone()), note)]
        }
        StartSummary::Nothing => return None,
    };
    Some(
        div()
            .flex()
            .gap(px(14.))
            .children(fields)
            .into_any_element(),
    )
}
