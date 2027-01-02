use gpui_kit::{
    Context, IntoElement, Render, Subscription, Window, WindowAppearance,
    component::{ActiveTheme as _, Theme, ThemeMode, button::Button},
    div,
    prelude::*,
};
use oneiric_core::appearance::{Appearance, Scheme};

pub struct Shell {
    appearance: Appearance,
    _system_appearance: Subscription,
}

impl Shell {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let shell = Self {
            appearance: Appearance::default(),
            _system_appearance: cx.observe_window_appearance(window, |shell, window, cx| {
                shell.apply_appearance(window, cx);
            }),
        };
        shell.apply_appearance(window, cx);
        shell
    }

    fn next_appearance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.appearance = self.appearance.next();
        self.apply_appearance(window, cx);
        cx.notify();
    }

    fn apply_appearance(&self, window: &mut Window, cx: &mut Context<Self>) {
        let system = match window.appearance() {
            WindowAppearance::Light | WindowAppearance::VibrantLight => Scheme::Light,
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Scheme::Dark,
        };
        let mode = match self.appearance.scheme(system) {
            Scheme::Light => ThemeMode::Light,
            Scheme::Dark => ThemeMode::Dark,
        };
        Theme::change(mode, Some(window), cx);
    }
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_4()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(div().text_2xl().child("oneiric"))
            .child(
                Button::new("appearance")
                    .label(format!("Appearance: {}", self.appearance.name()))
                    .on_click(
                        cx.listener(|shell, _, window, cx| shell.next_appearance(window, cx)),
                    ),
            )
    }
}
