//! Desktop UI for oneiric, built on GPUI and gpui-component.
//!
//! Views stay thin: every decision about what to show lives in
//! [`view_model`], which has no GPUI types and is tested without rendering.
//! Long lists are always virtualized.

pub mod elements;
#[cfg(feature = "test-support")]
pub mod test_support;
pub mod view_model;
pub mod views;

/// Initialise GPUI components. Call once at application start.
pub fn init(cx: &mut gpui::App) {
    gpui_component::init(cx);
}
