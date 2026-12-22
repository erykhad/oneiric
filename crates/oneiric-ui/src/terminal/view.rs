//! A terminal the user can type into, select from and scroll.

use std::cell::Cell;
use std::ops::{Range, RangeInclusive};
use std::rc::Rc;
use std::time::Duration;

use alacritty_terminal::grid::Scroll;
use alacritty_terminal::index::{Point as GridPoint, Side};
use alacritty_terminal::term::TermMode;
use gpui::{
    Action, App, Bounds, ClipboardItem, Context, CursorStyle, EntityInputHandler, EventEmitter,
    FocusHandle, Focusable, InteractiveElement as _, IntoElement, KeyContext, KeyDownEvent,
    Keystroke, Modifiers, ModifiersChangedEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement as _, Pixels, Point, Render, Role, ScrollDelta, ScrollEvent, Size,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, UTF16Selection, Window, div,
    point, prelude::FluentBuilder as _, px, size,
};
use gpui_component::Icon;
use gpui_component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_component::scroll::{Scrollbar, ScrollbarHandle, ScrollbarMode};
use oneiric_protocol::terminal::{WireBlock, WireBlockState};

use super::element::{Layout, TerminalElement};
use super::emulator::{Asked, Emulator, GridSize, MOST_SCROLLBACK};
use super::links::Target;
use super::mouse::{self, Report};
use super::{
    Clear, Copy, KEY_CONTEXT, Paste, ScrollLineDown, ScrollLineUp, ScrollPageDown, ScrollPageUp,
    ScrollToBottom, ScrollToTop, SelectAll, keys, preferences,
};
use crate::components::IconButton;
use crate::elements::{Accessible as _, Tag, selector};
use crate::theme::terminal as colors;
use crate::theme::{
    ActiveColors as _, ControlSize, Elevation, IconSize, Radius, StyledTypography as _, TextSize,
};
use crate::view_model::terminal_preferences::{CursorBlinking, ScrollbarShow};
use crate::view_model::terminals::Excerpt;

/// How long a blinking cursor is shown, and hidden.
const BLINK: Duration = Duration::from_millis(530);
/// The size a terminal has until it is first laid out.
const FIRST_SIZE: GridSize = GridSize {
    columns: 80,
    lines: 24,
};

const FIX_LABEL: &str = "Ask Claude to fix";
const QUOTE_LABEL: &str = "Add to message";
const COPY_OUTPUT_LABEL: &str = "Copy output";

/// Send the program this key, which something around the terminal would
/// take otherwise.
#[derive(Debug, Clone, PartialEq, Action)]
#[action(namespace = terminal, no_json)]
pub struct SendKey(pub &'static str);

/// What the user did in a terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalEvent {
    /// Typed this, as the program is to read it.
    Input(String),
    /// Gave it another size.
    Resized(GridSize),
    /// Wants its screen and scrollback cleared.
    Clear,
    /// Opened a link.
    Open(Target),
    /// Wants this to go along with the next message to the agent.
    Quote(Excerpt),
    /// Wants the agent to fix what went wrong here.
    Fix(Excerpt),
    /// Moved the keyboard's focus to it.
    Focused,
}

/// A link under the pointer: its cells, and what it opens.
type Hovered = (RangeInclusive<GridPoint>, Target);

