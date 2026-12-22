//! Drawing a terminal's grid: what is behind the text, the text, the
//! marks of its commands, and the cursor.

use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::vte::ansi::{Color, CursorShape as ProgramCursor, NamedColor};
use gpui::{
    App, Bounds, Element, ElementId, ElementInputHandler, Entity, Font, FontFallbacks,
    FontFeatures, FontStyle, FontWeight, GlobalElementId, Hsla, InspectorElementId, LayoutId,
    Pixels, Point, ShapedLine, SharedString, Size, StrikethroughStyle, Style, TextAlign, TextRun,
    UnderlineStyle, Window, fill, outline, point, px, relative, size,
};
use gpui_component::ActiveTheme as _;
use oneiric_protocol::terminal::WireBlockState;

use super::emulator::{GridSize, Look, Row, Run};
use super::view::TerminalView;
use crate::theme::terminal::{self as colors, Palette};
use crate::theme::{ActiveColors as _, OneiricColors};
use crate::view_model::terminal_preferences::{CursorShape, TerminalPreferences};

/// Left of the grid, where commands are marked.
const GUTTER: Pixels = px(14.);
/// Right of it, room for the scrollbar.
const RIGHT: Pixels = px(16.);
const TOP: Pixels = px(4.);
const BOTTOM: Pixels = px(4.);
/// The dot at a command.
const MARK: Pixels = px(6.);
/// The bar beside the selected command.
const SELECTED_BAR: Pixels = px(2.);
/// A bar or underline cursor, and the edge of a hollow one.
const THIN: Pixels = px(2.);
const LINE: Pixels = px(1.);
/// How much of the accent is behind selected text, and behind the
/// selected command.
const SELECTION: f32 = 0.3;
const SELECTED_COMMAND: f32 = 0.08;

/// Where the grid is and how large its cells are.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Layout {
    pub origin: Point<Pixels>,
    pub cell: Size<Pixels>,
    pub grid: GridSize,
    /// The whole element.
    pub bounds: Bounds<Pixels>,
}

impl Layout {
    pub(super) fn row_top(&self, row: usize) -> Pixels {
        self.origin.y + self.cell.height * row
    }

    fn column_left(&self, column: usize) -> Pixels {
        self.origin.x + self.cell.width * column
    }

    fn cells(&self, row: usize, column: usize, width: usize) -> Bounds<Pixels> {
        Bounds::new(
            point(self.column_left(column), self.row_top(row)),
            size(self.cell.width * width, self.cell.height),
        )
    }

    /// The row and column at `position`, the nearest if it is outside, and
    /// whether it is in the left half of its cell.
    pub(super) fn cell_at(&self, position: Point<Pixels>) -> (usize, usize, bool) {
        let columns = (position.x - self.origin.x).max(Pixels::ZERO) / self.cell.width;
        let rows = (position.y - self.origin.y).max(Pixels::ZERO) / self.cell.height;
        // Not negative, and far below what a float holds exactly.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let (row, column) = (rows as usize, columns as usize);
        let last = usize::from(self.grid.columns).saturating_sub(1);
        (
            row.min(usize::from(self.grid.lines).saturating_sub(1)),
            column.min(last),
            column <= last && columns.fract() < 0.5,
        )
    }
}

pub(super) struct TerminalElement {
    view: Entity<TerminalView>,
}

impl TerminalElement {
    pub(super) fn new(view: Entity<TerminalView>) -> Self {
        Self { view }
    }
}

/// What a frame draws, worked out before it is painted.
pub(super) struct Frame {
    layout: Layout,
    behind: Vec<(Bounds<Pixels>, Hsla)>,
    marks: Vec<(Bounds<Pixels>, Hsla)>,
    text: Vec<(Point<Pixels>, ShapedLine)>,
    cursor: Option<Cursor>,
}

struct Cursor {
    bounds: Bounds<Pixels>,
    color: Hsla,
    hollow: bool,
    /// The character under a block, in the colour behind it.
    under: Option<ShapedLine>,
}

