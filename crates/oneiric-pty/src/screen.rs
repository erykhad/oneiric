//! A terminal's screen, kept without a window: what it shows, its
//! scrollback, its commands, and what it says about itself.

use std::sync::{Arc, Mutex, PoisonError};

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config, TermMode};
use alacritty_terminal::vte::ansi::Processor;

use crate::render;
use crate::scan::{Piece, Scanner};

/// The hyperlink the cells of a command's prompt carry, followed by the
/// command's number ([`Block::id`]).
pub const PROMPT_LINK: &str = "oneiric-prompt:";

/// The most scrollback a terminal keeps, as Zed's.
const MOST_SCROLLBACK: usize = 100_000;
/// The most commands a terminal remembers; the oldest go first.
const MOST_BLOCKS: usize = 500;
/// The longest command, title and folder kept: each goes to every client,
/// and into the file a restart reads, whatever a program calls one.
const LONGEST_COMMAND: usize = 4 * 1024;
const LONGEST_TITLE: usize = 256;
const LONGEST_FOLDER: usize = 4 * 1024;
/// How many rows a prompt and the command typed at it may take and still
/// be read off the screen.
const TALLEST_PROMPT: i32 = 50;
/// Has every character set hold plain characters.
const PLAIN_SETS: &str = "\x1b(B\x1b)B\x1b*B\x1b+B";
/// How much text without sequences is kept to find an address in that two
/// writes cut in half.
const ADDRESS_TAIL: usize = 64;

/// A terminal's size, in cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
}

impl Size {
    /// At least two cells by one, which every program can take, and no
    /// larger than any window is.
    pub fn new(cols: u16, rows: u16) -> Self {
        Self {
            cols: cols.clamp(2, 1000),
            rows: rows.clamp(1, 1000),
        }
    }
}

impl Default for Size {
    fn default() -> Self {
        Self { cols: 80, rows: 24 }
    }
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }

    fn screen_lines(&self) -> usize {
        usize::from(self.rows)
    }

    fn columns(&self) -> usize {
        usize::from(self.cols)
    }
}

/// A command run at a terminal's prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    /// Its number in the terminal, never used again in it: the cells of
    /// the prompt it was typed at carry it ([`PROMPT_LINK`]).
    pub id: u64,
    /// As typed, if the shell said.
    pub command: Option<String>,
    pub state: BlockState,
}

/// How far a command has got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockState {
    /// The prompt waits for it.
    Prompt,
    Running,
    /// It ended, with this exit code if the shell said.
    Finished {
        exit_code: Option<i32>,
    },
}

/// What output changed.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Fed {
    /// What a client's terminal draws: the output, with each prompt's mark
    /// turned into its cells' hyperlink.
    pub text: String,
    /// What the terminal answers the program with.
    pub replies: Vec<String>,
    /// The commands that changed, as they now are.
    pub blocks: Vec<Block>,
    /// The title, the folder or the port changed.
    pub about: bool,
    /// The program rang the bell.
    pub bell: bool,
}

/// What a terminal showed, kept to show it again after a restart.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Restored {
    /// From [`Screen::keepsake`].
    pub text: String,
    pub blocks: Vec<Block>,
}

/// Collects what `alacritty_terminal` reports as it takes output in.
#[derive(Clone, Default)]
struct Reports(Arc<Mutex<Vec<Event>>>);

impl EventListener for Reports {
    fn send_event(&self, event: Event) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(event);
    }
}

pub struct Screen {
    term: Term<Reports>,
    parser: Processor,
    scanner: Scanner,
    reports: Reports,
    size: Size,
    /// How many lines it keeps that scrolled away.
    scrollback: usize,
    blocks: Vec<Block>,
    next_block: u64,
    title: Option<String>,
    folder: Option<String>,
    port: Option<u16>,
    /// The end of the text so far, without sequences.
    tail: String,
    /// What runs was not named by the shell: it is read off the screen once
    /// it is all there.
    unnamed: bool,
}

/// How a terminal that keeps `scrollback` lines works.
fn config(scrollback: usize) -> Config {
    Config {
        scrolling_history: scrollback.min(MOST_SCROLLBACK),
        // No client encodes keys that way, so programs are told it is not
        // there.
        kitty_keyboard: false,
        default_cursor_style: render::UNSET_CURSOR,
        ..Config::default()
    }
}

impl Screen {
    /// An empty screen that keeps `scrollback` lines.
    pub fn new(size: Size, scrollback: usize) -> Self {
        let reports = Reports::default();
        Self {
            term: Term::new(config(scrollback), &size, reports.clone()),
            parser: Processor::new(),
            scanner: Scanner::default(),
            reports,
            size,
            scrollback: scrollback.min(MOST_SCROLLBACK),
            blocks: Vec::new(),
            next_block: 1,
            title: None,
            folder: None,
            port: None,
            tail: String::new(),
            unnamed: false,
        }
    }

