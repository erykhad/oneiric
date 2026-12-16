//! The bundled font families, registered with GPUI's text system at start-up.
//!
//! The UI is set in IBM Plex Sans and code in Lilex, the families Zed bundles
//! (`.ZedSans` and `.ZedMono`), at the faces Zed ships. Both are under the
//! SIL Open Font License 1.1; the licences sit next to the files in
//! `assets/fonts/`.

use std::borrow::Cow;
use std::sync::Arc;

use gpui::{App, FontFeatures, SharedString};
use gpui_component::Theme;

use super::ThemeError;

/// The UI family.
pub const UI_FAMILY: &str = "IBM Plex Sans";

/// The code family.
pub const CODE_FAMILY: &str = "Lilex";

/// The bundled faces: Plex at 400 and 600, Lilex at 400 and 700, each
/// upright and italic.
const FACES: [&[u8]; 8] = [
    include_bytes!("../../assets/fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf"),
    include_bytes!("../../assets/fonts/ibm-plex-sans/IBMPlexSans-Italic.ttf"),
    include_bytes!("../../assets/fonts/ibm-plex-sans/IBMPlexSans-SemiBold.ttf"),
    include_bytes!("../../assets/fonts/ibm-plex-sans/IBMPlexSans-SemiBoldItalic.ttf"),
    include_bytes!("../../assets/fonts/lilex/Lilex-Regular.ttf"),
    include_bytes!("../../assets/fonts/lilex/Lilex-Italic.ttf"),
    include_bytes!("../../assets/fonts/lilex/Lilex-Bold.ttf"),
    include_bytes!("../../assets/fonts/lilex/Lilex-BoldItalic.ttf"),
];

/// Register the bundled fonts and put their families on the theme. No
/// fallback stack is needed: the families are always there, and glyphs they
/// lack (CJK, emoji) come from the platform's own font fallback.
pub(super) fn register(cx: &mut App) -> Result<(), ThemeError> {
    let faces = FACES.iter().map(|face| Cow::Borrowed(*face)).collect();
    cx.text_system()
        .add_fonts(faces)
        .map_err(|err| ThemeError::Fonts(err.to_string()))?;
    Theme::update(cx, |theme| {
        theme.font_family = SharedString::new_static(UI_FAMILY);
        theme.mono_font_family = SharedString::new_static(CODE_FAMILY);
    });
    Ok(())
}

/// Tabular figures, for numbers that change or line up (diff stats, counts,
/// times, line numbers). Set them on a text style's `font_features`.
pub fn tabular_figures() -> FontFeatures {
    FontFeatures(Arc::new(vec![("tnum".into(), 1)]))
}

#[cfg(test)]
mod tests {
    use gpui::{Font, FontId, FontStyle, FontWeight, TestAppContext, TestDispatcher, font, px};

    use super::*;

    /// A test app over the platform's real text system (DirectWrite on
    /// Windows), not the stub GPUI tests use, so families really resolve. A
    /// headless platform would not do: it has the stub too.
    fn app_with_platform_fonts() -> TestAppContext {
        let text_system = gpui_platform::current_platform(false).text_system();
        TestAppContext::build_with_text_system(TestDispatcher::new(0), None, text_system)
    }

    /// The font `font` resolves to, if it is the family asked for rather
    /// than a fallback.
    fn resolves(cx: &App, font: &Font) -> Option<FontId> {
        let text_system = cx.text_system();
        let id = text_system.resolve_font(font);
        let resolved = text_system.get_font_for_id(id)?;
        (resolved.family == font.family).then_some(id)
    }

    #[test]
    fn the_bundled_families_resolve_after_registration() {
        let cx = app_with_platform_fonts();
        cx.update(|cx| {
            gpui_component::init(cx);
            register(cx).unwrap();
            for family in [UI_FAMILY, CODE_FAMILY] {
                assert!(resolves(cx, &font(family)).is_some(), "{family}");
            }
            let theme = gpui_component::ActiveTheme::theme(cx);
            assert_eq!(theme.font_family.as_ref(), UI_FAMILY);
            assert_eq!(theme.mono_font_family.as_ref(), CODE_FAMILY);
        });
    }

    /// Each bundled face is its own font, not Regular with DirectWrite's
    /// bold or oblique simulation standing in for it. GPUI hands out a new id
    /// per request and a simulated face's glyphs change too, so the faces are
    /// told apart by their font-wide bounding box, which simulation leaves
    /// as the base face's.
    #[test]
    fn every_bundled_face_is_a_face_of_its_own() {
        let cx = app_with_platform_fonts();
        cx.update(|cx| {
            gpui_component::init(cx);
            register(cx).unwrap();
            for (family, bold) in [
                (UI_FAMILY, FontWeight::SEMIBOLD),
                (CODE_FAMILY, FontWeight::BOLD),
            ] {
                let boxes = [
                    (FontWeight::NORMAL, FontStyle::Normal),
                    (FontWeight::NORMAL, FontStyle::Italic),
                    (bold, FontStyle::Normal),
                    (bold, FontStyle::Italic),
                ]
                .map(|(weight, style)| {
                    let face = Font {
                        weight,
                        style,
                        ..font(family)
                    };
                    let id = resolves(cx, &face)
                        .unwrap_or_else(|| panic!("{family} {weight:?} {style:?}"));
                    cx.text_system().bounding_box(id, px(1000.))
                });
                for (i, bounds) in boxes.iter().enumerate() {
                    assert!(
                        !boxes[..i].contains(bounds),
                        "{family}: face {i} is an earlier face simulated: {boxes:?}"
                    );
                }
            }
        });
    }
}
