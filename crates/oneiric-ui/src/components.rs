//! Layer 1 of the design system: the pieces panes are built from, each
//! drawn one way wherever it appears, as the design canvas ("Spur", the
//! workspace artboard and "Tokens and components") draws it. Like Zed's
//! `ui` crate, they are [`RenderOnce`] builders that take theme roles
//! ([`Color`], [`Tone`], the size enums), never raw colours.
//!
//! - [`Pane`]: a panel's surface: an optional [`Bar`] on top, a body that
//!   takes the rest, an optional footer.
//! - [`Bar`]: the 36px strip across the top of a pane: a leading action,
//!   a title and meta, or children, then actions.
//!   Top bars can be the window's title bar ([`Bar::title_bar`]).
//! - [`WindowCaptions`]: Windows' minimize, maximize and close buttons, as
//!   a window that draws its own title bar shows them.
//! - [`SectionHeader`]: a muted 26px label over a list ("Projects"), with
//!   actions.
//! - [`ListRow`]: a 28px row: an icon or a nested row's marker column, a
//!   label (or a field editing it), meta and actions at the end, hover and
//!   selected states, and a context menu (gpui-component's
//!   [`ContextMenuExt`]).
//! - [`IconButton`]: an icon that acts, bare (toolbars, section headers) or
//!   in a square ghost frame (the composer's send).
//! - [`StatusBanner`]: the strip under a pane's toolbar that says what is
//!   wrong (the daemon is out of reach, a command did not go through).
//! - [`Logo`]: Oneiric's mark, a crescent with a spark in its opening
//!   (the canvas's "Oneiric logo" artboard).
//! - [`FooterButton`]: the sidebar's foot: an avatar, who and where, and
//!   a chevron; it opens a menu (gpui-component's [`DropdownMenu`]).
//!
//! [`DropdownMenu`]: gpui_component::menu::DropdownMenu
//! [`ContextMenuExt`]: gpui_component::menu::ContextMenuExt

use std::rc::Rc;

use gpui::{
    AnyElement, App, ClickEvent, Context, Div, ElementId, Hsla, IntoElement, ParentElement, Pixels,
    RenderOnce, SharedString, Stateful, Styled, Window, WindowControlArea, div, prelude::*, px,
    relative, svg,
};
use gpui_component::menu::{ContextMenuExt as _, DropdownMenu, PopupMenu};
use gpui_component::{Icon, Selectable};

use crate::elements::{Accessible as _, Tag};
use crate::theme::{
    ActiveColors as _, BarHeight, Color, ControlSize, IconSize, Radius, RowHeight,
    StyledTypography as _, TextSize,
};
use crate::view_model::Tone;

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// The gap between a row's icon and its label, and between the parts of a
/// banner (the design's 9 and 10).
const ROW_GAP: Pixels = px(9.);
const BANNER_GAP: Pixels = px(10.);
/// A sidebar bar's insets (a content pane's are 20 and 12).
const SIDEBAR_BAR_LEFT: Pixels = px(14.);
const SIDEBAR_BAR_RIGHT: Pixels = px(10.);
/// A nested row's inset and the width of its marker column (where a
/// thread's status dot goes).
const NESTED_INSET: Pixels = px(14.);
const MARKER_WIDTH: Pixels = px(12.);
/// Room for macOS's own window buttons, which sit over the top-left of a
/// window that draws its own title bar.
pub const TRAFFIC_LIGHTS: Pixels = px(78.);
/// The width of one of Windows' caption buttons.
const CAPTION_WIDTH: Pixels = px(46.);
/// The banner's height and its status dot.
const BANNER_MIN_HEIGHT: Pixels = px(34.);
const DOT: Pixels = px(7.);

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

    /// What sits at the bottom, such as the sidebar's [`FooterButton`] or
    /// the composer.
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

/// What of the window's title bar a [`Bar`] is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct TitleBarPart {
    /// It moves the window.
    drag: bool,
    /// It starts at the window's left edge.
    start: bool,
    /// It ends at the window's right edge.
    end: bool,
}

