//! Named, actionable elements and where they were last painted.
//!
//! Views wrap every element a user (or an agent) can act on with [`tagged`].
//! That does two things:
//!
//! - sets GPUI's `debug_selector`, so tests find the element with
//!   `VisualTestContext::debug_bounds(selector)`;
//! - records the element's selector, role, label and bounds in the
//!   [`ElementRegistry`] global on every frame.
//!
//! The registry exists because GPUI keeps debug bounds private to its test
//! contexts; the desktop app's automation surface (dev builds only) reads the
//! registry to resolve a selector to a point it can click. Bounds are in
//! logical window pixels, the coordinate space of GPUI mouse events.

use gpui::{App, Bounds, Div, Global, IntoElement, ParentElement, Pixels, div, prelude::*};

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
    pub bounds: Bounds<Pixels>,
}

/// Tagged elements of the last frame, in paint order. One window per app.
#[derive(Debug, Default)]
pub struct ElementRegistry {
    elements: Vec<TaggedElement>,
}

impl Global for ElementRegistry {}

impl ElementRegistry {
    pub fn elements(&self) -> &[TaggedElement] {
        &self.elements
    }

    pub fn find(&self, selector: &str) -> Option<&TaggedElement> {
        self.elements.iter().find(|e| e.selector == selector)
    }

    /// Forget the previous frame. The root view calls this when it renders,
    /// which GPUI does for every frame it draws.
    pub fn begin_frame(cx: &mut App) {
        cx.default_global::<Self>().elements.clear();
    }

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

/// Wrap `child` so it can be found by `selector` (see the module docs). The
/// wrapper is a plain `div`; style it if the child must grow.
pub fn tagged(
    selector: impl Into<String>,
    role: Role,
    label: impl Into<String>,
    child: impl IntoElement,
) -> Div {
    let selector = selector.into();
    let label = label.into();
    let debug_selector = selector.clone();
    div()
        .debug_selector(move || debug_selector)
        .on_children_prepainted(move |children, _window, cx| {
            if let Some(bounds) = children.first() {
                cx.default_global::<ElementRegistry>()
                    .record(TaggedElement {
                        selector: selector.clone(),
                        role,
                        label: label.clone(),
                        bounds: *bounds,
                    });
            }
        })
        .child(child)
}
