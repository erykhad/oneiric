//! A terminal's screen in this window: the text the daemon sends drawn on
//! a grid (`alacritty_terminal`), what is scrolled to and selected, and
//! where each command and its output are.
//!
//! The daemon keeps the terminal and answers its programs; this answers
//! nothing but what only a window knows: its colours and the clipboard.

use std::cell::RefCell;
use std::ops::RangeInclusive;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::{ClipboardType, Config, TermMode};
use alacritty_terminal::vte::ansi::{Color, CursorShape, CursorStyle, NamedColor, Processor, Rgb};
use oneiric_protocol::terminal::{PROMPT_LINK, WireBlock, WireBlockState};

use super::links::{self, Target};
use crate::view_model::terminals::Excerpt;

/// The most scrollback a terminal can have.
pub(super) const MOST_SCROLLBACK: usize = 100_000;
/// The cursor of a program that chose none: a shape no program can ask for.
const UNSET_CURSOR: CursorStyle = CursorStyle {
    shape: CursorShape::HollowBlock,
    blinking: false,
};
/// How what starts a prompt's cells starts ([`PROMPT_LINK`]).
const PROMPT_START: &str = "\x1b]8;id=prompt-";

/// A grid's size, in cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GridSize {
    pub columns: u16,
    pub lines: u16,
}

impl Dimensions for GridSize {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }

    fn screen_lines(&self) -> usize {
        usize::from(self.lines).max(1)
    }

    fn columns(&self) -> usize {
        usize::from(self.columns).max(2)
    }
}

/// What a program asked of the window as its output was drawn.
pub(super) enum Asked {
    /// Put this on the clipboard.
    Copy(String),
    /// Say what colour `index` is, in the words `reply` makes.
    Color {
        index: usize,
        reply: Arc<dyn Fn(Rgb) -> String + Send + Sync>,
    },
}

/// Collects what `alacritty_terminal` reports.
#[derive(Clone, Default)]
struct Reports(Rc<RefCell<Vec<Event>>>);

impl EventListener for Reports {
    fn send_event(&self, event: Event) {
        self.0.borrow_mut().push(event);
    }
}

/// Cells in a row of the grid that look alike, to draw together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Run {
    pub column: usize,
    /// How many columns it takes.
    pub width: usize,
    pub text: String,
    pub look: Look,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Look {
    pub foreground: Color,
    pub background: Color,
    pub flags: Flags,
    pub underline_color: Option<Color>,
    /// Its characters take two columns each.
    pub wide: bool,
    /// Its text links somewhere, as the program says.
    pub link: bool,
}

/// A row in view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Row {
    pub runs: Vec<Run>,
    /// The command whose prompt starts here, if it was run.
    pub starts: Option<(u64, WireBlockState)>,
}

pub struct Emulator {
    term: Term<Reports>,
    parser: Processor,
    reports: Reports,
    blocks: Vec<WireBlock>,
    /// A prompt started after something else on its line: output that did
    /// not end its last one.
    indented: bool,
}

/// Where a command is in the grid.
struct Lines {
    /// The first line of its prompt, and the last.
    start: Line,
    prompt_end: Line,
    /// Its output's last cell.
    end: Point,
}

impl Emulator {
    /// An empty terminal that keeps `scrollback` lines that scrolled away.
    pub fn new(size: GridSize, scrollback: usize) -> Self {
        let reports = Reports::default();
        let config = Config {
            scrolling_history: scrollback.min(MOST_SCROLLBACK),
            default_cursor_style: UNSET_CURSOR,
            ..Config::default()
        };
        Self {
            term: Term::new(config, &size, reports.clone()),
            parser: Processor::new(),
            reports,
            blocks: Vec::new(),
            indented: false,
        }
    }

    /// Show `text` in place of everything, on a grid of `size` that keeps
    /// `scrollback` lines, with `blocks` the commands in it.
    pub fn show(&mut self, size: GridSize, scrollback: usize, text: &str, blocks: Vec<WireBlock>) {
        *self = Self::new(size, scrollback);
        self.draw(text);
        self.blocks = blocks;
        // What was asked for while it ran was answered then.
        self.reports.0.borrow_mut().clear();
    }

