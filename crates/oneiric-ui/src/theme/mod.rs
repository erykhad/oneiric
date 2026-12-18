//! Layer 0 of the design system: the theme.
//!
//! Two token sources, one theme file, one entry point:
//!
//! - gpui-component's [`Theme`] (read with `cx.theme()`) holds the base
//!   colours its primitives draw with, and the UI and code font families.
//!   It loads from the `colors`, `highlight` and `font` keys of a theme in
//!   `assets/themes/oneiric.json`, in gpui-component's own theme format.
//! - [`OneiricColors`] (read with [`ActiveColors::colors`], `cx.colors()`)
//!   holds the rest of the design system's tokens, by the design system's
//!   names: surfaces, text tones, state and diff colours, agent colours. It
//!   loads from the `oneiric` section of the same theme in the same file.
//!
//! The file holds one theme per [`ThemeId`]: the same tokens in each of the
//! design canvas's palettes. [`init`] registers the bundled fonts, parses
//! every theme once and applies the default; [`set_theme`] applies another,
//! to both token sources at once, and redraws every window. Components take
//! a [`Color`] and the size enums, never an `Hsla` or pixels, and read the
//! tokens as they render, so nothing holds a colour across a switch;
//! nothing outside this module writes a colour literal (a test in `tests/`
//! enforces it).
//!
//! oneiric is dark-only: every theme is dark. gpui-component keeps a light
//! and a dark slot and switches between them on [`Theme::change`]; both
//! slots hold the active theme, so no switch can bring in another palette.

mod color;
mod elevation;
pub mod preview;
mod size;

pub use color::Color;
pub use elevation::Elevation;
pub use size::{
    BarHeight, ControlSize, ControlSized, HEADING_WEIGHT, IconSize, Radius, RowHeight,
    StyledTypography, TextSize, tabular_figures,
};

use std::collections::HashMap;
use std::rc::Rc;

use gpui::{App, AssetSource as _, Global, Hsla, Rgba, SharedString};
use gpui_component::{Theme, ThemeConfig};
use serde::Deserialize;

use crate::assets::Assets;
use crate::view_model::{AgentKind, ThemeId, Tone};

/// The bundled theme file, in [`Assets`]: a gpui-component theme set whose
/// themes also carry an `oneiric` section, one theme per [`ThemeId`].
const THEME_PATH: &str = "themes/oneiric.json";

