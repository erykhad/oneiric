//! The Pull requests panel, as the design canvas's Git & GitHub boards 5
//! and 6 draw it: the selected thread's pull requests under a header that
//! names the panel ("Pull requests · this thread") with a refresh button;
//! the stack as a tree (each pull request indented under the one it
//! builds on, joined by a line, the thread's own selected), then the
//! branch's closed ones, each a two-line row; and one pull request opened
//! from its row, with a back chevron and a link to GitHub: its state,
//! author and branches, its place in the stack, its details (reviewers,
//! assignees, labels, milestone, issues), its description as Markdown,
//! the Merge box with each check and its link, and its activity.
//!
//! Later slices' actions have their places here and no controls yet: the
//! header's "New" (open a pull request), the Merge box's buttons, the
//! description's Edit, and the activity's comment box and review actions.
//!
//! The view only draws rows; what each says comes from
//! [`crate::view_model::pull_request_panel`].

use gpui::{
    AnyElement, App, Context, ElementId, InteractiveElement as _, IntoElement, ParentElement,
    Pixels, Role, StatefulInteractiveElement as _, Styled, div, list, prelude::FluentBuilder as _,
    px, relative, size, svg,
};
use gpui_component::text::TextView;
use gpui_component::{Icon, v_virtual_list};

use super::WorkspaceView;
use crate::components::{Bar, EmptyState, IconButton, Pane};
use crate::elements::{Accessible as _, Tag, selector};
use crate::theme::{
    ActiveColors as _, Color, HEADING_WEIGHT, IconSize, Radius, RowHeight, StyledTypography as _,
    TextSize,
};
use crate::view_model::Tone;
use crate::view_model::pull_request_panel::{
    ActivityDetail, ActivityRow, BACK_LABEL, CheckRow, Chip, ChipKind, ListBody, ListRow, MetaIcon,
    MetaPart, OPEN_ON_GITHUB_LABEL, OverviewHeader, OverviewItem, PULL_REQUESTS_LABEL, PullRow,
    REFRESH_LABEL, THIS_THREAD_LABEL,
};

pub(super) const PULL_REQUEST_ICON: &str = "icons/git-pull-request.svg";
const GIT_BRANCH_ICON: &str = "icons/git-branch.svg";
const CHEVRON_LEFT_ICON: &str = "icons/chevron-left.svg";
const REFRESH_ICON: &str = "icons/refresh-cw.svg";
const EXTERNAL_LINK_ICON: &str = "icons/external-link.svg";
const CHECK_ICON: &str = "icons/check.svg";
const X_ICON: &str = "icons/x.svg";
const SPINNER_ICON: &str = "icons/loader-circle.svg";
const COMMENT_ICON: &str = "icons/message-square.svg";
/// A section's title row: 28 tall, its text at the foot, as board 5's.
const SECTION_HEIGHT: Pixels = px(28.);
/// A pull request's row: 7 + 20 + 18 + 7, as board 5's.
const PULL_ROW_HEIGHT: Pixels = px(52.);
/// How far each level of the stack's tree is indented, and where its
/// line is drawn within that.
const TREE_INDENT: f32 = 18.;
const TREE_LINE: f32 = 7.;
/// A row's left padding at the tree's root.
const ROW_LEFT: f32 = 14.;
/// The detail rows' label column.
const DETAIL_LABEL_WIDTH: Pixels = px(88.);
/// An avatar's side in the overview.
const AVATAR: Pixels = px(18.);

