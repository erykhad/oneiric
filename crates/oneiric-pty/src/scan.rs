//! Telling a terminal's output apart: text, the sequences this crate acts
//! on, and the ones it passes on whole.

/// The longest sequence taken in. A longer one (an image, or nothing any
/// terminal means) is left out, whatever it is: held whole, passed on or
/// kept on every cell it links, it would cost each client as much.
const LONGEST: usize = 64 * 1024;
/// The longest that writes the clipboard: people copy whole files.
const LONGEST_COPY: usize = 1024 * 1024;
/// The longest that starts a link; what it links to is kept with every cell
/// of its text.
const LONGEST_LINK: usize = 4 * 1024;
const NO_LINK: &str = "\x1b]8;;\x1b\\";

const ESC: u8 = 0x1b;
const BEL: u8 = 0x07;
/// SO and SI choose which character set is written with.
const SHIFT_OUT: u8 = 0x0e;
const SHIFT_IN: u8 = 0x0f;
/// CAN and SUB end a sequence that never finished.
const CANCEL: [u8; 2] = [0x18, 0x1a];

/// One piece of output, in order.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Piece {
    /// To draw, sequences included, each of them whole.
    Text(String),
    /// The body of an operating system command this crate acts on: a shell
    /// integration mark (`133;…`, `633;…`) or the working folder (`7;…`,
    /// `9;9;…`).
    Command(String),
}

/// Splits output into [`Piece`]s. What a read cut off (a character, a
/// sequence) is held until the rest comes, so every piece can be drawn on
/// its own, and a screen taken between two pieces is never mid-sequence.
///
/// It also notes the two things a program sets that `alacritty_terminal`
/// keeps to itself, for a screen to be drawn again with them.
#[derive(Debug, Default)]
pub(crate) struct Scanner {
    held: Vec<u8>,
    /// Inside a sequence that is left out, until it ends.
    dropping: bool,
    /// The rows that scroll, from 1, both included; all of them if none.
    region: Option<(usize, Option<usize>)>,
    /// Characters are written with the second character set.
    shifted: bool,
}

impl Scanner {
    /// What scrolls, as the program set it ([`Scanner::region`]).
    pub(crate) fn region(&self) -> Option<(usize, Option<usize>)> {
        self.region
    }

    pub(crate) fn is_shifted(&self) -> bool {
        self.shifted
    }

    /// The terminal has another size: everything scrolls again.
    pub(crate) fn resized(&mut self) {
        self.region = None;
    }

    /// The pieces `bytes` complete, and their text without any sequence.
    pub(crate) fn feed(&mut self, bytes: &[u8]) -> (Vec<Piece>, String) {
        let mut buffer = std::mem::take(&mut self.held);
        buffer.extend_from_slice(bytes);
        let mut pieces = Vec::new();
        let mut plain = String::new();
        let mut at = 0;
        if self.dropping {
            match dropped_until(&buffer) {
                Some(end) => {
                    self.dropping = false;
                    at = end;
                }
                None => {
                    // An escape may be the first half of its end.
                    if buffer.last() == Some(&ESC) {
                        self.held = vec![ESC];
                    }
                    return (pieces, plain);
                }
            }
        }
        // Where the text not yet pushed starts.
        let mut from = at;
        while at < buffer.len() {
            if buffer[at] != ESC {
                let next = buffer[at..]
                    .iter()
                    .position(|byte| *byte == ESC)
                    .map_or(buffer.len(), |found| at + found);
                let end = if next == buffer.len() {
                    next - cut_character(&buffer[at..next])
                } else {
                    next
                };
                plain.push_str(&String::from_utf8_lossy(&buffer[at..end]));
                let shift = |byte: &&u8| matches!(**byte, SHIFT_OUT | SHIFT_IN);
                if let Some(shift) = buffer[at..end].iter().rfind(shift) {
                    self.shifted = *shift == SHIFT_OUT;
                }
                at = end;
                if end < next {
                    break;
                }
                continue;
            }
            match sequence(&buffer[at..]) {
                Some(length) => {
                    let sequence = &buffer[at..at + length];
                    let instead = if let Some(body) = acted_on(sequence) {
                        Some(Piece::Command(body))
                    } else if length > longest(sequence) {
                        let link = sequence.starts_with(b"\x1b]8;");
                        Some(Piece::Text(if link { NO_LINK } else { "" }.into()))
                    } else {
                        self.note(sequence);
                        None
                    };
                    if let Some(piece) = instead {
                        push_text(&mut pieces, &buffer[from..at]);
                        pieces.push(piece);
                        from = at + length;
                    }
                    at += length;
                }
                None if buffer.len() - at > longest(&buffer[at..]) => {
                    push_text(&mut pieces, &buffer[from..at]);
                    self.dropping = true;
                    if buffer.last() == Some(&ESC) {
                        self.held = vec![ESC];
                    }
                    return (pieces, plain);
                }
                None => break,
            }
        }
        push_text(&mut pieces, &buffer[from..at]);
        self.held = buffer.split_off(at);
        (pieces, plain)
    }

