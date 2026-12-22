use std::collections::HashMap;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use serde::Deserialize;

use crate::config::ensure_config_exists;
use crate::models::ServerConnection;
use crate::settings::{connection_config_path, connection_dir};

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

/// 多连接 `frpc` 子进程管理器（每条连接一个独立进程与管理端口）
#[derive(Default)]
pub struct FrpcManager {
    children: HashMap<String, Child>,
}

impl FrpcManager {
    pub fn new() -> Self {
        Self::default()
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

        let mut cmd = Command::new(bin);
        cmd.arg("-c")
            .arg(&cfg_path)
            .current_dir(&work_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // 不继承系统代理环境变量，防止 frp 握手被本机 HTTP 代理拦截
        for key in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "http_proxy", "https_proxy", "all_proxy"] {
            cmd.env_remove(key);
        }
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        let child = cmd
            .spawn()
            .with_context(|| format!("启动 frpc 失败（{}）", bin.display()))?;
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
