//! The element registry: where each tagged element was laid out in the last
//! frame, so the driver can resolve a selector to a point it can click.
//!
//! It is the process's [`LayoutObserver`] (see `oneiric_ui::elements`),
//! installed by [`install`]; the driver installs it before the first frame
//! it reads (`driver::fresh_frame`). The shipped app installs none, so it
//! records nothing and pays nothing.

use std::sync::OnceLock;

use gpui::{App, Bounds, Global, Pixels, Window};
use oneiric_ui::elements::{LayoutObserver, Tag, observe_layout};

/// One tagged element as laid out in the last frame.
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

/// Tagged elements of the last frame of the main window (the one whose root
/// is built with `frame_root`), in paint order. Elements of other windows
/// (the settings window) are laid out outside its frames and not recorded,
/// so their bounds are never taken for the main window's.
#[derive(Default)]
pub struct ElementRegistry {
    elements: Vec<TaggedElement>,
    /// Between the main window's `frame_started` and `frame_complete`.
    in_frame: bool,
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

    /// How many frames have completed.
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

/// Fills the [`ElementRegistry`] global as frames are laid out.
struct Recorder;

impl LayoutObserver for Recorder {
    fn frame_started(&self, cx: &mut App) {
        let registry = cx.default_global::<ElementRegistry>();
        registry.elements.clear();
        registry.in_frame = true;
    }

    fn element_laid_out(&self, tag: &Tag, visible: Bounds<Pixels>, cx: &mut App) {
        let registry = cx.default_global::<ElementRegistry>();
        if registry.in_frame {
            registry.record(TaggedElement {
                tag: tag.clone(),
                bounds: visible,
            });
        }
    }

    fn frame_complete(&self, window: &Window, cx: &mut App) {
        let registry = cx.default_global::<ElementRegistry>();
        registry.in_frame = false;
        registry.frames += 1;
        let waiters = std::mem::take(&mut registry.waiters);
        let registry = cx.global::<ElementRegistry>();
        for waiter in waiters {
            waiter(registry, window);
        }
    }
}

/// Make the registry the process's layout observer; frames drawn from then
/// on are recorded. Calling it again does nothing. `false` if another
/// observer was installed first (then the registry stays empty).
pub fn install() -> bool {
    static INSTALLED: OnceLock<bool> = OnceLock::new();
    *INSTALLED.get_or_init(|| observe_layout(Recorder))
}
