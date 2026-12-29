use std::collections::{HashMap, HashSet};
use std::time::Instant;

use frp_core::{
    AppSettings, CaddySyncState, FrpcManager, GatewayMode, HealthStatus, ListeningPort,
    ProxyConfig, ProxyItem, ProxyType, ServerConnection, UpdateInfo,
    config::{load_connection_proxies, save_connection_config, to_proxy_item},
    discovery::scan_listening_ports,
    logs::read_frpc_log_tail,
    settings::{
        load_settings, next_admin_port, next_connection_id, save_settings, save_ssh_secret,
    },
    ssh::{RemoteGatewayReport, generate_random_token},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavTab {
    Proxies,
    Discovery,
    Server,
    Logs,
    Settings,
}

impl NavTab {
    pub const ALL: [NavTab; 5] = [
        NavTab::Proxies,
        NavTab::Discovery,
        NavTab::Server,
        NavTab::Logs,
        NavTab::Settings,
    ];

    pub fn title(self) -> &'static str {
        match self {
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
    pub banner_set_at: Option<Instant>,
    pub update_info: Option<UpdateInfo>,
    pub update_checked_msg: String,
    pub server_reports: HashMap<String, RemoteGatewayReport>,
    pub server_errors: HashMap<String, String>,
    /// 用户期望保持运行的隧道节点 ID（用于断线自动重连；手动停止会移除）
    pub desired_running: HashSet<String>,
    /// 连续自动重连失败次数（超过 3 次自动停止重试，避免死循环）
    pub reconnect_failures: HashMap<String, u32>,
    /// 最近 20 次探测的平均延迟历史（ms），用于 KPI 微型实时趋势图
    pub latency_history: Vec<u32>,
    /// 最近 20 次探测的在线代理数历史，用于 KPI 微型实时趋势图
    pub online_history: Vec<usize>,
    /// 实时隧道流量采样（基于内核进程 I/O 计数器，零额外开销）
    pub last_io_bytes: HashMap<String, (u64, u64)>,
    pub last_io_time: Option<Instant>,
    pub total_bps: u64,
    pub total_session_bytes: u64,
    pub traffic_history_kbps: Vec<u32>,
    /// 各本地端口当前活跃 TCP 连接数（ESTABLISHED）
    pub active_conns_by_port: HashMap<u16, u32>,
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
                "[启动] FRP 控制台已加载 · 数据目录: {}",
                frp_core::settings::data_dir().display()
            )],
            frpc_logs: vec![],
            selected_log_conn,
            status_banner: None,
            banner_set_at: None,
            update_info: None,
            update_checked_msg: String::new(),
            server_reports: HashMap::new(),
            server_errors: HashMap::new(),
            desired_running: HashSet::new(),
            reconnect_failures: HashMap::new(),
            latency_history: Vec::new(),
            online_history: Vec::new(),
            last_io_bytes: HashMap::new(),
            last_io_time: None,
            total_bps: 0,
            total_session_bytes: 0,
            traffic_history_kbps: Vec::new(),
            active_conns_by_port: HashMap::new(),
        };
        if this.settings.frpc_path.is_empty() {
            this.push_log("[提示] 未自动发现 frpc.exe，请在设置中配置或放入 resources/frpc/frpc.exe");
        } else {
            let p = this.settings.frpc_path.clone();
            this.push_log(format!("[就绪] frpc 路径: {}", p));
        }
        if this.settings.auto_reconnect && !this.settings.frpc_path.is_empty() {
            this.auto_start_enabled_tunnels();
        }
        this.rebuild_proxy_items();
        this.refresh_listeners();
        this.refresh_frpc_logs();
        this
    }

    /// 应用启动时自动拉起已启用且配置了代理的节点隧道
    pub fn auto_start_enabled_tunnels(&mut self) {
        let candidates: Vec<ServerConnection> = self
            .settings
            .connections
            .iter()
            .filter(|c| {
                c.enabled
                    && !c.host.trim().is_empty()
                    && self
                        .proxies_by_conn
                        .get(&c.id)
                        .is_some_and(|list| !list.is_empty())
            })
            .cloned()
            .collect();
        if candidates.is_empty() {
            return;
        }
        let mut started = 0usize;
        for conn in candidates {
            let list = self
                .proxies_by_conn
                .get(&conn.id)
                .cloned()
                .unwrap_or_default();
            let _ = save_connection_config(&conn, &list);
            match self.frpc.start(&self.settings.frpc_path, &conn) {
                Ok(()) => {
                    self.desired_running.insert(conn.id.clone());
                    self.reconnect_failures.remove(&conn.id);
                    started += 1;
                    self.push_log(format!("[自动启动] 已拉起「{}」隧道", conn.name));
                }
                Err(e) => {
                    self.push_log(format!("[自动启动失败] 「{}」: {}", conn.name, e));
                }
            }
        }
        if started > 0 {
            self.set_banner(true, format!("已自动启动 {} 条隧道", started));
        }
    }

    /// 供后台轮询调用：检测意外退出的 frpc 进程，上报错误并在开启自动重连时拉起（最多连续重试 3 次）
    pub fn check_tunnels_and_reconnect(&mut self) -> bool {
        let mut exited = self.frpc.poll_exited(&self.settings.connections);
        // 兜底：若此前 UI 操作触发 rebuild_proxy_items() -> is_running() 已提前回收了退出子进程，
        // 仍需对 desired_running 中已停机的隧道补齐断线重连，防止漏检
        let desired_ids: Vec<String> = self.desired_running.iter().cloned().collect();
        for cid in desired_ids {
            if !exited.iter().any(|(id, _)| id == &cid) && !self.frpc.is_running(&cid) {
                exited.push((cid, "进程已退出".into()));
            }
        }
        if exited.is_empty() {
            return false;
        }
        for (conn_id, reason) in exited {
            let Some(conn) = self
                .settings
                .connections
                .iter()
                .find(|c| c.id == conn_id)
                .cloned()
            else {
                continue;
            };
            self.push_log(format!("[隧道异常退出] 「{}」: {}", conn.name, reason));
            if !self.desired_running.contains(&conn_id) {
                continue;
            }
            if !self.settings.auto_reconnect {
                self.desired_running.remove(&conn_id);
                self.set_banner(false, format!("「{}」隧道意外退出：{}", conn.name, reason));
                continue;
            }
            let attempts = self.reconnect_failures.entry(conn_id.clone()).or_insert(0);
            if *attempts >= 3 {
                self.desired_running.remove(&conn_id);
                self.set_banner(
                    false,
                    format!(
                        "「{}」连续重连 3 次失败已暂停，最后原因：{}",
                        conn.name, reason
                    ),
                );
                continue;
            }
            *attempts += 1;
            let try_no = *attempts;
            let list = self
                .proxies_by_conn
                .get(&conn_id)
                .cloned()
                .unwrap_or_default();
            let _ = save_connection_config(&conn, &list);
            match self.frpc.start(&self.settings.frpc_path, &conn) {
                Ok(()) => {
                    self.reconnect_failures.remove(&conn_id);
                    self.set_banner(
                        true,
                        format!("「{}」隧道异常中断，已自动重连（第 {} 次）", conn.name, try_no),
                    );
                }
                Err(e) => {
                    self.set_banner(
                        false,
                        format!("「{}」自动重连失败（第 {}/3 次）：{}", conn.name, try_no, e),
                    );
                }
            }
        }
        self.rebuild_proxy_items();
        self.refresh_frpc_logs();
        true
    }

    /// 根据最近一次体检结果判断远端是否明确未安装 `frps`
    pub fn is_remote_frps_missing(&self, conn_id: &str) -> bool {
        self.server_reports
            .get(conn_id)
            .is_some_and(|r| !r.frps_installed)
    }

    pub fn start_all_tunnels(&mut self) {
        let conns = self.settings.connections.clone();
        let mut started = 0usize;
        let mut failed = 0usize;
        let mut skipped_no_frps = 0usize;
        for conn in conns {
            if self.frpc.is_running(&conn.id) {
                continue;
            }
            if self.is_remote_frps_missing(&conn.id) {
                skipped_no_frps += 1;
                self.push_log(format!(
                    "[跳过启动] 「{}」远端尚未安装 frps，请先一键部署",
                    conn.name
                ));
                continue;
            }
            let list = self
                .proxies_by_conn
                .get(&conn.id)
                .cloned()
                .unwrap_or_default();
            let _ = save_connection_config(&conn, &list);
            match self.frpc.start(&self.settings.frpc_path, &conn) {
                Ok(()) => {
                    self.desired_running.insert(conn.id.clone());
                    self.reconnect_failures.remove(&conn.id);
                    started += 1;
                }
                Err(e) => {
                    failed += 1;
                    self.push_log(format!("[启动失败] 「{}」: {}", conn.name, e));
                }
            }
        }
        self.rebuild_proxy_items();
        self.refresh_frpc_logs();
        if failed > 0 {
            self.set_banner(
                false,
                format!("已启动 {} 条隧道，{} 条失败（详情见日志）", started, failed),
            );
        } else if skipped_no_frps > 0 && started == 0 {
            self.set_banner(
                false,
                format!("跳过 {} 台未安装 frps 的节点，请先前往「服务器」一键部署 frps", skipped_no_frps),
            );
        } else if skipped_no_frps > 0 {
            self.set_banner(
                true,
                format!("已启动 {} 条隧道（已跳过 {} 台未安装 frps 的节点）", started, skipped_no_frps),
            );
        } else if started > 0 {
            self.set_banner(true, format!("已启动全部 {} 条隧道", started));
        }
    }

    pub fn stop_all_tunnels(&mut self) {
        self.desired_running.clear();
        self.reconnect_failures.clear();
        self.frpc.stop_all();
        self.rebuild_proxy_items();
        self.set_banner(true, "已停止全部隧道");
    }

    /// 采样所有运行中 frpc 子进程的内核 I/O 吞吐量，计算实时隧道速率 (B/s) 与累计流量
    pub fn sample_traffic(&mut self) {
        let now = Instant::now();
        let cur = self.frpc.sample_io_bytes();
        let sum_now: u64 = cur.values().map(|(r, w)| r.saturating_add(*w)).sum();
        self.total_session_bytes = sum_now;

        if let Some(prev_t) = self.last_io_time {
            let dt = now.duration_since(prev_t).as_secs_f64().max(0.2);
            let mut delta_bytes: u64 = 0;
            for (cid, (r, w)) in &cur {
                let total_c = r.saturating_add(*w);
                if let Some((pr, pw)) = self.last_io_bytes.get(cid) {
                    let prev_c = pr.saturating_add(*pw);
                    delta_bytes = delta_bytes.saturating_add(total_c.saturating_sub(prev_c));
                }
            }
            self.total_bps = (delta_bytes as f64 / dt) as u64;
            let kbps = (self.total_bps / 1024) as u32;
            self.traffic_history_kbps.push(kbps);
            if self.traffic_history_kbps.len() > 20 {
                let drop_n = self.traffic_history_kbps.len() - 20;
                self.traffic_history_kbps.drain(0..drop_n);
            }
        }
        self.last_io_bytes = cur;
        self.last_io_time = Some(now);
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
        self.banner_set_at = Some(Instant::now());
    }

    /// 自动收起已展示足够时间的底部 Toast（成功提示 4 秒、告警提示 10 秒），避免长期遮挡底部动态区
    pub fn expire_banner_if_needed(&mut self) -> bool {
        if let (Some((ok, _)), Some(at)) = (&self.status_banner, self.banner_set_at) {
            let ttl_secs = if *ok { 4 } else { 10 };
            if at.elapsed().as_secs() >= ttl_secs {
                self.status_banner = None;
                self.banner_set_at = None;
                return true;
            }
        }
        false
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
            conn.id = next_connection_id(&self.settings.connections);
            conn.admin_port = next_admin_port(&self.settings.connections);
        }
        let cid = conn.id.clone();
        let mut needs_frpc_restart = false;
        if let Some(existing) = self
            .settings
            .connections
            .iter_mut()
            .find(|c| c.id == cid)
        {
            needs_frpc_restart = existing.host != conn.host
                || existing.frp_port != conn.frp_port
                || existing.auth_token != conn.auth_token
                || existing.gateway_mode != conn.gateway_mode;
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
        let mut restarted = false;
        if needs_frpc_restart && self.frpc.is_running(&cid) && !self.settings.frpc_path.is_empty() {
            self.frpc.stop(&cid);
            if let Err(e) = self.frpc.start(&self.settings.frpc_path, &conn) {
                self.rebuild_proxy_items();
                self.set_banner(
                    false,
                    format!("节点「{}」已保存，但重启隧道失败: {}", conn.name, e),
                );
                return cid;
            }
            restarted = true;
        }
        self.rebuild_proxy_items();
        if restarted {
            self.set_banner(true, format!("已保存服务器节点「{}」并重启隧道生效", conn.name));
        } else {
            self.set_banner(true, format!("已保存服务器节点「{}」", conn.name));
        }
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
            let mut conn_params_changed = c.gateway_mode != rep.gateway_mode;
            c.gateway_mode = rep.gateway_mode.clone();
            if rep.gateway_mode == GatewayMode::ManagedCaddy {
                c.set_caddy_synced_domains(rep.caddy_domains.clone());
            }
            if let Some(bp) = rep.remote_bind_port
                && bp > 0
                && c.frp_port != bp
            {
                c.frp_port = bp;
                conn_params_changed = true;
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
                conn_params_changed = true;
                backfilled.push("auth.token".to_string());
            } else if !rep.frps_installed && c.auth_token.trim().is_empty() {
                c.auth_token = generate_random_token(20);
                conn_params_changed = true;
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
                if conn_params_changed && !self.settings.frpc_path.is_empty() {
                    self.frpc.stop(conn_id);
                    let _ = self.frpc.start(&self.settings.frpc_path, &conn_snap);
                } else {
                    let _ = self.frpc.reload(&self.settings.frpc_path, &conn_snap);
                }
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
        self.desired_running.remove(conn_id);
        self.reconnect_failures.remove(conn_id);
        self.server_reports.remove(conn_id);
        self.server_errors.remove(conn_id);
        let _ = save_ssh_secret(conn_id, "");
        self.settings.connections.retain(|c| c.id != conn_id);
        self.proxies_by_conn.remove(conn_id);
        if self.active_conn_filter.as_deref() == Some(conn_id) {
            self.active_conn_filter = None;
        }
        if self.selected_log_conn.as_deref() == Some(conn_id) {
            self.selected_log_conn = self.settings.connections.first().map(|c| c.id.clone());
            self.refresh_frpc_logs();
        }
        let _ = save_settings(&self.settings);
        self.rebuild_proxy_items();
        self.set_banner(true, "已删除服务器节点");
    }

    /// 检查目标节点下是否已存在同名代理（编辑自身且未改名时通过 `exclude_name` 排除自己）
    pub fn has_duplicate_proxy_name(
        &self,
        conn_id: &str,
        name: &str,
        exclude_name: Option<&str>,
    ) -> bool {
        self.proxies_by_conn
            .get(conn_id)
            .is_some_and(|list| {
                list.iter()
                    .any(|p| p.name == name && exclude_name != Some(p.name.as_str()))
            })
    }

    pub fn save_proxy(&mut self, conn_id: &str, proxy: ProxyConfig, original_name: Option<&str>) {
        if let Err(e) = proxy.validate() {
            self.set_banner(false, e.to_string());
            return;
        }
        if self.has_duplicate_proxy_name(conn_id, &proxy.name, original_name) {
            self.set_banner(
                false,
                format!("该节点下已存在同名代理「{}」，请更换名称", proxy.name),
            );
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

        let mut auto_started = false;
        let reloaded = if self.settings.auto_reload {
            if self.frpc.is_running(conn_id) {
                self.frpc
                    .reload(&self.settings.frpc_path, &conn)
                    .unwrap_or(false)
            } else if !self.settings.frpc_path.is_empty() && !self.is_remote_frps_missing(conn_id) {
                if self.frpc.start(&self.settings.frpc_path, &conn).is_ok() {
                    self.desired_running.insert(conn_id.to_string());
                    self.reconnect_failures.remove(conn_id);
                    auto_started = true;
                }
                false
            } else {
                false
            }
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

        let suffix = if reloaded {
            "并已热重载"
        } else if auto_started {
            "并已自动启动隧道"
        } else {
            ""
        };

        if needs_caddy {
            self.set_banner(
                false,
                format!(
                    "代理「{}」已保存{}，但域名尚未同步到 Caddy，请点「同步 Caddy」",
                    proxy.name, suffix
                ),
            );
        } else {
            self.set_banner(true, format!("代理「{}」已保存{}", proxy.name, suffix));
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
            self.desired_running.remove(conn_id);
            self.reconnect_failures.remove(conn_id);
            self.frpc.stop(conn_id);
            self.set_banner(true, format!("已停止「{}」隧道", conn.name));
        } else {
            if self.is_remote_frps_missing(conn_id) {
                self.set_banner(
                    false,
                    format!("「{}」远端尚未安装 frps，请先点击「一键部署 frps」后再启动隧道", conn.name),
                );
                return;
            }
            let list = self.proxies_by_conn.get(conn_id).cloned().unwrap_or_default();
            let _ = save_connection_config(&conn, &list);
            match self.frpc.start(&self.settings.frpc_path, &conn) {
                Ok(()) => {
                    self.desired_running.insert(conn_id.to_string());
                    self.reconnect_failures.remove(conn_id);
                    self.set_banner(true, format!("已启动「{}」隧道", conn.name));
                }
                Err(e) => {
                    self.desired_running.remove(conn_id);
                    self.set_banner(false, format!("启动「{}」失败: {}", conn.name, e));
                }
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

    /// 远端彻底卸载托管 Caddy 后，重置本地网关模式为直连端口并清空已同步域名
    pub fn clear_managed_caddy(&mut self, conn_id: &str) {
        if let Some(conn) = self
            .settings
            .connections
            .iter_mut()
            .find(|c| c.id == conn_id)
        {
            conn.gateway_mode = GatewayMode::None;
            conn.set_caddy_synced_domains(vec![]);
        }
        let _ = save_settings(&self.settings);
        self.rebuild_proxy_items();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_proxy(name: &str) -> ProxyConfig {
        ProxyConfig {
            name: name.into(),
            proxy_type: ProxyType::Tcp,
            local_ip: "127.0.0.1".into(),
            local_port: 8080,
            remote_port: Some(18080),
            custom_domains: vec![],
            use_compression: true,
        }
    }

    #[test]
    fn duplicate_proxy_name_detection_respects_self_and_node_boundary() {
        let mut data = AppData {
            settings: AppSettings::default(),
            proxies_by_conn: HashMap::new(),
            proxies: vec![],
            active_conn_filter: None,
            frpc: FrpcManager::new(),
            listeners: vec![],
            logs: vec![],
            frpc_logs: vec![],
            selected_log_conn: None,
            status_banner: None,
            banner_set_at: None,
            update_info: None,
            update_checked_msg: String::new(),
            server_reports: HashMap::new(),
            server_errors: HashMap::new(),
            desired_running: HashSet::new(),
            reconnect_failures: HashMap::new(),
            latency_history: vec![],
            online_history: vec![],
            last_io_bytes: HashMap::new(),
            last_io_time: None,
            total_bps: 0,
            total_session_bytes: 0,
            traffic_history_kbps: vec![],
            active_conns_by_port: HashMap::new(),
        };
        data.proxies_by_conn
            .insert("c-1".into(), vec![sample_proxy("web"), sample_proxy("rdp")]);

        // 新增同名代理必须拦截
        assert!(data.has_duplicate_proxy_name("c-1", "web", None));
        // 编辑自身且未改名允许
        assert!(!data.has_duplicate_proxy_name("c-1", "web", Some("web")));
        // 编辑 web 改名为已存在的 rdp 必须拦截
        assert!(data.has_duplicate_proxy_name("c-1", "rdp", Some("web")));
        // 不同服务器节点下允许同名
        assert!(!data.has_duplicate_proxy_name("c-2", "web", None));
    }

    #[test]
    fn check_tunnels_and_reconnect_catches_stopped_desired_tunnel_even_after_reap() {
        let mut data = AppData {
            settings: AppSettings {
                auto_reconnect: false,
                connections: vec![ServerConnection {
                    id: "c-1".into(),
                    name: "测试节点".into(),
                    host: "127.0.0.1".into(),
                    ssh_port: 22,
                    ssh_user: "root".into(),
                    frp_port: 7000,
                    auth_token: String::new(),
                    admin_port: 7400,
                    admin_user: "admin".into(),
                    admin_password: "pw".into(),
                    vhost_http_port: 8080,
                    gateway_mode: GatewayMode::None,
                    caddy_synced_domains: vec![],
                    enabled: true,
                    tunnel_running: false,
                }],
                ..AppSettings::default()
            },
            proxies_by_conn: HashMap::new(),
            proxies: vec![],
            active_conn_filter: None,
            frpc: FrpcManager::new(),
            listeners: vec![],
            logs: vec![],
            frpc_logs: vec![],
            selected_log_conn: None,
            status_banner: None,
            banner_set_at: None,
            update_info: None,
            update_checked_msg: String::new(),
            server_reports: HashMap::new(),
            server_errors: HashMap::new(),
            desired_running: HashSet::from(["c-1".to_string()]),
            reconnect_failures: HashMap::new(),
            latency_history: vec![],
            online_history: vec![],
            last_io_bytes: HashMap::new(),
            last_io_time: None,
            total_bps: 0,
            total_session_bytes: 0,
            traffic_history_kbps: vec![],
            active_conns_by_port: HashMap::new(),
        };
        // 即使 frpc.children 已被 is_running() 提前清空，desired_running 中的 c-1 仍必须被检测到并处理
        assert!(data.check_tunnels_and_reconnect());
        assert!(!data.desired_running.contains("c-1"));
        assert!(data.logs.iter().any(|l| l.contains("隧道异常退出")));
    }

    #[test]
    fn toggle_tunnel_blocks_when_remote_frps_not_installed() {
        let mut data = AppData {
            settings: AppSettings {
                connections: vec![ServerConnection {
                    id: "c-1".into(),
                    name: "Emily".into(),
                    host: "154.36.178.159".into(),
                    ssh_port: 22,
                    ssh_user: "root".into(),
                    frp_port: 7000,
                    auth_token: String::new(),
                    admin_port: 7400,
                    admin_user: "admin".into(),
                    admin_password: "pw".into(),
                    vhost_http_port: 8080,
                    gateway_mode: GatewayMode::None,
                    caddy_synced_domains: vec![],
                    enabled: true,
                    tunnel_running: false,
                }],
                ..AppSettings::default()
            },
            proxies_by_conn: HashMap::new(),
            proxies: vec![],
            active_conn_filter: None,
            frpc: FrpcManager::new(),
            listeners: vec![],
            logs: vec![],
            frpc_logs: vec![],
            selected_log_conn: None,
            status_banner: None,
            banner_set_at: None,
            update_info: None,
            update_checked_msg: String::new(),
            server_reports: HashMap::from([(
                "c-1".to_string(),
                RemoteGatewayReport {
                    ssh_latency_ms: 100,
                    os_info: "Debian 12".into(),
                    frps_installed: false,
                    frps_running: false,
                    frps_version: String::new(),
                    remote_bind_port: None,
                    remote_vhost_http_port: None,
                    remote_auth_token: None,
                    remote_frps_toml: String::new(),
                    port443_owner: String::new(),
                    gateway_mode: GatewayMode::None,
                    caddy_domains: vec![],
                },
            )]),
            server_errors: HashMap::new(),
            desired_running: HashSet::new(),
            reconnect_failures: HashMap::new(),
            latency_history: vec![],
            online_history: vec![],
            last_io_bytes: HashMap::new(),
            last_io_time: None,
            total_bps: 0,
            total_session_bytes: 0,
            traffic_history_kbps: vec![],
            active_conns_by_port: HashMap::new(),
        };
        assert!(data.is_remote_frps_missing("c-1"));
        data.toggle_tunnel("c-1");
        assert!(!data.desired_running.contains("c-1"));
        assert!(matches!(
            &data.status_banner,
            Some((false, msg)) if msg.contains("尚未安装 frps")
        ));
    }
}
