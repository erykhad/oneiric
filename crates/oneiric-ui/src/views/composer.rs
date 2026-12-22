//! The composers (board 7, ADR 0025): the draft's, whose text is a new
//! thread's first message, and the selected thread's. A raised box with
//! what is attached as chips over the field, and under it a toolbar: at its
//! start what adds to the message (`+` files, `@` mentions, `/` commands),
//! the permission mode and, for a draft in a repository, the issue it
//! starts from; at its end the model with how hard it thinks, how full the
//! thread's context is, and Send or Stop. Typing `@` or `/` opens a list
//! over the box, which the field's own keys move through.
//!
//! The words, the chips and the lists' rows come from
//! [`crate::view_model::composer`]; the view draws them, waits for typing
//! to pause before it searches, and emits [`WorkspaceEvent`]s.

use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnyElement, App, AppContext as _, ClipboardEntry, ClipboardItem, Context, Entity,
    ExternalPaths, Focusable as _, InteractiveElement as _, IntoElement, ParentElement,
    PathPromptOptions, Pixels, Role, ScrollStrategy, StatefulInteractiveElement as _, Styled,
    Window, deferred, div, px, relative, svg, uniform_list,
};
use gpui_component::input::{
    Enter, Escape, IndentInline, InlineToken, InputToken, MoveDown, MoveUp, Textarea,
    TextareaState, ToggleCodeActions,
};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::progress::ProgressCircle;
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, Sizable as _};
use oneiric_protocol::composer::WireSlashCommand;
use oneiric_protocol::{ThreadId, WireApprovalDecision, WirePermissionMode};

use super::{
    COMPOSER_FIELD_BOTTOM, COMPOSER_FIELD_TOP, COMPOSER_FIELD_X, COMPOSER_HINT_HEIGHT,
    COMPOSER_TOOLBAR_HEIGHT, COMPOSER_TOOLBAR_X, KEY_CONTEXT, SEND_ICON, SEND_MESSAGE_LABEL,
    SHIELD_ICON, STOP_TURN_LABEL, StopTurn, TERMINAL_ICON, WorkspaceEvent, WorkspaceView, X_ICON,
    described_item, setup,
};
use crate::components::{AgentMark, IconButton, MenuTrigger, SendButton, StopButton, TriggerFace};
use crate::elements::{Accessible as _, Tag, selector};
use crate::theme::{
    ActiveColors as _, Color, ControlSize, Elevation, IconSize, Radius, StyledTypography as _,
    TextSize,
};
use crate::view_model::composer::{
    Chip, ChipKind, ComposerList, MentionRow, MentionSearch, Suggestion, Suggestions,
    attachment_at, origin_note,
};
use crate::view_model::start_from::StartList;
use crate::view_model::{AgentKind, MESSAGE_PLACEHOLDER, NEW_THREAD_LABEL, TASK_PLACEHOLDER, Tone};

/// A draft's choice of what its thread runs.
const RUNS_CLAUDE_LABEL: &str = "Claude";
const RUNS_TERMINAL_LABEL: &str = "Terminal";
const RUNS_MENU_WIDTH: Pixels = px(260.);
const REMOVE_EXCERPT_LABEL: &str = "Leave out";
const PLUS_ICON: &str = "icons/plus.svg";
const AT_ICON: &str = "icons/at-sign.svg";
const SLASH_ICON: &str = "icons/slash.svg";
const ATTACH_LABEL: &str = "Attach files";
const MENTION_LABEL: &str = "Mention a file or issue";
const COMMANDS_LABEL: &str = "Commands and skills";
/// The headings in the model picker's menu, once it offers levels too.
const MODEL_HEADING: &str = "Model";
const EFFORT_HEADING: &str = "Effort";
/// The keys that send and that start a line, as the hint names them.
const SEND_KEY: &str = "Enter";
const SEND_HINT: &str = " send · ";
const NEW_LINE_KEY: &str = "Shift Enter";
const NEW_LINE_HINT: &str = " new line";
/// The rows the field has empty, and how many it grows to before it
/// scrolls.
const FIELD_ROWS: (usize, usize) = (2, 12);
/// What an extra small textarea leaves beside its text.
const FIELD_INSET: Pixels = px(4.);
/// The design's chip: 22 tall, its icon 11, its button 16.
const CHIP_HEIGHT: Pixels = px(22.);
const CHIP_ICON: Pixels = px(11.);
const CHIP_REMOVE: Pixels = px(16.);
const CHIP_REMOVE_ICON: Pixels = px(9.);
const CHIP_MAX_WIDTH: Pixels = px(260.);
/// The ring that shows how full the context is.
const RING_SIZE: Pixels = px(14.);
/// The open list: its rows, and how much of it shows before it scrolls.
const LIST_ROW_HEIGHT: Pixels = px(28.);
const LIST_ROWS: usize = 10;
const LIST_MAX_WIDTH: Pixels = px(560.);
const LIST_GAP: Pixels = px(6.);
/// How long typing must pause before the daemon is asked: a search costs
/// the user a `gh` call.
const SEARCH_PAUSE: Duration = Duration::from_millis(200);
/// The longest a key held down waits before it repeats (Windows' slowest
/// setting).
const KEY_REPEAT: Duration = Duration::from_secs(1);

/// Which of the two composers: the draft's, whose text is a new thread's
/// first message, or the selected thread's, whose text is a message to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ComposerKind {
    Draft {
        /// Whether the thread is to work in a new worktree; `None` with
        /// no git repository (in no project, say), which has neither that
        /// nor issues to offer.
        worktree: Option<bool>,
    },
    Message,
}

