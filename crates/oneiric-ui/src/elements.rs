//! Named, actionable elements and where they were last painted.
//!
//! Views wrap every element a user (or an agent) can act on with [`tagged`].
//! That does two things:
//!
//! - sets GPUI's `debug_selector`, so tests find the element with
//!   `VisualTestContext::debug_bounds(selector)`;
//! - in builds with debug assertions (dev builds and tests; release builds
//!   skip it), records the element's selector, role, label and visible
//!   bounds in the [`ElementRegistry`] global on every frame.
//!
//! The registry exists because GPUI keeps debug bounds private to its test
//! contexts; the desktop app's automation surface (dev builds only) reads the
//! registry to resolve a selector to a point it can click. Bounds are the
//! visible part of the element (its layout bounds clipped to the content
//! mask, e.g. a list's viewport), in logical window pixels, the coordinate
//! space of GPUI mouse events. An element with no visible part is left out.
//!
//! The root view calls [`ElementRegistry::begin_frame`] when it renders and
//! [`frame_complete`] on its root element; callers that need layout from a
//! frame drawn after some point wait with [`ElementRegistry::on_frame_complete`].

use gpui::{App, Bounds, Div, Global, IntoElement, ParentElement, Pixels, Window, div, prelude::*};

/// Selectors of the thread list's elements. Rows are `thread-row-<id>`.
pub mod selector {
    pub const COMPOSER_INPUT: &str = "composer-input";
    pub const NEW_THREAD_BUTTON: &str = "new-thread-button";
    pub const STATUS_LINE: &str = "status-line";

    pub fn thread_row(id: u64) -> String {
        format!("thread-row-{id}")
    }
}

/// What kind of thing a tagged element is, as an agent would describe it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Button,
    TextInput,
    ListItem,
    Text,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Button => "button",
            Role::TextInput => "text_input",
            Role::ListItem => "list_item",
            Role::Text => "text",
        }
    }
}

/// One tagged element as painted in the last frame.
#[derive(Debug, Clone, PartialEq)]
pub struct TaggedElement {
    pub selector: String,
    pub role: Role,
    /// Visible text, or the placeholder for an input.
    pub label: String,
    /// The visible part of the element, in logical window pixels.
    pub bounds: Bounds<Pixels>,
}

/// Tagged elements of the last frame, in paint order. One window per app.
#[derive(Default)]
pub struct ElementRegistry {
    elements: Vec<TaggedElement>,
    /// Frames completed so far.
    frames: u64,
    waiters: Vec<FrameWaiter>,
}

type FrameWaiter = Box<dyn FnOnce(&ElementRegistry, &Window)>;

impl Global for ElementRegistry {}

impl ElementRegistry {
    pub fn elements(&self) -> &[TaggedElement] {
        &self.elements
    }

    pub fn find(&self, selector: &str) -> Option<&TaggedElement> {
        self.elements.iter().find(|e| e.selector == selector)
    }

    /// How many frames have completed (see [`frame_complete`]).
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// Forget the previous frame. The root view calls this when it renders,
    /// which GPUI does for every frame it draws.
    pub fn begin_frame(cx: &mut App) {
        if cfg!(debug_assertions) {
            cx.default_global::<Self>().elements.clear();
        }
    }

    /// Call `callback` with the registry once the next frame's layout is
    /// complete. Nothing calls it if no frame is drawn (a minimised window).
    pub fn on_frame_complete(
        cx: &mut App,
        callback: impl FnOnce(&ElementRegistry, &Window) + 'static,
    ) {
        cx.default_global::<Self>().waiters.push(Box::new(callback));
    }

    #[cfg(debug_assertions)]
    fn record(&mut self, element: TaggedElement) {
        match self
            .elements
            .iter_mut()
            .find(|e| e.selector == element.selector)
        {
            Some(existing) => *existing = element,
            None => self.elements.push(element),
        }
    }
}

/// Mark the end of a frame's layout: put this on the root view's root
/// element, whose children are prepainted after every tagged element.
pub fn frame_complete(root: Div) -> Div {
    root.on_children_prepainted(|_, window, cx| {
        let registry = cx.default_global::<ElementRegistry>();
        registry.frames += 1;
        let waiters = std::mem::take(&mut registry.waiters);
        let registry = cx.global::<ElementRegistry>();
        for waiter in waiters {
            waiter(registry, &*window);
        }
    })
}

/// Wrap `child` so it can be found by `selector` (see the module docs). The
/// wrapper is a plain `div`; style it if the child must grow.
pub fn tagged(
    selector: impl Into<String>,
    role: Role,
    label: impl Into<String>,
    child: impl IntoElement,
) -> Div {
    let selector = selector.into();
    let label: String = label.into();
    let wrapper = div().debug_selector({
        let selector = selector.clone();
        move || selector
    });
    // Only dev builds and tests read the registry; release builds skip the
    // per-frame copies.
    #[cfg(debug_assertions)]
    let wrapper = {
        wrapper.on_children_prepainted(move |children, window, cx| {
            let Some(bounds) = children.first() else {
                return;
            };
            let visible = bounds.intersect(&window.content_mask().bounds);
            if visible.size.width <= Pixels::ZERO || visible.size.height <= Pixels::ZERO {
                return;
            }
            cx.default_global::<ElementRegistry>()
                .record(TaggedElement {
                    selector: selector.clone(),
                    role,
                    label: label.clone(),
                    bounds: visible,
                });
        })
    };
    #[cfg(not(debug_assertions))]
    let _ = (selector, role, label);
    wrapper.child(child)
}
