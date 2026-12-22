//! The selected thread's conversation, as the design canvas's
//! "Conversation" boards draw it: the rows of
//! [`crate::view_model::transcript`], in a virtualized list (gpui's
//! variable-height `list`, as Zed's thread view uses) that follows the
//! newest row while it is scrolled to the end, centred and as wide as the
//! composer.
//!
//! The view only draws rows; what each says and what is open comes from
//! the view-model. The subagents pane draws an open subagent's
//! conversation with the same rows ([`Conversation::Subagent`]).

use gpui::{
    Anchor, AnyElement, App, Context, FollowMode, InteractiveElement as _, IntoElement, ListOffset,
    ListState, ParentElement, Pixels, Role, StatefulInteractiveElement as _, Styled, div, list,
    prelude::FluentBuilder as _, px, svg,
};
use gpui_component::menu::DropdownMenu as _;
use gpui_component::text::TextView;

use super::{COMPOSER_MAX_WIDTH, WorkspaceEvent, WorkspaceView};
use crate::components::{ActionButton, AgentMark, Asker, EmptyState};
use crate::components::{MenuTrigger, TriggerFace};
use crate::elements::{Accessible as _, Tag, selector};
use crate::theme::{
    ActiveColors as _, Color, ControlSize, Elevation, IconSize, Radius, StyledTypography as _,
    TextSize,
};
use crate::view_model::auto_resume::AUTO_RESUME_LABEL;
use crate::view_model::subagents::ASKED_LABEL;
use crate::view_model::transcript::{
    EMPTY_LABEL, Key, NoticeMenu, RetryButton, Row, Splice, ToolRow, ToolState,
};
use crate::view_model::{AgentKind, Tone};

const CHECK_ICON: &str = "icons/check.svg";
const X_ICON: &str = "icons/x.svg";
const BAN_ICON: &str = "icons/ban.svg";
const SQUARE_ICON: &str = "icons/square.svg";
const TERMINAL_ICON: &str = "icons/terminal.svg";
const SPINNER_ICON: &str = "icons/loader-circle.svg";
const CHEVRON_RIGHT_ICON: &str = "icons/chevron-right.svg";
const CHEVRON_DOWN_ICON: &str = "icons/chevron-down.svg";
/// What a turn's Retry button says (the canvas's ConvError board).
const RETRY_LABEL: &str = "Retry";
/// The folded line over what a review was asked.
const BRIEF_LABEL: &str = "What oneiric asked the reviewer";
const ARROW_DOWN_ICON: &str = "icons/arrow-down.svg";
/// The button that brings the newest row back, over the list's foot.
const JUMP_TO_LATEST_LABEL: &str = "Jump to latest";
const JUMP_BOTTOM: Pixels = px(14.);
const JUMP_HEIGHT: Pixels = px(28.);

/// The design's gaps: 22 between a message and the turn under it, 12
/// between what a turn shows; tool rows 26 tall. The design's verb column
/// is 48, which "Searched" and "Searching" overflow; 64 holds them.
const TURN_GAP: Pixels = px(22.);
const ENTRY_GAP: Pixels = px(12.);
/// In a subagent's conversation, what it was asked, its turn and how it
/// ended stand closer than a thread's turns do.
const SUBAGENT_GAP: Pixels = px(16.);
/// A subagent's reply is set smaller than the thread's: 13/21.
const SUBAGENT_LINE_HEIGHT: Pixels = px(21.);
const TOOL_ROW_HEIGHT: Pixels = px(26.);
const VERB_WIDTH: Pixels = px(64.);
/// The chevron of a row that opens a subagent, as the pane's rows have it.
const OPENS_CHEVRON: Pixels = px(11.);
/// How far past the viewport the list lays rows out, so the earliest row
/// asks for an earlier page before it scrolls into view.
pub(super) const OVERDRAW: Pixels = px(1000.);
/// The agent's name over its turns: "Claude", as ADR 0008 keeps "Claude
/// Code" out of oneiric's product and feature names.
const AGENT_NAME: &str = "Claude";