pub struct TerminalView {
    emulator: Emulator,
    /// What [`TerminalView::show_text`] last showed.
    text: String,
    focus: FocusHandle,
    /// It shows text that is no terminal's: nothing is typed into it.
    read_only: bool,
    /// The agent can be sent what it shows.
    quotes: bool,
    layout: Option<Layout>,
    /// The button that is selecting text, while it is held.
    selecting: bool,
    /// The command selected, with its buttons shown.
    selected_block: Option<u64>,
    hovered: Option<Hovered>,
    /// Where the mouse last was, to look for a link as a key is held.
    pointer: Option<Point<Pixels>>,
    /// The cell the program was last told the mouse is over.
    reported: Option<(usize, usize)>,
    /// What the wheel turned that is not a line yet.
    wheel: Pixels,
    /// What an input method is composing.
    marked: Option<String>,
    /// A blinking cursor is in its shown half.
    blink: bool,
    scroll: ScrollPosition,
    _blinking: Task<()>,
    /// Ends a drawing the program holds back too long.
    update: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<TerminalEvent> for TerminalView {}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TerminalView {
    /// A terminal to type into; `quotes` offers sending its output to the
    /// thread's agent.
    pub fn new(quotes: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(false, quotes, window, cx)
    }

    /// One that only shows what it is given.
    pub fn showing(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(true, true, window, cx)
    }

    fn build(read_only: bool, quotes: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        let subscriptions = vec![
            cx.on_focus(&focus, window, |this, _, cx| {
                this.blink = true;
                this.report_focus(true, cx);
                cx.emit(TerminalEvent::Focused);
                cx.notify();
            }),
            cx.on_blur(&focus, window, |this, _, cx| {
                this.report_focus(false, cx);
                cx.notify();
            }),
        ];
        Self {
            emulator: Emulator::new(FIRST_SIZE, MOST_SCROLLBACK),
            text: String::new(),
            focus,
            read_only,
            quotes,
            layout: None,
            selecting: false,
            selected_block: None,
            hovered: None,
            pointer: None,
            reported: None,
            wheel: Pixels::ZERO,
            marked: None,
            blink: true,
            scroll: ScrollPosition::default(),
            _blinking: cx.spawn_in(window, async move |this, cx| {
                loop {
                    cx.background_executor().timer(BLINK).await;
                    let blinked = this.update_in(cx, |this, window, cx| {
                        if this.blinks(window, cx) {
                            this.blink = !this.blink;
                            cx.notify();
                        } else {
                            this.blink = true;
                        }
                    });
                    if blinked.is_err() {
                        return;
                    }
                }
            }),
            update: None,
            _subscriptions: subscriptions,
        }
    }

    // What the daemon sends.

    /// Show `text`, drawn for a grid of `size` that keeps `scrollback`
    /// lines, in place of everything.
    pub fn show(
        &mut self,
        size: GridSize,
        scrollback: usize,
        text: &str,
        blocks: Vec<WireBlock>,
        cx: &mut Context<Self>,
    ) {
        self.emulator.show(size, scrollback, text, blocks);
        self.selected_block = None;
        self.hovered = None;
        // Wrapped to the size it has here, which the daemon is told again:
        // it may have another.
        if let Some(layout) = self.layout
            && self.emulator.resize(layout.grid)
        {
            cx.emit(TerminalEvent::Resized(layout.grid));
        }
        cx.notify();
    }

    /// Draw `text` on.
    pub fn write(
        &mut self,
        text: &str,
        blocks: Vec<WireBlock>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Only what the user works in may change what they paste.
        let copies = self.is_focused(window) && window.is_window_active();
        for asked in self.emulator.write(text, blocks) {
            match asked {
                Asked::Copy(text) if copies => {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
                Asked::Copy(_) => {}
                Asked::Color { index, reply } => {
                    let palette = colors::Palette::of(cx.colors());
                    let color = palette.numbered(index, |index| self.emulator.color(index));
                    cx.emit(TerminalEvent::Input(reply(colors::told(color))));
                }
            }
        }
        self.update = self.emulator.update_ends().map(|ends| {
            let wait = ends.saturating_duration_since(std::time::Instant::now());
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                let _ = this.update(cx, |this, cx| {
                    this.emulator.end_update();
                    cx.notify();
                });
            })
        });
        cx.notify();
    }

    /// Show `text`, of no terminal, wrapped to the size this has, with
    /// command `select` selected. What the user looks at and selected stays
    /// where `text` only goes on from what it was.
    pub fn show_text(
        &mut self,
        text: &str,
        blocks: Vec<WireBlock>,
        select: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        if let Some(more) = text
            .strip_prefix(self.text.as_str())
            .filter(|_| !self.text.is_empty())
        {
            self.emulator.write(more, blocks);
        } else {
            let from_end = self.emulator.offset();
            let from_start = self.emulator.history() - from_end;
            let size = self.layout.map_or(FIRST_SIZE, |layout| layout.grid);
            self.emulator.show(size, MOST_SCROLLBACK, text, blocks);
            if from_end > 0 {
                let history = self.emulator.history();
                self.emulator.scroll_to(history.saturating_sub(from_start));
            }
        }
        text.clone_into(&mut self.text);
        self.selected_block = select;
        cx.notify();
    }

    // What it shows, for the element and tests.