    /// A screen that starts with what one showed before a restart, a new
    /// shell to follow under it. What was running then has no exit code:
    /// nobody saw it end.
    pub fn restored(size: Size, scrollback: usize, restored: Restored) -> Self {
        let mut screen = Self::new(size, scrollback);
        screen.draw(&restored.text);
        // A line of its own for the new shell's first prompt.
        if screen.term.grid().cursor.point.column.0 > 0 {
            screen.draw("\r\n");
        }
        screen.take_reports();
        screen.next_block = restored.blocks.last().map_or(1, |block| block.id + 1);
        screen.blocks = restored
            .blocks
            .into_iter()
            .map(|block| Block {
                state: match block.state {
                    BlockState::Running => BlockState::Finished { exit_code: None },
                    state => state,
                },
                ..block
            })
            .collect();
        screen
    }

    /// Take in what the program wrote.
    pub fn feed(&mut self, bytes: &[u8]) -> Fed {
        let mut fed = Fed::default();
        let (pieces, plain) = self.scanner.feed(bytes);
        for piece in pieces {
            let text = match piece {
                Piece::Text(text) => text,
                Piece::Command(body) => match self.act_on(&body, &mut fed) {
                    Some(text) => text,
                    None => continue,
                },
            };
            self.draw(&text);
            fed.text.push_str(&text);
        }
        self.name_what_runs(&mut fed);
        self.look_for_an_address(&plain, &mut fed);
        self.report(&mut fed);
        fed
    }

    fn draw(&mut self, text: &str) {
        self.parser.advance(&mut self.term, text.as_bytes());
        // A program may hold back its drawing to show it at once (a
        // synchronized update). Nobody looks here, and what it asks in the
        // meantime waits for an answer.
        if self.parser.sync_timeout().sync_timeout().is_some() {
            self.parser.stop_sync(&mut self.term);
        }
    }

    /// Act on a mark or a folder; what to draw in its place, if anything.
    fn act_on(&mut self, body: &str, fed: &mut Fed) -> Option<String> {
        if let Some(folder) = body.strip_prefix("9;9;") {
            self.set_folder(folder.trim_matches('"').to_owned(), fed);
            return None;
        }
        if let Some(url) = body.strip_prefix("7;") {
            if let Some(folder) = folder_of(url) {
                self.set_folder(folder, fed);
            }
            return None;
        }
        let (_, mark) = body.split_once(';')?;
        let (kind, rest) = mark.split_once(';').unwrap_or((mark, ""));
        match kind {
            "A" => {
                // One where nothing was run, or drawn again: line editors
                // do as they like, and many would push commands out.
                if self
                    .blocks
                    .last()
                    .is_some_and(|last| last.state == BlockState::Prompt)
                {
                    self.blocks.pop();
                }
                let id = self.next_block;
                self.next_block += 1;
                self.blocks.push(Block {
                    id,
                    command: None,
                    state: BlockState::Prompt,
                });
                if self.blocks.len() > MOST_BLOCKS {
                    self.blocks.remove(0);
                }
                self.changed(fed);
                Some(format!("\x1b]8;id=prompt-{id};{PROMPT_LINK}{id}\x1b\\"))
            }
            "B" => Some("\x1b]8;;\x1b\\".to_owned()),
            "E" => {
                // After the command may come a nonce, which the shells
                // oneiric starts do not send.
                let command = unescape(rest.split(';').next().unwrap_or_default());
                // Some shells say that it started first.
                if let Some(block) = self.blocks.last_mut()
                    && (block.state == BlockState::Prompt
                        || block.state == BlockState::Running && block.command.is_none())
                    && !command.trim().is_empty()
                {
                    self.unnamed = false;
                    block.command = Some(cut(command.trim(), LONGEST_COMMAND));
                    self.changed(fed);
                }
                None
            }
            "C" => {
                if let Some(block) = self.blocks.last_mut()
                    && block.state == BlockState::Prompt
                {
                    block.state = BlockState::Running;
                    // As fish says it.
                    let said = rest
                        .split(';')
                        .find_map(|part| part.strip_prefix("cmdline_url="))
                        .and_then(percent_decoded);
                    if let Some(command) = said
                        && block.command.is_none()
                        && !command.trim().is_empty()
                    {
                        block.command = Some(cut(command.trim(), LONGEST_COMMAND));
                    }
                    self.unnamed = block.command.is_none();
                    self.changed(fed);
                }
                // A shell may not have said where its prompt ended.
                Some("\x1b]8;;\x1b\\".to_owned())
            }
            "D" => {
                // It may have ended in the output it started in.
                self.name_what_runs(fed);
                if let Some(block) = self.blocks.last_mut()
                    && block.state == BlockState::Running
                {
                    block.state = BlockState::Finished {
                        exit_code: rest
                            .split(';')
                            .next()
                            .and_then(|code| code.trim().parse().ok()),
                    };
                    self.changed(fed);
                    self.unnamed = false;
                    // What it served has gone with it.
                    fed.about |= self.port.take().is_some();
                    self.tail.clear();
                }
                None
            }
            _ => None,
        }
    }