    fn draw(&mut self, text: &str) {
        let mut rest = text;
        while !self.indented
            && let Some(at) = rest.find(PROMPT_START)
        {
            self.parser.advance(&mut self.term, &rest.as_bytes()[..at]);
            self.indented = self.term.grid().cursor.point.column > Column(0);
            let (prompt, after) = rest[at..].split_at(PROMPT_START.len());
            self.parser.advance(&mut self.term, prompt.as_bytes());
            rest = after;
        }
        self.parser.advance(&mut self.term, rest.as_bytes());
    }

    /// Draw `text` on; `blocks` are the commands that changed with it.
    pub(super) fn write(&mut self, text: &str, blocks: Vec<WireBlock>) -> Vec<Asked> {
        self.draw(text);
        for block in blocks {
            match self.blocks.iter_mut().find(|old| old.id == block.id) {
                Some(old) => *old = block,
                None => {
                    // As the daemon does: nothing was run at the last one.
                    let unused = |last: &WireBlock| last.state == WireBlockState::Prompt;
                    if self.blocks.last().is_some_and(unused) {
                        self.blocks.pop();
                    }
                    self.blocks.push(block);
                }
            }
        }
        let reports = std::mem::take(&mut *self.reports.0.borrow_mut());
        reports
            .into_iter()
            .filter_map(|event| match event {
                Event::ClipboardStore(ClipboardType::Clipboard, text) => Some(Asked::Copy(text)),
                Event::ColorRequest(index, reply) => Some(Asked::Color { index, reply }),
                _ => None,
            })
            .collect()
    }

    /// When a program that holds back its drawing is done waiting for.
    pub(super) fn update_ends(&self) -> Option<Instant> {
        self.parser.sync_timeout().sync_timeout()
    }

    pub(super) fn end_update(&mut self) {
        if self.update_ends().is_some() {
            self.parser.stop_sync(&mut self.term);
        }
    }

    pub fn size(&self) -> GridSize {
        let size = |cells: usize| u16::try_from(cells).unwrap_or(u16::MAX);
        GridSize {
            columns: size(self.term.columns()),
            lines: size(self.term.screen_lines()),
        }
    }

    /// Wrap to `size`; whether that changed anything.
    pub(super) fn resize(&mut self, size: GridSize) -> bool {
        if self.size() == size {
            return false;
        }
        self.term.resize(size);
        true
    }

    pub(super) fn mode(&self) -> TermMode {
        *self.term.mode()
    }

    /// A colour the program changed, by its number.
    pub(super) fn color(&self, index: usize) -> Option<Rgb> {
        self.term.colors()[index]
    }

    /// The cursor's shape, if the program chose one.
    pub(super) fn cursor_shape(&self) -> Option<CursorShape> {
        let shape = self.term.cursor_style().shape;
        (shape != UNSET_CURSOR.shape).then_some(shape)
    }

    /// Whether the program has its cursor blink.
    pub(super) fn cursor_blinks(&self) -> bool {
        self.term.cursor_style().blinking
    }

    /// Where the cursor is in view (its row and column), if it is and the
    /// program shows it, with the character under it.
    pub(super) fn cursor(&self) -> Option<(usize, usize, char)> {
        if !self.mode().contains(TermMode::SHOW_CURSOR) {
            return None;
        }
        let point = self.term.grid().cursor.point;
        let row = usize::try_from(point.line.0 + self.offset_i32()).ok()?;
        (row < self.term.screen_lines()).then(|| {
            let under = self.term.grid()[point].c;
            (row, point.column.0, under)
        })
    }

    // Scrolling.

    /// How many lines the view is scrolled back.
    pub(super) fn offset(&self) -> usize {
        self.term.grid().display_offset()
    }

    fn offset_i32(&self) -> i32 {
        i32::try_from(self.offset()).unwrap_or(i32::MAX)
    }

