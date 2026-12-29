mod frps;
mod gateway;

pub use frps::{
    bootstrap_frps_over_ssh_with_progress, control_frps_over_ssh, fetch_remote_logs,
    parse_frps_toml_summary, render_frps_toml, uninstall_frps_over_ssh_with_progress,
};
pub use gateway::{
    CaddySyncOutcome, collect_caddy_routes, compute_removed_domains,
    find_unmanaged_remote_domains, inspect_remote_gateway, install_caddy_over_ssh_with_progress,
    render_caddyfile, render_external_gateway_snippet, sync_caddy_over_ssh,
    uninstall_caddy_over_ssh_with_progress,
};

use std::process::Command;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU32, Ordering},
};
use std::time::Duration;

use anyhow::{Context, Result};
use russh::ChannelMsg;
use russh::client::{self, Config, Handler};
use russh::keys::PublicKeyOrCertificate;

use crate::models::GatewayMode;

#[derive(Debug, Clone)]
pub struct SshOutput {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: u32,
}

#[derive(Debug, Clone)]
pub struct RemoteGatewayReport {
    pub ssh_latency_ms: u32,
    pub os_info: String,
    pub frps_installed: bool,
    pub frps_running: bool,
    pub frps_version: String,
    pub remote_bind_port: Option<u16>,
    pub remote_vhost_http_port: Option<u16>,
    pub remote_auth_token: Option<String>,
    pub remote_frps_toml: String,
    pub port443_owner: String,
    pub gateway_mode: GatewayMode,
    pub caddy_domains: Vec<String>,
}

/// 远端 SSH 运维操作（部署 / 安装 / 卸载）实时分步进度句柄（后台线程写入，UI 150ms 只读轮询）
pub struct RemoteOpProgress {
    pub conn_id: String,
    pub title: String,
    pub step: AtomicU32,
    pub total_steps: AtomicU32,
    stage: Mutex<String>,
    last_line: Mutex<String>,
}

impl RemoteOpProgress {
    pub fn new(conn_id: impl Into<String>, title: impl Into<String>, total_steps: u32) -> Self {
        Self {
            conn_id: conn_id.into(),
            title: title.into(),
            step: AtomicU32::new(0),
            total_steps: AtomicU32::new(total_steps.max(1)),
            stage: Mutex::new("正在建立 SSH 连接…".into()),
            last_line: Mutex::new(String::new()),
        }
    }

    pub fn set_step(&self, step: u32, total: u32, stage: impl Into<String>) {
        self.step.store(step, Ordering::Relaxed);
        if total > 0 {
            self.total_steps.store(total, Ordering::Relaxed);
        }
        if let Ok(mut g) = self.stage.lock() {
            *g = stage.into();
        }
    }

    pub fn set_last_line(&self, line: impl Into<String>) {
        if let Ok(mut g) = self.last_line.lock() {
            *g = line.into();
        }
    }

    /// 返回 `(当前步骤, 总步骤, 当前阶段文案, 最新终端回显)`
    pub fn snapshot(&self) -> (u32, u32, String, String) {
        let s = self.step.load(Ordering::Relaxed);
        let t = self.total_steps.load(Ordering::Relaxed).max(1);
        let stage = self.stage.lock().map(|g| g.clone()).unwrap_or_default();
        let line = self.last_line.lock().map(|g| g.clone()).unwrap_or_default();
        (s, t, stage, line)
    }

    /// 解析远端输出行：遇到 `@@STEP:cur/total:label` 更新阶段，普通输出更新终端回显
    pub fn ingest_output_line(&self, raw_line: &str) {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            return;
        }
        if let Some((cur, total, label)) = parse_step_marker(trimmed) {
            self.set_step(cur, total, label);
        } else if !trimmed.starts_with("@@") {
            self.set_last_line(trimmed);
        }
    }
}

/// 解析 `@@STEP:2/5:下载 frps 0.61.0` 格式的结构化进度标记
pub fn parse_step_marker(line: &str) -> Option<(u32, u32, String)> {
    let rest = line.strip_prefix("@@STEP:")?;
    let (nums, label) = rest.split_once(':')?;
    let (cur_s, total_s) = nums.split_once('/')?;
    let cur = cur_s.trim().parse::<u32>().ok()?;
    let total = total_s.trim().parse::<u32>().ok()?;
    if total == 0 {
        return None;
    }
    Some((cur.min(total), total, label.trim().to_string()))
}

struct SimpleSshHandler;

impl Handler for SimpleSshHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        _server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        Ok(true)
    }
}

/// 同步包装器：在轻量单线程 Tokio 运行时中执行单次 SSH 命令（不阻塞 GPUI 主线程）
pub fn ssh_exec(
    host: &str,
    port: u16,
    user: &str,
    password: &str,
    command: &str,
    timeout_secs: u64,
) -> Result<SshOutput> {
    ssh_exec_stream(host, port, user, password, command, timeout_secs, None)
}

