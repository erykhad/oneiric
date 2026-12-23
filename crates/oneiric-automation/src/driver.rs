//! Drives a live window the way a user would, for the automation surface.
//!
//! Elements are found by selector in a [`Frame`]: the [`ElementRegistry`] as
//! filled by a frame drawn after the request, so a click never aims at
//! layout that has since changed. Input is a [`Gesture`]: a list of platform
//! events dispatched through [`Window::dispatch_event`] and
//! [`Window::dispatch_keystroke`], one per App update, as the platform
//! delivers real input. Effects (events, subscriptions, observers) therefore
//! flush between keystrokes: typing `"abc\ndef"` submits `abc` before `def`
//! is typed. Hit testing, hover, focus, key bindings and the focused input
//! handler all behave as for real input. Nothing here reaches into a view;
//! whatever a click or keystroke does, the view does.
//!
//! This module only acts when called: the dev-only MCP server ([`crate::mcp`])
//! calls it, and its tests drive it in a GPUI test window. The shipped
//! `oneiric` binary does not contain it.

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use crate::registry::{ElementRegistry, TaggedElement};
use gpui::{
    AnyWindowHandle, App, AppContext as _, AsyncApp, KeybindingKeystroke, Keystroke, Modifiers,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput, Point,
};
use tokio::sync::oneshot;

/// The most characters [`type_text`] accepts in one call. Each keystroke is
/// its own App update (and the input re-lays out its text), so typing takes
/// time that grows with the length; longer text goes in several calls.
pub const MAX_TYPED_CHARS: usize = 1_000;

/// How long [`fresh_frame`] waits for a visible window to draw.
pub const FRAME_TIMEOUT: Duration = Duration::from_secs(2);

const WINDOW_CLOSED: &str = "the desktop window has closed";

/// The tagged elements of a frame drawn on request, and the window's scale
/// factor (device pixels per logical pixel; screenshots are in device pixels,
/// element bounds in logical pixels).
#[derive(Debug, Clone)]
pub struct Frame {
    pub elements: Vec<TaggedElement>,
    pub scale_factor: f32,
}

impl Frame {
    pub fn find(&self, selector: &str) -> Option<&TaggedElement> {
        self.elements.iter().find(|e| e.selector() == selector)
    }
}

/// Input to deliver to a window, one event per App update; see [`perform`].
#[derive(Debug, Clone)]
pub struct Gesture(Vec<Input>);

#[derive(Debug, Clone)]
enum Input {
    Event(PlatformInput),
    Key(Keystroke),
}

