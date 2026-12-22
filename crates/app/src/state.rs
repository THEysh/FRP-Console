use std::collections::HashMap;

use frp_core::{
    AppSettings, CaddySyncState, FrpcManager, GatewayMode, HealthStatus, ListeningPort,
    ProxyConfig, ProxyItem, ProxyType, ServerConnection, UpdateInfo,
    config::{load_connection_proxies, save_connection_config, to_proxy_item},
    discovery::scan_listening_ports,
    logs::read_frpc_log_tail,
    settings::{load_settings, next_admin_port, save_settings, save_ssh_secret},
    ssh::{RemoteGatewayReport, generate_random_token},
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
            Self::Server => "服务器",
            Self::Logs => "日志",
            Self::Settings => "设置",
        }
    }
}

pub struct AppData {
    pub settings: AppSettings,
    pub proxies_by_conn: HashMap<String, Vec<ProxyConfig>>,
    pub proxies: Vec<ProxyItem>,
    pub active_conn_filter: Option<String>,
    pub frpc: FrpcManager,
    pub listeners: Vec<ListeningPort>,
    pub logs: Vec<String>,
    pub frpc_logs: Vec<String>,
    pub selected_log_conn: Option<String>,
    pub status_banner: Option<(bool, String)>,
    pub update_info: Option<UpdateInfo>,
    pub update_checked_msg: String,
    pub server_reports: HashMap<String, RemoteGatewayReport>,
    pub server_errors: HashMap<String, String>,
}

impl AppData {
    pub fn load() -> Self {
        // 启动时先清扫上次异常退出可能残留的 v2 孤儿 frpc.exe
        FrpcManager::cleanup_stale_v2_processes();
        let settings = load_settings();
        let mut proxies_by_conn = HashMap::new();
        for conn in &settings.connections {
            let list = load_connection_proxies(&conn.id);
            proxies_by_conn.insert(conn.id.clone(), list);
        }
        let selected_log_conn = settings.connections.first().map(|c| c.id.clone());
        let mut this = Self {
            settings,
            proxies_by_conn,
            proxies: vec![],
            active_conn_filter: None,
            frpc: FrpcManager::new(),
            listeners: vec![],
            logs: vec![format!(
                "[启动] FRP-Console v2 已加载 · 数据目录: {}",
                frp_core::settings::data_dir().display()
            )],
            frpc_logs: vec![],
            selected_log_conn,
            status_banner: None,
            update_info: None,
            update_checked_msg: String::new(),
            server_reports: HashMap::new(),
            server_errors: HashMap::new(),
        };
        if this.settings.frpc_path.is_empty() {
            this.push_log("[提示] 未自动发现 frpc.exe，请在设置中配置或放入 resources/frpc/frpc.exe");
        } else {
            let p = this.settings.frpc_path.clone();
            this.push_log(format!("[就绪] frpc 路径: {}", p));
        }
        this.rebuild_proxy_items();
        this.refresh_listeners();
        this.refresh_frpc_logs();
        this
    }

    pub fn push_log(&mut self, msg: impl Into<String>) {
        self.logs.push(msg.into());
        if self.logs.len() > 300 {
            let drop_n = self.logs.len() - 300;
            self.logs.drain(0..drop_n);
        }
    }

    pub fn set_banner(&mut self, ok: bool, msg: impl Into<String>) {
        let text = msg.into();
        self.push_log(format!("[{}] {}", if ok { "OK" } else { "WARN" }, text));
        self.status_banner = Some((ok, text));
    }

    pub fn rebuild_proxy_items(&mut self) {
        let prev_health: HashMap<(String, String), HealthStatus> = self
            .proxies
            .iter()
            .map(|p| ((p.connection_id.clone(), p.name.clone()), p.health.clone()))
            .collect();

        let mut items = Vec::new();
        for conn in &mut self.settings.connections {
            conn.tunnel_running = self.frpc.is_running(&conn.id);
            if let Some(list) = self.proxies_by_conn.get(&conn.id) {
                for cfg in list {
                    let mut item = to_proxy_item(conn, cfg);
                    if let Some(h) = prev_health.get(&(conn.id.clone(), cfg.name.clone())) {
                        item.health = h.clone();
                    }
                    items.push(item);
                }
            }
        }
        self.proxies = items;
    }

    pub fn pending_caddy_proxies(&self) -> Vec<&ProxyItem> {
        self.proxies
            .iter()
            .filter(|p| matches!(p.caddy_sync, CaddySyncState::Pending { .. }))
            .collect()
    }

