//! [`Color`]: the colour roles components take, resolved against the active
//! theme's [`OneiricColors`].

use gpui::{App, Hsla};

use super::{ActiveColors as _, OneiricColors};
use crate::view_model::Tone;

/// A colour role, as in Zed's `ui::Color`. Components take a `Color`, never
/// an `Hsla`, and resolve it with [`Color::hsla`] when they render.
///
/// The text tones give hierarchy; every other colour is a state, a [`Tone`]
/// from a view-model (`Color::from(tone)`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Color {
    #[default]
    Default,
    /// Text one step below the body (the `text_secondary` token), such as
    /// the window's caption glyphs.
    Secondary,
    Muted,
    /// Disabled controls and icons only, never body text (3.2:1).
    Disabled,
    /// Placeholders and hints (4.1:1): never the only place something is
    /// said.
    Placeholder,
    /// A state's hue.
    Tone(Tone),
}

impl Color {
    /// The text tones, strongest first.
    pub const TEXT: [Color; 5] = [
        Color::Default,
        Color::Secondary,
        Color::Muted,
        Color::Disabled,
        Color::Placeholder,
    ];

    /// This colour in the active theme.
    pub fn hsla(self, cx: &App) -> Hsla {
        cx.colors().color(self)
    }
}

impl From<Tone> for Color {
    fn from(tone: Tone) -> Self {
        Color::Tone(tone)
    }
}

impl OneiricColors {
    /// The value of `color` in these tokens.
    pub fn color(&self, color: Color) -> Hsla {
        match color {
            Color::Default => self.text,
            Color::Secondary => self.text_secondary,
            Color::Muted => self.text_muted,
            Color::Disabled => self.text_disabled,
            Color::Placeholder => self.text_placeholder,
            Color::Tone(tone) => self.tone(tone),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{bundled_colors, hex};
    use crate::view_model::AgentKind;

    #[test]
    fn text_tones_resolve_to_their_tokens() {
        let colors = bundled_colors();
        let expected = [
            colors.text,
            colors.text_secondary,
            colors.text_muted,
            colors.text_disabled,
            colors.text_placeholder,
        ];
        assert_eq!(Color::TEXT.map(|color| colors.color(color)), expected);
    }

    #[test]
    fn a_tone_is_its_own_colour() {
        let colors = bundled_colors();
        for tone in Tone::all() {
            assert_eq!(
                colors.color(Color::from(tone)),
                colors.tone(tone),
                "{tone:?}"
            );
        }
    }

    #[test]
    fn state_colours_are_the_values_the_design_system_settled() {
        let colors = bundled_colors();
        let hex_of = |tone: Tone| hex(colors.tone(tone));
        // Frappé's maroon, lighter than its red, so it passes on a selected
        // row (5.2:1).
        assert_eq!(hex_of(Tone::Error), "#ea999c");
        assert_eq!(hex_of(Tone::Accent), "#8caaee");
        assert_eq!(hex_of(Tone::Agent(AgentKind::ClaudeCode)), "#d97757");
        assert_eq!(hex(colors.danger_filled), "#ea999c");
    }
}
