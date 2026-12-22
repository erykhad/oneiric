//! What a terminal sends for a key: xterm's sequences.
//!
//! Only keys that are not plain text are here: text comes from the input
//! handler, so dead keys, AltGr and input methods work.

use alacritty_terminal::term::TermMode;
use gpui::{Keystroke, Modifiers};

/// What `keystroke` sends in `mode`, or `None` for one that types text (or
/// nothing). `alt_is_meta`: Alt prefixes a character with Escape, as
/// everywhere but on a Mac, where Option types characters unless the user
/// says so.
pub(super) fn sequence(keystroke: &Keystroke, mode: TermMode, alt_is_meta: bool) -> Option<String> {
    let modifiers = &keystroke.modifiers;
    // The platform's own shortcuts are never a program's.
    if modifiers.platform {
        return None;
    }
    let key = keystroke.key.as_str();
    named(key, modifiers, mode)
        .or_else(|| function(key, modifiers))
        .or_else(|| {
            // AltGr is Ctrl and Alt on Windows: a key that types something
            // with both types it.
            let alt_gr = modifiers.control && modifiers.alt && keystroke.key_char.is_some();
            if alt_gr {
                return None;
            }
            let control = modifiers.control.then(|| control(key)).flatten();
            if modifiers.alt && alt_is_meta {
                let typed = match control {
                    Some(control) => control,
                    None => character(key, modifiers)?,
                };
                return Some(format!("\x1b{typed}"));
            }
            control.map(String::from)
        })
}

/// The keys that move, edit and submit.
fn named(key: &str, modifiers: &Modifiers, mode: TermMode) -> Option<String> {
    let alt = |sequence: &str| {
        if modifiers.alt {
            format!("\x1b{sequence}")
        } else {
            sequence.to_owned()
        }
    };
    let app_cursor = mode.contains(TermMode::APP_CURSOR);
    // `ESC [ A`, `ESC O A` where the program asked for it, and
    // `ESC [ 1 ; 5 A` with modifiers.
    let cursor = |end: char| match parameter(modifiers) {
        Some(modifiers) => format!("\x1b[1;{modifiers}{end}"),
        None if app_cursor => format!("\x1bO{end}"),
        None => format!("\x1b[{end}"),
    };
    Some(match key {
        // A new line rather than an end, for the programs that tell.
        "enter" if modifiers.shift => "\n".into(),
        "enter" => alt("\r"),
        "tab" if modifiers.shift => "\x1b[Z".into(),
        "tab" => alt("\t"),
        // Ctrl+Backspace deletes a word, as Ctrl+W does in every shell.
        "backspace" if modifiers.control => "\x17".into(),
        "backspace" => alt("\x7f"),
        "escape" => alt("\x1b"),
        "space" if modifiers.control => alt("\0"),
        "space" if modifiers.alt => return None,
        "up" => cursor('A'),
        "down" => cursor('B'),
        "right" => cursor('C'),
        "left" => cursor('D'),
        "home" => cursor('H'),
        "end" => cursor('F'),
        "insert" => numbered(2, modifiers),
        "delete" => numbered(3, modifiers),
        "pageup" => numbered(5, modifiers),
        "pagedown" => numbered(6, modifiers),
        _ => return None,
    })
}

fn function(key: &str, modifiers: &Modifiers) -> Option<String> {
    let number: u8 = key.strip_prefix('f')?.parse().ok()?;
    Some(match number {
        1..=4 => {
            let end = char::from(b'P' + number - 1);
            match parameter(modifiers) {
                Some(modifiers) => format!("\x1b[1;{modifiers}{end}"),
                None => format!("\x1bO{end}"),
            }
        }
        5 => numbered(15, modifiers),
        6..=10 => numbered(number + 11, modifiers),
        11..=12 => numbered(number + 12, modifiers),
        _ => return None,
    })
}

/// `ESC [ 5 ~`, or `ESC [ 5 ; 2 ~` with modifiers.
fn numbered(number: u8, modifiers: &Modifiers) -> String {
    match parameter(modifiers) {
        Some(modifiers) => format!("\x1b[{number};{modifiers}~"),
        None => format!("\x1b[{number}~"),
    }
}