    pub fn add_or_update_connection(
        &mut self,
        mut conn: ServerConnection,
        ssh_password: Option<String>,
    ) -> String {
        if conn.id.trim().is_empty() {
            let idx = self.settings.connections.len() + 1;
            conn.id = format!("c-{}", idx);
            conn.admin_port = next_admin_port(&self.settings.connections);
        }
        let cid = conn.id.clone();
        if let Some(existing) = self
            .settings
            .connections
            .iter_mut()
            .find(|c| c.id == cid)
        {
            *existing = conn.clone();
        } else {
            self.settings.connections.push(conn.clone());
        }
        if let Some(pw) = ssh_password
            && !pw.is_empty()
            && let Err(e) = save_ssh_secret(&cid, &pw)
        {
            self.set_banner(false, format!("保存 SSH 凭据失败: {}", e));
        }
        let proxies = self.proxies_by_conn.entry(cid.clone()).or_default().clone();
        if let Err(e) = save_connection_config(&conn, &proxies) {
            self.set_banner(false, format!("写入 frpc.toml 失败: {}", e));
            return cid;
        }
        if let Err(e) = save_settings(&self.settings) {
            self.set_banner(false, format!("保存设置失败: {}", e));
            return cid;
        }
        if self.selected_log_conn.is_none() {
            self.selected_log_conn = Some(cid.clone());
        }
        self.rebuild_proxy_items();
        self.set_banner(true, format!("已保存服务器节点「{}」", conn.name));
        cid
    }

    /// 将单次 RTT 深度体检结果应用到服务器档案（自动回填 frps.toml 端口与 Token，告别手工抄写）
    pub fn apply_remote_report(&mut self, conn_id: &str, rep: RemoteGatewayReport) -> String {
        let mut backfilled = Vec::new();
        if let Some(c) = self
            .settings
            .connections
            .iter_mut()
            .find(|x| x.id == conn_id)
        {
            c.gateway_mode = rep.gateway_mode.clone();
            if rep.gateway_mode == GatewayMode::ManagedCaddy {
                c.set_caddy_synced_domains(rep.caddy_domains.clone());
            }
            if let Some(bp) = rep.remote_bind_port
                && bp > 0
                && c.frp_port != bp
            {
                c.frp_port = bp;
                backfilled.push(format!("bindPort={}", bp));
            }
            if let Some(vp) = rep.remote_vhost_http_port
                && vp > 0
                && c.vhost_http_port != vp
            {
                c.vhost_http_port = vp;
                backfilled.push(format!("vhostHTTP={}", vp));
            }
            if let Some(ref tok) = rep.remote_auth_token
                && !tok.is_empty()
                && c.auth_token != *tok
            {
                c.auth_token = tok.clone();
                backfilled.push("auth.token".to_string());
            } else if !rep.frps_installed && c.auth_token.trim().is_empty() {
                c.auth_token = generate_random_token(20);
                backfilled.push("已自动生成强 Token".to_string());
            }
            let conn_snap = c.clone();
            let list = self
                .proxies_by_conn
                .get(conn_id)
                .cloned()
                .unwrap_or_default();
            let _ = save_connection_config(&conn_snap, &list);
            if self.frpc.is_running(conn_id) {
                let _ = self.frpc.reload(&self.settings.frpc_path, &conn_snap);
            }
        }
        let _ = save_settings(&self.settings);
        self.server_errors.remove(conn_id);
        let summary = format!(
            "体检完成（{}ms）· frps {} · 网关 {}{}",
            rep.ssh_latency_ms,
            if !rep.frps_installed {
                "未安装"
            } else if rep.frps_running {
                "运行中"
            } else {
                "未启动"
            },
            rep.gateway_mode.label(),
            if backfilled.is_empty() {
                String::new()
            } else {
                format!(" · 已自动同步 {}", backfilled.join(" / "))
            }
        );
        self.server_reports.insert(conn_id.to_string(), rep);
        self.rebuild_proxy_items();
        summary
    }

    pub fn delete_connection(&mut self, conn_id: &str) {
        self.frpc.stop(conn_id);
        self.settings.connections.retain(|c| c.id != conn_id);
        self.proxies_by_conn.remove(conn_id);
        if self.active_conn_filter.as_deref() == Some(conn_id) {
            self.active_conn_filter = None;
        }
        let _ = save_settings(&self.settings);
        self.rebuild_proxy_items();
        self.set_banner(true, "已删除服务器节点");
    }

