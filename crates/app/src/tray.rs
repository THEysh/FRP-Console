#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    Show,
    StartAll,
    StopAll,
    Quit,
}

#[cfg(any(windows, target_os = "macos"))]
mod native {
    use super::TrayAction;
    use tray_icon::{
        Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
        menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem},
    };

    pub struct AppTray {
        _tray: TrayIcon,
        pub show_id: MenuId,
        pub start_all_id: MenuId,
        pub stop_all_id: MenuId,
        pub quit_id: MenuId,
    }

    impl AppTray {
        /// 创建原生系统托盘图标（Windows 优先复用内嵌的 EXE 品牌图标 resource #1）
        pub fn init() -> Option<Self> {
            let menu = Menu::new();
            let show_item = MenuItem::new("显示主窗口", true, None);
            let start_all_item = MenuItem::new("启动全部隧道", true, None);
            let stop_all_item = MenuItem::new("停止全部隧道", true, None);
            let quit_item = MenuItem::new("彻底退出", true, None);

            let show_id = show_item.id().clone();
            let start_all_id = start_all_item.id().clone();
            let stop_all_id = stop_all_item.id().clone();
            let quit_id = quit_item.id().clone();

            let _ = menu.append(&show_item);
            let _ = menu.append(&PredefinedMenuItem::separator());
            let _ = menu.append(&start_all_item);
            let _ = menu.append(&stop_all_item);
            let _ = menu.append(&PredefinedMenuItem::separator());
            let _ = menu.append(&quit_item);

            let icon = load_embedded_icon().or_else(build_brand_icon)?;
            let tray = TrayIconBuilder::new()
                .with_tooltip("FRP 控制台（后台运行中）")
                .with_menu(Box::new(menu))
                .with_icon(icon)
                .build()
                .ok()?;

            Some(Self {
                _tray: tray,
                show_id,
                start_all_id,
                stop_all_id,
                quit_id,
            })
        }

        pub fn poll_event(&self) -> Option<TrayAction> {
            let mut action = None;
            while let Ok(ev) = MenuEvent::receiver().try_recv() {
                if ev.id == self.show_id {
                    action = Some(TrayAction::Show);
                } else if ev.id == self.start_all_id {
                    action = Some(TrayAction::StartAll);
                } else if ev.id == self.stop_all_id {
                    action = Some(TrayAction::StopAll);
                } else if ev.id == self.quit_id {
                    action = Some(TrayAction::Quit);
                }
            }
            while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
                if matches!(
                    ev,
                    TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } | TrayIconEvent::DoubleClick {
                        button: MouseButton::Left,
                        ..
                    }
                ) && action.is_none()
                {
                    action = Some(TrayAction::Show);
                }
            }
            action
        }
    }

    #[cfg(windows)]
    fn load_embedded_icon() -> Option<Icon> {
        Icon::from_resource(1, Some((32, 32))).ok()
    }

    #[cfg(not(windows))]
    fn load_embedded_icon() -> Option<Icon> {
        None
    }

    /// 兜底：生成 32x32 亮蓝渐变圆角 + 白色 `>_` 品牌托盘图标
    fn build_brand_icon() -> Option<Icon> {
        const W: usize = 32;
        const H: usize = 32;
        let mut rgba = vec![0u8; W * H * 4];

        for y in 0..H {
            for x in 0..W {
                let idx = (y * W + x) * 4;
                let in_corner = (x < 5 && y < 5 && (5 - x) * (5 - x) + (5 - y) * (5 - y) > 25)
                    || (x >= W - 5
                        && y < 5
                        && (x - (W - 6)) * (x - (W - 6)) + (5 - y) * (5 - y) > 25)
                    || (x < 5
                        && y >= H - 5
                        && (5 - x) * (5 - x) + (y - (H - 6)) * (y - (H - 6)) > 25)
                    || (x >= W - 5
                        && y >= H - 5
                        && (x - (W - 6)) * (x - (W - 6)) + (y - (H - 6)) * (y - (H - 6)) > 25);
                if in_corner {
                    continue;
                }
                let in_frame_outer = (5..=26).contains(&x) && (8..=23).contains(&y);
                let in_frame_inner = (7..=24).contains(&x) && (10..=21).contains(&y);
                let is_frame = in_frame_outer && !in_frame_inner;
                let is_chev = ((x == 10 || x == 11) && (y == 12 || y == 13 || y == 18 || y == 19))
                    || ((x == 12 || x == 13) && (y == 14 || y == 15 || y == 16 || y == 17));
                let is_bar = (16..=22).contains(&x) && (18..=19).contains(&y);

                if is_frame || is_chev || is_bar {
                    rgba[idx] = 0xff;
                    rgba[idx + 1] = 0xff;
                    rgba[idx + 2] = 0xff;
                    rgba[idx + 3] = 0xff;
                } else {
                    let t = ((x + y) as f32 / ((W + H - 2) as f32)).clamp(0.0, 1.0);
                    rgba[idx] = (34.0 * (1.0 - t)) as u8;
                    rgba[idx + 1] = (178.0 * (1.0 - t) + 58.0 * t) as u8;
                    rgba[idx + 2] = (255.0 * (1.0 - t) + 214.0 * t) as u8;
                    rgba[idx + 3] = 0xff;
                }
            }
        }

        Icon::from_rgba(rgba, W as u32, H as u32).ok()
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod native {
    use super::TrayAction;

    pub struct AppTray;

    impl AppTray {
        pub fn init() -> Option<Self> {
            None
        }

        pub fn poll_event(&self) -> Option<TrayAction> {
            None
        }
    }
}

pub use native::AppTray;
