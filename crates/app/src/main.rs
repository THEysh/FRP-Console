#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod palette;
mod shell;
mod state;
mod tray;

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use gpui_kit::{
    component::{Root, Theme, ThemeMode, TitleBar},
    *,
};
use shell::FrpConsoleApp;
use tray::{AppTray, TrayAction};

fn install_panic_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let log_path = frp_core::settings::data_dir().join("crash.log");
        if let Some(parent) = log_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let thread_name = std::thread::current()
            .name()
            .unwrap_or("unnamed")
            .to_string();
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".into());
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "non-string panic payload".into()
        };
        let entry = format!(
            "[ts={ts}] [v{}] thread={thread_name} at {location}: {payload}\n",
            env!("CARGO_PKG_VERSION")
        );
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
        {
            use std::io::Write;
            let _ = f.write_all(entry.as_bytes());
        }
        default_hook(info);
    }));
}

fn main() {
    install_panic_hook();
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            gpui_kit::init(cx);
            Theme::change(ThemeMode::Dark, None, cx);

            let tray = AppTray::init();
            let force_quit = Arc::new(AtomicBool::new(false));
            let force_quit_close = force_quit.clone();

            let bounds = Bounds::centered(None, size(px(1100.0), px(700.0)), cx);
            let mut options = TitleBar::window_options();
            options.window_bounds = Some(WindowBounds::Windowed(bounds));
            options.window_min_size = Some(size(px(920.0), px(600.0)));

            let weak_app: Arc<std::sync::Mutex<Option<WeakEntity<FrpConsoleApp>>>> =
                Arc::new(std::sync::Mutex::new(None));
            let weak_app_init = weak_app.clone();

            gpui_kit::open_window(options, cx, move |window, cx| {
                // 将 EXE 内嵌的品牌图标 (resource #1) 同步到任务栏与窗口标题栏图标
                apply_process_window_icon();

                // Windows 下点击关闭按钮时最小化隐藏到系统托盘，保持 frpc 隧道不断线；仅托盘「彻底退出」才真正退出
                let fq = force_quit_close.clone();
                window.on_window_should_close(cx, move |_window, _cx| {
                    if cfg!(windows) && !fq.load(Ordering::SeqCst) {
                        hide_main_windows();
                        false
                    } else {
                        true
                    }
                });

                let app_view = cx.new(|cx| FrpConsoleApp::new(window, cx));
                if let Ok(mut guard) = weak_app_init.lock() {
                    *guard = Some(app_view.downgrade());
                }
                cx.new(|cx| Root::new(app_view, window, cx))
            })
            .detach_and_log_err(cx);

            // 轻量托盘事件轮询（每 200ms 检查一次菜单与图标点击，零阻塞）
            if let Some(tray_handle) = tray {
                let fq = force_quit.clone();
                let weak_app_tray = weak_app.clone();
                cx.spawn(async move |cx| {
                    let _keep_alive = tray_handle;
                    loop {
                        cx.background_executor()
                            .timer(Duration::from_millis(200))
                            .await;
                        if let Some(action) = _keep_alive.poll_event() {
                            let app_opt = weak_app_tray.lock().ok().and_then(|g| g.clone());
                            match action {
                                TrayAction::Show => {
                                    restore_main_windows();
                                    cx.update(|cx| cx.activate(true));
                                }
                                TrayAction::StartAll => {
                                    if let Some(weak) = app_opt {
                                        let _ = weak.update(cx, |app, cx| app.start_all_tunnels(cx));
                                    }
                                }
                                TrayAction::StopAll => {
                                    if let Some(weak) = app_opt {
                                        let _ = weak.update(cx, |app, cx| app.stop_all_tunnels(cx));
                                    }
                                }
                                TrayAction::Quit => {
                                    fq.store(true, Ordering::SeqCst);
                                    if let Some(weak) = app_opt {
                                        let _ = weak.update(cx, |app, cx| app.stop_all_tunnels(cx));
                                    }
                                    cx.update(|cx| cx.quit());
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

#[cfg(windows)]
fn for_each_own_top_window(mut f: impl FnMut(windows_sys::Win32::Foundation::HWND)) {
    use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GW_OWNER, GetWindow, GetWindowThreadProcessId,
    };

    struct Ctx<'a> {
        pid: u32,
        cb: &'a mut dyn FnMut(HWND),
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        unsafe {
            let ctx = &mut *(lparam as *mut Ctx);
            let mut win_pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, &mut win_pid);
            if win_pid == ctx.pid && GetWindow(hwnd, GW_OWNER).is_null() {
                (ctx.cb)(hwnd);
            }
            1
        }
    }

    let mut ctx = Ctx {
        pid: std::process::id(),
        cb: &mut f,
    };
    unsafe {
        EnumWindows(Some(enum_proc), (&raw mut ctx) as LPARAM);
    }
}

#[cfg(windows)]
fn apply_process_window_icon() {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_DEFAULTSIZE, LR_SHARED, LoadImageW, SendMessageW,
        WM_SETICON,
    };

    unsafe {
        let hmod = GetModuleHandleW(std::ptr::null());
        if hmod.is_null() {
            return;
        }
        let res_id = std::ptr::without_provenance::<u16>(1);
        let big = LoadImageW(hmod, res_id, IMAGE_ICON, 32, 32, LR_SHARED | LR_DEFAULTSIZE);
        let small = LoadImageW(hmod, res_id, IMAGE_ICON, 16, 16, LR_SHARED);
        for_each_own_top_window(|hwnd| {
            if !big.is_null() {
                SendMessageW(hwnd, WM_SETICON, ICON_BIG as usize, big as isize);
            }
            if !small.is_null() {
                SendMessageW(hwnd, WM_SETICON, ICON_SMALL as usize, small as isize);
            }
        });
    }
}

#[cfg(not(windows))]
fn apply_process_window_icon() {}

static WINDOW_HIDDEN: AtomicBool = AtomicBool::new(false);

/// 当前主窗口是否处于最小化托盘后台常驻状态（用于放宽后台探测频率以降低 CPU 开销）
pub fn is_window_hidden() -> bool {
    WINDOW_HIDDEN.load(Ordering::Relaxed)
}

#[cfg(windows)]
static HIDDEN_HWNDS: std::sync::Mutex<Vec<isize>> = std::sync::Mutex::new(Vec::new());

#[cfg(windows)]
fn hide_main_windows() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{IsWindowVisible, SW_HIDE, ShowWindow};
    let mut hidden = HIDDEN_HWNDS.lock().unwrap_or_else(|e| e.into_inner());
    hidden.clear();
    for_each_own_top_window(|hwnd| unsafe {
        if IsWindowVisible(hwnd) != 0 {
            ShowWindow(hwnd, SW_HIDE);
            hidden.push(hwnd as isize);
        }
    });
    WINDOW_HIDDEN.store(true, Ordering::Relaxed);
}

#[cfg(not(windows))]
fn hide_main_windows() {}

#[cfg(windows)]
fn restore_main_windows() {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        IsWindowVisible, SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow,
    };
    WINDOW_HIDDEN.store(false, Ordering::Relaxed);
    let mut hidden = HIDDEN_HWNDS.lock().unwrap_or_else(|e| e.into_inner());
    if !hidden.is_empty() {
        for raw in hidden.drain(..) {
            let hwnd = raw as HWND;
            unsafe {
                ShowWindow(hwnd, SW_SHOW);
                ShowWindow(hwnd, SW_RESTORE);
                SetForegroundWindow(hwnd);
            }
        }
        return;
    }
    for_each_own_top_window(|hwnd| unsafe {
        if IsWindowVisible(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
            SetForegroundWindow(hwnd);
        }
    });
}

#[cfg(not(windows))]
fn restore_main_windows() {}