/// Which conversation a row belongs to: the selected thread's, or the
/// subagent open in the subagents pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Conversation {
    Thread,
    Subagent,
}

impl Conversation {
    /// The selector of a row of it that opens and closes.
    fn toggle_selector(self, key: Key) -> String {
        match self {
            Conversation::Thread if key == Key::brief(key.turn) => selector::review_brief(key.turn),
            Conversation::Thread => selector::conversation_toggle(key.turn, key.index),
            Conversation::Subagent => selector::subagent_toggle(key.index),
        }
    }

    fn text_id(self) -> &'static str {
        match self {
            Conversation::Thread => "conversation-text",
            Conversation::Subagent => "subagent-text",
        }
    }
}

impl WorkspaceView {
    /// Open the row at `key` of `conversation`, or close it.
    fn toggle_row(&mut self, conversation: Conversation, key: Key) {
        match conversation {
            Conversation::Thread => {
                self.model.transcript_mut().toggle(key);
                if key == Key::brief(key.turn) {
                    self.stay_at_brief(key.turn);
                }
            }
            Conversation::Subagent => self.model.subagents_mut().toggle(key),
        }
    }

    /// Keep the brief of turn `turn` in view as it opens: it is longer than
    /// the pane, and following the newest row would scroll past it. A list
    /// that followed its newest row does again once the brief is folded.
    fn stay_at_brief(&mut self, turn: u64) {
        if std::mem::take(&mut self.follow_after_brief) {
            self.conversation.set_follow_mode(FollowMode::Tail);
            return;
        }
        let brief = self
            .conversation_rows
            .iter()
            .position(|row| matches!(row, Row::Brief { turn: at, open: false, .. } if *at == turn));
        if let Some(item_ix) = brief {
            self.follow_after_brief = self.conversation.is_following_tail();
            self.conversation.set_follow_mode(FollowMode::Normal);
            self.conversation.scroll_to(ListOffset {
                item_ix,
                offset_in_item: px(0.),
            });
        }
    }

    /// Bring the list up to date with the rows the model has now: rows
    /// that changed are measured again, and rows added over the ones in
    /// view keep the view where it was.
    pub(super) fn sync_conversation(&mut self) {
        // Another thread starts at its newest row.
        let thread_id = self.model.transcript().thread_id();
        if thread_id != self.conversation_thread {
            self.conversation_thread = thread_id;
            self.conversation.reset(0);
            self.conversation_rows.clear();
            self.conversation.set_follow_mode(FollowMode::Tail);
            self.follow_after_brief = false;
        }
        let rows = self.model.transcript_rows();
        sync_list(&self.conversation, &mut self.conversation_rows, rows);
    }

    /// The conversation's list, or what stands in for it: nothing until
    /// the thread's turns come, or the empty state for a thread with none.
    pub(super) fn render_conversation(&mut self, cx: &mut Context<Self>) -> AnyElement {
        self.sync_conversation();
        let transcript = self.model.transcript();
        if transcript.is_empty() {
            return EmptyState::new(EMPTY_LABEL).into_any_element();
        }
        if !transcript.loaded() {
            return div().flex_1().into_any_element();
        }
        // While the user has scrolled away from the newest row, a button
        // over the list's foot brings it back (and follows it again).
        let jump = (!self.conversation.is_following_tail()).then(|| {
            div()
                .absolute()
                .bottom(JUMP_BOTTOM)
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(jump_to_latest(cx))
        });
        div()
            .flex_1()
            .min_h_0()
            .relative()
            .flex()
            .flex_col()
            .child(
                list(
                    self.conversation.clone(),
                    cx.processor(|this, index: usize, _window, cx| {
                        this.render_row(Conversation::Thread, index, cx)
                    }),
                )
                .flex_1()
                .min_h_0(),
            )
            .children(jump)
            .tagged(Tag::new(selector::CONVERSATION, Role::List, "Conversation"))
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .into_any_element()
    }

