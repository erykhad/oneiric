//! Layer 1 of the design system: the pieces the window is built from, each
//! drawn one way wherever it appears, as the design canvas's Page 3
//! ("Tokens and components" and the conversation artboards) draws it. Like
//! Zed's `ui` crate, they are [`RenderOnce`] builders that take theme roles
//! ([`Color`], [`Tone`], the size enums), never raw colours.
//!
//! - [`TitleBar`]: the window's top bar across every pane (Zed's 32px on
//!   Windows), in crust: the [`SearchBox`] over the sidebar, then the app's
//!   menu, the title of what the centre shows, actions and the window's
//!   caption buttons; its empty space moves the window.
//! - [`KeyCap`]: keys as a key cap.
//! - [`Pane`]: a panel's surface: an optional [`Bar`] on top, a body that
//!   takes the rest, an optional footer.
//! - [`Bar`]: the 32px header across the top of a pane: a title and meta,
//!   or children, then actions.
//! - [`StatusBar`]: a 28px strip along the bottom: the window's status
//!   bar (crust) or a pane's footer.
//! - [`WindowCaptions`]: Windows' minimize, maximize and close buttons, as
//!   a window that draws its own title bar shows them.
//! - [`ListRow`]: a 30px sidebar row: a marker column (a thread's agent
//!   mark, a project's folder), a label (or a field editing it) with a chevron after it on
//!   hover (a project), meta, actions (always or on hover), hover and
//!   selected fills, and a context menu (gpui-component's
//!   [`ContextMenuExt`]).
//! - [`IconButton`]: a ghost square button with an icon, on or off when it
//!   toggles a panel.
//! - [`SendButton`]: the composer's send button: a dim fill while there is
//!   nothing to send, the one bright button once there is.
//! - [`StopButton`]: what takes the send button's place while the thread
//!   runs a turn: a filled button with a small square and "Stop".
//! - [`Dot`]: a small round dot in a state's tone.
//! - [`Notice`]: a bordered block that says what is wrong (the daemon is
//!   out of reach, a command did not go through).
//! - [`AgentMark`]: the mark of the agent that runs a thread.
//! - [`UsageIndicator`]: the status bar's Claude usage meter, with a
//!   tooltip naming every limit (in `usage`, with its gallery sheet).
//! - [`PanelTabs`]: a pane's tabs (the right pane's Changes and History).
//! - [`EmptyState`]: an empty panel's muted line and next step, as Zed's.
//! - [`PlaceholderRow`]: a list row that says the list part is empty.
//! - [`ActionButton`]: a filled button with a label, an icon and keys.
//! - [`Approval`]: the card that asks whether the agent may run a tool
//!   call, with Deny and Allow (in `approval`, with its gallery sheet).
//! - [`Asker`]: the line over it that says which subagent asks (in `asker`).
//! - [`MenuTrigger`]: a button that opens a menu: a title-bar menu's name,
//!   an icon, or the account's avatar.
//!
//! [`DropdownMenu`]: gpui_component::menu::DropdownMenu
//! [`ContextMenuExt`]: gpui_component::menu::ContextMenuExt

use std::rc::Rc;

use gpui::{
    Action, AnyElement, App, ClickEvent, Context, Div, ElementId, Hsla, IntoElement, KeyContext,
    MouseButton, ParentElement, Pixels, RenderOnce, Role, SharedString, Stateful, Styled, Window,
    WindowControlArea, div, prelude::*, px, relative, svg,
};
use gpui_component::kbd::Kbd;
use gpui_component::menu::{ContextMenuExt as _, DropdownMenu, PopupMenu};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, Selectable};

use crate::elements::{Accessible as _, Tag, selector};
use crate::keymap;
use crate::theme::{
    ActiveColors as _, BarHeight, Color, ControlSize, HEADING_WEIGHT, IconSize, Radius, RowHeight,
    StyledTypography as _, TextSize,
};
use crate::view_model::changes::CheckState;
use crate::view_model::{AgentKind, Tone};

pub mod approval;
mod asker;
pub mod usage;
pub use approval::Approval;
pub use asker::Asker;
pub use usage::UsageIndicator;

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// The key bound to `action` in the key context `context`, as
/// a key cap shows it; the first keystroke of the binding that takes
/// precedence, as gpui-component's tooltips pick it.
fn bound_key(action: &dyn Action, context: &str, window: &Window) -> Option<SharedString> {
    let context = KeyContext::parse(context).ok()?;
    let binding = window.highest_precedence_binding_for_action_in_context(action, context)?;
    let key = binding.keystrokes().first()?;
    Some(keymap::keys(key.modifiers(), key.key()).label().into())
}

/// A button's click: it goes no further (a row the button sits in does
/// not see it), then `handler`, if any, runs.
fn button_click(
    handler: Option<ClickHandler>,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    move |event, window, cx| {
        cx.stop_propagation();
        if let Some(handler) = &handler {
            handler(event, window, cx);
        }
    }
}

/// The square an icon-only button is drawn in ([`IconButton`], and the
/// icon face of a [`MenuTrigger`]): `size` square, the icon `icon_size` in
/// the middle, with the control radius.
fn icon_square<E: Styled + ParentElement>(
    element: E,
    size: ControlSize,
    icon: Icon,
    icon_size: IconSize,
) -> E {
    element
        .flex_none()
        .size(size.height())
        .flex()
        .items_center()
        .justify_center()
        .rounded(Radius::Control.px())
        .child(icon.size(icon_size.px()))
}

/// A badged [`IconButton`]'s inset either side, as the canvas's 5.
const BADGE_X: Pixels = px(5.);

/// Room for macOS's own window buttons, which sit over the top-left of a
/// window that draws its own title bar.
pub const TRAFFIC_LIGHTS: Pixels = px(78.);
/// The chevron after a [`TriggerFace::Picker`]'s label.
const PICKER_CHEVRON_ICON: &str = "icons/chevron-down.svg";
/// The width of one of Windows' caption buttons.
const CAPTION_WIDTH: Pixels = px(46.);
/// Where the title bar's part after the sidebar starts its content: a
/// button at 6, text at 14 (the canvas's 14 with the menu button pulled
/// back by 8), and the gap between its parts.
const TITLE_BAR_BUTTON_LEFT: Pixels = px(6.);
const TITLE_BAR_TEXT_LEFT: Pixels = px(14.);
const TITLE_BAR_GAP: Pixels = px(6.);
/// How much sooner than what follows it the title is cut short.
const TITLE_SHRINK: f32 = 1000.;
/// How much of the title's space what follows it takes at most, so some of
/// the title always shows.
const AFTER_TITLE_MAX: f32 = 0.7;
/// The insets of the title bar's part over the sidebar, as the canvas's:
/// 12 on the left, 6 on the right.
const TITLE_BAR_SIDEBAR_LEFT: Pixels = px(12.);
const TITLE_BAR_SIDEBAR_RIGHT: Pixels = px(6.);
/// A pane header's insets: a sidebar's 12 and 6, a content pane's 20 and 8.
const SIDEBAR_HEADER_LEFT: Pixels = px(12.);
const SIDEBAR_HEADER_RIGHT: Pixels = px(6.);
const CONTENT_HEADER_LEFT: Pixels = px(20.);
const CONTENT_HEADER_RIGHT: Pixels = px(8.);
/// A strip's inset, the same for the window's status bar and a pane's
/// footer: the sidebar's collapse button and the status bar's button that
/// brings the sidebar back then sit in the same place.
const STRIP_INSET: Pixels = px(6.);
/// The gap between buttons in a bar.
const BUTTON_GAP: Pixels = px(2.);
/// The gap between a strip's parts, and the line that sets some apart, as
/// Zed's status bar has them.
const STRIP_GAP: Pixels = px(4.);
const STRIP_DIVIDER_HEIGHT: Pixels = px(16.);
/// A row's left inset (a nested row's too, so a thread's mark sits under
/// its project's folder), a top-level row's right inset and the gap
/// between its parts: Zed's thread rows' `gap_1p5`.
const ROW_LEFT: Pixels = px(8.);
const ROW_RIGHT: Pixels = px(6.);
const ROW_GAP: Pixels = px(6.);
/// A pane's row ([`ListRow::pane_inset`]) ends 10 from the pane's edge, and
/// its marker is 10 from its label.
const PANE_ROW_RIGHT: Pixels = px(10.);
const PANE_MARKER_GAP: Pixels = px(10.);
/// The gap between a row's label and the chevron after it: Zed's `gap_1`.
const DISCLOSURE_GAP: Pixels = px(4.);
/// A nested row's right inset, and the width of the marker column (where a
/// thread's agent mark or a project's folder goes): Zed's 16px icon slot,
/// on any row, so a project's name starts where its threads' titles do.
const NESTED_RIGHT: Pixels = px(10.);
const MARKER_WIDTH: Pixels = px(16.);
/// A two-line row's padding over and under its lines (5 + 20 + 18 + 5 =
/// [`RowHeight::Thread`]).
const TWO_LINE_Y: Pixels = px(5.);
/// A notice's margins, padding and dot.
const NOTICE_GAP: Pixels = px(10.);
const DOT: Pixels = px(6.);