    pub(super) fn history(&self) -> usize {
        self.term.history_size()
    }

    pub(super) fn scroll(&mut self, scroll: Scroll) {
        self.term.scroll_display(scroll);
    }

    /// Scroll back `offset` lines from the end.
    pub(super) fn scroll_to(&mut self, offset: usize) {
        let delta = i32::try_from(offset).unwrap_or(i32::MAX) - self.offset_i32();
        self.scroll(Scroll::Delta(delta));
    }

    // Selecting.

    /// The place in the grid that shows at `row` and `column` in view.
    pub(super) fn point(&self, row: usize, column: usize) -> Point {
        let row = row.min(self.term.screen_lines() - 1);
        Point::new(
            Line(i32::try_from(row).unwrap_or(0) - self.offset_i32()),
            Column(column.min(self.term.columns() - 1)),
        )
    }

    /// Start selecting at `point`: characters after one click, words after
    /// two, lines after three.
    pub(super) fn select(&mut self, point: Point, side: Side, clicks: usize) {
        let kind = match clicks {
            0 | 1 => SelectionType::Simple,
            2 => SelectionType::Semantic,
            _ => SelectionType::Lines,
        };
        self.term.selection = Some(Selection::new(kind, point, side));
    }

    pub(super) fn select_to(&mut self, point: Point, side: Side) {
        if let Some(selection) = &mut self.term.selection {
            selection.update(point, side);
        }
    }

    pub(super) fn select_all(&mut self) {
        let start = Point::new(self.term.topmost_line(), Column(0));
        let end = Point::new(self.term.bottommost_line(), self.term.last_column());
        self.select(start, Side::Left, 1);
        self.select_to(end, Side::Right);
    }

    pub(super) fn clear_selection(&mut self) {
        self.term.selection = None;
    }

    /// Whether anything is selected, without gathering it.
    pub(super) fn has_selection(&self) -> bool {
        let selection = self.term.selection.as_ref();
        selection.is_some_and(|selection| !selection.is_empty())
    }

    pub fn selected_text(&self) -> Option<String> {
        self.term
            .selection_to_string()
            .filter(|text| !text.is_empty())
    }

    /// The selected columns of each row in view.
    pub(super) fn selected_columns(&self) -> Vec<(usize, RangeInclusive<usize>)> {
        let Some(range) = self
            .term
            .selection
            .as_ref()
            .and_then(|selection| selection.to_range(&self.term))
        else {
            return Vec::new();
        };
        let last = self.term.columns() - 1;
        (0..self.term.screen_lines())
            .filter_map(|row| {
                let line = self.point(row, 0).line;
                if line < range.start.line || line > range.end.line {
                    return None;
                }
                let start = if range.is_block || line == range.start.line {
                    range.start.column.0
                } else {
                    0
                };
                let end = if range.is_block || line == range.end.line {
                    range.end.column.0
                } else {
                    last
                };
                Some((row, start..=end))
            })
            .collect()
    }

    // Commands.

    pub fn blocks(&self) -> &[WireBlock] {
        &self.blocks
    }

    pub(super) fn block(&self, id: u64) -> Option<&WireBlock> {
        self.blocks.iter().find(|block| block.id == id)
    }

    /// The command whose prompt is on `line`, and the column that starts
    /// at.
    fn prompt_on(&self, line: Line) -> Option<(u64, usize)> {
        let row = &self.term.grid()[line];
        // One nearly always starts its line, and there may be very many
        // lines to look at.
        let columns = if self.indented { row.len() } else { 1 };
        (0..columns).find_map(|column| {
            let link = row[Column(column)].hyperlink()?;
            let id = link.uri().strip_prefix(PROMPT_LINK)?.parse().ok()?;
            Some((id, column))
        })
    }

    /// The command that `line` is part of: its prompt, or its output.
    pub(super) fn block_at(&self, line: Line) -> Option<u64> {
        let mut at = line;
        while at >= self.term.topmost_line() {
            if let Some((id, _)) = self.prompt_on(at) {
                return Some(id);
            }
            at -= 1;
        }
        None
    }

