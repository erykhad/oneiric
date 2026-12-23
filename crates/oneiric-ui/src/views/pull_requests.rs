//! The Pull requests panel, as the design canvas's Git & GitHub boards 5
//! and 6 draw it: the selected thread's pull requests under a header that
//! names the panel ("Pull requests this thread"), each a two-line row
//! under its state's title (Open, Closed, Merged), the one checked out
//! selected; and one pull request opened from its row, under a back
//! chevron and its title: its state, number (a link to GitHub), author and
//! branches, its stack, and its tabs. Conversation has its details
//! ([`details`]: reviewers, assignees, labels, milestone, issue), its
//! description as Markdown, what a merge waits for and its activity with
//! the review threads ([`threads`]); at its foot, always in sight, a
//! comment box and the merge bar ("Merge when ready" and the merge
//! button). Commits lists its commits; Changes its diffs, to comment on and
//! review ([`changes`]). What can be edited is edited in place
//! ([`editor`]). Both headers end as the review's does, with the
//! full-screen button and "More".
//!
//! Left out until something is behind them: the header's "New", and
//! drafting or fixing with Claude.
//!
//! The view only draws rows; what each says comes from
//! [`crate::view_model::pull_request_panel`].

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnyElement, App, AppContext as _, Context, ElementId, Entity, HighlightStyle,
    InteractiveElement as _, IntoElement, ListOffset, MouseButton, MouseUpEvent, ParentElement,
    Pixels, Role, StatefulInteractiveElement as _, Styled, StyledText, Subscription, Window, div,
    list, px, rems, size, svg,
};
use gpui_component::input::{InputEvent, Textarea, TextareaState};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::spinner::Spinner;
use gpui_component::switch::Switch;
use gpui_component::text::{TextView, TextViewStyle};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Disableable as _, Icon, Sizable as _, v_virtual_list};

use super::{WorkspaceEvent, WorkspaceView};
use crate::components::{
    ActionButton, Bar, EmptyState, IconButton, MenuTrigger, Pane, SplitButton, TriggerFace,
};
use crate::elements::{Accessible as _, Tag, selector};
use crate::theme::{
    ActiveColors as _, Color, ControlSize, HEADING_WEIGHT, IconSize, Radius, RowHeight,
    StyledTypography as _, TextSize,
};
use crate::view_model::Tone;
use crate::view_model::pull_request_panel::editing::EditTarget;
use crate::view_model::pull_request_panel::{
    ActivityMark, ActivityRow, BACK_LABEL, CHECKED_OUT_LABEL, CLOSE_LABEL,
    CLOSE_WITH_COMMENT_LABEL, COMMENT_LABEL, COMMENT_PLACEHOLDER, CheckRow, CommentBar, CommitRow,
    ListBody, ListRow, MERGE_WHEN_READY_LABEL, METHOD_LABEL, MergeBar, MergeRow, MergeRowClick,
    MetaIcon, MetaPart, OPEN_ON_GITHUB_LABEL, OverviewHeader, OverviewItem, PULL_REQUESTS_LABEL,
    PullRequestRequest, PullRow, REFRESH_LABEL, THIS_THREAD_LABEL,
};

mod changes;
mod details;
mod editor;
mod threads;

pub(super) use self::editor::InlineEditor;

pub(super) const PULL_REQUEST_ICON: &str = "icons/git-pull-request.svg";
const GIT_BRANCH_ICON: &str = "icons/git-branch.svg";
const STACK_ICON: &str = "icons/git-merge.svg";
const CHEVRON_LEFT_ICON: &str = "icons/chevron-left.svg";
const REFRESH_ICON: &str = "icons/refresh-cw.svg";
const EXTERNAL_LINK_ICON: &str = "icons/external-link.svg";
const CHECK_ICON: &str = "icons/check.svg";
const X_ICON: &str = "icons/x.svg";
const SPINNER_ICON: &str = "icons/loader-circle.svg";
const COMMENT_ICON: &str = "icons/message-square.svg";
const MAXIMIZE_ICON: &str = "icons/maximize-2.svg";
const MINIMIZE_ICON: &str = "icons/minimize-2.svg";
const REFRESHING_LABEL: &str = "Reading it again";
const COMMENT_MENU_LABEL: &str = "More comment actions";
const MERGE_MENU_LABEL: &str = "Merge method";
const EXPAND_LABEL: &str = "Expand comment editor";
const COLLAPSE_LABEL: &str = "Collapse comment editor";
/// A state's title in the list: 28 tall, its text at the foot (board 5).
const LIST_SECTION_HEIGHT: Pixels = px(28.);
/// A section's title in the overview: 34 tall (board 6).
const SECTION_HEIGHT: Pixels = px(34.);
/// A pull request's row: 7 + 20 + 18 + 7, as board 5's.
const PULL_ROW_HEIGHT: Pixels = px(52.);
/// Both boards' left inset, and a row's right one.
const LEFT: Pixels = px(14.);
const RIGHT: Pixels = px(12.);
/// A line of the Merge section, and its icon's column.
const MERGE_ROW_HEIGHT: Pixels = px(28.);
const MERGE_MARK_WIDTH: Pixels = px(14.);
/// An avatar's side, and its initial's size.
const AVATAR: Pixels = px(16.);
const AVATAR_TEXT: Pixels = px(9.);
/// The comment editor: two lines and its padding, or expanded.
const COMMENT_HEIGHT: Pixels = px(48.);
const COMMENT_HEIGHT_EXPANDED: Pixels = px(220.);