/// The strip across the top of a pane ([`Bar::toolbar`], 36px), with a
/// 1px divider under it. It lays out a leading action, a title and meta,
/// or children, on the left and its end slot on the right. A sidebar's bar
/// is inset 14px on the left; a content pane's ([`Bar::content`]) 20px, in
/// line with what it heads.
#[derive(IntoElement)]
pub struct Bar {
    content: bool,
    title_bar: TitleBarPart,
    start: Option<AnyElement>,
    title: Option<SharedString>,
    meta: Option<SharedString>,
    children: Vec<AnyElement>,
    end: Vec<AnyElement>,
}

impl Bar {
    /// A pane's top bar.
    pub fn toolbar() -> Self {
        Self {
            content: false,
            title_bar: TitleBarPart::default(),
            start: None,
            title: None,
            meta: None,
            children: Vec::new(),
            end: Vec::new(),
        }
    }

    /// Inset as a content pane's bar (20px), not a sidebar's (14px).
    pub fn content(mut self) -> Self {
        self.content = true;
        self
    }

    /// Part of the window's title bar (the window draws its own): its
    /// title, meta, children and empty space move the window, and a
    /// double-click maximizes it. Its leading action and end slot stay
    /// buttons; children must not be interactive.
    pub fn title_bar(mut self) -> Self {
        self.title_bar.drag = true;
        self
    }

    /// At the window's left edge, as part of its title bar: on macOS it
    /// leaves room for the traffic lights.
    pub fn window_start(mut self) -> Self {
        self.title_bar.drag = true;
        self.title_bar.start = true;
        self
    }

    /// At the window's right edge, as part of its title bar: on Windows it
    /// ends with the caption buttons ([`WindowCaptions`]), flush with the
    /// edge.
    pub fn window_end(mut self) -> Self {
        self.title_bar.drag = true;
        self.title_bar.end = true;
        self
    }

    /// An action before the title, such as expanding a collapsed sidebar.
    pub fn start(mut self, element: impl IntoElement) -> Self {
        self.start = Some(element.into_any_element());
        self
    }

    /// The bar's title, in the default text colour.
    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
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
        let part = self.title_bar;
        let captions = part.end && cfg!(target_os = "windows");
        // What moves the window: everything but the leading action and the
        // end slot (a drag area under a button would take its clicks).
        let middle = div()
            .id("title-bar-drag")
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .gap_2()
            .when(part.drag, |middle| {
                middle.window_control_area(WindowControlArea::Drag)
            })
            .children(self.title.map(|title| {
                div()
                    .flex_shrink_0()
                    .max_w(relative(0.7))
                    .truncate()
                    .child(title)
            }))
            .children(self.meta.map(|meta| {
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(colors.color(Color::Muted))
                    .child(meta)
            }))
            .children(self.children);
        let start = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .gap_2()
            .children(self.start)
            .child(middle);
        div()
            .flex_none()
            .h(BarHeight::Toolbar.height())
            .map(|bar| {
                let (left, right) = if self.content {
                    (px(20.), px(12.))
                } else {
                    (SIDEBAR_BAR_LEFT, SIDEBAR_BAR_RIGHT)
                };
                let left = if part.start && cfg!(target_os = "macos") {
                    TRAFFIC_LIGHTS
                } else {
                    left
                };
                bar.pl(left).pr(if captions { px(0.) } else { right })
            })
            .flex()
            .items_center()
            .gap_3()
            .border_color(colors.border)
            .border_b_1()
            .child(start)
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_3()
                    .children(self.end),
            )
            .when(captions, |bar| bar.child(WindowCaptions::new()))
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
            let hover_bg = hover.unwrap_or(colors.element_selected);
            let hover_text = if hover.is_some() {
                colors.text_on_filled
            } else {
                colors.text_strong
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

/// A muted label over a list, [`RowHeight::Dense`] tall, with actions on
/// the right: "Projects", with its add button.
#[derive(IntoElement)]
pub struct SectionHeader {
    label: SharedString,
    end: Vec<AnyElement>,
}

impl SectionHeader {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            end: Vec::new(),
        }
    }

    pub fn end(mut self, element: impl IntoElement) -> Self {
        self.end.push(element.into_any_element());
        self
    }
}