/// How xterm numbers modifiers held with a key; none for none.
fn parameter(modifiers: &Modifiers) -> Option<u8> {
    let held =
        u8::from(modifiers.shift) + 2 * u8::from(modifiers.alt) + 4 * u8::from(modifiers.control);
    (held > 0).then_some(held + 1)
}

/// The control character Ctrl makes of `key`.
fn control(key: &str) -> Option<char> {
    let mut characters = key.chars();
    let (key, None) = (characters.next()?, characters.next()) else {
        return None;
    };
    let code = match key {
        'a'..='z' => u32::from(key) - u32::from('a') + 1,
        '@' | '2' | '`' => 0,
        '[' | '3' => 0x1b,
        '\\' | '4' => 0x1c,
        ']' | '5' => 0x1d,
        '^' | '6' => 0x1e,
        '_' | '/' | '-' | '7' => 0x1f,
        '?' | '8' => 0x7f,
        _ => return None,
    };
    char::from_u32(code)
}

/// The character `key` types without Alt, which some systems do not say.
fn character(key: &str, modifiers: &Modifiers) -> Option<char> {
    let mut characters = key.chars();
    let (key, None) = (characters.next()?, characters.next()) else {
        return None;
    };
    Some(if modifiers.shift {
        key.to_ascii_uppercase()
    } else {
        key
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sent(keys: &'static str, mode: TermMode) -> Option<String> {
        sequence(&Keystroke::parse(keys).unwrap(), mode, true)
    }

    #[test]
    fn keys_send_what_xterm_does() {
        for (keys, expected) in [
            ("enter", "\r"),
            ("shift-enter", "\n"),
            ("tab", "\t"),
            ("shift-tab", "\x1b[Z"),
            ("backspace", "\x7f"),
            ("alt-backspace", "\x1b\x7f"),
            ("ctrl-backspace", "\x17"),
            ("escape", "\x1b"),
            ("up", "\x1b[A"),
            ("ctrl-left", "\x1b[1;5D"),
            ("shift-alt-end", "\x1b[1;4F"),
            ("delete", "\x1b[3~"),
            ("shift-pageup", "\x1b[5;2~"),
            ("f1", "\x1bOP"),
            ("f5", "\x1b[15~"),
            ("f6", "\x1b[17~"),
            ("f10", "\x1b[21~"),
            ("ctrl-f12", "\x1b[24;5~"),
            ("ctrl-c", "\x03"),
            ("ctrl-space", "\0"),
            ("ctrl-[", "\x1b"),
            ("ctrl-/", "\x1f"),
            ("alt-b", "\x1bb"),
            ("alt-shift-b", "\x1bB"),
            ("ctrl-alt-c", "\x1b\x03"),
        ] {
            assert_eq!(
                sent(keys, TermMode::empty()).as_deref(),
                Some(expected),
                "{keys}"
            );
        }
        assert_eq!(sent("up", TermMode::APP_CURSOR).as_deref(), Some("\x1bOA"));
        assert_eq!(
            sent("ctrl-up", TermMode::APP_CURSOR).as_deref(),
            Some("\x1b[1;5A")
        );
    }

    #[test]
    fn text_and_the_platforms_keys_are_not_sent_here() {
        for keys in ["a", "shift-a", "space", "é", "cmd-c", "f13"] {
            assert_eq!(sent(keys, TermMode::empty()), None, "{keys}");
        }
        // AltGr types what it types.
        let alt_gr = Keystroke {
            key_char: Some("@".into()),
            ..Keystroke::parse("ctrl-alt-q").unwrap()
        };
        assert_eq!(sequence(&alt_gr, TermMode::empty(), true), None);
        // So does Option on a Mac, unless it is Meta.
        let option = Keystroke::parse("alt-b").unwrap();
        assert_eq!(sequence(&option, TermMode::empty(), false), None);
    }
}
