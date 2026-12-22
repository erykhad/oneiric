//! A terminal's screen, kept without a window: what it shows, its
//! scrollback, its commands, and what it says about itself.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::Dimensions;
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
    blocks: Vec<Block>,
    next_block: u64,
    title: Option<String>,
    folder: Option<String>,
    port: Option<u16>,
    /// The end of the text so far, without sequences.
    tail: String,
}

impl Screen {
    /// An empty screen that keeps `scrollback` lines.
    pub fn new(size: Size, scrollback: usize) -> Self {
        let reports = Reports::default();
        let config = Config {
            scrolling_history: scrollback.min(MOST_SCROLLBACK),
            // No client encodes keys that way, so programs are told it is not
            // there.
            kitty_keyboard: false,
            ..Config::default()
        };
        Self {
            term: Term::new(config, &size, reports.clone()),
            parser: Processor::new(),
            scanner: Scanner::default(),
            reports,
            size,
            blocks: Vec::new(),
            next_block: 1,
            title: None,
            folder: None,
            port: None,
            tail: String::new(),
        }
    }

    /// A screen that starts with what one showed before a restart, a new
    /// shell to follow under it. What was running then has no exit code:
    /// nobody saw it end.
    pub fn restored(size: Size, scrollback: usize, restored: Restored) -> Self {
        let mut screen = Self::new(size, scrollback);
        screen
            .parser
            .advance(&mut screen.term, restored.text.as_bytes());
        // A line of its own for the new shell's first prompt.
        if screen.term.grid().cursor.point.column.0 > 0 {
            screen.parser.advance(&mut screen.term, b"\r\n");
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
            self.parser.advance(&mut self.term, text.as_bytes());
            fed.text.push_str(&text);
        }
        self.look_for_an_address(&plain, &mut fed);
        self.report(&mut fed);
        fed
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
                if let Some(block) = self.blocks.last_mut()
                    && block.state == BlockState::Prompt
                    && !command.trim().is_empty()
                {
                    block.command = Some(command.trim().to_owned());
                    self.changed(fed);
                }
                None
            }
            "C" => {
                if let Some(block) = self.blocks.last_mut()
                    && block.state == BlockState::Prompt
                {
                    block.state = BlockState::Running;
                    self.changed(fed);
                }
                None
            }
            "D" => {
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
                    // What it served has gone with it.
                    fed.about |= self.port.take().is_some();
                    self.tail.clear();
                }
                None
            }
            _ => None,
        }
    }

    fn set_folder(&mut self, folder: String, fed: &mut Fed) {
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
                    let title = Some(title.trim().to_owned()).filter(|title| !title.is_empty());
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

    /// A program that holds back drawing (a synchronized update) is given
    /// until this moment to finish; call [`Screen::end_update`] then.
    pub fn update_ends(&self) -> Option<Instant> {
        self.parser.sync_timeout().sync_timeout()
    }

    pub fn end_update(&mut self) {
        if self.update_ends().is_some() {
            self.parser.stop_sync(&mut self.term);
        }
    }

    pub fn resize(&mut self, size: Size) {
        self.size = size;
        self.term.resize(size);
    }

    pub fn size(&self) -> Size {
        self.size
    }

    /// Text that draws this screen on an empty terminal of its size.
    pub fn snapshot(&mut self) -> String {
        self.end_update();
        let modes = render::modes(&self.term);
        let (primary, alternate) = self.grids();
        match alternate {
            Some(alternate) => format!("{primary}\x1b[?1049h{alternate}{modes}"),
            None => primary + &modes,
        }
    }

    /// What to keep to show this terminal again after a restart: what was
    /// on it, not what a program had it do.
    pub fn keepsake(&mut self) -> Restored {
        self.end_update();
        Restored {
            text: self.grids().0 + "\x1b]8;;\x1b\\\x1b[0m",
            blocks: self.blocks.clone(),
        }
    }

    /// The screen, and the alternate one over it while a program uses it.
    fn grids(&mut self) -> (String, Option<String>) {
        let shown = render::grid(&self.term);
        if !self.term.mode().contains(TermMode::ALT_SCREEN) {
            return (shown, None);
        }
        // Entering the alternate screen clears it, so after a look at the
        // one behind it, it is drawn again.
        self.term.swap_alt();
        let primary = render::grid(&self.term);
        self.term.swap_alt();
        let alternate = format!("\x1b[0m\x1b]8;;\x1b\\\x1b[H{shown}");
        self.parser.advance(&mut self.term, alternate.as_bytes());
        self.take_reports();
        (primary, Some(alternate))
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

/// The folder of a `file:` URL (`OSC 7`).
fn folder_of(url: &str) -> Option<String> {
    let path = url.strip_prefix("file://")?;
    let path = &path[path.find('/')?..];
    let mut bytes = Vec::with_capacity(path.len());
    let mut rest = path.bytes();
    while let Some(byte) = rest.next() {
        let hex = |byte: Option<u8>| char::from(byte?).to_digit(16);
        if byte == b'%' {
            let (high, low) = (hex(rest.next())?, hex(rest.next())?);
            bytes.push(u8::try_from(high * 16 + low).ok()?);
        } else {
            bytes.push(byte);
        }
    }
    let path = String::from_utf8(bytes).ok()?;
    // `/C:/project` names a folder of a drive.
    let drive = path
        .strip_prefix('/')
        .filter(|path| path.as_bytes().get(1) == Some(&b':'))
        .map(str::to_owned);
    Some(drive.unwrap_or(path))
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
    use alacritty_terminal::index::{Column, Line, Point};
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
        let config = Config {
            scrolling_history: 100,
            // No client encodes keys that way, so programs are told it is not
            // there.
            kitty_keyboard: false,
            ..Config::default()
        };
        let mut term = Term::new(config, &SIZE, VoidListener);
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
        assert_eq!(client.grid().cursor.point, screen.term.grid().cursor.point);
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
}
