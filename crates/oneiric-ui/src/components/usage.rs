//! [`UsageIndicator`]: the status bar's Claude usage meter, after Zed's
//! status-bar `ClaudeUsageIndicator`, and its gallery sheet ([`preview`]).

use gpui::{
    AnyElement, App, Div, IntoElement, ParentElement, Pixels, RenderOnce, Role, SharedString,
    Styled, Window, div, prelude::*, px, relative,
};
use gpui_component::tooltip::Tooltip;
use oneiric_protocol::usage::WireUsageStatus;

use super::{AgentMark, StatusBar};
use crate::clock::unix_now_ms;
use crate::elements::{Accessible as _, Tag, selector};
use crate::theme::{ActiveColors as _, Color, HEADING_WEIGHT, StyledTypography as _, TextSize};
use crate::view_model::AgentKind;
use crate::view_model::usage::{self, UsageMeter};

/// The meter's width: Zed's `w_10`.
const METER_WIDTH: Pixels = px(40.);
/// The track's height and the inset of the fill in it: Zed's
/// `ProgressBar` (`h_2`, `p_0p5`).
const METER_HEIGHT: Pixels = px(8.);
const METER_INSET: Pixels = px(2.);
/// The least of the fill that shows, so an empty meter still reads as
/// one (Zed's `ProgressBar` keeps 2%).
const MIN_FILL: f32 = 0.02;

/// The plan's usage in the status bar: Claude's mark, a meter filled to
/// the headline window's share in its tone, and the label
/// (`38%`, `Limited · 2h 14m`). Its tooltip names every window; assistive
/// technology reads it as a meter with the same words.
#[derive(IntoElement)]
pub struct UsageIndicator {
    meter: UsageMeter,
}

impl UsageIndicator {
    pub fn new(meter: UsageMeter) -> Self {
        Self { meter }
    }
}

impl RenderOnce for UsageIndicator {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = cx.colors();
        let fill = match self.meter.tone {
            Some(tone) => colors.tone(tone),
            None => colors.color(Color::Muted),
        };
        let share = (self.meter.percent / 100.).clamp(MIN_FILL, 1.);
        let tag = Tag::new(
            selector::USAGE_METER,
            Role::Meter,
            self.meter.accessibility_label.clone(),
        );
        let title = self.meter.tooltip_title;
        let lines = self.meter.tooltip_lines.clone();
        div()
            .id(selector::USAGE_METER)
            .flex()
            .items_center()
            .gap_1()
            .px_1()
            .child(AgentMark::new(AgentKind::ClaudeCode))
            .child(
                div()
                    .flex_none()
                    .w(METER_WIDTH)
                    .h(METER_HEIGHT)
                    .p(METER_INSET)
                    .rounded_full()
                    .bg(colors.border_variant)
                    .child(div().h_full().rounded_full().bg(fill).w(relative(share))),
            )
            .child(
                div()
                    .flex_none()
                    .text_color(colors.color(Color::Muted))
                    .child(self.meter.label),
            )
            .tooltip(move |window, cx| {
                let lines = lines.clone();
                Tooltip::element(move |_, cx| usage_tooltip(title, &lines, cx)).build(window, cx)
            })
            .tagged(tag)
    }
}

/// What the meter's tooltip says: the title, then a muted line per window
/// and when the values were read.
fn usage_tooltip(title: &'static str, lines: &[String], cx: &App) -> Div {
    let colors = cx.colors();
    div()
        .flex()
        .flex_col()
        .gap_1()
        .py_1()
        .child(
            div()
                .typography(TextSize::Ui, cx)
                .text_color(colors.text)
                .child(title),
        )
        .children(lines.iter().map(|line| {
            div()
                .typography(TextSize::Meta, cx)
                .text_color(colors.color(Color::Muted))
                .child(SharedString::from(line.clone()))
        }))
}

/// The meter in every state side by side, each in a strip of status bar
/// with its tooltip drawn open under it (the gallery cannot hover), for
/// the gallery (`just gallery usage-meter`).
pub fn preview(window: &mut Window, cx: &mut App) -> AnyElement {
    let now = unix_now_ms();
    let stale = {
        let mut usage = usage::fixture(38., WireUsageStatus::Allowed, now);
        usage.stale = true;
        usage.checked_at_ms = now.saturating_sub(47 * 60_000);
        usage
    };
    let unavailable = {
        let mut usage = usage::fixture(0., WireUsageStatus::Allowed, now);
        usage.available = false;
        usage.windows.clear();
        usage
    };
    let cases = [
        (
            "Normal · 38%",
            usage::fixture(38., WireUsageStatus::Allowed, now),
            0,
        ),
        (
            "Warning · 80%",
            usage::fixture(80., WireUsageStatus::Allowed, now),
            0,
        ),
        (
            "Error · 95%",
            usage::fixture(95., WireUsageStatus::Warning, now),
            0,
        ),
        (
            "Limited, counting down",
            usage::fixture(100., WireUsageStatus::Limited, now),
            0,
        ),
        (
            "Limited, 2 threads waiting for it",
            usage::fixture(100., WireUsageStatus::Limited, now),
            2,
        ),
        ("Stale · last refresh failed", stale, 0),
        ("Unavailable · API key", unavailable, 0),
    ];
    let (background, text, muted) = {
        let colors = cx.colors();
        (colors.background, colors.text, colors.color(Color::Muted))
    };
    let mut sheet = div()
        .size_full()
        .flex()
        .flex_wrap()
        .content_start()
        .gap_6()
        .p_5()
        .bg(background)
        .text_color(text);
    for (name, usage, waiting) in cases {
        let meter =
            UsageMeter::new(Some(&usage), now).map(|meter| meter.with_waiting_threads(waiting));
        let tooltip = meter.as_ref().map(|meter| {
            let title = meter.tooltip_title;
            let lines = meter.tooltip_lines.clone();
            Tooltip::element(move |_, cx| usage_tooltip(title, &lines, cx)).build(window, cx)
        });
        let strip = match meter {
            Some(meter) => StatusBar::window().end(UsageIndicator::new(meter)),
            None => StatusBar::window(),
        };
        sheet = sheet.child(
            div()
                .w(px(380.))
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .typography(TextSize::Ui, cx)
                        .font_weight(HEADING_WEIGHT)
                        .child(name),
                )
                .child(strip)
                .child(match tooltip {
                    Some(tooltip) => div().flex().justify_end().child(tooltip),
                    None => div()
                        .typography(TextSize::Meta, cx)
                        .text_color(muted)
                        .child("Hidden: the meter draws nothing."),
                }),
        );
    }
    sheet.into_any_element()
}
