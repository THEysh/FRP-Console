#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod palette;
mod shell;
mod state;
mod tray;

use std::time::Duration;

use gpui_kit::{
    component::{Root, Theme, ThemeMode, TitleBar},
    *,
};
use shell::FrpConsoleApp;
use tray::{AppTray, TrayAction};

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            gpui_kit::init(cx);
            Theme::change(ThemeMode::Dark, None, cx);

            let tray = AppTray::init();

            let bounds = Bounds::centered(None, size(px(1280.0), px(820.0)), cx);
            let mut options = TitleBar::window_options();
            options.window_bounds = Some(WindowBounds::Windowed(bounds));
            options.window_min_size = Some(size(px(980.0), px(640.0)));

            gpui_kit::open_window(options, cx, |window, cx| {
                let app_view = cx.new(|cx| FrpConsoleApp::new(window, cx));
                cx.new(|cx| Root::new(app_view, window, cx))
            })
            .detach_and_log_err(cx);

            // 轻量托盘事件轮询（每 250ms 检查一次菜单点击，零阻塞）
            if let Some(tray_handle) = tray {
                cx.spawn(async move |cx| {
                    let _keep_alive = tray_handle;
                    loop {
                        cx.background_executor()
                            .timer(Duration::from_millis(250))
                            .await;
                        if let Some(action) = _keep_alive.poll_event() {
                            match action {
                                TrayAction::Show => {
                                    let _ = cx.update(|cx| cx.activate(true));
                                }
                                TrayAction::Quit => {
                                    let _ = cx.update(|cx| cx.quit());
                                    break;
                                }
                            }
                        }
                    }
                })
                .detach();
            }

            cx.activate(true);
        });
}
