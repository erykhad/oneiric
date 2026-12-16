//! The token sheet: every token of the active theme side by side, for the
//! gallery (`just gallery tokens`).

use gpui::{
    AnyElement, App, Div, Hsla, IntoElement, ParentElement, SharedString, Styled, Window, div, px,
};
use gpui_component::ActiveTheme as _;

use super::{
    ActiveColors as _, BarHeight, Color, ControlSize, Elevation, HEADING_WEIGHT, IconSize,
    OneiricColors, Radius, RowHeight, StyledTheme as _, TextSize, hex,
};
use crate::view_model::AgentKind;

const SAMPLE: &str = "Wire the approval card to the daemon · 0123456789";

/// Every token of the active theme: colours, text tones, the type scale,
/// elevations, heights, radii and icon sizes.
pub fn tokens(_window: &mut Window, cx: &mut App) -> AnyElement {
    let colors = cx.colors();
    let state = column(
        "State",
        state(colors).map(|(name, color)| swatch(name, color, cx)),
        cx,
    );
    div()
        .size_full()
        .flex()
        .flex_col()
        .gap_5()
        .p_5()
        .bg(colors.background)
        .text_color(colors.text)
        .child(
            row()
                .child(column(
                    "Surfaces and borders",
                    surfaces(colors).map(|(name, color)| swatch(name, color, cx)),
                    cx,
                ))
                .child(column(
                    "Text",
                    text(colors).map(|(name, color)| tone(name, color, cx)),
                    cx,
                ))
                .child(state)
                .child(stack([
                    column(
                        "Color",
                        COLORS.map(|(name, color)| tone(name, color.hsla(cx), cx)),
                        cx,
                    ),
                    icon_sizes(cx),
                ]))
                .child(stack([elevations(cx), radii(cx)])),
        )
        .child(row().child(type_scale(cx)).child(heights(cx)))
        .into_any_element()
}