/// One of the window's panels: the [`Elevation::Surface`] background, an
/// optional header [`Bar`] and footer, and a body between them that takes
/// the rest of the height (and may scroll inside it).
///
/// [`Elevation::Surface`]: crate::theme::Elevation::Surface
#[derive(IntoElement, Default)]
pub struct Pane {
    header: Option<Bar>,
    body: Vec<AnyElement>,
    footer: Option<AnyElement>,
}

impl Pane {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn header(mut self, bar: Bar) -> Self {
        self.header = Some(bar);
        self
    }

    /// What fills the pane under its header, top to bottom; the last part
    /// should grow (`flex_1`) if the body is to fill the pane.
    pub fn body(mut self, body: impl IntoElement) -> Self {
        self.body.push(body.into_any_element());
        self
    }

    /// What sits at the bottom, such as the sidebar's [`StatusBar`] or the
    /// composer.
    pub fn footer(mut self, footer: impl IntoElement) -> Self {
        self.footer = Some(footer.into_any_element());
        self
    }
}

impl RenderOnce for Pane {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = cx.colors();
        div()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(colors.background)
            .text_color(colors.text)
            .typography(TextSize::Ui, cx)
            .children(self.header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .children(self.body),
            )
            .children(self.footer)
    }
}

/// The window's title bar, [`BarHeight::TitleBar`] tall across the whole
/// window, in crust with a 1px edge under it, as the canvas's Page 3
/// conversation artboards draw it: over the sidebar, a part as wide as the
/// sidebar on the sidebar's surface (the [`SearchBox`]); then the app's
/// menu, the title of what the centre shows (and something after it) in
/// empty space that moves the window (a double-click maximizes it), then
/// actions and (on Windows) the
/// caption buttons flush with the right edge. On macOS it leaves room for
/// the traffic lights.
#[derive(IntoElement, Default)]
pub struct TitleBar {
    sidebar: Option<TitleBarSidebar>,
    start: Vec<AnyElement>,
    title: Option<SharedString>,
    after_title: Option<AnyElement>,
    end: Vec<AnyElement>,
}

/// The title bar's part over the sidebar: as wide as the sidebar, holding
/// what goes there.
struct TitleBarSidebar {
    width: Pixels,
    content: AnyElement,
}

impl TitleBar {
    pub fn new() -> Self {
        Self::default()
    }

    /// The part over the sidebar, `width` wide (the sidebar's own width),
    /// holding `element`; left out while the sidebar is hidden.
    pub fn sidebar(mut self, width: Pixels, element: impl IntoElement) -> Self {
        self.sidebar = Some(TitleBarSidebar {
            width,
            content: element.into_any_element(),
        });
        self
    }

    /// Something at the left of the rest, such as the app's menu.
    pub fn start(mut self, element: impl IntoElement) -> Self {
        self.start.push(element.into_any_element());
        self
    }

    /// The title of what the centre shows, after the start, truncated to
    /// fit.
    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// What follows the title, in the space that moves the window: labels,
    /// not buttons, whose clicks it would take. The title is cut short
    /// before it is.
    pub fn after_title(mut self, element: Option<AnyElement>) -> Self {
        self.after_title = element;
        self
    }

    /// Something at the right, before the caption buttons.
    pub fn end(mut self, element: impl IntoElement) -> Self {
        self.end.push(element.into_any_element());
        self
    }
}

impl RenderOnce for TitleBar {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = cx.colors();
        let has_sidebar = self.sidebar.is_some();
        // A button at the start sits closer to the edge than text does, so
        // their content lines up.
        let inset = if self.start.is_empty() {
            TITLE_BAR_TEXT_LEFT
        } else {
            TITLE_BAR_BUTTON_LEFT
        };
        let inset = if cfg!(target_os = "macos") && !has_sidebar {
            TRAFFIC_LIGHTS
        } else {
            inset
        };
        let sidebar_left = if cfg!(target_os = "macos") {
            TRAFFIC_LIGHTS
        } else {
            TITLE_BAR_SIDEBAR_LEFT
        };
        div()
            .flex_none()
            .h(BarHeight::TitleBar.height())
            .flex()
            .bg(colors.window_background)
            .border_b_1()
            .border_color(colors.border)
            .children(self.sidebar.map(|sidebar| {
                div()
                    .flex_none()
                    .w(sidebar.width)
                    .h_full()
                    .pl(sidebar_left)
                    .pr(TITLE_BAR_SIDEBAR_RIGHT)
                    .flex()
                    .items_center()
                    .bg(colors.background)
                    .border_r_1()
                    .border_color(colors.border)
                    .child(sidebar.content)
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .pl(inset)
                    .flex()
                    .items_center()
                    .gap(TITLE_BAR_GAP)
                    .children(self.start)
                    // What moves the window: the empty space after the
                    // menu, with the title in it (a drag area under a
                    // button would take its clicks).
                    .child(
                        div()
                            .id("title-bar-drag")
                            .flex_1()
                            .min_w(TITLE_BAR_GAP * 4.)
                            .h_full()
                            .flex()
                            .items_center()
                            .gap(TITLE_BAR_GAP)
                            .overflow_hidden()
                            .window_control_area(WindowControlArea::Drag)
                            .children(self.title.map(|title| {
                                // Gives way before what follows it does.
                                let mut text = div()
                                    .truncate()
                                    .typography(TextSize::Ui, cx)
                                    .text_color(colors.text)
                                    .child(title.clone())
                                    .tagged(Tag::new(selector::TITLE, Role::Label, title))
                                    .min_w_0();
                                text.style().flex_shrink = Some(TITLE_SHRINK);
                                text
                            }))
                            .children(self.after_title.map(|after| {
                                div()
                                    .min_w_0()
                                    .max_w(relative(AFTER_TITLE_MAX))
                                    .flex()
                                    .child(after)
                            })),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(BUTTON_GAP)
                            .children(self.end),
                    )
                    .child(
                        div()
                            .flex_none()
                            .h_full()
                            .ml(TITLE_BAR_GAP)
                            .child(WindowCaptions::new()),
                    ),
            )
    }
}

/// The horizontal padding of a [`MenuTrigger`] with a label (Zed's button
/// padding).
const MENU_LABEL_X: Pixels = px(6.);
/// The inset of the buttons after a pane's tabs.
const PANE_FOOTER_X: Pixels = px(4.);

/// The title bar's search box, over the sidebar: a search icon and what it
/// searches, borderless on the sidebar's surface, filling its part of the
/// bar. It opens the command palette when clicked. Its [`Tag`] names it
/// and its label is what it says.
#[derive(IntoElement)]
pub struct SearchBox {
    tag: Tag,
    icon: Icon,
    on_click: Option<ClickHandler>,
}

impl SearchBox {
    pub fn new(tag: Tag, icon: impl Into<Icon>) -> Self {
        Self {
            tag,
            icon: icon.into(),
            on_click: None,
        }
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for SearchBox {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = cx.colors();
        let hover = colors.color(Color::Muted);
        let handler = self.on_click;
        div()
            .id(ElementId::Name(self.tag.selector.clone()))
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .gap_2()
            .overflow_hidden()
            .typography(TextSize::Ui, cx)
            .text_color(colors.color(Color::Placeholder))
            .cursor_pointer()
            .hover(move |style| style.text_color(hover))
            .on_click(move |event, window, cx| {
                if let Some(handler) = &handler {
                    handler(event, window, cx);
                }
            })
            .child(self.icon.size(IconSize::Small.px()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(self.tag.label.clone()),
            )
            .tagged(self.tag)
    }
}

/// Keys as a key cap: `Ctrl K`, `Enter`, `Esc`.
#[derive(IntoElement)]
pub struct KeyCap {
    keys: SharedString,
}

impl KeyCap {
    pub fn new(keys: impl Into<SharedString>) -> Self {
        Self { keys: keys.into() }
    }
}

impl RenderOnce for KeyCap {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = cx.colors();
        div()
            .flex_none()
            .h(KEY_CAP_HEIGHT)
            .px(KEY_CAP_X)
            .flex()
            .items_center()
            .rounded(Radius::Control.px())
            .border_1()
            .border_color(colors.border_strong)
            .typography(TextSize::Meta, cx)
            .text_color(colors.color(Color::Muted))
            .child(self.keys)
    }
}

/// A key cap's height and horizontal padding.
const KEY_CAP_HEIGHT: Pixels = px(16.);
const KEY_CAP_X: Pixels = px(5.);

/// The header across the top of a pane, [`BarHeight::Header`] tall, with a
/// 1px divider under it. It lays out a title and meta, or children, on the
/// left and its end slot on the right. A sidebar's header is inset 12px on
/// the left; a content pane's ([`Bar::content`]) 20px, in line with what
/// it heads.
#[derive(IntoElement, Default)]
pub struct Bar {
    content: bool,
    chrome: bool,
    title: Option<SharedString>,
    meta: Option<SharedString>,
    title_color: Color,
    children: Vec<AnyElement>,
    end: Vec<AnyElement>,
}

impl Bar {
    /// A pane's header.
    pub fn header() -> Self {
        Self::default()
    }

    /// Inset as a content pane's header (20px), not a sidebar's (12px).
    pub fn content(mut self) -> Self {
        self.content = true;
        self
    }

    /// In crust, as the window's title and status bars are, not the pane's
    /// surface.
    pub fn chrome(mut self) -> Self {
        self.chrome = true;
        self
    }

