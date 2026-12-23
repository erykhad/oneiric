//! The review pane's History tab (ADR 0019), as Zed's git panel draws its
//! History tab: the commits the thread's `HEAD` reaches in a virtualized
//! list, the local ones under a plain "Local" title and the ones a remote
//! has under "Remote" (no chevron, no count: they do not fold). Each commit
//! is Zed's two-line row: its subject, with an arrow when it is not
//! pushed; under it its maker's mark (Claude's spark, or a person's
//! initial for Zed's avatar), who made it, when and its short
//! hash, muted and split by dots; a click opens its changes in the
//! Changes tab. Or one line saying why there is
//! nothing to list, as Zed's placeholder does.
//!
//! The view only draws rows; what each says comes from
//! [`crate::view_model::commits`].

use gpui::{
    AnyElement, App, Context, InteractiveElement as _, IntoElement, ParentElement, Pixels, Role,
    StatefulInteractiveElement as _, Styled, Window, div, px, size, svg,
};
use gpui_component::tooltip::Tooltip;
use gpui_component::v_virtual_list;

use super::WorkspaceView;
use crate::components::{AgentMark, EmptyState};
use crate::elements::{Accessible as _, Tag, selector};
use crate::preferences::preferences;
use crate::theme::{
    ActiveColors as _, Color, HEADING_WEIGHT, IconSize, StyledTypography as _, TextSize,
};
use crate::view_model::AgentKind;
use crate::view_model::commits::{AuthorMark, CommitLine, CommitRow, CommitsBody};
use crate::view_model::git_panel::GitPanelPreferences;

