//! Named sizes: text, controls, rows, bars, radii and icons. Components take
//! one of these, never pixels (Zed's `LabelSize` idea). Spacing needs no enum
//! of its own: it is gpui's `gap_*`/`p_*` scale at a 16px rem.

use std::sync::Arc;

use gpui::{App, FontFeatures, FontWeight, Pixels, Styled, px};
use gpui_component::{ActiveTheme as _, Sizable};

/// A text style: size, line height, weight and family.
///
/// The interface is one size (`Ui`); meta lines, counts and buttons are a
/// step down (`Meta`); thread prose is a step up (`Prose`). Hierarchy comes
/// from tone and size, not weight: 400 everywhere, [`HEADING_WEIGHT`] only
/// for project names and dialog titles.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextSize {
    /// 20/28: the one heading of an empty screen ("What should Claude work
    /// on?", "Welcome to Oneiric").
    Title,
    /// 14/23: messages, plan steps, the composer, dialog bodies.
    Prose,
    /// 13/20: titles, sidebar rows, tabs, menu items, form inputs.
    #[default]
    Ui,
    /// 12/18: meta, counts, captions, paths, buttons, the status bar.
    Meta,
    /// 11/16: key hints under the composer.
    Hint,
    /// 13/22 monospace: diffs and code blocks.
    Code,
    /// 12/18 monospace: IDs (`ENG-412`), branches, hashes, paths.
    CodeSmall,
}

/// The weight of project names and dialog titles; everything else is 400.
pub const HEADING_WEIGHT: FontWeight = FontWeight::MEDIUM;

impl TextSize {
    pub const ALL: [TextSize; 7] = [
        TextSize::Title,
        TextSize::Prose,
        TextSize::Ui,
        TextSize::Meta,
        TextSize::Hint,
        TextSize::Code,
        TextSize::CodeSmall,
    ];

    pub fn size(self) -> Pixels {
        match self {
            TextSize::Title => px(20.),
            TextSize::Prose => px(14.),
            TextSize::Ui | TextSize::Code => px(13.),
            TextSize::Meta | TextSize::CodeSmall => px(12.),
            TextSize::Hint => px(11.),
        }
    }

    pub fn line_height(self) -> Pixels {
        match self {
            TextSize::Title => px(28.),
            TextSize::Prose => px(23.),
            TextSize::Code => px(22.),
            TextSize::Ui => px(20.),
            TextSize::Meta | TextSize::CodeSmall => px(18.),
            TextSize::Hint => px(16.),
        }
    }

    /// 400 for every size; headings opt into [`HEADING_WEIGHT`].
    pub fn weight(self) -> FontWeight {
        FontWeight::NORMAL
    }

    /// Whether this style is set in the code (monospace) family.
    pub fn is_mono(self) -> bool {
        matches!(self, TextSize::Code | TextSize::CodeSmall)
    }
}

/// Setting text in a [`TextSize`], like Zed's `StyledTypography`.
pub trait StyledTypography: Styled + Sized {
    /// The size, line height, weight and family (UI or code) of `size`.
    fn typography(self, size: TextSize, cx: &App) -> Self {
        let theme = cx.theme();
        let family = if size.is_mono() {
            theme.mono_font_family.clone()
        } else {
            theme.font_family.clone()
        };
        self.font_family(family)
            .text_size(size.size())
            .line_height(size.line_height())
            .font_weight(size.weight())
    }
}

impl<E: Styled> StyledTypography for E {}

/// Tabular figures, for numbers that change or line up (diff stats, counts,
/// times, line numbers): pass to `font_features`. IBM Plex Sans's figures
/// are tabular already (it has no `tnum` feature); this keeps them so in any
/// font that has one.
pub fn tabular_figures() -> FontFeatures {
    FontFeatures(Arc::new(vec![("tnum".into(), 1)]))
}

/// The height of a control. Maps onto gpui-component's `Size` (`.xsmall()`,
/// `.small()`, …) where a primitive takes one.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ControlSize {
    /// 22: chips, context tags, icon buttons in the status bar and the
    /// sidebar's footer (Zed's default button).
    Chip,
    /// 24: icon buttons in pane headers and the sidebar.
    Small,
    /// 26: buttons, the title bar's buttons, the composer's controls.
    #[default]
    Control,
    /// 28: the composer's send button.
    Send,
    /// 30: form fields.
    Field,
}

impl ControlSize {
    pub const ALL: [ControlSize; 5] = [
        ControlSize::Chip,
        ControlSize::Small,
        ControlSize::Control,
        ControlSize::Send,
        ControlSize::Field,
    ];