    pub fn save_proxy(&mut self, conn_id: &str, proxy: ProxyConfig, original_name: Option<&str>) {
        if let Err(e) = proxy.validate() {
            self.set_banner(false, e.to_string());
            return;
        }
        let Some(conn) = self
            .settings
            .connections
            .iter()
            .find(|c| c.id == conn_id)
            .cloned()
        else {
            self.set_banner(false, "目标服务器节点不存在，请先在「服务器」页添加节点");
            return;
        };

        let list = self.proxies_by_conn.entry(conn_id.to_string()).or_default();
        if let Some(old) = original_name {
            if let Some(pos) = list.iter().position(|p| p.name == old) {
                list[pos] = proxy.clone();
            } else {
                list.push(proxy.clone());
            }
        } else if let Some(pos) = list.iter().position(|p| p.name == proxy.name) {
            list[pos] = proxy.clone();
        } else {
            list.push(proxy.clone());
        }

        if let Err(e) = save_connection_config(&conn, list) {
            self.set_banner(false, format!("写入 frpc.toml 失败: {}", e));
            return;
        }

        let reloaded = if self.settings.auto_reload {
            self.frpc
                .reload(&self.settings.frpc_path, &conn)
                .unwrap_or(false)
        } else {
            false
        };

        self.rebuild_proxy_items();
        let needs_caddy = conn.gateway_mode == GatewayMode::ManagedCaddy
            && matches!(proxy.proxy_type, ProxyType::Http | ProxyType::Https)
            && proxy
                .custom_domains
                .iter()
                .any(|d| !d.contains('*') && !conn.is_domain_synced(d));

        if needs_caddy {
            self.set_banner(
                false,
                format!(
                    "代理「{}」已保存{}，但域名尚未同步到 Caddy，请点「同步 Caddy」",
                    proxy.name,
                    if reloaded { "并热重载" } else { "" }
                ),
            );
        } else {
            self.set_banner(
                true,
                format!(
                    "代理「{}」已保存{}",
                    proxy.name,
                    if reloaded { "并已热重载" } else { "" }
                ),
            );
        }
    }

    pub fn delete_proxy(&mut self, conn_id: &str, proxy_name: &str) {
        let Some(conn) = self
            .settings
            .connections
            .iter()
            .find(|c| c.id == conn_id)
            .cloned()
        else {
            return;
        };
        if let Some(list) = self.proxies_by_conn.get_mut(conn_id) {
            list.retain(|p| p.name != proxy_name);
            let _ = save_connection_config(&conn, list);
            let _ = self.frpc.reload(&self.settings.frpc_path, &conn);
        }
        self.rebuild_proxy_items();
        self.set_banner(true, format!("已删除代理「{}」", proxy_name));
    }

    pub fn toggle_tunnel(&mut self, conn_id: &str) {
        let Some(conn) = self
            .settings
            .connections
            .iter()
            .find(|c| c.id == conn_id)
            .cloned()
        else {
            return;
        };
        if self.frpc.is_running(conn_id) {
            self.frpc.stop(conn_id);
            self.set_banner(true, format!("已停止「{}」隧道", conn.name));
        } else {
            let list = self.proxies_by_conn.get(conn_id).cloned().unwrap_or_default();
            let _ = save_connection_config(&conn, &list);
            match self.frpc.start(&self.settings.frpc_path, &conn) {
                Ok(()) => self.set_banner(true, format!("已启动「{}」隧道", conn.name)),
                Err(e) => self.set_banner(false, format!("启动「{}」失败: {}", conn.name, e)),
            }
        }
        self.rebuild_proxy_items();
        self.refresh_frpc_logs();
    }

    pub fn reload_tunnel(&mut self, conn_id: &str) {
        let Some(conn) = self
            .settings
            .connections
            .iter()
            .find(|c| c.id == conn_id)
            .cloned()
        else {
            return;
        };
        match self.frpc.reload(&self.settings.frpc_path, &conn) {
            Ok(true) => self.set_banner(true, format!("「{}」热重载成功", conn.name)),
            Ok(false) => self.set_banner(false, format!("「{}」隧道未运行，无需重载", conn.name)),
            Err(e) => self.set_banner(false, format!("热重载失败: {}", e)),
        }
    }

    pub fn refresh_listeners(&mut self) {
        self.listeners = scan_listening_ports();
    }

    pub fn refresh_frpc_logs(&mut self) {
        if let Some(ref cid) = self.selected_log_conn {
            self.frpc_logs = read_frpc_log_tail(cid, 120);
        } else {
            self.frpc_logs.clear();
        }
    }

    /// 标记指定连接的 Caddy 域名已同步（供 SSH 同步成功后回写持久化）
    pub fn mark_caddy_synced(&mut self, conn_id: &str, domains: Vec<String>) {
        if let Some(conn) = self
            .settings
            .connections
            .iter_mut()
            .find(|c| c.id == conn_id)
        {
            conn.gateway_mode = GatewayMode::ManagedCaddy;
            conn.set_caddy_synced_domains(domains);
        }
        let _ = save_settings(&self.settings);
        self.rebuild_proxy_items();
    }
}
