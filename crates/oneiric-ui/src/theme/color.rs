//! [`Color`]: the colour roles components take, resolved against the active
//! theme's [`OneiricColors`].

use gpui::{App, Hsla};

use super::{ActiveColors as _, OneiricColors};
use crate::view_model::{AgentKind, Tone};

/// A colour role, as in Zed's `ui::Color`. Components take a `Color`, never
/// an `Hsla`, and resolve it with [`Color::hsla`] when they render, so a
/// theme switch recolours them.
///
/// The first five are text tones (hierarchy); the rest mean state and come
/// from a view-model's [`Tone`] through `Color::from`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Color {
    #[default]
    Default,
    Secondary,
    Muted,
    /// Disabled controls and icons only, never body text (3.3:1).
    Disabled,
    Placeholder,
    Accent,
    Success,
    Warning,
    Error,
    Info,
    Added,
    Deleted,
    Modified,
    Merged,
    Agent(AgentKind),
}

impl Color {
    /// This colour in the active theme.
    pub fn hsla(self, cx: &App) -> Hsla {
        cx.colors().color(self)
    }
}

impl From<Tone> for Color {
    fn from(tone: Tone) -> Self {
        match tone {
            Tone::Accent => Color::Accent,
            Tone::Success => Color::Success,
            Tone::Warning => Color::Warning,
            Tone::Error => Color::Error,
            Tone::Info => Color::Info,
            Tone::Added => Color::Added,
            Tone::Deleted => Color::Deleted,
            Tone::Modified => Color::Modified,
            Tone::Merged => Color::Merged,
            Tone::Agent(agent) => Color::Agent(agent),
        }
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
            Color::Placeholder => self.text_muted,
            Color::Accent => self.accent,
            Color::Success => self.success,
            Color::Warning => self.warning,
            Color::Error => self.error,
            Color::Info => self.info,
            Color::Added => self.added,
            Color::Deleted => self.deleted,
            Color::Modified => self.modified,
            Color::Merged => self.merged,
            Color::Agent(agent) => self.agent.color(agent),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::bundled_colors;

    #[test]
    fn every_tone_becomes_the_colour_of_the_same_name() {
        let pairs = [
            (Tone::Accent, Color::Accent),
            (Tone::Success, Color::Success),
            (Tone::Warning, Color::Warning),
            (Tone::Error, Color::Error),
            (Tone::Info, Color::Info),
            (Tone::Added, Color::Added),
            (Tone::Deleted, Color::Deleted),
            (Tone::Modified, Color::Modified),
            (Tone::Merged, Color::Merged),
            (
                Tone::Agent(AgentKind::ClaudeCode),
                Color::Agent(AgentKind::ClaudeCode),
            ),
        ];
        for (tone, color) in pairs {
            assert_eq!(Color::from(tone), color);
        }
    }

    #[test]
    fn colours_resolve_to_their_tokens() {
        let colors = bundled_colors();
        let expected = [
            (Color::Default, colors.text),
            (Color::Secondary, colors.text_secondary),
            (Color::Muted, colors.text_muted),
            (Color::Disabled, colors.text_disabled),
            (Color::Placeholder, colors.text_muted),
            (Color::Accent, colors.accent),
            (Color::Success, colors.success),
            (Color::Warning, colors.warning),
            (Color::Error, colors.error),
            (Color::Info, colors.info),
            (Color::Added, colors.added),
            (Color::Deleted, colors.deleted),
            (Color::Modified, colors.modified),
            (Color::Merged, colors.merged),
            (
                Color::Agent(AgentKind::ClaudeCode),
                colors.agent.claude_code,
            ),
        ];
        for (color, value) in expected {
            assert_eq!(colors.color(color), value, "{color:?}");
        }
    }

    #[test]
    fn state_colours_are_the_values_the_design_system_settled() {
        let colors = bundled_colors();
        let hex = |color: Color| crate::theme::hex(colors.color(color));
        assert_eq!(hex(Color::Error), "#d97f84");
        assert_eq!(hex(Color::Accent), "#74ade8");
        assert_eq!(hex(Color::Agent(AgentKind::ClaudeCode)), "#d97757");
        assert_eq!(crate::theme::hex(colors.danger_filled), "#b84a51");
    }
}