impl WorkspaceView {
    /// The Pull requests panel: the open pull request, or the thread's.
    pub(super) fn render_pull_requests(&mut self, cx: &mut Context<Self>) -> Pane {
        if self.model.pull_request_panel().opened().is_some() {
            return self.render_open_pull_request(cx);
        }
        let refresh = IconButton::new(
            Tag::new(selector::PULL_REQUESTS_REFRESH, Role::Button, REFRESH_LABEL),
            Icon::empty().path(REFRESH_ICON),
        )
        .on_click(cx.listener(|_this, _, _window, cx| {
            cx.emit(super::WorkspaceEvent::RefreshPullRequests);
        }));
        // The board's "New" (open a pull request) goes here, beside
        // refresh, with the slice that opens pull requests.
        let header = Bar::header()
            .title(PULL_REQUESTS_LABEL)
            .meta(THIS_THREAD_LABEL)
            .end(refresh);
        let pane = Pane::new().header(header);
        let titles = self.thread_titles();
        let body = self
            .model
            .pull_request_panel()
            .body(self.model.now_ms(), |id| titles.get(&id).cloned());
        let rows = match body {
            ListBody::Empty(text) => {
                return pane.body(EmptyState::new(text).size(TextSize::Ui));
            }
            ListBody::Rows(rows) => rows,
        };
        let sizes = rows
            .iter()
            .map(|row| match row {
                ListRow::Section { .. } | ListRow::Problem(_) => size(px(0.), SECTION_HEIGHT),
                ListRow::Pull(_) => size(px(0.), PULL_ROW_HEIGHT),
            })
            .collect::<Vec<_>>();
        pane.body(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(div().h(px(6.)).flex_none())
                .child(
                    v_virtual_list(
                        cx.entity(),
                        "pull-request-rows",
                        std::rc::Rc::new(sizes),
                        move |this, range: std::ops::Range<usize>, _window, cx| {
                            let titles = this.thread_titles();
                            let body = this
                                .model
                                .pull_request_panel()
                                .body(this.model.now_ms(), |id| titles.get(&id).cloned());
                            let ListBody::Rows(rows) = body else {
                                return Vec::new();
                            };
                            range
                                .filter_map(|index| {
                                    Some(match rows.get(index)?.clone() {
                                        ListRow::Section { title, note, count } => {
                                            section(title, note.map(str::to_owned), Some(count), cx)
                                        }
                                        ListRow::Pull(pull) => pull_row(pull, cx),
                                        ListRow::Problem(text) => problem(text, cx),
                                    })
                                })
                                .collect::<Vec<_>>()
                        },
                    )
                    .flex_1(),
                )
                .tagged(Tag::new(
                    selector::PULL_REQUESTS,
                    Role::List,
                    PULL_REQUESTS_LABEL,
                ))
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col(),
        )
    }

    /// Every thread's title, by id, for "from “Redis client”".
    fn thread_titles(&self) -> std::collections::HashMap<oneiric_protocol::ThreadId, String> {
        self.model
            .threads()
            .iter()
            .map(|thread| (thread.id, thread.title.clone()))
            .collect()
    }

    /// The open pull request: a back chevron and its title, a link to
    /// GitHub, then its overview in a list whose blocks differ in height.
    fn render_open_pull_request(&mut self, cx: &mut Context<Self>) -> Pane {
        self.sync_pull_request();
        let panel = self.model.pull_request_panel();
        let title = panel.open_title().unwrap_or_default();
        let url = panel.open_url();
        let back = IconButton::new(
            Tag::new(selector::PULL_REQUEST_BACK, Role::Button, BACK_LABEL),
            Icon::empty().path(CHEVRON_LEFT_ICON),
        )
        .on_click(cx.listener(|this, _, _window, cx| {
            this.model.pull_request_panel_mut().back();
            cx.notify();
        }));
        let mut bar = Bar::header().child(
            div()
                .ml(px(-6.))
                .min_w_0()
                .flex()
                .items_center()
                .gap_1()
                .child(back)
                .child(
                    svg()
                        .flex_none()
                        .path(PULL_REQUEST_ICON)
                        .size(IconSize::Small.px())
                        .text_color(cx.colors().color(Color::Muted)),
                )
                .child(div().min_w_0().truncate().child(title)),
        );
        if let Some(url) = url {
            bar = bar.end(
                IconButton::new(
                    Tag::new(
                        selector::PULL_REQUEST_ON_GITHUB,
                        Role::Button,
                        OPEN_ON_GITHUB_LABEL,
                    ),
                    Icon::empty().path(EXTERNAL_LINK_ICON),
                )
                .on_click(move |_, _, cx| cx.open_url(&url)),
            );
        }
        let body = if self.pull_request_rows.is_empty() {
            div().flex_1().into_any_element()
        } else {
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(
                    list(
                        self.pull_request_list.clone(),
                        cx.processor(|this, index: usize, _window, cx| {
                            match this.pull_request_rows.get(index).cloned() {
                                Some(item) => overview_item(item, cx),
                                None => div().into_any_element(),
                            }
                        }),
                    )
                    .flex_1()
                    .min_h_0(),
                )
                .tagged(Tag::new(
                    selector::PULL_REQUEST_OVERVIEW,
                    Role::List,
                    "Pull request",
                ))
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .into_any_element()
        };
        Pane::new()
            .header(bar)
            .body(div().flex_1().min_h_0().flex().flex_col().child(body))
    }