/// The comment box's field. Whose comment it holds is the model's to say
/// ([`crate::view_model::pull_request_panel::PullRequestPanel::follow_box`]).
pub(super) struct CommentBox {
    input: Entity<TextareaState>,
    expanded: bool,
    _changed: Subscription,
}

impl CommentBox {
    pub(super) fn new(window: &mut Window, cx: &mut Context<WorkspaceView>) -> Self {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(2)
                .placeholder(COMMENT_PLACEHOLDER)
        });
        // The Comment button is dimmed while it is blank.
        let changed = cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                cx.notify();
            }
        });
        Self {
            input,
            expanded: false,
            _changed: changed,
        }
    }

    pub(super) fn text(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    fn set_text(&self, text: &str, window: &mut Window, cx: &mut App) {
        put(&self.input, text, window, cx);
    }
}

/// Put `text` in `field`, the cursor after it: what is there is there to be
/// added to.
fn put(field: &Entity<TextareaState>, text: &str, window: &mut Window, cx: &mut App) {
    field.update(cx, |field, cx| {
        field.set_value(text, window, cx);
        field.set_selected_range(text.len()..text.len(), cx);
    });
}

impl WorkspaceView {
    /// The Pull requests panel: the open pull request, or the thread's.
    pub(super) fn render_pull_requests(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Pane {
        self.follow_comment_box(window, cx);
        self.follow_inline_editor(window, cx);
        if self.model.pull_request_panel().opened().is_some() {
            return self.render_open_pull_request(cx);
        }
        let refresh = self.refresh_button(selector::PULL_REQUESTS_REFRESH, cx);
        let (full_screen, more) = self.panel_buttons(cx);
        // Board 5's "New" goes after refresh, with the slice that opens
        // pull requests.
        let header = Bar::header()
            .title(PULL_REQUESTS_LABEL)
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .typography(TextSize::Meta, cx)
                    .text_color(cx.colors().color(Color::Placeholder))
                    .child(THIS_THREAD_LABEL),
            )
            .end(refresh)
            .end(full_screen)
            .end(more);
        let pane = Pane::new().header(header);
        let rows = match self.model.pull_request_panel().body(self.model.now_ms()) {
            ListBody::Empty(text) => {
                return pane.body(EmptyState::new(text).size(TextSize::Ui));
            }
            // Built once a render, for the sizes and the rows drawn.
            ListBody::Rows(rows) => std::rc::Rc::new(rows),
        };
        let sizes = rows
            .iter()
            .map(|row| match row {
                ListRow::Section { .. } | ListRow::Problem(_) => size(px(0.), LIST_SECTION_HEIGHT),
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
                        move |_this, range: std::ops::Range<usize>, _window, cx| {
                            range
                                .filter_map(|index| {
                                    Some(match rows.get(index)?.clone() {
                                        ListRow::Section { title, count } => {
                                            list_section(title, count, cx)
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

    /// The headers' refresh button, turning until what is shown was read
    /// again.
    fn refresh_button(&self, selector: &'static str, cx: &mut Context<Self>) -> AnyElement {
        if self.model.pull_request_panel().is_refreshing() {
            return div()
                .flex_none()
                .size(ControlSize::Small.height())
                .flex()
                .items_center()
                .justify_center()
                .child(
                    Spinner::new()
                        .icon(Icon::empty().path(REFRESH_ICON))
                        .with_size(gpui_component::Size::Size(IconSize::Small.px()))
                        .color(cx.colors().color(Color::Muted)),
                )
                .tagged(Tag::new(selector, Role::Button, REFRESHING_LABEL))
                .into_any_element();
        }
        IconButton::new(
            Tag::new(selector, Role::Button, REFRESH_LABEL),
            Icon::empty().path(REFRESH_ICON),
        )
        .on_click(cx.listener(|this, _, _window, cx| {
            this.model.pull_request_panel_mut().refresh();
            cx.emit(WorkspaceEvent::RefreshPullRequests);
            cx.notify();
        }))
        .into_any_element()
    }

    /// The open pull request: a back chevron and its title, its overview in
    /// a list whose blocks differ in height, then the comment box and the
    /// merge bar, which stay in sight.
    fn render_open_pull_request(&mut self, cx: &mut Context<Self>) -> Pane {
        self.sync_pull_request();
        let title = self
            .model
            .pull_request_panel()
            .open_title()
            .unwrap_or_default();
        let back = IconButton::new(
            Tag::new(selector::PULL_REQUEST_BACK, Role::Button, BACK_LABEL),
            Icon::empty().path(CHEVRON_LEFT_ICON),
        )
        .on_click(cx.listener(|this, _, _window, cx| {
            this.model.pull_request_panel_mut().back();
            cx.notify();
        }));
        let refresh = self.refresh_button(selector::PULL_REQUEST_REFRESH, cx);
        let (full_screen, more) = self.panel_buttons(cx);
        let bar = Bar::header()
            .child(
                div()
                    .ml(px(-6.))
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(back)
                    .child(div().min_w_0().truncate().child(title)),
            )
            .end(refresh)
            .end(full_screen)
            .end(more);
        let release = cx.listener(|this: &mut Self, _: &MouseUpEvent, _window, cx| {
            if this.model.pull_request_panel().is_dragging() {
                this.model.pull_request_panel_mut().release_lines();
                cx.notify();
            }
        });
        let released_outside = cx.listener(|this: &mut Self, _: &MouseUpEvent, _window, cx| {
            if this.model.pull_request_panel().is_dragging() {
                this.model.pull_request_panel_mut().release_lines();
                cx.notify();
            }
        });
        let overview = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .on_mouse_up(MouseButton::Left, release)
            .on_mouse_up_out(MouseButton::Left, released_outside)
            .child(
                list(
                    self.pull_request_list.clone(),
                    cx.processor(|this, index: usize, _window, cx| {
                        match this.pull_request_rows.get(index).cloned() {
                            Some(item) => this.overview_item(item, cx),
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
            .flex_col();
        let panel = self.model.pull_request_panel();
        let (comment, merge, review) = (panel.comment_bar(), panel.merge_bar(), panel.review_bar());
        let problem = panel.action_problem().map(|text| {
            let colors = cx.colors();
            div()
                .flex_none()
                .px(LEFT)
                .py_1p5()
                .border_t_1()
                .border_color(colors.border)
                .typography(TextSize::Meta, cx)
                .text_color(colors.tone(Tone::Error))
                .line_clamp(4)
                .child(text.to_owned())
        });
        Pane::new().header(bar).body(overview).footer(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .children(problem)
                .children(comment.map(|bar| self.render_comment_box(bar, cx)))
                .children(merge.map(|bar| self.render_merge_bar(bar, cx)))
                .children(review.map(|bar| self.render_review_bar(bar, cx))),
        )
    }

    /// Bring the open pull request's list up to date with its blocks;
    /// another pull request, or another of its tabs, starts at its top. A
    /// diff may be thousands of rows, so they are laid out only when they
    /// may have changed.
    fn sync_pull_request(&mut self) {
        let drawn = (self.model.pull_request_revision(), self.model.now_ms());
        if self.pull_request_drawn == Some(drawn) {
            return;
        }
        self.pull_request_drawn = Some(drawn);
        let panel = self.model.pull_request_panel();
        let shown = panel.opened().map(|number| (number, panel.tab()));
        let items = panel.overview(self.model.now_ms());
        // One that was not read yet starts at its top too: a splice into an
        // empty list would leave it scrolled past everything that came.
        if shown != self.pull_request_shown || self.pull_request_rows.is_empty() {
            self.pull_request_shown = shown;
            self.pull_request_list.reset(items.len());
        } else if items != self.pull_request_rows {
            // A read, or a fold: only what differs is measured again, so
            // the list stays where it is scrolled.
            let old = &self.pull_request_rows;
            let start = old.iter().zip(&items).take_while(|(a, b)| a == b).count();
            let end = old[start..]
                .iter()
                .rev()
                .zip(items[start..].iter().rev())
                .take_while(|(a, b)| a == b)
                .count();
            self.pull_request_list
                .splice(start..old.len() - end, items.len() - end - start);
        }
        if let Some(at) = self.model.pull_request_boxes().take_reveal(&items) {
            // With the line it is on.
            self.pull_request_list.scroll_to(ListOffset {
                item_ix: at.saturating_sub(3),
                offset_in_item: px(0.),
            });
        }
        self.pull_request_rows = items;
    }

    /// Bring block `index` of the open pull request to the top, or as far
    /// up as what is under it allows.
    pub fn scroll_pull_request_to(&mut self, index: usize, cx: &mut Context<Self>) {
        // One not drawn yet would start at its top.
        self.sync_pull_request();
        self.pull_request_list.scroll_to(ListOffset {
            item_ix: index,
            offset_in_item: px(0.),
        });
        cx.notify();
    }

    /// Keep the comment box on the pull request open.
    fn follow_comment_box(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.pull_request_comment.text(cx);
        if let Some(text) = self.model.pull_request_boxes().follow_box(&text) {
            self.pull_request_comment.set_text(&text, window, cx);
            self.pull_request_comment.expanded = false;
        }
    }

    /// Ask the daemon for what the panel says to, if anything.
    fn act_on_pull_request(&mut self, request: Option<PullRequestRequest>, cx: &mut Context<Self>) {
        if let Some(request) = request {
            cx.emit(WorkspaceEvent::ActOnPullRequest(request));
        }
        cx.notify();
    }

    /// Board 6's comment box, built as the commit box is: the field with
    /// the expand button beside it, then the Comment split button.
    fn render_comment_box(&self, bar: CommentBar, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.colors().clone();
        let expanded = self.pull_request_comment.expanded;
        let blank = self.pull_request_comment.text(cx).trim().is_empty();
        let field = div()
            .size_full()
            .child(
                Textarea::new(&self.pull_request_comment.input)
                    .appearance(false)
                    .small()
                    .h_full()
                    .typography(TextSize::Ui, cx),
            )
            .tagged(Tag::new(
                selector::PULL_REQUEST_COMMENT_INPUT,
                Role::TextInput,
                COMMENT_PLACEHOLDER,
            ))
            // The tag's wrapper is what the row lays out.
            .flex_1()
            .min_w_0()
            .h_full();
        let expand = IconButton::new(
            Tag::new(
                selector::PULL_REQUEST_COMMENT_EXPAND,
                Role::Button,
                if expanded {
                    COLLAPSE_LABEL
                } else {
                    EXPAND_LABEL
                },
            ),
            Icon::empty().path(if expanded {
                MINIMIZE_ICON
            } else {
                MAXIMIZE_ICON
            }),
        )
        .on_click(cx.listener(|this, _, _window, cx| {
            this.pull_request_comment.expanded = !this.pull_request_comment.expanded;
            cx.notify();
        }));
        let view = cx.entity().downgrade();
        let close_label = if blank {
            CLOSE_LABEL
        } else {
            CLOSE_WITH_COMMENT_LABEL
        };
        let (can_comment, can_close) = (bar.free && !blank, bar.free && bar.can_close);
        let menu = MenuTrigger::new(
            Tag::new(
                selector::PULL_REQUEST_COMMENT_MENU,
                Role::Button,
                COMMENT_MENU_LABEL,
            ),
            TriggerFace::SplitEnd,
        )
        .dropdown_menu_with_anchor(Anchor::BottomRight, move |menu, _, _| {
            let (comment, close) = (view.clone(), view.clone());
            menu.item(
                PopupMenuItem::new(COMMENT_LABEL)
                    .disabled(!can_comment)
                    .on_click(move |_, _, cx| {
                        let _ = comment.update(cx, |this, cx| this.comment_on_pull_request(cx));
                    }),
            )
            .item(
                PopupMenuItem::new(close_label)
                    .disabled(!can_close)
                    .on_click(move |_, _, cx| {
                        let _ = close.update(cx, |this, cx| {
                            let text = this.pull_request_comment.text(cx);
                            let request = this.model.pull_request_panel_mut().close(&text);
                            this.act_on_pull_request(request, cx);
                        });
                    }),
            )
        });
        let comment = SplitButton::new(
            Tag::new(selector::PULL_REQUEST_COMMENT, Role::Button, bar.label),
            menu,
        )
        .disabled(!can_comment)
        .on_click(cx.listener(|this, _, _window, cx| this.comment_on_pull_request(cx)));
        div()
            .flex_none()
            .flex()
            .flex_col()
            // Its own surface sets it off: no line over it, as on the board.
            .bg(colors.surface_raised)
            .child(
                div()
                    .flex()
                    .items_start()
                    .pt_1p5()
                    .pl_1()
                    .pr_1p5()
                    .h(if expanded {
                        COMMENT_HEIGHT_EXPANDED
                    } else {
                        COMMENT_HEIGHT
                    })
                    .child(field)
                    .child(div().flex_none().child(expand)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .pt_1()
                    .px_2()
                    .pb_2()
                    .child(comment),
            )
            .into_any_element()
    }

    /// Answer a comment that has no thread: quote it in the comment box.
    fn quote_in_comment(&mut self, body: &str, window: &mut Window, cx: &mut Context<Self>) {
        let held = self.pull_request_comment.text(cx);
        let text = self.model.pull_request_panel().quote(body, &held);
        self.pull_request_comment.set_text(&text, window, cx);
        self.pull_request_comment.expanded = true;
        self.pull_request_comment
            .input
            .update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    fn comment_on_pull_request(&mut self, cx: &mut Context<Self>) {
        let text = self.pull_request_comment.text(cx);
        let request = self.model.pull_request_panel_mut().comment(&text);
        self.act_on_pull_request(request, cx);
    }

    fn merge_pull_request(&mut self, anyway: bool, cx: &mut Context<Self>) {
        let request = self.model.pull_request_panel_mut().merge(anyway);
        self.act_on_pull_request(request, cx);
    }

    /// Board 6's merge bar: "Merge when ready" and the merge button, whose
    /// menu picks the method, and merges one that should wait anyway.
    fn render_merge_bar(&self, bar: MergeBar, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.colors().clone();
        let mut switch = Switch::new("pull-request-merge-when-ready")
            .small()
            .checked(bar.when_ready)
            .disabled(bar.when_ready_locked.is_some())
            .on_click(cx.listener(|this, on: &bool, _window, cx| {
                let request = this
                    .model
                    .pull_request_panel_mut()
                    .set_merge_when_ready(*on);
                this.act_on_pull_request(request, cx);
            }));
        if let Some(why) = bar.when_ready_locked {
            switch = switch.tooltip(why);
        }
        let when_ready = div()
            .flex()
            .items_center()
            .gap_2()
            .typography(TextSize::Meta, cx)
            .text_color(colors.color(Color::Secondary))
            .child(switch.tagged_switch())
            .child(div().min_w_0().truncate().child(MERGE_WHEN_READY_LABEL));
        let view = cx.entity().downgrade();
        let (methods, anyway) = (bar.methods.clone(), bar.anyway.clone());
        let menu = MenuTrigger::new(
            Tag::new(
                selector::PULL_REQUEST_MERGE_MENU,
                Role::Button,
                MERGE_MENU_LABEL,
            ),
            TriggerFace::FilledEnd,
        )
        .dropdown_menu_with_anchor(Anchor::BottomRight, move |mut menu, _, _| {
            if let Some(label) = anyway.clone() {
                let view = view.clone();
                menu = menu
                    .item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                        let _ = view.update(cx, |this, cx| this.merge_pull_request(true, cx));
                    }))
                    .separator();
            }
            menu = menu.label(METHOD_LABEL);
            for (method, label, picked) in methods.clone() {
                let view = view.clone();
                menu = menu.item(PopupMenuItem::new(label).checked(picked).on_click(
                    move |_, _, cx| {
                        let _ = view.update(cx, |this, cx| {
                            this.model.pull_request_panel_mut().choose_method(method);
                            cx.notify();
                        });
                    },
                ));
            }
            menu
        });
        let mut merge = SplitButton::new(
            Tag::new(selector::PULL_REQUEST_MERGE, Role::Button, bar.label),
            menu,
        )
        .fill(Tone::Success)
        .disabled(bar.blocked.is_some())
        .on_click(cx.listener(|this, _, _window, cx| this.merge_pull_request(false, cx)));
        if let Some(why) = bar.blocked {
            merge = merge.tooltip(why);
        }
        div()
            .flex_none()
            .px_3()
            .py_2p5()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .border_t_1()
            .border_color(colors.border)
            .child(when_ready.min_w_0())
            .child(merge)
            .into_any_element()
    }
}

/// The "Merge when ready" switch, named for the accessibility tree.
trait TaggedSwitch {
    fn tagged_switch(self) -> AnyElement;
}

impl TaggedSwitch for Switch {
    fn tagged_switch(self) -> AnyElement {
        div()
            .flex_none()
            .child(self)
            .tagged(Tag::new(
                selector::PULL_REQUEST_MERGE_WHEN_READY,
                Role::Switch,
                MERGE_WHEN_READY_LABEL,
            ))
            .flex_none()
            .into_any_element()
    }
}

/// A state's title and how many pull requests are in it: "Open 2".
fn list_section(title: &'static str, count: usize, cx: &App) -> AnyElement {
    div()
        .w_full()
        .h(LIST_SECTION_HEIGHT)
        .pl(LEFT)
        .pr(RIGHT)
        .pb_1()
        .flex()
        .items_end()
        .gap_1p5()
        .typography(TextSize::Meta, cx)
        .text_color(cx.colors().color(Color::Placeholder))
        .child(div().flex_1().child(title))
        .child(count.to_string())
        .into_any_element()
}

/// A line saying why what is shown may be out of date.
fn problem(text: String, cx: &App) -> AnyElement {
    div()
        .w_full()
        .min_h(LIST_SECTION_HEIGHT)
        .pl(LEFT)
        .pr(RIGHT)
        .flex()
        .items_center()
        .typography(TextSize::Meta, cx)
        .text_color(cx.colors().tone(Tone::Warning))
        .child(div().min_w_0().truncate().child(text))
        .into_any_element()
}

/// A pull request's row: its state's icon, its title and number over who
/// opened it and how it stands; the one checked out selected.
fn pull_row(pull: PullRow, cx: &mut Context<WorkspaceView>) -> AnyElement {
    let colors = cx.colors();
    let number = pull.number;
    let checked_out = pull.checked_out.then(|| {
        div()
            .flex_none()
            .typography(TextSize::Hint, cx)
            .text_color(colors.tone(Tone::Accent))
            .child(CHECKED_OUT_LABEL)
    });
    let meta = div()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(10.))
        .overflow_hidden()
        .whitespace_nowrap()
        .typography(TextSize::Meta, cx)
        .text_color(colors.color(Color::Muted))
        .children(pull.meta.into_iter().map(|part| meta_part(part, cx)))
        .children(checked_out);
    div()
        .id(ElementId::Name(selector::pull_request(number).into()))
        .h(PULL_ROW_HEIGHT)
        .pl(LEFT)
        .pr(RIGHT)
        .py(px(7.))
        .flex()
        .gap(px(10.))
        .when(pull.checked_out, |row| row.bg(colors.element_selected))
        .hover(|style| style.bg(colors.ghost_element_hover))
        .cursor_pointer()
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
                        .text_color(
                            // A draft is grey, as the canvas draws it.
                            pull.tone
                                .map_or(colors.color(Color::Disabled), |tone| colors.tone(tone)),
                        ),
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
                                .text_color(colors.color(Color::Placeholder))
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

fn icon_path(icon: MetaIcon) -> &'static str {
    match icon {
        MetaIcon::Check => CHECK_ICON,
        MetaIcon::Cross => X_ICON,
        MetaIcon::Pending => SPINNER_ICON,
        MetaIcon::Comment => COMMENT_ICON,
        MetaIcon::Stack => STACK_ICON,
    }
}

/// A part of a row's second line: its icon and text, each in its tone.
fn meta_part(part: MetaPart, cx: &App) -> AnyElement {
    let colors = cx.colors();
    let quiet = colors.color(Color::Muted);
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap_1()
        .text_color(part.tone.map_or(quiet, |tone| colors.tone(tone)))
        .children(part.icon.map(|(icon, tone)| {
            svg()
                .path(icon_path(icon))
                .size(px(11.))
                .text_color(tone.map_or(quiet, |tone| colors.tone(tone)))
        }))
        .child(part.text)
        .into_any_element()
}

impl WorkspaceView {
    /// One block of the open pull request, as wide as the panel.
    fn overview_item(&self, item: OverviewItem, cx: &mut Context<Self>) -> AnyElement {
        let block = match item {
            OverviewItem::Header(header) => overview_header(header, cx),
            OverviewItem::Section { title, line, edit } => section(title, line, edit, cx),
            OverviewItem::Detail {
                field,
                label,
                values,
                edit,
                locked,
            } => self.render_detail(field, label, values, edit.map(|edit| (edit, locked)), cx),
            OverviewItem::Markdown { key, text } => div()
                .px(LEFT)
                .pt(px(2.))
                .pb_3()
                .child(markdown(key, text, cx))
                .into_any_element(),
            OverviewItem::Note(text) => div()
                .px(LEFT)
                .pt(px(2.))
                .pb_3()
                .typography(TextSize::Meta, cx)
                .text_color(cx.colors().color(Color::Muted))
                .child(text)
                .into_any_element(),
            OverviewItem::Merge(row) => merge_row(row, cx),
            OverviewItem::Check(check) => check_row(check, cx),
            OverviewItem::Activity(row) => activity_row(row, cx),
            OverviewItem::Thread(card) => self.render_thread(card, cx),
            OverviewItem::Editor(editor) => {
                let lines = matches!(editor.target, EditTarget::Lines(_));
                div()
                    .map(|space| {
                        if lines {
                            space
                                .pl(threads::DIFF_LEFT)
                                .pr(threads::DIFF_RIGHT)
                                .py(px(2.))
                        } else {
                            space.px(LEFT).pt(px(2.)).pb_3()
                        }
                    })
                    .child(self.render_editor(editor, cx))
                    .into_any_element()
            }
            OverviewItem::Commit(commit) => commit_row(commit, cx),
            OverviewItem::ReviewBanner { text, busy } => changes::review_banner(text, busy, cx),
            OverviewItem::Files { count, open } => changes::files_header(count, open, cx),
            OverviewItem::DiffFile(row) => changes::diff_file(row, cx),
            OverviewItem::HunkGap(context) => changes::hunk_gap(&context, cx),
            OverviewItem::DiffLine(line) => changes::diff_line(line, cx),
            OverviewItem::Gap => div().h_2().into_any_element(),
            OverviewItem::Problem(text) => div().py_1().child(problem(text, cx)).into_any_element(),
        };
        div()
            .w_full()
            .flex()
            .flex_col()
            .child(block)
            .into_any_element()
    }
}

/// A section's title, muted at the foot of its 34px, a line over it, and
/// "Edit" at its end when what is under it can be.
fn section(
    title: &'static str,
    line: bool,
    edit: Option<EditTarget>,
    cx: &mut Context<WorkspaceView>,
) -> AnyElement {
    let colors = cx.colors().clone();
    let edit = edit.map(|target| {
        div()
            .id(selector::PULL_REQUEST_DESCRIBE)
            .flex_none()
            .text_color(colors.color(Color::Muted))
            .cursor_pointer()
            .hover(move |style| style.text_color(colors.text))
            .on_click(cx.listener(move |this, _, _window, cx| {
                this.model.pull_request_panel_mut().edit(target.clone());
                cx.notify();
            }))
            .child("Edit")
            .tagged(Tag::new(
                selector::PULL_REQUEST_DESCRIBE,
                Role::Button,
                format!("Edit the {}", title.to_lowercase()),
            ))
            .flex_none()
    });
    let colors = cx.colors();
    div()
        .h(SECTION_HEIGHT)
        .px(LEFT)
        .pb_1p5()
        .flex()
        .items_end()
        .when(line, |section| {
            section.border_t_1().border_color(colors.border)
        })
        .typography(TextSize::Meta, cx)
        .text_color(colors.color(Color::Placeholder))
        .child(div().flex_1().child(title))
        .children(edit)
        .into_any_element()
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
        .text_size(AVATAR_TEXT)
        .line_height(AVATAR)
        .font_weight(HEADING_WEIGHT)
        .child(initial)
        .into_any_element()
}

/// The block over the open pull request's sections: its state, number
/// (which opens it on GitHub), who opened it when and what it changes; its
/// branches; its stack; its tabs.
fn overview_header(header: OverviewHeader, cx: &mut Context<WorkspaceView>) -> AnyElement {
    let colors = cx.colors().clone();
    let (word, tone) = header.state;
    let tone = tone.map_or(colors.color(Color::Muted), |tone| colors.tone(tone));
    let state = div()
        .flex_none()
        .h(px(20.))
        .px(px(7.))
        .flex()
        .items_center()
        .gap_1()
        .rounded(Radius::Full.px())
        .bg(tone.opacity(0.13))
        .text_color(tone)
        .child(svg().path(PULL_REQUEST_ICON).size(px(11.)).text_color(tone))
        .child(word);
    let (url, text) = (header.url, colors.text);
    let number = div()
        .id(selector::PULL_REQUEST_ON_GITHUB)
        .flex_none()
        .text_color(colors.color(Color::Placeholder))
        .cursor_pointer()
        .hover(move |style| style.text_color(text).underline())
        .tooltip(|window, cx| Tooltip::new(OPEN_ON_GITHUB_LABEL).build(window, cx))
        .on_click(move |_, _, cx| cx.open_url(&url))
        .child(header.number_label)
        .tagged(Tag::new(
            selector::PULL_REQUEST_ON_GITHUB,
            Role::Link,
            OPEN_ON_GITHUB_LABEL,
        ))
        .flex_none();
    let first = div()
        .flex()
        .items_center()
        .gap_2()
        .text_color(colors.color(Color::Muted))
        .child(state)
        .child(number)
        .child(avatar(header.initial, cx))
        .child(div().flex_1().min_w_0().truncate().child(header.opened))
        .child(
            div()
                .flex_none()
                .flex()
                .gap_1()
                .child(
                    div()
                        .text_color(colors.tone(Tone::Added))
                        .child(header.additions),
                )
                .child(
                    div()
                        .text_color(colors.tone(Tone::Deleted))
                        .child(header.deletions),
                ),
        );
    let branch = |name: String| {
        div()
            .min_w_0()
            .truncate()
            .typography(TextSize::CodeSmall, cx)
            .child(name)
    };
    let branches = div()
        .mt_1p5()
        .flex()
        .items_center()
        .gap_1()
        .text_color(colors.color(Color::Muted))
        .child(branch(header.head_branch))
        .child(div().flex_none().child("→"))
        .child(branch(header.base_branch));
    let stack = (!header.stack.is_empty()).then(|| {
        let mut line = div()
            .mt_2()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(2.))
            .text_color(colors.color(Color::Placeholder))
            .child(
                svg()
                    .flex_none()
                    .path(STACK_ICON)
                    .size(px(12.))
                    .text_color(colors.color(Color::Placeholder)),
            )
            .child(div().mr_1().child("Stack"));
        for (index, step) in header.stack.into_iter().enumerate() {
            if index > 0 {
                line = line.child(div().text_color(colors.color(Color::Disabled)).child("←"));
            }
            let chip = div()
                .h(px(20.))
                .px_1p5()
                .flex()
                .items_center()
                .rounded(Radius::Control.px())
                .text_color(colors.color(Color::Muted))
                .when(step.current, |chip| {
                    chip.bg(colors.element_selected).text_color(colors.text)
                })
                .child(step.label);
            line = line.child(match step.pull {
                Some((number, title)) if !step.current => {
                    let (hover, label) = (colors.ghost_element_hover, title.clone());
                    let selector = selector::pull_request_step(number);
                    chip.id(ElementId::Name(selector.clone().into()))
                        .cursor_pointer()
                        .hover(move |style| style.bg(hover).text_color(text))
                        .tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx))
                        .on_click(cx.listener(move |this, _, _window, cx| {
                            this.model.pull_request_panel_mut().open(number);
                            cx.notify();
                        }))
                        .tagged(Tag::new(selector, Role::Button, label))
                        .into_any_element()
                }
                _ => chip.into_any_element(),
            });
        }
        line
    });
    let tabs = header.tabs.into_iter().map(|(tab, count, open)| {
        let selector = selector::pull_request_tab(tab.label());
        let hover = colors.element_selected;
        div()
            .id(ElementId::Name(selector.clone().into()))
            .h(ControlSize::Small.height())
            .flex()
            .items_center()
            .justify_center()
            .gap(px(5.))
            .rounded(Radius::Control.px())
            .whitespace_nowrap()
            .map(|item| {
                if open {
                    item.bg(colors.element_filled).text_color(text)
                } else {
                    item.text_color(colors.color(Color::Muted))
                        .cursor_pointer()
                        .hover(move |style| style.bg(hover).text_color(text))
                        .on_click(cx.listener(move |this, _, _window, cx| {
                            this.model.pull_request_panel_mut().select_tab(tab);
                            cx.notify();
                        }))
                }
            })
            .child(tab.label())
            .children(count.map(|count| count.to_string()))
            .tagged(Tag::new(selector, Role::Tab, tab.label()))
            // The tag's wrapper is what the row lays out: it shares the
            // width.
            .flex_1()
            .min_w_0()
    });
    let tabs = div()
        .mt_2p5()
        .p(px(2.))
        .flex()
        .gap(px(2.))
        .rounded(Radius::Block.px())
        .bg(colors.window_background)
        .children(tabs.collect::<Vec<_>>());
    div()
        .px(LEFT)
        .py_2p5()
        .border_b_1()
        .border_color(colors.border)
        .typography(TextSize::Meta, cx)
        .child(first)
        .child(branches)
        .children(stack)
        .child(tabs)
        .into_any_element()
}

/// Markdown at the panel's own size: 13/20, its headings only heavier.
fn markdown(key: String, text: String, cx: &App) -> AnyElement {
    div()
        .typography(TextSize::Ui, cx)
        .text_color(cx.colors().text)
        .child(
            TextView::markdown(ElementId::Name(key.into()), text).style(
                TextViewStyle::default()
                    .paragraph_gap(rems(0.5))
                    .heading_font_size(|_, _| TextSize::Ui.size()),
            ),
        )
        .into_any_element()
}

/// A line of the Merge section: its mark, what it is about, how it
/// stands. A click lists the checks, or opens the pull request it names.
fn merge_row(row: MergeRow, cx: &mut Context<WorkspaceView>) -> AnyElement {
    let colors = cx.colors();
    let tone = colors.tone(row.tone);
    let mark = match row.icon {
        Some(icon) => svg()
            .path(icon_path(icon))
            .size(px(13.))
            .text_color(tone)
            .into_any_element(),
        None => div().size_2().rounded_full().bg(tone).into_any_element(),
    };
    let line = div()
        .h(MERGE_ROW_HEIGHT)
        .pl(LEFT)
        .pr(RIGHT)
        .flex()
        .items_center()
        .gap_2()
        .typography(TextSize::Ui, cx)
        .text_color(colors.text)
        .child(
            div()
                .flex_none()
                .w(MERGE_MARK_WIDTH)
                .flex()
                .justify_center()
                .child(mark),
        )
        .child(div().flex_none().child(row.title.clone()))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(colors.color(Color::Muted))
                .child(row.detail),
        )
        .child(
            div()
                .flex_none()
                .typography(TextSize::Meta, cx)
                .text_color(
                    row.state_tone
                        .map_or(colors.color(Color::Muted), |tone| colors.tone(tone)),
                )
                .child(row.state),
        );
    let Some(click) = row.click else {
        return line.into_any_element();
    };
    let (selector, label) = match click {
        MergeRowClick::ToggleChecks => (
            selector::PULL_REQUEST_CHECKS.to_owned(),
            "Show or hide each check".to_owned(),
        ),
        MergeRowClick::Open(number) => (
            format!("{}-first", selector::pull_request_step(number)),
            format!("Open {}", row.title),
        ),
    };
    let tooltip = label.clone();
    let hover = colors.ghost_element_hover;
    line.id(ElementId::Name(selector.clone().into()))
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
        .on_click(cx.listener(move |this, _, _window, cx| {
            let panel = this.model.pull_request_panel_mut();
            match click {
                MergeRowClick::ToggleChecks => panel.toggle_checks(),
                MergeRowClick::Open(number) => panel.open(number),
            }
            cx.notify();
        }))
        .tagged(Tag::new(selector, Role::Button, label))
        .into_any_element()
}

/// A check, in from the checks' line: its state's icon, its name and
/// group, its state; it opens its details on GitHub.
fn check_row(check: CheckRow, cx: &App) -> AnyElement {
    let colors = cx.colors();
    let tone = colors.tone(check.tone);
    let row = div()
        .id(ElementId::Name(
            // Two runs of one check differ in where their details are.
            format!(
                "check-{}-{}",
                check.name,
                check.url.as_deref().unwrap_or("")
            )
            .into(),
        ))
        .h(RowHeight::List.height())
        .pl(LEFT + MERGE_MARK_WIDTH + px(8.))
        .pr(RIGHT)
        .flex()
        .items_center()
        .gap_2()
        .typography(TextSize::Meta, cx)
        .child(
            svg()
                .flex_none()
                .path(icon_path(check.icon))
                .size(px(11.))
                .text_color(tone),
        )
        .child(
            // Before the group, a long name (a matrix job's) is cut.
            div()
                .min_w_0()
                .truncate()
                .text_color(colors.text)
                .child(check.name),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(colors.color(Color::Placeholder))
                .children(check.group),
        )
        .child(div().flex_none().text_color(tone).child(check.state));
    match check.url {
        Some(url) => row
            .cursor_pointer()
            .hover(|style| style.bg(colors.ghost_element_hover))
            .child(
                svg()
                    .flex_none()
                    .path(EXTERNAL_LINK_ICON)
                    .size(px(11.))
                    .text_color(colors.color(Color::Placeholder)),
            )
            .on_click(move |_, _, cx| cx.open_url(&url))
            .into_any_element(),
        None => row.into_any_element(),
    }
}

/// `who` in the text's colour, then the rest in the line's own.
fn named(who: &str, rest: &str, who_color: gpui::Hsla) -> StyledText {
    StyledText::new(format!("{who} {rest}")).with_highlights([(
        0..who.len(),
        HighlightStyle {
            color: Some(who_color),
            ..HighlightStyle::default()
        },
    )])
}

/// An item of the activity: its mark, who did what when, then the commits
/// or the text it holds, which can be answered.
fn activity_row(row: ActivityRow, cx: &mut Context<WorkspaceView>) -> AnyElement {
    let answer = row.body.clone().map(|body| {
        ActionButton::new(Tag::new(
            selector::activity_reply(&row.key),
            Role::Button,
            "Reply",
        ))
        .control_size(ControlSize::Chip)
        .subtle()
        .on_click(cx.listener(move |this, _, window, cx| {
            this.quote_in_comment(&body, window, cx);
        }))
    });
    let colors = cx.colors();
    let mark = match row.mark {
        ActivityMark::Person(initial) => avatar(initial, cx),
        ActivityMark::Commits => svg()
            .path(GIT_BRANCH_ICON)
            .size(px(13.))
            .text_color(colors.color(Color::Placeholder))
            .into_any_element(),
        ActivityMark::State(tone) => svg()
            .path(PULL_REQUEST_ICON)
            .size(px(13.))
            .text_color(tone.map_or(colors.color(Color::Muted), |tone| colors.tone(tone)))
            .into_any_element(),
    };
    let headline = div()
        .flex()
        .gap_1p5()
        .text_color(colors.color(Color::Muted))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(named(&row.actor, &row.action, colors.text)),
        )
        .children(row.age.map(|age| {
            div()
                .flex_none()
                .text_color(colors.color(Color::Placeholder))
                .child(age)
        }));
    let commits = (!row.commits.is_empty()).then(|| {
        div()
            .flex()
            .flex_col()
            .children(row.commits.into_iter().map(|(oid, headline)| {
                div()
                    .h(px(20.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_none()
                            .typography(TextSize::CodeSmall, cx)
                            .text_color(colors.color(Color::Placeholder))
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
    });
    let body = row.body.map(|body| {
        div()
            .px(px(10.))
            .py_1p5()
            .rounded(Radius::Block.px())
            .border_1()
            .border_color(colors.border)
            .child(markdown(format!("{}-body", row.key), body, cx))
    });
    div()
        .px(LEFT)
        .py_1p5()
        .flex()
        .gap(px(10.))
        .typography(TextSize::Meta, cx)
        .child(
            div()
                .flex_none()
                .w(AVATAR)
                .h(px(18.))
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
                .gap_1p5()
                .child(headline)
                .children(commits)
                .children(body)
                .children(answer.map(|answer| div().flex().child(answer))),
        )
        .into_any_element()
}

/// A commit in the Commits tab, laid out as the History tab's: its
/// headline over who made it, how long ago and its short hash.
fn commit_row(commit: CommitRow, cx: &App) -> AnyElement {
    let colors = cx.colors();
    let dot = || div().flex_none().opacity(0.5).child("•");
    div()
        .pl(LEFT)
        .pr(RIGHT)
        .py_1()
        .flex()
        .flex_col()
        .gap_0p5()
        .child(
            div()
                .truncate()
                .typography(TextSize::Ui, cx)
                .text_color(colors.text)
                .child(commit.headline),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .typography(TextSize::Meta, cx)
                .text_color(colors.color(Color::Muted))
                .child(avatar(commit.initial, cx))
                .child(div().min_w_0().truncate().child(commit.author))
                .children(
                    commit
                        .age
                        .map(|age| div().flex_none().flex().gap_1p5().child(dot()).child(age)),
                )
                .child(dot())
                .child(div().flex_none().child(commit.short_oid)),
        )
        .into_any_element()
}