impl RenderOnce for SectionHeader {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        div()
            .flex_none()
            .h(RowHeight::Dense.height())
            .px_2()
            .flex()
            .items_center()
            .text_color(cx.colors().color(Color::Muted))
            .child(div().flex_1().min_w_0().truncate().child(self.label))
            .children(self.end)
    }
}

/// A row in a list, [`RowHeight::Default`] tall: an icon (or, for a nested
/// row, an inset and a marker column), its label, then meta and actions.
/// Highlighted on hover and when selected. Its [`Tag`] names it (the
/// selector is also its element id) and, with [`ListRow::on_click`], the
/// whole row is the click target. With [`ListRow::editor`] a field takes
/// the label's place (a rename) and the row does not take clicks; with
/// [`ListRow::context_menu`] a right click (or Shift+F10 while focus is in
/// it) opens a menu.
#[derive(IntoElement)]
pub struct ListRow {
    tag: Tag,
    icon: Option<Icon>,
    nested: bool,
    label: SharedString,
    muted: bool,
    editor: Option<AnyElement>,
    meta: Option<SharedString>,
    end_on_hover: Vec<AnyElement>,
    reserve_end: bool,
    selected: bool,
    on_click: Option<ClickHandler>,
    context_menu: Option<MenuBuilder>,
}

/// Builds a [`ListRow`]'s context menu each time it opens.
type MenuBuilder = Rc<dyn Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu>;

impl ListRow {
    /// A row labelled with `tag`'s label.
    pub fn new(tag: Tag) -> Self {
        Self {
            label: tag.label.clone(),
            tag,
            icon: None,
            nested: false,
            muted: false,
            editor: None,
            meta: None,
            end_on_hover: Vec::new(),
            reserve_end: false,
            selected: false,
            on_click: None,
            context_menu: None,
        }
    }

    /// The label in [`Color::Muted`], as a section's name (the sidebar's
    /// "Archived") is set.
    pub fn muted(mut self) -> Self {
        self.muted = true;
        self
    }

    /// Keep the room a small hover action takes at the end, though the row
    /// has none, so its meta lines up with rows that do.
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