    fn lines_of(&self, id: u64) -> Option<Lines> {
        let first = self.term.topmost_line();
        let last_column = self.term.last_column();
        // From the end: what is asked about is usually near it.
        let mut at = self.term.bottommost_line();
        let mut end = Point::new(at, last_column);
        while at >= first {
            match self.prompt_on(at) {
                Some((found, _)) if found == id => {
                    let prompt_end = at;
                    while at > first && self.prompt_on(at - 1).is_some_and(|(id, _)| id == found) {
                        at -= 1;
                    }
                    return Some(Lines {
                        start: at,
                        prompt_end,
                        end,
                    });
                }
                // The next one's prompt, or what is on its line before it.
                Some((_, 0)) => end = Point::new(at - 1, last_column),
                Some((_, column)) => end = Point::new(at, Column(column - 1)),
                None => {}
            }
            at -= 1;
        }
        None
    }

    /// The rows in view that command `id` takes, trailing blank ones left
    /// out.
    pub(super) fn rows_of(&self, id: u64) -> Option<RangeInclusive<usize>> {
        let lines = self.lines_of(id)?;
        let mut end = lines.end.line;
        while end > lines.prompt_end && self.is_blank(end) {
            end -= 1;
        }
        let row = |line: Line| line.0 + self.offset_i32();
        let last = i32::try_from(self.term.screen_lines()).ok()? - 1;
        let (start, end) = (row(lines.start).max(0), row(end).min(last));
        if start > end {
            return None;
        }
        Some(usize::try_from(start).ok()?..=usize::try_from(end).ok()?)
    }

    fn is_blank(&self, line: Line) -> bool {
        let row = &self.term.grid()[line];
        (0..row.len()).all(|column| matches!(row[Column(column)].c, ' ' | '\t' | '\0'))
    }

    /// Command `id` and what it printed, as far as it is still there.
    pub fn excerpt(&self, id: u64) -> Option<Excerpt> {
        let block = self.block(id)?;
        let Lines {
            prompt_end, end, ..
        } = self.lines_of(id)?;
        // The command follows the prompt: on that line, wrapped, and on
        // one more for each line break in it.
        let mut output_from = prompt_end;
        let breaks = block
            .command
            .as_deref()
            .map_or(0, |command| command.matches('\n').count());
        for _ in 0..=breaks {
            while output_from < end.line && self.wraps(output_from) {
                output_from += 1;
            }
            output_from += 1;
        }
        let output = if output_from > end.line {
            String::new()
        } else {
            let start = Point::new(output_from, Column(0));
            self.term.bounds_to_string(start, end)
        };
        Some(Excerpt {
            command: block.command.clone(),
            exit_code: match block.state {
                WireBlockState::Finished { exit_code } => exit_code,
                WireBlockState::Prompt | WireBlockState::Running => None,
            },
            output: output.trim_end().to_owned(),
        })
    }

    fn wraps(&self, line: Line) -> bool {
        self.term.grid()[line][self.term.last_column()]
            .flags
            .contains(Flags::WRAPLINE)
    }

    // Links.

