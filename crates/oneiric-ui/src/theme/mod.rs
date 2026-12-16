//! Layer 0 of the design system: the theme.
//!
//! Two token sources, one theme file, one entry point:
//!
//! - gpui-component's [`Theme`] (read with `cx.theme()`) holds the base
//!   colours its primitives draw with. It loads from the `colors` and
//!   `highlight` sections of `oneiric.json` through [`ThemeRegistry`].
//! - [`OneiricColors`] (read with [`ActiveColors::colors`], `cx.colors()`)
//!   holds the rest of the design system's tokens, by the design system's
//!   names: surfaces, text tones, state and diff colours, agent colours. It
//!   loads from the `oneiric` section of the same theme in the same file.
//!
//! [`init`] sets both together, registers the bundled fonts and puts their
//! families on the theme. Components take a [`Color`] and the size enums,
//! never an `Hsla` or pixels; nothing outside this module writes a colour
//! literal (a test enforces it).
//!
//! oneiric is dark-only: there is one theme. gpui-component keeps a light
//! and a dark slot and switches between them on [`Theme::change`]; both
//! slots hold the oneiric theme, so no switch can bring in another palette.

mod color;
mod elevation;
mod fonts;
#[cfg(test)]
mod literals;
pub mod preview;
mod size;

pub use color::Color;
pub use elevation::{Elevation, dialog_shadow};
pub use fonts::{CODE_FAMILY, UI_FAMILY, tabular_figures};
pub use size::{BarHeight, ControlSize, HEADING_WEIGHT, IconSize, Radius, RowHeight, TextSize};

use gpui::{App, Global, Hsla, Rgba, SharedString, Styled, px};
use gpui_component::{ActiveTheme as _, Theme, ThemeRegistry};
use serde::Deserialize;

use crate::view_model::AgentKind;

/// The bundled theme file: a gpui-component theme set whose themes also
/// carry an `oneiric` section.
const THEME_FILE: &str = include_str!("oneiric.json");

/// The name of the one theme in the bundled theme file.
pub const THEME_NAME: &str = "Oneiric";

/// Why the theme could not be loaded. Both are bugs in what is bundled.
#[derive(Debug, thiserror::Error)]
pub enum ThemeError {
    #[error("the bundled theme file is invalid: {0}")]
    Invalid(String),
    #[error("the bundled fonts could not be registered: {0}")]
    Fonts(String),
}

/// The design system's colour tokens beyond gpui-component's set, for one
/// theme. Names follow Zed where Zed has one.
/// Hues appear only for state.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OneiricColors {
    // Surfaces and borders.
    /// Behind the app: the window border, the scrim's base.
    pub window_background: Hsla,
    /// Every pane.
    pub background: Hsla,
    /// Cards and overlays.
    pub surface_raised: Hsla,
    /// Inputs, the search trigger, banners, label chips, the selected run.
    pub element_background: Hsla,
    /// A selected row, an active pill tab, a secondary button.
    pub element_selected: Hsla,
    /// Hover, the highlighted palette option.
    pub element_hover: Hsla,
    /// A primary (filled) button.
    pub element_filled: Hsla,
    /// A switch that is off, a quote rule.
    pub element_track: Hsla,
    /// Pane dividers, toolbar bottoms.
    pub border: Hsla,
    /// Card borders.
    pub border_variant: Hsla,
    /// Chips, the overlay border, menu separators.
    pub border_strong: Hsla,

    // Text, strongest first.
    /// Text on a destructive (`danger_filled`) button: white, 5.1:1.
    pub text_on_filled: Hsla,
    /// Text on filled neutral buttons.
    pub text_strong: Hsla,
    /// Default text.
    pub text: Hsla,
    /// Code in diffs.
    pub text_code: Hsla,
    /// Secondary rows, plan steps still to do.
    pub text_secondary: Hsla,
    /// Folder icons, key hints on buttons.
    pub icon: Hsla,
    /// Meta, counts, captions, placeholders.
    pub text_muted: Hsla,
    /// Line numbers, hunk markers.
    pub text_gutter: Hsla,
    /// Disabled controls, idle rings, file icons. Never body text.
    pub text_disabled: Hsla,
    /// The `·` in meta lines.
    pub separator: Hsla,

    // State.
    /// Links, running, focus, the selected diff line.
    pub accent: Hsla,
    pub accent_hover: Hsla,
    pub accent_background: Hsla,
    pub info: Hsla,
    pub info_background: Hsla,
    /// A switch's track when on.
    pub switch_on: Hsla,
    /// Passed, an open PR.
    pub success: Hsla,
    /// Behind a success pill.
    pub success_background: Hsla,
    /// Added lines, `+N`.
    pub added: Hsla,
    /// Behind an added diff line.
    pub added_background: Hsla,
    /// Gutter numbers on added lines.
    pub added_gutter: Hsla,
    /// Failed, CI failing.
    pub error: Hsla,
    pub error_background: Hsla,
    /// Deleted lines, `−N`.
    pub deleted: Hsla,
    pub deleted_background: Hsla,
    /// Gutter numbers on deleted lines.
    pub deleted_gutter: Hsla,
    /// A destructive dialog button.
    pub danger_filled: Hsla,
    /// Needs you, in progress.
    pub warning: Hsla,
    /// Modified, local commits.
    pub modified: Hsla,
    /// A merged PR.
    pub merged: Hsla,
    /// Behind modal overlays.
    pub scrim: Hsla,
    /// The shadow an overlay casts.
    pub shadow_overlay: Hsla,
    /// The shadow a dialog casts.
    pub shadow_dialog: Hsla,

    /// Each agent's glyph colour, from the provider's brand guidelines.
    pub agent: AgentColors,
}