    /// The icon before the label, [`IconSize::Medium`].
    pub fn icon(mut self, icon: impl Into<Icon>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// A row under another (a thread under its project): inset, with an
    /// empty marker column where a status will go.
    pub fn nested(mut self) -> Self {
        self.nested = true;
        self
    }

    /// Muted text at the end: a count.
    pub fn meta(mut self, meta: impl Into<SharedString>) -> Self {
        self.meta = Some(meta.into());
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
        let (hover, selected, muted, icon_color) = (
            colors.ghost_element_hover,
            colors.element_selected,
            colors.color(Color::Muted),
            colors.icon,
        );
        let group: SharedString = format!("{}-hover", self.tag.selector).into();
        let menu_id: SharedString = format!("{}-menu", self.tag.selector).into();
        let editing = self.editor.is_some();
        let label = match self.editor {
            Some(editor) => div().flex_1().min_w_0().child(editor),
            None => div()
                .flex_1()
                .min_w_0()
                .truncate()
                .when(self.muted, |label| label.text_color(muted))
                .child(self.label),
        };
        let row = div()
            .id(ElementId::Name(self.tag.selector.clone()))
            .group(group.clone())
            .flex_none()
            .h(RowHeight::Default.height())
            .map(|row| {
                if self.nested {
                    row.pl(NESTED_INSET).pr_2()
                } else {
                    row.px_2()
                }
            })
            .flex()
            .items_center()
            .gap(ROW_GAP)
            .rounded(Radius::Md.px())
            .when(self.selected, |row| row.bg(selected))
            .when(!self.selected, |row| row.hover(|style| style.bg(hover)))
            .when(self.nested, |row| {
                row.child(div().flex_none().w(MARKER_WIDTH))
            })
            .children(self.icon.map(|icon| {
                div()
                    .flex_none()
                    .flex()
                    .text_color(icon_color)
                    .child(icon.size(IconSize::Medium.px()))
            }))
            .child(label)
            .children(
                self.meta
                    .map(|meta| div().flex_none().text_color(muted).child(meta)),
            )
            .when(self.reserve_end && self.end_on_hover.is_empty(), |row| {
                row.child(div().flex_none().w(IconSize::Small.px()))
            })
            .when(!self.end_on_hover.is_empty(), |row| {
                row.child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .opacity(0.)
                        .group_hover(group, |style| style.opacity(1.))
                        .children(self.end_on_hover),
                )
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

/// An icon that acts, named by its [`Tag`] (whose label is what assistive
/// technology announces). Bare by default: a muted icon that brightens on
/// hover, as toolbars and section headers show them. [`IconButton::framed`]
/// puts it in a square ghost frame that fills on hover, as the composer's
/// send button is.
#[derive(IntoElement)]
pub struct IconButton {
    tag: Tag,
    icon: Icon,
    size: IconSize,
    frame: Option<ControlSize>,
    on_click: Option<ClickHandler>,
}

impl IconButton {
    pub fn new(tag: Tag, icon: impl Into<Icon>) -> Self {
        Self {
            tag,
            icon: icon.into(),
            size: IconSize::Medium,
            frame: None,
            on_click: None,
        }
    }

    pub fn size(mut self, size: IconSize) -> Self {
        self.size = size;
        self
    }

    /// A square frame `size` tall that fills on hover.
    pub fn framed(mut self, size: ControlSize) -> Self {
        self.frame = Some(size);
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
        let (muted, text, fill) = (
            colors.color(Color::Muted),
            colors.text,
            colors.element_selected,
        );
        let handler = self.on_click;
        div()
            .id(ElementId::Name(self.tag.selector.clone()))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .text_color(muted)
            .cursor_pointer()
            .when_some(self.frame, |button, frame| {
                button.size(frame.height()).rounded(Radius::Sm.px())
            })
            .hover(move |style| {
                let style = style.text_color(text);
                if self.frame.is_some() {
                    style.bg(fill)
                } else {
                    style
                }
            })
            .on_click(move |event, window, cx| {
                cx.stop_propagation();
                if let Some(handler) = &handler {
                    handler(event, window, cx);
                }
            })
            .child(self.icon.size(self.size.px()))
            .tagged(self.tag)
    }
}

/// The strip under a pane's toolbar that says what is wrong: a dot in the
/// state's tone, a headline and what it means, on the element background.
/// Its [`Tag`] names it (the status line).
#[derive(IntoElement)]
pub struct StatusBanner {
    tag: Tag,
    tone: Tone,
    title: SharedString,
    detail: SharedString,
}

impl StatusBanner {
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
        }
    }
}

impl RenderOnce for StatusBanner {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = cx.colors();
        div()
            .flex_none()
            .min_h(BANNER_MIN_HEIGHT)
            .pl_5()
            .pr_3()
            .py_1()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(BANNER_GAP)
            .bg(colors.element_background)
            .border_b_1()
            .border_color(colors.border)
            .child(
                div()
                    .flex_none()
                    .size(DOT)
                    .rounded(Radius::Full.px())
                    .bg(colors.tone(self.tone)),
            )
            .child(div().flex_none().child(self.title))
            .child(
                div()
                    .min_w_0()
                    .text_color(colors.color(Color::Muted))
                    .child(self.detail),
            )
            .tagged(self.tag)
    }
}

/// The mark's two layers in `assets/brand`: GPUI draws an SVG in one
/// colour, so the crescent and the spark are drawn one over the other.
const MARK_MOON: &str = "brand/mark-moon.svg";
const MARK_SPARK: &str = "brand/mark-spark.svg";

/// Oneiric's mark: a crescent (the dream) in the text colour with a spark
/// (the agent at work) in the accent in its opening. Drawn at an
/// [`IconSize`]; the spark's radius is the one the canvas uses at UI sizes.
#[derive(IntoElement)]
pub struct Logo {
    size: IconSize,
}

impl Logo {
    pub fn new(size: IconSize) -> Self {
        Self { size }
    }
}

impl RenderOnce for Logo {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = cx.colors();
        let size = self.size.px();
        let layer = |path: &'static str, color| {
            svg()
                .path(path)
                .absolute()
                .top_0()
                .left_0()
                .size(size)
                .text_color(color)
        };
        div()
            .flex_none()
            .relative()
            .size(size)
            .child(layer(MARK_MOON, colors.text))
            .child(layer(MARK_SPARK, colors.accent))
    }
}