    /// Show the conversation's earliest rows, as a user scrolling up
    /// would, so it no longer follows the newest (for gallery fixtures:
    /// "Jump to latest" shows).
    pub fn scroll_conversation_to_top(&mut self) {
        self.sync_conversation();
        self.conversation.set_follow_mode(FollowMode::Normal);
        self.conversation.scroll_to(ListOffset {
            item_ix: 0,
            offset_in_item: px(0.),
        });
    }

    /// Scroll to the newest row and follow it again.
    fn jump_to_latest(&mut self) {
        self.conversation.set_follow_mode(FollowMode::Tail);
    }

    /// Row `index` of `conversation`, with the gap the design puts over
    /// it: the thread's centred and as wide as the composer, a subagent's
    /// across the pane.
    pub(super) fn render_row(
        &mut self,
        conversation: Conversation,
        index: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rows = match conversation {
            Conversation::Thread => &self.conversation_rows,
            Conversation::Subagent => &self.subagent_rows,
        };
        let Some(row) = rows.get(index).cloned() else {
            return div().into_any_element();
        };
        let last = index + 1 == rows.len();
        let previous = index.checked_sub(1).and_then(|i| rows.get(i));
        let gap = match (&row, previous) {
            (_, None) if conversation == Conversation::Subagent => SUBAGENT_GAP,
            (_, None) => px(24.),
            (Row::Marker { .. }, _) | (_, Some(Row::Asked { .. }))
                if conversation == Conversation::Subagent =>
            {
                SUBAGENT_GAP
            }
            // A message, and what follows a turn, stand apart.
            (
                Row::User { .. }
                | Row::Brief { .. }
                | Row::Findings { .. }
                | Row::Marker { .. }
                | Row::Day { .. },
                _,
            )
            | (
                _,
                Some(Row::User { .. } | Row::Brief { .. } | Row::Findings { .. } | Row::Day { .. }),
            ) => TURN_GAP,
            // Who asks, over its card.
            (_, Some(Row::Asker { .. })) => px(6.),
            // Tool rows sit together; their output under them.
            (Row::Tool(_), Some(Row::Tool(_))) => px(0.),
            (Row::Output { .. } | Row::Change { .. }, Some(Row::Tool(_))) => px(4.),
            _ => ENTRY_GAP,
        };
        let content = match row {
            Row::LoadingEarlier => {
                if let Some((thread_id, before)) = self.model.transcript_mut().read_earlier() {
                    cx.emit(WorkspaceEvent::ReadTranscript { thread_id, before });
                }
                loading_earlier(cx)
            }
            Row::User { text } => user_message(text, cx),
            Row::Asked { text } => asked(text, cx),
            Row::Brief { turn, text, open } => self.fold(
                conversation,
                Key::brief(turn),
                BRIEF_LABEL.to_owned(),
                Some(text),
                open,
                cx,
            ),
            Row::Findings {
                turn,
                title,
                review,
                text,
            } => super::reviews::findings(turn, title, review, text, cx),
            Row::Asker { request_id, line } => {
                let opens = line.opens.clone();
                Asker::new(selector::asker(&request_id), line)
                    .on_open(cx.listener(move |this, _, _window, cx| {
                        this.open_subagent(opens.as_deref(), cx);
                    }))
                    .into_any_element()
            }
            Row::AgentHeader {
                meta,
                tone,
                working,
                model,
            } => agent_header(meta, tone, working, model, cx),
            Row::Text { text } => prose(conversation, index, text, cx),
            Row::Streaming { text } => streaming(text, cx),
            Row::Thinking {
                key,
                label,
                text,
                open,
            } => self.fold(conversation, key, label, text, open, cx),
            Row::Tool(tool) => self.tool_row(conversation, tool, cx),
            Row::Output { text, tone, .. } => output(text, tone, cx),
            Row::Change { removed, added, .. } => change(removed, added, cx),
            Row::Marker { text } | Row::Day { label: text } => marker(text, cx),
            Row::Ask(card) => self.ask_card(card, cx),
            Row::Answered(card) => self.answered_card(card, cx),
            Row::Plan { key, card } => self.plan_card(key, card, cx),
            Row::Notice {
                tone,
                title,
                detail,
                lines,
                lines_label,
                menu,
                retry,
            } => {
                // A wait's auto-resume menu, or a failure's Retry.
                let action = menu
                    .and_then(|NoticeMenu::AutoResume| self.auto_resume_trigger(cx))
                    .or_else(|| retry.map(|retry| self.retry_button(retry, cx)));
                notice(tone, title, detail, lines, lines_label, action, cx)
            }
        };
        match conversation {
            Conversation::Thread => div()
                .w_full()
                .flex()
                .justify_center()
                .px_6()
                .pt(gap)
                .when(last, |row| row.pb_5())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .max_w(COMPOSER_MAX_WIDTH)
                        .child(content),
                )
                .into_any_element(),
            Conversation::Subagent => div()
                .w_full()
                .px_4()
                .pt(gap)
                .when(last, |row| row.pb_4())
                .child(content)
                .into_any_element(),
        }
    }

    /// The wait notice's "Auto-resume" button: the thread's choices in a
    /// menu that opens over it.
    fn auto_resume_trigger(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let thread_id = self.model.transcript().thread_id()?;
        let view = cx.entity().downgrade();
        Some(
            MenuTrigger::new(
                Tag::new(
                    selector::AUTO_RESUME_BUTTON,
                    Role::Button,
                    AUTO_RESUME_LABEL,
                ),
                TriggerFace::Picker,
            )
            .dropdown_menu_with_anchor(Anchor::BottomRight, move |menu, _, cx| {
                super::auto_resume_menu(menu, view.clone(), thread_id, cx)
            })
            .into_any_element(),
        )
    }

    /// A turn's Retry: it sends the turn's message again, and waits while
    /// that is on its way.
    fn retry_button(&self, retry: RetryButton, cx: &mut Context<Self>) -> AnyElement {
        let turn = retry.turn;
        ActionButton::new(Tag::new(
            selector::retry_turn(turn),
            Role::Button,
            RETRY_LABEL,
        ))
        .control_size(ControlSize::Small)
        .disabled(retry.waiting)
        .on_click(cx.listener(move |this, _, _window, cx| {
            let submitted = this.model.submit_retry(turn);
            this.emit_submitted(submitted, cx);
        }))
        .into_any_element()
    }

    /// A line that opens to its `text`, if it has any: a thought, or what
    /// a review was asked.
    fn fold(
        &self,
        conversation: Conversation,
        key: Key,
        label: String,
        text: Option<String>,
        open: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = cx.colors();
        let selector = conversation.toggle_selector(key);
        let opens = text.is_some() && key.index != u32::MAX;
        let head = div()
            .id(selector.clone())
            .h(px(24.))
            .ml(px(-8.))
            .px_2()
            .flex()
            .items_center()
            .gap_1p5()
            .rounded(Radius::Control.px())
            .typography(TextSize::Meta, cx)
            .text_color(colors.color(Color::Muted))
            .when(opens, |head| {
                head.hover(|style| style.bg(colors.ghost_element_hover))
                    .cursor_pointer()
                    .child(icon(
                        if open {
                            CHEVRON_DOWN_ICON
                        } else {
                            CHEVRON_RIGHT_ICON
                        },
                        IconSize::XSmall,
                        colors.color(Color::Muted),
                    ))
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        this.toggle_row(conversation, key);
                        cx.notify();
                    }))
            })
            .child(label.clone());
        let head = if opens {
            head.tagged(Tag::new(selector, Role::Button, label))
        } else {
            div().child(head)
        };
        let body = text.filter(|_| open).map(|text| {
            div()
                .mt_1()
                .ml(px(5.))
                .pl(px(14.))
                .border_l_1()
                .border_color(colors.border_variant)
                .typography(TextSize::Ui, cx)
                .text_color(colors.color(Color::Muted))
                .child(text)
        });
        div()
            .flex()
            .flex_col()
            .child(head)
            .children(body)
            .into_any_element()
    }

    fn tool_row(
        &self,
        conversation: Conversation,
        tool: ToolRow,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = cx.colors();
        let (icon_path, icon_color) = match tool.state {
            ToolState::Running => (SPINNER_ICON, colors.tone(Tone::Accent)),
            ToolState::RunningInBackground => (TERMINAL_ICON, colors.tone(Tone::Accent)),
            ToolState::Done => (CHECK_ICON, colors.tone(Tone::Success)),
            ToolState::Failed => (X_ICON, colors.tone(Tone::Error)),
            ToolState::Denied => (BAN_ICON, colors.color(Color::Muted)),
            ToolState::Stopped => (SQUARE_ICON, colors.color(Color::Muted)),
        };
        let verb_color = tool
            .state
            .tone()
            .map_or(colors.color(Color::Muted), |tone| colors.tone(tone));
        let target = div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .whitespace_nowrap()
            .typography(
                if tool.code {
                    TextSize::CodeSmall
                } else {
                    TextSize::Ui
                },
                cx,
            )
            .text_color(colors.color(Color::Secondary))
            .child(tool.target.clone());
        let counts = tool.counts.map(|(added, removed)| {
            div()
                .flex_none()
                .flex()
                .gap_1()
                .typography(TextSize::Meta, cx)
                .child(
                    div()
                        .text_color(colors.tone(Tone::Added))
                        .child(format!("+{added}")),
                )
                .child(
                    div()
                        .text_color(colors.tone(Tone::Deleted))
                        .child(format!("−{removed}")),
                )
        });
        let meta = tool.meta.clone().map(|(text, tone)| {
            div()
                .flex_none()
                .max_w(px(260.))
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .typography(TextSize::Meta, cx)
                .text_color(tone.map_or(colors.color(Color::Placeholder), |t| colors.tone(t)))
                .child(text)
        });
        let key = tool.key;
        let selector = match &tool.subagent {
            Some(subagent) => selector::conversation_subagent(&subagent.task_id),
            None => conversation.toggle_selector(key),
        };
        let clickable = tool.opens || tool.subagent.is_some();
        let row = div()
            .id(selector.clone())
            .h(TOOL_ROW_HEIGHT)
            .flex()
            .items_center()
            .gap(px(10.))
            .typography(TextSize::Ui, cx)
            .child(
                div()
                    .w(px(14.))
                    .flex_none()
                    .flex()
                    .justify_center()
                    .child(icon(icon_path, IconSize::XSmall, icon_color)),
            )
            .child(
                div()
                    .w(VERB_WIDTH)
                    .flex_none()
                    .whitespace_nowrap()
                    .text_color(verb_color)
                    .child(tool.verb.clone()),
            )
            .child(target)
            .children(counts)
            .children(meta)
            .when(tool.opens, |row| {
                row.cursor_pointer()
                    .rounded(Radius::Control.px())
                    .hover(|style| style.bg(colors.ghost_element_hover))
                    .child(icon(
                        if tool.open {
                            CHEVRON_DOWN_ICON
                        } else {
                            CHEVRON_RIGHT_ICON
                        },
                        IconSize::XSmall,
                        colors.color(Color::Placeholder),
                    ))
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        this.toggle_row(conversation, key);
                        cx.notify();
                    }))
            })
            // A subagent's row opens it in the pane, and stays filled while
            // the pane shows it; the fill reaches past the row's text.
            .when_some(tool.subagent, |row, subagent| {
                row.mx(px(-8.))
                    .px_2()
                    .cursor_pointer()
                    .rounded(Radius::Control.px())
                    .when(subagent.shown, |row| row.bg(colors.element_selected))
                    .hover(|style| style.bg(colors.ghost_element_hover))
                    .child(
                        svg()
                            .flex_none()
                            .path(CHEVRON_RIGHT_ICON)
                            .size(OPENS_CHEVRON)
                            .text_color(colors.color(Color::Placeholder)),
                    )
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        this.model.open_subagent(&subagent.task_id);
                        cx.notify();
                    }))
            });
        if clickable {
            row.tagged(Tag::new(
                selector,
                Role::Button,
                format!("{} {}", tool.verb, tool.target),
            ))
            .into_any_element()
        } else {
            row.into_any_element()
        }
    }
}