impl Global for OneiricColors {}

/// The glyph colour of each [`AgentKind`].
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentColors {
    pub claude_code: Hsla,
}

impl AgentColors {
    pub fn color(&self, agent: AgentKind) -> Hsla {
        match agent {
            AgentKind::ClaudeCode => self.claude_code,
        }
    }
}

/// Reading the active [`OneiricColors`], like gpui-component's `ActiveTheme`.
pub trait ActiveColors {
    fn colors(&self) -> &OneiricColors;
}

impl ActiveColors for App {
    fn colors(&self) -> &OneiricColors {
        self.global::<OneiricColors>()
    }
}

/// The parts of the theme file this module reads itself.
#[derive(Deserialize)]
struct ThemeFile {
    themes: Vec<ThemeEntry>,
}

#[derive(Deserialize)]
struct ThemeEntry {
    name: SharedString,
    oneiric: OneiricColors,
}

/// The `oneiric` section of the bundled theme.
fn bundled() -> Result<OneiricColors, ThemeError> {
    let file: ThemeFile =
        serde_json::from_str(THEME_FILE).map_err(|err| ThemeError::Invalid(err.to_string()))?;
    file.themes
        .into_iter()
        .find(|theme| theme.name == THEME_NAME)
        .map(|theme| theme.oneiric)
        .ok_or_else(|| ThemeError::Invalid(format!("no theme named {THEME_NAME:?}")))
}

/// Load the oneiric theme into both token sources and register the bundled
/// fonts. Call once, after `gpui_component::init`.
pub fn init(cx: &mut App) -> Result<(), ThemeError> {
    let colors = bundled()?;
    ThemeRegistry::global_mut(cx)
        .load_themes_from_str(THEME_FILE)
        .map_err(|err| ThemeError::Invalid(err.to_string()))?;
    let config = ThemeRegistry::global(cx)
        .themes()
        .get(THEME_NAME)
        .cloned()
        .ok_or_else(|| ThemeError::Invalid(format!("no theme named {THEME_NAME:?}")))?;
    cx.set_global(colors);
    Theme::update(cx, |theme| {
        // Dark only: the light slot holds the same theme (see the module docs).
        theme.light_theme = config.clone();
        theme.apply_config(&config);
    });
    fonts::register(cx)
}

