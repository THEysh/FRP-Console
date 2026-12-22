use std::collections::BTreeSet;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use russh::ChannelMsg;
use russh::client::{self, Config, Handler};
use russh::keys::PublicKeyOrCertificate;

use crate::models::{GatewayMode, ProxyItem, ServerConnection};

#[derive(Debug, Clone)]
pub struct SshOutput {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: u32,
}

#[derive(Debug, Clone)]
pub struct RemoteGatewayReport {
    pub frps_running: bool,
    pub port443_owner: String,
    pub gateway_mode: GatewayMode,
    pub caddy_domains: Vec<String>,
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

/// 同步包装器：在轻量单线程 Tokio 运行时中执行单次 SSH 命令（不阻塞 GPUI 主线程，由调用方在后台线程调用）
pub fn ssh_exec(
    host: &str,
    port: u16,
    user: &str,
    password: &str,
    command: &str,
    timeout_secs: u64,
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
    ))
}

async fn ssh_exec_async(
    host: &str,
    port: u16,
    user: &str,
    password: &str,
    command: &str,
    timeout: Duration,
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

    let mut channel = handle.channel_open_session().await.context("打开 SSH 会话通道失败")?;
    channel.exec(true, command).await.context("执行远端命令失败")?;

    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut exit_code = 0u32;

    let read_fut = async {
        while let Some(msg) = channel.wait().await {
            match msg {
                ChannelMsg::Data { data } => stdout.extend_from_slice(&data),
                ChannelMsg::ExtendedData { data, .. } => stderr.extend_from_slice(&data),
                ChannelMsg::ExitStatus { exit_status } => exit_code = exit_status,
                ChannelMsg::Eof | ChannelMsg::Close => break,
                _ => {}
            }
        }
    };
    let _ = tokio::time::timeout(timeout, read_fut).await;
    let _ = handle.disconnect(russh::Disconnect::ByApplication, "", "en").await;

    Ok(SshOutput {
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
        exit_code,
    })
}

/// 单次 SSH RTT 探测服务器 frps 状态、443 占用者与托管 Caddy 已同步域名清单
pub fn inspect_remote_gateway(
    conn: &ServerConnection,
    password: &str,
) -> Result<RemoteGatewayReport> {
    let script = r#"
echo "@@FRPS"
systemctl is-active frps 2>/dev/null || pgrep -x frps >/dev/null && echo active || echo inactive
echo "@@PORT443"
ss -tlnp '( sport = :443 )' 2>/dev/null | tail -n +2 | head -n 3
echo "@@CADDY_MANAGED"
if [ -f /etc/caddy/conf.d/frp-console.caddy ]; then
  echo "YES"
  grep -E '^[a-zA-Z0-9._-]+\s*\{' /etc/caddy/conf.d/frp-console.caddy 2>/dev/null | sed 's/\s*{.*//'
else
  echo "NO"
fi
"#;
    let out = ssh_exec(&conn.host, conn.ssh_port, &conn.ssh_user, password, script, 12)?;
    let mut section = "";
    let mut frps_running = false;
    let mut port443_owner = String::new();
    let mut has_managed = false;
    let mut caddy_domains = Vec::new();

    for line in out.stdout.lines().map(|l| l.trim()) {
        if line.starts_with("@@") {
            section = line;
            continue;
        }
        if line.is_empty() {
            continue;
        }
        match section {
            "@@FRPS" => {
                if line == "active" {
                    frps_running = true;
                }
            }
            "@@PORT443" => {
                if port443_owner.is_empty() {
                    port443_owner = line.to_string();
                }
            }
            "@@CADDY_MANAGED" => {
                if line == "YES" {
                    has_managed = true;
                } else if line != "NO" && line.contains('.') {
                    caddy_domains.push(line.to_ascii_lowercase());
                }
            }
            _ => {}
        }
    }

    let gateway_mode = classify_gateway(&port443_owner, has_managed);
    Ok(RemoteGatewayReport {
        frps_running,
        port443_owner,
        gateway_mode,
        caddy_domains,
    })
}

/// 单次原子 SSH 同步 Caddy 路由（备份 + 写入 + caddy validate + 失败自动回滚 + reload）
pub fn sync_caddy_over_ssh(
    conn: &ServerConnection,
    password: &str,
    routes: &[(String, u16)],
) -> Result<Vec<String>> {
    let (content, domains) = render_caddyfile(routes);
    let b64 = B64.encode(content.as_bytes());
    let script = format!(
        r#"set +e
SUDO=""
if [ "$(id -u)" -ne 0 ]; then SUDO="sudo"; fi
$SUDO mkdir -p /etc/caddy/conf.d
HAD_PREV=0
if [ -f /etc/caddy/conf.d/frp-console.caddy ]; then
  HAD_PREV=1
  $SUDO cp -p /etc/caddy/conf.d/frp-console.caddy /tmp/frp-console-caddy.prev 2>/dev/null || true
fi
printf '%s' '{}' | base64 -d > /tmp/frp-console-caddy.conf
if ! $SUDO install -m 644 /tmp/frp-console-caddy.conf /etc/caddy/conf.d/frp-console.caddy; then
  rm -f /tmp/frp-console-caddy.conf /tmp/frp-console-caddy.prev 2>/dev/null
  echo "@@FAIL:写入 /etc/caddy/conf.d/frp-console.caddy 失败"
  exit 1
fi
rm -f /tmp/frp-console-caddy.conf 2>/dev/null || true
VAL_OUT=$($SUDO caddy validate --config /etc/caddy/Caddyfile 2>&1); VAL_RC=$?
if [ "$VAL_RC" -ne 0 ]; then
  if [ "$HAD_PREV" = 1 ]; then
    $SUDO cp -p /tmp/frp-console-caddy.prev /etc/caddy/conf.d/frp-console.caddy 2>/dev/null || true
  else
    $SUDO rm -f /etc/caddy/conf.d/frp-console.caddy 2>/dev/null || true
  fi
  rm -f /tmp/frp-console-caddy.prev 2>/dev/null || true
  echo "@@FAIL:Caddy 配置校验失败（已回滚）：$VAL_OUT"
  exit 2
fi
rm -f /tmp/frp-console-caddy.prev 2>/dev/null || true
REL_OUT=$($SUDO systemctl reload caddy 2>&1 || $SUDO systemctl restart caddy 2>&1); REL_RC=$?
if [ "$REL_RC" -ne 0 ]; then
  echo "@@FAIL:重载 Caddy 失败：$REL_OUT"
  exit 3
fi
echo "@@CADDY_OK"
"#,
        b64
    );

    let out = ssh_exec(&conn.host, conn.ssh_port, &conn.ssh_user, password, &script, 25)?;
    if out.stdout.contains("@@CADDY_OK") {
        return Ok(domains);
    }
    if let Some(idx) = out.stdout.find("@@FAIL:") {
        anyhow::bail!("{}", out.stdout[idx + 7..].trim());
    }
    anyhow::bail!("同步 Caddy 失败: {} {}", out.stdout.trim(), out.stderr.trim())
}

