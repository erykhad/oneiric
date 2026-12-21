//! Telling a terminal's output apart: text, the sequences this crate acts
//! on, and the ones it passes on whole.

/// The longest sequence held back until it is complete. A longer one (an
/// image, a huge clipboard write) is passed on as it comes.
const LONGEST_HELD: usize = 64 * 1024;

const ESC: u8 = 0x1b;
const BEL: u8 = 0x07;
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
#[derive(Debug, Default)]
pub(crate) struct Scanner {
    held: Vec<u8>,
}

impl Scanner {
    /// The pieces `bytes` complete, and their text without any sequence.
    pub(crate) fn feed(&mut self, bytes: &[u8]) -> (Vec<Piece>, String) {
        let mut buffer = std::mem::take(&mut self.held);
        buffer.extend_from_slice(bytes);
        let mut pieces = Vec::new();
        let mut plain = String::new();
        let mut at = 0;
        // Where the text not yet pushed starts.
        let mut from = 0;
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
                at = end;
                if end < next {
                    break;
                }
                continue;
            }
            match sequence(&buffer[at..]) {
                Some(length) => {
                    if let Some(body) = acted_on(&buffer[at..at + length]) {
                        push_text(&mut pieces, &buffer[from..at]);
                        pieces.push(Piece::Command(body));
                        from = at + length;
                    }
                    at += length;
                }
                None if buffer.len() - at > LONGEST_HELD => at = buffer.len(),
                None => break,
            }
        }
        push_text(&mut pieces, &buffer[from..at]);
        self.held = buffer.split_off(at);
        (pieces, plain)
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
        let mut scanner = Scanner::default();
        assert!(scanner.feed(b"\x1b]52;c;").0.is_empty());
        let (pieces, _) = scanner.feed(&vec![b'A'; LONGEST_HELD + 1]);
        assert_eq!(pieces.len(), 1);
        // And one cut short by a new one, or cancelled, holds nothing.
        assert_eq!(
            Scanner::default().feed(b"\x1b[12\x1b[1mok\x1b]0;t\x18z").0,
            [text("\x1b[12\x1b[1mok\x1b]0;t\x18z")]
        );
    }
}
