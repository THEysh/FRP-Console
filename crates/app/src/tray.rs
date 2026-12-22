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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    Show,
    StartAll,
    StopAll,
    Quit,
}

impl AppTray {
    /// 创建原生 Windows 系统托盘图标（优先复用内嵌的 EXE 品牌图标 resource #1）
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
            .with_tooltip("FRP 控制台 v2（后台运行中）")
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
        if let Ok(ev) = MenuEvent::receiver().try_recv() {
            if ev.id == self.show_id {
                return Some(TrayAction::Show);
            }
            if ev.id == self.start_all_id {
                return Some(TrayAction::StartAll);
            }
            if ev.id == self.stop_all_id {
                return Some(TrayAction::StopAll);
            }
            if ev.id == self.quit_id {
                return Some(TrayAction::Quit);
            }
        }
        if let Ok(
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            }
            | TrayIconEvent::DoubleClick {
                button: MouseButton::Left,
                ..
            },
        ) = TrayIconEvent::receiver().try_recv()
        {
            return Some(TrayAction::Show);
        }
        None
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

/// 兜底：生成 32x32 圆角深色底 + 青色 "F" 品牌托盘图标
fn build_brand_icon() -> Option<Icon> {
    const W: usize = 32;
    const H: usize = 32;
    let mut rgba = vec![0u8; W * H * 4];

    for y in 0..H {
        for x in 0..W {
            let idx = (y * W + x) * 4;
            let in_corner = (x < 4 && y < 4 && (4 - x) * (4 - x) + (4 - y) * (4 - y) > 16)
                || (x >= W - 4 && y < 4 && (x - (W - 5)) * (x - (W - 5)) + (4 - y) * (4 - y) > 16)
                || (x < 4 && y >= H - 4 && (4 - x) * (4 - x) + (y - (H - 5)) * (y - (H - 5)) > 16)
                || (x >= W - 4
                    && y >= H - 4
                    && (x - (W - 5)) * (x - (W - 5)) + (y - (H - 5)) * (y - (H - 5)) > 16);
            if in_corner {
                continue;
            }
            let is_border = x == 1 || x == W - 2 || y == 1 || y == H - 2;
            let is_f = ((10..=13).contains(&x) && (7..=24).contains(&y))
                || ((7..=10).contains(&y) && (10..=22).contains(&x))
                || ((14..=17).contains(&y) && (10..=20).contains(&x));

            if is_f {
                rgba[idx] = 0x38;
                rgba[idx + 1] = 0xbd;
                rgba[idx + 2] = 0xf8;
                rgba[idx + 3] = 0xff;
            } else if is_border {
                rgba[idx] = 0x2a;
                rgba[idx + 1] = 0x56;
                rgba[idx + 2] = 0x72;
                rgba[idx + 3] = 0xff;
            } else {
                rgba[idx] = 0x16;
                rgba[idx + 1] = 0x18;
                rgba[idx + 2] = 0x1d;
                rgba[idx + 3] = 0xff;
            }
        }
    }

    Icon::from_rgba(rgba, W as u32, H as u32).ok()
}