/// Text and surface styles from the tokens, for any styled element.
pub trait StyledTheme: Styled + Sized {
    /// Size, line height, weight and family of `size`.
    fn typography(self, size: TextSize, cx: &App) -> Self {
        let theme = cx.theme();
        let family = if size.is_mono() {
            theme.mono_font_family.clone()
        } else {
            theme.font_family.clone()
        };
        self.font_family(family)
            .text_size(size.size())
            .line_height(size.line_height())
            .font_weight(size.weight())
    }

    /// The background, border and shadow of `elevation`.
    fn elevation(self, elevation: Elevation, cx: &App) -> Self {
        let colors = cx.colors();
        let styled = self
            .bg(elevation.background(colors))
            .shadow(elevation.shadow(colors));
        match elevation.border(colors) {
            Some(border) => styled.border(px(1.)).border_color(border),
            None => styled,
        }
    }
}

impl<E: Styled> StyledTheme for E {}

/// `color` as `#rrggbb`, or `#rrggbbaa` when it is not opaque.
pub fn hex(color: Hsla) -> String {
    let Rgba { r, g, b, a } = Rgba::from(color);
    let byte = |channel: f32| (channel * 255.).round() as u8;
    let rgb = format!("#{:02x}{:02x}{:02x}", byte(r), byte(g), byte(b));
    if byte(a) == u8::MAX {
        rgb
    } else {
        format!("{rgb}{:02x}", byte(a))
    }
}