    /// The header's title, in the default text colour.
    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// The title in a quieter tone, as a sidebar names its list.
    pub fn title_color(mut self, color: Color) -> Self {
        self.title_color = color;
        self
    }

    /// Text after the title, muted: where the title lives.
    pub fn meta(mut self, meta: impl Into<SharedString>) -> Self {
        self.meta = Some(meta.into());
        self
    }

    /// Something to put on the right, usually an [`IconButton`].
    pub fn end(mut self, element: impl IntoElement) -> Self {
        self.end.push(element.into_any_element());
        self
    }
}

impl ParentElement for Bar {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for Bar {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = cx.colors();
        let chrome = self.chrome;
        let (left, right) = if self.content {
            (CONTENT_HEADER_LEFT, CONTENT_HEADER_RIGHT)
        } else {
            (SIDEBAR_HEADER_LEFT, SIDEBAR_HEADER_RIGHT)
        };
        let title_color = colors.color(self.title_color);
        div()
            .flex_none()
            .h(BarHeight::Header.height())
            .pl(left)
            .pr(right)
            .flex()
            .items_center()
            .gap_2()
            .when(chrome, |bar| bar.bg(colors.window_background))
            .border_color(colors.border)
            .border_b_1()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .gap_2()
                    .children(self.title.map(|title| {
                        div()
                            .flex_shrink_0()
                            .max_w(relative(0.7))
                            .truncate()
                            .text_color(title_color)
                            .child(title)
                    }))
                    .children(self.meta.map(|meta| {
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(colors.color(Color::Muted))
                            .child(meta)
                    }))
                    .children(self.children),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(BUTTON_GAP)
                    .children(self.end),
            )
    }
}

/// A strip along the bottom, [`BarHeight::Status`] tall with a 1px edge
/// over it: the window's status bar ([`StatusBar::window`], in crust) or a
/// pane's footer ([`StatusBar::pane`], on the pane's own surface). Both
/// have the same inset, so the sidebar's collapse button and the status
/// bar's button that brings the sidebar back sit in the same place. Things
/// at its start, then its end.
#[derive(IntoElement, Default)]
pub struct StatusBar {
    window: bool,
    start: Vec<AnyElement>,
    end: Vec<AnyElement>,
}

impl StatusBar {
    /// The window's status bar, under the centre and right panes.
    pub fn window() -> Self {
        Self {
            window: true,
            ..Self::default()
        }
    }

    /// A pane's footer.
    pub fn pane() -> Self {
        Self::default()
    }

    pub fn start(mut self, element: impl IntoElement) -> Self {
        self.start.push(element.into_any_element());
        self
    }

    pub fn end(mut self, element: impl IntoElement) -> Self {
        self.end.push(element.into_any_element());
        self
    }

    /// A line between what is at the end so far and what comes next, as
    /// Zed's status bar sets one dock's buttons apart from another's.
    pub fn end_divider(self, cx: &App) -> Self {
        let line = cx.colors().border;
        self.end(div().flex_none().w(px(1.)).h(STRIP_DIVIDER_HEIGHT).bg(line))
    }
}

impl RenderOnce for StatusBar {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = cx.colors();
        div()
            .flex_none()
            .h(BarHeight::Status.height())
            .px(STRIP_INSET)
            .flex()
            .items_center()
            .gap(STRIP_GAP)
            .when(self.window, |bar| bar.bg(colors.window_background))
            .border_t_1()
            .border_color(colors.border)
            .typography(TextSize::Meta, cx)
            .children(self.start)
            .child(div().flex_1())
            .children(self.end)
    }
}

/// Windows' minimize, maximize and close buttons, for a window that draws
/// its own title bar: as tall as their parent, flush with its right edge.
/// The system hit-tests them by their window control areas, so they need
/// no click handlers; the glyphs are Segoe MDL2 Assets', which every
/// Windows 10 and 11 has, as Windows draws its own. Elsewhere it draws
/// nothing: macOS keeps its traffic lights.
#[derive(IntoElement, Default)]
pub struct WindowCaptions;

impl WindowCaptions {
    pub fn new() -> Self {
        Self
    }
}

impl RenderOnce for WindowCaptions {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = cx.colors();
        let caption = |id: &'static str,
                       glyph: &'static str,
                       area: WindowControlArea,
                       hover: Option<Hsla>| {
            let hover_bg = hover.unwrap_or(colors.surface_raised);
            let hover_text = if hover.is_some() {
                colors.text_on_filled
            } else {
                colors.text
            };
            div()
                .id(id)
                .w(CAPTION_WIDTH)
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .font_family("Segoe MDL2 Assets")
                .text_size(px(10.))
                .text_color(colors.color(Color::Secondary))
                .hover(move |style| style.bg(hover_bg).text_color(hover_text))
                .window_control_area(area)
                .child(glyph)
        };
        div()
            .flex_none()
            .h_full()
            .flex()
            .when(cfg!(target_os = "windows"), |captions| {
                captions
                    .child(caption(
                        "minimize",
                        "\u{E921}",
                        WindowControlArea::Min,
                        None,
                    ))
                    .child(caption(
                        "maximize",
                        "\u{E922}",
                        WindowControlArea::Max,
                        None,
                    ))
                    .child(caption(
                        "close",
                        "\u{E8BB}",
                        WindowControlArea::Close,
                        Some(colors.caption_close_hover),
                    ))
            })
    }
}

/// A sidebar row, [`ListRow::height`] tall and as wide as the sidebar:
/// a marker column (a thread's agent mark, a project's folder), its label
/// with, right after it, an icon shown on hover (a project's chevron, as
/// Zed's threads sidebar has it), then meta and actions. With
/// [`ListRow::detail`] it is two lines (give it [`RowHeight::Thread`]): the
/// label over a quieter line (when, and what state). Filled on hover and when selected; square, as everything set into a pane is. Its [`Tag`]
/// names it (the selector is also its element id) and, with
/// [`ListRow::on_click`], the whole row is the click target. With
/// [`ListRow::editor`] a field takes the label's place (a rename) and the
/// row does not take clicks; with [`ListRow::context_menu`] a right click
/// (or Shift+F10 while focus is in it) opens a menu.
#[derive(IntoElement)]
pub struct ListRow {
    tag: Tag,
    height: RowHeight,
    disclosure: Option<Icon>,
    nested: bool,
    marker_column: bool,
    marker: Option<AnyElement>,
    detail: Option<AnyElement>,
    label: SharedString,
    emphasis: bool,
    editor: Option<AnyElement>,
    meta: Option<SharedString>,
    end: Vec<AnyElement>,
    end_on_hover: Vec<AnyElement>,
    reserve_end: bool,
    selected: bool,
    pane_inset: bool,
    on_click: Option<ClickHandler>,
    context_menu: Option<MenuBuilder>,
}

/// Builds a [`ListRow`]'s context menu each time it opens.
type MenuBuilder = Rc<dyn Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu>;

impl ListRow {
    /// The hover group of the row whose selector is `selector`, for what
    /// shows only while the pointer is over the row.
    pub fn hover_group(selector: &str) -> SharedString {
        format!("{selector}-hover").into()
    }

    /// A row labelled with `tag`'s label.
    pub fn new(tag: Tag) -> Self {
        Self {
            label: tag.label.clone(),
            tag,
            height: RowHeight::Row,
            disclosure: None,
            nested: false,
            marker_column: false,
            marker: None,
            detail: None,
            emphasis: false,
            editor: None,
            meta: None,
            end: Vec::new(),
            end_on_hover: Vec::new(),
            reserve_end: false,
            selected: false,
            pane_inset: false,
            on_click: None,
            context_menu: None,
        }
    }

    /// Inset as a pane's header is, so its marker starts under the pane's
    /// title, not as the sidebar's rows are.
    pub fn pane_inset(mut self) -> Self {
        self.pane_inset = true;
        self
    }

    /// How tall it is: [`RowHeight::Row`] unless told. A virtual list
    /// measures its rows with the same height it gives them.
    pub fn height(mut self, height: RowHeight) -> Self {
        self.height = height;
        self
    }

    /// The label at the heading weight, as a project's name is set.
    pub fn emphasis(mut self) -> Self {
        self.emphasis = true;
        self
    }

    /// Keep the room a small end action ([`ListRow::end`] or
    /// [`ListRow::end_on_hover`]) takes, though the row has none, so its
    /// meta lines up with rows that do: an archived project, which takes no
    /// new threads, beside projects with their `+`.
    pub fn reserve_end(mut self) -> Self {
        self.reserve_end = true;
        self
    }

    /// A field in the label's place, editing it (a rename). While it is
    /// there the row takes no clicks, so clicking in the field stays in it.
    pub fn editor(mut self, editor: impl IntoElement) -> Self {
        self.editor = Some(editor.into_any_element());
        self
    }

    /// The menu a right click on the row opens, built by `menu` each time.
    pub fn context_menu(
        mut self,
        menu: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
    ) -> Self {
        self.context_menu = Some(Rc::new(menu));
        self
    }

    /// The disclosure icon right after the label, shown while the pointer
    /// is over the row (and not while [`ListRow::editor`] is): a chevron,
    /// [`IconSize::Small`], muted.
    pub fn disclosure(mut self, icon: impl Into<Icon>) -> Self {
        self.disclosure = Some(icon.into());
        self
    }