fn surfaces(c: &OneiricColors) -> [(&'static str, Hsla); 11] {
    [
        ("window_background", c.window_background),
        ("background", c.background),
        ("surface_raised", c.surface_raised),
        ("element_background", c.element_background),
        ("element_selected", c.element_selected),
        ("element_hover", c.element_hover),
        ("element_filled", c.element_filled),
        ("element_track", c.element_track),
        ("border", c.border),
        ("border_variant", c.border_variant),
        ("border_strong", c.border_strong),
    ]
}

fn text(c: &OneiricColors) -> [(&'static str, Hsla); 10] {
    [
        ("text_on_filled", c.text_on_filled),
        ("text_strong", c.text_strong),
        ("text", c.text),
        ("text_code", c.text_code),
        ("text_secondary", c.text_secondary),
        ("icon", c.icon),
        ("text_muted", c.text_muted),
        ("text_gutter", c.text_gutter),
        ("text_disabled", c.text_disabled),
        ("separator", c.separator),
    ]
}

fn state(c: &OneiricColors) -> [(&'static str, Hsla); 24] {
    [
        ("accent", c.accent),
        ("accent_hover", c.accent_hover),
        ("accent_background", c.accent_background),
        ("info", c.info),
        ("info_background", c.info_background),
        ("switch_on", c.switch_on),
        ("success", c.success),
        ("success_background", c.success_background),
        ("added", c.added),
        ("added_background", c.added_background),
        ("added_gutter", c.added_gutter),
        ("error", c.error),
        ("error_background", c.error_background),
        ("deleted", c.deleted),
        ("deleted_background", c.deleted_background),
        ("deleted_gutter", c.deleted_gutter),
        ("danger_filled", c.danger_filled),
        ("warning", c.warning),
        ("modified", c.modified),
        ("merged", c.merged),
        ("scrim", c.scrim),
        ("shadow_overlay", c.shadow_overlay),
        ("shadow_dialog", c.shadow_dialog),
        ("agent.claude_code", c.agent.claude_code),
    ]
}

const COLORS: [(&str, Color); 15] = [
    ("Default", Color::Default),
    ("Secondary", Color::Secondary),
    ("Muted", Color::Muted),
    ("Disabled", Color::Disabled),
    ("Placeholder", Color::Placeholder),
    ("Accent", Color::Accent),
    ("Success", Color::Success),
    ("Warning", Color::Warning),
    ("Error", Color::Error),
    ("Info", Color::Info),
    ("Added", Color::Added),
    ("Deleted", Color::Deleted),
    ("Modified", Color::Modified),
    ("Merged", Color::Merged),
    ("Agent(ClaudeCode)", Color::Agent(AgentKind::ClaudeCode)),
];

fn row() -> Div {
    div().flex().flex_row().items_start().gap_8()
}

/// Sections one under another.
fn stack(sections: impl IntoIterator<Item = Div>) -> Div {
    div().flex().flex_col().gap_5().children(sections)
}

fn heading(title: &'static str, cx: &App) -> Div {
    div()
        .typography(TextSize::Title, cx)
        .font_weight(HEADING_WEIGHT)
        .text_color(cx.colors().text)
        .child(title)
}

fn column(title: &'static str, items: impl IntoIterator<Item = Div>, cx: &App) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(heading(title, cx))
        .children(items)
}

fn label(text: impl Into<SharedString>, size: TextSize, color: Color, cx: &App) -> Div {
    div()
        .typography(size, cx)
        .text_color(color.hsla(cx))
        .child(text.into())
}

/// A colour chip, the token's name and its value.
fn swatch(name: &'static str, color: Hsla, cx: &App) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .child(
            div()
                .w(px(32.))
                .h(px(16.))
                .rounded(Radius::Xs.px())
                .border_1()
                .border_color(cx.colors().border_strong)
                .bg(color),
        )
        .child(label(name, TextSize::Ui, Color::Default, cx).w(px(132.)))
        .child(label(hex(color), TextSize::CodeSmall, Color::Muted, cx))
}

/// Text set in a colour on the pane background, and its value.
fn tone(name: &'static str, color: Hsla, cx: &App) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .child(
            div()
                .w(px(140.))
                .typography(TextSize::Ui, cx)
                .text_color(color)
                .child(name),
        )
        .child(label(hex(color), TextSize::CodeSmall, Color::Muted, cx))
}

fn type_scale(cx: &App) -> Div {
    let theme = cx.theme();
    let families = format!("UI {} · Code {}", theme.font_family, theme.mono_font_family);
    let sizes = TextSize::ALL.map(|size| {
        let spec = format!(
            "{size:?} {}/{} {}",
            size.size().as_f32(),
            size.line_height().as_f32(),
            size.weight().0
        );
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_4()
            .child(label(spec, TextSize::CodeSmall, Color::Muted, cx).w(px(160.)))
            // The line box, so the line height shows.
            .child(div().bg(cx.colors().element_background).child(label(
                SAMPLE,
                size,
                Color::Default,
                cx,
            )))
    });
    let heading_sample = div()
        .flex()
        .flex_row()
        .items_center()
        .gap_4()
        .child(label("Title heading 600", TextSize::CodeSmall, Color::Muted, cx).w(px(160.)))
        .child(
            label(
                "Panel title, set as a heading",
                TextSize::Title,
                Color::Default,
                cx,
            )
            .font_weight(HEADING_WEIGHT),
        );
    column("Type", sizes, cx).child(heading_sample).child(label(
        families,
        TextSize::Ui,
        Color::Muted,
        cx,
    ))
}

fn elevations(cx: &App) -> Div {
    let levels = Elevation::ALL.map(|level| {
        div()
            .w(px(120.))
            .h(px(52.))
            .p_2()
            .rounded(Radius::Lg.px())
            .elevation(level, cx)
            .child(label(
                format!("{level:?}"),
                TextSize::Ui,
                Color::Default,
                cx,
            ))
    });
    // On the window background, so `Surface` stands out from it.
    let strip = div()
        .flex()
        .flex_col()
        .gap_3()
        .p_4()
        .bg(cx.colors().window_background)
        .children(levels);
    column("Elevation", [strip], cx)
}

fn bar(name: String, height: gpui::Pixels, cx: &App) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .child(div().w(px(48.)).h(height).bg(cx.colors().element_selected))
        .child(label(
            format!("{name} {}", height.as_f32()),
            TextSize::CodeSmall,
            Color::Muted,
            cx,
        ))
}

fn heights(cx: &App) -> Div {
    let controls =
        ControlSize::ALL.map(|size| bar(format!("ControlSize::{size:?}"), size.height(), cx));
    let rows = RowHeight::ALL.map(|size| bar(format!("RowHeight::{size:?}"), size.height(), cx));
    let bars = BarHeight::ALL.map(|size| bar(format!("BarHeight::{size:?}"), size.height(), cx));
    row()
        .child(column("Heights", controls, cx))
        // An empty heading keeps the second column's bars level with the first.
        .child(column("", rows.into_iter().chain(bars), cx))
}

fn radii(cx: &App) -> Div {
    let shapes = Radius::ALL.map(|radius| {
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .child(
                div()
                    .size(px(28.))
                    .rounded(radius.px())
                    .bg(cx.colors().element_filled),
            )
            .child(label(
                format!("{radius:?} {}", radius.px().as_f32()),
                TextSize::CodeSmall,
                Color::Muted,
                cx,
            ))
    });
    column("Radius", shapes, cx)
}

fn icon_sizes(cx: &App) -> Div {
    let squares = IconSize::ALL.map(|size| {
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .child(div().size(size.px()).bg(cx.colors().icon))
            .child(label(
                format!("{size:?} {}", size.px().as_f32()),
                TextSize::CodeSmall,
                Color::Muted,
                cx,
            ))
    });
    column("IconSize", squares, cx)
}