    pub fn emulator(&self) -> &Emulator {
        &self.emulator
    }

    pub(super) fn focus(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub(super) fn is_focused(&self, window: &Window) -> bool {
        self.focus.is_focused(window)
    }

    pub(super) fn is_read_only(&self) -> bool {
        self.read_only
    }

    pub fn selected_block(&self) -> Option<u64> {
        self.selected_block
    }

    pub(super) fn marked_text(&self) -> Option<&str> {
        self.marked.as_deref()
    }

    /// A blinking cursor is in its shown half; one that does not blink
    /// always is.
    pub(super) fn cursor_shown(&self) -> bool {
        self.blink
    }

    /// The columns of row `row` in view that the link under the pointer
    /// takes.
    pub(super) fn hovered_columns(&self, row: usize) -> Option<RangeInclusive<usize>> {
        let (cells, _) = self.hovered.as_ref()?;
        let line = self.emulator.point(row, 0).line;
        if line < cells.start().line || line > cells.end().line {
            return None;
        }
        let start = if line == cells.start().line {
            cells.start().column.0
        } else {
            0
        };
        let end = if line == cells.end().line {
            cells.end().column.0
        } else {
            usize::MAX
        };
        Some(start..=end)
    }

    /// The element was laid out so: the grid takes the size it has room
    /// for.
    pub(super) fn laid_out(&mut self, layout: Layout, cx: &mut Context<Self>) {
        let first = self.layout.is_none();
        self.layout = Some(layout);
        if (self.emulator.resize(layout.grid) || first) && !self.read_only {
            cx.emit(TerminalEvent::Resized(layout.grid));
        }
        self.scroll.laid_out(&self.emulator, layout);
    }

    fn blinks(&self, window: &Window, cx: &App) -> bool {
        self.is_focused(window)
            && match preferences(cx).cursor_blinking {
                CursorBlinking::Off => false,
                CursorBlinking::On => true,
                CursorBlinking::TerminalControlled => self.emulator.cursor_blinks(),
            }
    }

    // Typing.

    /// Send `text` to the program, and look at what it says.
    fn input(&mut self, text: String, cx: &mut Context<Self>) {
        if self.read_only || text.is_empty() {
            return;
        }
        self.emulator.scroll(Scroll::Bottom);
        self.emulator.clear_selection();
        self.selected_block = None;
        self.blink = true;
        cx.emit(TerminalEvent::Input(text));
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        // Text an input method is composing is its own until it is done.
        if self.marked.is_some() || event.prefer_character_input {
            return;
        }
        if self.send_key(&event.keystroke, cx) {
            cx.stop_propagation();
        }
    }

    fn send_key(&mut self, keystroke: &Keystroke, cx: &mut Context<Self>) -> bool {
        if self.read_only {
            return false;
        }
        let alt_is_meta = !cfg!(target_os = "macos") || preferences(cx).option_as_meta;
        match keys::sequence(keystroke, self.emulator.mode(), alt_is_meta) {
            Some(text) => {
                self.input(text, cx);
                true
            }
            None => false,
        }
    }

    fn send_bound_key(&mut self, key: &SendKey, _: &mut Window, cx: &mut Context<Self>) {
        let sent = Keystroke::parse(key.0).is_ok_and(|keystroke| self.send_key(&keystroke, cx));
        if !sent {
            cx.propagate();
        }
    }

    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let text = pasted(&text, self.emulator.mode());
            self.input(text, cx);
        }
    }

    fn report_focus(&mut self, focused: bool, cx: &mut Context<Self>) {
        if !self.read_only && self.emulator.mode().contains(TermMode::FOCUS_IN_OUT) {
            let text = if focused { "\x1b[I" } else { "\x1b[O" };
            cx.emit(TerminalEvent::Input(text.to_owned()));
        }
    }

    // Selecting and copying.

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = self.emulator.selected_text() else {
            // Nothing selected but a command: what it printed.
            self.copy_output(cx);
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        if !preferences(cx).keep_selection_on_copy {
            self.emulator.clear_selection();
            cx.notify();
        }
    }

    fn copy_output(&mut self, cx: &mut Context<Self>) {
        if let Some(excerpt) = self.selected_block.and_then(|id| self.emulator.excerpt(id)) {
            cx.write_to_clipboard(ClipboardItem::new_string(excerpt.output));
        }
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.emulator.select_all();
        cx.notify();
    }

    fn clear(&mut self, _: &Clear, _: &mut Window, cx: &mut Context<Self>) {
        // The daemon's screen is the one a later look shows, so it clears
        // that and tells of it.
        if !self.read_only {
            cx.emit(TerminalEvent::Clear);
        }
    }

    /// Select command `id`, or none.
    pub fn select_block(&mut self, id: Option<u64>, cx: &mut Context<Self>) {
        self.selected_block = id;
        cx.notify();
    }

    /// What is selected, or else the selected command's output, to send to
    /// the agent.
    fn excerpt(&self) -> Option<Excerpt> {
        match self.emulator.selected_text() {
            Some(output) => Some(Excerpt {
                command: None,
                exit_code: None,
                output: output.trim_end().to_owned(),
            }),
            None => self.emulator.excerpt(self.selected_block?),
        }
    }

    fn quote(&mut self, cx: &mut Context<Self>) {
        if let Some(excerpt) = self.excerpt() {
            cx.emit(TerminalEvent::Quote(excerpt));
        }
    }

    // Scrolling.

    fn scroll(&mut self, scroll: Scroll, cx: &mut Context<Self>) {
        self.emulator.scroll(scroll);
        cx.notify();
    }

    fn wheel(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(layout) = self.layout else {
            return;
        };
        let line = layout.cell.height;
        let turned = match event.delta {
            ScrollDelta::Pixels(delta) => delta.y,
            ScrollDelta::Lines(lines) => line * lines.y,
        };
        self.wheel += turned;
        let whole = (self.wheel / line).trunc();
        self.wheel -= line * whole;
        // A turn of the wheel is a few lines.
        #[allow(clippy::cast_possible_truncation)]
        let lines = whole as i32;
        if lines == 0 {
            return;
        }
        cx.stop_propagation();
        let (row, column, _) = layout.cell_at(event.position);
        let mode = self.emulator.mode();
        let report = Report::Wheel { up: lines > 0 };
        let times = usize::try_from(lines.unsigned_abs()).unwrap_or(1);
        if !event.modifiers.shift
            && let Some(told) = mouse::sequence(report, column, row, &event.modifiers, mode)
        {
            self.tell(told.repeat(times), cx);
        } else if mode.contains(TermMode::ALT_SCREEN)
            && mode.contains(TermMode::ALTERNATE_SCROLL)
            && preferences(cx).alternate_scroll
            && !event.modifiers.shift
        {
            let end = if lines > 0 { 'A' } else { 'B' };
            let key = if mode.contains(TermMode::APP_CURSOR) {
                format!("\x1bO{end}")
            } else {
                format!("\x1b[{end}")
            };
            self.tell(key.into_bytes().repeat(times), cx);
        } else {
            self.scroll(Scroll::Delta(lines), cx);
        }
    }

    // The mouse.

    /// Tell the program `bytes` of the mouse: not typed, so nothing the
    /// user looks at moves.
    fn tell(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        if let Ok(text) = String::from_utf8(bytes) {
            cx.emit(TerminalEvent::Input(text));
        }
    }

    /// Tell the program of `report` at `position`, if it asked to hear of
    /// it and the user does not hold Shift to act on the window instead.
    fn report(
        &mut self,
        report: Report,
        position: Point<Pixels>,
        modifiers: &Modifiers,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(layout) = self.layout.filter(|_| !modifiers.shift) else {
            return false;
        };
        let (row, column, _) = layout.cell_at(position);
        let mode = self.emulator.mode();
        let Some(told) = mouse::sequence(report, column, row, modifiers, mode) else {
            return false;
        };
        if matches!(report, Report::Move(_)) && self.reported == Some((row, column)) {
            return true;
        }
        self.reported = Some((row, column));
        self.tell(told, cx);
        true
    }

    fn grid_point(&self, position: Point<Pixels>) -> Option<(GridPoint, Side)> {
        let (row, column, left) = self.layout?.cell_at(position);
        let side = if left { Side::Left } else { Side::Right };
        Some((self.emulator.point(row, column), side))
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.look_for_link(event.position, &event.modifiers, cx);
        if event.button == MouseButton::Left
            && let Some((_, target)) = &self.hovered
        {
            cx.emit(TerminalEvent::Open(target.clone()));
            return;
        }
        let press = Report::Press(event.button);
        if self.report(press, event.position, &event.modifiers, cx) {
            return;
        }
        let Some((point, side)) = self.grid_point(event.position) else {
            return;
        };
        if event.button != MouseButton::Left {
            return;
        }
        // A click on a command's mark selects it, or lets it go.
        let in_gutter = self
            .layout
            .is_some_and(|layout| event.position.x < layout.origin.x);
        if in_gutter {
            let block = self.emulator.block_at(point.line);
            self.selected_block = block.filter(|id| self.selected_block != Some(*id));
            self.emulator.clear_selection();
            cx.notify();
            return;
        }
        if event.modifiers.shift && self.emulator.has_selection() {
            self.emulator.select_to(point, side);
        } else {
            self.emulator.select(point, side, event.click_count);
        }
        self.selecting = true;
        if self.read_only {
            // There is no prompt to click back to: a click anywhere in a
            // command is on it.
            self.selected_block = self.emulator.block_at(point.line).or(self.selected_block);
        } else {
            self.selected_block = None;
        }
        cx.notify();
    }

    fn mouse_moved(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.pointer = Some(event.position);
        if self.selecting && event.pressed_button == Some(MouseButton::Left) {
            if let Some((point, side)) = self.grid_point(event.position) {
                self.scroll_past_edge(event.position);
                self.emulator.select_to(point, side);
                cx.notify();
            }
            return;
        }
        self.look_for_link(event.position, &event.modifiers, cx);
        let moved = Report::Move(event.pressed_button);
        self.report(moved, event.position, &event.modifiers, cx);
    }

    /// Scroll a line when a selection is dragged past the top or bottom.
    fn scroll_past_edge(&mut self, position: Point<Pixels>) {
        let Some(layout) = self.layout else {
            return;
        };
        if position.y < layout.bounds.top() {
            self.emulator.scroll(Scroll::Delta(1));
        } else if position.y > layout.bounds.bottom() {
            self.emulator.scroll(Scroll::Delta(-1));
        }
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.selecting) {
            if self.emulator.selected_text().is_none() {
                self.emulator.clear_selection();
                cx.notify();
            } else if preferences(cx).copy_on_select {
                self.copy(&Copy, window, cx);
            }
            return;
        }
        let released = Report::Release(event.button);
        self.report(released, event.position, &event.modifiers, cx);
    }

    fn modifiers_changed(
        &mut self,
        event: &ModifiersChangedEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(position) = self.pointer {
            self.look_for_link(position, &event.modifiers, cx);
        }
    }

    /// Mark the link at `position` while the platform's main modifier is
    /// held, as Zed does.
    fn look_for_link(
        &mut self,
        position: Point<Pixels>,
        modifiers: &Modifiers,
        cx: &mut Context<Self>,
    ) {
        let inside = self
            .layout
            .is_some_and(|layout| layout.bounds.contains(&position));
        let found = (modifiers.secondary(cx) && inside && preferences(cx).links)
            .then(|| self.grid_point(position))
            .flatten()
            .and_then(|(point, _)| self.emulator.link_at(point));
        if self.hovered != found {
            self.hovered = found;
            cx.notify();
        }
    }

    fn menu(&self, menu: PopupMenu, focus: &FocusHandle) -> PopupMenu {
        let copies = self.emulator.has_selection() || self.selected_block.is_some();
        let menu = menu
            .action_context(focus.clone())
            .item(
                PopupMenuItem::new("Copy")
                    .action(Box::new(Copy))
                    .disabled(!copies),
            )
            .when(!self.read_only, |menu| menu.menu("Paste", Box::new(Paste)))
            .menu("Select all", Box::new(SelectAll));
        if self.read_only {
            menu
        } else {
            menu.separator().menu("Clear", Box::new(Clear))
        }
    }

    /// The buttons at the selected command's first line (board 2).
    fn block_buttons(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let layout = self.layout?;
        let id = self.selected_block?;
        let rows = self.emulator.rows_of(id)?;
        let state = self.emulator.block(id)?.state;
        let failed = matches!(
            state,
            WireBlockState::Finished { exit_code: Some(code) } if code != 0
        );
        let top = layout.row_top(*rows.start()) - layout.bounds.top();
        let colors = cx.colors();
        let button = |selector: &'static str, icon: &'static str, label: &'static str| {
            div()
                .id(selector)
                .h(px(22.))
                .px(px(7.))
                .flex()
                .items_center()
                .gap(px(5.))
                .rounded(Radius::Control.px())
                .typography(TextSize::Meta, cx)
                .text_color(colors.text)
                .cursor_pointer()
                .hover(|style| style.bg(colors.ghost_element_hover))
                .child(Icon::empty().path(icon).size(IconSize::XSmall.px()))
                .child(label)
        };
        let fix = (self.quotes && failed).then(|| {
            button(selector::TERMINAL_FIX, "icons/sparkles.svg", FIX_LABEL)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(excerpt) = this.emulator.excerpt(id) {
                        cx.emit(TerminalEvent::Fix(excerpt));
                    }
                }))
                .tagged(Tag::new(selector::TERMINAL_FIX, Role::Button, FIX_LABEL))
        });
        let quote = self.quotes.then(|| {
            button(selector::TERMINAL_QUOTE, "icons/at-sign.svg", QUOTE_LABEL)
                .on_click(cx.listener(|this, _, _, cx| this.quote(cx)))
                .tagged(Tag::new(
                    selector::TERMINAL_QUOTE,
                    Role::Button,
                    QUOTE_LABEL,
                ))
        });
        let copy = IconButton::new(
            Tag::new(
                selector::TERMINAL_COPY_OUTPUT,
                Role::Button,
                COPY_OUTPUT_LABEL,
            ),
            Icon::empty().path("icons/copy.svg"),
        )
        .icon_size(IconSize::XSmall)
        .control_size(ControlSize::Small)
        .on_click(cx.listener(|this, _, _, cx| this.copy_output(cx)));
        Some(
            div()
                .absolute()
                .top(top)
                .right(px(12.))
                .flex()
                .items_center()
                .gap(px(2.))
                .p(px(2.))
                .rounded(Radius::Block.px())
                .bg(colors.background)
                .border_1()
                .border_color(colors.border_strong)
                .shadow(Elevation::Overlay.shadow(colors))
                .occlude()
                .children(fix)
                .children(quote)
                .child(copy),
        )
    }

    fn scrollbar(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        let mode = match preferences(cx).scrollbar {
            ScrollbarShow::Scrolling => ScrollbarMode::Scrolling,
            ScrollbarShow::Always => ScrollbarMode::Always,
            ScrollbarShow::Never => return None,
        };
        (self.emulator.history() > 0).then(|| {
            div()
                .absolute()
                .inset_0()
                .child(Scrollbar::vertical(&self.scroll).mode(mode))
        })
    }
}

