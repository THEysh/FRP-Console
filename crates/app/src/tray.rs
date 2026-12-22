use tray_icon::{
    Icon, TrayIcon, TrayIconBuilder,
    menu::{Menu, MenuEvent, MenuId, MenuItem},
};

pub struct AppTray {
    _tray: TrayIcon,
    pub show_id: MenuId,
    pub quit_id: MenuId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    Show,
    Quit,
}

impl AppTray {
    /// 创建原生 Windows 系统托盘图标（使用内置 32x32 RGBA 图标，零外部文件依赖）
    pub fn init() -> Option<Self> {
        let menu = Menu::new();
        let show_item = MenuItem::new("显示 FRP 控制台", true, None);
        let quit_item = MenuItem::new("退出", true, None);
        let show_id = show_item.id().clone();
        let quit_id = quit_item.id().clone();
        let _ = menu.append(&show_item);
        let _ = menu.append(&quit_item);

        let icon = build_brand_icon()?;
        let tray = TrayIconBuilder::new()
            .with_tooltip("FRP 控制台 v2")
            .with_menu(Box::new(menu))
            .with_icon(icon)
            .build()
            .ok()?;

        Some(Self {
            _tray: tray,
            show_id,
            quit_id,
        })
    }

    pub fn poll_event(&self) -> Option<TrayAction> {
        if let Ok(ev) = MenuEvent::receiver().try_recv() {
            if ev.id == self.show_id {
                return Some(TrayAction::Show);
            }
            if ev.id == self.quit_id {
                return Some(TrayAction::Quit);
            }
        }
        None
    }
}

/// 生成 32x32 圆角深色底 + 青色 "F" 品牌托盘图标
fn build_brand_icon() -> Option<Icon> {
    const W: usize = 32;
    const H: usize = 32;
    let mut rgba = vec![0u8; W * H * 4];

    for y in 0..H {
        for x in 0..W {
            let idx = (y * W + x) * 4;
            // 简单圆角矩形遮罩
            let in_corner = (x < 4 && y < 4 && (4 - x) * (4 - x) + (4 - y) * (4 - y) > 16)
                || (x >= W - 4 && y < 4 && (x - (W - 5)) * (x - (W - 5)) + (4 - y) * (4 - y) > 16)
                || (x < 4 && y >= H - 4 && (4 - x) * (4 - x) + (y - (H - 5)) * (y - (H - 5)) > 16)
                || (x >= W - 4
                    && y >= H - 4
                    && (x - (W - 5)) * (x - (W - 5)) + (y - (H - 5)) * (y - (H - 5)) > 16);
            if in_corner {
                continue;
            }
            // 深炭黑底 (#16181d) + 细青色边框 + 青色 "F" 字母 (#38bdf8)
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