/// Why the theme could not be loaded. Each is a bug in what is bundled.
#[derive(Debug, thiserror::Error)]
pub enum ThemeError {
    #[error("the bundled theme file could not be read")]
    Unreadable(#[source] anyhow::Error),
    #[error("the bundled theme file is invalid")]
    Invalid(#[from] serde_json::Error),
    #[error("the bundled theme file has no theme named {0:?}")]
    Missing(&'static str),
    #[error("the bundled fonts could not be registered")]
    Fonts(#[source] anyhow::Error),
}

/// One colour token: the group it is shown under, its name and its value.
#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub group: &'static str,
    pub name: SharedString,
    pub value: Hsla,
}

/// Declares [`OneiricColors`] and [`OneiricColors::tokens`] from one list,
/// so the struct, the token sheet and the tests cannot disagree on which
/// tokens exist.
macro_rules! colour_tokens {
    ($( $group:literal { $( $(#[doc = $doc:literal])* $name:ident ),+ $(,)? } )+) => {
        /// The design system's colour tokens beyond gpui-component's set.
        /// Names follow Zed where Zed has one. Hues appear only for state.
        #[derive(Debug, Clone, PartialEq, Deserialize)]
        #[serde(deny_unknown_fields)]
        pub struct OneiricColors {
            $( $( $(#[doc = $doc])* pub $name: Hsla, )+ )+
            /// Each agent's glyph colour, from the provider's brand
            /// guidelines.
            pub agent: AgentColors,
        }

        impl OneiricColors {
            /// Every colour token, in declaration order, agents last.
            pub fn tokens(&self) -> Vec<Token> {
                let named = [ $( $( ($group, stringify!($name), self.$name), )+ )+ ];
                named
                    .into_iter()
                    .map(|(group, name, value)| Token {
                        group,
                        name: SharedString::new_static(name),
                        value,
                    })
                    .chain(AgentKind::ALL.map(|agent| Token {
                        group: "Agents",
                        name: format!("agent.{agent:?}").into(),
                        value: self.agent.color(agent),
                    }))
                    .collect()
            }
        }
    };
}

colour_tokens! {
    "Surfaces and borders" {
        /// Crust: the window frame, the title bar, the status bar, wells.
        window_background,
        /// Mantle: every pane.
        background,
        /// Base: what floats or takes input: the input box, bubbles,
        /// cards, overlays.
        surface_raised,
        /// Crust again, as a well: form fields, banners, label chips.
        element_background,
        /// A selected row, an active tab.
        element_selected,
        /// Hover on a tinted control, never on a row.
        element_hover,
        /// Hover on a transparent element: a list row, a ghost button, a
        /// menu item (Zed's name). The same fill as `element_selected`:
        /// selected and hover look alike.
        ghost_element_hover,
        /// The menu or palette option the keyboard has highlighted.
        option_highlighted,
        /// A panel tab that is not open (Zed's name); the open one takes
        /// the pane's own background.
        tab_inactive_background,
        /// Surface0: a filled (primary) button, an empty send button.
        element_filled,
        /// Surface1: a filled button under the pointer, a switch that is
        /// off.
        element_track,
        /// Surface0: pane dividers, bar edges.
        border,
        /// Surface0: the edge of cards, fields and overlays.
        border_variant,
        /// Surface1: strong edges, chips.
        border_strong,
        /// Behind a person's initial in an avatar.
        avatar_background,
    }
    "Text" {
        /// Crust: text on a light fill (the red danger button, the ready
        /// send button).
        text_on_filled,
        /// Text on filled neutral buttons.
        text_strong,
        /// Titles, prose, values.
        text,
        /// Code in diffs.
        text_code,
        /// Subtext1: icons, secondary buttons, code in prose.
        text_secondary,
        /// Icons on buttons and in rows.
        icon,
        /// Subtext0: meta, captions, paths, counts.
        text_muted,
        /// Overlay1: placeholders and hints. Under 4.5:1, so never the only
        /// place something is said.
        text_placeholder,
        /// Overlay1: line numbers, hunk markers, timestamps.
        text_gutter,
        /// Overlay0: disabled controls only, never reading text.
        text_disabled,
        /// Surface2: the `·` in meta lines.
        separator,
    }
    "State" {
        /// Links, running, focus, mentions.
        accent,
        /// Links under the pointer (lavender).
        accent_hover,
        accent_background,
        info,
        info_background,
        /// A switch's track when on.
        switch_on,
        /// Passed, an open PR, done steps.
        success,
        /// Behind a success pill.
        success_background,
        /// Added lines, `+N`.
        added,
        /// Behind an added diff line.
        added_background,
        /// Gutter numbers on added lines.
        added_gutter,
        /// Failed, CI failing.
        error,
        error_background,
        /// Deleted lines, `−N`.
        deleted,
        deleted_background,
        /// Gutter numbers on deleted lines.
        deleted_gutter,
        /// The one button that destroys work.
        danger_filled,
        /// Needs you, supervised mode.
        warning,
        /// Modified files, local commits.
        modified,
        /// A merged PR.
        merged,
        /// Behind dialogs.
        scrim,
        /// The wide shadow an overlay casts.
        shadow_overlay,
        /// The near shadow an overlay casts, under the wide one.
        shadow_overlay_near,
        /// Behind a window's close button under the pointer (Windows).
        caption_close_hover,
    }
}

impl Global for OneiricColors {}

impl OneiricColors {
    /// The colour of `tone`: the one place a state becomes a hue.
    pub fn tone(&self, tone: Tone) -> Hsla {
        match tone {
            Tone::Accent => self.accent,
            Tone::Success => self.success,
            Tone::Warning => self.warning,
            Tone::Error => self.error,
            Tone::Info => self.info,
            Tone::Added => self.added,
            Tone::Deleted => self.deleted,
            Tone::Modified => self.modified,
            Tone::Merged => self.merged,
            Tone::Agent(agent) => self.agent.color(agent),
        }
    }
}

/// The glyph colour of each [`AgentKind`], keyed in the theme file by the
/// agent's snake_case name. Loading fails if an agent has no colour.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(try_from = "HashMap<AgentKind, Hsla>")]
pub struct AgentColors([Hsla; AgentKind::ALL.len()]);

impl AgentColors {
    pub fn color(&self, agent: AgentKind) -> Hsla {
        self.0[agent as usize]
    }
}

impl TryFrom<HashMap<AgentKind, Hsla>> for AgentColors {
    type Error = String;

    fn try_from(colors: HashMap<AgentKind, Hsla>) -> Result<Self, String> {
        let mut by_agent = [Hsla::default(); AgentKind::ALL.len()];
        for agent in AgentKind::ALL {
            by_agent[agent as usize] = *colors
                .get(&agent)
                .ok_or_else(|| format!("no colour for agent {agent:?}"))?;
        }
        Ok(Self(by_agent))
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

/// The theme file: gpui-component's theme config with an `oneiric` section.
#[derive(Deserialize)]
struct ThemeFile {
    themes: Vec<ThemeEntry>,
}

#[derive(Deserialize)]
struct ThemeEntry {
    #[serde(flatten)]
    config: ThemeConfig,
    oneiric: OneiricColors,
}

/// One bundled theme, parsed: gpui-component's part and ours.
struct Bundled {
    config: Rc<ThemeConfig>,
    colors: OneiricColors,
}

/// Every bundled theme, indexed by [`ThemeId`], and the one applied.
struct Themes {
    themes: Vec<Bundled>,
    active: ThemeId,
}

impl Global for Themes {}

/// Every bundled theme, parsed once, in [`ThemeId::ALL`] order. A theme in
/// the file that is no [`ThemeId`] is ignored (a test keeps there being
/// none).
fn bundled() -> Result<Vec<Bundled>, ThemeError> {
    let file: ThemeFile = serde_json::from_slice(&theme_file()?)?;
    let mut entries = file.themes;
    ThemeId::ALL
        .into_iter()
        .map(|id| {
            let at = entries
                .iter()
                .position(|theme| theme.config.name == id.name())
                .ok_or(ThemeError::Missing(id.name()))?;
            let entry = entries.swap_remove(at);
            Ok(Bundled {
                config: Rc::new(entry.config),
                colors: entry.oneiric,
            })
        })
        .collect()
}

/// The bundled theme file's bytes.
fn theme_file() -> Result<std::borrow::Cow<'static, [u8]>, ThemeError> {
    Assets
        .load(THEME_PATH)
        .and_then(|file| file.ok_or_else(|| anyhow::anyhow!("no asset at {THEME_PATH}")))
        .map_err(ThemeError::Unreadable)
}

/// Register the bundled fonts, parse every bundled theme and apply the
/// default ([`ThemeId::default`]) to both token sources. Call once, after
/// `gpui_component::init`.
pub fn init(cx: &mut App) -> Result<(), ThemeError> {
    Assets.load_fonts(cx).map_err(ThemeError::Fonts)?;
    let themes = bundled()?;
    let active = ThemeId::default();
    cx.set_global(Themes { themes, active });
    apply(active, cx);
    Ok(())
}

/// Apply the theme `id` to both token sources and redraw every window;
/// nothing happens if it is already applied. Call after [`init`].
pub fn set_theme(id: ThemeId, cx: &mut App) {
    if active_theme(cx) == id {
        return;
    }
    cx.global_mut::<Themes>().active = id;
    apply(id, cx);
}

/// The theme applied now.
pub fn active_theme(cx: &App) -> ThemeId {
    cx.global::<Themes>().active
}

/// The design system's tokens in the theme `id`, applied or not: what a
/// preview of it draws with.
pub fn colors_of(id: ThemeId, cx: &App) -> &OneiricColors {
    &cx.global::<Themes>().themes[id as usize].colors
}

/// Put the theme `id` into both token sources. `Theme::update` redraws
/// every window, after ours are in place.
fn apply(id: ThemeId, cx: &mut App) {
    let Bundled { config, colors } = &cx.global::<Themes>().themes[id as usize];
    let (config, colors) = (config.clone(), colors.clone());
    cx.set_global(colors);
    Theme::update(cx, |theme| {
        // Dark only: the light slot holds the same theme (see the module docs).
        theme.light_theme = config.clone();
        theme.apply_config(&config);
    });
}

/// `color` as `#rrggbb`, or `#rrggbbaa` when it is not opaque.
pub(crate) fn hex(color: Hsla) -> String {
    let Rgba { r, g, b, a } = Rgba::from(color);
    let byte = |channel: f32| (channel * 255.).round() as u8;
    let rgb = format!("#{:02x}{:02x}{:02x}", byte(r), byte(g), byte(b));
    if byte(a) == u8::MAX {
        rgb
    } else {
        format!("{rgb}{:02x}", byte(a))
    }
}

/// The default theme's tokens, for tests.
#[cfg(test)]
pub(crate) fn bundled_colors() -> OneiricColors {
    bundled_colors_of(ThemeId::default())
}

/// The tokens of the bundled theme `id`, for tests.
#[cfg(test)]
pub(crate) fn bundled_colors_of(id: ThemeId) -> OneiricColors {
    bundled().unwrap().swap_remove(id as usize).colors
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use gpui_component::{ActiveTheme as _, ThemeMode};

    use super::*;

    /// Run `check` with each bundled theme applied in turn, after `init`.
    fn with_every_theme(cx: &mut TestAppContext, check: impl Fn(ThemeId, &mut App)) {
        cx.update(|cx| {
            crate::init(cx).unwrap();
            for id in ThemeId::ALL {
                set_theme(id, cx);
                check(id, cx);
            }
        });
    }

    #[test]
    fn the_bundled_theme_has_every_token() {
        // Deserialising fails on a missing or unknown token.
        let colors = bundled_colors();
        assert_eq!(hex(colors.background), "#292c3c");
        assert_eq!(hex(colors.scrim), "#11111b9e");
    }

    /// The file holds a theme for every [`ThemeId`] and nothing else.
    #[test]
    fn the_theme_file_holds_exactly_the_theme_ids() {
        let file: serde_json::Value = serde_json::from_slice(&theme_file().unwrap()).unwrap();
        let mut names: Vec<&str> = file["themes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|theme| theme["name"].as_str().unwrap())
            .collect();
        names.sort_unstable();
        let mut expected = ThemeId::ALL.map(ThemeId::name);
        expected.sort_unstable();
        assert_eq!(names, expected);
    }

    /// A value from each of the canvas's palette boards (Delta's from its
    /// Page 1 token sheet), so a mix-up of themes shows.
    #[test]
    fn each_theme_has_its_canvas_palette() {
        let mantle = [
            (ThemeId::CatppuccinFrappe, "#292c3c"),
            (ThemeId::CatppuccinMocha, "#181825"),
            (ThemeId::Graphite, "#1b1b1e"),
            (ThemeId::RosePine, "#191724"),
            (ThemeId::Everforest, "#232a2e"),
            (ThemeId::TokyoNight, "#1a1b26"),
            (ThemeId::Delta, "#1f2023"),
        ];
        for (id, background) in mantle {
            assert_eq!(hex(bundled_colors_of(id).background), background, "{id:?}");
        }
    }

    /// Hover is two tokens, as the design canvas draws it: rows, ghost
    /// buttons and menu options share the selected fill; tinted controls
    /// take a step of their own.
    #[test]
    fn hover_tokens_are_the_canvas_values() {
        let colors = bundled_colors();
        assert_eq!(hex(colors.element_selected), "#35394b");
        assert_eq!(hex(colors.element_hover), "#383c52");
        for id in ThemeId::ALL {
            let colors = bundled_colors_of(id);
            assert_eq!(
                colors.ghost_element_hover, colors.element_selected,
                "{id:?}"
            );
            assert_eq!(colors.option_highlighted, colors.element_selected, "{id:?}");
            assert_ne!(colors.element_hover, colors.element_selected, "{id:?}");
        }
    }

    #[test]
    fn token_names_are_unique() {
        let tokens = bundled_colors().tokens();
        for (index, token) in tokens.iter().enumerate() {
            assert!(
                !tokens[..index].iter().any(|t| t.name == token.name),
                "{}",
                token.name
            );
        }
    }

    /// Every state tone resolves to the token named after it, and every agent
    /// to its own colour.
    #[test]
    fn every_tone_resolves_to_the_token_named_after_it() {
        let colors = bundled_colors();
        let tokens = colors.tokens();
        for tone in Tone::all() {
            let name = match tone {
                Tone::Agent(agent) => format!("agent.{agent:?}"),
                tone => format!("{tone:?}").to_lowercase(),
            };
            let token = tokens
                .iter()
                .find(|token| token.name.as_ref() == name)
                .unwrap_or_else(|| panic!("no token {name}"));
            assert_eq!(colors.tone(tone), token.value, "{tone:?}");
        }
    }

    #[test]
    fn an_agent_without_a_colour_does_not_load() {
        let colors: Result<AgentColors, _> = serde_json::from_str("{}");
        assert!(colors.is_err());
    }

    #[gpui::test]
    fn init_loads_the_theme_into_both_token_sources(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::init(cx).unwrap();
            let theme = cx.theme();
            assert!(theme.is_dark());
            assert_eq!(theme.theme_name().as_ref(), ThemeId::default().name());
            assert_eq!(theme.font_family.as_ref(), "IBM Plex Sans");
            assert_eq!(theme.mono_font_family.as_ref(), "Lilex");
            assert_eq!(cx.colors(), &bundled_colors());
            assert_eq!(active_theme(cx), ThemeId::default());
        });
    }

    /// Switching applies the theme to both token sources, and changes
    /// nothing but colours.
    #[gpui::test]
    fn set_theme_applies_both_token_sources(cx: &mut TestAppContext) {
        with_every_theme(cx, |id, cx| {
            let theme = cx.theme();
            assert!(theme.is_dark(), "{id:?}");
            assert_eq!(theme.theme_name().as_ref(), id.name());
            assert_eq!(theme.font_family.as_ref(), "IBM Plex Sans", "{id:?}");
            assert_eq!(theme.mono_font_family.as_ref(), "Lilex", "{id:?}");
            assert_eq!(hex(theme.background), hex(cx.colors().background), "{id:?}");
            assert_eq!(cx.colors(), &bundled_colors_of(id), "{id:?}");
            assert_eq!(cx.colors(), colors_of(id, cx), "{id:?}");
            assert_eq!(active_theme(cx), id);
        });
    }

    /// Asking gpui-component for light mode (as `Theme::change` and
    /// `Theme::sync_system_appearance` do) still yields the theme applied.
    #[gpui::test]
    fn the_app_stays_dark_when_asked_for_light_mode(cx: &mut TestAppContext) {
        with_every_theme(cx, |id, cx| {
            let background = cx.theme().background;
            Theme::change(ThemeMode::Light, None, cx);
            let theme = cx.theme();
            assert!(theme.is_dark(), "{id:?}");
            assert_eq!(theme.theme_name().as_ref(), id.name());
            assert_eq!(theme.background, background, "{id:?}");
        });
    }

    /// gpui-component's `Switch` draws its "on" track in `primary`, and a
    /// filled (`.primary()`) button reads the separate `button.primary.*`
    /// slots. So `primary` is `switch_on` and the button slots stay neutral.
    #[gpui::test]
    fn switches_are_on_in_switch_on_and_filled_buttons_stay_neutral(cx: &mut TestAppContext) {
        with_every_theme(cx, |id, cx| {
            let (theme, colors) = (cx.theme(), cx.colors());
            assert_eq!(hex(theme.tokens.primary.color), hex(colors.switch_on));
            let button = [
                (
                    "button.primary",
                    theme.button_primary,
                    colors.element_filled,
                ),
                (
                    "button.primary.hover",
                    theme.button_primary_hover,
                    colors.element_track,
                ),
                (
                    "button.primary.active",
                    theme.button_primary_active,
                    colors.element_selected,
                ),
                (
                    "button.primary.foreground",
                    theme.button_primary_foreground,
                    colors.text_strong,
                ),
            ];
            for (name, theirs, ours) in button {
                assert_eq!(hex(theirs), hex(ours), "{id:?} {name}");
            }
        });
    }

    /// The `colors` section is gpui-component's view of the same tokens; it
    /// must say what the `oneiric` section says.
    #[gpui::test]
    fn gpui_components_colours_agree_with_the_oneiric_tokens(cx: &mut TestAppContext) {
        with_every_theme(cx, |id, cx| {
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
                ("input.border", theme.input, colors.border_variant),
                ("ring", theme.ring, colors.accent),
                ("muted", theme.muted, colors.element_background),
                (
                    "muted.foreground",
                    theme.muted_foreground,
                    colors.text_muted,
                ),
                ("accent", theme.accent, colors.ghost_element_hover),
                ("primary", theme.primary, colors.switch_on),
                (
                    "primary.foreground",
                    theme.primary_foreground,
                    colors.text_on_filled,
                ),
                ("secondary", theme.secondary, colors.element_selected),
                ("popover", theme.popover, colors.surface_raised),
                ("list.hover", theme.list_hover, colors.ghost_element_hover),
                (
                    "list.active.border",
                    theme.list_active_border,
                    colors.element_selected,
                ),
                ("tab.active", theme.tab_active, colors.element_selected),
                ("tab.foreground", theme.tab_foreground, colors.text_muted),
                ("sidebar", theme.sidebar, colors.background),
                ("sidebar.foreground", theme.sidebar_foreground, colors.text),
                ("sidebar.border", theme.sidebar_border, colors.border),
                (
                    "sidebar.accent",
                    theme.sidebar_accent,
                    colors.element_selected,
                ),
                (
                    "sidebar.accent.foreground",
                    theme.sidebar_accent_foreground,
                    colors.text,
                ),
                (
                    "sidebar.primary",
                    theme.sidebar_primary,
                    colors.element_filled,
                ),
                (
                    "sidebar.primary.foreground",
                    theme.sidebar_primary_foreground,
                    colors.text_strong,
                ),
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
            assert!(mismatches.is_empty(), "{id:?}: {mismatches:#?}");
        });
    }

    /// The `highlight` section's diff and status colours say what the
    /// `oneiric` section says. Read from the file: this build of
    /// gpui-component (no `tree-sitter` feature) compiles a stub highlighter
    /// that loads only the syntax colours and ignores these keys.
    #[test]
    fn the_highlight_section_agrees_with_the_oneiric_tokens() {
        let file: serde_json::Value = serde_json::from_slice(&theme_file().unwrap()).unwrap();
        for id in ThemeId::ALL {
            let theme = file["themes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|theme| theme["name"] == id.name())
                .unwrap();
            let wrong = highlight_mismatches(&theme["highlight"], &bundled_colors_of(id));
            assert!(wrong.is_empty(), "{id:?}: {wrong:#?}");
        }
    }

    /// Where `highlight` says other than the tokens `c`.
    fn highlight_mismatches(highlight: &serde_json::Value, c: &OneiricColors) -> Vec<String> {
        let pairs = [
            ("created", c.added),
            ("deleted", c.deleted),
            ("modified", c.modified),
            ("error", c.error),
            ("error.background", c.error_background),
            ("warning", c.warning),
            ("info", c.info),
            ("info.background", c.info_background),
            ("success", c.success),
            ("success.background", c.success_background),
            // Code sits in a crust well.
            ("editor.background", c.window_background),
            ("editor.foreground", c.text_code),
            ("editor.line_number", c.text_gutter),
        ];
        pairs
            .iter()
            .filter(|(key, ours)| highlight[key].as_str() != Some(hex(*ours).as_str()))
            .map(|(key, ours)| format!("{key}: {} != {}", highlight[key], hex(*ours)))
            .collect()
    }

    /// gpui-component caps the fill of a selected list or table row at 20%
    /// opacity. The theme gives those slots a translucent colour that lands
    /// exactly on `element_selected` over `background`, so selected rows in
    /// its List, Tree, Command and Table look like ours.
    #[gpui::test]
    fn capped_selection_fills_blend_to_element_selected(cx: &mut TestAppContext) {
        with_every_theme(cx, |id, cx| {
            let (theme, colors) = (cx.theme(), cx.colors());
            for (name, fill) in [
                ("list.active", theme.list_active),
                ("table.active", theme.table_active),
            ] {
                assert!(
                    fill.a <= 0.2,
                    "{id:?} {name} is {}, past the cap",
                    hex(fill)
                );
                let seen = Rgba::from(theme.background).blend(Rgba::from(fill));
                assert_eq!(
                    hex(seen.into()),
                    hex(colors.element_selected),
                    "{id:?} {name}"
                );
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

    /// The contrast ratios the design promises, to one decimal, against
    /// mantle (`background`), where most text sits.
    #[test]
    fn contrast_ratios_are_what_the_design_system_states() {
        let c = bundled_colors();
        let stated = [
            ("text", c.text, c.background, 9.0),
            ("text_code", c.text_code, c.background, 9.0),
            ("text_secondary", c.text_secondary, c.background, 7.6),
            ("icon", c.icon, c.background, 7.6),
            ("text_muted", c.text_muted, c.background, 6.2),
            ("text_placeholder", c.text_placeholder, c.background, 4.1),
            ("text_gutter", c.text_gutter, c.background, 4.1),
            ("text_disabled", c.text_disabled, c.background, 3.2),
            (
                "text_strong on element_filled",
                c.text_strong,
                c.element_filled,
                6.2,
            ),
            (
                "text_on_filled on danger_filled",
                c.text_on_filled,
                c.danger_filled,
                6.8,
            ),
            (
                "error on element_selected",
                c.error,
                c.element_selected,
                5.2,
            ),
            (
                "text_muted on element_hover",
                c.text_muted,
                c.element_hover,
                4.9,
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

    /// Pairs under AA that the design canvas draws that way, kept until
    /// the design changes them. A test fails once one passes, so the list
    /// stays true.
    const BELOW_AA: [(ThemeId, &str); 2] = [
        // Everforest's red on a selected or hovered row.
        (ThemeId::Everforest, "error on element_selected"),
        (ThemeId::Everforest, "error on element_hover"),
    ];

    /// Text that must be read passes WCAG AA (4.5:1) where it is drawn, in
    /// every theme but for [`BELOW_AA`]. Placeholders, hints and line
    /// numbers (overlay1) do not, by design: they never say something
    /// nothing else says.
    #[test]
    fn readable_text_passes_aa_on_its_surface() {
        for id in ThemeId::ALL {
            for (name, ratio) in readable_text_contrast(&bundled_colors_of(id)) {
                if BELOW_AA.contains(&(id, name)) {
                    assert!(
                        ratio < 4.5,
                        "{id:?} {name} passes now: drop it from BELOW_AA"
                    );
                } else {
                    assert!(ratio >= 4.5, "{id:?} {name}: {ratio:.2}");
                }
            }
        }
    }

    /// Each pair of text that must be read and its surface, with its
    /// contrast ratio in the tokens `c`.
    fn readable_text_contrast(c: &OneiricColors) -> Vec<(&'static str, f32)> {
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
            ("text_muted on element_hover", c.text_muted, c.element_hover),
            ("error on element_selected", c.error, c.element_selected),
            ("error on element_hover", c.error, c.element_hover),
            (
                "text_muted on element_selected",
                c.text_muted,
                c.element_selected,
            ),
            (
                "text_muted on surface_raised",
                c.text_muted,
                c.surface_raised,
            ),
            ("text_muted on background", c.text_muted, c.background),
        ];
        pairs
            .into_iter()
            .map(|(name, text, surface)| (name, contrast(text, surface)))
            .collect()
    }
}
