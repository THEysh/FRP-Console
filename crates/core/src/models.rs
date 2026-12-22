use serde::{Deserialize, Serialize};

/// 443 / 80 网关接入模式（v2 精简三档零侵入模型）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum GatewayMode {
    /// 未启用 80/443 反代（直接走 frp 独立端口）
    #[default]
    None,
    /// 由 FRP-Console 自动托管 Caddy（80/443 自动申请与续期证书）
    ManagedCaddy,
    /// 外部网关共存（1Panel / 宝塔 / 宿主机 nginx / Traefik 等，零侵入不改原配置）
    ExternalGateway,
}

impl GatewayMode {
    pub fn label(&self) -> &'static str {
        match self {
            Self::None => "直连端口",
            Self::ManagedCaddy => "Caddy 自动 HTTPS",
            Self::ExternalGateway => "外部网关共存",
        }
    }
}

/// 代理协议类型
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ProxyType {
    #[default]
    Tcp,
    Udp,
    Http,
    Https,
}

impl ProxyType {
    pub fn badge_text(&self) -> &'static str {
        match self {
            Self::Tcp => "TCP",
            Self::Udp => "UDP",
            Self::Http => "HTTP",
            Self::Https => "HTTPS",
        }
    }

    pub fn as_toml_str(&self) -> &'static str {
        match self {
            Self::Tcp => "tcp",
            Self::Udp => "udp",
            Self::Http => "http",
            Self::Https => "https",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "udp" => Self::Udp,
            "http" => Self::Http,
            "https" => Self::Https,
            _ => Self::Tcp,
        }
    }
}

/// 单条代理在托管 Caddy 模式下的同步状态
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum CaddySyncState {
    #[default]
    NotApplicable,
    Synced,
    Pending {
        missing_domains: Vec<String>,
    },
    IssuingCert,
    CertFailed(String),
}

/// 三层健康检查状态（本地端口 -> FRP 隧道 -> 公网可达）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum HealthStatus {
    #[default]
    Unchecked,
    Healthy {
        latency_ms: u32,
    },
    Warning(String),
    Unhealthy(String),
}

/// 多连接服务器模型（每条连接对应一个独立 frpc 进程与服务器档案）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerConnection {
    pub id: String,
    pub name: String,
    pub host: String,
    #[serde(default = "default_ssh_port")]
    pub ssh_port: u16,
    #[serde(default = "default_ssh_user")]
    pub ssh_user: String,
    #[serde(default = "default_frp_port")]
    pub frp_port: u16,
    #[serde(default)]
    pub auth_token: String,
    #[serde(default = "default_admin_port")]
    pub admin_port: u16,
    #[serde(default = "default_admin_user")]
    pub admin_user: String,
    #[serde(default = "default_admin_pass")]
    pub admin_password: String,
    #[serde(default = "default_vhost_http_port")]
    pub vhost_http_port: u16,
    #[serde(default)]
    pub gateway_mode: GatewayMode,
    /// 持久化：最后一次确认已写入服务器 `/etc/caddy/conf.d/frp-console.caddy` 的域名清单
    #[serde(default)]
    pub caddy_synced_domains: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(skip)]
    pub tunnel_running: bool,
}

fn default_ssh_port() -> u16 {
    22
}
fn default_ssh_user() -> String {
    "root".into()
}
fn default_frp_port() -> u16 {
    7000
}
fn default_admin_port() -> u16 {
    7400
}
fn default_admin_user() -> String {
    "admin".into()
}
fn default_admin_pass() -> String {
    "frp-console-v2".into()
}
fn default_vhost_http_port() -> u16 {
    8080
}
fn default_true() -> bool {
    true
}

impl ServerConnection {
    /// 判断指定域名是否已同步到该服务器的托管 Caddy
    pub fn is_domain_synced(&self, domain: &str) -> bool {
        let needle = domain.trim().to_ascii_lowercase();
        self.caddy_synced_domains
            .iter()
            .any(|d| d.trim().eq_ignore_ascii_case(&needle))
    }

    /// 记录最新已同步的 Caddy 域名列表（去重、小写化）
    pub fn set_caddy_synced_domains(&mut self, domains: Vec<String>) {
        let mut out = Vec::new();
        for d in domains {
            let clean = d.trim().to_ascii_lowercase();
            if !clean.is_empty() && !out.contains(&clean) {
                out.push(clean);
            }
        }
        self.caddy_synced_domains = out;
    }
}

/// 代理映射条目（UI 与运行时联合视图）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyItem {
    pub name: String,
    pub connection_id: String,
    pub connection_name: String,
    pub server_host: String,
    pub proxy_type: ProxyType,
    pub local_ip: String,
    pub local_port: u16,
    pub remote_port: Option<u16>,
    pub custom_domains: Vec<String>,
    pub public_address: String,
    pub health: HealthStatus,
    pub caddy_sync: CaddySyncState,
}

impl ProxyItem {
    /// 根据所属服务器连接计算该代理的 Caddy 同步状态
    pub fn compute_caddy_sync(&self, conn: &ServerConnection) -> CaddySyncState {
        if conn.gateway_mode != GatewayMode::ManagedCaddy {
            return CaddySyncState::NotApplicable;
        }
        let non_wildcard: Vec<String> = self
            .custom_domains
            .iter()
            .map(|d| d.trim().to_ascii_lowercase())
            .filter(|d| !d.is_empty() && !d.contains('*'))
            .collect();
        if non_wildcard.is_empty() {
            return CaddySyncState::NotApplicable;
        }
        let missing: Vec<String> = non_wildcard
            .into_iter()
            .filter(|d| !conn.is_domain_synced(d))
            .collect();
        if missing.is_empty() {
            CaddySyncState::Synced
        } else {
            CaddySyncState::Pending {
                missing_domains: missing,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caddy_sync_detects_missing_domains() {
        let conn = ServerConnection {
            id: "c-1".into(),
            name: "成都节点".into(),
            host: "8.137.92.155".into(),
            ssh_port: 22,
            ssh_user: "root".into(),
            frp_port: 7000,
            auth_token: "tok".into(),
            admin_port: 7400,
            admin_user: "admin".into(),
            admin_password: "pw".into(),
            vhost_http_port: 8080,
            gateway_mode: GatewayMode::ManagedCaddy,
            caddy_synced_domains: vec!["finder.theysh.cn".into()],
            enabled: true,
            tunnel_running: true,
        };

        let synced_proxy = ProxyItem {
            name: "finder".into(),
            connection_id: "c-1".into(),
            connection_name: "成都节点".into(),
            server_host: "8.137.92.155".into(),
            proxy_type: ProxyType::Http,
            local_ip: "127.0.0.1".into(),
            local_port: 44881,
            remote_port: None,
            custom_domains: vec!["Finder.Theysh.cn".into()],
            public_address: "https://finder.theysh.cn".into(),
            health: HealthStatus::Healthy { latency_ms: 28 },
            caddy_sync: CaddySyncState::NotApplicable,
        };
        assert_eq!(synced_proxy.compute_caddy_sync(&conn), CaddySyncState::Synced);

        let pending_proxy = ProxyItem {
            name: "jellyfin".into(),
            custom_domains: vec!["jellyfin.theysh.cn".into()],
            public_address: "https://jellyfin.theysh.cn".into(),
            ..synced_proxy
        };
        assert_eq!(
            pending_proxy.compute_caddy_sync(&conn),
            CaddySyncState::Pending {
                missing_domains: vec!["jellyfin.theysh.cn".into()]
            }
        );
    }
}