const ARROW_UP_ICON: &str = "icons/arrow-up.svg";
/// A group's header: Zed's list header height.
const GROUP_HEIGHT: Pixels = px(28.);
/// A commit's row, as Zed's: 4 + 20 (subject) + 2 + 18 (who, when,
/// hash) + 4.
const COMMIT_HEIGHT: Pixels = px(48.);
/// What "Showing 500 commits" takes.
const MORE_HEIGHT: Pixels = px(28.);
/// The maker's mark: Zed's commit avatar, 14px.
const AVATAR: Pixels = px(14.);
/// Zed's "unpushed" badge: a 16px square.
const UNPUSHED_BADGE: Pixels = px(16.);
/// A row's insets: where a sidebar thread row's mark starts, and its
/// right inset.
const ROW_LEFT: Pixels = px(12.);
const ROW_RIGHT: Pixels = px(10.);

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

    /// The commits under their groups' headers, in a virtualized list.
    fn render_commit_rows(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let git_panel: GitPanelPreferences = preferences(cx);
        // Built once a render, for the sizes and the rows drawn.
        let rows = std::rc::Rc::new(self.model.commit_rows(git_panel.date_format));
        let sizes = rows
            .iter()
            .map(|row| {
                let height = match row {
                    CommitRow::Group(_) => GROUP_HEIGHT,
                    CommitRow::Commit(_) => COMMIT_HEIGHT,
                    CommitRow::More(_) => MORE_HEIGHT,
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
                    move |_, range: std::ops::Range<usize>, _window, cx| {
                        range
                            .filter_map(|index| {
                                Some(match rows.get(index)?.clone() {
                                    CommitRow::Group(title) => group(title, cx),
                                    CommitRow::Commit(line) => commit_row(index, line, cx),
                                    CommitRow::More(text) => more(text, cx),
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

    /// Open commit `short_sha`'s changes in the Changes tab, asking the
    /// daemon for them unless they are already shown.
    fn open_commit(&mut self, short_sha: &str, cx: &mut Context<Self>) {
        if let Some(request) = self.model.open_commit(short_sha) {
            self.request_changes(request, cx);
        }
        cx.notify();
    }
}

/// A commit's row, as Zed's History tab draws it: its subject and, when
/// it is not pushed, an arrow; under them its maker's mark, who, when and
/// its short hash. Its subject, date and hash in a tooltip; a click
/// opens its changes in the Changes tab, as Zed's opens its diff.
fn commit_row(index: usize, line: CommitLine, cx: &mut Context<WorkspaceView>) -> AnyElement {
    let sha = line.short_sha.clone();
    let open = cx.listener(move |this, _, _: &mut Window, cx| this.open_commit(&sha, cx));
    let colors = cx.colors();
    let muted = colors.color(Color::Muted);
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
            .text_size(px(9.))
            .line_height(AVATAR)
            .font_weight(HEADING_WEIGHT)
            .child(initial)
            .into_any_element(),
    };
    let dot = || div().flex_none().opacity(0.5).child("•");
    let unpushed = line.unpushed.then(|| {
        div()
            .flex_none()
            .size(UNPUSHED_BADGE)
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .border_1()
            .border_color(colors.border)
            .bg(colors.element_background)
            .child(
                svg()
                    .path(ARROW_UP_ICON)
                    .size(IconSize::XSmall.px())
                    .text_color(colors.text),
            )
    });
    let subject = div()
        .w_full()
        .min_w_0()
        .flex()
        .items_center()
        .gap_1()
        .child(
            div()
                .min_w_0()
                .truncate()
                .typography(TextSize::Ui, cx)
                .text_color(colors.text)
                .child(line.subject.clone()),
        )
        .children(unpushed);
    let meta = div()
        .w_full()
        .min_w_0()
        .flex()
        .items_center()
        .gap_1p5()
        .typography(TextSize::Meta, cx)
        .text_color(muted)
        .child(div().flex_none().size(AVATAR).flex().child(mark))
        .child(div().min_w_0().truncate().child(line.who.clone()))
        .child(dot())
        .child(div().flex_none().child(line.date.clone()))
        .child(dot())
        .child(div().flex_none().child(line.short_sha.clone()));
    let title = line.subject.clone();
    let details = [line.made_at.clone(), line.detail.clone()];
    div()
        .id(("commit", index))
        .h(COMMIT_HEIGHT)
        .w_full()
        .py_1()
        .pl(ROW_LEFT)
        .pr(ROW_RIGHT)
        .flex()
        .flex_col()
        .gap_0p5()
        .cursor_pointer()
        .hover(|style| style.bg(colors.element_hover))
        .on_click(open)
        .tooltip(move |window, cx| {
            let (title, details) = (title.clone(), details.clone());
            Tooltip::element(move |_, cx| commit_tooltip(&title, &details, cx)).build(window, cx)
        })
        .child(subject)
        .child(meta)
        .tagged(Tag::new(
            selector::commit(index),
            Role::ListItem,
            line.subject,
        ))
        .into_any_element()
}

/// A commit's tooltip, as Zed's with its meta line: the subject, then
/// when it was made and its hash (and whether it is pushed), muted.
fn commit_tooltip(title: &str, details: &[String; 2], cx: &App) -> gpui::Div {
    let colors = cx.colors();
    div()
        .flex()
        .flex_col()
        .gap_1()
        .py_1()
        .child(
            div()
                .typography(TextSize::Ui, cx)
                .text_color(colors.text)
                .child(title.to_owned()),
        )
        .children(details.iter().map(|detail| {
            div()
                .typography(TextSize::Meta, cx)
                .text_color(colors.color(Color::Muted))
                .child(detail.clone())
        }))
}

/// A group's title, muted: "Local", "Remote".
fn group(title: &'static str, cx: &App) -> AnyElement {
    div()
        .h(GROUP_HEIGHT)
        .pl(ROW_LEFT)
        .pr(ROW_RIGHT)
        .flex()
        .items_end()
        .pb_1()
        .typography(TextSize::Meta, cx)
        .text_color(cx.colors().color(Color::Muted))
        .child(title)
        .into_any_element()
}

/// That the history goes on past what the daemon sent.
fn more(text: String, cx: &App) -> AnyElement {
    div()
        .h(MORE_HEIGHT)
        .pl(ROW_LEFT)
        .pr(ROW_RIGHT)
        .flex()
        .items_center()
        .typography(TextSize::Meta, cx)
        .text_color(cx.colors().color(Color::Placeholder))
        .child(text)
        .into_any_element()
}