    pub fn height(self) -> Pixels {
        match self {
            ControlSize::Chip => px(22.),
            ControlSize::Small => px(24.),
            ControlSize::Control => px(26.),
            ControlSize::Send => px(28.),
            ControlSize::Field => px(30.),
        }
    }
}

/// The gpui-component size tier whose padding and text size suit each
/// control size: the tier whose own height (20, 24, 24, 32 for Button) is
/// nearest. The height itself comes from [`ControlSize::height`], set by
/// [`ControlSized::control_size`].
impl From<ControlSize> for gpui_component::Size {
    fn from(size: ControlSize) -> Self {
        match size {
            ControlSize::Chip => gpui_component::Size::XSmall,
            ControlSize::Small | ControlSize::Control | ControlSize::Send => {
                gpui_component::Size::Small
            }
            ControlSize::Field => gpui_component::Size::Medium,
        }
    }
}

/// Sizing a gpui-component primitive (`Button`, `Input`, …) by
/// [`ControlSize`]. gpui-component's own tiers are taller (a Medium button
/// is 32, a Large input 44), and `Size::Size(px)` does not set a height, so
/// this picks the tier for padding and text and then sets the height
/// through `Styled`, which both primitives apply after their own sizing.
pub trait ControlSized: Sizable + Styled {
    fn control_size(self, size: ControlSize) -> Self {
        self.with_size(size).h(size.height())
    }
}

impl<T: Sizable + Styled> ControlSized for T {}

/// The height of a list row.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RowHeight {
    /// 26: section headers, file trees, checks.
    List,
    /// 28: menu items.
    Menu,
    /// 30: project rows, one-line thread rows, settings rows.
    #[default]
    Row,
    /// 34: palette options.
    Option,
    /// 48: two-line thread rows (title, then time and status).
    Thread,
}

impl RowHeight {
    pub const ALL: [RowHeight; 5] = [
        RowHeight::List,
        RowHeight::Menu,
        RowHeight::Row,
        RowHeight::Option,
        RowHeight::Thread,
    ];

    pub fn height(self) -> Pixels {
        match self {
            RowHeight::List => px(26.),
            RowHeight::Menu => px(28.),
            RowHeight::Row => px(30.),
            RowHeight::Option => px(34.),
            RowHeight::Thread => px(48.),
        }
    }
}

/// The height of a bar across the window or a pane. The title bar and
/// pane headers are Zed's: its `platform_title_bar_height` and its tab
/// bar's `Tab::container_height`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BarHeight {
    /// 32 on Windows, 34 elsewhere: the window's title bar.
    TitleBar,
    /// 32: every pane's header.
    Header,
    /// 28: the status bar, the sidebar's footer.
    Status,
}

impl BarHeight {
    pub const ALL: [BarHeight; 3] = [BarHeight::TitleBar, BarHeight::Header, BarHeight::Status];

    pub fn height(self) -> Pixels {
        match self {
            BarHeight::TitleBar if cfg!(target_os = "windows") => px(32.),
            BarHeight::TitleBar => px(34.),
            BarHeight::Header => px(32.),
            BarHeight::Status => px(28.),
        }
    }
}

/// A corner radius. Panes have square corners; what sits on them is
/// rounded. gpui-component's own `radius` and `radius_lg` are set to
/// `Control` and `Surface` by the theme file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Radius {
    /// 3: checkboxes.
    Check,
    /// 4: buttons, fields, menu items, chips.
    Control,
    /// 6: code blocks, notices, the send button.
    Block,
    /// 8: the input box, overlays, dialogs.
    Surface,
    /// 10: message bubbles.
    Bubble,
    /// As round as the shape allows: avatars, dots, switches.
    Full,
}

impl Radius {
    pub const ALL: [Radius; 6] = [
        Radius::Check,
        Radius::Control,
        Radius::Block,
        Radius::Surface,
        Radius::Bubble,
        Radius::Full,
    ];

    pub fn px(self) -> Pixels {
        match self {
            Radius::Check => px(3.),
            Radius::Control => px(4.),
            Radius::Block => px(6.),
            Radius::Surface => px(8.),
            Radius::Bubble => px(10.),
            // Past half the shorter side the renderer clamps, as
            // gpui-component's own `radius_full` relies on.
            Radius::Full => px(9999.),
        }
    }
}

/// The size of an icon (24-unit stroke SVGs): Zed's `IconSize` scale, used
/// where Zed uses each.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IconSize {
    /// 12: icons beside meta text, a row's hover actions.
    XSmall,
    /// 14: icons on buttons in the title bar, sidebar and status bar,
    /// chevrons, an agent's mark, the logo.
    #[default]
    Small,
    /// 16: Zed's default, for a larger standalone icon.
    Medium,
}