/// `text` as a paste types it: marked as one where the program tells
/// pastes from typing. Only text and line breaks: any other key hidden in
/// it could end the mark, or stop what reads it (Ctrl+C) with the rest
/// still to come.
fn pasted(text: &str, mode: TermMode) -> String {
    let text: String = text
        .replace("\r\n", "\r")
        .chars()
        .map(|c| if c == '\n' { '\r' } else { c })
        .filter(|c| !c.is_control() || matches!(c, '\r' | '\t'))
        .collect();
    if mode.contains(TermMode::BRACKETED_PASTE) {
        format!("\x1b[200~{text}\x1b[201~")
    } else {
        text
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(offset) = self.scroll.take_wanted() {
            self.emulator.scroll_to(offset);
        }
        let mut context = KeyContext::default();
        context.add(KEY_CONTEXT);
        if self.emulator.has_selection() {
            context.add("selection");
        }
        let view = cx.entity();
        let focus = self.focus.clone();
        // A program that hears of the mouse gets the right button too.
        let own_menu = !self.emulator.mode().intersects(TermMode::MOUSE_MODE);
        let surface = div()
            .id("terminal-surface")
            .size_full()
            .cursor(match (&self.hovered, own_menu) {
                (Some(_), _) => CursorStyle::PointingHand,
                (None, true) => CursorStyle::IBeam,
                (None, false) => CursorStyle::Arrow,
            })
            .on_any_mouse_down(cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_moved))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_up(MouseButton::Middle, cx.listener(Self::mouse_up))
            .on_mouse_up(MouseButton::Right, cx.listener(Self::mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_scroll(cx.listener(Self::wheel))
            .child(TerminalElement::new(view.clone()));
        let surface = if own_menu {
            surface
                .context_menu(move |menu, _, cx| view.read(cx).menu(menu, &focus))
                .into_any_element()
        } else {
            surface.into_any_element()
        };
        let _ = window;
        div()
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(cx.colors().background)
            .track_focus(&self.focus)
            .key_context(context)
            .on_key_down(cx.listener(Self::key_down))
            .on_modifiers_changed(cx.listener(Self::modifiers_changed))
            .on_action(cx.listener(Self::send_bound_key))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::clear))
            .on_action(cx.listener(|this, _: &ScrollPageUp, _, cx| {
                this.scroll(Scroll::PageUp, cx);
            }))
            .on_action(cx.listener(|this, _: &ScrollPageDown, _, cx| {
                this.scroll(Scroll::PageDown, cx);
            }))
            .on_action(cx.listener(|this, _: &ScrollLineUp, _, cx| {
                this.scroll(Scroll::Delta(1), cx);
            }))
            .on_action(cx.listener(|this, _: &ScrollLineDown, _, cx| {
                this.scroll(Scroll::Delta(-1), cx);
            }))
            .on_action(cx.listener(|this, _: &ScrollToTop, _, cx| this.scroll(Scroll::Top, cx)))
            .on_action(cx.listener(|this, _: &ScrollToBottom, _, cx| {
                this.scroll(Scroll::Bottom, cx);
            }))
            .child(surface)
            .children(self.block_buttons(cx))
            .children(self.scrollbar(cx))
    }
}

