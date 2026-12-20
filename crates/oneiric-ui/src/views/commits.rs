//! The review pane's History tab: the commits on the thread's branch that
//! are not on its base (ADR 0018), as the design canvas's GitCommits
//! board draws its Commits tab (which needs a pull request, so it lives
//! here for now): a divider for each local day, then each commit as a row
//! with its maker's mark (Claude's spark, or a person's initial), its
//! subject over who made it, how long ago and its short hash, and the
//! lines it adds and removes, in a virtualized list; or one line saying
//! why there is nothing to list. The board's checks need GitHub: the
//! slot above the line counts is left for them.
//!
//! The view only draws rows; what each says comes from
//! [`crate::view_model::commits`].

use gpui::{
    AnyElement, App, Context, InteractiveElement as _, IntoElement, ParentElement, Pixels, Role,
    StatefulInteractiveElement as _, Styled, div, px, size,
};
use gpui_component::tooltip::Tooltip;
use gpui_component::v_virtual_list;

use super::WorkspaceView;
use crate::components::{AgentMark, EmptyState};
use crate::elements::{Accessible as _, Tag, selector};
use crate::theme::{ActiveColors as _, Color, HEADING_WEIGHT, StyledTypography as _, TextSize};
use crate::view_model::commits::{AuthorMark, CommitLine, CommitRow, CommitsBody};
use crate::view_model::{AgentKind, Tone};

/// A day's divider: 28, its label at the bottom, as the canvas draws it.
const DAY_HEIGHT: Pixels = px(28.);
/// A commit's row: 8 + 20 (subject) + 18 (meta) + 8.
const COMMIT_HEIGHT: Pixels = px(54.);
/// What "N more commits" takes.
const OMITTED_HEIGHT: Pixels = px(28.);
/// A person's round badge.
const AVATAR: Pixels = px(16.);

impl WorkspaceView {
    /// The History tab's body: the commits, or why there are none.
    pub(super) fn render_commits(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let body = match self.model.commits_body() {
            CommitsBody::Empty(message) => EmptyState::new(message).into_any_element(),
            CommitsBody::Commits => self.render_commit_rows(cx),
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(body)
            .into_any_element()
    }

    /// The commits and their days, in a virtualized list.
    fn render_commit_rows(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let sizes = self
            .model
            .commit_rows()
            .iter()
            .map(|row| {
                let height = match row {
                    CommitRow::Day(_) => DAY_HEIGHT,
                    CommitRow::Commit(_) => COMMIT_HEIGHT,
                    CommitRow::Omitted(_) => OMITTED_HEIGHT,
                };
                size(px(0.), height)
            })
            .collect::<Vec<_>>();
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                v_virtual_list(
                    cx.entity(),
                    "commit-rows",
                    std::rc::Rc::new(sizes),
                    move |this, range: std::ops::Range<usize>, _window, cx| {
                        let rows = this.model.commit_rows();
                        range
                            .filter_map(|index| {
                                Some(match rows.get(index)?.clone() {
                                    CommitRow::Day(label) => day(label, cx),
                                    CommitRow::Commit(line) => commit_row(index, line, cx),
                                    CommitRow::Omitted(text) => omitted(text, cx),
                                })
                            })
                            .collect::<Vec<_>>()
                    },
                )
                .flex_1(),
            )
            .tagged(Tag::new(selector::COMMITS, Role::List, "Commits"))
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .into_any_element()
    }
}

/// A day's divider: "Today", muted, at the bottom of its row.
fn day(label: String, cx: &App) -> AnyElement {
    div()
        .h(DAY_HEIGHT)
        .flex()
        .items_end()
        .pl(px(14.))
        .pr_3()
        .pb_1()
        .typography(TextSize::Meta, cx)
        .text_color(cx.colors().color(Color::Placeholder))
        .child(label)
        .into_any_element()
}

/// A commit's row: its maker's mark; its subject over who made it, how
/// long ago and its short hash; the slot for its checks over the lines it
/// adds and removes. Its whole hash and subject in a tooltip.
fn commit_row(index: usize, line: CommitLine, cx: &App) -> AnyElement {
    let colors = cx.colors();
    let mark = match line.mark {
        AuthorMark::Claude => AgentMark::new(AgentKind::ClaudeCode).into_any_element(),
        AuthorMark::Initial(initial) => div()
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
            .into_any_element(),
    };
    let meta = div()
        .flex()
        .items_center()
        .gap_1()
        .whitespace_nowrap()
        .typography(TextSize::Meta, cx)
        .text_color(colors.color(Color::Muted))
        .child(format!("{} · {} ·", line.who, line.age))
        .child(
            div()
                .typography(TextSize::CodeSmall, cx)
                .text_color(colors.color(Color::Placeholder))
                .child(line.short_sha),
        );
    let (added, removed) = line.lines;
    let counts = div()
        .flex()
        .flex_col()
        .items_end()
        .justify_end()
        .h_full()
        .typography(TextSize::Meta, cx)
        .child(
            div()
                .flex()
                .gap_1()
                .child(div().text_color(colors.tone(Tone::Added)).child(added))
                .child(div().text_color(colors.tone(Tone::Deleted)).child(removed)),
        );
    let title = line.title.clone();
    div()
        .id(("commit", index))
        .h(COMMIT_HEIGHT)
        .flex()
        .gap(px(10.))
        .py_2()
        .px(px(14.))
        .border_b_1()
        .border_color(colors.border_variant)
        .hover(|style| style.bg(colors.ghost_element_hover))
        .tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx))
        .child(
            div()
                .flex_none()
                .w(px(16.))
                .h(px(20.))
                .flex()
                .items_center()
                .justify_center()
                .child(mark),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .truncate()
                        .typography(TextSize::Ui, cx)
                        .text_color(colors.text)
                        .child(line.subject.clone()),
                )
                .child(meta),
        )
        .child(div().flex_none().child(counts))
        .tagged(Tag::new(
            selector::commit(index),
            Role::ListItem,
            line.subject,
        ))
        .into_any_element()
}

/// How many commits the daemon left out.
fn omitted(text: String, cx: &App) -> AnyElement {
    div()
        .h(OMITTED_HEIGHT)
        .px(px(14.))
        .flex()
        .items_center()
        .typography(TextSize::Meta, cx)
        .text_color(cx.colors().color(Color::Placeholder))
        .child(text)
        .into_any_element()
}