    /// Bring the open pull request's list up to date with its blocks;
    /// another pull request starts at its top.
    fn sync_pull_request(&mut self) {
        let opened = self.model.pull_request_panel().opened();
        let items = self
            .model
            .pull_request_panel()
            .overview(self.model.now_ms());
        if opened != self.pull_request_shown || items.len() != self.pull_request_rows.len() {
            self.pull_request_shown = opened;
            self.pull_request_list.reset(items.len());
        } else if items != self.pull_request_rows {
            // A read every minute: measure again where it stands.
            self.pull_request_list.splice(0..items.len(), items.len());
        }
        self.pull_request_rows = items;
    }
}

/// A section's title, what it says on the right, and its count: "Stack
/// merges bottom-up · 3", as board 5's.
fn section(
    title: &'static str,
    note: Option<String>,
    count: Option<usize>,
    cx: &App,
) -> AnyElement {
    let colors = cx.colors();
    let mut row = div()
        .h(SECTION_HEIGHT)
        .pl(px(ROW_LEFT))
        .pr_3()
        .pb_1()
        .flex()
        .items_end()
        .gap_1p5()
        .typography(TextSize::Meta, cx)
        .text_color(colors.color(Color::Muted))
        .child(div().flex_1().child(title));
    if let Some(note) = note {
        row = row.child(div().text_color(colors.color(Color::Secondary)).child(note));
        if count.is_some() {
            row = row.child(div().text_color(colors.color(Color::Disabled)).child("·"));
        }
    }
    row.children(count.map(|count| div().child(count.to_string())))
        .into_any_element()
}

/// A line saying why what is shown may be out of date.
fn problem(text: String, cx: &App) -> AnyElement {
    let colors = cx.colors();
    div()
        .min_h(SECTION_HEIGHT)
        .pl(px(ROW_LEFT))
        .pr_3()
        .flex()
        .items_center()
        .typography(TextSize::Meta, cx)
        .text_color(colors.tone(Tone::Warning))
        .child(div().min_w_0().truncate().child(text))
        .into_any_element()
}

/// A pull request's row: its state's icon, its title and number over who
/// opened it and how it stands, indented by its depth in the stack with
/// a line to the one it builds on; the thread's own selected.
fn pull_row(pull: PullRow, cx: &mut Context<WorkspaceView>) -> AnyElement {
    let colors = cx.colors();
    let depth = pull.depth as f32;
    let left = ROW_LEFT + TREE_INDENT * depth;
    let line = colors.border_strong;
    // The line to the row it builds on: down from the row above, then
    // across to this row's icon.
    let connector = if pull.depth > 0 {
        let x = ROW_LEFT + TREE_INDENT * (depth - 1.) + TREE_LINE;
        vec![
            div()
                .absolute()
                .left(px(x))
                .top(px(0.))
                .h(relative(0.5))
                .w(px(1.))
                .bg(line),
            div()
                .absolute()
                .left(px(x))
                .top(relative(0.5))
                .w(px(TREE_INDENT - TREE_LINE - 2.))
                .h(px(1.))
                .bg(line),
        ]
    } else {
        Vec::new()
    };
    let number = pull.number;
    let meta = meta_line(pull.meta, cx);
    div()
        .id(ElementId::Name(selector::pull_request(number).into()))
        .relative()
        .h(PULL_ROW_HEIGHT)
        .pl(px(left))
        .pr_3()
        .py(px(7.))
        .flex()
        .gap(px(10.))
        .when(pull.own, |row| row.bg(colors.element_selected))
        .hover(|style| style.bg(colors.ghost_element_hover))
        .cursor_pointer()
        .children(connector)
        .child(
            div()
                .flex_none()
                .w(px(16.))
                .h(px(20.))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    svg()
                        .path(PULL_REQUEST_ICON)
                        .size(IconSize::Small.px())
                        .text_color(colors.tone(pull.tone)),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .typography(TextSize::Ui, cx)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(colors.text)
                                .child(pull.title.clone()),
                        )
                        .child(
                            div()
                                .flex_none()
                                .typography(TextSize::Meta, cx)
                                .text_color(colors.color(Color::Muted))
                                .child(pull.number_label),
                        ),
                )
                .child(meta),
        )
        .on_click(cx.listener(move |this, _, _window, cx| {
            this.model.pull_request_panel_mut().open(number);
            cx.notify();
        }))
        .tagged(Tag::new(
            selector::pull_request(number),
            Role::Button,
            pull.title,
        ))
        .into_any_element()
}

