use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use serde::{Deserialize, Serialize};

use crate::models::ServerConnection;

/// FRP-Console v2 持久化设置（独立存储在 `%LOCALAPPDATA%\frp-console-v2\settings.json`）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub frpc_path: String,
    #[serde(default = "default_true")]
    pub dark_mode: bool,
    #[serde(default)]
    pub launch_at_login: bool,
    #[serde(default = "default_true")]
    pub auto_reload: bool,
    #[serde(default = "default_true")]
    pub auto_reconnect: bool,
    #[serde(default = "default_poll_secs")]
    pub poll_interval_secs: u64,
    #[serde(default)]
    pub connections: Vec<ServerConnection>,
}

fn default_version() -> u32 {
    2
}
fn default_true() -> bool {
    true
}
fn default_poll_secs() -> u64 {
    3
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            version: 2,
            frpc_path: discover_frpc_binary().unwrap_or_default(),
            dark_mode: true,
            launch_at_login: false,
            auto_reload: true,
            auto_reconnect: true,
            poll_interval_secs: 3,
            connections: vec![],
        }
    }
}

/// 获取应用数据目录（优先环境变量 `FRP_CONSOLE_DATA_DIR` 供隔离测试，默认 Windows `%LOCALAPPDATA%\frp-console-v2`）
pub fn data_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("FRP_CONSOLE_DATA_DIR")
        && !custom.trim().is_empty()
    {
        return PathBuf::from(custom);
    }
    if let Some(base) = dirs::data_local_dir() {
        return base.join("frp-console-v2");
    }
    PathBuf::from(".frp-console-v2")
}

pub fn settings_file() -> PathBuf {
    data_dir().join("settings.json")
}

pub fn secrets_file() -> PathBuf {
    data_dir().join("secrets.json")
}

pub fn connection_dir(conn_id: &str) -> PathBuf {
    data_dir().join("connections").join(sanitize_id(conn_id))
}

pub fn connection_config_path(conn_id: &str) -> PathBuf {
    connection_dir(conn_id).join("frpc.toml")
}

pub fn connection_log_path(conn_id: &str) -> PathBuf {
    connection_dir(conn_id).join("frpc.log")
}

fn sanitize_id(raw: &str) -> String {
    let clean: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if clean.is_empty() {
        "default".into()
    } else {
        clean
    }
}

/// 自动发现本机可用的 `frpc`（优先应用内置 resources / macOS .app Resources / Linux /usr/share，其次系统 PATH）
pub fn discover_frpc_binary() -> Option<String> {
    let bin_name = if cfg!(windows) { "frpc.exe" } else { "frpc" };
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        candidates.push(dir.join(bin_name));
        candidates.push(dir.join("resources").join("frpc").join(bin_name));
        // macOS .app bundle: Contents/MacOS/frp-console -> Contents/Resources/frpc/frpc
        if let Some(parent) = dir.parent() {
            candidates.push(parent.join("Resources").join("frpc").join(bin_name));
        }
    }
    #[cfg(target_os = "linux")]
    {
        candidates.push(PathBuf::from("/usr/share/frp-console/frpc/frpc"));
        candidates.push(PathBuf::from("/usr/local/bin/frpc"));
    }
    #[cfg(windows)]
    if let Some(local_app) = dirs::data_local_dir() {
        candidates.push(
            local_app
                .join("Programs")
                .join("FRP-Console-v2")
                .join("resources")
                .join("frpc")
                .join(bin_name),
        );
        candidates.push(
            local_app
                .join("Programs")
                .join("FRP-Console")
                .join("resources")
                .join("frpc")
                .join(bin_name),
        );
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for part in std::env::split_paths(&path_var) {
            candidates.push(part.join(bin_name));
        }
    }
    for path in candidates {
        if path.is_file() {
            return Some(path.to_string_lossy().into_owned());
        }
    }
    None
}

