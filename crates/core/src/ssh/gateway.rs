use std::collections::BTreeSet;
use std::sync::Arc;

use anyhow::Result;
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};

use super::{
    RemoteGatewayReport, RemoteOpProgress, classify_gateway, parse_frps_toml_summary, ssh_exec,
    ssh_exec_stream,
};
use crate::models::{GatewayMode, ProxyItem, ServerConnection};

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

/// Caddy 路由同步结果：包含最新托管域名集合与本次移除的旧域名列表（用于 UI 明确告警）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaddySyncOutcome {
    pub domains: Vec<String>,
    pub removed: Vec<String>,
}

/// 计算同步后将被移除的域名差集（`prev - next`，去重排序）
pub fn compute_removed_domains(prev: &[String], next: &[String]) -> Vec<String> {
    let next_set: BTreeSet<String> = next.iter().map(|s| s.trim().to_ascii_lowercase()).collect();
    let mut removed: BTreeSet<String> = BTreeSet::new();
    for d in prev {
        let clean = d.trim().to_ascii_lowercase();
        if !clean.is_empty() && !next_set.contains(&clean) {
            removed.insert(clean);
        }
    }
    removed.into_iter().collect()
}

/// 检测远端 `frp-console.caddy` 中是否存在“未在本机托管记录中且不在本次同步列表中”的域名（防静默误删）
pub fn find_unmanaged_remote_domains(
    remote_existing: &[String],
    local_known_synced: &[String],
    next_domains: &[String],
) -> Vec<String> {
    let known: BTreeSet<String> = local_known_synced
        .iter()
        .chain(next_domains.iter())
        .map(|s| s.trim().to_ascii_lowercase())
        .collect();
    let mut unmanaged = BTreeSet::new();
    for d in remote_existing {
        let clean = d.trim().to_ascii_lowercase();
        if !clean.is_empty() && !known.contains(&clean) {
            unmanaged.insert(clean);
        }
    }
    unmanaged.into_iter().collect()
}