    /// A row under another (a thread under its project): a marker column
    /// for [`ListRow::marker`] where its project's name starts.
    pub fn nested(mut self) -> Self {
        self.nested = true;
        self
    }

    /// What the row shows in its marker column, level with its label: a
    /// thread's agent mark, or a project's folder, which so sits over its
    /// threads' marks.
    pub fn marker(mut self, marker: impl IntoElement) -> Self {
        self.marker = Some(marker.into_any_element());
        self.marker_column = true;
        self
    }

    /// The marker column with nothing in it, so the label lines up with
    /// rows that have a marker: "No project" among projects with their
    /// folder. A nested row has it anyway.
    pub fn marker_column(mut self) -> Self {
        self.marker_column = true;
        self
    }

    /// A second, quieter line under the label, [`TextSize::Meta`] in
    /// [`Color::Muted`], for a row [`RowHeight::Thread`] tall.
    pub fn detail(mut self, detail: impl IntoElement) -> Self {
        self.detail = Some(detail.into_any_element());
        self
    }

    /// Text at the end, quiet: a count, or where an archived thread was.
    pub fn meta(mut self, meta: impl Into<SharedString>) -> Self {
        self.meta = Some(meta.into());
        self
    }

    /// An action at the end, always shown: a project's new thread button.
    pub fn end(mut self, element: impl IntoElement) -> Self {
        self.end.push(element.into_any_element());
        self
    }

    /// An action at the end, shown while the pointer is over the row (and
    /// clickable then).
    pub fn end_on_hover(mut self, element: impl IntoElement) -> Self {
        self.end_on_hover.push(element.into_any_element());
        self
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for ListRow {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = cx.colors();
        let (hover, selected, muted) = (
            colors.ghost_element_hover,
            colors.element_selected,
            colors.color(Color::Muted),
        );
        let group = Self::hover_group(&self.tag.selector);
        let menu_id: SharedString = format!("{}-menu", self.tag.selector).into();
        let editing = self.editor.is_some();
        let label = match self.editor {
            Some(editor) => div().flex_1().min_w_0().child(editor),
            None => div()
                .when(self.disclosure.is_none(), |label| label.flex_1())
                .min_w_0()
                .truncate()
                .when(self.emphasis, |label| label.font_weight(HEADING_WEIGHT))
                .child(self.label),
        };
        // The disclosure right after the label's text, shown on hover, as Zed's
        // project header shows its chevron; a field editing the label takes
        // its room, so none then.
        let label = match self.disclosure.filter(|_| !editing) {
            Some(icon) => div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(DISCLOSURE_GAP)
                .child(label)
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .text_color(muted)
                        .opacity(0.)
                        .group_hover(group.clone(), |style| style.opacity(1.))
                        .child(icon.size(IconSize::Small.px())),
                ),
            None => label,
        };
        let two_lines = self.detail.is_some();
        // The label, with the detail under it on a two-line row.
        let label = match self.detail {
            Some(detail) => div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(label.flex_none().w_full())
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .typography(TextSize::Meta, cx)
                        .text_color(muted)
                        .child(detail),
                ),
            None => label,
        };
        let row = div()
            .id(ElementId::Name(self.tag.selector.clone()))
            .group(group.clone())
            .flex_none()
            .relative()
            .w_full()
            .h(self.height.height())
            .map(|row| {
                if two_lines {
                    row.py(TWO_LINE_Y).items_start()
                } else {
                    row.items_center()
                }
            })
            .map(|row| {
                if self.nested {
                    row.pl(ROW_LEFT).pr(NESTED_RIGHT).gap(ROW_GAP)
                } else if self.pane_inset {
                    row.pl(SIDEBAR_HEADER_LEFT).pr(PANE_ROW_RIGHT).gap(ROW_GAP)
                } else {
                    row.pl(ROW_LEFT).pr(ROW_RIGHT).gap(ROW_GAP)
                }
            })
            .flex()
            .when(self.selected, |row| row.bg(selected))
            .when(!self.selected, |row| row.hover(|style| style.bg(hover)))
            .when(self.nested || self.marker_column, |row| {
                row.child(
                    div()
                        .flex_none()
                        .w(MARKER_WIDTH)
                        .when(self.pane_inset, |column| {
                            column.mr(PANE_MARKER_GAP - ROW_GAP)
                        })
                        .h(TextSize::Ui.line_height())
                        .flex()
                        .items_center()
                        .justify_center()
                        .children(self.marker),
                )
            })
            .child(label)
            .children(self.meta.map(|meta| {
                div()
                    .flex_none()
                    .typography(TextSize::Meta, cx)
                    .text_color(colors.color(Color::Placeholder))
                    .child(meta)
            }))
            .when(
                self.reserve_end && self.end.is_empty() && self.end_on_hover.is_empty(),
                |row| row.child(div().flex_none().w(ControlSize::Small.height())),
            )
            .when(!self.end.is_empty(), |row| {
                row.child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(BUTTON_GAP)
                        .children(self.end),
                )
            })
            .when(!self.end_on_hover.is_empty(), |row| {
                let actions = div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(BUTTON_GAP)
                    .opacity(0.)
                    .group_hover(group, |style| style.opacity(1.));
                // A nested row's actions float over its end, on the fill
                // the row has while they show (hover and selected look
                // alike), so its title keeps the room until then. A top
                // row's keep their place, so its count stays put.
                let actions = if self.nested && two_lines {
                    // Level with the label, on the first line.
                    actions
                        .absolute()
                        .top(TWO_LINE_Y - BUTTON_GAP)
                        .h(ControlSize::Chip.height())
                        .right_0()
                        .pl_1()
                        .pr(ROW_RIGHT)
                        .bg(hover)
                } else if self.nested {
                    actions
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right_0()
                        .pl_1()
                        .pr(ROW_RIGHT)
                        .bg(hover)
                } else {
                    actions
                };
                row.child(actions.children(self.end_on_hover))
            })
            .when_some(self.on_click.filter(|_| !editing), |row, handler| {
                row.cursor_pointer().on_click(handler)
            })
            .tagged(self.tag);
        match self.context_menu {
            // The wrapper gets an id of its own so each row keeps its own
            // menu open across renders.
            Some(menu) => row
                .id(menu_id)
                .context_menu(move |popup, window, cx| menu(popup, window, cx))
                .into_any_element(),
            None => row.into_any_element(),
        }
    }
}

/// A button's tooltip: what it says, and the action whose key it shows, if
/// any, with the key context it is bound in.
struct ButtonTooltip {
    text: SharedString,
    key: Option<(Rc<dyn Action>, &'static str)>,
}

/// A ghost square button with an icon, named by its [`Tag`] (whose label is
/// what assistive technology announces): the icon in [`Color::Secondary`]
/// on nothing, filled and brighter under the pointer. A button that shows
/// or hides a panel ([`IconButton::toggle_state`]) has its icon in the
/// accent while the panel is shown, with nothing behind it, as Zed's dock
/// buttons do; a disabled one is dim and takes no clicks. It may have a tooltip naming what it does and its key,
/// be reached with Tab ([`IconButton::tab_stop`]), and be hidden until its
/// row is pointed at ([`IconButton::reveal_in`]).
#[derive(IntoElement)]
pub struct IconButton {
    tag: Tag,
    icon: Icon,
    icon_size: IconSize,
    size: ControlSize,
    toggled: bool,
    disabled: bool,
    badge: Option<SharedString>,
    tooltip: Option<ButtonTooltip>,
    tab_stop: bool,
    reveal_in: Option<SharedString>,
    on_click: Option<ClickHandler>,
}

impl IconButton {
    pub fn new(tag: Tag, icon: impl Into<Icon>) -> Self {
        Self {
            tag,
            icon: icon.into(),
            icon_size: IconSize::Small,
            size: ControlSize::Small,
            toggled: false,
            disabled: false,
            badge: None,
            tooltip: None,
            tab_stop: false,
            reveal_in: None,
            on_click: None,
        }
    }

    /// Tab reaches it, and Enter or Space clicks it; its edge is in the
    /// accent while it has focus from the keyboard.
    pub fn tab_stop(mut self) -> Self {
        self.tab_stop = true;
        self
    }

    /// Hidden until the pointer is over the hover group `group` (its row's,
    /// [`ListRow::hover_group`]) or it has focus from the keyboard; on the
    /// row's own fill, so it can float over the row's text.
    pub fn reveal_in(mut self, group: SharedString) -> Self {
        self.reveal_in = Some(group);
        self
    }

    /// A count after the icon, small and in the accent (how many
    /// subagents run): the button widens to hold it, as the canvas's
    /// status bar draws it.
    pub fn badge(mut self, badge: Option<impl Into<SharedString>>) -> Self {
        self.badge = badge.map(Into::into);
        self
    }

    /// A tooltip under the pointer saying `text`, with the key bound to
    /// `action` in the key context `context`, as Zed's buttons show theirs.
    pub fn tooltip_with_action(
        mut self,
        text: impl Into<SharedString>,
        action: &dyn Action,
        context: &'static str,
    ) -> Self {
        self.tooltip = Some(ButtonTooltip {
            text: text.into(),
            key: Some((action.boxed_clone().into(), context)),
        });
        self
    }

