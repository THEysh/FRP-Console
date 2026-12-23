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

    // 单实例互斥保护：若已有 FRP 控制台在运行，直接唤醒已有主窗口并退出，绝不多开冲突实例
    let Some(single_instance) = SingleInstanceGuard::acquire_or_wake() else {
        return;
    };

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            Theme::change(ThemeMode::Dark, None, cx);

            let tray = AppTray::init();
            let force_quit = Arc::new(AtomicBool::new(false));
            let force_quit_close = force_quit.clone();

            let bounds = Bounds::centered(None, size(px(1100.0), px(700.0)), cx);
            let mut options = TitleBar::window_options();
            options.window_bounds = Some(WindowBounds::Windowed(bounds));
            options.window_min_size = Some(size(px(920.0), px(600.0)));
            if let Some(ref mut tb) = options.titlebar {
                tb.title = Some("FRP 控制台".into());
            }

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

            // 轻量托盘事件 + 单实例唤醒轮询（每 200ms 检查一次，零阻塞；即使托盘不可用仍响应二次启动唤醒）
            let fq = force_quit.clone();
            let weak_app_tray = weak_app.clone();
            cx.spawn(async move |cx| {
                let _keep_tray = tray;
                let _keep_guard = single_instance;
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(200))
                        .await;
                    if _keep_guard.poll_wakeup() {
                        restore_main_windows();
                        cx.update(|cx| cx.activate(true));
                    }
                    if let Some(action) = _keep_tray.as_ref().and_then(|t| t.poll_event()) {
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

            cx.activate(true);
        });
}

// ---------------- 跨平台单实例互斥锁与主窗口唤醒 ----------------

#[cfg(windows)]
struct SingleInstanceGuard {
    mutex: windows_sys::Win32::Foundation::HANDLE,
    wakeup_event: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
unsafe impl Send for SingleInstanceGuard {}
#[cfg(windows)]
unsafe impl Sync for SingleInstanceGuard {}

#[cfg(windows)]
impl SingleInstanceGuard {
    fn wide_name(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn acquire_or_wake() -> Option<Self> {
        use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError};
        use windows_sys::Win32::System::Threading::{
            CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, OpenEventW, SetEvent,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};

        let mutex_name = Self::wide_name("Local\\FRPConsoleSingleInstanceMutex");
        let event_name = Self::wide_name("Local\\FRPConsoleWakeupEvent");

        unsafe {
            let mutex = CreateMutexW(std::ptr::null(), 0, mutex_name.as_ptr());
            if mutex.is_null() {
                // 创建互斥量失败时不阻断正常启动
                return Some(Self {
                    mutex: std::ptr::null_mut(),
                    wakeup_event: std::ptr::null_mut(),
                });
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = AllowSetForegroundWindow(ASFW_ANY);
                let ev = OpenEventW(EVENT_MODIFY_STATE, 0, event_name.as_ptr());
                if !ev.is_null() {
                    let _ = SetEvent(ev);
                    CloseHandle(ev);
                }
                CloseHandle(mutex);
                return None;
            }
            // 自动重置事件：二次启动触发 SetEvent 后，首个实例的 WaitForSingleObject(0) 消费一次即自动复位
            let wakeup_event = CreateEventW(std::ptr::null(), 0, 0, event_name.as_ptr());
            Some(Self {
                mutex,
                wakeup_event,
            })
        }
    }

    fn poll_wakeup(&self) -> bool {
        if self.wakeup_event.is_null() {
            return false;
        }
        use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
        use windows_sys::Win32::System::Threading::WaitForSingleObject;
        unsafe { WaitForSingleObject(self.wakeup_event, 0) == WAIT_OBJECT_0 }
    }
}

#[cfg(windows)]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        unsafe {
            if !self.wakeup_event.is_null() {
                CloseHandle(self.wakeup_event);
            }
            if !self.mutex.is_null() {
                CloseHandle(self.mutex);
            }
        }
    }
}

#[cfg(unix)]
struct SingleInstanceGuard {
    _lock_file: std::fs::File,
}

#[cfg(unix)]
impl SingleInstanceGuard {
    fn acquire_or_wake() -> Option<Self> {
        use std::os::unix::io::AsRawFd;
        unsafe extern "C" {
            fn flock(fd: i32, operation: i32) -> i32;
        }
        const LOCK_EX: i32 = 2;
        const LOCK_NB: i32 = 4;

        let dir = frp_core::settings::data_dir();
        let _ = std::fs::create_dir_all(&dir);
        let lock_path = dir.join("app.lock");
        let Ok(file) = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
        else {
            return None;
        };
        if unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) } != 0 {
            return None;
        }
        Some(Self { _lock_file: file })
    }

    fn poll_wakeup(&self) -> bool {
        false
    }
}

#[cfg(not(any(windows, unix)))]
struct SingleInstanceGuard;

#[cfg(not(any(windows, unix)))]
impl SingleInstanceGuard {
    fn acquire_or_wake() -> Option<Self> {
        Some(Self)
    }

    fn poll_wakeup(&self) -> bool {
        false
    }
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
