//! How terminals look and behave in this app: client preferences (ADR
//! 0006, ADR 0027). How they run (the shell, its variables, the
//! scrollback) are the daemon's settings.
//!
//! The defaults are Zed's. The settings window shows, changes and resets each
//! by its key ([`PREFERENCES`]), so adding one is a field here and its row
//! there ([`super::preferences`]).

use serde::{Deserialize, Serialize};

use super::preferences::{PreferenceControl, PreferenceGroup, PreferenceRow, choices, number, row};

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

choices! { FontWeight { Light, Regular, Medium, Bold } }
choices! { LineHeight { Standard, Comfortable, Custom } }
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
}

impl PreferenceGroup for TerminalPreferences {
    const PREFIX: &'static str = "terminal.";
    const ROWS: &'static [PreferenceRow] = PREFERENCES;

    /// A custom line height only while it is used.
    fn applies(&self, key: &str) -> bool {
        match key {
            CUSTOM_LINE_HEIGHT => self.line_height == LineHeight::Custom,
            "terminal.optionAsMeta" => cfg!(target_os = "macos"),
            _ => true,
        }
    }
}

/// The line height's own number: a row under it, while it is custom.
pub const CUSTOM_LINE_HEIGHT: &str = "terminal.customLineHeight";

/// Every preference about terminals, in the order and by the names Zed's
/// settings have them, where it has them.
pub const PREFERENCES: &[PreferenceRow] = &[
    row("terminal.fontSize", "Font size", "", number(6, 72, "px")),
    row(
        "terminal.fontFamily",
        "Font family",
        "Leave it empty for the font code is in, Lilex.",
        PreferenceControl::Text {
            placeholder: "Lilex",
        },
    ),
    row(
        "terminal.fontFallbacks",
        "Font fallbacks",
        "For symbols the main font doesn’t have, separated by commas. The fonts must be installed.",
        PreferenceControl::Text {
            placeholder: "Symbols Nerd Font",
        },
    ),
    row(
        "terminal.fontWeight",
        "Font weight",
        "The nearest the font has.",
        PreferenceControl::Menu(&[
            ("light", "Light · 300"),
            ("regular", "Regular · 400"),
            ("medium", "Medium · 500"),
            ("bold", "Bold · 700"),
        ]),
    ),
    row(
        "terminal.ligatures",
        "Font ligatures",
        "",
        PreferenceControl::Switch,
    ),
    row(
        "terminal.lineHeight",
        "Line height",
        "",
        PreferenceControl::Menu(&[
            ("standard", "Standard"),
            ("comfortable", "Comfortable"),
            ("custom", "Custom"),
        ]),
    ),
    row(
        CUSTOM_LINE_HEIGHT,
        "Custom line height",
        "Of the font’s size.",
        number(100, 300, "%"),
    ),
    row(
        "terminal.alternateScroll",
        "Alternate scroll",
        "The mouse wheel sends arrow keys to full-screen programs, like vim, less and htop.",
        PreferenceControl::Switch,
    ),
    row(
        "terminal.optionAsMeta",
        "Option as meta",
        "On macOS, for Emacs and other programs that expect Alt. Elsewhere Alt always is.",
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
        "Keep selection on copy",
        "",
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
        "Audible bell",
        "Whether a program that rings the bell is heard.",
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
    use serde_json::Value;

    use super::*;
    use crate::view_model::preferences::assert_rows_change_every_field;

    #[test]
    fn each_preference_has_a_row_that_can_change_it() {
        assert_rows_change_every_field::<TerminalPreferences>();
        let defaults = TerminalPreferences::default();
        assert_eq!(defaults.with("terminal.none", 1.into()), None);
        assert_eq!(defaults.with("terminal.bell", "gong".into()), None);
    }

    #[test]
    fn a_file_keeps_only_what_was_changed() {
        let changed = TerminalPreferences {
            font_size: 15,
            bell: Bell::System,
            ..TerminalPreferences::default()
        };
        let mut kept = changed.changed();
        assert_eq!(
            Value::Object(kept.clone()),
            serde_json::json!({ "fontSize": 15, "bell": "system" })
        );
        kept.insert("fontWeight".into(), 3.into());
        kept.insert("colour".into(), "red".into());
        kept.insert("ligatures".into(), false.into());
        let (read, unusable) = TerminalPreferences::from_changed(&kept);
        assert_eq!(read, changed);
        assert_eq!(unusable, ["fontWeight", "colour"]);
        assert!(!read.applies(CUSTOM_LINE_HEIGHT) && read.applies("terminal.bell"));
    }

    #[test]
    fn what_a_file_leaves_out_has_its_default() {
        let read: TerminalPreferences = serde_json::from_str(r#"{"fontSize":15}"#).unwrap();
        assert_eq!(read.font_size, 15);
        assert_eq!(read.custom_line_height, 130);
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