    /// A tooltip under the pointer saying `text`.
    pub fn tooltip(mut self, text: impl Into<SharedString>) -> Self {
        self.tooltip = Some(ButtonTooltip {
            text: text.into(),
            key: None,
        });
        self
    }

    /// How big the icon is: [`IconSize::Small`] (14) unless told, as Zed's
    /// chrome has them; a row's hover actions are [`IconSize::XSmall`].
    pub fn icon_size(mut self, size: IconSize) -> Self {
        self.icon_size = size;
        self
    }

    /// How big a square: [`ControlSize::Small`] (24) unless told.
    pub fn control_size(mut self, size: ControlSize) -> Self {
        self.size = size;
        self
    }

    /// Whether what it toggles is shown; its icon is in the accent while it
    /// is.
    pub fn toggle_state(mut self, toggled: bool) -> Self {
        self.toggled = toggled;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// What a click does. The click goes no further: a row the button sits
    /// in does not see it.
    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for IconButton {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = cx.colors();
        let toggled = self.toggled && !self.disabled;
        let color = if self.disabled {
            colors.color(Color::Disabled)
        } else if toggled {
            colors.accent
        } else {
            colors.color(Color::Secondary)
        };
        // One that is on keeps its colour under the pointer.
        let pointed = if toggled { colors.accent } else { colors.text };
        let fill = colors.ghost_element_hover;
        let handler = self.on_click;
        let disabled = self.disabled;
        let button = div().id(ElementId::Name(self.tag.selector.clone()));
        let button = match self.badge {
            None => icon_square(button, self.size, self.icon, self.icon_size),
            Some(badge) => button
                .flex_none()
                .h(self.size.height())
                .px(BADGE_X)
                .flex()
                .items_center()
                .gap_1()
                .rounded(Radius::Control.px())
                .child(self.icon.size(self.icon_size.px()))
                .child(
                    div()
                        .typography(TextSize::Hint, cx)
                        .text_color(colors.tone(Tone::Accent))
                        .child(badge),
                ),
        };
        let (row_fill, focused) = (colors.ghost_element_hover, colors.accent);
        button
            .text_color(color)
            .when_some(self.reveal_in, |button, group| {
                button
                    .bg(row_fill)
                    .opacity(0.)
                    .group_hover(group, |style| style.opacity(1.))
            })
            .when(self.tab_stop, |button| {
                button
                    .tab_index(0)
                    .focus_visible(move |style| style.opacity(1.).border_1().border_color(focused))
            })
            // Nor does a row it sits in see a click on it while it is dim.
            .when(disabled, |button| {
                button.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            })
            .when(!disabled, |button| {
                button
                    .cursor_pointer()
                    .hover(move |style| style.bg(fill).text_color(pointed))
                    .on_click(button_click(handler))
            })
            .when_some(self.tooltip, |button, tooltip| {
                button.tooltip(move |window, cx| {
                    let key = tooltip
                        .key
                        .as_ref()
                        .and_then(|(action, context)| bound_key(action.as_ref(), context, window));
                    Tooltip::new(tooltip.text.clone())
                        .key_binding(key.map(Kbd::label))
                        .build(window, cx)
                })
            })
            .tagged(self.tag)
    }
}

/// The composer's send button, [`ControlSize::Send`] square and grey: a
/// surface0 fill and a dim arrow while there is nothing to send, surface1
/// and an arrow in the text colour once there is. It
/// sends either way, as Enter does: whether a message will do is the
/// daemon's to judge.
#[derive(IntoElement)]
pub struct SendButton {
    tag: Tag,
    icon: Icon,
    ready: bool,
    on_click: Option<ClickHandler>,
}

impl SendButton {
    pub fn new(tag: Tag, icon: impl Into<Icon>) -> Self {
        Self {
            tag,
            icon: icon.into(),
            ready: false,
            on_click: None,
        }
    }

    /// Whether there is something to send: only how it looks.
    pub fn ready(mut self, ready: bool) -> Self {
        self.ready = ready;
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for SendButton {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = cx.colors();
        let (fill, arrow) = if self.ready {
            (colors.element_track, colors.text)
        } else {
            (colors.element_filled, colors.color(Color::Placeholder))
        };
        let handler = self.on_click;
        div()
            .id(ElementId::Name(self.tag.selector.clone()))
            .flex_none()
            .size(ControlSize::Send.height())
            .flex()
            .items_center()
            .justify_center()
            .rounded(Radius::Block.px())
            .bg(fill)
            .text_color(arrow)
            .cursor_pointer()
            .on_click(button_click(handler))
            .child(self.icon.size(IconSize::Small.px()))
            .tagged(self.tag)
    }
}

/// What takes the composer's send button's place while its thread runs a
/// turn, as the design's working conversation has it: a filled button
/// ([`ControlSize::Send`] tall) with a small square and "Stop", in the
/// error tone on its tint, and a tooltip naming it with the key bound to its
/// action.
#[derive(IntoElement)]
pub struct StopButton {
    tag: Tag,
    tooltip: Option<ButtonTooltip>,
    on_click: Option<ClickHandler>,
}

/// The square on the Stop button, and its corners.
const STOP_SQUARE: Pixels = px(8.);
const STOP_SQUARE_RADIUS: Pixels = px(2.);

impl StopButton {
    /// A button labelled with `tag`'s label.
    pub fn new(tag: Tag) -> Self {
        Self {
            tag,
            tooltip: None,
            on_click: None,
        }
    }

    /// A tooltip saying `text`, with the key bound to `action` in the key
    /// context `context` ("Stop · Ctrl .").
    pub fn tooltip_with_action(
        mut self,
        text: impl Into<SharedString>,
        action: &dyn Action,
        context: &'static str,
    ) -> Self {
        self.tooltip = Some(ButtonTooltip {
            text: text.into(),
            key: Some((action.boxed_clone().into(), context)),
        });
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for StopButton {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = cx.colors();
        let handler = self.on_click;
        let label = self.tag.label.clone();
        div()
            .id(ElementId::Name(self.tag.selector.clone()))
            .flex_none()
            .h(ControlSize::Send.height())
            .px_2p5()
            .flex()
            .items_center()
            .gap_1p5()
            .rounded(Radius::Block.px())
            .bg(colors.error_background)
            .text_color(colors.tone(Tone::Error))
            .typography(TextSize::Meta, cx)
            .cursor_pointer()
            .on_click(button_click(handler))
            .child(
                div()
                    .flex_none()
                    .size(STOP_SQUARE)
                    .rounded(STOP_SQUARE_RADIUS)
                    .bg(colors.tone(Tone::Error)),
            )
            .child(label)
            .when_some(self.tooltip, |button, tooltip| {
                button.tooltip(move |window, cx| {
                    let key = tooltip
                        .key
                        .as_ref()
                        .and_then(|(action, context)| bound_key(action.as_ref(), context, window));
                    Tooltip::new(tooltip.text.clone())
                        .key_binding(key.map(Kbd::label))
                        .build(window, cx)
                })
            })
            .tagged(self.tag)
    }
}

/// A block that says what is wrong, set into a pane with a 1px edge: a dot
/// in the state's tone, a headline and, under it, what it means. Its
/// [`Tag`] names it (the status line).
#[derive(IntoElement)]
pub struct Notice {
    tag: Tag,
    tone: Tone,
    title: SharedString,
    detail: SharedString,
    action: Option<AnyElement>,
}

impl Notice {
    pub fn new(
        tag: Tag,
        tone: Tone,
        title: impl Into<SharedString>,
        detail: impl Into<SharedString>,
    ) -> Self {
        Self {
            tag,
            tone,
            title: title.into(),
            detail: detail.into(),
            action: None,
        }
    }

    /// The button at its end that does something about it.
    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.action = Some(action.into_any_element());
        self
    }
}

impl RenderOnce for Notice {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = cx.colors();
        let detail = (!self.detail.is_empty()).then(|| {
            div()
                .typography(TextSize::Meta, cx)
                .text_color(colors.color(Color::Muted))
                .child(self.detail)
        });
        div()
            .flex_none()
            .px_3()
            .py_2p5()
            .flex()
            .items_center()
            .gap(NOTICE_GAP)
            .rounded(Radius::Block.px())
            .border_1()
            .border_color(colors.border_variant)
            .child(Dot::new(self.tone))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().child(self.title))
                    .children(detail),
            )
            .children(self.action)
            .tagged(self.tag)
    }
}

/// An empty panel, as Zed draws one: a muted line, centred, that says what
/// will appear there or what to do, then the actions that do it, in a
/// column [`EmptyState::width`] wide.
#[derive(IntoElement)]
pub struct EmptyState {
    message: SharedString,
    size: TextSize,
    width: Option<Pixels>,
    actions: Vec<AnyElement>,
}

impl EmptyState {
    pub fn new(message: impl Into<SharedString>) -> Self {
        Self {
            message: message.into(),
            size: TextSize::Ui,
            width: None,
            actions: Vec::new(),
        }
    }

    /// The message's size: [`TextSize::Ui`] unless told (a sidebar's is
    /// [`TextSize::Meta`], as Zed's are small).
    pub fn size(mut self, size: TextSize) -> Self {
        self.size = size;
        self
    }

    /// How wide the column is (Zed's sidebars use 192); as wide as the
    /// message otherwise.
    pub fn width(mut self, width: Pixels) -> Self {
        self.width = Some(width);
        self
    }

