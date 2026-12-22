use frp_core::{
    CaddySyncState, GatewayMode, HealthStatus, ProxyItem, ProxyType, ServerConnection,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavTab {
    Overview,
    Proxies,
    Discovery,
    Server,
    Logs,
    Settings,
}

impl NavTab {
    pub const ALL: [NavTab; 6] = [
        NavTab::Overview,
        NavTab::Proxies,
        NavTab::Discovery,
        NavTab::Server,
        NavTab::Logs,
        NavTab::Settings,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Overview => "概览",
            Self::Proxies => "代理映射",
            Self::Discovery => "服务发现",
            Self::Server => "服务器管理",
            Self::Logs => "实时日志",
            Self::Settings => "设置",
        }
    }

    pub fn subtitle(self) -> &'static str {
        match self {
            Self::Overview => "多连接隧道与公网网关运行总览",
            Self::Proxies => "全量代理视图 · 支持显式 Caddy 同步状态与一键同步",
            Self::Discovery => "扫描本机监听端口，一键发布到公网（Phase 2 接入真实扫描）",
            Self::Server => "SSH 单次 RTT 管理 · frps 一键部署 · Caddy 自动 HTTPS / 外部网关共存",
            Self::Logs => "本地 frpc 与远端 frps / Caddy 实时日志流",
            Self::Settings => "外观主题、开机自启与自动更新配置",
        }
    }
}

pub struct AppData {
    pub connections: Vec<ServerConnection>,
    pub proxies: Vec<ProxyItem>,
    pub active_conn_filter: Option<String>,
    pub logs: Vec<String>,
}

impl AppData {
    /// Phase 1 演示数据：用于立即验证 GPUI 渲染、中文输入法搜索与 Caddy 待同步交互闭环
    pub fn demo() -> Self {
        let conn_cd = ServerConnection {
            id: "c-chengdu".into(),
            name: "成都节点".into(),
            host: "8.137.92.155".into(),
            ssh_port: 22,
            ssh_user: "root".into(),
            frp_port: 7000,
            vhost_http_port: 8080,
            gateway_mode: GatewayMode::ManagedCaddy,
            caddy_synced_domains: vec!["finder.theysh.cn".into()],
            tunnel_running: true,
        };

        let conn_jp = ServerConnection {
            id: "c-japan".into(),
            name: "东京节点".into(),
            host: "154.36.178.229".into(),
            ssh_port: 22,
            ssh_user: "root".into(),
            frp_port: 7000,
            vhost_http_port: 8080,
            gateway_mode: GatewayMode::ExternalGateway,
            caddy_synced_domains: vec![],
            tunnel_running: true,
        };

        let mut proxies = vec![
            ProxyItem {
                name: "finder".into(),
                connection_id: "c-chengdu".into(),
                connection_name: "成都节点".into(),
                server_host: "8.137.92.155".into(),
                proxy_type: ProxyType::Http,
                local_ip: "127.0.0.1".into(),
                local_port: 44881,
                remote_port: None,
                custom_domains: vec!["finder.theysh.cn".into()],
                public_address: "https://finder.theysh.cn".into(),
                health: HealthStatus::Healthy { latency_ms: 26 },
                caddy_sync: CaddySyncState::NotApplicable,
            },
            ProxyItem {
                name: "jellyfin".into(),
                connection_id: "c-chengdu".into(),
                connection_name: "成都节点".into(),
                server_host: "8.137.92.155".into(),
                proxy_type: ProxyType::Http,
                local_ip: "127.0.0.1".into(),
                local_port: 26296,
                remote_port: None,
                custom_domains: vec!["jellyfin.theysh.cn".into()],
                public_address: "https://jellyfin.theysh.cn".into(),
                health: HealthStatus::Warning("尚未同步到 Caddy".into()),
                caddy_sync: CaddySyncState::NotApplicable,
            },
            ProxyItem {
                name: "rdp".into(),
                connection_id: "c-chengdu".into(),
                connection_name: "成都节点".into(),
                server_host: "8.137.92.155".into(),
                proxy_type: ProxyType::Tcp,
                local_ip: "127.0.0.1".into(),
                local_port: 3389,
                remote_port: Some(13389),
                custom_domains: vec![],
                public_address: "8.137.92.155:13389".into(),
                health: HealthStatus::Healthy { latency_ms: 19 },
                caddy_sync: CaddySyncState::NotApplicable,
            },
            ProxyItem {
                name: "panel".into(),
                connection_id: "c-japan".into(),
                connection_name: "东京节点".into(),
                server_host: "154.36.178.229".into(),
                proxy_type: ProxyType::Http,
                local_ip: "127.0.0.1".into(),
                local_port: 8090,
                remote_port: None,
                custom_domains: vec!["panel.example.com".into()],
                public_address: "https://panel.example.com".into(),
                health: HealthStatus::Healthy { latency_ms: 74 },
                caddy_sync: CaddySyncState::NotApplicable,
            },
        ];

        let connections = vec![conn_cd, conn_jp];
        for p in &mut proxies {
            if let Some(conn) = connections.iter().find(|c| c.id == p.connection_id) {
                p.caddy_sync = p.compute_caddy_sync(conn);
            }
        }

        Self {
            connections,
            proxies,
            active_conn_filter: None,
            logs: vec![
                "[16:10:01] [INFO] FRP-Console v2 (Rust + GPUI) 已启动 · DirectX GPU 渲染就绪".into(),
                "[16:10:01] [INFO] 已加载 2 条服务器连接（成都节点、东京节点）".into(),
                "[16:10:02] [WARN] 检测到 jellyfin.theysh.cn 尚未同步到「成都节点」Caddy，可在代理页一键同步".into(),
            ],
        }
    }

    pub fn pending_caddy_proxies(&self) -> Vec<&ProxyItem> {
        self.proxies
            .iter()
            .filter(|p| matches!(p.caddy_sync, CaddySyncState::Pending { .. }))
            .collect()
    }

    /// 模拟 Phase 1 的「立即同步到 Caddy」状态闭环（Phase 3 将接入真实 russh 同步）
    pub fn sync_all_pending_caddy(&mut self) -> usize {
        let mut synced_count = 0;
        for conn in &mut self.connections {
            if conn.gateway_mode != GatewayMode::ManagedCaddy {
                continue;
            }
            for p in &self.proxies {
                if p.connection_id == conn.id {
                    for d in &p.custom_domains {
                        let clean = d.trim().to_ascii_lowercase();
                        if !clean.is_empty() && !clean.contains('*') && !conn.is_domain_synced(&clean) {
                            conn.caddy_synced_domains.push(clean);
                            synced_count += 1;
                        }
                    }
                }
            }
        }
        for p in &mut self.proxies {
            if let Some(conn) = self.connections.iter().find(|c| c.id == p.connection_id) {
                let prev_pending = matches!(p.caddy_sync, CaddySyncState::Pending { .. });
                p.caddy_sync = p.compute_caddy_sync(conn);
                if prev_pending && p.caddy_sync == CaddySyncState::Synced {
                    p.health = HealthStatus::Healthy { latency_ms: 31 };
                }
            }
        }
        if synced_count > 0 {
            self.logs.push(format!(
                "[同步] 已将 {} 个新域名同步到服务器 Caddy 并触发证书自动签发",
                synced_count
            ));
        }
        synced_count
    }
}