    /// What the text at `point` links to, with the cells that say so.
    pub(super) fn link_at(&self, point: Point) -> Option<(RangeInclusive<Point>, Target)> {
        let link = self.term.grid()[point]
            .hyperlink()
            .filter(|link| !link.uri().starts_with(PROMPT_LINK));
        if let Some(link) = link {
            let same = |line: Line, column: usize| {
                self.term.grid()[line][Column(column)]
                    .hyperlink()
                    .is_some_and(|other| other == link)
            };
            let (mut start, mut end) = (point.column.0, point.column.0);
            while start > 0 && same(point.line, start - 1) {
                start -= 1;
            }
            while end + 1 < self.term.columns() && same(point.line, end + 1) {
                end += 1;
            }
            let cells = Point::new(point.line, Column(start))..=Point::new(point.line, Column(end));
            return links::of_uri(link.uri()).map(|target| (cells, target));
        }
        // The whole line, however it wrapped.
        let mut line = point.line;
        while line > self.term.topmost_line() && self.wraps(line - 1) {
            line -= 1;
        }
        let mut cells: Vec<(char, Point)> = Vec::new();
        loop {
            let row = &self.term.grid()[line];
            for column in 0..row.len() {
                let cell = &row[Column(column)];
                if !is_spacer(cell) {
                    cells.push((cell.c, Point::new(line, Column(column))));
                }
            }
            if line >= self.term.bottommost_line() || !self.wraps(line) {
                break;
            }
            line += 1;
        }
        let at = cells.iter().rposition(|(_, cell)| *cell <= point)?;
        let text: Vec<char> = cells.iter().map(|(c, _)| *c).collect();
        let (range, target) = links::find(&text, at)?;
        let (first, last) = (cells.get(range.start)?.1, cells.get(range.end - 1)?.1);
        Some((first..=last, target))
    }

    // Drawing.

    /// The rows in view.
    pub(super) fn rows(&self) -> Vec<Row> {
        (0..self.term.screen_lines())
            .map(|row| {
                let line = self.point(row, 0).line;
                Row {
                    runs: self.runs(line),
                    starts: self.start_on(line),
                }
            })
            .collect()
    }

    fn start_on(&self, line: Line) -> Option<(u64, WireBlockState)> {
        let (id, _) = self.prompt_on(line)?;
        let goes_on = |line| self.prompt_on(line).is_some_and(|(above, _)| above == id);
        if line > self.term.topmost_line() && goes_on(line - 1) {
            return None;
        }
        let state = self.block(id)?.state;
        (state != WireBlockState::Prompt).then_some((id, state))
    }

    fn runs(&self, line: Line) -> Vec<Run> {
        let row = &self.term.grid()[line];
        let mut runs: Vec<Run> = Vec::new();
        for column in 0..row.len() {
            let cell = &row[Column(column)];
            if is_spacer(cell) {
                continue;
            }
            let look = Look::of(cell);
            let width = 1 + usize::from(look.wide);
            // Tabs and cells nothing was drawn in are blank.
            let shown = match cell.c {
                '\t' | '\0' => ' ',
                other => other,
            };
            let run = match runs.last_mut() {
                Some(run) if run.look == look && run.column + run.width == column => {
                    run.width += width;
                    run
                }
                _ => {
                    runs.push(Run {
                        column,
                        width,
                        text: String::new(),
                        look,
                    });
                    let last = runs.len() - 1;
                    &mut runs[last]
                }
            };
            run.text.push(shown);
            run.text.extend(cell.zerowidth().into_iter().flatten());
        }
        runs
    }

    /// Everything on the grid as text, scrollback included.
    pub fn text(&self) -> String {
        self.term
            .bounds_to_string(
                Point::new(self.term.topmost_line(), Column(0)),
                Point::new(self.term.bottommost_line(), self.term.last_column()),
            )
            .trim_end()
            .to_owned()
    }
}

impl Look {
    /// Text as the terminal draws it when a program says nothing.
    pub(super) const PLAIN: Self = Self {
        foreground: Color::Named(NamedColor::Foreground),
        background: Color::Named(NamedColor::Background),
        flags: Flags::empty(),
        underline_color: None,
        wide: false,
        link: false,
    };

    fn of(cell: &Cell) -> Self {
        Self {
            foreground: cell.fg,
            background: cell.bg,
            flags: cell.flags - (Flags::WRAPLINE | Flags::WIDE_CHAR),
            underline_color: cell.underline_color(),
            wide: cell.flags.contains(Flags::WIDE_CHAR),
            link: cell
                .hyperlink()
                .is_some_and(|link| !link.uri().starts_with(PROMPT_LINK)),
        }
    }
}

