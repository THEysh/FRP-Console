use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::models::{GatewayMode, ProxyItem, ProxyType, ServerConnection, CaddySyncState, HealthStatus};
use crate::settings::{connection_config_path, write_atomic};

/// 单条代理在 `frpc.toml` 中的结构化定义
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProxyConfig {
    pub name: String,
    pub proxy_type: ProxyType,
    pub local_ip: String,
    pub local_port: u16,
    pub remote_port: Option<u16>,
    pub custom_domains: Vec<String>,
    pub use_compression: bool,
}

impl ProxyConfig {
    pub fn validate(&self) -> Result<()> {
        if self.name.trim().is_empty() {
            anyhow::bail!("代理名称不能为空");
        }
        if self.local_port == 0 {
            anyhow::bail!("本地端口无效");
        }
        match self.proxy_type {
            ProxyType::Tcp | ProxyType::Udp => {
                if self.remote_port.unwrap_or(0) == 0 {
                    anyhow::bail!("TCP/UDP 代理必须指定远端端口");
                }
            }
            ProxyType::Http | ProxyType::Https => {
                if self.custom_domains.iter().all(|d| d.trim().is_empty()) {
                    anyhow::bail!("HTTP/HTTPS 代理必须至少填写一个域名");
                }
                for dom in &self.custom_domains {
                    let clean = dom
                        .trim()
                        .trim_start_matches("https://")
                        .trim_start_matches("http://");
                    if clean.contains(':') || clean.parse::<std::net::IpAddr>().is_ok() {
                        anyhow::bail!(
                            "「{}」不是有效域名；若想通过 IP:端口 直连，请切换到「TCP · 端口直连」并填远端端口",
                            dom.trim()
                        );
                    }
                }
            }
        }
        Ok(())
    }
}

/// 完整 `frpc.toml` 配置模型
#[derive(Debug, Clone, Default)]
pub struct FrpcConfig {
    pub server_addr: String,
    pub server_port: u16,
    pub auth_token: String,
    pub admin_port: u16,
    pub admin_user: String,
    pub admin_password: String,
    /// 网关在 443 终止 TLS 并反代到 frps HTTP vhost 时，底层 https 代理自动按 http 写入 frpc.toml
    pub tls_terminated_by_gateway: bool,
    pub proxies: Vec<ProxyConfig>,
}

impl FrpcConfig {
    pub fn from_connection(conn: &ServerConnection, proxies: Vec<ProxyConfig>) -> Self {
        Self {
            server_addr: conn.host.clone(),
            server_port: conn.frp_port,
            auth_token: conn.auth_token.clone(),
            admin_port: conn.admin_port,
            admin_user: conn.admin_user.clone(),
            admin_password: conn.admin_password.clone(),
            tls_terminated_by_gateway: matches!(
                conn.gateway_mode,
                GatewayMode::ManagedCaddy | GatewayMode::ExternalGateway
            ),
            proxies,
        }
    }

    pub fn render_toml(&self) -> String {
        let mut out = String::new();
        out.push_str("# ============================================================\n");
        out.push_str("# FRP 客户端配置 · 由 FRP-Console v2 (Rust/GPUI) 管理\n");
        out.push_str("# ============================================================\n\n");
        out.push_str(&format!("serverAddr = {:?}\n", self.server_addr));
        out.push_str(&format!("serverPort = {}\n", self.server_port));
        out.push_str("loginFailExit = false\n\n");

        if !self.auth_token.is_empty() {
            out.push_str("auth.method = \"token\"\n");
            out.push_str(&format!("auth.token = {:?}\n\n", self.auth_token));
        }

        out.push_str("log.to = \"./frpc.log\"\n");
        out.push_str("log.level = \"info\"\n");
        out.push_str("log.maxDays = 1\n\n");

        out.push_str("webServer.addr = \"127.0.0.1\"\n");
        out.push_str(&format!("webServer.port = {}\n", self.admin_port));
        out.push_str(&format!("webServer.user = {:?}\n", self.admin_user));
        out.push_str(&format!("webServer.password = {:?}\n", self.admin_password));

        for p in &self.proxies {
            let effective_type = if self.tls_terminated_by_gateway
                && p.proxy_type == ProxyType::Https
            {
                "http"
            } else {
                p.proxy_type.as_toml_str()
            };
            out.push_str("\n[[proxies]]\n");
            out.push_str(&format!("name = {:?}\n", p.name));
            out.push_str(&format!("type = {:?}\n", effective_type));
            out.push_str(&format!("localIP = {:?}\n", p.local_ip));
            out.push_str(&format!("localPort = {}\n", p.local_port));
            if let Some(rp) = p.remote_port
                && matches!(p.proxy_type, ProxyType::Tcp | ProxyType::Udp)
            {
                out.push_str(&format!("remotePort = {}\n", rp));
            }
            if !p.custom_domains.is_empty()
                && matches!(p.proxy_type, ProxyType::Http | ProxyType::Https)
            {
                let doms: Vec<String> = p
                    .custom_domains
                    .iter()
                    .map(|d| format!("{:?}", d.trim()))
                    .collect();
                out.push_str(&format!("customDomains = [{}]\n", doms.join(", ")));
            }
            if p.use_compression {
                out.push_str("transport.useCompression = true\n");
            }
        }
        out
    }

