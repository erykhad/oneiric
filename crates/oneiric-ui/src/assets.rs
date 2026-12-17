//! The app's bundled files (the repository's top-level `assets/`), as a
//! GPUI [`AssetSource`], the way Zed embeds its own.
//!
//! Every `Application` that runs the UI gets it with
//! `Application::with_assets(Assets)`. Release builds embed the files; debug
//! builds read them from `assets/` (rust-embed's default).

use std::borrow::Cow;

use anyhow::Context as _;
use gpui::{App, AssetSource, SharedString};
use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "../../assets"]
#[include = "fonts/**/*.ttf"]
#[include = "icons/**/*.svg"]
#[include = "brand/**/*.svg"]
#[include = "themes/**/*.json"]
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        Self::get(path)
            .map(|file| Some(file.data))
            .with_context(|| format!("loading asset at path {path:?}"))
    }

    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(Self::iter()
            .filter(|asset| asset.starts_with(path))
            .map(SharedString::from)
            .collect())
    }
}

impl Assets {
    /// Register every bundled font with GPUI's text system, as Zed's
    /// `Assets::load_fonts` does. It reads from `self` rather than
    /// `cx.asset_source()`, so it also works in a GPUI test context, whose
    /// asset source is always empty.
    pub fn load_fonts(&self, cx: &App) -> anyhow::Result<()> {
        let mut fonts = Vec::new();
        for path in self.list("fonts")? {
            if path.ends_with(".ttf")
                && let Some(font) = self.load(&path)?
            {
                fonts.push(font);
            }
        }
        cx.text_system().add_fonts(fonts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_bundled_face_is_an_asset() {
        let mut fonts: Vec<_> = Assets.list("fonts").unwrap();
        fonts.sort();
        assert_eq!(
            fonts,
            [
                "fonts/ibm-plex-sans/IBMPlexSans-Italic.ttf",
                "fonts/ibm-plex-sans/IBMPlexSans-Medium.ttf",
                "fonts/ibm-plex-sans/IBMPlexSans-MediumItalic.ttf",
                "fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf",
                "fonts/lilex/Lilex-Bold.ttf",
                "fonts/lilex/Lilex-BoldItalic.ttf",
                "fonts/lilex/Lilex-Italic.ttf",
                "fonts/lilex/Lilex-Regular.ttf",
            ]
        );
        for font in fonts {
            assert!(!Assets.load(&font).unwrap().unwrap().is_empty(), "{font}");
        }
    }

    /// The logo's two layers (see `components::Logo`).
    #[test]
    fn the_logo_is_bundled() {
        for path in ["brand/mark-moon.svg", "brand/mark-spark.svg"] {
            assert!(!Assets.load(path).unwrap().unwrap().is_empty(), "{path}");
        }
    }

    #[test]
    fn a_missing_asset_is_an_error() {
        assert!(Assets.load("fonts/nope.ttf").is_err());
    }

    /// Font resolution against DirectWrite, the only platform text system
    /// built here so far (GPUI's test platform has a stub that resolves
    /// every family).
    #[cfg(windows)]
    mod direct_write {
        use gpui::{Font, FontId, FontStyle, FontWeight, TestAppContext, TestDispatcher, font, px};
        use gpui_component::ActiveTheme as _;

        use super::*;

        const UI_FAMILY: &str = "IBM Plex Sans";
        const CODE_FAMILY: &str = "Lilex";

        /// A test app over DirectWrite, not the stub GPUI tests use. A
        /// headless platform would not do: it has the stub too.
        fn app_with_platform_fonts() -> TestAppContext {
            let text_system = gpui_platform::current_platform(false).text_system();
            TestAppContext::build_with_text_system(TestDispatcher::new(0), None, text_system)
        }

        /// The font `font` resolves to, if it is the family asked for
        /// rather than a fallback.
        fn resolves(cx: &App, font: &Font) -> Option<FontId> {
            let text_system = cx.text_system();
            let id = text_system.resolve_font(font);
            let resolved = text_system.get_font_for_id(id)?;
            (resolved.family == font.family).then_some(id)
        }

        #[test]
        fn the_theme_families_resolve_to_the_bundled_fonts() {
            let cx = app_with_platform_fonts();
            cx.update(|cx| {
                crate::init(cx).unwrap();
                let theme = cx.theme();
                assert_eq!(theme.font_family.as_ref(), UI_FAMILY);
                assert_eq!(theme.mono_font_family.as_ref(), CODE_FAMILY);
                for family in [UI_FAMILY, CODE_FAMILY] {
                    assert!(resolves(cx, &font(family)).is_some(), "{family}");
                }
            });
        }

        /// Each bundled face is its own font, not Regular with DirectWrite's
        /// bold or oblique simulation standing in for it. GPUI hands out a
        /// new id per request and a simulated face's glyphs change too, so
        /// the faces are told apart by their font-wide bounding box, which
        /// simulation leaves as the base face's.
        #[test]
        fn every_bundled_face_is_a_face_of_its_own() {
            let cx = app_with_platform_fonts();
            cx.update(|cx| {
                Assets.load_fonts(cx).unwrap();
                for (family, bold) in [
                    (UI_FAMILY, FontWeight::MEDIUM),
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
}