    /// Note what `sequence` sets of what is noted.
    fn note(&mut self, sequence: &[u8]) {
        match sequence {
            // A full reset.
            b"\x1bc" => {
                self.region = None;
                self.shifted = false;
            }
            // 80 or 132 columns: everything scrolls again.
            b"\x1b[?3h" | b"\x1b[?3l" => self.region = None,
            [ESC, b'[', rows @ .., b'r'] => {
                let Ok(rows) = std::str::from_utf8(rows) else {
                    return;
                };
                let mut rows = rows.split(';').map(|row| match row {
                    "" => Some(0),
                    row => row.parse::<usize>().ok(),
                });
                // `?…r` and the like are something else.
                let (Some(top), Some(bottom)) =
                    (rows.next().flatten(), rows.next().unwrap_or(Some(0)))
                else {
                    return;
                };
                let (top, bottom) = (top.max(1), Some(bottom).filter(|bottom| *bottom > 0));
                if bottom.is_none_or(|bottom| top < bottom) {
                    self.region = Some((top, bottom)).filter(|region| *region != (1, None));
                }
            }
            _ => {}
        }
    }
}

/// The most of a sequence that starts as `start` does that is taken in.
fn longest(start: &[u8]) -> usize {
    if start.starts_with(b"\x1b]52;") {
        LONGEST_COPY
    } else if start.starts_with(b"\x1b]8;") {
        LONGEST_LINK
    } else {
        LONGEST
    }
}

/// Where in `bytes` the sequence they are inside of ends.
fn dropped_until(bytes: &[u8]) -> Option<usize> {
    let ends = |byte: &u8| *byte == BEL || CANCEL.contains(byte) || *byte == ESC;
    let at = bytes.iter().position(ends)?;
    if bytes[at] != ESC {
        return Some(at + 1);
    }
    // `ESC \` ends it; any other sequence cuts it short.
    match bytes.get(at + 1)? {
        b'\\' => Some(at + 2),
        _ => Some(at),
    }
}

fn push_text(pieces: &mut Vec<Piece>, bytes: &[u8]) {
    if !bytes.is_empty() {
        pieces.push(Piece::Text(String::from_utf8_lossy(bytes).into_owned()));
    }
}

/// How many bytes at the end of `text` start a character that is not all
/// there yet.
fn cut_character(text: &[u8]) -> usize {
    for back in 1..=text.len().min(3) {
        let byte = text[text.len() - back];
        let length = match byte {
            0xc0..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf7 => 4,
            0x80..=0xbf => continue,
            _ => return 0,
        };
        return if length > back { back } else { 0 };
    }
    0
}

/// The length of the escape sequence `bytes` start with, or `None` if its
/// end has not come yet.
fn sequence(bytes: &[u8]) -> Option<usize> {
    match *bytes.get(1)? {
        b'[' => {
            for (index, byte) in bytes.iter().enumerate().skip(2) {
                match byte {
                    0x40..=0x7e => return Some(index + 1),
                    byte if CANCEL.contains(byte) => return Some(index + 1),
                    &ESC => return Some(index),
                    _ => {}
                }
            }
            None
        }
        kind @ (b']' | b'P' | b'X' | b'^' | b'_') => {
            for (index, byte) in bytes.iter().enumerate().skip(2) {
                match byte {
                    &BEL if kind == b']' => return Some(index + 1),
                    byte if CANCEL.contains(byte) => return Some(index + 1),
                    &ESC => {
                        return match bytes.get(index + 1)? {
                            b'\\' => Some(index + 2),
                            _ => Some(index),
                        };
                    }
                    _ => {}
                }
            }
            None
        }
        0x20..=0x2f => bytes
            .iter()
            .skip(2)
            .position(|byte| !(0x20..=0x2f).contains(byte))
            .map(|index| index + 3),
        // An escape cut short by another.
        ESC => Some(1),
        _ => Some(2),
    }
}

