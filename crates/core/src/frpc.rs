use std::collections::HashMap;
use std::fs::{self, File};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use serde::Deserialize;

use crate::config::ensure_config_exists;
use crate::models::ServerConnection;
use crate::settings::{connection_config_path, connection_dir, data_dir};

#[cfg(windows)]
use std::os::windows::io::AsRawHandle;
#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, Deserialize)]
pub struct RuntimeProxyStatus {
    pub name: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub err: String,
    #[serde(default)]
    pub local_addr: String,
    #[serde(default)]
    pub remote_addr: String,
}

/// Windows Job Object 句柄：配置 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`，
/// 确保主程序即使崩溃或被强制结束，所有子进程 `frpc.exe` 也会随内核自动退出，不再残留孤儿进程占住管理端口。
#[cfg(windows)]
struct WinJobObject {
    handle: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
unsafe impl Send for WinJobObject {}
#[cfg(windows)]
unsafe impl Sync for WinJobObject {}

#[cfg(windows)]
impl WinJobObject {
    fn create_kill_on_close() -> Option<Self> {
        use std::mem::size_of;
        use std::ptr;
        use windows_sys::Win32::System::JobObjects::{
            CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };

        unsafe {
            let handle = CreateJobObjectW(ptr::null(), ptr::null());
            if handle.is_null() {
                return None;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                windows_sys::Win32::Foundation::CloseHandle(handle);
                return None;
            }
            Some(Self { handle })
        }
    }

    fn assign(&self, child: &Child) {
        use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
        unsafe {
            let _ = AssignProcessToJobObject(self.handle, child.as_raw_handle() as _);
        }
    }
}

#[cfg(windows)]
impl Drop for WinJobObject {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}

/// 多连接 `frpc` 子进程管理器（每条连接一个独立进程与管理端口）
pub struct FrpcManager {
    children: HashMap<String, Child>,
    #[cfg(windows)]
    job: Option<WinJobObject>,
}

impl Default for FrpcManager {
    fn default() -> Self {
        Self::new()
    }
}

impl FrpcManager {
    pub fn new() -> Self {
        Self {
            children: HashMap::new(),
            #[cfg(windows)]
            job: WinJobObject::create_kill_on_close(),
        }
    }

    /// 清理上次异常退出遗留在系统中的 v2 孤儿 `frpc.exe`（仅匹配本应用数据目录下的连接配置，绝不误杀其他 frpc）
    pub fn cleanup_stale_v2_processes() {
        let needle = data_dir().join("connections");
        cleanup_frpc_by_cmdline_substring(&needle.to_string_lossy());
    }

    pub fn is_running(&mut self, conn_id: &str) -> bool {
        if let Some(child) = self.children.get_mut(conn_id) {
            match child.try_wait() {
                Ok(None) => return true,
                _ => {
                    self.children.remove(conn_id);
                    return false;
                }
            }
        }
        false
    }

    /// 检查所有托管中的 `frpc` 子进程，返回已意外退出的 `(conn_id, 退出原因)` 列表
    pub fn poll_exited(&mut self, conns: &[ServerConnection]) -> Vec<(String, String)> {
        let mut exited = Vec::new();
        let ids: Vec<String> = self.children.keys().cloned().collect();
        for id in ids {
            let status_opt = self
                .children
                .get_mut(&id)
                .and_then(|c| c.try_wait().ok().flatten());
            if let Some(status) = status_opt {
                self.children.remove(&id);
                let work_dir = connection_dir(&id);
                let admin_port = conns
                    .iter()
                    .find(|c| c.id == id)
                    .map(|c| c.admin_port)
                    .unwrap_or(7400);
                let hint = read_startup_error_hint(
                    &work_dir.join("frpc.stderr.log"),
                    &work_dir.join("frpc.log"),
                    admin_port,
                );
                exited.push((id, format!("{} · {}", status, hint)));
            }
        }
        exited
    }