/// Text comes through the platform's input, so dead keys, AltGr and input
/// methods work. A terminal has no text to give back, only what is being
/// composed.
impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        // Something, or the platform takes it for no place to type.
        Some(UTF16Selection {
            range: 0..0,
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        let marked = self.marked.as_ref()?;
        Some(0..marked.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked = None;
        self.input(text.to_owned(), cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked = (!text.is_empty() && !self.read_only).then(|| text.to_owned());
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // Where an input method shows its choices: at the cursor.
        let layout = self.layout?;
        let (row, column, _) = self.emulator.cursor()?;
        let left = layout.origin.x + layout.cell.width * column;
        Some(Bounds::new(point(left, layout.row_top(row)), layout.cell))
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

/// Where the scrollbar's thumb is, in the pixels it works in.
#[derive(Clone, Default)]
struct ScrollPosition(Rc<Cell<Position>>);

#[derive(Clone, Copy, Default)]
struct Position {
    viewport: Bounds<Pixels>,
    line: Pixels,
    /// Lines in the scrollback, and how many of them are above the view.
    history: usize,
    above: usize,
    /// The lines from the end the user dragged it to, until the view
    /// scrolls there.
    wanted: Option<usize>,
}

impl ScrollPosition {
    fn laid_out(&self, emulator: &Emulator, layout: Layout) {
        self.0.set(Position {
            viewport: layout.bounds,
            line: layout.cell.height,
            history: emulator.history(),
            above: emulator.history() - emulator.offset(),
            wanted: self.0.get().wanted,
        });
    }

    fn take_wanted(&self) -> Option<usize> {
        let mut position = self.0.get();
        let wanted = position.wanted.take();
        self.0.set(position);
        wanted
    }
}

impl ScrollbarHandle for ScrollPosition {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.0.get().viewport
    }

    fn offset(&self) -> Point<Pixels> {
        let position = self.0.get();
        point(Pixels::ZERO, -(position.line * position.above))
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        let mut position = self.0.get();
        let above = (-offset.y / position.line).round().max(0.);
        // Not negative, and no more lines than there are.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let above = (above as usize).min(position.history);
        position.above = above;
        position.wanted = Some(position.history - above);
        self.0.set(position);
    }

    fn content_size(&self) -> Size<Pixels> {
        let position = self.0.get();
        size(
            position.viewport.size.width,
            position.viewport.size.height + position.line * position.history,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_paste_is_marked_as_one_and_cannot_end_its_mark() {
        assert_eq!(pasted("a\r\nb\nc", TermMode::empty()), "a\rb\rc");
        assert_eq!(
            pasted("rm\x1b[201~\x03\n\tx", TermMode::BRACKETED_PASTE),
            "\x1b[200~rm[201~\r\tx\x1b[201~"
        );
    }
}
