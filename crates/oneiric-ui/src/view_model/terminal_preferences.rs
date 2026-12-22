//! How terminals look and behave in this app: client preferences (ADR
//! 0006, ADR 0026). How they run (the shell, its variables, the
//! scrollback) are the daemon's settings.
//!
//! The defaults are Zed's, but for the terminal's title in its tab, which
//! Zed shows elsewhere. The settings window shows, changes and resets each
//! by its key ([`PREFERENCES`]), so adding one is a field here and its row
//! there.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Every preference about terminals, as this app keeps them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TerminalPreferences {
    /// The font; empty for the one code is in.
    pub font_family: String,
    /// In pixels.
    pub font_size: u16,
    pub font_weight: FontWeight,
    pub line_height: LineHeight,
    /// The line height when it is [`LineHeight::Custom`], in percent of
    /// the font's size.
    pub custom_line_height: u16,
    pub ligatures: bool,
    /// Fonts to look in for characters the main one lacks, separated by
    /// commas.
    pub font_fallbacks: String,
    pub cursor_shape: CursorShape,
    pub cursor_blinking: CursorBlinking,
    pub dock: Dock,
    /// In pixels, when docked at the bottom.
    pub default_height: u16,
    /// In pixels, when docked at a side.
    pub default_width: u16,
    pub scrollbar: ScrollbarShow,
    pub title_in_tab: bool,
    /// The least APCA contrast between text and what is behind it, 0 to
    /// 106; 0 leaves colours as they are.
    pub minimum_contrast: u16,
    pub count_badge: bool,
    pub copy_on_select: bool,
    pub keep_selection_on_copy: bool,
    pub option_as_meta: bool,
    pub alternate_scroll: bool,
    pub links: bool,
    pub bell: Bell,
    pub ask_before_closing: bool,
    /// Claude's commands show in a tab of their own.
    pub agent_commands: bool,
}

impl Default for TerminalPreferences {
    fn default() -> Self {
        Self {
            font_family: String::new(),
            font_size: 13,
            font_weight: FontWeight::Regular,
            line_height: LineHeight::Standard,
            custom_line_height: 130,
            ligatures: false,
            font_fallbacks: String::new(),
            cursor_shape: CursorShape::Block,
            cursor_blinking: CursorBlinking::TerminalControlled,
            dock: Dock::Bottom,
            default_height: 320,
            default_width: 640,
            scrollbar: ScrollbarShow::Scrolling,
            title_in_tab: true,
            minimum_contrast: 45,
            count_badge: false,
            copy_on_select: false,
            keep_selection_on_copy: true,
            option_as_meta: false,
            alternate_scroll: true,
            links: true,
            bell: Bell::Off,
            ask_before_closing: true,
            agent_commands: true,
        }
    }
}