impl Element for TerminalElement {
    type RequestLayoutState = ();
    type PrepaintState = Frame;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Frame {
        let preferences = super::preferences(cx);
        let type_ = Type::of(&preferences, window, cx);
        let layout = type_.layout(bounds);
        self.view.update(cx, |view, cx| view.laid_out(layout, cx));
        let colors = cx.colors().clone();
        let focused = self.view.read(cx).is_focused(window);
        let view = self.view.read(cx);
        Painter {
            view,
            preferences: &preferences,
            type_: &type_,
            colors: &colors,
            palette: Palette::of(&colors),
            layout,
            focused,
            window,
        }
        .frame()
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        frame: &mut Frame,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus = self.view.read(cx).focus();
        window.handle_input(
            &focus,
            ElementInputHandler::new(bounds, self.view.clone()),
            cx,
        );
        window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
            for (bounds, color) in frame.behind.drain(..) {
                window.paint_quad(fill(bounds, color));
            }
            for (bounds, color) in frame.marks.drain(..) {
                window.paint_quad(fill(bounds, color).corner_radii(MARK / 2.));
            }
            let height = frame.layout.cell.height;
            for (origin, line) in frame.text.drain(..) {
                // A glyph that cannot be drawn is no reason to lose the
                // rest.
                let _ = line.paint(origin, height, TextAlign::Left, None, window, cx);
            }
            if let Some(cursor) = frame.cursor.take() {
                if cursor.hollow {
                    window.paint_quad(outline(
                        cursor.bounds,
                        cursor.color,
                        gpui::BorderStyle::Solid,
                    ));
                } else {
                    window.paint_quad(fill(cursor.bounds, cursor.color));
                }
                if let Some(under) = cursor.under {
                    let origin = cursor.bounds.origin;
                    let _ = under.paint(origin, height, TextAlign::Left, None, window, cx);
                }
            }
        });
    }
}

/// The font a terminal is drawn in, and what its cells measure.
struct Type {
    font: Font,
    size: Pixels,
    cell: Size<Pixels>,
}

impl Type {
    fn of(preferences: &TerminalPreferences, window: &Window, cx: &App) -> Self {
        let family = match preferences.font_family.trim() {
            "" => cx.theme().mono_font_family.clone(),
            family => SharedString::from(family.to_owned()),
        };
        let fallbacks = preferences.fallbacks();
        let font = Font {
            family,
            features: if preferences.ligatures {
                FontFeatures::default()
            } else {
                FontFeatures::disable_ligatures()
            },
            fallbacks: (!fallbacks.is_empty()).then(|| FontFallbacks::from_fonts(fallbacks)),
            weight: FontWeight(preferences.weight()),
            style: FontStyle::Normal,
        };
        let size = px(f32::from(preferences.font_size.clamp(6, 72)));
        let text = window.text_system();
        let width = text
            .ch_advance(text.resolve_font(&font), size)
            // Most monospace fonts are about this wide.
            .unwrap_or(size * 0.6);
        // On whole pixels, so boxes programs draw meet from line to line.
        let height = (size * preferences.line_height_ratio()).round();
        Self {
            font,
            size,
            cell: gpui::size(width.max(px(1.)), height.max(px(1.))),
        }
    }

    fn layout(&self, bounds: Bounds<Pixels>) -> Layout {
        let cells = |space: Pixels, cell: Pixels, least: f32| {
            let cells = (space.max(Pixels::ZERO) / cell).floor().clamp(least, 1000.);
            // Within the clamp.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let cells = cells as u16;
            cells
        };
        Layout {
            origin: point(bounds.left() + GUTTER, bounds.top() + TOP),
            cell: self.cell,
            grid: GridSize {
                columns: cells(bounds.size.width - GUTTER - RIGHT, self.cell.width, 2.),
                lines: cells(bounds.size.height - TOP - BOTTOM, self.cell.height, 1.),
            },
            bounds,
        }
    }
}

/// Works out one frame.
struct Painter<'a> {
    view: &'a TerminalView,
    preferences: &'a TerminalPreferences,
    type_: &'a Type,
    colors: &'a OneiricColors,
    palette: Palette,
    layout: Layout,
    focused: bool,
    window: &'a mut Window,
}