/// 拉取远端 systemd 日志（`frps` 或 `caddy`）
pub fn fetch_remote_logs(
    conn: &ServerConnection,
    password: &str,
    unit: &str,
    lines: usize,
) -> Result<Vec<String>> {
    let safe_unit = if unit == "caddy" { "caddy" } else { "frps" };
    let cmd = format!(
        "journalctl -u {} -n {} --no-pager 2>&1 || tail -n {} /var/log/{}.log 2>&1",
        safe_unit, lines, lines, safe_unit
    );
    let out = ssh_exec(&conn.host, conn.ssh_port, &conn.ssh_user, password, &cmd, 10)?;
    Ok(out.stdout.lines().map(|l| l.to_string()).collect())
}

/// 渲染托管 Caddy 配置（`/etc/caddy/conf.d/frp-console.caddy`）：去重排序、过滤通配符
pub fn render_caddyfile(routes: &[(String, u16)]) -> (String, Vec<String>) {
    let mut seen = BTreeSet::new();
    let mut ordered: Vec<(String, u16)> = Vec::new();
    for (domain, port) in routes {
        let d = domain.trim().to_ascii_lowercase();
        if d.is_empty() || d.contains('*') || d.contains(' ') || !d.contains('.') {
            continue;
        }
        if seen.insert(d.clone()) {
            ordered.push((d, *port));
        }
    }
    ordered.sort_by(|a, b| a.0.cmp(&b.0));

    let mut out = String::from("# 由 FRP-Console v2 自动管理，请勿手工修改\n");
    for (domain, port) in &ordered {
        out.push_str(&format!(
            "\n{} {{\n    reverse_proxy 127.0.0.1:{} {{\n        header_up Host {{http.request.host}}\n        header_up X-Real-IP {{remote_host}}\n    }}\n}}\n",
            domain, port
        ));
    }
    let domains = ordered.into_iter().map(|(d, _)| d).collect();
    (out, domains)
}

/// 收集指定服务器下需要写入 Caddy 的 (域名, 上游端口) 路由列表
pub fn collect_caddy_routes(conn: &ServerConnection, proxies: &[ProxyItem]) -> Vec<(String, u16)> {
    let mut routes = Vec::new();
    let vhost_port = if conn.vhost_http_port == 0 {
        8080
    } else {
        conn.vhost_http_port
    };
    for p in proxies {
        if p.connection_id != conn.id {
            continue;
        }
        for d in &p.custom_domains {
            let clean = d.trim().to_ascii_lowercase();
            if !clean.is_empty() && !clean.contains('*') {
                routes.push((clean, vhost_port));
            }
        }
    }
    routes
}

/// 443 被已有 nginx / 面板占用时的零侵入反代配置片段（一键复制，绝不破坏原配置）
pub fn render_external_gateway_snippet(gateway: &str, domain: &str, vhost_http_port: u16) -> String {
    let d = if domain.trim().is_empty() {
        "example.com"
    } else {
        domain.trim()
    };
    let port = if vhost_http_port == 0 {
        8080
    } else {
        vhost_http_port
    };
    if gateway.eq_ignore_ascii_case("caddy") {
        format!(
            "{} {{\n    reverse_proxy 127.0.0.1:{} {{\n        header_up Host {{http.request.host}}\n    }}\n}}\n",
            d, port
        )
    } else {
        format!(
            "server {{\n    listen 443 ssl http2;\n    server_name {};\n    # ssl_certificate /path/to/fullchain.pem;\n    # ssl_certificate_key /path/to/privkey.pem;\n    location / {{\n        proxy_pass http://127.0.0.1:{};\n        proxy_set_header Host $host;\n        proxy_set_header X-Real-IP $remote_addr;\n        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;\n        proxy_set_header X-Forwarded-Proto $scheme;\n        proxy_http_version 1.1;\n        proxy_set_header Upgrade $http_upgrade;\n        proxy_set_header Connection \"upgrade\";\n    }}\n}}\n",
            d, port
        )
    }
}

/// 替代内置 xterm.js：一键唤起系统 Windows Terminal / PowerShell SSH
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

    #[cfg(not(windows))]
    {
        let _ = (target, port_str);
        Ok(())
    }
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
}
