//! [`Elevation`]: the four surface levels, as in Zed's `ElevationIndex`.

use gpui::{BoxShadow, Hsla, px};

use super::OneiricColors;

/// How high a surface sits. There are four levels and nothing in between.
/// Panes are `Surface`, separated by 1px dividers; only cards and overlays
/// are raised.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Elevation {
    /// Behind the app: the window border, the scrim's base.
    Background,
    /// Every pane.
    Surface,
    /// Cards: the user message, an approval, an inline comment.
    Raised,
    /// Menus, popovers, dialogs, toasts.
    Overlay,
}

impl Elevation {
    pub const ALL: [Elevation; 4] = [
        Elevation::Background,
        Elevation::Surface,
        Elevation::Raised,
        Elevation::Overlay,
    ];

    pub fn background(self, colors: &OneiricColors) -> Hsla {
        match self {
            Elevation::Background => colors.window_background,
            Elevation::Surface => colors.background,
            Elevation::Raised | Elevation::Overlay => colors.surface_raised,
        }
    }

    /// The border around the surface, if it has one. A `Surface` has none of
    /// its own: panes draw [`OneiricColors::border`] dividers between them.
    pub fn border(self, colors: &OneiricColors) -> Option<Hsla> {
        match self {
            Elevation::Background | Elevation::Surface => None,
            Elevation::Raised => Some(colors.border_variant),
            Elevation::Overlay => Some(colors.border_strong),
        }
    }

    /// The drop shadow: only overlays cast one (`0 12 32`). Dialogs cast the
    /// deeper [`dialog_shadow`].
    pub fn shadow(self, colors: &OneiricColors) -> Vec<BoxShadow> {
        match self {
            Elevation::Overlay => {
                vec![BoxShadow::new(px(0.), px(12.), colors.shadow_overlay).blur_radius(px(32.))]
            }
            _ => Vec::new(),
        }
    }
}

/// The shadow of a dialog over the scrim (`0 20 48`).
pub fn dialog_shadow(colors: &OneiricColors) -> Vec<BoxShadow> {
    vec![BoxShadow::new(px(0.), px(20.), colors.shadow_dialog).blur_radius(px(48.))]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::bundled_colors;

    #[test]
    fn only_raised_surfaces_have_a_border_and_only_overlays_a_shadow() {
        let colors = bundled_colors();
        let borders = Elevation::ALL.map(|level| level.border(&colors));
        assert_eq!(
            borders,
            [
                None,
                None,
                Some(colors.border_variant),
                Some(colors.border_strong)
            ]
        );
        let shadows = Elevation::ALL.map(|level| level.shadow(&colors).len());
        assert_eq!(shadows, [0, 0, 0, 1]);
    }

    #[test]
    fn cards_and_overlays_share_the_raised_surface() {
        let colors = bundled_colors();
        let backgrounds = Elevation::ALL.map(|level| level.background(&colors));
        assert_eq!(
            backgrounds,
            [
                colors.window_background,
                colors.background,
                colors.surface_raised,
                colors.surface_raised
            ]
        );
    }
}