/// The avatar's diameter, and the footer button's height (the canvas's 20
/// and 24).
const AVATAR: Pixels = px(20.);
const FOOTER_BUTTON_HEIGHT: Pixels = px(24.);
/// Bundled in `assets/icons`, as gpui-component's own icons are not.
const CHEVRON_DOWN_ICON: &str = "icons/chevron-down.svg";

/// The sidebar's foot, as the canvas's workspace artboard draws it: an
/// avatar with an initial, a name, `|` and where, then a chevron. It is a
/// trigger for gpui-component's [`DropdownMenu`], which opens the menu and
/// marks it selected while the menu is open. Its [`Tag`] names it.
#[derive(IntoElement)]
pub struct FooterButton {
    base: Stateful<Div>,
    tag: Tag,
    initial: SharedString,
    name: SharedString,
    place: Option<SharedString>,
    selected: bool,
}

impl FooterButton {
    pub fn new(tag: Tag, initial: impl Into<SharedString>, name: impl Into<SharedString>) -> Self {
        Self {
            base: div().id(ElementId::Name(tag.selector.clone())),
            tag,
            initial: initial.into(),
            name: name.into(),
            place: None,
            selected: false,
        }
    }

    /// Where, after the name: the machine a daemon runs on.
    pub fn place(mut self, place: impl Into<SharedString>) -> Self {
        self.place = Some(place.into());
        self
    }
}

impl Selectable for FooterButton {
    fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    fn is_selected(&self) -> bool {
        self.selected
    }
}

impl Styled for FooterButton {
    fn style(&mut self) -> &mut gpui::StyleRefinement {
        self.base.style()
    }
}

impl InteractiveElement for FooterButton {
    fn interactivity(&mut self) -> &mut gpui::Interactivity {
        self.base.interactivity()
    }
}

impl DropdownMenu for FooterButton {}

impl RenderOnce for FooterButton {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = cx.colors();
        let hover = colors.ghost_element_hover;
        let avatar = div()
            .flex_none()
            .size(AVATAR)
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(colors.avatar_background)
            .text_color(colors.text)
            .child(self.initial);
        let label = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(colors.text)
                    .child(self.name),
            )
            // Both give way when the sidebar is narrow.
            .children(self.place.map(|place| {
                div()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_none().text_color(colors.separator).child("|"))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(colors.color(Color::Muted))
                            .child(place),
                    )
            }));
        self.base
            .w_full()
            .h(FOOTER_BUTTON_HEIGHT)
            .px_1p5()
            .flex()
            .items_center()
            .gap_2()
            .rounded(Radius::Sm.px())
            .typography(TextSize::Ui, cx)
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .when(self.selected, |button| button.bg(colors.element_selected))
            .child(avatar)
            .child(label)
            .child(
                Icon::empty()
                    .path(CHEVRON_DOWN_ICON)
                    .size(IconSize::Small.px())
                    .text_color(colors.color(Color::Muted)),
            )
            .tagged(self.tag)
            .w_full()
    }
}
