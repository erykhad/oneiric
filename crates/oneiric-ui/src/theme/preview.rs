//! The token sheet: every token of the active theme side by side, for the
//! gallery (`just gallery tokens`).

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, Div, FontStyle, Hsla, IntoElement, ParentElement, SharedString, Styled,
    Window, div, px,
};
use gpui_component::ActiveTheme as _;

use super::{
    ActiveColors as _, BarHeight, Color, ControlSize, Elevation, HEADING_WEIGHT, IconSize, Radius,
    RowHeight, StyledTypography as _, TextSize, Token, hex, tabular_figures,
};
use crate::view_model::Tone;

const SAMPLE: &str = "Wire the approval card · 0123456789";

/// A group of at most this many tokens goes under the shortest column
/// instead of taking a column of its own.
const SHORT_GROUP: usize = 3;

/// The syntax scopes the theme colours.
const SYNTAX: [&str; 8] = [
    "keyword", "function", "type", "string", "property", "variable", "number", "comment",
];

/// Every token of the active theme: colours, text tones, syntax, the type
/// scale, elevations, heights, radii and icon sizes.
pub fn tokens(_window: &mut Window, cx: &mut App) -> AnyElement {
    let colors = cx.colors();
    let tokens = colors.tokens();
    // Columns of token groups, each with its token count.
    let mut columns: Vec<(usize, Vec<Div>)> = Vec::new();
    for (group, tokens) in token_groups(&tokens) {
        let rows = tokens.iter().map(|token| match token.group {
            "Text" => tone(token.name.clone(), token.value, cx),
            _ => swatch(token.name.clone(), token.value, cx),
        });
        let section = column(group, rows, cx);
        let shortest = columns.iter_mut().min_by_key(|(count, _)| *count);
        match shortest {
            Some((count, sections)) if tokens.len() <= SHORT_GROUP => {
                *count += tokens.len();
                sections.push(section);
            }
            _ => columns.push((tokens.len(), vec![section])),
        }
    }
    let groups = columns.into_iter().map(|(_, sections)| stack(sections));
    let roles = Color::TEXT
        .into_iter()
        .map(|color| (format!("{color:?}"), color))
        .chain(Tone::all().map(|tone| (format!("{tone:?}"), Color::from(tone))))
        .map(|(name, color)| tone(name.into(), color.hsla(cx), cx));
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
                .children(groups)
                .child(stack([column("Color", roles, cx), syntax(cx)]))
                .child(stack([elevations(cx), radii(cx)])),
        )
        .child(
            row()
                .child(type_scale(cx))
                .child(figures(cx))
                .child(heights(cx))
                .child(icon_sizes(cx)),
        )
        .into_any_element()
}

/// `tokens` split into runs of one group, in order.
fn token_groups(tokens: &[Token]) -> Vec<(&'static str, Vec<&Token>)> {
    let mut groups: Vec<(&'static str, Vec<&Token>)> = Vec::new();
    for token in tokens {
        match groups.last_mut() {
            Some((group, members)) if *group == token.group => members.push(token),
            _ => groups.push((token.group, vec![token])),
        }
    }
    groups
}

fn row() -> Div {
    div().flex().flex_row().items_start().gap_8()
}

/// Sections one under another.
fn stack(sections: impl IntoIterator<Item = Div>) -> Div {
    div().flex().flex_col().gap_5().children(sections)
}

fn heading(title: &'static str, cx: &App) -> Div {
    div()
        .typography(TextSize::Ui, cx)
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
fn swatch(name: SharedString, color: Hsla, cx: &App) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .child(
            div()
                .w(px(32.))
                .h(px(16.))
                .rounded(Radius::Control.px())
                .border_1()
                .border_color(cx.colors().border_strong)
                .bg(color),
        )
        .child(label(name, TextSize::Ui, Color::Default, cx).w(px(132.)))
        .child(label(hex(color), TextSize::CodeSmall, Color::Muted, cx))
}

/// Text set in a colour on the pane background, and its value.
fn tone(name: SharedString, color: Hsla, cx: &App) -> Div {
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

/// The syntax colours, each scope set in its own colour and style.
fn syntax(cx: &App) -> Div {
    let highlight = cx.theme().highlight_theme.clone();
    let scopes = SYNTAX.map(|scope| {
        let style = highlight.style(scope).unwrap_or_default();
        let color = style.color.unwrap_or(cx.colors().text_code);
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .child(
                div()
                    .w(px(140.))
                    .typography(TextSize::Code, cx)
                    .text_color(color)
                    .when_some(style.font_style, |this, style| match style {
                        FontStyle::Italic => this.italic(),
                        _ => this,
                    })
                    .child(scope),
            )
            .child(label(hex(color), TextSize::CodeSmall, Color::Muted, cx))
    });
    column("Syntax", scopes, cx)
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
        .child(label("Ui heading 500", TextSize::CodeSmall, Color::Muted, cx).w(px(160.)))
        .child(
            label(
                "Project names and dialog titles",
                TextSize::Ui,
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

/// Numbers set with [`tabular_figures`], stacked so the digits line up.
/// IBM Plex Sans has no `tnum` feature: its figures are tabular by design,
/// and the feature keeps them so in any font that has one.
fn figures(cx: &App) -> Div {
    const NUMBERS: [&str; 3] = ["+111 −11", "+888 −88", "+101 −10"];
    let lines = NUMBERS.map(|number| label(number, TextSize::Ui, Color::Default, cx));
    column(
        "Figures",
        [
            label(
                "tabular (Plex default)",
                TextSize::CodeSmall,
                Color::Muted,
                cx,
            ),
            div()
                .flex()
                .flex_col()
                .font_features(tabular_figures())
                .children(lines),
        ],
        cx,
    )
}

fn elevations(cx: &App) -> Div {
    let colors = cx.colors();
    let levels = Elevation::ALL.map(|level| {
        let surface = div()
            .w(px(120.))
            .h(px(52.))
            .p_2()
            .rounded(Radius::Surface.px())
            .bg(level.background(colors))
            .shadow(level.shadow(colors))
            .when_some(level.border(colors), |this, border| {
                this.border_1().border_color(border)
            });
        surface.child(label(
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
        .bg(colors.window_background)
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