    /// What was typed at the prompt was run, in a shell that does not say
    /// when a command starts. What runs, if that is so.
    pub fn entered(&mut self) -> Option<Block> {
        let block = self.blocks.last_mut()?;
        if block.state != BlockState::Prompt {
            return None;
        }
        block.state = BlockState::Running;
        self.unnamed = true;
        Some(block.clone())
    }

    fn name_what_runs(&mut self, fed: &mut Fed) {
        if !self.unnamed {
            return;
        }
        let Some(id) = self.blocks.last().map(|block| block.id) else {
            return;
        };
        let Some(typed) = self.typed_at(id) else {
            return;
        };
        self.unnamed = false;
        if !typed.is_empty()
            && let Some(block) = self.blocks.last_mut()
        {
            block.command = Some(cut(&typed, LONGEST_COMMAND));
            self.changed(fed);
        }
    }

    /// What was typed at prompt `id`, once the cursor has left its line.
    fn typed_at(&self, id: u64) -> Option<String> {
        let cursor = self.term.grid().cursor.point.line;
        let link = format!("{PROMPT_LINK}{id}");
        let first = Line((cursor.0 - TALLEST_PROMPT).max(self.term.topmost_line().0));
        let mut line = cursor;
        let prompt = loop {
            let row = &self.term.grid()[line];
            let linked = |column: &usize| {
                let cell = &row[Column(*column)];
                cell.hyperlink().is_some_and(|found| found.uri() == link)
            };
            if let Some(column) = (0..row.len()).rev().find(linked) {
                break Point::new(line, Column(column));
            }
            if line <= first {
                return None;
            }
            line -= 1;
        };
        let last = self.term.last_column();
        let wraps = |line: Line| {
            let cell = &self.term.grid()[line][last];
            cell.flags.contains(Flags::WRAPLINE)
        };
        let mut end = prompt.line;
        while end < cursor && wraps(end) {
            end += 1;
        }
        if end >= cursor {
            return None;
        }
        let start = if prompt.column < last {
            Point::new(prompt.line, prompt.column + 1)
        } else if prompt.line < end {
            Point::new(prompt.line + 1, Column(0))
        } else {
            return Some(String::new());
        };
        let typed = self.term.bounds_to_string(start, Point::new(end, last));
        Some(typed.trim().to_owned())
    }

    fn set_folder(&mut self, folder: String, fed: &mut Fed) {
        // Any program can name one. Looking at one on another machine would
        // sign in to it, so those are left alone.
        if is_on_the_network(&folder) || folder.len() > LONGEST_FOLDER {
            return;
        }
        if self.folder.as_deref() != Some(folder.as_str()) {
            self.folder = Some(folder);
            fed.about = true;
        }
    }

    /// Tell of the last command as it now is, once per output.
    fn changed(&self, fed: &mut Fed) {
        if let Some(block) = self.blocks.last() {
            fed.blocks.retain(|told| told.id != block.id);
            fed.blocks.push(block.clone());
        }
    }

    /// The first local address a program prints is taken for the one it
    /// serves on, while it runs.
    fn look_for_an_address(&mut self, plain: &str, fed: &mut Fed) {
        if self.port.is_some() || self.waiting_at_a_prompt() {
            return;
        }
        self.tail.push_str(plain);
        if let Some(port) = local_port(&self.tail) {
            self.port = Some(port);
            fed.about = true;
            self.tail.clear();
            return;
        }
        let mut start = self.tail.len().saturating_sub(ADDRESS_TAIL);
        while !self.tail.is_char_boundary(start) {
            start += 1;
        }
        self.tail.drain(..start);
    }

    fn waiting_at_a_prompt(&self) -> bool {
        self.blocks
            .last()
            .is_some_and(|block| block.state != BlockState::Running)
    }