fn meta_icon(icon: MetaIcon) -> &'static str {
    match icon {
        MetaIcon::Check => CHECK_ICON,
        MetaIcon::Cross => X_ICON,
        MetaIcon::Pending => SPINNER_ICON,
        MetaIcon::Comment => COMMENT_ICON,
    }
}

/// A row's second line: its parts, 10 apart, each with its icon and tone.
fn meta_line(parts: Vec<MetaPart>, cx: &App) -> AnyElement {
    let colors = cx.colors();
    let mut line = div()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(10.))
        .overflow_hidden()
        .whitespace_nowrap()
        .typography(TextSize::Meta, cx)
        .text_color(colors.color(Color::Secondary));
    for part in parts {
        let tone = part.tone.map(|tone| colors.tone(tone));
        let mut piece = div().flex_none().flex().items_center().gap_1();
        if let Some(icon) = part.icon {
            piece = piece.child(
                svg()
                    .path(meta_icon(icon))
                    .size(px(11.))
                    .text_color(tone.unwrap_or(colors.color(Color::Secondary))),
            );
        }
        let piece = piece.child(part.text);
        line = line.child(match tone {
            Some(tone) => piece.text_color(tone),
            None => piece,
        });
    }
    line.into_any_element()
}

/// One block of the open pull request, as wide as the panel.
fn overview_item(item: OverviewItem, cx: &mut Context<WorkspaceView>) -> AnyElement {
    div()
        .w_full()
        .flex()
        .flex_col()
        .child(overview_block(item, cx))
        .into_any_element()
}

fn overview_block(item: OverviewItem, cx: &mut Context<WorkspaceView>) -> AnyElement {
    match item {
        OverviewItem::Header(header) => overview_header(header, cx),
        OverviewItem::Section { title, note } => div()
            .pt_2()
            .child(section(title, note, None, cx))
            .into_any_element(),
        OverviewItem::Detail { label, values } => detail(label, values, cx),
        OverviewItem::Markdown { key, text } => markdown(key, text, cx),
        OverviewItem::Note(text) => {
            let colors = cx.colors();
            div()
                .px(px(ROW_LEFT))
                .py_1()
                .typography(TextSize::Meta, cx)
                .text_color(colors.color(Color::Muted))
                .child(text)
                .into_any_element()
        }
        OverviewItem::Check(check) => check_row(check, cx),
        OverviewItem::Merge { tone, text, state } => merge_row(tone, text, state, cx),
        OverviewItem::Activity(row) => activity_row(row, cx),
        OverviewItem::Problem(text) => div().py_1().child(problem(text, cx)).into_any_element(),
    }
}

/// A person's initial in a circle.
fn avatar(initial: String, cx: &App) -> AnyElement {
    let colors = cx.colors();
    div()
        .flex_none()
        .size(AVATAR)
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(colors.avatar_background)
        .text_color(colors.text)
        .typography(TextSize::Hint, cx)
        .font_weight(HEADING_WEIGHT)
        .child(initial)
        .into_any_element()
}

