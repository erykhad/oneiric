//! A terminal drawn in a window (ADR 0020): an emulator of what the daemon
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

use gpui::{App, Global, KeyBinding, actions};

pub use emulator::{Emulator, GridSize};
pub use links::{Target, resolve, runs};
pub use view::{SendKey, TerminalEvent, TerminalView};

use crate::view_model::terminal_preferences::TerminalPreferences;

/// The key context of a focused terminal. The app's own shortcuts step
/// aside in it, so a program gets every key it knows.
pub const KEY_CONTEXT: &str = "Terminal";
/// In a terminal with something selected.
const SELECTION_CONTEXT: &str = "Terminal && selection";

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

/// A terminal's keys, as Zed has them: copying takes Shift, since Ctrl+C
/// interrupts, unless something is selected.
pub fn key_bindings() -> Vec<KeyBinding> {
    let context = Some(KEY_CONTEXT);
    let mut bindings = vec![
        KeyBinding::new("ctrl-insert", Copy, context),
        KeyBinding::new("shift-insert", Paste, context),
        KeyBinding::new("shift-pageup", ScrollPageUp, context),
        KeyBinding::new("shift-pagedown", ScrollPageDown, context),
        KeyBinding::new("shift-up", ScrollLineUp, context),
        KeyBinding::new("shift-down", ScrollLineDown, context),
        KeyBinding::new("shift-home", ScrollToTop, context),
        KeyBinding::new("shift-end", ScrollToBottom, context),
    ];
    if cfg!(target_os = "macos") {
        bindings.extend([
            KeyBinding::new("cmd-c", Copy, context),
            KeyBinding::new("cmd-v", Paste, context),
            KeyBinding::new("cmd-a", SelectAll, context),
            KeyBinding::new("cmd-k", Clear, context),
        ]);
    } else {
        bindings.extend([
            KeyBinding::new("ctrl-c", Copy, Some(SELECTION_CONTEXT)),
            KeyBinding::new("ctrl-shift-c", Copy, context),
            KeyBinding::new("ctrl-v", Paste, context),
            KeyBinding::new("ctrl-shift-v", Paste, context),
            KeyBinding::new("ctrl-shift-a", SelectAll, context),
            KeyBinding::new("ctrl-shift-l", Clear, context),
        ]);
    }
    // Keys the window around it binds (moving focus, closing what is
    // open), which are the program's here.
    bindings.extend(
        ["tab", "shift-tab", "escape", "enter", "up", "down"]
            .map(|key| KeyBinding::new(key, SendKey(key), context)),
    );
    bindings
}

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