/// Tell `list` that its rows changed from `shown` to `rows`: those that
/// changed are measured again, and rows added over the ones in view (an
/// earlier page) keep the view where it was.
pub(super) fn sync_list(list: &ListState, shown: &mut Vec<Row>, rows: Vec<Row>) {
    if rows == *shown {
        return;
    }
    let splice = Splice::between(shown, &rows);
    let top = list.logical_scroll_top();
    list.splice(splice.start..splice.old_end, splice.new_count);
    if !list.is_following_tail() && top.item_ix >= splice.old_end && splice.old_end > 0 {
        list.scroll_to(ListOffset {
            item_ix: top.item_ix.saturating_add_signed(splice.moved()),
            offset_in_item: top.offset_in_item,
        });
    }
    *shown = rows;
}

/// The pill that brings the newest row back: an arrow and "Jump to
/// latest", raised over the conversation, as the history board draws it.
fn jump_to_latest(cx: &mut Context<WorkspaceView>) -> AnyElement {
    let colors = cx.colors();
    let text = colors.color(Color::Default);
    div()
        .id(selector::JUMP_TO_LATEST)
        .h(JUMP_HEIGHT)
        .px_3()
        .flex()
        .items_center()
        .gap_1p5()
        .rounded(JUMP_HEIGHT / 2.)
        // It floats over the conversation: an overlay's surface, edge
        // and shadow.
        .border_1()
        .border_color(colors.border_variant)
        .bg(Elevation::Overlay.background(colors))
        .shadow(Elevation::Overlay.shadow(colors))
        .cursor_pointer()
        .hover(|style| style.bg(colors.element_hover))
        .typography(TextSize::Meta, cx)
        .text_color(text)
        .child(icon(ARROW_DOWN_ICON, IconSize::XSmall, text))
        .child(JUMP_TO_LATEST_LABEL)
        .on_click(cx.listener(|this, _, _window, cx| {
            this.jump_to_latest();
            cx.notify();
        }))
        .tagged(Tag::new(
            selector::JUMP_TO_LATEST,
            Role::Button,
            JUMP_TO_LATEST_LABEL,
        ))
        .into_any_element()
}