/// 流式 SSH 执行：实时将远端逐行输出喂给 `RemoteOpProgress`，让 UI 展示步骤进度条
pub fn ssh_exec_stream(
    host: &str,
    port: u16,
    user: &str,
    password: &str,
    command: &str,
    timeout_secs: u64,
    progress: Option<Arc<RemoteOpProgress>>,
) -> Result<SshOutput> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("初始化 SSH 异步运行时失败")?;
    rt.block_on(ssh_exec_async(
        host,
        port,
        user,
        password,
        command,
        Duration::from_secs(timeout_secs),
        progress,
    ))
}

async fn ssh_exec_async(
    host: &str,
    port: u16,
    user: &str,
    password: &str,
    command: &str,
    timeout: Duration,
    progress: Option<Arc<RemoteOpProgress>>,
) -> Result<SshOutput> {
    let config = Arc::new(Config {
        inactivity_timeout: Some(timeout),
        ..Default::default()
    });
    let mut handle = tokio::time::timeout(
        timeout,
        client::connect(config, (host, port), SimpleSshHandler),
    )
    .await
    .context("SSH 连接超时")?
    .context("SSH 握手失败")?;

    let auth = handle
        .authenticate_password(user, password)
        .await
        .context("SSH 密码认证失败")?;
    if !auth.success() {
        anyhow::bail!("SSH 用户名或密码错误");
    }

    let mut channel = handle
        .channel_open_session()
        .await
        .context("打开 SSH 会话通道失败")?;
    channel.exec(true, command).await.context("执行远端命令失败")?;

    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut pending_line = String::new();
    let mut exit_code = 0u32;

    let read_fut = async {
        while let Some(msg) = channel.wait().await {
            match msg {
                ChannelMsg::Data { data } => {
                    stdout.extend_from_slice(&data);
                    if let Some(ref prog) = progress {
                        pending_line.push_str(&String::from_utf8_lossy(&data));
                        while let Some(pos) = pending_line.find('\n') {
                            let line = pending_line[..pos].to_string();
                            pending_line.drain(..=pos);
                            prog.ingest_output_line(&line);
                        }
                    }
                }
                ChannelMsg::ExtendedData { data, .. } => {
                    stderr.extend_from_slice(&data);
                    if let Some(ref prog) = progress {
                        let s = String::from_utf8_lossy(&data);
                        if let Some(last) = s.lines().rev().find(|l| !l.trim().is_empty()) {
                            prog.set_last_line(last.trim());
                        }
                    }
                }
                ChannelMsg::ExitStatus { exit_status } => exit_code = exit_status,
                ChannelMsg::Eof | ChannelMsg::Close => break,
                _ => {}
            }
        }
        if let Some(ref prog) = progress
            && !pending_line.trim().is_empty()
        {
            prog.ingest_output_line(&pending_line);
        }
    };
    let _ = tokio::time::timeout(timeout, read_fut).await;
    let _ = handle
        .disconnect(russh::Disconnect::ByApplication, "", "en")
        .await;

    Ok(SshOutput {
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
        exit_code,
    })
}

/// 生成随机强 Token（20 位免混淆字符，用于裸机部署 frps 时自动填充）
pub fn generate_random_token(len: usize) -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    const ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
    let mut seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9e37_79b9_7f4a_7c15);
    seed ^= (std::process::id() as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
    let mut out = String::with_capacity(len);
    for _ in 0..len {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let idx = (seed as usize) % ALPHABET.len();
        out.push(ALPHABET[idx] as char);
    }
    out
}

/// 识别远端单次 RTT 探测输出里的 80/443 网关模式（三档零侵入分类）
pub fn classify_gateway(port_owner: &str, has_managed_caddy_conf: bool) -> GatewayMode {
    let lower = port_owner.to_ascii_lowercase();
    if has_managed_caddy_conf && (lower.contains("caddy") || lower.is_empty()) {
        GatewayMode::ManagedCaddy
    } else if !lower.trim().is_empty() {
        GatewayMode::ExternalGateway
    } else {
        GatewayMode::None
    }
}

