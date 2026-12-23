//! This app's client preferences in effect, for the views to read: one
//! global a group ([`PreferenceGroup`]). The app sets them, at its start
//! and as the user changes one, and keeps them (ADR 0006).

use gpui::{App, Global};

use crate::view_model::preferences::PreferenceGroup;

struct InEffect<T>(T);

impl<T: PreferenceGroup> Global for InEffect<T> {}

/// The preferences of group `T` in effect: its defaults until some are set.
pub fn preferences<T: PreferenceGroup>(cx: &App) -> T {
    cx.try_global::<InEffect<T>>()
        .map(|preferences| preferences.0.clone())
        .unwrap_or_default()
}

/// Put `preferences` in effect, and redraw every window.
pub fn set_preferences<T: PreferenceGroup>(preferences: T, cx: &mut App) {
    cx.set_global(InEffect(preferences));
    cx.refresh_windows();
}