fn icon(path: &'static str, size: IconSize, color: gpui::Hsla) -> impl IntoElement {
    svg()
        .flex_none()
        .path(path)
        .size(size.px())
        .text_color(color)
}

fn loading_earlier(cx: &App) -> AnyElement {
    let colors = cx.colors();
    div()
        .h(TOOL_ROW_HEIGHT)
        .flex()
        .items_center()
        .justify_center()
        .gap_2()
        .typography(TextSize::Meta, cx)
        .text_color(colors.color(Color::Muted))
        .child(icon(
            SPINNER_ICON,
            IconSize::XSmall,
            colors.tone(Tone::Accent),
        ))
        .child("Loading earlier messages")
        .into_any_element()
}

/// The user's message: a bubble at the right, at most 86% as wide.
fn user_message(text: String, cx: &App) -> AnyElement {
    let colors = cx.colors();
    div()
        .flex()
        .justify_end()
        .child(
            div()
                .max_w(gpui::relative(0.86))
                .px(px(14.))
                .py(px(10.))
                .rounded_tl(Radius::Bubble.px())
                .rounded_tr(Radius::Bubble.px())
                .rounded_bl(Radius::Bubble.px())
                .rounded_br(Radius::Control.px())
                .bg(colors.surface_raised)
                .typography(TextSize::Prose, cx)
                .text_color(colors.color(Color::Default))
                .child(text),
        )
        .into_any_element()
}

