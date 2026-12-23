//! Desktop UI for oneiric, built on GPUI and gpui-component.
//!
//! Views stay thin: every decision about what to show lives in
//! [`view_model`], which has no GPUI types and is tested without rendering.
//! Long lists are always virtualized.

pub mod assets;
pub mod clock;
pub mod components;
pub mod elements;
pub mod keymap;
pub mod preferences;
pub mod terminal;
#[cfg(feature = "test-support")]
pub mod test_support;
pub mod theme;
pub mod view_model;
pub mod views;

/// Initialise GPUI components, the bundled fonts and the oneiric theme. Call
/// once at application start, in an `Application` built
/// `.with_assets(assets::Assets)`. Fails only if what is bundled is broken.
pub fn init(cx: &mut gpui::App) -> Result<(), theme::ThemeError> {
    gpui_component::init(cx);
    theme::init(cx)
}