/// The bundled oneiric tokens, for tests.
#[cfg(test)]
pub(crate) fn bundled_colors() -> OneiricColors {
    bundled().unwrap()
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use gpui_component::ThemeMode;

    use super::*;

    #[test]
    fn the_bundled_theme_has_every_token() {
        // Deserialising fails on a missing or unknown token.
        let colors = bundled_colors();
        assert_eq!(hex(colors.background), "#1f2023");
        assert_eq!(hex(colors.scrim), "#0a0a0c80");
    }

    #[gpui::test]
    fn init_loads_the_theme_into_both_token_sources(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::init(cx).unwrap();
            let theme = cx.theme();
            assert!(theme.is_dark());
            assert_eq!(theme.theme_name().as_ref(), THEME_NAME);
            assert_eq!(cx.colors(), &bundled_colors());
        });
    }

    /// Asking gpui-component for light mode (as `Theme::change` and
    /// `Theme::sync_system_appearance` do) still yields the oneiric theme.
    #[gpui::test]
    fn the_app_stays_dark_when_asked_for_light_mode(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::init(cx).unwrap();
            let background = cx.theme().background;
            Theme::change(ThemeMode::Light, None, cx);
            let theme = cx.theme();
            assert!(theme.is_dark());
            assert_eq!(theme.theme_name().as_ref(), THEME_NAME);
            assert_eq!(theme.background, background);
        });
    }

    /// The `colors` section is gpui-component's view of the same tokens; it
    /// must say what the `oneiric` section says.
    #[gpui::test]
    fn gpui_components_colours_agree_with_the_oneiric_tokens(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::init(cx).unwrap();
            let (theme, colors) = (cx.theme(), cx.colors());
            let pairs = [
                ("background", theme.background, colors.background),
                ("foreground", theme.foreground, colors.text),
                ("border", theme.border, colors.border),
                (
                    "window.border",
                    theme.window_border,
                    colors.window_background,
                ),
                ("input.border", theme.input, colors.border_strong),
                ("ring", theme.ring, colors.accent),
                ("muted", theme.muted, colors.element_background),
                (
                    "muted.foreground",
                    theme.muted_foreground,
                    colors.text_muted,
                ),
                ("accent", theme.accent, colors.element_hover),
                ("primary", theme.primary, colors.element_filled),
                (
                    "primary.foreground",
                    theme.primary_foreground,
                    colors.text_strong,
                ),
                ("secondary", theme.secondary, colors.element_selected),
                ("popover", theme.popover, colors.surface_raised),
                ("list.hover", theme.list_hover, colors.element_hover),
                ("tab.active", theme.tab_active, colors.element_selected),
                ("switch", theme.switch, colors.element_track),
                ("danger", theme.danger, colors.danger_filled),
                (
                    "danger.foreground",
                    theme.danger_foreground,
                    colors.text_on_filled,
                ),
                ("success", theme.success, colors.success),
                ("warning", theme.warning, colors.warning),
                ("info", theme.info, colors.info),
                ("link", theme.link, colors.accent),
                ("link.hover", theme.link_hover, colors.accent_hover),
                ("overlay", theme.overlay, colors.scrim),
            ];
            let mismatches: Vec<_> = pairs
                .iter()
                .filter(|(_, theirs, ours)| theirs != ours)
                .map(|(name, theirs, ours)| format!("{name}: {} != {}", hex(*theirs), hex(*ours)))
                .collect();
            assert!(mismatches.is_empty(), "{mismatches:#?}");
        });
    }

    /// gpui-component caps the fill of a selected list or table row at 20%
    /// opacity. The theme gives those slots a translucent colour that lands
    /// exactly on `element_selected` over `background`, so selected rows in
    /// its List, Tree, Command and Table look like ours.
    #[gpui::test]
    fn capped_selection_fills_blend_to_element_selected(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::init(cx).unwrap();
            let (theme, colors) = (cx.theme(), cx.colors());
            for (name, fill) in [
                ("list.active", theme.list_active),
                ("table.active", theme.table_active),
            ] {
                assert!(fill.a <= 0.2, "{name} is {}, past the cap", hex(fill));
                let seen = Rgba::from(theme.background).blend(Rgba::from(fill));
                assert_eq!(hex(seen.into()), hex(colors.element_selected), "{name}");
            }
        });
    }

    /// The WCAG 2 contrast ratio of `a` against `b` (both opaque).
    fn contrast(a: Hsla, b: Hsla) -> f32 {
        let luminance = |color: Hsla| {
            let Rgba { r, g, b, .. } = Rgba::from(color);
            let linear = |c: f32| {
                if c <= 0.04045 {
                    c / 12.92
                } else {
                    ((c + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
        };
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// The contrast ratios the design promises, to one decimal.
    #[test]
    fn contrast_ratios_are_what_the_design_system_states() {
        let c = bundled_colors();
        let stated = [
            ("text", c.text, c.background, 12.0),
            ("text_code", c.text_code, c.background, 9.9),
            ("text_secondary", c.text_secondary, c.background, 9.1),
            ("icon", c.icon, c.background, 6.6),
            ("text_muted", c.text_muted, c.background, 5.6),
            ("text_gutter", c.text_gutter, c.background, 4.5),
            ("text_disabled", c.text_disabled, c.background, 3.3),
            (
                "text_strong on element_filled",
                c.text_strong,
                c.element_filled,
                10.5,
            ),
            (
                "text_on_filled on danger_filled",
                c.text_on_filled,
                c.danger_filled,
                5.1,
            ),
            (
                "error on element_selected",
                c.error,
                c.element_selected,
                4.9,
            ),
            (
                "text_muted on element_hover",
                c.text_muted,
                c.element_hover,
                4.5,
            ),
        ];
        let wrong: Vec<_> = stated
            .iter()
            .filter(|(_, text, surface, ratio)| {
                (contrast(*text, *surface) * 10.).round() / 10. != *ratio
            })
            .map(|(name, text, surface, ratio)| {
                format!("{name}: {:.2}, stated {ratio}", contrast(*text, *surface))
            })
            .collect();
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// Text that must be read passes WCAG AA (4.5:1) where it is drawn.
    #[test]
    fn readable_text_passes_aa_on_its_surface() {
        let c = bundled_colors();
        let pairs = [
            (
                "text_on_filled on danger_filled",
                c.text_on_filled,
                c.danger_filled,
            ),
            (
                "text_strong on element_filled",
                c.text_strong,
                c.element_filled,
            ),
            ("error on element_selected", c.error, c.element_selected),
            ("text_muted on element_hover", c.text_muted, c.element_hover),
            ("text_gutter on background", c.text_gutter, c.background),
        ];
        for (name, text, surface) in pairs {
            let ratio = contrast(text, surface);
            assert!(ratio >= 4.5, "{name}: {ratio:.2}");
        }
    }
}