/// The open pull request's head: its state, number, who opened it when
/// and what it changes; its branches; its place in the stack.
fn overview_header(header: OverviewHeader, cx: &App) -> AnyElement {
    let colors = cx.colors();
    let (word, tone) = header.state;
    let state = div()
        .flex_none()
        .h(px(20.))
        .px_2()
        .flex()
        .items_center()
        .gap_1()
        .rounded(Radius::Full.px())
        .bg(colors.tone(tone).opacity(0.18))
        .text_color(colors.tone(tone))
        .typography(TextSize::Meta, cx)
        .child(
            svg()
                .path(PULL_REQUEST_ICON)
                .size(px(12.))
                .text_color(colors.tone(tone)),
        )
        .child(word);
    let first = div()
        .flex()
        .items_center()
        .gap_2()
        .typography(TextSize::Meta, cx)
        .text_color(colors.color(Color::Muted))
        .child(state)
        .child(div().flex_none().child(header.number_label))
        .child(avatar(header.initial, cx))
        .child(div().min_w_0().truncate().child(header.opened))
        .child(div().flex_1())
        .child(
            div()
                .flex_none()
                .text_color(colors.tone(Tone::Added))
                .child(header.additions),
        )
        .child(
            div()
                .flex_none()
                .text_color(colors.tone(Tone::Deleted))
                .child(header.deletions),
        );
    let branches = div()
        .flex()
        .items_center()
        .gap_1p5()
        .typography(TextSize::CodeSmall, cx)
        .text_color(colors.color(Color::Secondary))
        .child(
            svg()
                .flex_none()
                .path(GIT_BRANCH_ICON)
                .size(px(12.))
                .text_color(colors.color(Color::Muted)),
        )
        .child(div().min_w_0().truncate().child(header.branches));
    let stack = header.stack.map(|stack| {
        div()
            .flex()
            .items_center()
            .gap_1p5()
            .typography(TextSize::Meta, cx)
            .text_color(colors.color(Color::Secondary))
            .child(
                div()
                    .flex_none()
                    .text_color(colors.color(Color::Muted))
                    .child("Stack"),
            )
            .child(div().min_w_0().truncate().child(stack))
    });
    div()
        .px(px(ROW_LEFT))
        .pt_3()
        .pb_2()
        .flex()
        .flex_col()
        .gap_1p5()
        .border_b_1()
        .border_color(colors.border)
        .child(
            div()
                .typography(TextSize::Prose, cx)
                .font_weight(HEADING_WEIGHT)
                .text_color(colors.text)
                .child(header.title),
        )
        .child(first)
        .child(branches)
        .children(stack)
        .into_any_element()
}

/// A detail's label and its values, wrapping.
fn detail(label: &'static str, values: Vec<Chip>, cx: &App) -> AnyElement {
    let colors = cx.colors();
    let values = values.into_iter().map(|chip| match chip.kind {
        ChipKind::Person { initial, verdict } => div()
            .flex()
            .items_center()
            .gap_1()
            .child(avatar(initial, cx))
            .child(div().text_color(colors.text).child(chip.text))
            .children(verdict.map(|(tone, word)| div().text_color(colors.tone(tone)).child(word)))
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
        ChipKind::Text(tone) => div()
            .text_color(tone.map_or(colors.color(Color::Secondary), |tone| colors.tone(tone)))
            .child(chip.text)
            .into_any_element(),
    });
    div()
        .px(px(ROW_LEFT))
        .py(px(4.))
        .flex()
        .items_start()
        .gap_2()
        .typography(TextSize::Meta, cx)
        .child(
            div()
                .flex_none()
                .w(DETAIL_LABEL_WIDTH)
                .h(px(20.))
                .flex()
                .items_center()
                .text_color(colors.color(Color::Muted))
                .child(label),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .min_h(px(20.))
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x_3()
                .gap_y_1()
                .children(values),
        )
        .into_any_element()
}

/// Markdown, rendered as the conversation renders a reply.
fn markdown(key: String, text: String, cx: &App) -> AnyElement {
    let colors = cx.colors();
    div()
        .px(px(ROW_LEFT))
        .py_1()
        .typography(TextSize::Prose, cx)
        .text_color(colors.color(Color::Default))
        .child(TextView::markdown(ElementId::Name(key.into()), text))
        .into_any_element()
}

