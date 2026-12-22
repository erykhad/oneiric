//! The subagents pane, as the design canvas's conversation boards 22 to
//! 24 draw it: the selected thread's subagents and background commands
//! ([`crate::view_model::subagents`]), running first, under a header that
//! names the pane and counts them; Zed's empty panel while there are none;
//! and a subagent opened from its row, with a back chevron (no close
//! button, no breadcrumb separators), the line that says how it went, and
//! its conversation drawn as the thread's is.
//!
//! The view only draws rows; what each says and what is open comes from
//! the view-model.

use gpui::{
    AnyElement, App, Context, Div, FollowMode, IntoElement, ParentElement, Pixels, Role, Size,
    Styled, div, list, px, relative, size, svg,
};
use gpui_component::{Icon, v_virtual_list};

use super::conversation::{Conversation, sync_list};
use super::{CHEVRON_RIGHT_ICON, WorkspaceEvent, WorkspaceView};
use crate::clock::unix_now_ms;
use crate::components::{Bar, EmptyState, IconButton, ListRow, Pane};
use crate::elements::{Accessible as _, Tag, selector};
use crate::theme::{
    ActiveColors as _, Color, ControlSize, IconSize, RowHeight, StyledTypography as _, TextSize,
};
use crate::view_model::Tone;
use crate::view_model::subagents::{
    BACK_LABEL, EMPTY_LABEL, PaneRow, STOP_TASK_LABEL, STOPPING_LABEL, SUBAGENTS_LABEL, StopTask,
    TaskRow, TaskRowState,
};

const CHEVRON_LEFT_ICON: &str = "icons/chevron-left.svg";
const CHECK_ICON: &str = "icons/check.svg";
const X_ICON: &str = "icons/x.svg";
const STOPPED_ICON: &str = "icons/stopped.svg";
const STOP_ICON: &str = "icons/square.svg";
const SPINNER_ICON: &str = "icons/loader-circle.svg";
const TERMINAL_ICON: &str = "icons/terminal.svg";
const WAITING_ICON: &str = "icons/clock.svg";
/// How long a task that was asked to stop may take to end before its Stop
/// button is offered again. The daemon gives Claude 5 s to take the
/// request, and does not say when Claude refused it.
const STOP_PATIENCE: std::time::Duration = std::time::Duration::from_secs(10);
/// The room a row's chevron takes, in a row with none too.
const CHEVRON_WIDTH: Pixels = px(11.);
/// A section's title row: 28 tall, its text at the foot.
const SECTION_HEIGHT: Pixels = px(28.);
/// The empty pane's line sits a little over its middle.
const EMPTY_BOTTOM: Pixels = px(48.);

