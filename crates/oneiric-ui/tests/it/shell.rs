use crate::support::{assert_text_is_readable, open};
use gpui_kit::{
    AppContext as _, TestAppContext, component::ActiveTheme as _, test::TestWindowExt as _,
};
use oneiric_ui::Shell;

#[gpui_kit::test]
fn the_button_cycles_through_the_appearances(cx: &mut TestAppContext) {
    let window = open(cx, Shell::new);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        for (label, dark) in [
            ("Appearance: System", false),
            ("Appearance: Light", false),
            ("Appearance: Dark", true),
            ("Appearance: System", false),
        ] {
            assert_eq!(window.find("appearance").label(), Some(label));
            assert_eq!(cx.theme().is_dark(), dark, "{label}");
            assert_text_is_readable(window, cx);
            window.click("appearance", cx);
        }
    })
    .unwrap();
}