/// A check: its state's icon, its name and group, its state; it opens its
/// details on GitHub.
fn check_row(check: CheckRow, cx: &App) -> AnyElement {
    let colors = cx.colors();
    let tone = colors.tone(check.tone);
    let name = check.name.clone();
    let row = div()
        .id(ElementId::Name(format!("check-{name}").into()))
        .h(RowHeight::List.height())
        .px(px(ROW_LEFT))
        .flex()
        .items_center()
        .gap_2()
        .typography(TextSize::Meta, cx)
        .hover(|style| style.bg(colors.ghost_element_hover))
        .child(
            svg()
                .flex_none()
                .path(meta_icon(check.icon))
                .size(px(12.))
                .text_color(tone),
        )
        .child(div().flex_none().text_color(colors.text).child(check.name))
        .children(check.group.map(|group| {
            div()
                .min_w_0()
                .truncate()
                .text_color(colors.color(Color::Muted))
                .child(group)
        }))
        .child(div().flex_1())
        .child(div().flex_none().text_color(tone).child(check.state));
    match check.url {
        Some(url) => row
            .cursor_pointer()
            .child(
                svg()
                    .flex_none()
                    .path(EXTERNAL_LINK_ICON)
                    .size(px(11.))
                    .text_color(colors.color(Color::Muted)),
            )
            .on_click(move |_, _, cx| cx.open_url(&url))
            .into_any_element(),
        None => row.into_any_element(),
    }
}

/// A line of the Merge box: a dot in its tone, what it says, its state.
fn merge_row(tone: Tone, text: String, state: String, cx: &App) -> AnyElement {
    let colors = cx.colors();
    div()
        .h(RowHeight::List.height())
        .px(px(ROW_LEFT))
        .flex()
        .items_center()
        .gap_2()
        .typography(TextSize::Meta, cx)
        .child(
            div()
                .flex_none()
                .size(px(6.))
                .rounded_full()
                .bg(colors.tone(tone)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(colors.text)
                .child(text),
        )
        .child(
            div()
                .flex_none()
                .text_color(colors.color(Color::Muted))
                .child(state),
        )
        .into_any_element()
}

/// An item of the activity: who, what, when, then its commits or body.
fn activity_row(row: ActivityRow, cx: &App) -> AnyElement {
    let colors = cx.colors();
    let marker = match row.initial {
        Some(initial) => avatar(initial, cx),
        None => div()
            .flex_none()
            .size(AVATAR)
            .flex()
            .items_center()
            .justify_center()
            .child(
                div().size(px(8.)).rounded_full().bg(row
                    .tone
                    .map_or(colors.color(Color::Muted), |tone| colors.tone(tone))),
            )
            .into_any_element(),
    };
    let action_color = row
        .tone
        .map_or(colors.color(Color::Secondary), |tone| colors.tone(tone));
    let headline = div()
        .flex()
        .items_center()
        .gap_1p5()
        .typography(TextSize::Meta, cx)
        .child(marker)
        .child(
            div()
                .flex_none()
                .font_weight(HEADING_WEIGHT)
                .text_color(colors.text)
                .child(row.actor),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(action_color)
                .child(row.action),
        )
        .child(div().flex_1())
        .children(row.age.map(|age| {
            div()
                .flex_none()
                .text_color(colors.color(Color::Muted))
                .child(age)
        }));
    let detail = match row.detail {
        ActivityDetail::None => None,
        ActivityDetail::Commits(commits) => Some(
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .children(commits.into_iter().map(|(oid, headline)| {
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .typography(TextSize::Meta, cx)
                        .child(
                            div()
                                .flex_none()
                                .typography(TextSize::CodeSmall, cx)
                                .text_color(colors.color(Color::Muted))
                                .child(oid),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(colors.color(Color::Secondary))
                                .child(headline),
                        )
                }))
                .into_any_element(),
        ),
        ActivityDetail::Markdown(body) => Some(
            div()
                .px_3()
                .py_2()
                .rounded(Radius::Block.px())
                .border_1()
                .border_color(colors.border_variant)
                .bg(colors.surface_raised)
                .typography(TextSize::Prose, cx)
                .text_color(colors.color(Color::Default))
                .child(TextView::markdown(
                    ElementId::Name(format!("{}-body", row.key).into()),
                    body,
                ))
                .into_any_element(),
        ),
    };
    div()
        .px(px(ROW_LEFT))
        .py(px(6.))
        .flex()
        .flex_col()
        .gap_1p5()
        .child(headline)
        .children(detail.map(|detail| div().pl(AVATAR + px(6.)).child(detail)))
        .into_any_element()
}