    /// Answer what the program asked the terminal, and note what it said.
    fn report(&mut self, fed: &mut Fed) {
        for event in self.take_reports() {
            match event {
                Event::PtyWrite(reply) => fed.replies.push(reply),
                Event::TextAreaSizeRequest(reply) => fed.replies.push(reply(WindowSize {
                    num_lines: self.size.rows,
                    num_cols: self.size.cols,
                    // As good a guess as any: no client's font is known.
                    cell_width: 8,
                    cell_height: 17,
                })),
                Event::Title(title) => {
                    let title =
                        Some(cut(title.trim(), LONGEST_TITLE)).filter(|title| !title.is_empty());
                    fed.about |= self.title != title;
                    self.title = title;
                }
                Event::ResetTitle => fed.about |= self.title.take().is_some(),
                Event::Bell => fed.bell = true,
                // Colours and the clipboard are the client's: it answers
                // for them as it draws.
                _ => {}
            }
        }
    }

    fn take_reports(&mut self) -> Vec<Event> {
        std::mem::take(
            &mut *self
                .reports
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        )
    }

    pub fn resize(&mut self, size: Size) {
        self.size = size;
        self.term.resize(size);
        self.scanner.resized();
    }

    pub fn size(&self) -> Size {
        self.size
    }

    /// How many lines it keeps that scrolled away.
    pub fn scrollback(&self) -> usize {
        self.scrollback
    }

    /// Whether what is typed can be marked as pasted, so that a shell takes
    /// its line breaks for text.
    pub fn takes_pastes(&self) -> bool {
        self.term.mode().contains(TermMode::BRACKETED_PASTE)
    }

    /// Forget the scrollback; what a client's terminal draws to do the
    /// same.
    pub fn clear_scrollback(&mut self) -> &'static str {
        const CLEAR: &str = "\x1b[3J";
        self.draw(CLEAR);
        CLEAR
    }

    /// Text that draws this screen on an empty terminal of its size.
    pub fn snapshot(&mut self) -> String {
        let region = self.scanner.region();
        let shown = render::lines(&self.term) + &render::cursors(&self.term, region);
        let mut text = if self.term.mode().contains(TermMode::ALT_SCREEN) {
            let behind = self.behind();
            format!("{behind}\x1b[?1049h\x1b[0m\x1b]8;;\x1b\\{PLAIN_SETS}\x1b[H{shown}")
        } else {
            shown
        };
        text.push_str(&render::modes(&self.term));
        if self.scanner.is_shifted() {
            text.push('\x0e');
        }
        text
    }

    /// What to keep to show this terminal again after a restart: what was
    /// on it, not what a program had it do.
    pub fn keepsake(&mut self) -> Restored {
        let shown = if self.term.mode().contains(TermMode::ALT_SCREEN) {
            self.behind()
        } else {
            render::lines(&self.term) + &render::cursors(&self.term, None)
        };
        Restored {
            text: format!("{shown}\x1b[?6l\x1b]8;;\x1b\\\x1b[0m{PLAIN_SETS}"),
            blocks: self.blocks.clone(),
        }
    }

    /// The screen behind the alternate one, which a program uses now.
    fn behind(&mut self) -> String {
        // Going back to the alternate screen clears it, so it is kept, not
        // drawn again: what a program set (what scrolls, how it wraps)
        // would change how that comes out.
        let alternate = self.term.grid().clone();
        self.term.swap_alt();
        let behind = render::lines(&self.term) + &render::cursors(&self.term, None);
        self.term.swap_alt();
        *self.term.grid_mut() = alternate;
        self.take_reports();
        behind
    }

    pub fn blocks(&self) -> &[Block] {
        &self.blocks
    }

    /// The command running now, if the shell marks its commands.
    pub fn running(&self) -> Option<&Block> {
        self.blocks
            .last()
            .filter(|block| block.state == BlockState::Running)
    }

    /// The title the program gave the terminal.
    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    /// The folder the shell last said it is in.
    pub fn folder(&self) -> Option<&str> {
        self.folder.as_deref()
    }

    /// The port what runs now serves on, by the address it printed.
    pub fn port(&self) -> Option<u16> {
        self.port
    }
}

/// The start of `text`, `longest` bytes at most.
fn cut(text: &str, longest: usize) -> String {
    text[..text.floor_char_boundary(longest)].to_owned()
}

/// Whether `path` names a share of another machine (or a device), as
/// Windows writes them.
pub fn is_on_the_network(path: &str) -> bool {
    let mut start = path.chars();
    let slash = |c: Option<char>| matches!(c, Some('/' | '\\'));
    slash(start.next()) && slash(start.next())
}

/// The folder of a `file:` URL (`OSC 7`).
fn folder_of(url: &str) -> Option<String> {
    let path = url.strip_prefix("file://")?;
    let path = percent_decoded(&path[path.find('/')?..])?;
    // `/C:/project` names a folder of a drive, and so does an MSYS2 shell's
    // `/c/project`.
    let named = path.strip_prefix('/').unwrap_or(&path);
    Some(match named.as_bytes() {
        [_, b':', ..] => named.to_owned(),
        [drive, rest @ ..]
            if cfg!(windows) && drive.is_ascii_alphabetic() && matches!(rest, [] | [b'/', ..]) =>
        {
            let rest = if rest.is_empty() { "/" } else { &named[1..] };
            format!("{}:{rest}", char::from(drive.to_ascii_uppercase()))
        }
        _ => path,
    })
}