    pub fn parse_toml(raw: &str) -> Result<Self> {
        let val: toml::Value = toml::from_str(raw).context("解析 frpc.toml 失败")?;
        let server_addr = val
            .get("serverAddr")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let server_port = val
            .get("serverPort")
            .and_then(|v| v.as_integer())
            .unwrap_or(7000) as u16;
        let auth_token = val
            .get("auth")
            .and_then(|a| a.get("token"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let admin_port = val
            .get("webServer")
            .and_then(|w| w.get("port"))
            .and_then(|v| v.as_integer())
            .unwrap_or(7400) as u16;
        let admin_user = val
            .get("webServer")
            .and_then(|w| w.get("user"))
            .and_then(|v| v.as_str())
            .unwrap_or("admin")
            .to_string();
        let admin_password = val
            .get("webServer")
            .and_then(|w| w.get("password"))
            .and_then(|v| v.as_str())
            .unwrap_or("frp-console-v2")
            .to_string();

        let mut proxies = Vec::new();
        if let Some(arr) = val.get("proxies").and_then(|v| v.as_array()) {
            for item in arr {
                let name = item
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if name.is_empty() {
                    continue;
                }
                let proxy_type = ProxyType::from_str_lossy(
                    item.get("type").and_then(|v| v.as_str()).unwrap_or("tcp"),
                );
                let local_ip = item
                    .get("localIP")
                    .and_then(|v| v.as_str())
                    .unwrap_or("127.0.0.1")
                    .to_string();
                let local_port = item
                    .get("localPort")
                    .and_then(|v| v.as_integer())
                    .unwrap_or(0) as u16;
                let remote_port = item
                    .get("remotePort")
                    .and_then(|v| v.as_integer())
                    .map(|p| p as u16);
                let custom_domains = item
                    .get("customDomains")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
                            .filter(|s| !s.is_empty())
                            .collect()
                    })
                    .unwrap_or_default();
                let use_compression = item
                    .get("transport")
                    .and_then(|t| t.get("useCompression"))
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                proxies.push(ProxyConfig {
                    name,
                    proxy_type,
                    local_ip,
                    local_port,
                    remote_port,
                    custom_domains,
                    use_compression,
                });
            }
        }

        Ok(Self {
            server_addr,
            server_port,
            auth_token,
            admin_port,
            admin_user,
            admin_password,
            tls_terminated_by_gateway: false,
            proxies,
        })
    }
}

pub fn load_connection_proxies(conn_id: &str) -> Vec<ProxyConfig> {
    let path = connection_config_path(conn_id);
    let Ok(raw) = fs::read_to_string(&path) else {
        return vec![];
    };
    FrpcConfig::parse_toml(&raw)
        .map(|c| c.proxies)
        .unwrap_or_default()
}

pub fn save_connection_config(conn: &ServerConnection, proxies: &[ProxyConfig]) -> Result<()> {
    let cfg = FrpcConfig::from_connection(conn, proxies.to_vec());
    let path = connection_config_path(&conn.id);
    write_atomic(&path, cfg.render_toml().as_bytes())
}

