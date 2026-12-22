//! A screen as text that draws it again on an empty terminal of the same
//! size: its scrollback and lines with their colours, the cursor, and the
//! modes programs have set.

use std::fmt::Write as _;

use alacritty_terminal::Term;
use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::{Cursor, Dimensions as _};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::{Cell, Flags, Hyperlink};
use alacritty_terminal::vte::ansi::{
    CharsetIndex, Color, CursorShape, CursorStyle, NamedColor, StandardCharset,
};

use crate::screen::PROMPT_LINK;

/// The most text a screen is drawn with, so that it always fits a message:
/// the oldest of a longer scrollback is left out.
pub(crate) const MOST_TEXT: usize = 4 * 1024 * 1024;
/// The most characters drawn over one another in a cell.
const MOST_MARKS: usize = 16;

/// The lines of the grid `term` shows (the alternate screen's, while a
/// program uses it), drawn from an empty terminal with the cursor at the
/// top left.
pub(crate) fn lines<T: EventListener>(term: &Term<T>) -> String {
    let mut first = term.topmost_line();
    loop {
        let drawn = lines_from(term, first, true);
        if drawn.len() <= MOST_TEXT {
            return drawn;
        }
        if first >= Line(0) {
            // The addresses its links name are what is long.
            return lines_from(term, first, false);
        }
        // Half of what is left of the scrollback.
        first = Line(first.0 / 2);
    }
}

fn lines_from<T: EventListener>(term: &Term<T>, first: Line, links: bool) -> String {
    let grid = term.grid();
    let cursor = grid.cursor.point;
    let history = term.history_size();
    // With scrollback, every line of the screen is written, so what is in
    // the scrollback has scrolled there.
    let last = if history > 0 {
        term.bottommost_line()
    } else {
        (cursor.line.0..=term.bottommost_line().0)
            .rev()
            .map(Line)
            .find(|line| *line == cursor.line || line_length(&grid[*line]) > 0)
            .unwrap_or(cursor.line)
    };
    let mut out = String::new();
    let mut style = Style::default();
    let mut line = first;
    while line <= last {
        let row = &grid[line];
        let wraps = row[term.last_column()].flags.contains(Flags::WRAPLINE);
        let length = if wraps { row.len() } else { line_length(row) };
        for column in 0..length {
            let cell = &row[Column(column)];
            if is_spacer(cell) {
                continue;
            }
            let mut looks = Style::of(cell);
            if !links {
                looks.link = looks
                    .link
                    .filter(|link| link.uri().starts_with(PROMPT_LINK));
            }
            style.change_to(&looks, &mut out);
            push_cell(cell, &mut out);
        }
        if !wraps && line < last {
            // Plain, so the line break fills nothing with a background.
            style.change_to(&Style::default(), &mut out);
            out.push_str("\r\n");
        }
        line += 1;
    }
    style.change_to(&Style::default(), &mut out);
    out
}

fn is_spacer(cell: &Cell) -> bool {
    cell.flags
        .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
}

fn push_cell(cell: &Cell, out: &mut String) {
    // A tab's cell holds the tab: draw the gap, not the jump.
    out.push(if cell.c == '\t' { ' ' } else { cell.c });
    let marks = cell.zerowidth().unwrap_or_default();
    out.extend(marks.iter().take(MOST_MARKS));
}

/// Put the cursor, and the one the program saved, where the grid `term`
/// shows has them, to write on as the program would. `region` is what
/// scrolls ([`crate::scan::Scanner::region`]). The style before is plain,
/// and so are the character sets.
pub(crate) fn cursors<T: EventListener>(
    term: &Term<T>,
    region: Option<(usize, Option<usize>)>,
) -> String {
    let grid = term.grid();
    let mut out = String::new();
    // Setting it moves the cursor, so it comes first.
    if let Some((top, bottom)) = region {
        let bottom = bottom.map_or_else(String::new, |bottom| bottom.to_string());
        let _ = write!(out, "\x1b[{top};{bottom}r");
    }
    let mut style = Style::default();
    let mut sets = [StandardCharset::Ascii; 4];
    if grid.saved_cursor != Cursor::default() {
        cursor(term, &grid.saved_cursor, 0, &mut style, &mut sets, &mut out);
        out.push_str("\x1b7");
    }
    let mut above = 0;
    if term.mode().contains(TermMode::ORIGIN) {
        out.push_str("\x1b[?6h");
        above = region.map_or(0, |(top, _)| top - 1);
    }
    cursor(term, &grid.cursor, above, &mut style, &mut sets, &mut out);
    out
}

