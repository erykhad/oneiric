//! [`Elevation`]: the surface levels, as in Zed's `ElevationIndex`: crust
//! outside, mantle for panes, base for what floats or takes input.

use gpui::{BoxShadow, Hsla, px};

use super::OneiricColors;

/// How high a surface sits. There are four levels and nothing in between.
/// Panes are `Surface`, separated by 1px dividers; only what floats or takes
/// input is raised.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Elevation {
    /// Crust: the window frame, the title and status bars, wells.
    Background,
    /// Mantle: every pane.
    Surface,
    /// Base: the input box, the user's message, an approval.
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
            Elevation::Raised | Elevation::Overlay => Some(colors.border_variant),
        }
    }

    /// The drop shadow: only overlays cast one, a wide shadow (`0 10 28`
    /// in `shadow_overlay`) over a near one (`0 2 6` in
    /// `shadow_overlay_near`).
    pub fn shadow(self, colors: &OneiricColors) -> Vec<BoxShadow> {
        match self {
            Elevation::Overlay => vec![
                BoxShadow::new(px(0.), px(10.), colors.shadow_overlay).blur_radius(px(28.)),
                BoxShadow::new(px(0.), px(2.), colors.shadow_overlay_near).blur_radius(px(6.)),
            ],
            _ => Vec::new(),
        }
    }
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
                Some(colors.border_variant)
            ]
        );
        let shadows = Elevation::ALL.map(|level| level.shadow(&colors).len());
        assert_eq!(shadows, [0, 0, 0, 2]);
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