/// A composer's field.
pub(super) fn field(
    placeholder: &'static str,
    window: &mut Window,
    cx: &mut App,
) -> Entity<TextareaState> {
    cx.new(|cx| {
        TextareaState::new(window, cx)
            .auto_grow(FIELD_ROWS.0, FIELD_ROWS.1)
            .placeholder(placeholder)
    })
}

/// The icon of what a chip or a row stands for.
fn chip_icon(kind: ChipKind) -> &'static str {
    match kind {
        ChipKind::File => "icons/file.svg",
        ChipKind::Folder => "icons/folder.svg",
        ChipKind::Image => "icons/image.svg",
        ChipKind::Issue => "icons/circle.svg",
        ChipKind::PullRequest => "icons/git-pull-request.svg",
    }
}

/// `chip` as the design draws it, `remove` at its end if it can be taken
/// off. `id` tells it from the others on the screen.
pub(super) fn chip(id: String, chip: &Chip, remove: Option<AnyElement>, cx: &App) -> AnyElement {
    let colors = cx.colors();
    let icon_color = match chip.kind {
        ChipKind::Issue => colors.tone(Tone::Warning),
        ChipKind::PullRequest => colors.tone(Tone::Success),
        ChipKind::File | ChipKind::Folder | ChipKind::Image => colors.color(Color::Muted),
    };
    let tooltip = chip.tooltip.clone();
    div()
        .id(id)
        .h(CHIP_HEIGHT)
        .max_w(CHIP_MAX_WIDTH)
        .flex()
        .items_center()
        .gap(px(5.))
        .pl_1p5()
        .pr(if remove.is_some() { px(2.) } else { px(6.) })
        .rounded(Radius::Control.px())
        .bg(colors.window_background)
        .typography(TextSize::Meta, cx)
        .text_color(if chip.saving {
            colors.color(Color::Placeholder)
        } else {
            colors.color(Color::Secondary)
        })
        .child(
            svg()
                .flex_none()
                .path(chip_icon(chip.kind))
                .size(CHIP_ICON)
                .text_color(icon_color),
        )
        .child(div().min_w_0().truncate().child(chip.label.clone()))
        .children(remove)
        .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
        .into_any_element()
}

impl WorkspaceView {
    /// The shown composer's field.
    fn shown_field(&self) -> &Entity<TextareaState> {
        if self.model.selected_thread().is_some() {
            &self.message
        } else {
            &self.composer
        }
    }

    fn shown_text(&self, cx: &App) -> String {
        self.shown_field().read(cx).value().to_string()
    }