/// Move the cursor to where `cursor` is, counted from the line `above` rows
/// are over, and have it write as `cursor` does.
fn cursor<T: EventListener>(
    term: &Term<T>,
    cursor: &Cursor<Cell>,
    above: usize,
    style: &mut Style,
    sets: &mut [StandardCharset; 4],
    out: &mut String,
) {
    let point = cursor.point;
    let line = usize::try_from(point.line.0).unwrap_or(0) + 1;
    let line = line.saturating_sub(above).max(1);
    // Past a line's last cell, the cursor waits to wrap: writing that cell
    // again brings it there.
    let rewritten = cursor.input_needs_wrap.then(|| {
        let row = &term.grid()[point.line];
        let wide = row[point.column].flags.contains(Flags::WIDE_CHAR_SPACER);
        let column = point.column - usize::from(wide);
        (column, &row[column])
    });
    let column = rewritten.map_or(point.column, |(column, _)| column);
    let _ = write!(out, "\x1b[{line};{}H", column.0 + 1);
    if let Some((_, cell)) = rewritten {
        for (index, set) in sets.iter_mut().enumerate() {
            choose_set(index, StandardCharset::Ascii, set, out);
        }
        style.change_to(&Style::of(cell), out);
        push_cell(cell, out);
    }
    for (index, set) in sets.iter_mut().enumerate() {
        choose_set(index, cursor.charsets[SETS[index]], set, out);
    }
    // Where the program left off: what it writes next looks as it would.
    style.change_to(&Style::of(&cursor.template), out);
}

const SETS: [CharsetIndex; 4] = [
    CharsetIndex::G0,
    CharsetIndex::G1,
    CharsetIndex::G2,
    CharsetIndex::G3,
];

/// Make character set `index`, which is `now`, `wanted`.
fn choose_set(index: usize, wanted: StandardCharset, now: &mut StandardCharset, out: &mut String) {
    if *now == wanted {
        return;
    }
    let set = match wanted {
        StandardCharset::Ascii => 'B',
        StandardCharset::SpecialCharacterAndLineDrawing => '0',
    };
    let _ = write!(out, "\x1b{}{set}", ['(', ')', '*', '+'][index]);
    *now = wanted;
}

/// How many cells of `row` say anything: the rest are blank and plain.
fn line_length(row: &alacritty_terminal::grid::Row<Cell>) -> usize {
    (0..row.len())
        .rev()
        .find(|column| {
            let cell = &row[Column(*column)];
            !matches!(cell.c, ' ' | '\t') || Style::of(cell) != Style::default()
        })
        .map_or(0, |column| column + 1)
}

/// The cursor of a program that chose none: a shape no program can ask for,
/// so that the one it did ask for is always known.
pub(crate) const UNSET_CURSOR: CursorStyle = CursorStyle {
    shape: CursorShape::HollowBlock,
    blinking: false,
};

/// The sequences that put a new terminal in `term`'s modes, but for
/// [`TermMode::ORIGIN`], which the cursor's place depends on ([`cursors`]).
pub(crate) fn modes<T: EventListener>(term: &Term<T>) -> String {
    let mode = *term.mode();
    let mut out = String::new();
    let mut private = |flag: TermMode, number: u32, default: bool| {
        if mode.contains(flag) != default {
            let _ = write!(out, "\x1b[?{number}{}", if default { 'l' } else { 'h' });
        }
    };
    private(TermMode::APP_CURSOR, 1, false);
    private(TermMode::LINE_WRAP, 7, true);
    private(TermMode::SHOW_CURSOR, 25, true);
    private(TermMode::MOUSE_REPORT_CLICK, 1000, false);
    private(TermMode::MOUSE_DRAG, 1002, false);
    private(TermMode::MOUSE_MOTION, 1003, false);
    private(TermMode::FOCUS_IN_OUT, 1004, false);
    private(TermMode::UTF8_MOUSE, 1005, false);
    private(TermMode::SGR_MOUSE, 1006, false);
    private(TermMode::ALTERNATE_SCROLL, 1007, true);
    private(TermMode::BRACKETED_PASTE, 2004, false);
    if mode.contains(TermMode::APP_KEYPAD) {
        out.push_str("\x1b=");
    }
    if mode.contains(TermMode::INSERT) {
        out.push_str("\x1b[4h");
    }
    if mode.contains(TermMode::LINE_FEED_NEW_LINE) {
        out.push_str("\x1b[20h");
    }
    let style = term.cursor_style();
    let shape = match style.shape {
        CursorShape::Block => Some(1),
        CursorShape::Underline => Some(3),
        CursorShape::Beam => Some(5),
        // The terminal's own, which a client chooses ([`UNSET_CURSOR`]).
        CursorShape::HollowBlock | CursorShape::Hidden => None,
    };
    if let Some(shape) = shape {
        let _ = write!(out, "\x1b[{} q", shape + u8::from(!style.blinking));
    } else if style.blinking {
        out.push_str("\x1b[?12h");
    }
    out
}

