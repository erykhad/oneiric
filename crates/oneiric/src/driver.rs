//! Drives a live window the way a user would, for the automation surface.
//!
//! Elements are found by selector in [`ElementRegistry`] (bounds from the
//! last painted frame), and input goes through [`Window::dispatch_event`] and
//! [`Window::dispatch_keystroke`]: hit testing, hover, focus, key bindings and
//! the focused input handler all behave as for real platform input. Nothing
//! here reaches into a view; whatever a click or keystroke does, the view does.
//!
//! This module only acts when called. In the desktop binary, only the
//! `automation` feature's MCP server calls it (dev builds only); its tests
//! drive it in a GPUI test window.

use gpui::{
    App, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    PlatformInput, Point, Window,
};
use oneiric_ui::elements::{ElementRegistry, TaggedElement};

/// The tagged elements of the last painted frame, in paint order.
pub fn elements(cx: &App) -> Vec<TaggedElement> {
    cx.try_global::<ElementRegistry>()
        .map(|registry| registry.elements().to_vec())
        .unwrap_or_default()
}

/// Move the mouse to the centre of `selector` and click it with the primary
/// button. Returns the point clicked, in logical window pixels.
pub fn click(selector: &str, window: &mut Window, cx: &mut App) -> Result<Point<Pixels>, String> {
    let element = cx
        .try_global::<ElementRegistry>()
        .and_then(|registry| registry.find(selector))
        .ok_or_else(|| unknown_selector(selector, cx))?;
    let position = element.bounds.center();
    let modifiers = Modifiers::none();
    for event in [
        PlatformInput::MouseMove(MouseMoveEvent {
            position,
            pressed_button: None,
            modifiers,
        }),
        PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position,
            modifiers,
            click_count: 1,
            first_mouse: false,
        }),
        PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position,
            modifiers,
            click_count: 1,
        }),
    ] {
        window.dispatch_event(event, cx);
    }
    Ok(position)
}

/// Type `text` into whatever has focus, one key per character. A newline
/// presses Enter.
pub fn type_text(text: &str, window: &mut Window, cx: &mut App) {
    for ch in text.chars() {
        window.dispatch_keystroke(keystroke_for_char(ch), cx);
    }
}

/// Press space-separated keystrokes in GPUI notation, e.g. `enter` or
/// `ctrl-a backspace`. Nothing is pressed unless every keystroke parses.
pub fn press_keys(keys: &str, window: &mut Window, cx: &mut App) -> Result<(), String> {
    let os = cx.platform_info().os;
    let keystrokes = keys
        .split_whitespace()
        .map(|source| {
            Keystroke::parse_with_os(source, os)
                .map_err(|err| format!("invalid keystroke {source:?}: {err}"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    if keystrokes.is_empty() {
        return Err("no keystrokes given".into());
    }
    for keystroke in keystrokes {
        window.dispatch_keystroke(keystroke, cx);
    }
    Ok(())
}

/// The keystroke a keyboard sends for `ch`: the key, Shift for capitals, and
/// the character it types.
fn keystroke_for_char(ch: char) -> Keystroke {
    let (key, shift) = match ch {
        ' ' => ("space".to_owned(), false),
        '\n' => ("enter".to_owned(), false),
        '\t' => ("tab".to_owned(), false),
        c if c.is_uppercase() => (c.to_lowercase().collect(), true),
        c => (c.to_string(), false),
    };
    Keystroke {
        modifiers: Modifiers {
            shift,
            ..Modifiers::none()
        },
        key,
        key_char: (ch != '\n').then(|| ch.to_string()),
    }
}

fn unknown_selector(selector: &str, cx: &App) -> String {
    let known: Vec<String> = elements(cx).into_iter().map(|e| e.selector).collect();
    format!(
        "no element {selector:?} in the last frame; known: {}",
        known.join(", ")
    )
}