    pub fn start(&mut self, frpc_bin: &str, conn: &ServerConnection) -> Result<()> {
        if self.is_running(&conn.id) {
            return Ok(());
        }
        let bin = Path::new(frpc_bin);
        if !bin.is_file() {
            anyhow::bail!("找不到 frpc 可执行文件：{}", frpc_bin);
        }
        let cfg_path = connection_config_path(&conn.id);
        ensure_config_exists(conn, &cfg_path)?;
        let work_dir = connection_dir(&conn.id);

        // 启动前先清理同一配置文件可能残留的孤儿 frpc.exe，防止 admin_port 被占导致秒退
        cleanup_frpc_by_cmdline_substring(&cfg_path.to_string_lossy());

        let stderr_path = work_dir.join("frpc.stderr.log");
        let stderr_stdio = File::create(&stderr_path)
            .map(Stdio::from)
            .unwrap_or_else(|_| Stdio::null());

        let mut cmd = Command::new(bin);
        cmd.arg("-c")
            .arg(&cfg_path)
            .current_dir(&work_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(stderr_stdio);
        // 不继承系统代理环境变量，防止 frp 握手被本机 HTTP 代理拦截
        for key in [
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "http_proxy",
            "https_proxy",
            "all_proxy",
        ] {
            cmd.env_remove(key);
        }
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        let mut child = cmd
            .spawn()
            .with_context(|| format!("启动 frpc 失败（{}）", bin.display()))?;

        #[cfg(windows)]
        if let Some(ref job) = self.job {
            job.assign(&child);
        }

        // 短暂观测 250ms：若 frpc 因端口占用 / 配置错误秒退，立即把真实原因抛给 UI，而非误报“已启动”
        for _ in 0..5 {
            std::thread::sleep(Duration::from_millis(50));
            if let Ok(Some(status)) = child.try_wait() {
                let err_detail = read_startup_error_hint(&stderr_path, &work_dir.join("frpc.log"), conn.admin_port);
                anyhow::bail!("frpc 启动后立即退出（{}）：{}", status, err_detail);
            }
        }

        self.children.insert(conn.id.clone(), child);
        Ok(())
    }

    pub fn stop(&mut self, conn_id: &str) {
        if let Some(mut child) = self.children.remove(conn_id) {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    pub fn stop_all(&mut self) {
        let ids: Vec<String> = self.children.keys().cloned().collect();
        for id in ids {
            self.stop(&id);
        }
    }

    /// 采集所有运行中 `frpc` 子进程的累计 I/O 字节数 `(rx_bytes, tx_bytes)`，用于计算实时隧道速率 (KB/s)
    pub fn sample_io_bytes(&self) -> HashMap<String, (u64, u64)> {
        let mut out = HashMap::new();
        for (id, child) in &self.children {
            if let Some(pair) = read_child_io_bytes(child) {
                out.insert(id.clone(), pair);
            }
        }
        out
    }

    /// 通过 frpc Admin API 热重载；若接口不可达且进程在跑则直接重启
    pub fn reload(&mut self, frpc_bin: &str, conn: &ServerConnection) -> Result<bool> {
        if !self.is_running(&conn.id) {
            return Ok(false);
        }
        let url = format!("http://127.0.0.1:{}/api/reload", conn.admin_port);
        let auth = basic_auth(&conn.admin_user, &conn.admin_password);
        let resp = ureq::get(&url)
            .set("Authorization", &auth)
            .timeout(Duration::from_secs(3))
            .call();
        match resp {
            Ok(r) if r.status() < 300 => Ok(true),
            _ => {
                self.stop(&conn.id);
                self.start(frpc_bin, conn)?;
                Ok(true)
            }
        }
    }
}

impl Drop for FrpcManager {
    fn drop(&mut self) {
        self.stop_all();
    }
}

fn read_startup_error_hint(stderr_path: &Path, log_path: &Path, admin_port: u16) -> String {
    let raw_err = fs::read_to_string(stderr_path).unwrap_or_default();
    let trimmed = raw_err.trim();
    if !trimmed.is_empty() {
        let lower = trimmed.to_lowercase();
        if lower.contains("only one usage of each socket address")
            || lower.contains("address already in use")
            || (lower.contains("bind") && lower.contains(&admin_port.to_string()))
        {
            return format!(
                "本地管理端口 127.0.0.1:{} 已被其他进程占用（{}）",
                admin_port,
                trimmed.lines().last().unwrap_or(trimmed)
            );
        }
        return trimmed
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or(trimmed)
            .to_string();
    }
    if let Ok(log_raw) = fs::read_to_string(log_path)
        && let Some(line) = log_raw
            .lines()
            .rev()
            .find(|l| l.contains("[E]") || l.contains("[W]") || l.contains("error"))
    {
        return line.trim().to_string();
    }
    format!(
        "请检查 frpc.toml 或本地管理端口 {} 是否被占用",
        admin_port
    )
}

#[cfg(windows)]
fn cleanup_frpc_by_cmdline_substring(needle: &str) {
    if needle.trim().is_empty() {
        return;
    }
    let escaped = needle.replace('\'', "''");
    let script = format!(
        "Get-CimInstance Win32_Process -Filter \"Name='frpc.exe'\" -ErrorAction SilentlyContinue | \
         Where-Object {{ $_.CommandLine -and $_.CommandLine.IndexOf('{escaped}', [System.StringComparison]::OrdinalIgnoreCase) -ge 0 }} | \
         ForEach-Object {{ Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }}"
    );
    let _ = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            &script,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status();
}

#[cfg(not(windows))]
fn cleanup_frpc_by_cmdline_substring(_needle: &str) {}

#[cfg(windows)]
fn read_child_io_bytes(child: &Child) -> Option<(u64, u64)> {
    use windows_sys::Win32::System::Threading::{GetProcessIoCounters, IO_COUNTERS};
    unsafe {
        let mut counters: IO_COUNTERS = std::mem::zeroed();
        if GetProcessIoCounters(child.as_raw_handle() as _, &mut counters) != 0 {
            // Windows 内核将 Go/Winsock (WSASend/WSARecv) 网络套接字流量计入 OtherTransferCount，
            // 而 ReadTransferCount/WriteTransferCount 仅计入本地文件/日志 I/O。
            return Some((counters.OtherTransferCount, 0));
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn read_child_io_bytes(child: &Child) -> Option<(u64, u64)> {
    let raw = fs::read_to_string(format!("/proc/{}/io", child.id())).ok()?;
    let mut r = 0u64;
    let mut w = 0u64;
    for line in raw.lines() {
        if let Some(val) = line.strip_prefix("rchar:") {
            r = val.trim().parse().unwrap_or(0);
        } else if let Some(val) = line.strip_prefix("wchar:") {
            w = val.trim().parse().unwrap_or(0);
        }
    }
    Some((r, w))
}

#[cfg(not(any(windows, target_os = "linux")))]
fn read_child_io_bytes(_child: &Child) -> Option<(u64, u64)> {
    None
}

fn basic_auth(user: &str, pass: &str) -> String {
    format!("Basic {}", B64.encode(format!("{}:{}", user, pass)))
}

/// 查询 frpc 管理 API 的运行期代理状态
pub fn fetch_runtime_status(conn: &ServerConnection) -> Result<HashMap<String, RuntimeProxyStatus>> {
    let url = format!("http://127.0.0.1:{}/api/status", conn.admin_port);
    let auth = basic_auth(&conn.admin_user, &conn.admin_password);
    let resp = ureq::get(&url)
        .set("Authorization", &auth)
        .timeout(Duration::from_secs(2))
        .call()
        .context("请求 frpc /api/status 失败")?;
    let val: serde_json::Value = resp.into_json().context("解析 /api/status JSON 失败")?;
    let mut map = HashMap::new();
    if let Some(obj) = val.as_object() {
        for (_kind, arr) in obj {
            if let Some(list) = arr.as_array() {
                for item in list {
                    if let Ok(st) = serde_json::from_value::<RuntimeProxyStatus>(item.clone()) {
                        map.insert(st.name.clone(), st);
                    }
                }
            }
        }
    }
    Ok(map)
}
