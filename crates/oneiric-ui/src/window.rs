use crate::Shell;
use anyhow::Result;
use gpui_kit::{App, AppContext as _, Task, WindowOptions};

/// Call once, before the first window opens.
pub fn init(cx: &mut App) {
    gpui_kit::init(cx);
}

pub fn open_main_window(cx: &mut App) -> Task<Result<()>> {
    let options = WindowOptions {
        // `cargo xtask drive` must not take the focus from whoever works on
        // this computer. Hide the window instead (`show: false`) once gpui-kit
        // is newer than 1.2.0: until then a hidden one takes it on `resize`
        // (longbridge/gpui-kit#5371).
        focus: std::env::var_os("GPUI_KIT_DRIVER").is_none(),
        ..Default::default()
    };
    let window = gpui_kit::open_window(options, cx, |window, cx| {
        cx.new(|cx| Shell::new(window, cx))
    });
    cx.spawn(async move |_| window.await.map(|_| ()))
}