/// 单次原子 SSH 同步 Caddy 路由（防空保护 + 非托管域名拦截 + 备份 + validate/reload 双阶段失败自动回滚）
pub fn sync_caddy_over_ssh(
    conn: &ServerConnection,
    password: &str,
    routes: &[(String, u16)],
) -> Result<CaddySyncOutcome> {
    let (content, domains) = render_caddyfile(routes);
    // BUG-3 防空保护：严禁在无域名路由时把 frp-console.caddy 覆写成只剩注释的空文件
    if domains.is_empty() {
        anyhow::bail!(
            "当前节点没有可同步的 HTTP/HTTPS 域名，已拒绝清空远端 /etc/caddy/conf.d/frp-console.caddy"
        );
    }

    // BUG-1 防误删保护：同步前先读取远端 frp-console.caddy 已有域名，若存在未在本机托管的域名立即中止
    let known_allowed: BTreeSet<String> = conn
        .caddy_synced_domains
        .iter()
        .chain(domains.iter())
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    let known_lines = known_allowed.into_iter().collect::<Vec<_>>().join("\n");
    let known_b64 = B64.encode(known_lines.as_bytes());

    let b64 = B64.encode(content.as_bytes());
    let script = format!(
        r#"set +e
SUDO=""
if [ "$(id -u)" -ne 0 ]; then SUDO="sudo"; fi
$SUDO mkdir -p /etc/caddy/conf.d

# 1. 提取远端现有 frp-console.caddy 中的站点域名，拦截未在本机托管的域名
PREV_DOMS=""
if [ -f /etc/caddy/conf.d/frp-console.caddy ]; then
  PREV_DOMS=$(grep -E '^[a-zA-Z0-9._-]+\s*\{{' /etc/caddy/conf.d/frp-console.caddy 2>/dev/null | sed 's/\s*{{.*//' | tr '[:upper:]' '[:lower:]' | sort -u)
fi
printf '%s\n' "$PREV_DOMS" | while IFS= read -r d; do
  [ -n "$d" ] && echo "@@PREV_DOMAIN:$d"
done
printf '%s' '{known_b64}' | base64 -d > /tmp/frp-console-known.list
UNMANAGED=""
for d in $PREV_DOMS; do
  if ! grep -Fxq "$d" /tmp/frp-console-known.list 2>/dev/null; then
    UNMANAGED="$UNMANAGED $d"
  fi
done
rm -f /tmp/frp-console-known.list 2>/dev/null || true
if [ -n "$UNMANAGED" ]; then
  echo "@@FAIL:检测到远端 frp-console.caddy 含未托管域名（$UNMANAGED），为防误删已中止同步；请将其移至 /etc/caddy/conf.d/ 下的独立 .caddy 文件"
  exit 4
fi

# 2. 备份旧文件（保留至 reload 成功后再清理）
HAD_PREV=0
if [ -f /etc/caddy/conf.d/frp-console.caddy ]; then
  HAD_PREV=1
  $SUDO cp -p /etc/caddy/conf.d/frp-console.caddy /tmp/frp-console-caddy.prev 2>/dev/null || true
fi

restore_prev() {{
  if [ "$HAD_PREV" = 1 ]; then
    $SUDO cp -p /tmp/frp-console-caddy.prev /etc/caddy/conf.d/frp-console.caddy 2>/dev/null || true
  else
    $SUDO rm -f /etc/caddy/conf.d/frp-console.caddy 2>/dev/null || true
  fi
  rm -f /tmp/frp-console-caddy.prev 2>/dev/null || true
}}

printf '%s' '{b64}' | base64 -d > /tmp/frp-console-caddy.conf
if ! $SUDO install -m 644 /tmp/frp-console-caddy.conf /etc/caddy/conf.d/frp-console.caddy; then
  rm -f /tmp/frp-console-caddy.conf 2>/dev/null || true
  restore_prev
  echo "@@FAIL:写入 /etc/caddy/conf.d/frp-console.caddy 失败"
  exit 1
fi
rm -f /tmp/frp-console-caddy.conf 2>/dev/null || true

VAL_OUT=$($SUDO caddy validate --config /etc/caddy/Caddyfile 2>&1); VAL_RC=$?
if [ "$VAL_RC" -ne 0 ]; then
  restore_prev
  echo "@@FAIL:Caddy 配置校验失败（已回滚）：$VAL_OUT"
  exit 2
fi

REL_OUT=$($SUDO systemctl reload caddy 2>&1 || $SUDO systemctl restart caddy 2>&1); REL_RC=$?
if [ "$REL_RC" -ne 0 ]; then
  restore_prev
  echo "@@FAIL:重载 Caddy 失败（已回滚）：$REL_OUT"
  exit 3
fi
rm -f /tmp/frp-console-caddy.prev 2>/dev/null || true
echo "@@CADDY_OK"
"#,
        known_b64 = known_b64,
        b64 = b64
    );

    let out = ssh_exec(&conn.host, conn.ssh_port, &conn.ssh_user, password, &script, 25)?;
    if out.stdout.contains("@@CADDY_OK") {
        let prev_remote: Vec<String> = out
            .stdout
            .lines()
            .filter_map(|l| l.trim().strip_prefix("@@PREV_DOMAIN:"))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let baseline = if prev_remote.is_empty() {
            &conn.caddy_synced_domains
        } else {
            &prev_remote
        };
        let removed = compute_removed_domains(baseline, &domains);
        return Ok(CaddySyncOutcome { domains, removed });
    }
    if let Some(idx) = out.stdout.find("@@FAIL:") {
        anyhow::bail!("{}", out.stdout[idx + 7..].trim());
    }
    anyhow::bail!("同步 Caddy 失败: {} {}", out.stdout.trim(), out.stderr.trim())
}

/// 裸机一键安装与启用 Caddy（带 4 步流式进度；严禁覆盖已有外部网关）
pub fn install_caddy_over_ssh_with_progress(
    conn: &ServerConnection,
    password: &str,
    routes: &[(String, u16)],
    progress: Option<Arc<RemoteOpProgress>>,
) -> Result<Vec<String>> {
    if let Some(ref prog) = progress {
        prog.set_step(1, 4, "检查 80/443 端口安全占用状态");
    }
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
echo "@@STEP:2/4:安装 Caddy 软件包"
if ! command -v caddy >/dev/null 2>&1; then
  if command -v apt-get >/dev/null 2>&1; then
    echo "正在更新 apt 索引并安装 caddy..."
    $SUDO apt-get update -qq && $SUDO env DEBIAN_FRONTEND=noninteractive apt-get install -y -qq caddy
  elif command -v dnf >/dev/null 2>&1; then
    echo "正在通过 dnf 安装 caddy..."
    $SUDO dnf install -y -q caddy
  elif command -v yum >/dev/null 2>&1; then
    echo "正在通过 yum 安装 caddy..."
    $SUDO yum install -y -q caddy
  else
    echo "@@INSTALL_FAIL:未找到 apt/dnf/yum，请手动安装 Caddy"
    exit 1
  fi
else
  echo "已检测到 caddy，跳过安装"
fi
echo "@@STEP:3/4:初始化 Caddy 配置目录并放行 80/443"
$SUDO mkdir -p /etc/caddy/conf.d
if [ ! -s /etc/caddy/Caddyfile ]; then
  printf '# 由 FRP Console 初始化\nimport /etc/caddy/conf.d/*.caddy\n' | $SUDO tee /etc/caddy/Caddyfile >/dev/null
elif ! grep -Eq 'import[[:space:]]+(/etc/caddy/)?conf\.d/' /etc/caddy/Caddyfile 2>/dev/null; then
  # 已有手写 Caddyfile 时绝不覆写：先备份再追加 import 行
  $SUDO cp -p /etc/caddy/Caddyfile /etc/caddy/Caddyfile.bak.frp-console 2>/dev/null || true
  printf '\n# 由 FRP Console 追加\nimport /etc/caddy/conf.d/*.caddy\n' | $SUDO tee -a /etc/caddy/Caddyfile >/dev/null
fi
if [ ! -f /etc/caddy/conf.d/frp-console.caddy ]; then
  printf '# 由 FRP Console 自动管理\n' | $SUDO tee /etc/caddy/conf.d/frp-console.caddy >/dev/null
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
    let out = ssh_exec_stream(
        &conn.host,
        conn.ssh_port,
        &conn.ssh_user,
        password,
        install_script,
        150,
        progress.clone(),
    )?;
    if !out.stdout.contains("@@CADDY_INSTALLED") {
        let detail = format!("{} {}", out.stdout.trim(), out.stderr.trim())
            .trim()
            .to_string();
        anyhow::bail!("{}", detail);
    }
    if routes.is_empty() {
        return Ok(vec![]);
    }
    if let Some(ref prog) = progress {
        prog.set_step(4, 4, "同步托管域名并重载 Caddy");
    }
    sync_caddy_over_ssh(conn, password, routes).map(|o| o.domains)
}