pub fn public_address_for(conn: &ServerConnection, p: &ProxyConfig) -> String {
    match p.proxy_type {
        ProxyType::Http | ProxyType::Https => {
            let domain = p
                .custom_domains
                .first()
                .map(|s| s.trim())
                .unwrap_or("");
            if domain.is_empty() {
                return String::new();
            }
            match conn.gateway_mode {
                GatewayMode::ManagedCaddy | GatewayMode::ExternalGateway => {
                    format!("https://{}", domain)
                }
                GatewayMode::None => {
                    if conn.vhost_http_port == 80 || conn.vhost_http_port == 0 {
                        format!("http://{}", domain)
                    } else {
                        format!("http://{}:{}", domain, conn.vhost_http_port)
                    }
                }
            }
        }
        ProxyType::Tcp | ProxyType::Udp => match p.remote_port {
            Some(rp) if rp > 0 => format!("{}:{}", conn.host, rp),
            _ => String::new(),
        },
    }
}

pub fn to_proxy_item(conn: &ServerConnection, p: &ProxyConfig) -> ProxyItem {
    let mut item = ProxyItem {
        name: p.name.clone(),
        connection_id: conn.id.clone(),
        connection_name: conn.name.clone(),
        server_host: conn.host.clone(),
        proxy_type: p.proxy_type.clone(),
        local_ip: p.local_ip.clone(),
        local_port: p.local_port,
        remote_port: p.remote_port,
        custom_domains: p.custom_domains.clone(),
        public_address: public_address_for(conn, p),
        health: HealthStatus::Unchecked,
        caddy_sync: CaddySyncState::NotApplicable,
    };
    item.caddy_sync = item.compute_caddy_sync(conn);
    item
}