impl Gesture {
    /// How many events the gesture delivers.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Redraw `window` and return the elements of that new frame. The first
/// call installs the element registry as the layout observer, so the frame
/// it waits for is recorded.
///
/// Fails at once if the window is minimised or otherwise not presented: it
/// draws no frames then, so its last layout may be stale. Fails after
/// [`FRAME_TIMEOUT`] if no frame comes.
pub async fn fresh_frame(window: AnyWindowHandle, cx: &mut AsyncApp) -> Result<Frame, String> {
    crate::registry::install();
    let (sender, frame) = oneshot::channel();
    cx.update_window(window, |_, window, cx| {
        if !window.is_visible() {
            return Err(
                "the window is minimised or hidden, so it draws no frames and its layout may be \
                 stale; restore it and try again (nothing was done)"
                    .to_owned(),
            );
        }
        window.refresh();
        ElementRegistry::on_frame_complete(cx, move |registry, window| {
            let _ = sender.send(Frame {
                elements: registry.elements().to_vec(),
                scale_factor: window.scale_factor(),
            });
        });
        Ok(())
    })
    .map_err(|_| WINDOW_CLOSED.to_owned())??;
    let timeout = cx.background_executor().timer(FRAME_TIMEOUT);
    tokio::select! {
        frame = frame => frame.map_err(|_| WINDOW_CLOSED.to_owned()),
        () = timeout => Err(format!(
            "the window drew no frame within {} s, so its layout is unknown (nothing was done)",
            FRAME_TIMEOUT.as_secs()
        )),
    }
}

/// The centre of the visible part of `selector` in `frame`, in logical
/// window pixels.
fn centre(frame: &Frame, selector: &str) -> Result<Point<Pixels>, String> {
    let element = frame.find(selector).ok_or_else(|| {
        let known: Vec<&str> = frame.elements.iter().map(|e| e.selector()).collect();
        format!(
            "no visible element {selector:?} in the current frame; visible: {}",
            known.join(", ")
        )
    })?;
    Ok(element.bounds.center())
}

fn mouse_move(position: Point<Pixels>) -> PlatformInput {
    PlatformInput::MouseMove(MouseMoveEvent {
        position,
        pressed_button: None,
        modifiers: Modifiers::none(),
    })
}

/// The gesture that moves the pointer to the centre of the visible part of
/// `selector` in `frame` and leaves it there (so hover styles and tooltips
/// show), and that point in logical window pixels.
pub fn hover(frame: &Frame, selector: &str) -> Result<(Point<Pixels>, Gesture), String> {
    let position = centre(frame, selector)?;
    Ok((position, Gesture(vec![Input::Event(mouse_move(position))])))
}

/// The gesture that clicks the centre of the visible part of `selector` in
/// `frame` with the primary button (move, down, up), and that point in
/// logical window pixels.
pub fn click(frame: &Frame, selector: &str) -> Result<(Point<Pixels>, Gesture), String> {
    let position = centre(frame, selector)?;
    let modifiers = Modifiers::none();
    let events = [
        mouse_move(position),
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
    ];
    Ok((position, Gesture(events.map(Input::Event).to_vec())))
}

/// The gesture that types `text` into whatever has focus, one key per
/// character; a newline presses Enter. Refuses text longer than
/// [`MAX_TYPED_CHARS`] characters.
pub fn type_text(text: &str) -> Result<Gesture, String> {
    let count = text.chars().count();
    if count > MAX_TYPED_CHARS {
        return Err(format!(
            "text is {count} characters; type at most {MAX_TYPED_CHARS} per call (nothing was typed)"
        ));
    }
    Ok(Gesture(
        text.chars()
            .map(|ch| Input::Key(keystroke_for_char(ch)))
            .collect(),
    ))
}

/// The gesture that presses space-separated keystrokes in GPUI notation,
/// e.g. `enter` or `ctrl-a backspace`. Fails unless every keystroke parses.
pub fn press_keys(keys: &str, cx: &App) -> Result<Gesture, String> {
    let os = cx.platform_info().os;
    let mapper = cx.keyboard_mapper().as_ref();
    let keystrokes = keys
        .split_whitespace()
        .map(|source| {
            // What the keyboard reports: Ctrl+Shift+5 is Ctrl+% on Windows.
            Keystroke::parse_with_os(source, os)
                .map(|keys| {
                    KeybindingKeystroke::new_with_mapper(keys, false, mapper)
                        .inner()
                        .clone()
                })
                .map(Input::Key)
                .map_err(|err| format!("invalid keystroke {source:?}: {err}"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    if keystrokes.is_empty() {
        return Err("no keystrokes given".into());
    }
    Ok(Gesture(keystrokes))
}

/// Deliver `gesture` to `window`: each event in its own App update, so its
/// effects flush before the next event, with a yield in between so other
/// work (frames, daemon updates) can run, as between real input events.
pub async fn perform(
    gesture: Gesture,
    window: AnyWindowHandle,
    cx: &mut AsyncApp,
) -> Result<(), String> {
    for input in gesture.0 {
        cx.update_window(window, |_, window, cx| match input {
            Input::Event(event) => {
                window.dispatch_event(event, cx);
            }
            Input::Key(keystroke) => {
                window.dispatch_keystroke(keystroke, cx);
            }
        })
        .map_err(|_| WINDOW_CLOSED.to_owned())?;
        YieldNow(false).await;
    }
    Ok(())
}

/// Pending once, so the executor runs whatever else is ready first.
struct YieldNow(bool);

impl Future for YieldNow {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.0 {
            Poll::Ready(())
        } else {
            self.0 = true;
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    }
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