    /// Each thread keeps what was typed for it: another one selected takes
    /// the field over.
    pub(super) fn sync_message_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(selected) = self.model.selected_thread() else {
            return;
        };
        if self.message_of == Some(selected) {
            return;
        }
        let Some(previous) = self.message_of.replace(selected) else {
            return;
        };
        let typed = self.message.read(cx).content();
        if typed.text().is_empty() {
            self.message_drafts.remove(&previous);
        } else {
            self.message_drafts.insert(previous, typed);
        }
        let kept = self.message_drafts.remove(&selected);
        self.message.update(cx, |input, cx| match kept {
            Some(kept) => input.set_value(kept, window, cx),
            None => input.set_value("", window, cx),
        });
    }

    /// What was typed for thread `thread_id` and not sent.
    pub(super) fn message_text_of(&self, thread_id: ThreadId, cx: &App) -> String {
        if self.message_of.is_none_or(|shown| shown == thread_id) {
            self.message_text(cx)
        } else {
            self.message_drafts
                .get(&thread_id)
                .map(|kept| kept.text().to_string())
                .unwrap_or_default()
        }
    }

    /// Put `text` back in thread `thread_id`'s composer.
    pub(super) fn restore_message(
        &mut self,
        thread_id: ThreadId,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.message_of.is_none_or(|shown| shown == thread_id) {
            self.set_message_text(text, window, cx);
        } else {
            self.message_drafts.insert(thread_id, text.into());
        }
    }

    /// A composer's words changed: its list opens, narrows down or closes.
    pub(super) fn composer_changed(
        &mut self,
        field: &Entity<TextareaState>,
        cx: &mut Context<Self>,
    ) {
        if field == self.shown_field() {
            let (text, cursor) = {
                let field = field.read(cx);
                (field.value().to_string(), field.cursor())
            };
            match self.model.composer_typed(&text, cursor) {
                Some(ComposerList::Mentions) => self.search_mentions(cx),
                Some(ComposerList::Commands) => {
                    if let Some((id, place)) = self.model.open_commands() {
                        cx.emit(WorkspaceEvent::ListCommands { id, place });
                    }
                }
                None => {}
            }
            self.suggestions_scroll
                .scroll_to_item(0, ScrollStrategy::Top);
        }
        cx.notify();
    }

    /// Search for what is typed after the `@`: at once when the list has
    /// just opened, else once typing pauses.
    fn search_mentions(&mut self, cx: &mut Context<Self>) {
        let Some(query) = self.model.composer().typed_query().map(str::to_owned) else {
            return;
        };
        if query.is_empty() {
            self.send_mention_search("", cx);
            return;
        }
        self._mention_timer = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_PAUSE).await;
            let _ = this.update(cx, |this, cx| {
                if this.model.composer().typed_query() == Some(query.as_str()) {
                    this.send_mention_search(&query, cx);
                    cx.notify();
                }
            });
        });
    }

    fn send_mention_search(&mut self, query: &str, cx: &mut Context<Self>) {
        let place = self.model.place();
        let (searches, project) = self.model.search_mentions(query);
        for search in searches {
            match search {
                MentionSearch::Files { id, query } => {
                    cx.emit(WorkspaceEvent::FindFiles { id, place, query });
                }
                MentionSearch::GitHub { id, kind, query } => {
                    if let Some(project_id) = project {
                        cx.emit(WorkspaceEvent::FindStartPoints {
                            search: id,
                            project_id,
                            kind,
                            query,
                        });
                    }
                }
            }
        }
    }

    /// Up or Down in the field: move through the open list.
    fn move_in_list(&mut self, forward: bool, cx: &mut Context<Self>) {
        if !self.model.highlight_next(forward) {
            return;
        }
        if let Some(row) = self.model.suggestions().and_then(|list| list.highlighted) {
            self.suggestions_scroll
                .scroll_to_item(row, ScrollStrategy::Nearest);
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Enter in the field: it chooses from the open list, or allows the
    /// tool call that waits while nothing is typed; `true` if it did
    /// either, or must do nothing.
    fn enter_in_field(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.model.command_typed_out() && self.choose_suggestion(None, window, cx) {
            self.key_repeats(cx);
            return true;
        }
        if self.model.mentions_pending() {
            return true;
        }
        self.model.composer_mut().close_list();
        // Held down after sending, it must not go on to answer what comes
        // up: a tool call, a plan, the queue.
        let repeats = self.key_repeats(cx);
        if self.nothing_written(cx) && repeats {
            return true;
        }
        self.answer_shown(WireApprovalDecision::Allow, cx)
    }

    /// Whether this Enter or Esc comes so soon after the last that the key
    /// may be held down. Called for each, so a held one never ends.
    fn key_repeats(&mut self, cx: &mut Context<Self>) -> bool {
        let now = cx.background_executor().now();
        self.last_answer_key
            .replace(now)
            .is_some_and(|last| now.saturating_duration_since(last) < KEY_REPEAT)
    }

    /// Whether the shown composer has no words and nothing attached.
    fn nothing_written(&self, cx: &App) -> bool {
        self.shown_text(cx).is_empty() && !self.model.has_attachments()
    }

    /// Answer the oldest tool call that waits, as its card's keys do:
    /// only while nothing is typed or attached.
    pub(super) fn answer_by_key(
        &mut self,
        decision: WireApprovalDecision,
        cx: &mut Context<Self>,
    ) -> bool {
        !self.key_repeats(cx) && self.answer_shown(decision, cx)
    }

    fn answer_shown(&mut self, decision: WireApprovalDecision, cx: &mut Context<Self>) -> bool {
        if !self.nothing_written(cx) {
            return false;
        }
        let Some(request_id) = self.model.approval_by_key() else {
            return false;
        };
        self.answer_approval(&request_id, decision, cx);
        true
    }

    /// Put row `row` of the open list, or the highlighted one, in the
    /// field's words.
    fn choose_suggestion(
        &mut self,
        row: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(chosen) = self.model.choose_suggestion(row) else {
            return false;
        };
        self.shown_field().clone().update(cx, |field, cx| {
            let spaced = field
                .value()
                .get(chosen.range.end..)
                .is_some_and(|rest| rest.starts_with(char::is_whitespace));
            let token = chosen.label.map(|label| {
                InlineToken::new(chosen.text.clone(), chosen.text.clone()).with_label(label)
            });
            let placed = token.is_some_and(|token| {
                field
                    .replace_range_with_token(chosen.range.clone(), token, window, cx)
                    .is_ok()
            });
            if !placed {
                field.set_selected_range(chosen.range, cx);
                field.replace(chosen.text, window, cx);
            }
            if !spaced {
                field.insert(" ", window, cx);
            }
            field.focus(window, cx);
        });
        cx.notify();
        true
    }

    /// Type `text` where the cursor is in the shown composer, as a user
    /// would: a list may open (for gallery fixtures).
    pub fn type_in_composer(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.shown_field().clone().update(cx, |field, cx| {
            field.insert(text.to_owned(), window, cx);
        });
    }

    /// The `@` button: type one where the cursor is, which opens the list.
    fn type_mention(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.shown_field().clone().update(cx, |field, cx| {
            let in_word = field
                .value()
                .get(..field.cursor())
                .and_then(|before| before.chars().next_back())
                .is_some_and(|last| !last.is_whitespace());
            field.focus(window, cx);
            if in_word {
                field.insert(" ", window, cx);
            }
            field.insert("@", window, cx);
        });
    }

    /// The `/` button: type one at the start, where a command goes.
    fn type_command(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.shown_field().clone().update(cx, |field, cx| {
            field.focus(window, cx);
            field.set_selected_range(0..0, cx);
            field.insert("/", window, cx);
        });
    }

    /// The `+` button: pick files and images with the platform's dialog.
    /// They are on this machine, which is the daemon's while the daemon
    /// serves loopback only.
    fn pick_attachments(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let of = self.model.selection();
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(ATTACH_LABEL.into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            // The view may be gone by the time the dialog closes.
            let _ = this.update(cx, |this, cx| {
                for path in paths {
                    let path = path.to_string_lossy();
                    this.model.composer_mut().attach(of, attachment_at(&path));
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Attach the files and folders `paths` to the shown composer: they
    /// were dropped on it, or copied and pasted.
    pub fn attach_paths(&mut self, paths: &ExternalPaths, cx: &mut Context<Self>) {
        if !self.model.takes_attachments() {
            return;
        }
        let of = self.model.selection();
        for path in paths.paths() {
            let path = path.to_string_lossy();
            self.model.composer_mut().attach(of, attachment_at(&path));
        }
        cx.notify();
    }

    /// A paste into the shown composer: copied files are attached, and an
    /// image once the daemon has kept it. `false` for words, which the
    /// field takes itself (a copied cell is words and a picture of them).
    pub(super) fn paste(&mut self, item: &ClipboardItem, cx: &mut Context<Self>) -> bool {
        let entries = item.entries();
        if !self.model.takes_attachments() {
            return false;
        }
        if entries
            .iter()
            .any(|entry| matches!(entry, ClipboardEntry::String(_)))
        {
            return false;
        }
        for entry in entries {
            match entry {
                ClipboardEntry::ExternalPaths(paths) => self.attach_paths(paths, cx),
                ClipboardEntry::Image(image) => {
                    let of = self.model.selection();
                    let id = self.model.composer_mut().paste_image(of);
                    cx.emit(WorkspaceEvent::SaveImage {
                        id,
                        media_type: image.format.mime_type().to_owned(),
                        bytes: image.bytes.clone(),
                    });
                }
                ClipboardEntry::String(_) => {}
            }
        }
        cx.notify();
        !entries.is_empty()
    }

    fn remove_attachment(&mut self, id: u64, cx: &mut Context<Self>) {
        let of = self.model.selection();
        self.model.composer_mut().remove(of, id);
        cx.notify();
    }

    fn choose_mode(&mut self, mode: WirePermissionMode, cx: &mut Context<Self>) {
        let submitted = self.model.choose_mode(mode);
        self.emit_submitted(submitted, cx);
    }

    fn choose_effort(&mut self, effort: Option<&str>, cx: &mut Context<Self>) {
        let submitted = self.model.choose_effort(effort);
        self.emit_submitted(submitted, cx);
    }

    /// The composer `kind`: its box, its edge in the accent while it has
    /// focus, over where a project's draft works and from which branch, or
    /// which keys send.
    pub(super) fn render_composer(
        &self,
        kind: ComposerKind,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        // A new worktree's setup, over the composer, while it lists steps.
        let setup = match kind {
            ComposerKind::Message => self.model.setup_steps(),
            ComposerKind::Draft { .. } => None,
        }
        .map(|steps| setup::setup_steps(steps, cx));
        // What a draft with a git repository starts from, and where.
        let (issue, place) = match kind {
            ComposerKind::Draft {
                worktree: Some(worktree),
            } => (
                Some(self.render_start_list(StartList::Issues, cx)),
                Some(self.render_draft_place(worktree, cx)),
            ),
            ComposerKind::Draft { worktree: None } | ComposerKind::Message => (None, None),
        };
        let queue = match kind {
            ComposerKind::Message => self.model.selected_queue(),
            ComposerKind::Draft { .. } => None,
        }
        .map(|queue| self.render_queue(queue, cx).into_any_element());
        let runs_in_terminal = self.draft_runs_in_terminal(kind);
        let chips = (!runs_in_terminal).then(|| self.render_chips(cx)).flatten();
        let excerpts = (kind == ComposerKind::Message)
            .then(|| self.render_excerpts(cx))
            .flatten();
        let issue = issue.filter(|_| !runs_in_terminal);
        let list = self
            .model
            .suggestions()
            .map(|shown| self.render_suggestions(shown, cx));
        let field = self.render_field(kind, cx);
        let toolbar = self.render_toolbar(kind, issue, cx);
        let input = match kind {
            ComposerKind::Draft { .. } => &self.composer,
            ComposerKind::Message => &self.message,
        };
        let focused = input.read(cx).focus_handle(cx).is_focused(window);
        let hint = place.unwrap_or_else(|| self.render_hint(kind, cx));
        let colors = cx.colors();
        div()
            .flex()
            .flex_col()
            .when_some(setup, |composer, steps| {
                composer.child(div().pb_2().child(steps))
            })
            .child(
                div().relative().children(list).child(
                    div()
                        .rounded(Radius::Surface.px())
                        .bg(colors.surface_raised)
                        .border_1()
                        .border_color(if focused {
                            colors.accent
                        } else {
                            colors.border_variant
                        })
                        .overflow_hidden()
                        .children(queue)
                        .children(chips)
                        .children(excerpts)
                        .child(field)
                        .child(toolbar),
                ),
            )
            .child(hint)
    }

    /// What a draft's thread runs: Claude, or a program in a terminal.
    fn render_runs(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let in_terminal = self.model.draft_in_terminal();
        let view = cx.entity().downgrade();
        let label = if in_terminal {
            RUNS_TERMINAL_LABEL
        } else {
            RUNS_CLAUDE_LABEL
        };
        MenuTrigger::new(
            Tag::new(selector::DRAFT_RUNS, Role::Button, label),
            TriggerFace::Picker,
        )
        .dropdown_menu(move |menu, _, _| {
            [
                (RUNS_CLAUDE_LABEL, "A conversation", false),
                (
                    RUNS_TERMINAL_LABEL,
                    "Any agent’s own program, or a shell",
                    true,
                ),
            ]
            .into_iter()
            .fold(
                menu.min_w(RUNS_MENU_WIDTH),
                |menu, (label, about, value)| {
                    let view = view.clone();
                    menu.item(
                        PopupMenuItem::element(move |_, cx| {
                            div().flex().flex_col().child(label).child(
                                div()
                                    .typography(TextSize::Meta, cx)
                                    .text_color(cx.colors().text_muted)
                                    .child(about),
                            )
                        })
                        .accessibility_label(label)
                        .checked(value == in_terminal)
                        .on_click(move |_, window, cx| {
                            let _ = view.update(cx, |this, cx| {
                                this.run_in_terminal(value, window, cx);
                            });
                        }),
                    )
                },
            )
        })
    }

    /// Choose whether the draft's thread runs a program in a terminal: its
    /// composer then takes the command.
    pub fn run_in_terminal(
        &mut self,
        in_terminal: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model.set_draft_in_terminal(in_terminal);
        let focus = self.composer.focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    /// The terminal output that goes with the next message (board 2): a
    /// chip each, which takes it off.
    fn render_excerpts(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let thread_id = self.model.selected_thread()?;
        let labels: Vec<String> = self
            .model
            .terminals()
            .attached(thread_id)
            .iter()
            .map(|excerpt| excerpt.label())
            .collect();
        if labels.is_empty() {
            return None;
        }
        let colors = cx.colors();
        let chips = labels.into_iter().enumerate().map(|(index, label)| {
            div()
                .h(px(22.))
                .max_w_full()
                .pl_1p5()
                .flex()
                .items_center()
                .gap(px(5.))
                .rounded(Radius::Control.px())
                .bg(colors.element_background)
                .typography(TextSize::Meta, cx)
                .text_color(colors.color(Color::Secondary))
                .child(
                    Icon::empty()
                        .path(TERMINAL_ICON)
                        .size(IconSize::XSmall.px()),
                )
                .child(div().min_w_0().truncate().child(label.clone()))
                .child(
                    IconButton::new(
                        Tag::new(
                            selector::excerpt_remove(index),
                            Role::Button,
                            REMOVE_EXCERPT_LABEL,
                        ),
                        Icon::empty().path(X_ICON),
                    )
                    .control_size(ControlSize::Chip)
                    .icon_size(IconSize::XSmall)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.model.terminals_mut().detach(thread_id, index);
                        cx.notify();
                    })),
                )
                .tagged(Tag::new(selector::excerpt(index), Role::ListItem, label))
        });
        Some(
            div()
                .flex()
                .flex_wrap()
                .gap_1()
                .px(COMPOSER_FIELD_X)
                .pt(COMPOSER_FIELD_TOP)
                .children(chips),
        )
    }

    /// What is attached, over the field.
    fn render_chips(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let chips = self.model.composer().chips(self.model.selection());
        if chips.is_empty() {
            return None;
        }
        let hover = cx.colors().ghost_element_hover;
        let chips: Vec<AnyElement> = chips
            .into_iter()
            .map(|shown| {
                let id = shown.id;
                let label = format!("Remove {}", shown.label);
                let remove = div()
                    .id(selector::remove_attachment(id))
                    .flex_none()
                    .size(CHIP_REMOVE)
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(Radius::Control.px())
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover))
                    .child(
                        svg()
                            .path(X_ICON)
                            .size(CHIP_REMOVE_ICON)
                            .text_color(cx.colors().color(Color::Placeholder)),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.remove_attachment(id, cx)))
                    .tagged(Tag::new(
                        selector::remove_attachment(id),
                        Role::Button,
                        label,
                    ));
                chip(
                    selector::attachment(id),
                    &shown,
                    Some(remove.into_any_element()),
                    cx,
                )
            })
            .collect();
        Some(
            div()
                .flex()
                .flex_wrap()
                .gap_1()
                .pt(COMPOSER_FIELD_TOP)
                .px_3()
                .children(chips)
                .into_any_element(),
        )
    }

    /// The field, and the keys it gives to the open list, to a question
    /// that waits and to a tool call's card.
    fn render_field(&self, kind: ComposerKind, cx: &mut Context<Self>) -> AnyElement {
        let (input, tag) = match kind {
            ComposerKind::Draft { .. } => (
                &self.composer,
                Tag::new(
                    selector::COMPOSER_INPUT,
                    Role::MultilineTextInput,
                    TASK_PLACEHOLDER,
                ),
            ),
            ComposerKind::Message => (
                &self.message,
                Tag::new(
                    selector::MESSAGE_INPUT,
                    Role::MultilineTextInput,
                    MESSAGE_PLACEHOLDER,
                ),
            ),
        };
        let view = cx.entity().downgrade();
        div()
            .px(COMPOSER_FIELD_X - FIELD_INSET)
            .pt(COMPOSER_FIELD_TOP)
            .pb(COMPOSER_FIELD_BOTTOM)
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.move_in_list(false, cx)))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.move_in_list(true, cx)))
            .capture_action(cx.listener(|this, _: &IndentInline, window, cx| {
                // With no list open, Tab moves on as it does elsewhere.
                if this.choose_suggestion(None, window, cx) {
                    cx.stop_propagation();
                }
            }))
            // Shift+Enter starts a line; Enter never does.
            .capture_action(cx.listener(move |this, enter: &Enter, window, cx| {
                if enter.shift {
                    return;
                }
                cx.stop_propagation();
                if !this.enter_in_field(window, cx) {
                    this.send(kind, window, cx);
                }
            }))
            // The field's own meaning for Ctrl+. would come first.
            .capture_action(cx.listener(|this, _: &ToggleCodeActions, window, cx| {
                cx.stop_propagation();
                this.stop_turn(&StopTurn, window, cx);
            }))
            .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                if this.model.suggestions().is_some() {
                    this.model.composer_mut().close_list();
                    cx.notify();
                    cx.stop_propagation();
                } else if this.answer_by_key(WireApprovalDecision::Deny, cx) {
                    cx.stop_propagation();
                }
            }))
            // A number typed into the empty composer while a question
            // waits chooses that option (board 25's "Press 1–3").
            .when(kind == ComposerKind::Message, |field| {
                field.capture_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                    let plain = !event.keystroke.modifiers.modified();
                    if plain && this.choose_by_key(&event.keystroke.key, cx) {
                        cx.stop_propagation();
                    }
                }))
            })
            .child(
                Textarea::new(input)
                    .appearance(false)
                    // Its text lines up with the box's inset.
                    .xsmall()
                    .typography(TextSize::Prose, cx)
                    .token(|token, _, _| {
                        let kind = if token.token().text().starts_with('#') {
                            ChipKind::Issue
                        } else {
                            ChipKind::File
                        };
                        InputToken::new(token).icon(Icon::empty().path(chip_icon(kind)))
                    })
                    .on_paste(move |item, _, cx| {
                        view.update(cx, |this, cx| this.paste(item, cx))
                            .unwrap_or(false)
                    })
                    .tagged(tag),
            )
            .into_any_element()
    }

    /// The row under the field.
    fn render_toolbar(
        &self,
        kind: ComposerKind,
        issue: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let button = |selector: &'static str, label: &'static str, icon: &'static str| {
            IconButton::new(
                Tag::new(selector, Role::Button, label),
                Icon::empty().path(icon),
            )
            .tooltip(label)
        };
        let attach = button(selector::ATTACH_BUTTON, ATTACH_LABEL, PLUS_ICON)
            .on_click(cx.listener(|this, _, window, cx| this.pick_attachments(window, cx)));
        let mention = button(selector::MENTION_BUTTON, MENTION_LABEL, AT_ICON)
            .on_click(cx.listener(|this, _, window, cx| this.type_mention(window, cx)));
        let commands = button(selector::COMMANDS_BUTTON, COMMANDS_LABEL, SLASH_ICON)
            .on_click(cx.listener(|this, _, window, cx| this.type_command(window, cx)));
        let divider = div()
            .flex_none()
            .w(px(1.))
            .h(px(14.))
            .mx_1p5()
            .bg(cx.colors().border_variant);
        let mode = self.render_mode_picker(cx);
        let model = self.render_model_picker(cx);
        let ring = (kind == ComposerKind::Message)
            .then(|| self.render_context(cx))
            .flatten();
        let send = self.render_send(kind, cx);
        let runs = matches!(kind, ComposerKind::Draft { .. }).then(|| self.render_runs(cx));
        // What goes with a message, or says how Claude runs, is nothing to
        // a program in a terminal.
        let to_claude = !self.draft_runs_in_terminal(kind);
        // In a narrow pane what does not fit goes on a row of its own.
        div()
            .min_h(COMPOSER_TOOLBAR_HEIGHT)
            .px(COMPOSER_TOOLBAR_X)
            .py(COMPOSER_TOOLBAR_X)
            .flex()
            .flex_wrap()
            .items_center()
            .gap_0p5()
            .children(runs)
            .when(to_claude, |toolbar| {
                toolbar
                    .child(attach)
                    .child(mention)
                    .child(commands)
                    .child(divider)
                    .child(mode)
            })
            .children(issue)
            .child(
                div()
                    .ml_auto()
                    .flex()
                    .items_center()
                    .gap_0p5()
                    .children(model.filter(|_| to_claude))
                    .children(ring)
                    .child(div().flex_none().ml_1p5().child(send)),
            )
            .into_any_element()
    }

    /// Whether `kind` is a draft whose thread runs a program in a terminal.
    fn draft_runs_in_terminal(&self, kind: ComposerKind) -> bool {
        matches!(kind, ComposerKind::Draft { .. }) && self.model.draft_in_terminal()
    }

    /// Send what composer `kind` holds.
    fn send(&mut self, kind: ComposerKind, window: &mut Window, cx: &mut Context<Self>) {
        match kind {
            ComposerKind::Draft { .. } => self.submit(window, cx),
            ComposerKind::Message => self.submit_message(window, cx),
        }
    }

    /// Send, or Stop while the thread runs a turn (Enter still sends what
    /// is typed).
    fn render_send(&self, kind: ComposerKind, cx: &mut Context<Self>) -> AnyElement {
        if kind == ComposerKind::Message && self.model.selected_running() {
            return StopButton::new(Tag::new(
                selector::STOP_TURN_BUTTON,
                Role::Button,
                STOP_TURN_LABEL,
            ))
            .tooltip_with_action(STOP_TURN_LABEL, &StopTurn, KEY_CONTEXT)
            .on_click(cx.listener(|this, _, window, cx| this.stop_turn(&StopTurn, window, cx)))
            .into_any_element();
        }
        let (tag, ready) = match kind {
            ComposerKind::Draft { .. } => (
                Tag::new(selector::NEW_THREAD_BUTTON, Role::Button, NEW_THREAD_LABEL),
                self.model.draft_ready(&self.composer_text(cx)),
            ),
            ComposerKind::Message => (
                Tag::new(
                    selector::SEND_MESSAGE_BUTTON,
                    Role::Button,
                    SEND_MESSAGE_LABEL,
                ),
                self.model.composer_can_send(&self.message_text(cx)),
            ),
        };
        SendButton::new(tag, Icon::empty().path(SEND_ICON))
            .ready(ready)
            .on_click(cx.listener(move |this, _, window, cx| this.send(kind, window, cx)))
            .into_any_element()
    }

    /// The permission mode in effect, on a button that opens the six.
    fn render_mode_picker(&self, cx: &mut Context<Self>) -> AnyElement {
        let choice = self.model.mode_choice();
        let view = cx.entity().downgrade();
        let tooltip = choice.tooltip;
        let options = choice.options;
        MenuTrigger::new(
            Tag::new(
                selector::MODE_PICKER,
                Role::Button,
                format!("Mode: {}", choice.label),
            ),
            TriggerFace::Picker,
        )
        .text(choice.label)
        .tone(choice.danger.then_some(Tone::Error))
        .icon(SHIELD_ICON)
        .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
        .dropdown_menu_with_anchor(Anchor::BottomLeft, move |menu, _, _| {
            options.iter().fold(
                menu.check_side(gpui_component::Side::Right),
                |menu, option| {
                    let view = view.clone();
                    let mode = option.mode;
                    menu.item(
                        described_item(option.label, Some(option.description.into()))
                            .checked(option.checked)
                            .on_click(move |_, _, cx| {
                                let _ = view.update(cx, |this, cx| this.choose_mode(mode, cx));
                            }),
                    )
                },
            )
        })
        .into_any_element()
    }

    /// The model the thread runs and how hard it thinks, on a button that
    /// opens the models and levels to choose from; nothing while no models
    /// are known.
    fn render_model_picker(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let choice = self.model.model_choice()?;
        let view = cx.entity().downgrade();
        let name = match &choice.effort {
            Some(effort) => format!("Model: {}, {effort} effort", choice.label),
            None => format!("Model: {}", choice.label),
        };
        let trigger = MenuTrigger::new(
            Tag::new(selector::MODEL_PICKER, Role::Button, name),
            TriggerFace::Picker,
        )
        .text(choice.label.clone())
        .note(choice.effort.clone())
        .leading(AgentMark::new(AgentKind::ClaudeCode));
        Some(
            trigger
                .dropdown_menu_with_anchor(Anchor::BottomRight, move |menu, _, _| {
                    let levels = !choice.efforts.is_empty();
                    let menu = menu
                        .check_side(gpui_component::Side::Right)
                        .when(levels, |menu| menu.label(MODEL_HEADING));
                    let menu = choice.options.iter().fold(menu, |menu, option| {
                        let view = view.clone();
                        let value = option.value.clone();
                        menu.item(
                            described_item(
                                option.label.clone(),
                                option.description.clone().map(Into::into),
                            )
                            .checked(option.checked)
                            .on_click(move |_, _, cx| {
                                let _ = view.update(cx, |this, cx| this.choose_model(&value, cx));
                            }),
                        )
                    });
                    let menu = menu.when(levels, |menu| menu.separator().label(EFFORT_HEADING));
                    choice.efforts.iter().fold(menu, |menu, option| {
                        let view = view.clone();
                        let value = option.value.clone();
                        menu.item(
                            described_item(option.label.clone(), None)
                                .checked(option.checked)
                                .on_click(move |_, _, cx| {
                                    let _ = view.update(cx, |this, cx| {
                                        this.choose_effort(value.as_deref(), cx);
                                    });
                                }),
                        )
                    })
                })
                .into_any_element(),
        )
    }

    /// How full the thread's context is: a ring, the numbers under the
    /// pointer.
    fn render_context(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let meter = self.model.context_meter()?;
        let colors = cx.colors();
        let color = meter
            .tone
            .map_or(colors.color(Color::Muted), |tone| colors.tone(tone));
        let tooltip = meter.label.clone();
        Some(
            div()
                .id(selector::CONTEXT_METER)
                .flex_none()
                .size(ControlSize::Small.height())
                .flex()
                .items_center()
                .justify_center()
                .child(
                    ProgressCircle::new("context-ring")
                        .value(meter.share * 100.)
                        .color(color)
                        .size(RING_SIZE),
                )
                .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
                .tagged(Tag::new(
                    selector::CONTEXT_METER,
                    Role::ProgressIndicator,
                    meter.label,
                ))
                .into_any_element(),
        )
    }

    /// Which keys send and start a line and, at the end, the worktree the
    /// thread works in.
    fn render_hint(&self, kind: ComposerKind, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.colors();
        let key = |key: &'static str| div().text_color(colors.color(Color::Muted)).child(key);
        div()
            .h(COMPOSER_HINT_HEIGHT)
            .px_1()
            .flex()
            .items_end()
            .justify_between()
            .gap_4()
            .typography(TextSize::Hint, cx)
            .text_color(colors.color(Color::Placeholder))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .child(key(SEND_KEY))
                    .child(SEND_HINT)
                    .child(key(NEW_LINE_KEY))
                    .child(NEW_LINE_HINT),
            )
            .children(
                (kind == ComposerKind::Message)
                    .then(|| self.model.worktree_hint())
                    .flatten()
                    .map(|hint| {
                        let tooltip = hint.tooltip.clone();
                        div()
                            .id(selector::WORKTREE_HINT)
                            .min_w_0()
                            .truncate()
                            .child(hint.text.clone())
                            .tooltip(move |window, cx| {
                                Tooltip::new(tooltip.clone()).build(window, cx)
                            })
                            .tagged(Tag::new(selector::WORKTREE_HINT, Role::Label, hint.text))
                    }),
            )
            .into_any_element()
    }

    /// The open list, over the composer's box.
    fn render_suggestions(&self, shown: Suggestions, cx: &mut Context<Self>) -> AnyElement {
        let label = match shown.list {
            ComposerList::Mentions => MENTION_LABEL,
            ComposerList::Commands => COMMANDS_LABEL,
        };
        let count = shown.rows.len();
        let (rows, highlighted) = (shown.rows, shown.highlighted);
        let list = (count > 0).then(|| {
            uniform_list(
                "composer-suggestions-rows",
                count,
                cx.processor(move |_, range: std::ops::Range<usize>, _, cx| {
                    range
                        .filter_map(|index| {
                            let row = rows.get(index)?;
                            Some(suggestion(index, row, highlighted == Some(index), cx))
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.suggestions_scroll)
            .h(LIST_ROW_HEIGHT * count.min(LIST_ROWS) as f32)
        });
        let colors = cx.colors();
        let note = shown.note.map(|note| {
            div()
                .px_2()
                .py_1p5()
                .typography(TextSize::Meta, cx)
                .text_color(colors.color(Color::Muted))
                .child(note)
        });
        let panel = div()
            .id(selector::SUGGESTIONS)
            .occlude()
            .p_1()
            .rounded(Radius::Surface.px())
            .border_1()
            .border_color(colors.border_variant)
            .bg(Elevation::Overlay.background(colors))
            .shadow(Elevation::Overlay.shadow(colors))
            .children(list)
            .children(note)
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.model.composer_mut().close_list();
                cx.notify();
            }))
            .tagged(Tag::new(selector::SUGGESTIONS, Role::ListBox, label));
        deferred(
            div()
                .absolute()
                .bottom(relative(1.))
                .left_0()
                .right_0()
                .max_w(LIST_MAX_WIDTH)
                .pb(LIST_GAP)
                .child(panel),
        )
        .with_priority(1)
        .into_any_element()
    }
}