impl Painter<'_> {
    fn frame(mut self) -> Frame {
        let emulator = self.view.emulator();
        let rows = emulator.rows();
        let mut behind = Vec::new();
        if let Some(rows) = self
            .view
            .selected_block()
            .and_then(|id| emulator.rows_of(id))
        {
            let top = self.layout.row_top(*rows.start());
            let height = self.layout.cell.height * (rows.end() - rows.start() + 1);
            let edge = point(self.layout.bounds.left(), top);
            let width = self.layout.bounds.size.width;
            behind.push((
                Bounds::new(edge, size(width, height)),
                self.colors.accent.opacity(SELECTED_COMMAND),
            ));
            behind.push((
                Bounds::new(edge, size(SELECTED_BAR, height)),
                self.colors.accent,
            ));
        }
        let mut marks = Vec::new();
        let mut text = Vec::new();
        for (index, row) in rows.iter().enumerate() {
            if let Some((_, state)) = row.starts {
                marks.push((self.mark(index), self.mark_color(state)));
            }
            self.row(index, row, &mut behind, &mut text);
        }
        for (row, columns) in emulator.selected_columns() {
            let width = columns.end() + 1 - columns.start();
            behind.push((
                self.layout.cells(row, *columns.start(), width),
                self.colors.accent.opacity(SELECTION),
            ));
        }
        let cursor = self.cursor();
        if let Some((origin, line)) = self.marked() {
            text.push((origin, line));
        }
        Frame {
            layout: self.layout,
            behind,
            marks,
            text,
            cursor,
        }
    }

    fn mark(&self, row: usize) -> Bounds<Pixels> {
        let left = self.layout.bounds.left() + (GUTTER - MARK) / 2.;
        let top = self.layout.row_top(row) + (self.layout.cell.height - MARK) / 2.;
        Bounds::new(point(left, top), size(MARK, MARK))
    }

    fn mark_color(&self, state: WireBlockState) -> Hsla {
        match state {
            WireBlockState::Running => self.colors.accent,
            WireBlockState::Finished { exit_code: Some(0) } => self.colors.success,
            WireBlockState::Finished { exit_code: Some(_) } => self.colors.error,
            WireBlockState::Finished { exit_code: None } | WireBlockState::Prompt => {
                self.colors.text_gutter
            }
        }
    }

    fn row(
        &mut self,
        index: usize,
        row: &Row,
        behind: &mut Vec<(Bounds<Pixels>, Hsla)>,
        text: &mut Vec<(Point<Pixels>, ShapedLine)>,
    ) {
        for run in &row.runs {
            let (foreground, background) = self.colors_of(&run.look);
            if let Some(background) = background {
                let cells = self.layout.cells(index, run.column, run.width);
                behind.push((cells, background));
            }
            let plain = !run
                .look
                .flags
                .intersects(Flags::ALL_UNDERLINES | Flags::STRIKEOUT)
                && !run.look.link;
            if (plain && run.text.trim().is_empty()) || run.look.flags.contains(Flags::HIDDEN) {
                continue;
            }
            let hovered = self.view.hovered_columns(index);
            for part in split_at(run, hovered.as_ref()) {
                let linked = hovered
                    .as_ref()
                    .is_some_and(|columns| columns.contains(&part.column));
                let origin = self.layout.cells(index, part.column, 1).origin;
                let line = self.shape(&part, foreground, linked);
                text.push((origin, line));
            }
        }
    }

    /// What `look` is drawn in: its text, and what is behind it unless
    /// that is the terminal's own background.
    fn colors_of(&self, look: &Look) -> (Hsla, Option<Hsla>) {
        let changed = |index| self.view.emulator().color(index);
        // Bold text in one of the first eight colours is in its bright
        // one, as terminals do.
        let foreground = match look.foreground {
            Color::Named(name) if look.flags.contains(Flags::BOLD) => {
                Color::Named(name.to_bright())
            }
            other => other,
        };
        let mut foreground = self.palette.color(foreground, changed);
        let own = Color::Named(NamedColor::Background);
        let mut background =
            (look.background != own).then(|| self.palette.color(look.background, changed));
        if look.flags.contains(Flags::INVERSE) {
            let behind = background.unwrap_or(self.palette.background);
            background = Some(foreground);
            foreground = behind;
        }
        let behind = background.unwrap_or(self.palette.background);
        let least = f32::from(self.preferences.minimum_contrast);
        let mut foreground = colors::legible(foreground, behind, least);
        if look.flags.contains(Flags::DIM) {
            foreground = colors::dim(foreground);
        }
        (foreground, background)
    }

    fn shape(&self, run: &Run, color: Hsla, linked: bool) -> ShapedLine {
        let look = &run.look;
        let mut font = self.type_.font.clone();
        if look.flags.contains(Flags::BOLD) {
            font.weight = FontWeight::BOLD;
        }
        if look.flags.contains(Flags::ITALIC) {
            font.style = FontStyle::Italic;
        }
        let underlined = linked || look.link || look.flags.intersects(Flags::ALL_UNDERLINES);
        let changed = |index| self.view.emulator().color(index);
        let underline = underlined.then(|| UnderlineStyle {
            thickness: LINE,
            color: Some(
                look.underline_color
                    .map_or(color, |color| self.palette.color(color, changed)),
            ),
            wavy: look.flags.contains(Flags::UNDERCURL),
        });
        let strikethrough = look
            .flags
            .contains(Flags::STRIKEOUT)
            .then_some(StrikethroughStyle {
                thickness: LINE,
                color: Some(color),
            });
        let width = self.layout.cell.width * (1 + usize::from(look.wide));
        self.window.text_system().shape_line(
            run.text.clone().into(),
            self.type_.size,
            &[TextRun {
                len: run.text.len(),
                font,
                color,
                background_color: None,
                underline,
                strikethrough,
            }],
            // Every character in its cell, whatever font it came from.
            Some(width),
        )
    }

    fn cursor(&self) -> Option<Cursor> {
        if self.view.is_read_only() || self.view.marked_text().is_some() {
            return None;
        }
        let emulator = self.view.emulator();
        let (row, column, under) = emulator.cursor()?;
        // The program's choice, or the user's where it made none.
        let shape = match emulator.cursor_shape() {
            None => self.preferences.cursor_shape,
            Some(ProgramCursor::Block) => CursorShape::Block,
            Some(ProgramCursor::Underline) => CursorShape::Underline,
            Some(ProgramCursor::Beam) => CursorShape::Bar,
            Some(ProgramCursor::HollowBlock) => CursorShape::Hollow,
            Some(ProgramCursor::Hidden) => return None,
        };
        if self.focused && !self.view.cursor_shown() {
            return None;
        }
        let cell = self.layout.cells(row, column, 1);
        let color = self
            .palette
            .numbered(NamedColor::Cursor as usize, |index| emulator.color(index));
        let hollow = !self.focused || shape == CursorShape::Hollow;
        let bounds = match shape {
            _ if hollow => cell,
            CursorShape::Bar => Bounds::new(cell.origin, size(THIN, cell.size.height)),
            CursorShape::Underline => Bounds::new(
                point(cell.left(), cell.bottom() - THIN),
                size(cell.size.width, THIN),
            ),
            CursorShape::Block | CursorShape::Hollow => cell,
        };
        let filled = !hollow && shape == CursorShape::Block;
        Some(Cursor {
            bounds,
            color,
            hollow,
            under: (filled && !under.is_whitespace() && under != '\0').then(|| {
                self.shape(
                    &Run {
                        column,
                        width: 1,
                        text: under.to_string(),
                        look: Look::PLAIN,
                    },
                    self.palette.background,
                    false,
                )
            }),
        })
    }

    /// What an input method is still composing, at the cursor.
    fn marked(&self) -> Option<(Point<Pixels>, ShapedLine)> {
        let text = self.view.marked_text()?;
        let (row, column, _) = self.view.emulator().cursor()?;
        let run = Run {
            column,
            width: text.chars().count(),
            text: text.to_owned(),
            look: Look::PLAIN,
        };
        let line = self.shape(&run, self.palette.foreground, true);
        Some((self.layout.cells(row, column, 1).origin, line))
    }
}

