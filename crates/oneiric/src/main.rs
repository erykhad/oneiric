#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

/// Without what GPUI warns of at every start.
const LOGGED: &str = "warn,gpui_renderer_d3d11=error,gpui::text_system=error";

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(LOGGED)).init();
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            oneiric_ui::init(cx);
            let window = oneiric_ui::open_main_window(cx);
            cx.spawn(async move |cx| {
                if let Err(error) = window.await {
                    log::error!("could not open the main window: {error:#}");
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
        });
}
