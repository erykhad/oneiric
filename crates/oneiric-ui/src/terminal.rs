//! A terminal drawn in a window (ADR 0027): an emulator of what the daemon
//! sends ([`Emulator`]), the element that draws its grid, and the view that
//! takes keys and the mouse ([`TerminalView`]).
//!
//! The daemon owns the terminal; a view only shows it and says what the
//! user did ([`TerminalEvent`]). A view can also show text that is no
//! terminal's and takes no input: the commands an agent ran.

mod element;
mod emulator;
mod keys;
mod links;
mod mouse;
mod view;

use gpui::{App, Global, actions};

pub use emulator::{Emulator, GridSize};
pub use links::Target;
pub use view::{SendKey, TerminalEvent, TerminalView};

use crate::view_model::terminal_preferences::TerminalPreferences;

/// The key context of a focused terminal. The app's own shortcuts step
/// aside in it, so a program gets every key it knows.
pub const KEY_CONTEXT: &str = "Terminal";
actions!(
    terminal,
    [
        /// Copy what is selected.
        Copy,
        /// Type what is on the clipboard.
        Paste,
        /// Select everything, scrollback included.
        SelectAll,
        /// Forget the scrollback, and have the shell clear its screen.
        Clear,
        ScrollPageUp,
        ScrollPageDown,
        ScrollLineUp,
        ScrollLineDown,
        ScrollToTop,
        ScrollToBottom,
    ]
);

struct Preferences(TerminalPreferences);

impl Global for Preferences {}

/// How terminals look and behave now.
pub fn preferences(cx: &App) -> TerminalPreferences {
    cx.try_global::<Preferences>()
        .map(|preferences| preferences.0.clone())
        .unwrap_or_default()
}

/// Apply `preferences` to every terminal, and redraw.
pub fn set_preferences(preferences: TerminalPreferences, cx: &mut App) {
    cx.set_global(Preferences(preferences));
    cx.refresh_windows();
}