    /// A next step, under the message, as wide as the column.
    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.actions.push(action.into_any_element());
        self
    }
}

impl RenderOnce for EmptyState {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = cx.colors();
        let has_actions = !self.actions.is_empty();
        div()
            .flex_1()
            .min_h_0()
            .p_4()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .child(
                div()
                    .when_some(self.width, |column, width| column.w(width))
                    .max_w_full()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_center()
                            .when(has_actions, |message| message.mb_2())
                            .typography(self.size, cx)
                            .text_color(colors.color(Color::Muted))
                            .child(self.message),
                    )
                    .children(self.actions),
            )
    }
}

/// A row that says a list part is empty, as Zed's threads sidebar puts
/// "No threads yet" under a project: a faint ring in the marker column and
/// the line in the placeholder colour. It takes no clicks.
#[derive(IntoElement)]
pub struct PlaceholderRow {
    tag: Tag,
}

impl PlaceholderRow {
    /// A row that says `tag`'s label.
    pub fn new(tag: Tag) -> Self {
        Self { tag }
    }
}

impl RenderOnce for PlaceholderRow {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = cx.colors();
        let placeholder = colors.color(Color::Placeholder);
        div()
            .id(ElementId::Name(self.tag.selector.clone()))
            .flex_none()
            .w_full()
            .h(RowHeight::Row.height())
            .pl(ROW_LEFT)
            .pr(NESTED_RIGHT)
            .flex()
            .items_center()
            .gap(ROW_GAP)
            .child(
                div()
                    .flex_none()
                    .w(MARKER_WIDTH)
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .size(PLACEHOLDER_RING)
                            .rounded(Radius::Full.px())
                            .border_1()
                            .border_color(colors.border_strong),
                    ),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .typography(TextSize::Meta, cx)
                    .text_color(placeholder)
                    .child(self.tag.label.clone()),
            )
            .tagged(self.tag)
    }
}

/// The faint ring a [`PlaceholderRow`] leads with.
const PLACEHOLDER_RING: Pixels = px(10.);

/// A button with a label, a leading icon and the keys that do the same:
/// filled in neutral surface0 (colour is kept for state), or, with
/// [`ActionButton::subtle`], Zed's default: nothing behind it until the
/// pointer is over it. [`ActionButton::full_width`] stretches it across
/// its parent. [`ActionButton::code`] adds words in code type after the
/// label, and [`ActionButton::tooltip`] a tooltip.
#[derive(IntoElement)]
pub struct ActionButton {
    tag: Tag,
    subtle: bool,
    icon: Option<Icon>,
    text: Option<SharedString>,
    code: Option<SharedString>,
    tooltip: Option<SharedString>,
    keys: Option<SharedString>,
    size: ControlSize,
    full_width: bool,
    disabled: bool,
    on_click: Option<ClickHandler>,
}

impl ActionButton {
    /// A button labelled with `tag`'s label.
    pub fn new(tag: Tag) -> Self {
        Self {
            tag,
            subtle: false,
            icon: None,
            text: None,
            code: None,
            tooltip: None,
            keys: None,
            size: ControlSize::Control,
            full_width: false,
            disabled: false,
            on_click: None,
        }
    }

    /// Its label dimmed, as a disabled [`IconButton`]'s icon is, taking no
    /// clicks.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Nothing behind it until the pointer is over it.
    pub fn subtle(mut self) -> Self {
        self.subtle = true;
        self
    }

    pub fn icon(mut self, icon: impl Into<Icon>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// What it shows in place of its tag's label, when the label (for
    /// assistive technology) says more than these words and
    /// [`ActionButton::code`] together.
    pub fn text(mut self, text: impl Into<SharedString>) -> Self {
        self.text = Some(text.into());
        self
    }

    /// Words in code type after the label (a command it names).
    pub fn code(mut self, code: impl Into<SharedString>) -> Self {
        self.code = Some(code.into());
        self
    }

    /// What it does, shown while the pointer rests on it.
    pub fn tooltip(mut self, tooltip: impl Into<SharedString>) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }

    /// The keys that do the same, as a [`KeyCap`] after the label.
    pub fn keys(mut self, keys: impl Into<SharedString>) -> Self {
        self.keys = Some(keys.into());
        self
    }

    pub fn control_size(mut self, size: ControlSize) -> Self {
        self.size = size;
        self
    }

    pub fn full_width(mut self) -> Self {
        self.full_width = true;
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for ActionButton {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = cx.colors();
        let (fill, hover, text) = if self.subtle {
            (None, colors.ghost_element_hover, colors.text)
        } else {
            (
                Some(colors.element_filled),
                colors.element_track,
                colors.text_strong,
            )
        };
        let handler = self.on_click.filter(|_| !self.disabled);
        let disabled = self.disabled;
        div()
            .id(ElementId::Name(self.tag.selector.clone()))
            .flex_none()
            .h(self.size.height())
            // Otherwise as wide as its label, wherever its parent would
            // stretch it.
            .when(!self.full_width, |button| button.self_center())
            .px_2p5()
            .flex()
            .items_center()
            .justify_center()
            .gap_1p5()
            .rounded(Radius::Control.px())
            .when_some(fill, |button, fill| button.bg(fill))
            .text_color(text)
            .typography(TextSize::Meta, cx)
            .when(disabled, |button| {
                button.text_color(colors.color(Color::Disabled))
            })
            .when(!disabled, |button| {
                button.cursor_pointer().hover(move |style| style.bg(hover))
            })
            .on_click(move |event, window, cx| {
                if let Some(handler) = &handler {
                    handler(event, window, cx);
                }
            })
            .children(self.icon.map(|icon| icon.size(IconSize::XSmall.px())))
            .child(self.text.unwrap_or_else(|| self.tag.label.clone()))
            .children(self.code.map(|code| {
                div()
                    .min_w_0()
                    .max_w(px(200.))
                    .truncate()
                    .typography(TextSize::CodeSmall, cx)
                    .child(code)
            }))
            .children(self.keys.map(KeyCap::new))
            .when_some(self.tooltip, |button, tooltip| {
                button.tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            })
            .tagged(self.tag)
    }
}

/// Zed's checkbox (`ui::Checkbox`, filled): a 16px box with a 1px
/// edge in a 20px square that takes the click, a check when checked and a
/// dash when partly. A click on it does not reach the row under it.
#[derive(IntoElement)]
pub struct Checkbox {
    tag: Tag,
    state: CheckState,
    disabled: bool,
    filled: bool,
    on_click: Option<ClickHandler>,
}

/// The square a [`Checkbox`] takes, and its box.
const CHECKBOX_AREA: Pixels = px(20.);
const CHECKBOX_BOX: Pixels = px(16.);
/// A filled one's box, and its corners and mark, as the canvas draws the
/// mark of a viewed file.
const CHECKBOX_FILLED: Pixels = px(14.);
const CHECK_ICON: &str = "icons/check.svg";
const DASH_ICON: &str = "icons/minus.svg";

impl Checkbox {
    pub fn new(tag: Tag, state: CheckState) -> Self {
        Self {
            tag,
            state,
            disabled: false,
            filled: false,
            on_click: None,
        }
    }

