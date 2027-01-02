use gpui_kit::{
    AnyElement, AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, Hsla, IntoElement,
    Render, Rgba, ScaledPixels, TestAppContext, Window, base::Root, component::ActiveTheme as _,
    div, prelude::*, px, size,
};

pub fn open<V: Render>(
    cx: &mut TestAppContext,
    view: impl FnOnce(&mut Window, &mut Context<V>) -> V + 'static,
) -> AnyWindowHandle {
    cx.update(oneiric_ui::init);
    cx.open_window(size(px(1200.), px(800.)), |window, cx| {
        let view = cx.new(|cx| view(window, cx));
        let underlined = cx.new(|_| Underlined(view));
        Root::new(underlined, window, cx)
    })
    .into()
}

/// GPUI tells a test the color of an underline but not of a text. An underline
/// has the color of its text, so the tests underline everything.
struct Underlined<V>(Entity<V>);

impl<V: Render> Render for Underlined<V> {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().underline().child(self.0.clone())
    }
}

/// What WCAG asks for large text and for controls. Muted text needs no less.
const MIN_CONTRAST: f32 = 3.0;

/// Fails if a text has nearly the color of what is painted beneath it. Call it
/// after `render_frame`, in each appearance that the view can have.
#[track_caller]
pub fn assert_text_is_readable(window: &Window, cx: &App) {
    let texts = window.painted_underlines();
    assert!(!texts.is_empty(), "the window shows no text");
    let quads = window.painted_quads();
    for text in texts {
        let mut beneath = cx.theme().background;
        for quad in &quads {
            let is_beneath =
                quad.order <= text.order && quad.bounds.contains(&text.bounds.center());
            if is_beneath && let Some(color) = quad.background.as_solid() {
                beneath = beneath.blend(color);
            }
        }
        let contrast = contrast(beneath.blend(text.color), beneath);
        assert!(
            contrast >= MIN_CONTRAST,
            "unreadable text at {}: contrast {contrast:.1} of at least {MIN_CONTRAST}, \
             {:?} on {beneath:?}. Use a color of cx.theme().",
            place(text.bounds, window),
            text.color,
        );
    }
}

fn place(bounds: Bounds<ScaledPixels>, window: &Window) -> String {
    let scale = window.scale_factor();
    let pixels = |value: ScaledPixels| (value.as_f32() / scale).round();
    format!(
        "x {} y {}",
        pixels(bounds.origin.x),
        pixels(bounds.origin.y)
    )
}

fn contrast(a: Hsla, b: Hsla) -> f32 {
    let (a, b) = (luminance(a) + 0.05, luminance(b) + 0.05);
    a.max(b) / a.min(b)
}

fn luminance(color: Hsla) -> f32 {
    let linear = |channel: f32| {
        if channel <= 0.040_45 {
            channel / 12.92
        } else {
            ((channel + 0.055) / 1.055).powf(2.4)
        }
    };
    let Rgba { r, g, b, .. } = color.into();
    0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
}

mod tests {
    use super::*;
    use gpui_kit::{black, test::TestWindowExt as _, white};

    struct Text(fn() -> AnyElement);

    impl Render for Text {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().bg(white()).child((self.0)())
        }
    }

    fn check(cx: &mut TestAppContext, text: fn() -> AnyElement) {
        let window = open(cx, move |_, _| Text(text));
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_text_is_readable(window, cx);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn white_text_on_a_dark_box_is_readable(cx: &mut TestAppContext) {
        check(cx, || {
            div()
                .bg(black())
                .text_color(white())
                .child("a")
                .into_any_element()
        });
    }

    #[gpui_kit::test]
    #[should_panic(expected = "unreadable text")]
    fn white_text_on_white_is_not(cx: &mut TestAppContext) {
        check(cx, || {
            div().text_color(white()).child("a").into_any_element()
        });
    }

    #[gpui_kit::test]
    #[should_panic(expected = "unreadable text")]
    fn nearly_transparent_text_is_not(cx: &mut TestAppContext) {
        check(cx, || {
            div()
                .text_color(black().opacity(0.2))
                .child("a")
                .into_any_element()
        });
    }
}