/// The body of `sequence` if it is one this crate acts on.
fn acted_on(sequence: &[u8]) -> Option<String> {
    let body = sequence.strip_prefix(b"\x1b]")?;
    let body = body
        .strip_suffix(b"\x1b\\")
        .or_else(|| body.strip_suffix(&[BEL]))?;
    [&b"133;"[..], b"633;", b"7;", b"9;9;"]
        .iter()
        .any(|kind| body.starts_with(kind))
        .then(|| String::from_utf8_lossy(body).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(text: &str) -> Piece {
        Piece::Text(text.into())
    }

    fn command(body: &str) -> Piece {
        Piece::Command(body.into())
    }

    #[test]
    fn marks_are_told_apart_from_what_is_drawn() {
        let (pieces, plain) =
            Scanner::default().feed(b"a\x1b[1mb\x1b]133;A\x07$ \x1b]133;B\x1b\\\x1b]0;title\x07c");
        assert_eq!(
            pieces,
            [
                text("a\x1b[1mb"),
                command("133;A"),
                text("$ "),
                command("133;B"),
                text("\x1b]0;title\x07c"),
            ]
        );
        assert_eq!(plain, "ab$ c");
    }

    /// However output is cut into reads, the pieces join up to the same
    /// text and the same marks, and no piece ends mid-sequence.
    #[test]
    fn a_read_may_end_anywhere() {
        let output = "é\x1b[38;5;1m→\x1b]633;E;echo a\x07x\x1b(B🦀\x1b]133;D;1\x1b\\\x1bMz";
        let joined = |reads: &[&[u8]]| {
            let mut scanner = Scanner::default();
            let mut drawn = String::new();
            let mut commands = Vec::new();
            for read in reads {
                for piece in scanner.feed(read).0 {
                    match piece {
                        Piece::Text(text) => {
                            assert!(!text.contains('\u{fffd}'), "a character was cut: {text:?}");
                            drawn.push_str(&text);
                        }
                        Piece::Command(body) => commands.push(body),
                    }
                }
            }
            (drawn, commands)
        };
        let whole = joined(&[output.as_bytes()]);
        assert_eq!(whole.0, "é\x1b[38;5;1m→x\x1b(B🦀\x1bMz");
        assert_eq!(whole.1, ["633;E;echo a", "133;D;1"]);
        for cut in 0..output.len() {
            let (first, second) = output.as_bytes().split_at(cut);
            assert_eq!(joined(&[first, second]), whole, "cut at {cut}");
        }
        let bytes: Vec<&[u8]> = output.as_bytes().chunks(1).collect();
        assert_eq!(joined(&bytes), whole);
    }

    #[test]
    fn a_sequence_that_never_ends_is_not_held_for_ever() {
        // It is left out up to its end, however that is cut.
        let mut scanner = Scanner::default();
        assert_eq!(scanner.feed(b"a\x1bPq").0, [text("a")]);
        assert!(scanner.feed(&vec![b'A'; LONGEST + 1]).0.is_empty());
        assert!(scanner.held.is_empty());
        assert!(scanner.feed(b"AAAA\x1b").0.is_empty());
        assert_eq!(scanner.feed(b"\\b").0, [text("b")]);
        // A clipboard's text may be longer, a link's address may not: its
        // text then links nowhere.
        let long = "A".repeat(LONGEST + 1);
        let copy = format!("\x1b]52;c;{long}\x07");
        assert_eq!(Scanner::default().feed(copy.as_bytes()).0, [text(&copy)]);
        let link = format!("\x1b]8;;https://{long}\x07here");
        assert_eq!(
            Scanner::default().feed(link.as_bytes()).0,
            [text(NO_LINK), text("here")]
        );
        // And one cut short by a new one, or cancelled, holds nothing.
        assert_eq!(
            Scanner::default().feed(b"\x1b[12\x1b[1mok\x1b]0;t\x18z").0,
            [text("\x1b[12\x1b[1mok\x1b]0;t\x18z")]
        );
    }
}