/// What the thread's agent asked a subagent: a label over a bubble at the
/// left, as the agent's own words are (the user's are at the right).
pub(super) fn asked(text: String, cx: &App) -> AnyElement {
    let colors = cx.colors();
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .typography(TextSize::Meta, cx)
                .text_color(colors.color(Color::Placeholder))
                .child(ASKED_LABEL),
        )
        .child(
            div()
                .px_3()
                .py(px(10.))
                .rounded_tl(Radius::Bubble.px())
                .rounded_tr(Radius::Bubble.px())
                .rounded_br(Radius::Bubble.px())
                .rounded_bl(Radius::Control.px())
                .bg(colors.surface_raised)
                .typography(TextSize::Ui, cx)
                .text_color(colors.color(Color::Default))
                .child(text),
        )
        .into_any_element()
}

/// The agent's mark and name, then how long the turn took or what it is
/// doing now, and, for a subagent, the model it runs.
fn agent_header(
    meta: String,
    tone: Option<Tone>,
    working: bool,
    model: Option<String>,
    cx: &App,
) -> AnyElement {
    let colors = cx.colors();
    let placeholder = colors.color(Color::Placeholder);
    let meta_color = tone.map_or(placeholder, |tone| colors.tone(tone));
    let model = model.map(|model| {
        div()
            .flex()
            .gap_1()
            .text_color(placeholder)
            .children((!meta.is_empty()).then_some("·"))
            .child(model)
    });
    div()
        .flex()
        .items_center()
        .gap_2()
        .typography(TextSize::Ui, cx)
        .text_color(colors.color(Color::Default))
        .child(AgentMark::new(AgentKind::ClaudeCode))
        .child(AGENT_NAME)
        .child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .typography(TextSize::Meta, cx)
                .text_color(meta_color)
                .when(working, |meta| {
                    meta.child(icon(SPINNER_ICON, IconSize::XSmall, meta_color))
                })
                .child(
                    div()
                        .flex()
                        .gap_1()
                        .when(!meta.is_empty(), |line| line.child(meta))
                        .children(model),
                ),
        )
        .into_any_element()
}