    /// Dimmed, taking no clicks.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Smaller, and filled in the accent while it is checked, for a mark
    /// rather than a choice: a viewed file's.
    pub fn filled(mut self) -> Self {
        self.filled = true;
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for Checkbox {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = cx.colors();
        let disabled = self.disabled;
        let mark = match self.state {
            CheckState::Checked => Some(CHECK_ICON),
            CheckState::Indeterminate => Some(DASH_ICON),
            CheckState::Unchecked => None,
        };
        let handler = self.on_click.filter(|_| !disabled);
        let filled = self.filled;
        let marked = filled && mark.is_some();
        div()
            .id(ElementId::Name(self.tag.selector.clone()))
            .flex_none()
            .size(CHECKBOX_AREA)
            .flex()
            .items_center()
            .justify_center()
            .when(!disabled, |area| area.cursor_pointer())
            .on_click(move |event, window, cx| {
                cx.stop_propagation();
                if let Some(handler) = &handler {
                    handler(event, window, cx);
                }
            })
            .child(
                div()
                    .size(if filled {
                        CHECKBOX_FILLED
                    } else {
                        CHECKBOX_BOX
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(if filled { 3. } else { 2. }))
                    .border_1()
                    .border_color(if marked {
                        colors.accent
                    } else if disabled {
                        colors.border_variant
                    } else {
                        colors.border_strong
                    })
                    .bg(if marked {
                        colors.accent
                    } else {
                        colors.element_background
                    })
                    .text_color(if marked {
                        colors.window_background
                    } else if disabled {
                        colors.color(Color::Disabled)
                    } else {
                        colors.text
                    })
                    .children(mark.map(|path| {
                        let size = if filled {
                            IconSize::XSmall
                        } else {
                            IconSize::Small
                        };
                        Icon::empty().path(path).size(size.px())
                    })),
            )
            .tagged(self.tag)
    }
}

/// Zed's split button, as its git panel draws Push and Commit: one filled,
/// outlined 20px shape whose start (Zed's `ButtonSize::Compact`) runs the
/// main step (counts with their arrows, or an icon, then a 12px label)
/// and whose end, a [`MenuTrigger`] with [`TriggerFace::SplitEnd`], opens
/// the other steps. Its [`Tag`] names the start.
#[derive(IntoElement)]
pub struct SplitButton {
    tag: Tag,
    icon: Option<Icon>,
    counts: Vec<(Icon, SharedString)>,
    tooltip: Option<SharedString>,
    disabled: bool,
    fill: Option<Tone>,
    on_click: Option<ClickHandler>,
    menu: Option<AnyElement>,
}

/// A [`SplitButton`]'s height inside its outline, and its end's width:
/// Zed's compact button and its chevron trigger.
const SPLIT_HEIGHT: Pixels = px(18.);
const SPLIT_END_WIDTH: Pixels = px(20.);
/// A filled split button's end's width, and how it dims while disabled, as
/// the canvas draws the merge button.
const FILLED_END_WIDTH: Pixels = px(24.);
const FILLED_DISABLED: f32 = 0.45;

impl SplitButton {
    /// A button labelled with `tag`'s label, whose end is `menu`.
    pub fn new(tag: Tag, menu: impl IntoElement) -> Self {
        Self {
            menu: Some(menu.into_any_element()),
            ..Self::alone(tag)
        }
    }

    /// The same with no other steps, so no end.
    pub fn alone(tag: Tag) -> Self {
        Self {
            tag,
            icon: None,
            counts: Vec::new(),
            tooltip: None,
            disabled: false,
            fill: None,
            on_click: None,
            menu: None,
        }
    }

    pub fn icon(mut self, icon: impl Into<Icon>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    pub fn tooltip(mut self, tooltip: impl Into<SharedString>) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }

    /// Counts before the label, each after its arrow ("↑2"), as Zed's
    /// remote button shows commits ahead and behind.
    pub fn counts(mut self, counts: Vec<(Icon, SharedString)>) -> Self {
        self.counts = counts;
        self
    }

    /// Filled in `tone` and [`ControlSize::Control`] tall, as a panel's
    /// one main step (the merge button) is; its menu's face is
    /// [`TriggerFace::FilledEnd`].
    pub fn fill(mut self, tone: Tone) -> Self {
        self.fill = Some(tone);
        self
    }

    /// Its start dimmed, taking no clicks; the menu still opens.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for SplitButton {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = cx.colors();
        let disabled = self.disabled;
        let handler = self.on_click.filter(|_| !disabled);
        let fill = self.fill.map(|tone| colors.tone(tone));
        let hover = match fill {
            Some(_) => colors.window_background.opacity(0.12),
            None => colors.element_track,
        };
        let counts = self.counts.into_iter().map(|(icon, count)| {
            div()
                .flex()
                .items_center()
                .child(icon.size(IconSize::XSmall.px()))
                .child(div().typography(TextSize::Hint, cx).child(count))
        });
        let start = div()
            .id(ElementId::Name(self.tag.selector.clone()))
            .map(|start| match fill {
                Some(_) => start.h(ControlSize::Control.height()).px_2p5(),
                None => start.h(SPLIT_HEIGHT).px_1(),
            })
            .flex()
            .items_center()
            .gap_1()
            .rounded_l(Radius::Control.px())
            .when(self.menu.is_none(), |start| {
                start.rounded_r(Radius::Control.px())
            })
            .when(disabled && fill.is_none(), |start| {
                start.text_color(colors.color(Color::Disabled))
            })
            .when(!disabled, |start| {
                start.cursor_pointer().hover(move |style| style.bg(hover))
            })
            .on_click(move |event, window, cx| {
                if let Some(handler) = &handler {
                    handler(event, window, cx);
                }
            })
            .children(counts)
            .children(self.icon.map(|icon| icon.size(IconSize::XSmall.px())))
            .child(div().mr_0p5().child(self.tag.label.clone()))
            .when_some(self.tooltip, |start, tooltip| {
                start.tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            })
            .tagged(self.tag);
        div()
            .flex_none()
            .flex()
            .items_center()
            .rounded(Radius::Control.px())
            .map(|button| match fill {
                Some(fill) => button
                    .bg(fill)
                    .text_color(colors.window_background)
                    .when(disabled, |button| button.opacity(FILLED_DISABLED)),
                // Zed's filled split button: a raised fill in a 1px outline.
                None => button
                    .border_1()
                    .border_color(colors.border)
                    .bg(colors.element_hover)
                    .text_color(colors.text),
            })
            .typography(TextSize::Meta, cx)
            .child(start)
            .children(self.menu)
    }
}

/// A pane's tabs, as the canvas's panel tabs: equal widths across the
/// pane, [`BarHeight::Header`] tall; the open one takes the pane's
/// background and joins it, the others sit on
/// `tab_inactive_background` over a 1px edge. Each [`Tag`] names its tab.
#[derive(IntoElement, Default)]
pub struct PanelTabs {
    tabs: Vec<(Tag, bool, Option<SharedString>, ClickHandler)>,
    end: Vec<AnyElement>,
}

impl PanelTabs {
    pub fn new() -> Self {
        Self::default()
    }

    /// A tab labelled with `tag`'s label, open or not, and what choosing
    /// it does.
    pub fn tab(
        mut self,
        tag: Tag,
        open: bool,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.tabs.push((tag, open, None, Box::new(on_click)));
        self
    }

    /// A count after the last tab's label, muted, as the canvas's
    /// "Changes (4)".
    pub fn count(mut self, count: Option<impl Into<SharedString>>) -> Self {
        if let Some(tab) = self.tabs.last_mut() {
            tab.2 = count.map(Into::into);
        }
        self
    }

    /// Something after the tabs, usually an [`IconButton`].
    pub fn end(mut self, element: impl IntoElement) -> Self {
        self.end.push(element.into_any_element());
        self
    }
}

impl RenderOnce for PanelTabs {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = cx.colors();
        let (hover, text) = (colors.ghost_element_hover, colors.text);
        // With buttons after them, every tab has an edge on its right.
        let last = if self.end.is_empty() {
            self.tabs.len().saturating_sub(1)
        } else {
            self.tabs.len()
        };
        let end = (!self.end.is_empty()).then(|| {
            div()
                .flex_none()
                .h_full()
                .px(PANE_FOOTER_X)
                .flex()
                .items_center()
                .gap(BUTTON_GAP)
                .bg(colors.tab_inactive_background)
                .border_b_1()
                .border_color(colors.border)
                .children(self.end)
        });
        let tabs =
            self.tabs
                .into_iter()
                .enumerate()
                .map(|(index, (tag, open, count, on_click))| {
                    div()
                        .id(ElementId::Name(tag.selector.clone()))
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .border_color(colors.border)
                        .when(index < last, |tab| tab.border_r_1())
                        .map(|tab| {
                            if open {
                                tab.bg(colors.background).text_color(colors.text)
                            } else {
                                tab.bg(colors.tab_inactive_background)
                                    .border_b_1()
                                    .text_color(colors.color(Color::Muted))
                                    .cursor_pointer()
                                    .hover(move |style| style.bg(hover).text_color(text))
                                    .on_click(on_click)
                            }
                        })
                        .gap_1()
                        .child(div().truncate().child(tag.label.clone()))
                        .children(count.map(|count| {
                            div()
                                .flex_none()
                                .text_color(colors.color(Color::Muted))
                                .child(count)
                        }))
                        .tagged(tag)
                        // The tag's wrapper is what the bar lays out: it shares
                        // the width.
                        .flex_1()
                        .min_w_0()
                        .h_full()
                });
        div()
            .flex_none()
            .w_full()
            .h(BarHeight::Header.height())
            .flex()
            .children(tabs)
            .children(end)
    }
}

/// A small round dot in a state's tone: "needs you", or what a notice is
/// about.
#[derive(IntoElement)]
pub struct Dot {
    tone: Tone,
}

impl Dot {
    pub fn new(tone: Tone) -> Self {
        Self { tone }
    }
}

impl RenderOnce for Dot {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        div()
            .flex_none()
            .size(DOT)
            .rounded(Radius::Full.px())
            .bg(cx.colors().tone(self.tone))
    }
}

/// An agent's mark, in the agent's own colour, [`IconSize::Small`]: what
/// a thread's row leads with. Each agent keeps its mark (in
/// `assets/brand`); Claude Code's is the spark the design canvas draws.
#[derive(IntoElement)]
pub struct AgentMark {
    agent: AgentKind,
    size: IconSize,
}

impl AgentMark {
    pub fn new(agent: AgentKind) -> Self {
        Self {
            agent,
            size: IconSize::Small,
        }
    }

    /// How big it is: [`IconSize::Small`] (14) unless told.
    pub fn size(mut self, size: IconSize) -> Self {
        self.size = size;
        self
    }
}

impl RenderOnce for AgentMark {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let path = match self.agent {
            AgentKind::ClaudeCode => "brand/agent-claude-code.svg",
        };
        svg()
            .flex_none()
            .path(path)
            .size(self.size.px())
            .text_color(cx.colors().color(Color::Tone(Tone::Agent(self.agent))))
    }
}

/// The avatar's diameter: Zed's `Avatar` default (`rems(1.)`).
const AVATAR: Pixels = px(16.);

/// The widest a [`TriggerFace::Picker`]'s text gets (a long branch) before
/// it is cut.
const PICKER_TEXT_MAX_WIDTH: Pixels = px(240.);