macro_rules! choices {
    ($(#[$meta:meta])* $name:ident { $($(#[$variant_meta:meta])* $variant:ident),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "camelCase")]
        pub enum $name { $($(#[$variant_meta])* $variant),+ }
    };
}

choices! { FontWeight { Light, Regular, Medium, Bold } }
choices! { LineHeight { Standard, Comfortable, Custom } }
choices! { CursorShape { Block, Bar, Underline, Hollow } }
choices! { CursorBlinking { Off, TerminalControlled, On } }
choices! {
    /// Where the terminal panel is, around the conversation.
    Dock { Bottom, Left, Right }
}
choices! { ScrollbarShow { Scrolling, Always, Never } }
choices! { Bell { Off, System } }

impl TerminalPreferences {
    /// How tall a line is, for a font of one pixel.
    pub fn line_height_ratio(&self) -> f32 {
        match self.line_height {
            LineHeight::Standard => 1.3,
            LineHeight::Comfortable => 1.618,
            LineHeight::Custom => f32::from(self.custom_line_height.clamp(100, 300)) / 100.,
        }
    }

    /// The font's weight, from 100 to 900.
    pub fn weight(&self) -> f32 {
        match self.font_weight {
            FontWeight::Light => 300.,
            FontWeight::Regular => 400.,
            FontWeight::Medium => 500.,
            FontWeight::Bold => 700.,
        }
    }

    /// The fallback fonts, in order.
    pub fn fallbacks(&self) -> Vec<String> {
        self.font_fallbacks
            .split(',')
            .map(str::trim)
            .filter(|font| !font.is_empty())
            .map(str::to_owned)
            .collect()
    }

    /// The value of the preference `key` names ([`PREFERENCES`]).
    pub fn value(&self, key: &str) -> Option<Value> {
        serde_json::to_value(self).ok()?.get(name_of(key)?).cloned()
    }

    /// These with the preference at `key` as `value`; `None` if it is
    /// already so, there is no such preference, or it cannot be that.
    pub fn with(&self, key: &str, value: Value) -> Option<Self> {
        let name = name_of(key)?;
        let mut all = serde_json::to_value(self).ok()?;
        *all.get_mut(name)? = value;
        let changed: Self = serde_json::from_value(all).ok()?;
        (changed != *self).then_some(changed)
    }

    /// What differs from the defaults, by name: what a file keeps, so a
    /// later default applies.
    pub fn changed(&self) -> serde_json::Map<String, Value> {
        let map = |preferences: &Self| match serde_json::to_value(preferences) {
            Ok(Value::Object(map)) => map,
            _ => serde_json::Map::new(),
        };
        let defaults = map(&Self::default());
        let mut changed = map(self);
        changed.retain(|name, value| defaults.get(name) != Some(value));
        changed
    }

    /// The preferences a file keeps as `changed`: a name or a value they
    /// do not take is left out, and named.
    pub fn from_changed(changed: &serde_json::Map<String, Value>) -> (Self, Vec<String>) {
        let mut unusable = Vec::new();
        let mut preferences = Self::default();
        for (name, value) in changed {
            let key = format!("{PREFIX}{name}");
            match preferences.with(&key, value.clone()) {
                Some(with) => preferences = with,
                None if preferences.value(&key).as_ref() == Some(value) => {}
                None => unusable.push(name.clone()),
            }
        }
        (preferences, unusable)
    }

    /// Whether the row at `key` says anything as things are: a custom line
    /// height only while it is used, a size only for where the panel is.
    pub fn applies(&self, key: &str) -> bool {
        match key {
            "terminal.customLineHeight" => self.line_height == LineHeight::Custom,
            "terminal.defaultHeight" => self.dock == Dock::Bottom,
            "terminal.defaultWidth" => self.dock != Dock::Bottom,
            "terminal.optionAsMeta" => cfg!(target_os = "macos"),
            _ => true,
        }
    }

    /// These with the preference at `key` at its default; `None` if it is
    /// already.
    pub fn reset(&self, key: &str) -> Option<Self> {
        self.with(key, Self::default().value(key)?)
    }
}

/// The key's own name (`fontSize` of `terminal.fontSize`).
fn name_of(key: &str) -> Option<&str> {
    key.strip_prefix(PREFIX)
}

/// What the keys start with; a daemon's setting's key may too, but for no
/// name that is here.
const PREFIX: &str = "terminal.";

/// One preference, as the settings window shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreferenceRow {
    pub key: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub control: PreferenceControl,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreferenceControl {
    /// A value of a few, each with its label, side by side.
    Choice(&'static [(&'static str, &'static str)]),
    /// The same in a menu, for labels too long to stand side by side.
    Menu(&'static [(&'static str, &'static str)]),
    Switch,
    Number {
        min: u64,
        max: u64,
        unit: &'static str,
    },
    /// Words; what stands there while there are none.
    Text {
        placeholder: &'static str,
    },
}

const fn row(
    key: &'static str,
    title: &'static str,
    description: &'static str,
    control: PreferenceControl,
) -> PreferenceRow {
    PreferenceRow {
        key,
        title,
        description,
        control,
    }
}

const fn number(min: u64, max: u64, unit: &'static str) -> PreferenceControl {
    PreferenceControl::Number { min, max, unit }
}

/// Every preference about terminals, in the design's order (boards 5 and
/// 6).
pub const PREFERENCES: &[PreferenceRow] = &[
    row(
        "terminal.fontFamily",
        "Family",
        "Leave it empty for the font code is in, Lilex.",
        PreferenceControl::Text {
            placeholder: "Lilex",
        },
    ),
    row("terminal.fontSize", "Size", "", number(6, 72, "px")),
    row(
        "terminal.fontWeight",
        "Weight",
        "The nearest the font has.",
        PreferenceControl::Menu(&[
            ("light", "Light · 300"),
            ("regular", "Regular · 400"),
            ("medium", "Medium · 500"),
            ("bold", "Bold · 700"),
        ]),
    ),
    row(
        "terminal.lineHeight",
        "Line height",
        "",
        PreferenceControl::Choice(&[
            ("standard", "Standard"),
            ("comfortable", "Comfortable"),
            ("custom", "Custom"),
        ]),
    ),
    row(
        "terminal.customLineHeight",
        "Custom line height",
        "Of the font’s size.",
        number(100, 300, "%"),
    ),
    row(
        "terminal.ligatures",
        "Ligatures",
        "",
        PreferenceControl::Switch,
    ),
    row(
        "terminal.fontFallbacks",
        "Fallback fonts",
        "For symbols the main font doesn’t have, separated by commas. The fonts must be installed.",
        PreferenceControl::Text {
            placeholder: "Symbols Nerd Font",
        },
    ),
    row(
        "terminal.cursorShape",
        "Cursor",
        "",
        PreferenceControl::Choice(&[
            ("block", "Block"),
            ("bar", "Bar"),
            ("underline", "Underline"),
            ("hollow", "Hollow"),
        ]),
    ),
    row(
        "terminal.cursorBlinking",
        "Cursor blinking",
        "",
        PreferenceControl::Menu(&[
            ("off", "Off"),
            ("terminalControlled", "Let the program decide"),
            ("on", "On"),
        ]),
    ),
    row(
        "terminal.dock",
        "Panel position",
        "",
        PreferenceControl::Choice(&[("bottom", "Bottom"), ("left", "Left"), ("right", "Right")]),
    ),
    row(
        "terminal.defaultHeight",
        "Default height",
        "At the bottom.",
        number(100, 2000, "px"),
    ),
    row(
        "terminal.defaultWidth",
        "Default width",
        "At a side.",
        number(200, 3000, "px"),
    ),
    row(
        "terminal.scrollbar",
        "Scrollbar",
        "",
        PreferenceControl::Menu(&[
            ("scrolling", "Show while scrolling"),
            ("always", "Always"),
            ("never", "Never"),
        ]),
    ),
    row(
        "terminal.titleInTab",
        "Terminal title in the tab bar",
        "Programs can set it; falls back to the shell.",
        PreferenceControl::Switch,
    ),
    row(
        "terminal.minimumContrast",
        "Minimum contrast",
        "Raises the contrast of text that is hard to read on what is behind it. 0 turns it off.",
        number(0, 106, ""),
    ),
    row(
        "terminal.countBadge",
        "Count on the terminal button",
        "",
        PreferenceControl::Switch,
    ),
    row(
        "terminal.copyOnSelect",
        "Copy on select",
        "",
        PreferenceControl::Switch,
    ),
    row(
        "terminal.keepSelectionOnCopy",
        "Keep the selection after copying",
        "",
        PreferenceControl::Switch,
    ),
    row(
        "terminal.optionAsMeta",
        "Use Option as Meta",
        "On macOS, for Emacs and other programs that expect Alt. Elsewhere Alt always is.",
        PreferenceControl::Switch,
    ),
    row(
        "terminal.alternateScroll",
        "Scroll sends arrow keys in full-screen programs",
        "Like vim, less and htop.",
        PreferenceControl::Switch,
    ),
    row(
        "terminal.links",
        "Clickable file paths and links",
        if cfg!(target_os = "macos") {
            "Cmd-click shows a changed file in Changes, opens any other with its own app, and links \
             in your browser."
        } else {
            "Ctrl-click shows a changed file in Changes, opens any other with its own app, and \
             links in your browser."
        },
        PreferenceControl::Switch,
    ),
    row(
        "terminal.bell",
        "Bell",
        "",
        PreferenceControl::Menu(&[("off", "Off"), ("system", "System sound")]),
    ),
    row(
        "terminal.askBeforeClosing",
        "Ask before closing a terminal that’s still running",
        "",
        PreferenceControl::Switch,
    ),
    row(
        "terminal.agentCommands",
        "Show Claude’s commands as a terminal tab",
        "Read-only; you can run each again or take over.",
        PreferenceControl::Switch,
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// Every row names a field, and every value it offers is one the field
    /// takes; every field has a row.
    #[test]
    fn each_preference_has_a_row_that_can_change_it() {
        let defaults = TerminalPreferences::default();
        for row in PREFERENCES {
            let value = defaults.value(row.key).unwrap();
            let offered = match row.control {
                PreferenceControl::Choice(choices) | PreferenceControl::Menu(choices) => {
                    assert!(choices.iter().any(|(choice, _)| value == *choice));
                    choices.iter().map(|(choice, _)| (*choice).into()).collect()
                }
                PreferenceControl::Switch => vec![Value::Bool(true), Value::Bool(false)],
                PreferenceControl::Number { min, max, .. } => {
                    let now = value.as_u64().unwrap();
                    assert!((min..=max).contains(&now), "{}", row.key);
                    vec![min.into(), max.into()]
                }
                PreferenceControl::Text { .. } => vec!["Font".into()],
            };
            for value in offered {
                let same = defaults.value(row.key).as_ref() == Some(&value);
                let changed = defaults.with(row.key, value.clone());
                assert_eq!(changed.is_none(), same, "{} {value}", row.key);
                if let Some(changed) = changed {
                    assert_eq!(changed.value(row.key), Some(value));
                    assert_eq!(changed.reset(row.key), Some(defaults.clone()));
                }
            }
        }
        let fields = serde_json::to_value(&defaults).unwrap();
        assert_eq!(fields.as_object().unwrap().len(), PREFERENCES.len());
        assert_eq!(defaults.with("terminal.none", 1.into()), None);
        assert_eq!(defaults.with("terminal.dock", "top".into()), None);
    }

    #[test]
    fn a_file_keeps_only_what_was_changed() {
        let changed = TerminalPreferences {
            font_size: 15,
            dock: Dock::Left,
            ..TerminalPreferences::default()
        };
        let mut kept = changed.changed();
        assert_eq!(
            Value::Object(kept.clone()),
            serde_json::json!({ "fontSize": 15, "dock": "left" })
        );
        kept.insert("bell".into(), 3.into());
        kept.insert("colour".into(), "red".into());
        kept.insert("ligatures".into(), false.into());
        let (read, unusable) = TerminalPreferences::from_changed(&kept);
        assert_eq!(read, changed);
        assert_eq!(unusable, ["bell", "colour"]);
        assert!(!read.applies("terminal.defaultHeight") && read.applies("terminal.defaultWidth"));
    }

    #[test]
    fn what_a_file_leaves_out_has_its_default() {
        let read: TerminalPreferences = serde_json::from_str(r#"{"fontSize":15}"#).unwrap();
        assert_eq!(read.font_size, 15);
        assert_eq!(read.default_height, 320);
        let custom = TerminalPreferences {
            line_height: LineHeight::Custom,
            custom_line_height: 200,
            font_fallbacks: " A, ,B ".into(),
            ..read
        };
        assert_eq!(custom.line_height_ratio(), 2.);
        assert_eq!(custom.fallbacks(), ["A", "B"]);
    }
}
