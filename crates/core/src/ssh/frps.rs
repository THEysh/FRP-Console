use std::sync::Arc;

use anyhow::Result;
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};

use super::{RemoteOpProgress, ssh_exec, ssh_exec_stream};
use crate::models::ServerConnection;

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
    out.push_str("# 由 FRP Console 自动生成\n");
    out.push_str(&format!(
        "bindPort = {}\n",
        if frp_port == 0 { 7000 } else { frp_port }
    ));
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

/// 裸机一键部署 `frps`（带 5 步流式进度回报：架构识别 → 下载 → 写配置 → 注册 systemd/防火墙 → 启动校验）
pub fn bootstrap_frps_over_ssh_with_progress(
    conn: &ServerConnection,
    password: &str,
    progress: Option<Arc<RemoteOpProgress>>,
) -> Result<String> {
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
echo "@@STEP:1/5:检测服务器 CPU 架构"
ARCH=$(uname -m)
case "$ARCH" in
  x86_64|amd64) FRP_ARCH="amd64" ;;
  aarch64|arm64) FRP_ARCH="arm64" ;;
  *) echo "@@FAIL:不支持的架构 $ARCH"; exit 1 ;;
esac
VER="0.61.0"
echo "@@STEP:2/5:下载并安装 frps ${{VER}} (${{FRP_ARCH}})"
if [ ! -x /usr/local/bin/frps ]; then
  TMPD=$(mktemp -d)
  URL="https://github.com/fatedier/frp/releases/download/v${{VER}}/frp_${{VER}}_linux_${{FRP_ARCH}}.tar.gz"
  MIRROR="https://gh-proxy.com/${{URL}}"
  echo "正在下载 frp_${{VER}}_linux_${{FRP_ARCH}}.tar.gz（镜像加速优先）..."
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
else
  echo "已检测到 /usr/local/bin/frps，跳过下载"
fi
echo "@@STEP:3/5:写入 /etc/frp/frps.toml"
$SUDO mkdir -p /etc/frp
printf '%s' '{}' | base64 -d | $SUDO tee /etc/frp/frps.toml >/dev/null
echo "@@STEP:4/5:注册 systemd 服务并放行防火墙端口"
cat <<'EOF' | $SUDO tee /etc/systemd/system/frps.service >/dev/null
[Unit]
Description=FRP Server (managed by FRP Console)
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
echo "@@STEP:5/5:启动 frps 服务并校验状态"
$SUDO systemctl daemon-reload
$SUDO systemctl enable --now frps
$SUDO systemctl restart frps
sleep 1
STATUS=$($SUDO systemctl is-active frps 2>/dev/null || echo unknown)
echo "@@FRPS_BOOT_OK:$STATUS"
"#,
        toml_b64, frp_port, frp_port
    );

    let out = ssh_exec_stream(
        &conn.host,
        conn.ssh_port,
        &conn.ssh_user,
        password,
        &script,
        150,
        progress,
    )?;
    if let Some(idx) = out.stdout.find("@@FRPS_BOOT_OK:") {
        let st = out.stdout[idx + 15..]
            .lines()
            .next()
            .unwrap_or("active")
            .trim();
        return Ok(st.to_string());
    }
    if let Some(idx) = out.stdout.find("@@FAIL:") {
        anyhow::bail!("{}", out.stdout[idx + 7..].trim());
    }
    anyhow::bail!(
        "{}",
        format!("{} {}", out.stdout.trim(), out.stderr.trim()).trim()
    )
}

/// 远程卸载 `frps`（3 步流式进度：停用服务 → 清理二进制与配置 → 重载 systemd）
pub fn uninstall_frps_over_ssh_with_progress(
    conn: &ServerConnection,
    password: &str,
    progress: Option<Arc<RemoteOpProgress>>,
) -> Result<()> {
    let script = r#"set -e
SUDO=""
if [ "$(id -u)" -ne 0 ]; then SUDO="sudo"; fi
echo "@@STEP:1/3:停止并禁用 frps 服务"
$SUDO systemctl disable --now frps >/dev/null 2>&1 || true
$SUDO pkill -x frps >/dev/null 2>&1 || true
echo "@@STEP:2/3:清理 /usr/local/bin/frps 与配置文件"
$SUDO rm -f /etc/systemd/system/frps.service /usr/local/bin/frps /etc/frp/frps.toml
$SUDO rmdir /etc/frp 2>/dev/null || true
echo "@@STEP:3/3:重载 systemd 守护进程"
$SUDO systemctl daemon-reload >/dev/null 2>&1 || true
echo "@@FRPS_UNINSTALL_OK"
"#;
    let out = ssh_exec_stream(
        &conn.host,
        conn.ssh_port,
        &conn.ssh_user,
        password,
        script,
        45,
        progress,
    )?;
    if out.stdout.contains("@@FRPS_UNINSTALL_OK") {
        return Ok(());
    }
    anyhow::bail!(
        "{}",
        format!("{} {}", out.stdout.trim(), out.stderr.trim()).trim()
    )
}

/// 控制远端 frps 服务（restart / stop / start）；若未安装或启动失败必须明确返回错误，绝不假报成功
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
        r#"SUDO=""
if [ "$(id -u)" -ne 0 ]; then SUDO="sudo"; fi
if ! $SUDO systemctl cat frps >/dev/null 2>&1 && [ ! -x /usr/local/bin/frps ]; then
  echo "@@NOT_INSTALLED"
  exit 12
fi
$SUDO systemctl {act} frps 2>&1
RC=$?
if [ "$RC" -ne 0 ]; then
  echo "@@CTRL_FAIL:$RC"
  exit $RC
fi
STATE=$($SUDO systemctl is-active frps 2>/dev/null || echo inactive)
echo "@@CTRL_OK:$STATE"
"#,
        act = safe_act
    );
    let out = ssh_exec(&conn.host, conn.ssh_port, &conn.ssh_user, password, &cmd, 15)?;
    if out.stdout.contains("@@NOT_INSTALLED") {
        anyhow::bail!("服务器尚未安装 frps 服务，请先点击「一键部署 frps」");
    }
    if let Some(idx) = out.stdout.find("@@CTRL_OK:") {
        let st = out.stdout[idx + 10..]
            .lines()
            .next()
            .unwrap_or("unknown")
            .trim()
            .to_string();
        if matches!(safe_act, "start" | "restart") && st != "active" {
            anyhow::bail!("frps 执行 {} 后状态为 {}（未正常运行，请查看 frps 日志）", safe_act, st);
        }
        return Ok(st);
    }
    let detail = format!("{} {}", out.stdout.trim(), out.stderr.trim())
        .trim()
        .to_string();
    anyhow::bail!(
        "{}",
        if detail.is_empty() {
            format!("systemctl {} frps 执行失败（退出码 {}）", safe_act, out.exit_code)
        } else {
            detail
        }
    )
}