/// 原子写文件（写独立临时文件后替换，防断电/崩溃或并发写坏配置）
pub fn write_atomic(path: &Path, content: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).with_context(|| format!("创建目录失败: {}", parent.display()))?;
    }
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config");
    let tmp = path.with_file_name(format!("{}.{}.tmp", file_name, std::process::id()));
    fs::write(&tmp, content).with_context(|| format!("写入临时文件失败: {}", tmp.display()))?;
    if fs::rename(&tmp, path).is_err() {
        // Windows 下目标文件已存在时 rename 会失败：先删旧再替换；若仍失败则清理临时文件
        if path.exists() {
            let _ = fs::remove_file(path);
        }
        if let Err(e) = fs::rename(&tmp, path) {
            let _ = fs::remove_file(&tmp);
            return Err(e).with_context(|| format!("原子替换文件失败: {}", path.display()));
        }
    }
    Ok(())
}

pub fn load_settings() -> AppSettings {
    let path = settings_file();
    let Ok(raw) = fs::read_to_string(&path) else {
        return AppSettings::default();
    };
    let mut cfg: AppSettings = serde_json::from_str(&raw).unwrap_or_default();
    if cfg.frpc_path.trim().is_empty() {
        cfg.frpc_path = discover_frpc_binary().unwrap_or_default();
    }
    cfg
}

pub fn save_settings(settings: &AppSettings) -> Result<()> {
    let json = serde_json::to_string_pretty(settings)?;
    write_atomic(&settings_file(), json.as_bytes())
}

/// 分配下一个严格递增且不冲突的服务器节点 ID（c-1 起，避免删除旧节点后产生 ID 冲突或复用残留配置）
pub fn next_connection_id(connections: &[ServerConnection]) -> String {
    let max_num = connections
        .iter()
        .filter_map(|c| c.id.strip_prefix("c-").and_then(|s| s.parse::<u32>().ok()))
        .max()
        .unwrap_or(0);
    let mut n = max_num.saturating_add(1);
    loop {
        let candidate = format!("c-{}", n);
        if !connections.iter().any(|c| c.id == candidate) {
            return candidate;
        }
        n = n.saturating_add(1);
    }
}

/// 分配下一个未被占用的本地 frpc 管理端口（7400 起）
pub fn next_admin_port(connections: &[ServerConnection]) -> u16 {
    let used: Vec<u16> = connections.iter().map(|c| c.admin_port).collect();
    for p in 7400..7500 {
        if !used.contains(&p) {
            return p;
        }
    }
    7499
}

// ---------------- Windows DPAPI 凭据加密存储 ----------------

#[cfg(windows)]
fn dpapi_protect(plain: &[u8]) -> Result<Vec<u8>> {
    use std::ptr;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData,
    };

    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: plain.len() as u32,
        pbData: plain.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };
    let ok = unsafe {
        CryptProtectData(
            &in_blob,
            ptr::null(),
            ptr::null(),
            ptr::null_mut(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 {
        anyhow::bail!("Windows DPAPI 加密失败");
    }
    let slice = unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) };
    let out = slice.to_vec();
    unsafe {
        LocalFree(out_blob.pbData as _);
    }
    Ok(out)
}

#[cfg(windows)]
fn dpapi_unprotect(cipher: &[u8]) -> Result<Vec<u8>> {
    use std::ptr;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptUnprotectData,
    };

    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: cipher.len() as u32,
        pbData: cipher.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };
    let ok = unsafe {
        CryptUnprotectData(
            &in_blob,
            ptr::null_mut(),
            ptr::null(),
            ptr::null_mut(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 {
        anyhow::bail!("Windows DPAPI 解密失败");
    }
    let slice = unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) };
    let out = slice.to_vec();
    unsafe {
        LocalFree(out_blob.pbData as _);
    }
    Ok(out)
}

#[cfg(not(windows))]
fn dpapi_protect(plain: &[u8]) -> Result<Vec<u8>> {
    Ok(plain.to_vec())
}

#[cfg(not(windows))]
fn dpapi_unprotect(cipher: &[u8]) -> Result<Vec<u8>> {
    Ok(cipher.to_vec())
}