/// Row `index` of the open list; a click chooses it.
fn suggestion(
    index: usize,
    row: &Suggestion,
    highlighted: bool,
    cx: &mut Context<WorkspaceView>,
) -> AnyElement {
    let colors = cx.colors();
    let (content, label) = match row {
        Suggestion::Heading(heading) => {
            return div()
                .h(LIST_ROW_HEIGHT)
                .px_2()
                .flex()
                .items_center()
                .typography(TextSize::Meta, cx)
                .text_color(colors.color(Color::Placeholder))
                .child(*heading)
                .into_any_element();
        }
        Suggestion::Mention(mention) => (mention_row(mention, cx), mention.label.clone()),
        Suggestion::Command(command) => (command_row(command, cx), format!("/{}", command.name)),
    };
    let hover = colors.ghost_element_hover;
    div()
        .id(selector::suggestion(index))
        .h(LIST_ROW_HEIGHT)
        .w_full()
        .px_2()
        .flex()
        .items_center()
        .gap_2()
        .rounded(Radius::Control.px())
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .when(highlighted, |row| row.bg(colors.element_selected))
        .typography(TextSize::Ui, cx)
        .children(content)
        .on_click(cx.listener(move |this, _, window, cx| {
            this.choose_suggestion(Some(index), window, cx);
        }))
        .tagged(Tag::new(
            selector::suggestion(index),
            Role::ListBoxOption,
            label,
        ))
        .into_any_element()
}