/// 一键唤起系统终端进行 SSH 登录
pub fn open_system_ssh_terminal(host: &str, port: u16, user: &str) -> Result<()> {
    let target = format!("{}@{}", user.trim(), host.trim());
    let port_str = port.to_string();

    #[cfg(windows)]
    {
        let wt = Command::new("wt.exe")
            .args(["new-tab", "ssh", "-p", &port_str, &target])
            .spawn();
        if wt.is_ok() {
            return Ok(());
        }
        Command::new("powershell.exe")
            .args([
                "-NoExit",
                "-Command",
                &format!("ssh -p {} {}", port_str, target),
            ])
            .spawn()?;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        let script = format!(
            "tell application \"Terminal\" to do script \"ssh -p {} {}\"",
            port_str, target
        );
        Command::new("osascript").args(["-e", &script]).spawn()?;
        Ok(())
    }

    #[cfg(target_os = "linux")]
    {
        let ssh_cmd = format!("ssh -p {} {}", port_str, target);
        for (term, args) in [
            ("x-terminal-emulator", vec!["-e", &ssh_cmd]),
            ("gnome-terminal", vec!["--", "sh", "-c", &ssh_cmd]),
            ("konsole", vec!["-e", "sh", "-c", &ssh_cmd]),
            ("xterm", vec!["-e", &ssh_cmd]),
        ] {
            if Command::new(term).args(args).spawn().is_ok() {
                return Ok(());
            }
        }
        anyhow::bail!("未找到可用的 Linux 终端模拟器（x-terminal-emulator / gnome-terminal / xterm）")
    }

    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        let _ = (target, port_str);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caddyfile_dedups_and_filters_wildcards() {
        let (conf, doms) = render_caddyfile(&[
            ("*.theysh.cn".into(), 8080),
            ("Finder.Theysh.cn".into(), 8080),
            ("jellyfin.theysh.cn".into(), 8080),
            ("finder.theysh.cn".into(), 8080),
        ]);
        assert_eq!(doms, vec!["finder.theysh.cn", "jellyfin.theysh.cn"]);
        assert!(conf.contains("finder.theysh.cn {"));
        assert!(conf.contains("reverse_proxy 127.0.0.1:8080"));
        assert!(!conf.contains("*.theysh.cn"));
    }

    #[test]
    fn external_gateway_snippet_preserves_host_and_ws() {
        let s = render_external_gateway_snippet("nginx", "app.example.com", 8080);
        assert!(s.contains("server_name app.example.com;"));
        assert!(s.contains("proxy_pass http://127.0.0.1:8080;"));
        assert!(s.contains("proxy_set_header Host $host;"));
    }

    #[test]
    fn frps_toml_includes_bind_vhost_and_token() {
        let t = render_frps_toml(7000, "my-secret", 8080);
        assert!(t.contains("bindPort = 7000"));
        assert!(t.contains("vhostHTTPPort = 8080"));
        assert!(t.contains("auth.token = \"my-secret\""));
        let (bp, vp, tok) = parse_frps_toml_summary(&t);
        assert_eq!(bp, Some(7000));
        assert_eq!(vp, Some(8080));
        assert_eq!(tok.as_deref(), Some("my-secret"));
    }

    #[test]
    fn random_token_has_expected_length() {
        let tok = generate_random_token(20);
        assert_eq!(tok.len(), 20);
        assert!(tok.chars().all(|c| c.is_ascii_alphanumeric()));
    }

    #[test]
    fn remote_op_progress_parses_step_markers_and_lines() {
        let p = RemoteOpProgress::new("c-1", "部署 frps", 5);
        p.ingest_output_line("@@STEP:2/5:下载 frps 0.61.0");
        p.ingest_output_line("  downloading tarball...  ");
        p.ingest_output_line("@@FRPS_BOOT_OK:active");
        let (s, t, stage, line) = p.snapshot();
        assert_eq!(s, 2);
        assert_eq!(t, 5);
        assert_eq!(stage, "下载 frps 0.61.0");
        // @@ 内部标记不得覆盖用户可见终端回显
        assert_eq!(line, "downloading tarball...");
        assert_eq!(parse_step_marker("@@STEP:0/0:bad"), None);
    }

    #[test]
    fn caddy_sync_diff_and_unmanaged_domain_guard_work() {
        let prev = vec![
            "api.theysh.cn".to_string(),
            "finder.theysh.cn".to_string(),
            "jellyfin.theysh.cn".to_string(),
        ];
        let next = vec![
            "finder.theysh.cn".to_string(),
            "jellyfin.theysh.cn".to_string(),
        ];
        // 计算本次将被移除的域名
        assert_eq!(compute_removed_domains(&prev, &next), vec!["api.theysh.cn"]);

        // 若 api.theysh.cn 不在本机 caddy_synced_domains 里（例如手工添加或别机托管），必须识别为未托管域名并拦截
        let local_known = vec!["finder.theysh.cn".to_string()];
        assert_eq!(
            find_unmanaged_remote_domains(&prev, &local_known, &next),
            vec!["api.theysh.cn"]
        );

        // 若 api.theysh.cn 确实是本机曾同步过的代理域名，则允许删除（由 UI 明确提示移除）
        let local_known_all = vec![
            "api.theysh.cn".to_string(),
            "finder.theysh.cn".to_string(),
        ];
        assert!(find_unmanaged_remote_domains(&prev, &local_known_all, &next).is_empty());
    }
}