pub fn save_ssh_secret(conn_id: &str, password: &str) -> Result<()> {
    let path = secrets_file();
    let mut map: HashMap<String, String> = fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    if password.is_empty() {
        map.remove(conn_id);
    } else {
        let encrypted = dpapi_protect(password.as_bytes())?;
        map.insert(conn_id.to_string(), B64.encode(encrypted));
    }
    write_atomic(&path, serde_json::to_string_pretty(&map)?.as_bytes())
}

pub fn read_ssh_secret(conn_id: &str) -> Option<String> {
    let raw = fs::read_to_string(secrets_file()).ok()?;
    let map: HashMap<String, String> = serde_json::from_str(&raw).ok()?;
    let b64 = map.get(conn_id)?;
    let cipher = B64.decode(b64).ok()?;
    let plain = dpapi_unprotect(&cipher).ok()?;
    String::from_utf8(plain).ok()
}

/// 在系统文件资源管理器中打开目录
pub fn open_dir_in_explorer(dir: &Path) -> Result<()> {
    let _ = fs::create_dir_all(dir);
    #[cfg(windows)]
    {
        std::process::Command::new("explorer.exe")
            .arg(dir)
            .spawn()
            .context("打开目录失败")?;
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(dir)
            .spawn()
            .context("打开 Finder 失败")?;
    }
    #[cfg(target_os = "linux")]
    {
        std::process::Command::new("xdg-open")
            .arg(dir)
            .spawn()
            .context("打开文件管理器失败")?;
    }
    Ok(())
}

/// 在系统默认浏览器中打开 URL
pub fn open_url_in_browser(url: &str) -> Result<()> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        anyhow::bail!("URL 为空");
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("cmd")
            .args(["/C", "start", "", trimmed])
            .creation_flags(0x0800_0000)
            .spawn()
            .context("唤起默认浏览器失败")?;
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(trimmed)
            .spawn()
            .context("唤起默认浏览器失败")?;
    }
    #[cfg(target_os = "linux")]
    {
        std::process::Command::new("xdg-open")
            .arg(trimmed)
            .spawn()
            .context("唤起默认浏览器失败")?;
    }
    Ok(())
}

/// 配置或取消开机自启（Windows: HKCU Run / macOS: LaunchAgents / Linux: XDG autostart，均无需管理员权限）
pub fn set_launch_at_login(enabled: bool) -> Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
        const VALUE_NAME: &str = "FRP-Console-v2";
        let mut cmd = std::process::Command::new("reg");
        cmd.creation_flags(0x0800_0000);
        if enabled {
            let exe = std::env::current_exe().context("获取当前可执行文件路径失败")?;
            let val = format!("\"{}\"", exe.display());
            let out = cmd
                .args(["add", RUN_KEY, "/v", VALUE_NAME, "/t", "REG_SZ", "/d", &val, "/f"])
                .output()
                .context("写入开机自启注册表失败")?;
            if !out.status.success() {
                anyhow::bail!("写入开机自启失败: {}", String::from_utf8_lossy(&out.stderr));
            }
        } else {
            let _ = cmd
                .args(["delete", RUN_KEY, "/v", VALUE_NAME, "/f"])
                .output();
        }
    }
    #[cfg(target_os = "macos")]
    {
        let plist = dirs::home_dir()
            .context("无法定位用户目录")?
            .join("Library")
            .join("LaunchAgents")
            .join("cn.theysh.frp-console.plist");
        if enabled {
            let exe = std::env::current_exe().context("获取当前可执行文件路径失败")?;
            let body = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>cn.theysh.frp-console</string>
  <key>ProgramArguments</key><array><string>{}</string></array>
  <key>RunAtLoad</key><true/>
</dict>
</plist>
"#,
                exe.display()
            );
            write_atomic(&plist, body.as_bytes())?;
        } else if plist.exists() {
            let _ = fs::remove_file(&plist);
        }
    }
    #[cfg(target_os = "linux")]
    {
        let desktop = dirs::config_dir()
            .context("无法定位 XDG 配置目录")?
            .join("autostart")
            .join("frp-console.desktop");
        if enabled {
            let exe = std::env::current_exe().context("获取当前可执行文件路径失败")?;
            let body = format!(
                "[Desktop Entry]\nType=Application\nName=FRP Console\nExec={}\nX-GNOME-Autostart-enabled=true\n",
                exe.display()
            );
            write_atomic(&desktop, body.as_bytes())?;
        } else if desktop.exists() {
            let _ = fs::remove_file(&desktop);
        }
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        let _ = enabled;
    }
    Ok(())
}