impl IconSize {
    pub const ALL: [IconSize; 3] = [IconSize::XSmall, IconSize::Small, IconSize::Medium];

    pub fn px(self) -> Pixels {
        match self {
            IconSize::XSmall => px(12.),
            IconSize::Small => px(14.),
            IconSize::Medium => px(16.),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The type scale, which is
    /// authoritative: size, line height, weight, monospace.
    #[test]
    fn text_sizes_match_the_type_scale() {
        let table = [
            (TextSize::Title, 20., 28., false),
            (TextSize::Prose, 14., 23., false),
            (TextSize::Ui, 13., 20., false),
            (TextSize::Meta, 12., 18., false),
            (TextSize::Hint, 11., 16., false),
            (TextSize::Code, 13., 22., true),
            (TextSize::CodeSmall, 12., 18., true),
        ];
        for (size, px_size, line_height, mono) in table {
            assert_eq!(size.size(), px(px_size), "{size:?}");
            assert_eq!(size.line_height(), px(line_height), "{size:?}");
            assert_eq!(size.weight(), FontWeight::NORMAL, "{size:?}");
            assert_eq!(size.is_mono(), mono, "{size:?}");
        }
        assert_eq!(HEADING_WEIGHT, FontWeight(500.));
    }

    #[test]
    fn heights_match_the_named_scale() {
        let controls = ControlSize::ALL.map(|size| size.height());
        assert_eq!(controls, [px(22.), px(24.), px(26.), px(28.), px(30.)]);
        let rows = RowHeight::ALL.map(|size| size.height());
        assert_eq!(rows, [px(26.), px(28.), px(30.), px(34.), px(48.)]);
        let bars = BarHeight::ALL.map(|size| size.height());
        let title_bar = if cfg!(target_os = "windows") {
            32.
        } else {
            34.
        };
        assert_eq!(bars, [px(title_bar), px(32.), px(28.)]);
        let radii = Radius::ALL.map(|radius| radius.px());
        assert_eq!(radii, [px(3.), px(4.), px(6.), px(8.), px(10.), px(9999.)]);
    }

    /// gpui-component's Button and Input, sized with [`ControlSized`] and
    /// laid out in a test window, are as tall as their [`ControlSize`].
    mod rendered {
        use gpui::{
            AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
            ParentElement as _, Render, TestAppContext, Window, div,
        };
        use gpui_component::Root;
        use gpui_component::button::Button;
        use gpui_component::input::{Input, InputState};

        use super::*;

        const BUTTONS: [&str; 5] = [
            "button-chip",
            "button-small",
            "button-control",
            "button-send",
            "button-field",
        ];
        const INPUTS: [&str; 5] = [
            "input-chip",
            "input-small",
            "input-control",
            "input-send",
            "input-field",
        ];

        struct Controls {
            inputs: Vec<Entity<InputState>>,
        }

        impl Render for Controls {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<Self>,
            ) -> impl IntoElement {
                let buttons = ControlSize::ALL.into_iter().zip(BUTTONS).map(|(size, id)| {
                    div()
                        .debug_selector(move || id.to_owned())
                        .child(Button::new(id).label("Send").control_size(size))
                });
                let inputs = ControlSize::ALL
                    .into_iter()
                    .zip(INPUTS)
                    .zip(&self.inputs)
                    .map(|((size, id), input)| {
                        div()
                            .w(px(200.))
                            .debug_selector(move || id.to_owned())
                            .child(Input::new(input).control_size(size))
                    });
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap_2()
                    .children(buttons)
                    .children(inputs)
            }
        }

        #[gpui::test]
        fn buttons_and_inputs_are_as_tall_as_their_control_size(cx: &mut TestAppContext) {
            cx.update(|cx| crate::init(cx).unwrap());
            let (_, cx) = cx.add_window_view(|window, cx| {
                let inputs = (0..INPUTS.len())
                    .map(|_| cx.new(|cx| InputState::new(window, cx)))
                    .collect();
                let controls = cx.new(|_| Controls { inputs });
                Root::new(controls, window, cx)
            });
            cx.run_until_parked();
            let mut wrong = Vec::new();
            for (size, (button, input)) in ControlSize::ALL
                .into_iter()
                .zip(BUTTONS.into_iter().zip(INPUTS))
            {
                for id in [button, input] {
                    let height = cx
                        .debug_bounds(id)
                        .unwrap_or_else(|| panic!("{id}"))
                        .size
                        .height;
                    if height != size.height() {
                        wrong.push(format!("{id}: {height:?}, want {:?}", size.height()));
                    }
                }
            }
            assert!(wrong.is_empty(), "{wrong:#?}");
        }
    }
}
