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

/// 从远端 `frps.toml` 文本中解析 `bindPort`、`vhostHTTPPort`、`auth.token`
pub fn parse_frps_toml_summary(raw: &str) -> (Option<u16>, Option<u16>, Option<String>) {
    let Ok(val) = toml::from_str::<toml::Value>(raw) else {
        return (None, None, None);
    };
    let bind_port = val
        .get("bindPort")
        .and_then(|v| v.as_integer())
        .and_then(|n| u16::try_from(n).ok());
    let vhost_http = val
        .get("vhostHTTPPort")
        .and_then(|v| v.as_integer())
        .and_then(|n| u16::try_from(n).ok());
    let token = val
        .get("auth")
        .and_then(|a| a.get("token"))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    (bind_port, vhost_http, token)
}

/// 单次 SSH RTT 深度体检：OS/架构、frps 安装/运行/版本、frps.toml 配置回填、443 占用与 Caddy 域名清单
pub fn inspect_remote_gateway(
    conn: &ServerConnection,
    password: &str,
) -> Result<RemoteGatewayReport> {
    let t0 = std::time::Instant::now();
    let script = r#"
echo "@@OS"
OS_NAME=$(grep '^PRETTY_NAME=' /etc/os-release 2>/dev/null | head -n1 | cut -d= -f2- | tr -d '"')
ARCH=$(uname -m 2>/dev/null || echo unknown)
echo "${OS_NAME:-Linux} · ${ARCH}"
echo "@@FRPS_BIN"
FRPS_BIN=$(command -v frps 2>/dev/null || ([ -x /usr/local/bin/frps ] && echo /usr/local/bin/frps) || true)
if [ -n "$FRPS_BIN" ]; then
  echo "YES"
  "$FRPS_BIN" -v 2>/dev/null | head -n1 || true
else
  echo "NO"
fi
echo "@@FRPS_ACTIVE"
if systemctl is-active --quiet frps 2>/dev/null || pgrep -x frps >/dev/null 2>&1; then
  echo "active"
else
  echo "inactive"
fi
echo "@@PORT443"
ss -tlnp '( sport = :443 )' 2>/dev/null | tail -n +2 | head -n 3
echo "@@CADDY_MANAGED"
if [ -f /etc/caddy/conf.d/frp-console.caddy ]; then
  echo "YES"
  grep -E '^[a-zA-Z0-9._-]+\s*\{' /etc/caddy/conf.d/frp-console.caddy 2>/dev/null | sed 's/\s*{.*//'
else
  echo "NO"
fi
echo "@@FRPS_TOML"
if [ -f /etc/frp/frps.toml ]; then
  cat /etc/frp/frps.toml 2>/dev/null
fi
"#;
    let out = ssh_exec(&conn.host, conn.ssh_port, &conn.ssh_user, password, script, 12)?;
    let ssh_latency_ms = t0.elapsed().as_millis() as u32;

    let mut section = "";
    let mut os_info = String::new();
    let mut frps_installed = false;
    let mut frps_version = String::new();
    let mut frps_running = false;
    let mut port443_owner = String::new();
    let mut has_managed = false;
    let mut caddy_domains = Vec::new();
    let mut frps_toml_lines = Vec::new();

    for raw_line in out.stdout.lines() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with("@@") {
            section = trimmed;
            continue;
        }
        if section == "@@FRPS_TOML" {
            frps_toml_lines.push(raw_line);
            continue;
        }
        if trimmed.is_empty() {
            continue;
        }
        match section {
            "@@OS" => {
                if os_info.is_empty() {
                    os_info = trimmed.to_string();
                }
            }
            "@@FRPS_BIN" => {
                if trimmed == "YES" {
                    frps_installed = true;
                } else if trimmed != "NO" && frps_version.is_empty() {
                    frps_version = trimmed.to_string();
                }
            }
            "@@FRPS_ACTIVE" => {
                if trimmed == "active" {
                    frps_running = true;
                }
            }
            "@@PORT443" => {
                if port443_owner.is_empty() {
                    port443_owner = trimmed.to_string();
                }
            }
            "@@CADDY_MANAGED" => {
                if trimmed == "YES" {
                    has_managed = true;
                } else if trimmed != "NO" && trimmed.contains('.') {
                    caddy_domains.push(trimmed.to_ascii_lowercase());
                }
            }
            _ => {}
        }
    }

    let remote_frps_toml = frps_toml_lines.join("\n").trim().to_string();
    let (remote_bind_port, remote_vhost_http_port, remote_auth_token) =
        parse_frps_toml_summary(&remote_frps_toml);
    let gateway_mode = classify_gateway(&port443_owner, has_managed);

    Ok(RemoteGatewayReport {
        ssh_latency_ms,
        os_info: if os_info.is_empty() {
            "Linux".into()
        } else {
            os_info
        },
        frps_installed,
        frps_running,
        frps_version,
        remote_bind_port,
        remote_vhost_http_port,
        remote_auth_token,
        remote_frps_toml,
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

/// 渲染标准 `frps.toml`（供裸机一键部署使用）
pub fn render_frps_toml(frp_port: u16, auth_token: &str, vhost_http_port: u16) -> String {
    let mut out = String::new();
    out.push_str("# 由 FRP-Console v2 自动生成\n");
    out.push_str(&format!("bindPort = {}\n", if frp_port == 0 { 7000 } else { frp_port }));
    if vhost_http_port > 0 {
        out.push_str(&format!("vhostHTTPPort = {}\n", vhost_http_port));
    }
    if !auth_token.trim().is_empty() {
        out.push_str("\nauth.method = \"token\"\n");
        out.push_str(&format!("auth.token = {:?}\n", auth_token.trim()));
    }
    out.push_str("\nlog.level = \"info\"\nlog.maxDays = 3\n");
    out
}

/// 裸机一键安装与启用 Caddy（仅在 80/443 空闲或已由本软件托管时执行，绝不覆盖已有 nginx/面板）
pub fn install_caddy_over_ssh(
    conn: &ServerConnection,
    password: &str,
    routes: &[(String, u16)],
) -> Result<Vec<String>> {
    let rep = inspect_remote_gateway(conn, password)?;
    if rep.gateway_mode == GatewayMode::ExternalGateway {
        anyhow::bail!(
            "服务器 443 已被其它服务占用（{}），为保护现有业务已拒绝安装 Caddy，请改用「外部网关共存」",
            rep.port443_owner
        );
    }

    let install_script = r#"set -e
SUDO=""
if [ "$(id -u)" -ne 0 ]; then SUDO="sudo"; fi
if ! command -v caddy >/dev/null 2>&1; then
  if command -v apt-get >/dev/null 2>&1; then
    $SUDO apt-get update -qq && $SUDO DEBIAN_FRONTEND=noninteractive apt-get install -y -qq caddy
  elif command -v dnf >/dev/null 2>&1; then
    $SUDO dnf install -y -q caddy
  elif command -v yum >/dev/null 2>&1; then
    $SUDO yum install -y -q caddy
  else
    echo "@@INSTALL_FAIL:未找到 apt/dnf/yum，请手动安装 Caddy"
    exit 1
  fi
fi
$SUDO mkdir -p /etc/caddy/conf.d
if ! grep -q "import /etc/caddy/conf.d/\*.caddy" /etc/caddy/Caddyfile 2>/dev/null; then
  printf '# 由 FRP-Console v2 初始化\nimport /etc/caddy/conf.d/*.caddy\n' | $SUDO tee /etc/caddy/Caddyfile >/dev/null
fi
if [ ! -f /etc/caddy/conf.d/frp-console.caddy ]; then
  printf '# 由 FRP-Console v2 自动管理\n' | $SUDO tee /etc/caddy/conf.d/frp-console.caddy >/dev/null
fi
if command -v ufw >/dev/null 2>&1; then
  $SUDO ufw allow 80/tcp >/dev/null 2>&1 || true
  $SUDO ufw allow 443/tcp >/dev/null 2>&1 || true
elif command -v firewall-cmd >/dev/null 2>&1; then
  $SUDO firewall-cmd --permanent --add-port=80/tcp --add-port=443/tcp >/dev/null 2>&1 || true
  $SUDO firewall-cmd --reload >/dev/null 2>&1 || true
fi
$SUDO systemctl enable --now caddy >/dev/null 2>&1 || true
echo "@@CADDY_INSTALLED"
"#;
    let out = ssh_exec(
        &conn.host,
        conn.ssh_port,
        &conn.ssh_user,
        password,
        install_script,
        120,
    )?;
    if !out.stdout.contains("@@CADDY_INSTALLED") {
        anyhow::bail!(
            "安装 Caddy 失败: {} {}",
            out.stdout.trim(),
            out.stderr.trim()
        );
    }
    sync_caddy_over_ssh(conn, password, routes)
}

/// 裸机一键部署 `frps`（自动识别 amd64/arm64、写入 /etc/frp/frps.toml、注册 systemd、放行端口）
pub fn bootstrap_frps_over_ssh(conn: &ServerConnection, password: &str) -> Result<String> {
    let frp_port = if conn.frp_port == 0 { 7000 } else { conn.frp_port };
    let vhost_port = if conn.vhost_http_port == 0 {
        8080
    } else {
        conn.vhost_http_port
    };
    let toml_text = render_frps_toml(frp_port, &conn.auth_token, vhost_port);
    let toml_b64 = B64.encode(toml_text.as_bytes());

    let script = format!(
        r#"set -e
SUDO=""
if [ "$(id -u)" -ne 0 ]; then SUDO="sudo"; fi
ARCH=$(uname -m)
case "$ARCH" in
  x86_64|amd64) FRP_ARCH="amd64" ;;
  aarch64|arm64) FRP_ARCH="arm64" ;;
  *) echo "@@FAIL:不支持的架构 $ARCH"; exit 1 ;;
esac
VER="0.61.0"
if [ ! -x /usr/local/bin/frps ]; then
  TMPD=$(mktemp -d)
  URL="https://github.com/fatedier/frp/releases/download/v${{VER}}/frp_${{VER}}_linux_${{FRP_ARCH}}.tar.gz"
  MIRROR="https://gh-proxy.com/${{URL}}"
  if command -v curl >/dev/null 2>&1; then
    curl -fsSL --connect-timeout 15 --max-time 90 "$MIRROR" -o "$TMPD/frp.tgz" || curl -fsSL --connect-timeout 15 --max-time 90 "$URL" -o "$TMPD/frp.tgz"
  elif command -v wget >/dev/null 2>&1; then
    wget -qO "$TMPD/frp.tgz" "$MIRROR" || wget -qO "$TMPD/frp.tgz" "$URL"
  else
    echo "@@FAIL:服务器缺少 curl/wget"
    exit 1
  fi
  tar -xzf "$TMPD/frp.tgz" -C "$TMPD"
  $SUDO install -m 755 "$TMPD/frp_${{VER}}_linux_${{FRP_ARCH}}/frps" /usr/local/bin/frps
  rm -rf "$TMPD"
fi
$SUDO mkdir -p /etc/frp
printf '%s' '{}' | base64 -d | $SUDO tee /etc/frp/frps.toml >/dev/null
cat <<'EOF' | $SUDO tee /etc/systemd/system/frps.service >/dev/null
[Unit]
Description=FRP Server (managed by FRP-Console v2)
After=network.target

[Service]
Type=simple
Restart=on-failure
RestartSec=3s
ExecStart=/usr/local/bin/frps -c /etc/frp/frps.toml

[Install]
WantedBy=multi-user.target
EOF
if command -v ufw >/dev/null 2>&1; then
  $SUDO ufw allow {}/tcp >/dev/null 2>&1 || true
elif command -v firewall-cmd >/dev/null 2>&1; then
  $SUDO firewall-cmd --permanent --add-port={}/tcp >/dev/null 2>&1 || true
  $SUDO firewall-cmd --reload >/dev/null 2>&1 || true
fi
$SUDO systemctl daemon-reload
$SUDO systemctl enable --now frps
$SUDO systemctl restart frps
sleep 1
STATUS=$($SUDO systemctl is-active frps 2>/dev/null || echo unknown)
echo "@@FRPS_BOOT_OK:$STATUS"
"#,
        toml_b64, frp_port, frp_port
    );

    let out = ssh_exec(
        &conn.host,
        conn.ssh_port,
        &conn.ssh_user,
        password,
        &script,
        150,
    )?;
    if let Some(idx) = out.stdout.find("@@FRPS_BOOT_OK:") {
        let st = out.stdout[idx + 15..].lines().next().unwrap_or("active").trim();
        return Ok(st.to_string());
    }
    if let Some(idx) = out.stdout.find("@@FAIL:") {
        anyhow::bail!("{}", out.stdout[idx + 7..].trim());
    }
    anyhow::bail!(
        "一键部署 frps 失败: {} {}",
        out.stdout.trim(),
        out.stderr.trim()
    )
}

/// 控制远端 frps 服务（restart / stop / start）
pub fn control_frps_over_ssh(
    conn: &ServerConnection,
    password: &str,
    action: &str,
) -> Result<String> {
    let safe_act = match action {
        "start" | "stop" | "restart" => action,
        _ => "restart",
    };
    let cmd = format!(
        "SUDO=\"\"; [ \"$(id -u)\" -ne 0 ] && SUDO=\"sudo\"; $SUDO systemctl {} frps && $SUDO systemctl is-active frps || true",
        safe_act
    );
    let out = ssh_exec(&conn.host, conn.ssh_port, &conn.ssh_user, password, &cmd, 15)?;
    Ok(out.stdout.lines().last().unwrap_or("ok").trim().to_string())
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
            if Command::new(term).args(&args).spawn().is_ok() {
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
}