/// 彻底卸载托管 Caddy（停用服务 + 仅清理自身托管配置 + 确认无其它同目录配置后再卸载软件包）
pub fn uninstall_caddy_over_ssh_with_progress(
    conn: &ServerConnection,
    password: &str,
    progress: Option<Arc<RemoteOpProgress>>,
) -> Result<()> {
    if let Some(ref prog) = progress {
        prog.set_step(1, 3, "校验 443 网关归属与同目录独立配置");
    }
    let rep = inspect_remote_gateway(conn, password)?;
    if rep.gateway_mode == GatewayMode::ExternalGateway {
        anyhow::bail!(
            "服务器 443 正在运行外部网关（{}），已拒绝卸载以保护现有业务",
            rep.port443_owner
        );
    }

    let script = r#"set -e
SUDO=""
if [ "$(id -u)" -ne 0 ]; then SUDO="sudo"; fi

# BUG-2 保护：若 /etc/caddy/conf.d 下存在除 frp-console.caddy 外的其他配置文件，严禁卸载 Caddy 或删除目录
OTHERS=""
if [ -d /etc/caddy/conf.d ]; then
  for f in /etc/caddy/conf.d/*.caddy; do
    [ -e "$f" ] || continue
    base=$(basename "$f")
    if [ "$base" != "frp-console.caddy" ]; then
      OTHERS="$OTHERS $base"
    fi
  done
fi
if [ -n "$OTHERS" ]; then
  echo "@@FAIL:检测到 /etc/caddy/conf.d 下存在其它独立站点配置（$OTHERS），为保护现有业务已拒绝卸载 Caddy"
  exit 5
fi

echo "@@STEP:2/3:停止 Caddy 服务并清理托管配置"
$SUDO systemctl disable --now caddy >/dev/null 2>&1 || true
$SUDO rm -f /etc/caddy/conf.d/frp-console.caddy
echo "@@STEP:3/3:卸载 Caddy 软件包"
if command -v apt-get >/dev/null 2>&1; then
  $SUDO env DEBIAN_FRONTEND=noninteractive apt-get purge -y -qq caddy || $SUDO env DEBIAN_FRONTEND=noninteractive apt-get remove -y -qq caddy || true
  $SUDO env DEBIAN_FRONTEND=noninteractive apt-get autoremove -y -qq >/dev/null 2>&1 || true
elif command -v dnf >/dev/null 2>&1; then
  $SUDO dnf remove -y -q caddy || true
elif command -v yum >/dev/null 2>&1; then
  $SUDO yum remove -y -q caddy || true
fi
# 仅在目录已空时移除，绝不 rm -rf 整个 conf.d
$SUDO rmdir /etc/caddy/conf.d 2>/dev/null || true
$SUDO systemctl daemon-reload >/dev/null 2>&1 || true
echo "@@CADDY_UNINSTALL_OK"
"#;
    let out = ssh_exec_stream(
        &conn.host,
        conn.ssh_port,
        &conn.ssh_user,
        password,
        script,
        90,
        progress,
    )?;
    if out.stdout.contains("@@CADDY_UNINSTALL_OK") {
        return Ok(());
    }
    if let Some(idx) = out.stdout.find("@@FAIL:") {
        anyhow::bail!("{}", out.stdout[idx + 7..].trim());
    }
    anyhow::bail!(
        "{}",
        format!("{} {}", out.stdout.trim(), out.stderr.trim()).trim()
    )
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

    let mut out = String::from("# 由 FRP Console 自动管理，请勿手工修改\n");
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