impl WorkspaceView {
    /// The subagents pane: the open subagent, or the thread's tasks.
    pub(super) fn render_subagents(&mut self, cx: &mut Context<Self>) -> Pane {
        if self.model.subagents().opened().is_some() {
            return self.render_open_subagent(cx);
        }
        let subagents = self.model.subagents();
        let count = subagents.count_label().map(|count| {
            div()
                .typography(TextSize::Meta, cx)
                .text_color(cx.colors().color(Color::Placeholder))
                .child(count)
        });
        let header = Bar::header().child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(SUBAGENTS_LABEL)
                .children(count),
        );
        let pane = Pane::new().header(header);
        if subagents.is_empty() || subagents.thread_id().is_none() {
            return pane.body(
                div()
                    .flex_1()
                    .min_h_0()
                    .pb(EMPTY_BOTTOM)
                    .flex()
                    .flex_col()
                    .child(EmptyState::new(EMPTY_LABEL).size(TextSize::Ui)),
            );
        }
        let rows = subagents.rows(self.model.now_ms());
        let sizes = rows
            .iter()
            .map(|row| match row {
                PaneRow::Section { .. } => size(px(0.), SECTION_HEIGHT),
                PaneRow::Task(_) | PaneRow::Review(_) => size(px(0.), RowHeight::Thread.height()),
            })
            .collect::<Vec<Size<Pixels>>>();
        pane.body(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(
                    v_virtual_list(
                        cx.entity(),
                        "subagent-rows",
                        std::rc::Rc::new(sizes),
                        move |this, range: std::ops::Range<usize>, _window, cx| {
                            let rows = this.model.subagents().rows(this.model.now_ms());
                            range
                                .filter_map(|index| {
                                    Some(match rows.get(index)?.clone() {
                                        PaneRow::Section { title, count } => {
                                            section(title, count, cx)
                                        }
                                        PaneRow::Task(task) => task_row(task, cx),
                                        PaneRow::Review(review) => {
                                            super::reviews::review_row(review, cx)
                                        }
                                    })
                                })
                                .collect::<Vec<_>>()
                        },
                    )
                    .flex_1(),
                )
                .tagged(Tag::new(selector::SUBAGENTS, Role::List, SUBAGENTS_LABEL))
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col(),
        )
    }

    /// The open subagent: a back chevron and its title, how it went, then
    /// its conversation.
    fn render_open_subagent(&mut self, cx: &mut Context<Self>) -> Pane {
        self.sync_subagent();
        let now = self.model.now_ms();
        let header = self.model.subagents().header(now);
        let back = IconButton::new(
            Tag::new(selector::SUBAGENT_BACK, Role::Button, BACK_LABEL),
            Icon::empty().path(CHEVRON_LEFT_ICON),
        )
        .on_click(cx.listener(|this, _, _window, cx| {
            this.model.subagents_mut().back();
            cx.notify();
        }));
        let title = header
            .as_ref()
            .map(|header| header.title.clone())
            .unwrap_or_default();
        let bar = Bar::header().child(
            div()
                .ml(px(-6.))
                .min_w_0()
                .flex()
                .items_center()
                .gap_1()
                .child(back)
                .child(div().min_w_0().truncate().child(title)),
        );
        let bar = match self.model.subagents().open_stop() {
            Some((task_id, stop)) => bar.end(stop_button(&task_id, stop, cx)),
            None => bar,
        };
        let colors = cx.colors();
        let meta = header.map(|header| {
            div()
                .flex_none()
                .px_4()
                .py(px(10.))
                .border_b_1()
                .border_color(colors.border)
                // It wraps, so nothing it says is cut off.
                .child(meta_parts(header.meta, cx).flex_wrap())
        });
        let body = if self.model.subagents().subagent_loaded() {
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(
                    list(
                        self.subagent_list.clone(),
                        cx.processor(|this, index: usize, _window, cx| {
                            this.render_row(Conversation::Subagent, index, cx)
                        }),
                    )
                    .flex_1()
                    .min_h_0(),
                )
                .tagged(Tag::new(
                    selector::SUBAGENT_CONVERSATION,
                    Role::List,
                    "Subagent conversation",
                ))
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .into_any_element()
        } else {
            div().flex_1().into_any_element()
        };
        Pane::new()
            .header(bar)
            .body(div().children(meta))
            .body(div().flex_1().min_h_0().flex().flex_col().child(body))
    }

    /// Open subagent `task_id` in the pane, if there is one to open: the
    /// line that says who asks for an approval does.
    pub(super) fn open_subagent(&mut self, task_id: Option<&str>, cx: &mut Context<Self>) {
        if let Some(task_id) = task_id {
            self.model.open_subagent(task_id);
            cx.notify();
        }
    }

    /// Stop task `task_id` alone, and give up waiting for its end after
    /// [`STOP_PATIENCE`].
    fn stop_task(&mut self, task_id: &str, cx: &mut Context<Self>) {
        let Some((id, command)) = self.model.submit_stop_task(task_id) else {
            cx.notify();
            return;
        };
        cx.emit(WorkspaceEvent::Submit { id, command });
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(STOP_PATIENCE).await;
            // The view may be gone by then.
            let _ = this.update(cx, |this, cx| {
                this.model.stop_task_over(id);
                this.model.set_now(unix_now_ms());
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Bring the open subagent's list up to date with its rows, as the
    /// conversation's is; another subagent starts at its top and follows
    /// its newest row.
    fn sync_subagent(&mut self) {
        let opened = self.model.subagents().opened();
        if opened != self.subagent_shown {
            self.subagent_shown = opened;
            self.subagent_list.reset(0);
            self.subagent_rows.clear();
            self.subagent_list.set_follow_mode(FollowMode::Tail);
        }
        let rows = self.model.subagents().subagent_rows(self.model.now_ms());
        sync_list(&self.subagent_list, &mut self.subagent_rows, rows);
    }
}

/// A section's title and count: "Running 2".
fn section(title: &'static str, count: usize, cx: &App) -> AnyElement {
    let colors = cx.colors();
    div()
        .h(SECTION_HEIGHT)
        .px_3()
        .pb_1()
        .flex()
        .items_end()
        .gap_1p5()
        .typography(TextSize::Meta, cx)
        .text_color(colors.color(Color::Muted))
        .child(title)
        .child(
            div()
                .text_color(colors.color(Color::Placeholder))
                .child(count.to_string()),
        )
        .into_any_element()
}

/// A task's Stop button, quiet as a row's actions are; while the task is
/// being stopped it waits.
fn stop_button(task_id: &str, stop: StopTask, cx: &mut Context<WorkspaceView>) -> IconButton {
    let label = match stop {
        StopTask::Ready => STOP_TASK_LABEL,
        StopTask::Stopping => STOPPING_LABEL,
    };
    let id = task_id.to_owned();
    IconButton::new(
        Tag::new(selector::stop_task(task_id), Role::Button, label),
        Icon::empty().path(STOP_ICON),
    )
    .control_size(ControlSize::Chip)
    .icon_size(IconSize::XSmall)
    .tooltip(label)
    .tab_stop()
    .disabled(stop == StopTask::Stopping)
    .on_click(cx.listener(move |this, _, _window, cx| this.stop_task(&id, cx)))
}

/// The chevron at the end of a row that opens.
pub(super) fn opens_chevron(cx: &App) -> Div {
    chevron_column().child(
        svg()
            .path(CHEVRON_RIGHT_ICON)
            .size(CHEVRON_WIDTH)
            .text_color(cx.colors().color(Color::Placeholder)),
    )
}

/// The end of a row, level with its title: a chevron's room.
fn chevron_column() -> Div {
    div()
        .w(CHEVRON_WIDTH)
        .h(TextSize::Ui.line_height())
        .flex()
        .items_center()
}

/// A row of the pane, named by `tag`: its state's icon, then its title
/// over the line that says how it stands.
pub(super) fn pane_row(
    tag: Tag,
    state: TaskRowState,
    meta: Vec<(String, Option<Tone>)>,
    cx: &App,
) -> ListRow {
    let detail = meta_line(meta, cx);
    let colors = cx.colors();
    let (icon, color) = match state {
        TaskRowState::Running => (SPINNER_ICON, colors.tone(Tone::Accent)),
        TaskRowState::RunningCommand => (TERMINAL_ICON, colors.tone(Tone::Accent)),
        TaskRowState::Done => (CHECK_ICON, colors.tone(Tone::Success)),
        TaskRowState::Failed => (X_ICON, colors.tone(Tone::Error)),
        TaskRowState::Stopped => (STOPPED_ICON, colors.color(Color::Muted)),
        TaskRowState::Waiting => (WAITING_ICON, colors.tone(Tone::Warning)),
    };
    ListRow::new(tag)
        .height(RowHeight::Thread)
        .pane_inset()
        .marker(
            svg()
                .flex_none()
                .path(icon)
                .size(IconSize::XSmall.px())
                .text_color(color),
        )
        .detail(detail)
}

/// A task's row, with a chevron if it opens (a subagent) and, before it,
/// its Stop button while it runs, shown as a sidebar row's actions are:
/// over the end of the title, once the row is pointed at.
fn task_row(task: TaskRow, cx: &mut Context<WorkspaceView>) -> AnyElement {
    let row_selector = selector::subagent(&task.task_id);
    let role = if task.opens {
        Role::Button
    } else {
        Role::ListItem
    };
    let group = ListRow::hover_group(&row_selector);
    let stop = task.stop.map(|stop| {
        div()
            .absolute()
            .right(relative(1.))
            .top_0()
            .h_full()
            .flex()
            .items_center()
            .pr(px(2.))
            .child(stop_button(&task.task_id, stop, cx).reveal_in(group))
    });
    let row = pane_row(
        Tag::new(row_selector, role, task.title),
        task.state,
        task.meta,
        cx,
    );
    let row = match (task.opens, stop) {
        (true, stop) => row.end(opens_chevron(cx).relative().children(stop)),
        (false, Some(stop)) => row.end(chevron_column().relative().child(stop)),
        (false, None) => row,
    };
    if !task.opens {
        return row.into_any_element();
    }
    let task_id = task.task_id;
    row.on_click(cx.listener(move |this, _, _window, cx| {
        this.model.subagents_mut().open(&task_id);
        cx.notify();
    }))
    .into_any_element()
}

/// A line of parts in their tones, cut off where it does not fit.
fn meta_line(parts: Vec<(String, Option<Tone>)>, cx: &App) -> AnyElement {
    meta_parts(parts, cx).overflow_hidden().into_any_element()
}

/// Parts in their tones, a dim dot between each.
fn meta_parts(parts: Vec<(String, Option<Tone>)>, cx: &App) -> Div {
    let colors = cx.colors();
    let mut line = div()
        .min_w_0()
        .flex()
        .gap_1p5()
        .whitespace_nowrap()
        .typography(TextSize::Meta, cx)
        .text_color(colors.color(Color::Muted));
    for (index, (text, tone)) in parts.into_iter().enumerate() {
        if index > 0 {
            line = line.child(
                div()
                    .flex_none()
                    .text_color(colors.color(Color::Disabled))
                    .child("·"),
            );
        }
        // The first part (a type, a status) and toned ones (a status, a
        // running time) keep their room; the rest (what it is doing) give
        // it up first.
        let part = div().min_w_0().truncate().child(text);
        let part = if index == 0 || tone.is_some() {
            part.flex_none()
        } else {
            part
        };
        line = line.child(match tone {
            Some(tone) => part.text_color(colors.tone(tone)),
            None => part,
        });
    }
    line
}