/// A block of the reply, row `index` of `conversation`, as Markdown.
fn prose(conversation: Conversation, index: usize, text: String, cx: &App) -> AnyElement {
    let colors = cx.colors();
    div()
        .map(|reply| match conversation {
            Conversation::Thread => reply.typography(TextSize::Prose, cx),
            Conversation::Subagent => reply
                .typography(TextSize::Ui, cx)
                .line_height(SUBAGENT_LINE_HEIGHT),
        })
        .text_color(colors.color(Color::Default))
        .child(TextView::markdown((conversation.text_id(), index), text))
        .into_any_element()
}

/// The reply as it is written, with a caret at its end.
fn streaming(text: String, cx: &App) -> AnyElement {
    let colors = cx.colors();
    div()
        .typography(TextSize::Prose, cx)
        .text_color(colors.color(Color::Default))
        .child(text)
        .child(
            div()
                .w(px(1.5))
                .h(px(17.))
                .ml(px(2.))
                .bg(colors.color(Color::Default)),
        )
        .flex()
        .flex_wrap()
        .items_end()
        .into_any_element()
}

/// A tool's output, in a code well.
fn output(text: String, tone: Option<Tone>, cx: &App) -> AnyElement {
    let colors = cx.colors();
    let color = tone.map_or(colors.color(Color::Secondary), |tone| colors.tone(tone));
    well(cx)
        .children(text.lines().map(|line| {
            div()
                .px_3()
                .whitespace_nowrap()
                .text_color(color)
                .child(if line.is_empty() { " " } else { line }.to_owned())
        }))
        .into_any_element()
}

