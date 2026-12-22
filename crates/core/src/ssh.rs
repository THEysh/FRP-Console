use std::collections::BTreeSet;
use std::process::Command;

use anyhow::Result;

use crate::models::{GatewayMode, ProxyItem, ServerConnection};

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
        // 优先尝试 Windows Terminal (wt.exe)，找不到时回退到 PowerShell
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