/// `text` with each `%AB` the byte it stands for.
fn percent_decoded(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.bytes();
    while let Some(byte) = rest.next() {
        let hex = |byte: Option<u8>| char::from(byte?).to_digit(16);
        if byte == b'%' {
            let (high, low) = (hex(rest.next())?, hex(rest.next())?);
            bytes.push(u8::try_from(high * 16 + low).ok()?);
        } else {
            bytes.push(byte);
        }
    }
    String::from_utf8(bytes).ok()
}

/// A command as the mark spells it: `\\` for a backslash and `\xAB` for a
/// byte that would end the mark.
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('\\') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let byte = after
            .strip_prefix('x')
            .and_then(|hex| hex.get(..2))
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        rest = if let Some(byte) = byte {
            out.push(char::from(byte));
            &after[3..]
        } else {
            out.push('\\');
            after.strip_prefix('\\').unwrap_or(after)
        };
    }
    out.push_str(rest);
    out
}

/// The port of the first address of this machine in `text`, once
/// something follows it, so that it is all there.
fn local_port(text: &str) -> Option<u16> {
    text.match_indices("://").find_map(|(at, scheme)| {
        let rest = &text[at + scheme.len()..];
        let port = ["localhost:", "127.0.0.1:", "0.0.0.0:", "[::1]:", "[::]:"]
            .iter()
            .find_map(|host| rest.strip_prefix(host))?;
        let digits = port.find(|c: char| !c.is_ascii_digit())?;
        port[..digits].parse().ok().filter(|port| *port > 0)
    })
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::cell::Cell;

    use super::*;

    const SIZE: Size = Size { cols: 20, rows: 5 };

    fn screen(output: &str) -> Screen {
        let mut screen = Screen::new(SIZE, 100);
        screen.feed(output.as_bytes());
        screen
    }

    /// Draw `text` on a client's terminal.
    fn draw(term: &mut Term<VoidListener>, text: &str) {
        let mut parser: Processor = Processor::new();
        parser.advance(term, text.as_bytes());
    }

    /// A client's terminal that has drawn `text`.
    fn client(text: &str) -> Term<VoidListener> {
        let mut term = Term::new(config(100), &SIZE, VoidListener);
        draw(&mut term, text);
        term
    }

    fn cells<T: EventListener>(term: &Term<T>) -> Vec<Vec<Cell>> {
        let mut rows = Vec::new();
        let mut line = term.topmost_line();
        while line <= term.bottommost_line() {
            let row = &term.grid()[line];
            rows.push((0..row.len()).map(|c| row[Column(c)].clone()).collect());
            line += 1;
        }
        rows
    }

    fn text<T: EventListener>(term: &Term<T>) -> String {
        term.bounds_to_string(
            Point::new(term.topmost_line(), Column(0)),
            Point::new(term.bottommost_line(), term.last_column()),
        )
    }

    /// The snapshot draws the same cells, cursor and modes on a client.
    #[track_caller]
    fn assert_draws_the_same(screen: &mut Screen) {
        let before = cells(&screen.term);
        let snapshot = screen.snapshot();
        assert_eq!(cells(&screen.term), before, "a look changed the screen");
        let client = client(&snapshot);
        assert_eq!(cells(&client), before, "{snapshot:?}");
        assert_eq!(client.grid().cursor, screen.term.grid().cursor);
        assert_eq!(client.mode(), screen.term.mode());
        assert_eq!(client.cursor_style(), screen.term.cursor_style());
    }

    #[test]
    fn a_snapshot_draws_the_screen_again() {
        for output in [
            "",
            "hello",
            "one\r\ntwo\r\n\r\nfour",
            // Colours of every kind, looks and an underline's own colour.
            "\x1b[1;31mred\x1b[0m \x1b[92;44mgreen\x1b[0m \x1b[38;5;200;48;2;1;2;3mx",
            "\x1b[4:3;58;5;9mwavy\x1b[0m \x1b[2;3;7;9;103mlooks",
            // Wide characters and a combining one.
            "日本語 e\u{301}z",
            // A line that wraps, and one that wraps into a wide character.
            "0123456789012345678901234567890\r\nx",
            "0123456789012345678日本",
            // A background to the end of the line.
            "\x1b[41mred\x1b[K\r\nplain",
            // Scrolled, with the cursor in the middle.
            "1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8\x1b[2;3H",
            // Modes: hidden cursor, bracketed paste, mouse, a bar cursor.
            "\x1b[?25l\x1b[?2004h\x1b[?1002h\x1b[?1006h\x1b[5 qhi",
            "\x1b[?1h\x1b=\x1b[?7lhi",
            // The cursor waits to wrap, after a wide character too.
            "01234567890123456789",
            "\x1b[31m012345678901234567日",
            // What scrolls, and the cursor counted from it; one it saved.
            "a\r\nb\x1b[2;4r\x1b[?6h\x1b[2;3Hx",
            "ab\x1b[1;32m\x1b7\x1b[0m\x1b[4;4Hc",
            // Lines drawn with letters, chosen and shifted to.
            "\x1b(0lqk\x1b)0",
            "\x1b)0\x0e",
            // Insert mode, and a steady block for a cursor.
            "abc\x1b[4h\x1b[1;2H",
            "\x1b[2 qhi",
            // A link.
            "see \x1b]8;id=a;https://a.example\x1b\\here\x1b]8;;\x1b\\ now",
        ] {
            assert_draws_the_same(&mut screen(output));
        }
    }

    #[test]
    fn a_snapshot_of_a_full_screen_program_keeps_what_is_behind_it() {
        let mut screen = screen("$ vim\r\n\x1b[?1049h\x1b[2J\x1b[3;4H\x1b[7mvim\x1b[0m~");
        assert_draws_the_same(&mut screen);
        let mut client = client(&screen.snapshot());
        // The program ends: what was behind it is there, on both.
        draw(&mut client, "\x1b[?1049l");
        screen.feed(b"\x1b[?1049l");
        assert_eq!(cells(&client), cells(&screen.term));
        assert!(text(&client).starts_with("$ vim"));
        assert_eq!(client.grid().cursor.point, Point::new(Line(1), Column(0)));
    }

    /// A look draws nothing into a full-screen program's rows, whatever it
    /// has scroll.
    #[test]
    fn a_look_leaves_a_scroll_region_alone() {
        let drawn = "\x1b[?1049h\x1b[1;4r\x1b[?7l1\x1b[2;1H2\x1b[3;1H3\x1b[4;1H4\x1b[5;1Hstatus";
        let mut screen = screen(drawn);
        for _ in 0..3 {
            assert_draws_the_same(&mut screen);
            screen.keepsake();
        }
        assert_eq!(text(&screen.term), "1\n2\n3\n4\nstatus");
        // And what scrolls next scrolls the same rows on both.
        let mut client = client(&screen.snapshot());
        let next = "\x1b[4;1H\n5";
        draw(&mut client, next);
        screen.feed(next.as_bytes());
        assert_eq!(cells(&client), cells(&screen.term));
        assert_eq!(text(&client), "2\n3\n4\n5\nstatus");
    }

    /// Nothing a program prints makes a screen too large to send.
    #[test]
    fn what_programs_name_is_cut() {
        let long = "x".repeat(60_000);
        let mut screen = Screen::new(SIZE, 100);
        for _ in 0..600 {
            let run = format!("\x1b]133;A\x07$\x1b]133;B\x07\x1b]633;E;{long}\x07");
            screen.feed(run.as_bytes());
        }
        let commands = screen.blocks().iter().filter_map(|b| b.command.as_ref());
        let named: usize = commands.map(String::len).sum();
        assert!(named <= MOST_BLOCKS * LONGEST_COMMAND, "{named}");
        screen.feed(format!("\x1b]0;{long}\x07\x1b]9;9;C:\\{long}\x07").as_bytes());
        assert_eq!(screen.title().map(str::len), Some(LONGEST_TITLE));
        assert_eq!(screen.folder(), None);
        // Links of the longest kind, one on each cell of a large screen.
        let mut screen = Screen::new(Size::new(1000, 100), 0);
        let address = "y".repeat(4000);
        for cell in 0..5000 {
            screen.feed(format!("\x1b]8;;http://{cell}{address}\x07a").as_bytes());
        }
        assert!(screen.snapshot().len() < render::MOST_TEXT);
        // And marks piled up in one cell.
        let mut screen = Screen::new(SIZE, 0);
        screen.feed(format!("e{}", "\u{301}".repeat(100_000)).as_bytes());
        assert!(screen.snapshot().len() < 1000);
    }

    /// A program is answered though it said to hold its drawing back.
    #[test]
    fn a_held_update_holds_no_answer() {
        let mut screen = Screen::new(SIZE, 100);
        let fed = screen.feed(b"\x1b[?2026hab\x1b[6n");
        assert_eq!(fed.replies, ["\x1b[1;3R"]);
        screen.feed(b"c\x1b[?2026l");
        assert_eq!(text(&screen.term).trim_end(), "abc");
    }

    /// A shell that does not say what was typed, or that it started: both
    /// are read off the screen.
    #[test]
    fn an_unnamed_command_is_what_was_typed_at_its_prompt() {
        let mut screen = Screen::new(SIZE, 100);
        screen.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07 ls -l a/very/long/name");
        let started = screen.feed(b"\r\n\x1b]133;C\x07out\r\n");
        assert_eq!(
            started.blocks[0].command.as_deref(),
            Some("ls -l a/very/long/name")
        );
        screen.feed(b"\x1b]133;D\x07\x1b]133;A\x07C:\\>\x1b]133;B\x07ping");
        let running = screen.entered().unwrap();
        assert_eq!(
            (running.state, running.command),
            (BlockState::Running, None)
        );
        assert!(screen.entered().is_none());
        assert!(screen.feed(b" x").blocks.is_empty());
        let named = screen.feed(b"\r\nReply\r\n");
        assert_eq!(named.blocks[0].command.as_deref(), Some("ping x"));
    }

    #[test]
    fn clearing_the_scrollback_leaves_the_screen() {
        let mut screen = screen("1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7");
        let mut client = client(&screen.snapshot());
        draw(&mut client, screen.clear_scrollback());
        assert_eq!(cells(&client), cells(&screen.term));
        assert_eq!(text(&screen.term), "3\n4\n5\n6\n7");
    }

    /// What a program writes after the snapshot looks as it would have,
    /// wherever its output was cut.
    #[test]
    fn output_goes_on_from_a_snapshot() {
        let output = "\x1b[32mgreen é\x1b[1;44mbold\x1b]133;A\x07$ \x1b]133;B\x07x\r\nend\x1b[0m.";
        let whole = screen(output);
        for cut in 0..=output.len() {
            let (first, second) = output.as_bytes().split_at(cut);
            let mut screen = Screen::new(SIZE, 100);
            screen.feed(first);
            let mut drawn = screen.snapshot();
            drawn.push_str(&screen.feed(second).text);
            assert_eq!(cells(&client(&drawn)), cells(&whole.term), "cut at {cut}");
        }
    }

    #[test]
    fn commands_are_followed_by_their_marks() {
        let mut screen = Screen::new(SIZE, 100);
        let prompt = screen.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07");
        assert_eq!(
            prompt.text,
            "\x1b]8;id=prompt-1;oneiric-prompt:1\x1b\\$ \x1b]8;;\x1b\\"
        );
        assert_eq!(prompt.blocks[0].state, BlockState::Prompt);
        assert!(screen.running().is_none());
        let started = screen.feed(b"ls; pwd\r\n\x1b]633;E;ls\\x3b pwd\x07\x1b]133;C\x07");
        assert_eq!(
            started.blocks,
            [Block {
                id: 1,
                command: Some("ls; pwd".into()),
                state: BlockState::Running,
            }]
        );
        assert_eq!(screen.running().map(|block| block.id), Some(1));
        let ended = screen.feed(b"a\r\n\x1b]133;D;2\x07\x1b]133;A\x07$ \x1b]133;B\x07");
        let states: Vec<_> = ended.blocks.iter().map(|b| (b.id, b.state)).collect();
        assert_eq!(
            states,
            [
                (1, BlockState::Finished { exit_code: Some(2) }),
                (2, BlockState::Prompt),
            ]
        );
        // The prompt's cells say whose they are, and its command's do not.
        let row = &screen.term.grid()[Line(0)];
        let link = |column| row[Column(column)].hyperlink().map(|l| l.uri().to_owned());
        assert_eq!(link(0).as_deref(), Some("oneiric-prompt:1"));
        assert_eq!(link(2), None);
        // A prompt nothing was run at stays one.
        screen.feed(b"\r\n\x1b]133;D\x07\x1b]133;A\x07$ \x1b]133;B\x07");
        assert_eq!(screen.blocks()[1].state, BlockState::Prompt);
    }

    #[test]
    fn a_program_gets_its_answers_and_the_terminal_its_title() {
        let mut screen = Screen::new(SIZE, 100);
        let fed = screen.feed(b"ab\x1b[6n\x1b]0; vim \x07\x07\x1b]9;9;\"C:\\a b\"\x07");
        assert_eq!(fed.replies, ["\x1b[1;3R"]);
        assert!(fed.bell && fed.about);
        assert_eq!(screen.title(), Some("vim"));
        assert_eq!(screen.folder(), Some("C:\\a b"));
        screen.feed(b"\x1b]7;file://host/home/a%20b\x07");
        assert_eq!(screen.folder(), Some("/home/a b"));
        screen.feed(b"\x1b]7;file:///C:/a\x07");
        assert_eq!(screen.folder(), Some("C:/a"));
        for share in ["\\\\host\\share", "//host/share", "\\/host/share"] {
            screen.feed(format!("\x1b]9;9;{share}\x07").as_bytes());
            assert_eq!(screen.folder(), Some("C:/a"), "{share}");
        }
        assert!(screen.feed(b"").replies.is_empty());
    }

    #[test]
    fn a_server_is_known_by_the_address_it_prints_while_it_runs() {
        let mut screen = Screen::new(SIZE, 100);
        // As a script: no prompt, colours inside the address, cut in two.
        assert!(!screen.feed(b"Local: http://local").about);
        assert!(!screen.feed(b"host:\x1b[1m51").about);
        assert!(screen.feed(b"74\x1b[22m/\r\n").about);
        assert_eq!(screen.port(), Some(5174));
        // At a prompt an address in the output means nothing, and a server
        // that ended serves nothing.
        let mut screen = Screen::new(SIZE, 100);
        screen.feed(b"\x1b]133;A\x07http://localhost:1/ \x1b]133;B\x07");
        assert_eq!(screen.port(), None);
        screen.feed(b"\x1b]133;C\x07http://127.0.0.1:3000 ");
        assert_eq!(screen.port(), Some(3000));
        assert!(screen.feed(b"\x1b]133;D;0\x07").about);
        assert_eq!(screen.port(), None);
    }

    #[test]
    fn a_restored_terminal_shows_what_it_showed_and_starts_under_it() {
        let mut screen = screen(
            "\x1b]133;A\x07$ \x1b]133;B\x07x\r\n\x1b]133;C\x07\x1b[31mout\x1b[?1049h\x1b[?25lvim",
        );
        let kept = screen.keepsake();
        let mut again = Screen::restored(SIZE, 100, kept);
        assert_eq!(
            again.blocks()[0].state,
            BlockState::Finished { exit_code: None }
        );
        let fed = again.feed(b"\x1b[6n\x1b]133;A\x07$ \x1b]133;B\x07");
        assert_eq!(fed.replies, ["\x1b[3;1R"]);
        assert_eq!(fed.blocks[0].id, 2);
        assert_eq!(text(&again.term).trim_end(), "$ x\nout\n$");
        assert!(again.term.mode().contains(TermMode::SHOW_CURSOR));
    }

    /// A screen too long for one message loses its oldest lines, not its
    /// latest.
    #[test]
    fn a_very_long_scrollback_is_cut_at_its_start() {
        let size = Size { cols: 200, rows: 5 };
        let mut screen = Screen::new(size, 50_000);
        let line = "x".repeat(190);
        for number in 0..40_000 {
            screen.feed(format!("{number} {line}\r\n").as_bytes());
        }
        let snapshot = screen.snapshot();
        assert!(snapshot.len() < 5 * 1024 * 1024, "{}", snapshot.len());
        assert!(!snapshot.contains("\n1 x") && snapshot.contains("\n39999 x"));
    }

    #[test]
    fn scrollback_is_as_long_as_asked() {
        let mut screen = Screen::new(SIZE, 3);
        for line in 0..20 {
            screen.feed(format!("{line}\r\n").as_bytes());
        }
        assert_eq!(screen.term.history_size(), 3);
        assert_eq!(text(&screen.term).lines().next(), Some("13"));
    }

    /// fish says the command as it starts, and may not say where its prompt
    /// ends; another says that it started first, then what.
    #[test]
    fn a_command_is_named_in_whatever_order_its_shell_says_it() {
        let mut screen = Screen::new(Size::new(40, 5), 100);
        screen.feed(b"\x1b]133;A;click_events=1\x1b\\> ls");
        let fed = screen.feed(b"\r\n\x1b]133;C;cmdline_url=ls%20%27a%3Bb%27\x1b\\out");
        assert_eq!(fed.blocks[0].command.as_deref(), Some("ls 'a;b'"));
        assert!(fed.text.contains("\x1b]8;;\x1b\\out"), "{:?}", fed.text);
        screen.feed(b"\x1b]133;D;0\x07\x1b]133;A\x07> \x1b]133;C\x07");
        let named = screen.feed(b"\x1b]633;E;make\x07");
        assert_eq!(named.blocks[0].command.as_deref(), Some("make"));
        assert_eq!(named.blocks[0].state, BlockState::Running);
    }

    #[test]
    fn a_folder_is_named_as_this_system_does() {
        assert_eq!(folder_of("file://h/C:/a%20b").as_deref(), Some("C:/a b"));
        let msys = if cfg!(windows) { "C:/work" } else { "/c/work" };
        assert_eq!(folder_of("file://h/c/work").as_deref(), Some(msys));
        assert_eq!(folder_of("file://h/home/me").as_deref(), Some("/home/me"));
    }
}