/// An edit's change: the lines it removes, then those it adds, tinted.
fn change(removed: Vec<String>, added: Vec<String>, cx: &App) -> AnyElement {
    let colors = cx.colors();
    let line = |text: String, sign: &'static str, background, color| {
        div()
            .px_3()
            .flex()
            .gap_2()
            .bg(background)
            .whitespace_nowrap()
            .child(div().w(px(10.)).flex_none().text_color(color).child(sign))
            .child(
                div()
                    .text_color(colors.text_code)
                    .child(if text.is_empty() {
                        " ".to_owned()
                    } else {
                        text
                    }),
            )
    };
    well(cx)
        .children(
            removed
                .into_iter()
                .map(|text| line(text, "−", colors.deleted_background, colors.deleted_gutter)),
        )
        .children(
            added
                .into_iter()
                .map(|text| line(text, "+", colors.added_background, colors.added_gutter)),
        )
        .into_any_element()
}

fn well(cx: &App) -> gpui::Div {
    let colors = cx.colors();
    div()
        .py_2()
        .overflow_hidden()
        .rounded(Radius::Block.px())
        .border_1()
        .border_color(colors.border_variant)
        .bg(colors.window_background)
        .typography(TextSize::CodeSmall, cx)
}

/// A line across the conversation, with what it marks in the middle.
fn marker(text: String, cx: &App) -> AnyElement {
    let colors = cx.colors();
    let rule = || div().flex_1().h(px(1.)).bg(colors.border_variant);
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .typography(TextSize::Meta, cx)
        .text_color(colors.color(Color::Muted))
        .child(rule())
        .child(text)
        .child(rule())
        .into_any_element()
}

/// How a turn stopped, or what it waits for: a dot in its tone, a title,
/// what it means, its Retry if it has one, and the lines under it in a
/// code well.
fn notice(
    tone: Option<Tone>,
    title: String,
    detail: String,
    lines: Vec<String>,
    lines_label: Option<String>,
    action: Option<AnyElement>,
    cx: &App,
) -> AnyElement {
    let colors = cx.colors();
    let dot_color = tone.map_or(colors.color(Color::Muted), |tone| colors.tone(tone));
    let label = lines_label.map(|label| {
        div()
            .px_3()
            .pb_1()
            .typography(TextSize::Hint, cx)
            .text_color(colors.color(Color::Placeholder))
            .child(label)
    });
    let well = (!lines.is_empty()).then(|| {
        div()
            .px_3()
            .pb_3()
            .child(
                well(cx)
                    .children(label)
                    .children(lines.into_iter().map(|line| {
                        div()
                            .px_3()
                            .whitespace_nowrap()
                            .text_color(colors.color(Color::Muted))
                            .child(line)
                    })),
            )
    });
    div()
        .flex()
        .flex_col()
        .rounded(Radius::Block.px())
        .border_1()
        .border_color(colors.border_variant)
        .child(
            div()
                .pl_3()
                // The canvas's 6 at the button's end, else 12.
                .pr(if action.is_some() { px(6.) } else { px(12.) })
                .py(px(10.))
                .flex()
                .items_center()
                .gap(px(10.))
                .child(div().size(px(8.)).flex_none().rounded_full().bg(dot_color))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .typography(TextSize::Ui, cx)
                                .text_color(colors.color(Color::Default))
                                .child(title),
                        )
                        .when(!detail.is_empty(), |text| {
                            text.child(
                                div()
                                    .typography(TextSize::Meta, cx)
                                    .text_color(colors.color(Color::Muted))
                                    .child(detail),
                            )
                        }),
                )
                .children(action),
        )
        .children(well)
        .into_any_element()
}