/// How a cell looks.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Style {
    foreground: Color,
    background: Color,
    underline_color: Option<Color>,
    flags: Flags,
    link: Option<Hyperlink>,
}

/// The flags that are looks, not the shape of the grid.
const LOOKS: Flags = Flags::INVERSE
    .union(Flags::BOLD)
    .union(Flags::ITALIC)
    .union(Flags::DIM)
    .union(Flags::HIDDEN)
    .union(Flags::STRIKEOUT)
    .union(Flags::ALL_UNDERLINES);

impl Default for Style {
    fn default() -> Self {
        Self {
            foreground: Color::Named(NamedColor::Foreground),
            background: Color::Named(NamedColor::Background),
            underline_color: None,
            flags: Flags::empty(),
            link: None,
        }
    }
}

impl Style {
    fn of(cell: &Cell) -> Self {
        Self {
            foreground: cell.fg,
            background: cell.bg,
            underline_color: cell.underline_color(),
            flags: cell.flags & LOOKS,
            link: cell.hyperlink(),
        }
    }

    /// Write what turns text of this style into `next`'s, and become it.
    fn change_to(&mut self, next: &Style, out: &mut String) {
        if self == next {
            return;
        }
        if self.link != next.link {
            match &next.link {
                Some(link) => {
                    let _ = write!(out, "\x1b]8;id={};{}\x1b\\", link.id(), link.uri());
                }
                None => out.push_str("\x1b]8;;\x1b\\"),
            }
        }
        let looks = |style: &Style| Style {
            link: None,
            ..style.clone()
        };
        if looks(self) != looks(next) {
            out.push_str("\x1b[0");
            for (flag, code) in [
                (Flags::BOLD, "1"),
                (Flags::DIM, "2"),
                (Flags::ITALIC, "3"),
                (Flags::UNDERLINE, "4"),
                (Flags::DOUBLE_UNDERLINE, "4:2"),
                (Flags::UNDERCURL, "4:3"),
                (Flags::DOTTED_UNDERLINE, "4:4"),
                (Flags::DASHED_UNDERLINE, "4:5"),
                (Flags::INVERSE, "7"),
                (Flags::HIDDEN, "8"),
                (Flags::STRIKEOUT, "9"),
            ] {
                if next.flags.contains(flag) {
                    let _ = write!(out, ";{code}");
                }
            }
            color(next.foreground, 30, out);
            color(next.background, 40, out);
            if let Some(underline) = next.underline_color {
                color(underline, 50, out);
            }
            out.push('m');
        }
        *self = next.clone();
    }
}

/// The parameters that set `color` as the foreground (`base` 30), the
/// background (40) or an underline's colour (50). The default needs none:
/// a style starts from a reset.
fn color(color: Color, base: u8, out: &mut String) {
    let _ = match color {
        Color::Spec(rgb) => write!(out, ";{};2;{};{};{}", base + 8, rgb.r, rgb.g, rgb.b),
        Color::Indexed(index) => write!(out, ";{};5;{index}", base + 8),
        Color::Named(name) => match name as usize {
            // An underline has no short form for these.
            index @ 0..16 if base == 50 => write!(out, ";58;5;{index}"),
            index @ 0..8 => write!(out, ";{}", usize::from(base) + index),
            index @ 8..16 => write!(out, ";{}", usize::from(base) + 52 + index),
            _ => Ok(()),
        },
    };
}