/// `run` cut where the columns of a link start and end, so the link alone
/// is underlined.
fn split_at(run: &Run, link: Option<&std::ops::RangeInclusive<usize>>) -> Vec<Run> {
    let step = 1 + usize::from(run.look.wide);
    let Some(link) = link else {
        return vec![run.clone()];
    };
    let mut parts: Vec<Run> = Vec::new();
    let mut column = run.column;
    for character in run.text.chars() {
        let inside = link.contains(&column);
        let same = parts
            .last()
            .is_some_and(|part| link.contains(&part.column) == inside);
        if !same {
            parts.push(Run {
                column,
                width: 0,
                text: String::new(),
                look: run.look,
            });
        }
        if let Some(part) = parts.last_mut() {
            part.width += step;
            part.text.push(character);
        }
        column += step;
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(column: usize, text: &str) -> Run {
        Run {
            column,
            width: text.chars().count(),
            text: text.into(),
            look: Look::PLAIN,
        }
    }

    #[test]
    fn a_link_inside_a_run_is_cut_out_of_it() {
        let parts = split_at(&run(2, "see a.rs now"), Some(&(6..=9)));
        assert_eq!(parts, [run(2, "see "), run(6, "a.rs"), run(10, " now")]);
        assert_eq!(split_at(&run(2, "ab"), None), [run(2, "ab")]);
        assert_eq!(split_at(&run(2, "ab"), Some(&(0..=9))), [run(2, "ab")]);
    }

    #[test]
    fn a_position_is_the_nearest_cell() {
        let layout = Layout {
            origin: point(px(10.), px(5.)),
            cell: size(px(8.), px(17.)),
            grid: GridSize {
                columns: 10,
                lines: 4,
            },
            bounds: Bounds::default(),
        };
        let at = |x: f32, y: f32| layout.cell_at(point(px(x), px(y)));
        assert_eq!(at(10., 5.), (0, 0, true));
        assert_eq!(at(15., 22.), (1, 0, false));
        assert_eq!(at(0., 0.), (0, 0, true));
        assert_eq!(at(500., 500.), (3, 9, false));
    }
}
