#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod shell;
mod state;

use gpui_kit::{
    component::{Root, Theme, ThemeMode},
    *,
};
use shell::FrpConsoleApp;

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            gpui_kit::init(cx);
            Theme::change(ThemeMode::Dark, None, cx);

            let bounds = Bounds::centered(None, size(px(1240.0), px(800.0)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(960.0), px(640.0))),
                titlebar: Some(TitlebarOptions {
                    title: Some("FRP 控制台 v2".into()),
                    appears_transparent: false,
                    ..Default::default()
                }),
                ..Default::default()
            };

            gpui_kit::open_window(options, cx, |window, cx| {
                let app_view = cx.new(|cx| FrpConsoleApp::new(window, cx));
                cx.new(|cx| Root::new(app_view, window, cx))
            })
            .detach_and_log_err(cx);

            cx.activate(true);
        });
}