/// 查询当前是否已开启开机自启（跨平台）
pub fn is_launch_at_login_enabled() -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
        const VALUE_NAME: &str = "FRP-Console-v2";
        std::process::Command::new("reg")
            .args(["query", RUN_KEY, "/v", VALUE_NAME])
            .creation_flags(0x0800_0000)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }
    #[cfg(target_os = "macos")]
    {
        dirs::home_dir()
            .map(|h| {
                h.join("Library")
                    .join("LaunchAgents")
                    .join("cn.theysh.frp-console.plist")
                    .is_file()
            })
            .unwrap_or(false)
    }
    #[cfg(target_os = "linux")]
    {
        dirs::config_dir()
            .map(|c| c.join("autostart").join("frp-console.desktop").is_file())
            .unwrap_or(false)
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_conn(id: &str, admin_port: u16) -> ServerConnection {
        ServerConnection {
            id: id.into(),
            name: id.into(),
            host: "127.0.0.1".into(),
            ssh_port: 22,
            ssh_user: "root".into(),
            frp_port: 7000,
            auth_token: String::new(),
            admin_port,
            admin_user: "admin".into(),
            admin_password: "pw".into(),
            vhost_http_port: 8080,
            gateway_mode: crate::models::GatewayMode::ManagedCaddy,
            caddy_synced_domains: vec![],
            enabled: true,
            tunnel_running: false,
        }
    }

    #[test]
    fn dpapi_roundtrip() {
        let secret = "my-super-secret-ssh-pass-2026";
        let enc = dpapi_protect(secret.as_bytes()).expect("protect");
        let dec = dpapi_unprotect(&enc).expect("unprotect");
        assert_eq!(String::from_utf8(dec).unwrap(), secret);
    }

    #[test]
    fn next_connection_id_never_collides_after_delete() {
        assert_eq!(next_connection_id(&[]), "c-1");

        let two = vec![dummy_conn("c-1", 7400), dummy_conn("c-2", 7401)];
        assert_eq!(next_connection_id(&two), "c-3");

        // 删除 c-1 后仅剩 c-2：必须分配 c-3，绝不能碰撞覆盖 c-2
        let after_delete_first = vec![dummy_conn("c-2", 7401)];
        assert_eq!(next_connection_id(&after_delete_first), "c-3");

        // 含非标准 ID 与跳跃编号时取最大编号 + 1
        let mixed = vec![dummy_conn("custom", 7400), dummy_conn("c-5", 7401)];
        assert_eq!(next_connection_id(&mixed), "c-6");
    }

    #[test]
    fn next_admin_port_skips_used_and_reuses_gap() {
        assert_eq!(next_admin_port(&[]), 7400);
        let used = vec![dummy_conn("c-1", 7400), dummy_conn("c-2", 7401)];
        assert_eq!(next_admin_port(&used), 7402);
        let gap = vec![dummy_conn("c-2", 7401)];
        assert_eq!(next_admin_port(&gap), 7400);
    }

    #[test]
    fn sanitize_id_blocks_path_traversal() {
        assert_eq!(sanitize_id("../c-1/../../etc"), "c-1etc");
        assert_eq!(sanitize_id("   "), "default");
        assert_eq!(sanitize_id("c-12_ok"), "c-12_ok");
    }
}
