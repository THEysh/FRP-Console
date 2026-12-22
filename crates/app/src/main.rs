#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod palette;
mod shell;
mod state;

use gpui_kit::{
    component::{Root, Theme, ThemeMode, TitleBar},
    *,
};
use shell::FrpConsoleApp;

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            gpui_kit::init(cx);
            Theme::change(ThemeMode::Dark, None, cx);

            let bounds = Bounds::centered(None, size(px(1280.0), px(820.0)), cx);
            let mut options = TitleBar::window_options();
            options.window_bounds = Some(WindowBounds::Windowed(bounds));
            options.window_min_size = Some(size(px(980.0), px(640.0)));

            gpui_kit::open_window(options, cx, |window, cx| {
                let app_view = cx.new(|cx| FrpConsoleApp::new(window, cx));
                cx.new(|cx| Root::new(app_view, window, cx))
            })
            .detach_and_log_err(cx);

            cx.activate(true);
        });
}
