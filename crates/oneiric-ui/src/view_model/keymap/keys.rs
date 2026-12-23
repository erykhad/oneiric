//! A keystroke: read as the keymap file spells it, shown as a key cap has
//! it, and found by what is typed in a search box.

use std::fmt;

use super::MAC;

/// The keys that are not one character, as GPUI names them, besides the
/// function keys.
const NAMED: [&str; 18] = [
    "back",
    "backspace",
    "delete",
    "down",
    "end",
    "enter",
    "escape",
    "forward",
    "home",
    "insert",
    "left",
    "menu",
    "pagedown",
    "pageup",
    "right",
    "space",
    "tab",
    "up",
];

/// One keystroke: a key with modifiers.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct Keys {
    pub function: bool,
    pub ctrl: bool,
    pub alt: bool,
    /// Cmd on macOS, the Windows key on Windows.
    pub platform: bool,
    pub shift: bool,
    /// Its name as GPUI has it: `k`, `pagedown`, `-`.
    pub key: String,
}

impl Keys {
    /// The keystroke the keymap file spells `text` (`ctrl-shift-k`), as GPUI
    /// reads it; `None` if there is no such key.
    pub fn parse(text: &str) -> Option<Self> {
        Self::parse_for(text, MAC)
    }

    pub(super) fn parse_for(text: &str, mac: bool) -> Option<Self> {
        let mut keys = Self::default();
        let mut rest = text;
        // Of `ctrl--`, the last dash is the key.
        while let Some((modifier, after)) = rest.split_once('-').filter(|(it, _)| !it.is_empty()) {
            match modifier.to_ascii_lowercase().as_str() {
                "fn" => keys.function = true,
                "ctrl" => keys.ctrl = true,
                "alt" => keys.alt = true,
                "shift" => keys.shift = true,
                "cmd" | "win" | "super" => keys.platform = true,
                "secondary" if mac => keys.platform = true,
                "secondary" => keys.ctrl = true,
                _ => return None,
            }
            rest = after;
        }
        let mut chars = rest.chars();
        let known = match (chars.next(), chars.next()) {
            (Some(key), None) => {
                keys.shift |= key.is_ascii_uppercase();
                !key.is_whitespace() && !key.is_control()
            }
            _ => is_named(&rest.to_ascii_lowercase()),
        };
        keys.key = rest.to_lowercase();
        known.then_some(keys)
    }

    /// It is this key with no modifier.
    pub(super) fn is(&self, key: &str) -> bool {
        self.key == key && !(self.shift || self.holds())
    }

    /// A modifier is held that keeps a key from typing text.
    fn holds(&self) -> bool {
        self.function || self.ctrl || self.alt || self.platform
    }

    /// It types text.
    pub(super) fn types_text(&self) -> bool {
        !self.holds() && (self.key == "space" || self.key.chars().count() == 1)
    }

    /// As a key cap shows it: `Ctrl Shift G`, `⌃⇧G`.
    pub fn label(&self) -> String {
        self.label_for(MAC)
    }

    pub(super) fn label_for(&self, mac: bool) -> String {
        let modifiers = [
            (self.function, "Fn", "fn"),
            (self.ctrl, "Ctrl", "⌃"),
            (self.alt, "Alt", "⌥"),
            (self.shift, "Shift", "⇧"),
            (self.platform, "Win", "⌘"),
        ];
        let modifiers = modifiers
            .into_iter()
            .filter(|(held, ..)| *held)
            .map(|(_, name, symbol)| if mac { symbol } else { name });
        let key = match (self.key.as_str(), mac) {
            ("pagedown", _) => "Page Down".to_owned(),
            ("pageup", _) => "Page Up".to_owned(),
            ("escape", false) => "Esc".to_owned(),
            ("escape", true) => "⎋".to_owned(),
            ("backspace" | "delete", true) => "⌫".to_owned(),
            ("enter", true) => "⏎".to_owned(),
            ("left", true) => "←".to_owned(),
            ("right", true) => "→".to_owned(),
            ("up", true) => "↑".to_owned(),
            ("down", true) => "↓".to_owned(),
            (key, _) => {
                let mut chars = key.chars();
                chars.next().map_or_else(String::new, |first| {
                    first.to_uppercase().chain(chars).collect()
                })
            }
        };
        let parts: Vec<&str> = modifiers.chain([key.as_str()]).collect();
        parts.join(if mac { "" } else { " " })
    }

    /// It is among the keys someone means who types `query` in a search
    /// box: `ctrl+k`, `Ctrl K`, `⌘K`, `shift`, `f2`, `ctrl+page`.
    pub fn matches(&self, query: &str) -> bool {
        let Some(typed) = Typed::read(query) else {
            return false;
        };
        let held = [self.ctrl, self.alt, self.shift, self.platform];
        let Some(key) = typed.key else {
            // Modifiers alone find every key held with them.
            return held
                .iter()
                .zip(typed.held)
                .all(|(held, typed)| *held || !typed);
        };
        let length = key.chars().count();
        if typed.held.contains(&true) {
            held == typed.held && (self.key == key || (length > 1 && self.key.starts_with(&key)))
        } else {
            // A letter or two alone are a word being typed, not a key.
            (length > 1 && self.key == key) || (length > 2 && self.key.starts_with(&key))
        }
    }
}

/// What a search box holds, read as keys.
struct Typed {
    /// Ctrl, Alt, Shift and Cmd.
    held: [bool; 4],
    key: Option<String>,
}

impl Typed {
    /// `None` if it is no keystroke, nor the start of one.
    fn read(query: &str) -> Option<Self> {
        let spaced = query
            .to_lowercase()
            .replace("page down", "pagedown")
            .replace("page up", "pageup")
            .replace('⌃', " ctrl ")
            .replace('⌥', " alt ")
            .replace('⇧', " shift ")
            .replace('⌘', " cmd ");
        let mut held = [false; 4];
        let mut key = None;
        for word in spaced
            .split([' ', '+', '-'])
            .filter(|word| !word.is_empty())
        {
            match word {
                "ctrl" | "control" => held[0] = true,
                "alt" | "option" | "opt" => held[1] = true,
                "shift" => held[2] = true,
                "cmd" | "command" | "win" | "super" => held[3] = true,
                _ if key.is_some() => return None,
                "esc" => key = Some("escape".to_owned()),
                "del" => key = Some("delete".to_owned()),
                "ins" => key = Some("insert".to_owned()),
                "return" => key = Some("enter".to_owned()),
                "pgdn" => key = Some("pagedown".to_owned()),
                "pgup" => key = Some("pageup".to_owned()),
                word => key = Some(word.to_owned()),
            }
        }
        (key.is_some() || held.contains(&true)).then_some(Self { held, key })
    }
}

/// As the keymap file spells it.
impl fmt::Display for Keys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let platform = if MAC { "cmd-" } else { "win-" };
        for (held, name) in [
            (self.function, "fn-"),
            (self.ctrl, "ctrl-"),
            (self.alt, "alt-"),
            (self.platform, platform),
            (self.shift, "shift-"),
        ] {
            if held {
                f.write_str(name)?;
            }
        }
        f.write_str(&self.key)
    }
}

fn is_named(key: &str) -> bool {
    let function = key
        .strip_prefix('f')
        .and_then(|number| number.parse::<u8>().ok())
        .is_some_and(|number| (1..=24).contains(&number));
    function || NAMED.contains(&key)
}