/// The icon before a [`TriggerFace::Picker`]'s text.
#[derive(IntoElement)]
struct PickerIcon {
    path: &'static str,
}

impl RenderOnce for PickerIcon {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        Icon::empty()
            .path(self.path)
            .size(IconSize::XSmall.px())
            .text_color(cx.colors().color(Color::Muted))
    }
}

/// What a [`MenuTrigger`] shows.
pub enum TriggerFace {
    /// Its tag's label, as a title-bar menu's name: a 22px subtle button
    /// with a 12px label, as Zed's are.
    Label,
    /// An icon on a ghost square, as [`IconButton`] has it. Boxed: an
    /// [`Icon`] carries a whole style, far bigger than the other faces.
    Icon(Box<Icon>),
    /// An avatar with a person's initial, on a round ghost button.
    Avatar(SharedString),
    /// Its tag's label and a chevron, as the composer's pickers have it:
    /// a 26px subtle button with a 12px label (the wait notice's
    /// "Auto-resume").
    Picker,
    /// A chevron, as the end of a [`SplitButton`]: 20px wide, as tall as
    /// the button, after a line in the border colour (Zed's chevron
    /// trigger and divider).
    SplitEnd,
    /// The same on a filled split button ([`SplitButton::fill`]): 24px
    /// wide, in the button's own dark text.
    FilledEnd,
}

/// A button that opens a menu (gpui-component's [`DropdownMenu`], which
/// opens it and marks the trigger selected while it is open): filled under
/// the pointer and while its menu is open. It shows a [`TriggerFace`]: a
/// title-bar menu's name, an icon (the right pane's "More") or the
/// account's avatar. Its [`Tag`] names it.
#[derive(IntoElement)]
pub struct MenuTrigger {
    base: Stateful<Div>,
    tag: Tag,
    face: TriggerFace,
    /// What a [`TriggerFace::Picker`] shows in place of its tag's label,
    /// which then names it in full.
    text: Option<SharedString>,
    /// What a [`TriggerFace::Picker`] shows after its text, dimmer.
    note: Option<SharedString>,
    /// Its text is in this tone: the choice warns.
    tone: Option<Tone>,
    /// What a [`TriggerFace::Picker`] shows before its text.
    leading: Option<AnyElement>,
    /// A small dot over its corner: its menu has something new.
    dot: bool,
    selected: bool,
}

impl MenuTrigger {
    pub fn new(tag: Tag, face: TriggerFace) -> Self {
        Self {
            base: div().id(ElementId::Name(tag.selector.clone())),
            tag,
            face,
            text: None,
            note: None,
            tone: None,
            leading: None,
            dot: false,
            selected: false,
        }
    }

    /// Show a dot in the accent colour over its corner, whatever its face,
    /// as Zed's user menu has one while an update is ready.
    pub fn dot(mut self, dot: bool) -> Self {
        self.dot = dot;
        self
    }

    /// Show `text` on a [`TriggerFace::Picker`] in place of its tag's
    /// label, which then says in full what it is ("Model: Opus").
    pub fn text(mut self, text: impl Into<SharedString>) -> Self {
        self.text = Some(text.into());
        self
    }

    /// Show `note` after a [`TriggerFace::Picker`]'s text, dimmer.
    pub fn note(mut self, note: Option<impl Into<SharedString>>) -> Self {
        self.note = note.map(Into::into);
        self
    }

    /// Show a [`TriggerFace::Picker`]'s text in `tone`.
    pub fn tone(mut self, tone: Option<Tone>) -> Self {
        self.tone = tone;
        self
    }

    /// Show the icon at `path` before a [`TriggerFace::Picker`]'s text.
    pub fn icon(self, path: &'static str) -> Self {
        self.leading(PickerIcon { path })
    }

    /// Show `leading` (an agent's mark) before a
    /// [`TriggerFace::Picker`]'s text.
    pub fn leading(mut self, leading: impl IntoElement) -> Self {
        self.leading = Some(leading.into_any_element());
        self
    }
}

impl Selectable for MenuTrigger {
    fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    fn is_selected(&self) -> bool {
        self.selected
    }
}

impl Styled for MenuTrigger {
    fn style(&mut self) -> &mut gpui::StyleRefinement {
        self.base.style()
    }
}

impl InteractiveElement for MenuTrigger {
    fn interactivity(&mut self) -> &mut gpui::Interactivity {
        self.base.interactivity()
    }
}

/// So a title-bar menu can open as the pointer moves onto it.
impl StatefulInteractiveElement for MenuTrigger {}

impl DropdownMenu for MenuTrigger {}

impl RenderOnce for MenuTrigger {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = cx.colors();
        // A split button's end sits on a fill, so it takes the filled
        // button's hover; every other face is a ghost.
        let hover = match self.face {
            TriggerFace::SplitEnd => colors.element_track,
            TriggerFace::FilledEnd => colors.window_background.opacity(0.12),
            _ => colors.ghost_element_hover,
        };
        let filled = matches!(self.face, TriggerFace::FilledEnd);
        let text = if filled {
            colors.window_background
        } else {
            colors.text
        };
        let open = if filled {
            hover
        } else {
            colors.element_selected
        };
        let button = self
            .base
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(move |style| style.bg(hover).text_color(text))
            .when(self.selected, |button| button.bg(open).text_color(text));
        let button = match self.face {
            TriggerFace::Label => button
                .h(ControlSize::Chip.height())
                .px(MENU_LABEL_X)
                .rounded(Radius::Control.px())
                .typography(TextSize::Meta, cx)
                .text_color(text)
                .child(self.tag.label.clone()),
            TriggerFace::Picker => button
                .h(ControlSize::Small.height())
                .px_1p5()
                .gap_1p5()
                .rounded(Radius::Control.px())
                .typography(TextSize::Meta, cx)
                .text_color(colors.color(Color::Secondary))
                .children(self.leading)
                .child(
                    div()
                        .max_w(PICKER_TEXT_MAX_WIDTH)
                        .truncate()
                        .when_some(self.tone, |text, tone| text.text_color(colors.tone(tone)))
                        .child(self.text.unwrap_or_else(|| self.tag.label.clone())),
                )
                .children(self.note.map(|note| {
                    div()
                        .flex_none()
                        .text_color(colors.color(Color::Muted))
                        .child(note)
                }))
                .child(
                    Icon::empty()
                        .path(PICKER_CHEVRON_ICON)
                        .size(IconSize::XSmall.px())
                        .text_color(colors.color(Color::Muted)),
                ),
            TriggerFace::SplitEnd => button
                .w(SPLIT_END_WIDTH)
                // Its tag's wrapper gives it no height to fill.
                .h(SPLIT_HEIGHT)
                .border_l_1()
                .border_color(colors.border)
                .rounded_r(Radius::Control.px())
                .text_color(colors.text)
                .child(
                    Icon::empty()
                        .path(PICKER_CHEVRON_ICON)
                        .size(IconSize::XSmall.px()),
                ),
            TriggerFace::FilledEnd => button
                .w(FILLED_END_WIDTH)
                .h(ControlSize::Control.height())
                .border_l_1()
                .border_color(text.opacity(0.33))
                .rounded_r(Radius::Control.px())
                .child(
                    Icon::empty()
                        .path(PICKER_CHEVRON_ICON)
                        .size(IconSize::XSmall.px()),
                ),
            TriggerFace::Icon(icon) => {
                icon_square(button, ControlSize::Small, *icon, IconSize::Small)
                    .text_color(colors.color(Color::Secondary))
            }
            TriggerFace::Avatar(initial) => button
                .size(ControlSize::Chip.height())
                .rounded(Radius::Full.px())
                .child(
                    div()
                        .flex_none()
                        .size(AVATAR)
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(colors.avatar_background)
                        .text_color(colors.text)
                        .typography(TextSize::Hint, cx)
                        .font_weight(HEADING_WEIGHT)
                        .child(initial),
                ),
        };
        let dot = self.dot.then(|| {
            div()
                .absolute()
                .top(px(1.))
                .right(px(1.))
                // Set off from the face it overlaps.
                .p(px(1.5))
                .rounded_full()
                .bg(colors.window_background)
                .child(Dot::new(Tone::Accent))
        });
        button.relative().children(dot).tagged(self.tag)
    }
}

#[cfg(test)]
mod tests {
    use gpui::{KeyBinding, TestAppContext, actions};

    use super::*;

    actions!(components_test, [Probe]);

    /// A tooltip finds the key bound to its action in the workspace, also
    /// one bound only while no text field has focus.
    #[gpui::test]
    fn a_tooltip_finds_its_actions_key(cx: &mut TestAppContext) {
        cx.update(|cx| {
            cx.bind_keys([KeyBinding::new(
                "ctrl-backspace",
                Probe,
                Some("Workspace && !Input"),
            )])
        });
        let cx = cx.add_empty_window();
        let expected = if cfg!(target_os = "macos") {
            "⌃⌫"
        } else {
            "Ctrl Backspace"
        };
        cx.update(|window, _| {
            assert_eq!(
                bound_key(&Probe, "Workspace", window).as_deref(),
                Some(expected)
            );
            assert_eq!(bound_key(&Probe, "Elsewhere", window), None);
        });
    }
}
