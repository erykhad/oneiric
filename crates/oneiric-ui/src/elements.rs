//! Named, actionable elements: what assistive technology, tests and the
//! automation surface know them by, and where they were last painted.
//!
//! Every element a user (or an agent) can act on gets a [`Tag`]: its
//! selector, an AccessKit [`Role`] and a label. [`Accessible::tagged`] is the
//! one place that applies it:
//!
//! - on the element itself, through GPUI's accessibility API: the selector
//!   becomes the accessibility id (UIA `AutomationId` on Windows,
//!   `AXIdentifier` on macOS), plus the role and the label. Divs also get
//!   the selector as their element id, which GPUI needs to expose them;
//! - on a plain wrapper `div`, which sets GPUI's `debug_selector` (tests find
//!   the element with `VisualTestContext::debug_bounds(selector)`) and, in
//!   builds with debug assertions (dev builds and tests; release builds skip
//!   it), records the tag and the element's visible bounds in the
//!   [`ElementRegistry`] global on every frame.
//!
//! The registry exists only for bounds: GPUI keeps debug bounds private to
//! its test contexts and builds the accessibility tree only while assistive
//! technology is connected, so the desktop app's automation surface (dev
//! builds only) reads the registry to resolve a selector to a point it can
//! click. Bounds are the visible part of the element (its layout bounds
//! clipped to the content mask, e.g. a list's viewport), in logical window
//! pixels, the coordinate space of GPUI mouse events. An element with no
//! visible part is left out.
//!
//! The root view builds its root element with [`frame_root`], which starts a
//! new registry frame and marks it complete; callers that need layout from a
//! frame drawn after some point wait with [`ElementRegistry::on_frame_complete`].

use gpui::{
    App, Bounds, Div, Global, IntoElement, ParentElement, Pixels, Role, SharedString, Stateful,
    Window, div, prelude::*,
};
use gpui_component::button::Button;
use gpui_component::input::Input;

/// Selectors of the thread list's elements. Rows are `thread-row-<id>`.
pub mod selector {
    pub const COMPOSER_INPUT: &str = "composer-input";
    pub const NEW_THREAD_BUTTON: &str = "new-thread-button";
    pub const STATUS_LINE: &str = "status-line";

    pub fn thread_row(id: u64) -> String {
        format!("thread-row-{id}")
    }
}

/// What an element is known by: its selector (also its accessibility id),
/// what kind of thing it is, and the name a screen reader announces
/// (visible text, or the placeholder for an input).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    pub selector: SharedString,
    pub role: Role,
    pub label: SharedString,
}

impl Tag {
    pub fn new(
        selector: impl Into<SharedString>,
        role: Role,
        label: impl Into<SharedString>,
    ) -> Self {
        Self {
            selector: selector.into(),
            role,
            label: label.into(),
        }
    }
}

/// An element that can carry a [`Tag`].
pub trait Accessible: Sized {
    type Output: IntoElement;

    /// Expose this element to assistive technology as `tag` says.
    fn accessible(self, tag: &Tag) -> Self::Output;

    /// [`Self::accessible`], wrapped so tests and the automation surface find
    /// it by selector (see the module docs). The wrapper is a plain `div`;
    /// style it if the element must grow.
    fn tagged(self, tag: Tag) -> Div {
        let element = self.accessible(&tag);
        track(tag, element)
    }
}

impl Accessible for Div {
    type Output = Stateful<Div>;

    fn accessible(self, tag: &Tag) -> Stateful<Div> {
        self.id(tag.selector.clone())
            .role(tag.role)
            .accessibility_id(tag.selector.clone())
            .aria_label(tag.label.clone())
    }
}

impl Accessible for Button {
    type Output = Button;

    fn accessible(self, tag: &Tag) -> Button {
        self.role(tag.role)
            .accessibility_id(tag.selector.clone())
            .accessibility_label(tag.label.clone())
    }
}

impl Accessible for Input {
    type Output = Input;

    fn accessible(self, tag: &Tag) -> Input {
        self.id(tag.selector.clone())
            .role(tag.role)
            .accessibility_id(tag.selector.clone())
            .aria_label(tag.label.clone())
    }
}

/// One tagged element as painted in the last frame.
#[derive(Debug, Clone, PartialEq)]
pub struct TaggedElement {
    pub tag: Tag,
    /// The visible part of the element, in logical window pixels.
    pub bounds: Bounds<Pixels>,
}