fn mention_row(mention: &MentionRow, cx: &App) -> Vec<AnyElement> {
    let colors = cx.colors();
    vec![
        svg()
            .flex_none()
            .path(chip_icon(mention.kind))
            .size(IconSize::XSmall.px())
            .text_color(colors.color(Color::Muted))
            .into_any_element(),
        div()
            .flex_none()
            .max_w(relative(0.7))
            .truncate()
            .child(mention.label.clone())
            .into_any_element(),
        div()
            .flex_1()
            .min_w_0()
            .truncate()
            .typography(TextSize::Meta, cx)
            .text_color(colors.color(Color::Placeholder))
            .child(mention.note.clone())
            .into_any_element(),
    ]
}

fn command_row(command: &WireSlashCommand, cx: &App) -> Vec<AnyElement> {
    let colors = cx.colors();
    let name = match &command.argument_hint {
        Some(hint) => format!("/{} {hint}", command.name),
        None => format!("/{}", command.name),
    };
    vec![
        div()
            .flex_none()
            .max_w(relative(0.5))
            .truncate()
            .typography(TextSize::CodeSmall, cx)
            .child(name)
            .into_any_element(),
        div()
            .flex_1()
            .min_w_0()
            .truncate()
            .typography(TextSize::Meta, cx)
            .text_color(colors.color(Color::Muted))
            .child(command.description.replace('\n', " "))
            .into_any_element(),
        div()
            .flex_none()
            .typography(TextSize::Meta, cx)
            .text_color(colors.color(Color::Placeholder))
            .child(origin_note(command.origin))
            .into_any_element(),
    ]
}