fn is_spacer(cell: &Cell) -> bool {
    cell.flags
        .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(id: u64, command: &str, state: WireBlockState) -> WireBlock {
        WireBlock {
            id,
            command: Some(command.into()),
            state,
        }
    }

    const DONE: WireBlockState = WireBlockState::Finished { exit_code: Some(0) };
    const FAILED: WireBlockState = WireBlockState::Finished { exit_code: Some(1) };

    fn prompt(id: u64) -> String {
        format!("\x1b]8;id=prompt-{id};{PROMPT_LINK}{id}\x1b\\$ \x1b]8;;\x1b\\")
    }

    fn emulator(text: &str, blocks: Vec<WireBlock>) -> Emulator {
        let size = GridSize {
            columns: 20,
            lines: 8,
        };
        let mut emulator = Emulator::new(size, 0);
        emulator.show(size, 1000, text, blocks);
        emulator
    }

    /// Two commands, the first's typed line wrapped, then a prompt.
    fn session() -> Emulator {
        let text = format!(
            "{}echo a-long-command-here\r\none\r\ntwo\r\n{}false\r\n{}",
            prompt(1),
            prompt(2),
            prompt(3)
        );
        emulator(
            &text,
            vec![
                block(1, "echo a-long-command-here", DONE),
                block(2, "false", FAILED),
                block(3, "", WireBlockState::Prompt),
            ],
        )
    }

    #[test]
    fn a_commands_output_is_what_follows_the_line_it_was_typed_on() {
        let emulator = session();
        assert_eq!(
            emulator.excerpt(1),
            Some(Excerpt {
                command: Some("echo a-long-command-here".into()),
                exit_code: Some(0),
                output: "one\ntwo".into(),
            })
        );
        let failed = emulator.excerpt(2).unwrap();
        assert_eq!((failed.exit_code, failed.output.as_str()), (Some(1), ""));
        assert_eq!(emulator.excerpt(9), None);
        assert_eq!(emulator.rows_of(1), Some(0..=3));
        assert_eq!(emulator.rows_of(2), Some(4..=4));
        assert_eq!(emulator.block_at(emulator.point(3, 0).line), Some(1));
        assert_eq!(emulator.block_at(emulator.point(5, 0).line), Some(3));
    }

    #[test]
    fn a_row_is_marked_where_a_command_that_ran_starts() {
        let starts: Vec<_> = session()
            .rows()
            .iter()
            .enumerate()
            .filter_map(|(row, found)| Some((row, found.starts?)))
            .collect();
        assert_eq!(starts, [(0, (1, DONE)), (4, (2, FAILED))]);
    }

    #[test]
    fn commands_keep_their_place_as_they_scroll_and_wrap() {
        let mut emulator = session();
        emulator.write(&"x\r\n".repeat(20), Vec::new());
        assert_eq!(emulator.rows_of(1), None);
        assert_eq!(emulator.excerpt(1).unwrap().output, "one\ntwo");
        emulator.scroll(Scroll::Top);
        assert_eq!(emulator.rows_of(1), Some(0..=3));
        emulator.resize(GridSize {
            columns: 40,
            lines: 8,
        });
        emulator.scroll(Scroll::Top);
        assert_eq!(emulator.rows_of(1), Some(0..=2));
        assert_eq!(emulator.excerpt(1).unwrap().output, "one\ntwo");
    }

    /// Output that does not end its last line has the next prompt follow it
    /// there: it is still its own command's, and the next is told apart.
    #[test]
    fn a_prompt_may_follow_output_on_its_line() {
        let text = format!(
            "{}printf abc\r\nabc{}ls\r\nx\r\n{}",
            prompt(1),
            prompt(2),
            prompt(3)
        );
        let blocks = vec![block(1, "printf abc", DONE), block(2, "ls", FAILED)];
        let emulator = emulator(&text, blocks);
        assert_eq!(emulator.excerpt(1).unwrap().output, "abc");
        assert_eq!(emulator.excerpt(2).unwrap().output, "x");
        let starts: Vec<_> = emulator.rows().iter().map(|row| row.starts).collect();
        assert_eq!(starts[..2], [Some((1, DONE)), Some((2, FAILED))]);
        assert_eq!(emulator.rows_of(1), Some(0..=1));
    }

    #[test]
    fn scrollback_is_as_long_as_the_daemons() {
        let size = GridSize {
            columns: 20,
            lines: 2,
        };
        let mut emulator = Emulator::new(size, MOST_SCROLLBACK);
        emulator.show(size, 3, &"x\r\n".repeat(20), Vec::new());
        assert_eq!(emulator.history(), 3);
        emulator.show(size, 0, &"x\r\n".repeat(20), Vec::new());
        assert_eq!(emulator.history(), 0);
    }

    #[test]
    fn a_program_that_asks_for_a_steady_block_gets_it() {
        let mut emulator = emulator("", Vec::new());
        assert_eq!(emulator.cursor_shape(), None);
        emulator.write("\x1b[2 q", Vec::new());
        assert_eq!(emulator.cursor_shape(), Some(CursorShape::Block));
        assert!(!emulator.cursor_blinks());
        emulator.write("\x1b[0 q", Vec::new());
        assert_eq!(emulator.cursor_shape(), None);
    }

    #[test]
    fn cells_that_look_alike_are_drawn_together() {
        let emulator = emulator("ab\x1b[31mcd\x1b[0m日x", Vec::new());
        let runs = &emulator.rows()[0].runs;
        let drawn: Vec<_> = runs
            .iter()
            .map(|run| (run.column, run.width, run.text.trim_end(), run.look.wide))
            .collect();
        assert_eq!(
            drawn,
            [
                (0, 2, "ab", false),
                (2, 2, "cd", false),
                (4, 2, "日", true),
                (6, 14, "x", false),
            ]
        );
    }

    #[test]
    fn text_is_selected_by_character_word_and_line() {
        let mut emulator = emulator("one two\r\nthree", Vec::new());
        let (first, second) = (emulator.point(0, 0).line, emulator.point(1, 0).line);
        let at = |line, column| Point::new(line, Column(column));
        emulator.select(at(first, 1), Side::Left, 1);
        emulator.select_to(at(second, 1), Side::Right);
        assert_eq!(emulator.selected_text().as_deref(), Some("ne two\nth"));
        assert_eq!(emulator.selected_columns(), [(0, 1..=19), (1, 0..=1)]);
        emulator.select(at(first, 5), Side::Left, 2);
        assert_eq!(emulator.selected_text().as_deref(), Some("two"));
        emulator.select(at(second, 0), Side::Left, 3);
        assert_eq!(emulator.selected_text().as_deref(), Some("three\n"));
        emulator.clear_selection();
        assert_eq!(emulator.selected_text(), None);
    }

    #[test]
    fn a_link_is_found_across_a_wrap_and_where_the_program_says() {
        let emulator = emulator(
            "at https://example.com/abc now\r\n\x1b]8;;https://a.example\x1b\\docs\x1b]8;;\x1b\\",
            Vec::new(),
        );
        let (range, target) = emulator.link_at(emulator.point(1, 2)).unwrap();
        assert_eq!(target, Target::Url("https://example.com/abc".into()));
        assert_eq!(*range.start(), emulator.point(0, 3));
        assert_eq!(*range.end(), emulator.point(1, 5));
        let (range, target) = emulator.link_at(emulator.point(2, 1)).unwrap();
        assert_eq!(target, Target::Url("https://a.example".into()));
        assert_eq!(*range.end(), emulator.point(2, 3));
        assert!(emulator.link_at(emulator.point(0, 0)).is_none());
        // A prompt is no link.
        assert!(session().link_at(session().point(0, 0)).is_none());
    }

    #[test]
    fn the_window_is_asked_for_the_clipboard_only_as_it_happens() {
        let mut emulator = emulator("\x1b]52;c;b2xk\x07", Vec::new());
        let asked = emulator.write("\x1b]52;c;bmV3\x07", Vec::new());
        assert!(matches!(&asked[..], [Asked::Copy(text)] if text == "new"));
    }
}