impl TaggedElement {
    pub fn selector(&self) -> &str {
        &self.tag.selector
    }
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
        self.elements.iter().find(|e| e.selector() == selector)
    }

    /// How many frames have completed (see [`frame_root`]).
    pub fn frames(&self) -> u64 {
        self.frames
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
            .find(|e| e.tag.selector == element.tag.selector)
        {
            Some(existing) => *existing = element,
            None => self.elements.push(element),
        }
    }
}

/// The root element of the window's root view, built in its `render`, which
/// GPUI calls for every frame it draws: forgets the previous frame's
/// elements and marks the frame complete once everything inside has been
/// prepainted (so every tagged element has been recorded).
pub fn frame_root(cx: &mut App) -> Div {
    if cfg!(debug_assertions) {
        cx.default_global::<ElementRegistry>().elements.clear();
    }
    div().on_children_prepainted(|_, window, cx| {
        let registry = cx.default_global::<ElementRegistry>();
        registry.frames += 1;
        let waiters = std::mem::take(&mut registry.waiters);
        let registry = cx.global::<ElementRegistry>();
        for waiter in waiters {
            waiter(registry, &*window);
        }
    })
}

/// Wrap `child`, which already carries `tag`, in a `div` with its debug
/// selector that records it in the registry (see the module docs).
fn track(tag: Tag, child: impl IntoElement) -> Div {
    let wrapper = div().debug_selector({
        let selector = tag.selector.to_string();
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
                    tag: tag.clone(),
                    bounds: visible,
                });
        })
    };
    #[cfg(not(debug_assertions))]
    let _ = tag;
    wrapper.child(child)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui::accesskit::Node;
    use gpui::{Context, Element, Entity, TestAppContext};
    use gpui_component::ElementExt as _;
    use gpui_component::input::InputState;

    use super::*;

    /// The accessibility node GPUI would build for `element`.
    fn node(element: &impl Element) -> Node {
        let mut node = Node::new(element.a11y_role().unwrap_or(Role::Unknown));
        element.write_a11y_info(&mut node);
        node
    }

    fn tags() -> [Tag; 2] {
        [
            Tag::new("status-line", Role::Status, "2 threads"),
            Tag::new("composer-input", Role::TextInput, "New thread title"),
        ]
    }

    /// Builds tagged elements during prepaint (elements render only while a
    /// frame is drawn) and keeps their accessibility nodes. Not a `Button`:
    /// its node is two components down (gpui-component's over gpui-base's),
    /// out of reach here; the view's accessibility tree test covers its role
    /// and label, and its id goes through the same `accessibility_id`.
    struct Probe {
        input: Entity<InputState>,
        nodes: Rc<RefCell<Vec<Node>>>,
    }

    impl Render for Probe {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let input = self.input.clone();
            let nodes = self.nodes.clone();
            div().on_prepaint(move |_, window, cx| {
                let [status, composer] = tags();
                let status = node(&div().child("2 threads").accessible(&status));
                // An input's node is its editor's, which rendering the input
                // sets up.
                let _ = Input::new(&input).accessible(&composer).render(window, cx);
                let composer = input.update(cx, |input, cx| {
                    node(&input.render(window, cx).into_element())
                });
                *nodes.borrow_mut() = vec![status, composer];
            })
        }
    }

    #[gpui::test]
    fn the_tag_becomes_the_accessibility_id_role_and_label(cx: &mut TestAppContext) {
        cx.update(crate::init).unwrap();
        let nodes = Rc::new(RefCell::new(Vec::new()));
        let probe_nodes = nodes.clone();
        let (_, cx) = cx.add_window_view(|window, cx| Probe {
            input: cx.new(|cx| InputState::new(window, cx)),
            nodes: probe_nodes,
        });
        cx.run_until_parked();

        let nodes = nodes.borrow();
        assert_eq!(nodes.len(), 2);
        for (node, tag) in nodes.iter().zip(tags()) {
            assert_eq!(node.author_id(), Some(tag.selector.as_ref()), "{node:?}");
            assert_eq!(node.role(), tag.role, "{node:?}");
            assert_eq!(node.label(), Some(tag.label.as_ref()), "{node:?}");
        }
    }
}