pub fn ensure_config_exists(conn: &ServerConnection, path: &Path) -> Result<()> {
    if !path.exists() {
        let cfg = FrpcConfig::from_connection(conn, vec![]);
        write_atomic(path, cfg.render_toml().as_bytes())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toml_roundtrip_preserves_proxies() {
        let conn = ServerConnection {
            id: "c-test".into(),
            name: "测试".into(),
            host: "8.137.92.155".into(),
            ssh_port: 22,
            ssh_user: "root".into(),
            frp_port: 7000,
            auth_token: "secret123".into(),
            admin_port: 7405,
            admin_user: "admin".into(),
            admin_password: "pw".into(),
            vhost_http_port: 8080,
            gateway_mode: GatewayMode::ManagedCaddy,
            caddy_synced_domains: vec![],
            enabled: true,
            tunnel_running: false,
        };
        let proxies = vec![
            ProxyConfig {
                name: "finder".into(),
                proxy_type: ProxyType::Http,
                local_ip: "127.0.0.1".into(),
                local_port: 44881,
                remote_port: None,
                custom_domains: vec!["finder.theysh.cn".into()],
                use_compression: true,
            },
            ProxyConfig {
                name: "rdp".into(),
                proxy_type: ProxyType::Tcp,
                local_ip: "127.0.0.1".into(),
                local_port: 3389,
                remote_port: Some(13389),
                custom_domains: vec![],
                use_compression: true,
            },
        ];
        let cfg = FrpcConfig::from_connection(&conn, proxies.clone());
        let text = cfg.render_toml();
        let parsed = FrpcConfig::parse_toml(&text).expect("parse");
        assert_eq!(parsed.server_addr, "8.137.92.155");
        assert_eq!(parsed.auth_token, "secret123");
        assert_eq!(parsed.proxies, proxies);
        assert_eq!(public_address_for(&conn, &proxies[0]), "https://finder.theysh.cn");
        assert_eq!(public_address_for(&conn, &proxies[1]), "8.137.92.155:13389");

        // ManagedCaddy 模式下 HTTPS 代理底层必须自动按 http 写入 frpc.toml
        let https_proxy = ProxyConfig {
            name: "web".into(),
            proxy_type: ProxyType::Https,
            local_ip: "127.0.0.1".into(),
            local_port: 8080,
            remote_port: None,
            custom_domains: vec!["web.theysh.cn".into()],
            use_compression: true,
        };
        let rendered = FrpcConfig::from_connection(&conn, vec![https_proxy]).render_toml();
        assert!(rendered.contains("type = \"http\""));
        assert!(!rendered.contains("type = \"https\""));
    }

    #[test]
    fn validate_rejects_ip_or_port_in_http_domain() {
        let bad = ProxyConfig {
            name: "jellyfin".into(),
            proxy_type: ProxyType::Http,
            local_ip: "127.0.0.1".into(),
            local_port: 26296,
            remote_port: None,
            custom_domains: vec!["154.36.178.229:26296".into()],
            use_compression: true,
        };
        assert!(bad.validate().is_err());

        let good = ProxyConfig {
            custom_domains: vec!["jellyfin.theysh.cn".into()],
            ..bad
        };
        assert!(good.validate().is_ok());
    }

    #[test]
    fn validate_edge_cases_cover_all_proxy_types() {
        // 空代理名称
        let empty_name = ProxyConfig {
            name: "   ".into(),
            proxy_type: ProxyType::Tcp,
            local_ip: "127.0.0.1".into(),
            local_port: 8080,
            remote_port: Some(18080),
            custom_domains: vec![],
            use_compression: true,
        };
        assert!(empty_name.validate().is_err());

        // 本地端口为 0
        let zero_local = ProxyConfig {
            name: "ssh".into(),
            local_port: 0,
            ..empty_name.clone()
        };
        assert!(zero_local.validate().is_err());

        // TCP 缺少远端端口或为 0
        let tcp_no_remote = ProxyConfig {
            name: "rdp".into(),
            remote_port: None,
            ..empty_name.clone()
        };
        assert!(tcp_no_remote.validate().is_err());

        let tcp_zero_remote = ProxyConfig {
            name: "rdp".into(),
            remote_port: Some(0),
            ..empty_name.clone()
        };
        assert!(tcp_zero_remote.validate().is_err());

        // UDP 合法配置
        let udp_ok = ProxyConfig {
            name: "mc".into(),
            proxy_type: ProxyType::Udp,
            local_port: 19132,
            remote_port: Some(19132),
            ..empty_name.clone()
        };
        assert!(udp_ok.validate().is_ok());

        // HTTP 空域名
        let http_no_domain = ProxyConfig {
            name: "web".into(),
            proxy_type: ProxyType::Http,
            remote_port: None,
            custom_domains: vec![],
            ..empty_name
        };
        assert!(http_no_domain.validate().is_err());
    }

    #[test]
    fn public_address_handles_gateway_modes_and_protocols() {
        let mut conn = ServerConnection {
            id: "c-1".into(),
            name: "测试".into(),
            host: "8.137.92.155".into(),
            ssh_port: 22,
            ssh_user: "root".into(),
            frp_port: 7000,
            auth_token: String::new(),
            admin_port: 7400,
            admin_user: "admin".into(),
            admin_password: "pw".into(),
            vhost_http_port: 8080,
            gateway_mode: GatewayMode::ManagedCaddy,
            caddy_synced_domains: vec![],
            enabled: true,
            tunnel_running: false,
        };
        let http = ProxyConfig {
            name: "app".into(),
            proxy_type: ProxyType::Http,
            local_ip: "127.0.0.1".into(),
            local_port: 3000,
            remote_port: None,
            custom_domains: vec!["app.example.com".into()],
            use_compression: true,
        };
        assert_eq!(public_address_for(&conn, &http), "https://app.example.com");

        conn.gateway_mode = GatewayMode::ExternalGateway;
        assert_eq!(public_address_for(&conn, &http), "https://app.example.com");

        let tcp = ProxyConfig {
            name: "rdp".into(),
            proxy_type: ProxyType::Tcp,
            local_ip: "127.0.0.1".into(),
            local_port: 3389,
            remote_port: Some(13389),
            custom_domains: vec![],
            use_compression: true,
        };
        assert_eq!(public_address_for(&conn, &tcp), "8.137.92.155:13389");
    }
}
