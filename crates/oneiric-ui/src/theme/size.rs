//! Named sizes: text, controls, rows, bars, radii and icons. Components take
//! one of these, never pixels (Zed's `LabelSize` idea). Spacing needs no enum
//! of its own: it is gpui's `gap_*`/`p_*` scale at a 16px rem.

use std::sync::Arc;

use gpui::{App, FontFeatures, FontWeight, Pixels, Styled, px};
use gpui_component::{ActiveTheme as _, Sizable};

/// A text style: size, line height, weight and family.
///
/// Chrome is one size (`Ui`, Zed's `Small`); titles, menu items and file
/// rows are `Title` (Zed's `Default`); thread prose is `Prose`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextSize {
    /// 14/22: messages, plan steps, the composer, PR descriptions and comments.
    Prose,
    /// 14/20: panel and dialog titles, tabs, file headers, menu items,
    /// palette options, form inputs. Headings use [`HEADING_WEIGHT`].
    Title,
    /// 12/18: sidebar rows, toolbar titles, buttons, the status bar, meta.
    #[default]
    Ui,
    /// 13/22 monospace: diffs and code blocks.
    Code,
    /// 12/18 monospace: IDs (`ENG-412`), branches, the tool log.
    CodeSmall,
}

/// The weight of headings set in [`TextSize::Title`]; everything else is 400.
pub const HEADING_WEIGHT: FontWeight = FontWeight::MEDIUM;

impl TextSize {
    pub const ALL: [TextSize; 5] = [
        TextSize::Prose,
        TextSize::Title,
        TextSize::Ui,
        TextSize::Code,
        TextSize::CodeSmall,
    ];

    pub fn size(self) -> Pixels {
        match self {
            TextSize::Prose | TextSize::Title => px(14.),
            TextSize::Code => px(13.),
            TextSize::Ui | TextSize::CodeSmall => px(12.),
        }
    }

    pub fn line_height(self) -> Pixels {
        match self {
            TextSize::Prose | TextSize::Code => px(22.),
            TextSize::Title => px(20.),
            TextSize::Ui | TextSize::CodeSmall => px(18.),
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
    /// 20: pills, label chips, inline text buttons.
    XSmall,
    /// 22: status-strip buttons, compact buttons.
    Small,
    /// 24: pill tabs, icon buttons, card and dialog buttons.
    #[default]
    Medium,
    /// 30: form inputs, underline tabs.
    Large,
}

impl ControlSize {
    pub const ALL: [ControlSize; 4] = [
        ControlSize::XSmall,
        ControlSize::Small,
        ControlSize::Medium,
        ControlSize::Large,
    ];

    pub fn height(self) -> Pixels {
        match self {
            ControlSize::XSmall => px(20.),
            ControlSize::Small => px(22.),
            ControlSize::Medium => px(24.),
            ControlSize::Large => px(30.),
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
            ControlSize::XSmall => gpui_component::Size::XSmall,
            ControlSize::Small | ControlSize::Medium => gpui_component::Size::Small,
            ControlSize::Large => gpui_component::Size::Medium,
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
    /// 26: sidebar PR and issue rows, the file tree, checks.
    Dense,
    /// 28: project rows, file headers, the search trigger, menu items.
    #[default]
    Default,
    /// 44: menu items with meta (branches, agents, worktrees).
    TwoLine,
    /// 34: palette options.
    Palette,
}

impl RowHeight {
    pub const ALL: [RowHeight; 4] = [
        RowHeight::Dense,
        RowHeight::Default,
        RowHeight::TwoLine,
        RowHeight::Palette,
    ];

    pub fn height(self) -> Pixels {
        match self {
            RowHeight::Dense => px(26.),
            RowHeight::Default => px(28.),
            RowHeight::TwoLine => px(44.),
            RowHeight::Palette => px(34.),
        }
    }
}

/// The height of a bar across a pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BarHeight {
    /// 36: every pane's top bar.
    Toolbar,
    /// 30: the composer bar, panel footers.
    Status,
    /// 44: a dialog's header, with its title.
    DialogHeader,
}

impl BarHeight {
    pub const ALL: [BarHeight; 3] = [
        BarHeight::Toolbar,
        BarHeight::Status,
        BarHeight::DialogHeader,
    ];

    pub fn height(self) -> Pixels {
        match self {
            BarHeight::Toolbar => px(36.),
            BarHeight::Status => px(30.),
            BarHeight::DialogHeader => px(44.),
        }
    }
}

/// A corner radius. gpui-component's own `radius` and `radius_lg` are set to
/// `Sm` and `Lg` by the theme file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Radius {
    /// 4: code blocks.
    Xs,
    /// 5: buttons, pill tabs.
    Sm,
    /// 6: rows, inputs, banners.
    Md,
    /// 8: cards, run rows.
    Lg,
    /// 10: overlays.
    Xl,
    /// As round as the shape allows: pills, avatars, dots.
    Full,
}

impl Radius {
    pub const ALL: [Radius; 6] = [
        Radius::Xs,
        Radius::Sm,
        Radius::Md,
        Radius::Lg,
        Radius::Xl,
        Radius::Full,
    ];

    pub fn px(self) -> Pixels {
        match self {
            Radius::Xs => px(4.),
            Radius::Sm => px(5.),
            Radius::Md => px(6.),
            Radius::Lg => px(8.),
            Radius::Xl => px(10.),
            // Past half the shorter side the renderer clamps, as
            // gpui-component's own `radius_full` relies on.
            Radius::Full => px(9999.),
        }
    }
}

/// The size of an icon (24-unit stroke SVGs).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IconSize {
    /// 11: chevrons.
    XSmall,
    /// 13.
    Small,
    /// 14.
    #[default]
    Medium,
    /// 16.
    Large,
}

impl IconSize {
    pub const ALL: [IconSize; 4] = [
        IconSize::XSmall,
        IconSize::Small,
        IconSize::Medium,
        IconSize::Large,
    ];

    pub fn px(self) -> Pixels {
        match self {
            IconSize::XSmall => px(11.),
            IconSize::Small => px(13.),
            IconSize::Medium => px(14.),
            IconSize::Large => px(16.),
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
            (TextSize::Prose, 14., 22., false),
            (TextSize::Title, 14., 20., false),
            (TextSize::Ui, 12., 18., false),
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
        assert_eq!(controls, [px(20.), px(22.), px(24.), px(30.)]);
        let rows = RowHeight::ALL.map(|size| size.height());
        assert_eq!(rows, [px(26.), px(28.), px(44.), px(34.)]);
        let bars = BarHeight::ALL.map(|size| size.height());
        assert_eq!(bars, [px(36.), px(30.), px(44.)]);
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

        const BUTTONS: [&str; 4] = ["button-xs", "button-sm", "button-md", "button-lg"];
        const INPUTS: [&str; 4] = ["input-xs", "input-sm", "input-md", "input-lg"];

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
