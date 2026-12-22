use std::collections::HashMap;
use std::time::Duration;

use frp_core::{
    CaddySyncState, GatewayMode, HealthStatus, ProxyConfig, ProxyItem, ProxyType, ServerConnection,
    discovery::scan_listening_ports,
    frpc::fetch_runtime_status,
    health::check_proxy_health,
    settings::{
        discover_frpc_binary, is_launch_at_login_enabled, open_url_in_browser, read_ssh_secret,
        save_settings, set_launch_at_login,
    },
    ssh::{
        bootstrap_frps_over_ssh, collect_caddy_routes, control_frps_over_ssh, fetch_remote_logs,
        inspect_remote_gateway, install_caddy_over_ssh, open_system_ssh_terminal,
        render_external_gateway_snippet, sync_caddy_over_ssh,
    },
    updater::check_for_update,
};
use gpui_kit::{
    component::{
        Sizable, Theme, ThemeMode, TitleBar,
        button::{Button, ButtonVariants},
        input::{Input, InputState},
    },
    prelude::FluentBuilder,
    *,
};

use crate::palette::Palette;
use crate::state::{AppData, NavTab};

#[derive(Debug, Clone, PartialEq, Eq)]
enum ActiveModal {
    None,
    ProxyEditor,
    ServerEditor,
    RemoteConfigViewer { title: String, content: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LogSource {
    App,
    Frpc,
    RemoteFrps,
    RemoteCaddy,
}

pub struct FrpConsoleApp {
    tab: NavTab,
    dark_mode: bool,
    show_inspector: bool,
    selected_proxy_idx: Option<usize>,
    selected_server_idx: Option<usize>,
    busy_task: Option<String>,
    launch_at_login: bool,
    data: AppData,
    search_input: Entity<InputState>,

    // 弹窗表单状态
    modal: ActiveModal,
    // Proxy 编辑器
    editing_proxy_orig: Option<String>,
    proxy_conn_id: String,
    proxy_type: ProxyType,
    p_name: Entity<InputState>,
    p_local_ip: Entity<InputState>,
    p_local_port: Entity<InputState>,
    p_target: Entity<InputState>,

    // Server 编辑器
    editing_server_id: Option<String>,
    server_gw_mode: GatewayMode,
    s_name: Entity<InputState>,
    s_host: Entity<InputState>,
    s_ssh_port: Entity<InputState>,
    s_ssh_user: Entity<InputState>,
    s_ssh_pass: Entity<InputState>,
    s_frp_port: Entity<InputState>,
    s_token: Entity<InputState>,
    s_vhost_port: Entity<InputState>,

    // 日志源
    log_source: LogSource,
    remote_logs: Vec<String>,

    _subscriptions: Vec<Subscription>,
}

impl FrpConsoleApp {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let data = AppData::load();
        let dark_mode = data.settings.dark_mode;
        let launch_at_login = is_launch_at_login_enabled();
        Theme::change(
            if dark_mode {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            },
            Some(window),
            cx,
        );

        let search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("搜索代理、域名、本地端口或进程名…")
        });
        let p_name = cx.new(|cx| InputState::new(window, cx).placeholder("例如: jellyfin / rdp"));
        let p_local_ip = cx.new(|cx| InputState::new(window, cx).placeholder("127.0.0.1"));
        let p_local_port = cx.new(|cx| InputState::new(window, cx).placeholder("例如: 8096"));
        let p_target = cx
            .new(|cx| InputState::new(window, cx).placeholder("域名（如 app.example.com）或远端端口"));

        let s_name = cx.new(|cx| InputState::new(window, cx).placeholder("例如: 成都节点"));
        let s_host = cx.new(|cx| InputState::new(window, cx).placeholder("服务器公网 IP 或域名"));
        let s_ssh_port = cx.new(|cx| InputState::new(window, cx).placeholder("22"));
        let s_ssh_user = cx.new(|cx| InputState::new(window, cx).placeholder("root"));
        let s_ssh_pass = cx.new(|cx| {
            InputState::new(window, cx).placeholder("SSH 密码（DPAPI 加密保存，留空不修改）")
        });
        let s_frp_port = cx.new(|cx| InputState::new(window, cx).placeholder("7000（留空自动读取）"));
        let s_token = cx.new(|cx| InputState::new(window, cx).placeholder("留空自动从服务器读取 / 部署时自动生成"));
        let s_vhost_port = cx.new(|cx| InputState::new(window, cx).placeholder("8080（留空自动读取）"));

        let sub = cx.observe(&search_input, |_, _, cx| cx.notify());
        let first_conn_id = data
            .settings
            .connections
            .first()
            .map(|c| c.id.clone())
            .unwrap_or_default();

        let app = Self {
            tab: NavTab::Proxies,
            dark_mode,
            show_inspector: true,
            selected_proxy_idx: if data.proxies.is_empty() {
                None
            } else {
                Some(0)
            },
            selected_server_idx: if data.settings.connections.is_empty() {
                None
            } else {
                Some(0)
            },
            busy_task: None,
            launch_at_login,
            data,
            search_input,
            modal: ActiveModal::None,
            editing_proxy_orig: None,
            proxy_conn_id: first_conn_id,
            proxy_type: ProxyType::Http,
            p_name,
            p_local_ip,
            p_local_port,
            p_target,
            editing_server_id: None,
            server_gw_mode: GatewayMode::ManagedCaddy,
            s_name,
            s_host,
            s_ssh_port,
            s_ssh_user,
            s_ssh_pass,
            s_frp_port,
            s_token,
            s_vhost_port,
            log_source: LogSource::App,
            remote_logs: vec![],
            _subscriptions: vec![sub],
        };

        // 启动后台静默定时三层健康探测（每 5 秒一轮，完全在后台线程执行，零阻塞 UI）
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(5)).await;
                let snapshot = this
                    .update(cx, |this, _| {
                        if this.data.proxies.is_empty() {
                            return None;
                        }
                        this.data.rebuild_proxy_items();
                        Some((
                            this.data.settings.connections.clone(),
                            this.data.proxies.clone(),
                        ))
                    })
                    .ok()
                    .flatten();
                let Some((conns, proxies)) = snapshot else {
                    continue;
                };
                let results = cx
                    .background_executor()
                    .spawn(async move { probe_all_in_background(conns, proxies) })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    apply_health_results(&mut this.data.proxies, &results);
                    cx.notify();
                });
            }
        })
        .detach();

        app
    }

    fn palette(&self) -> Palette {
        Palette::for_mode(self.dark_mode)
    }

    fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dark_mode = !self.dark_mode;
        self.data.settings.dark_mode = self.dark_mode;
        let _ = save_settings(&self.data.settings);
        Theme::change(
            if self.dark_mode {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            },
            Some(window),
            cx,
        );
        cx.notify();
    }

    // ---------------- 全异步后台任务 ----------------

    fn trigger_health_check_async(&mut self, cx: &mut Context<Self>) {
        self.data.rebuild_proxy_items();
        let conns = self.data.settings.connections.clone();
        let proxies = self.data.proxies.clone();
        self.busy_task = Some("正在执行三层健康探测…".into());
        cx.notify();

        cx.spawn(async move |this, cx| {
            let results = cx
                .background_executor()
                .spawn(async move { probe_all_in_background(conns, proxies) })
                .await;
            let _ = this.update(cx, |this, cx| {
                apply_health_results(&mut this.data.proxies, &results);
                this.busy_task = None;
                this.data.set_banner(true, "三层健康探测已完成");
                cx.notify();
            });
        })
        .detach();
    }

    fn trigger_scan_listeners_async(&mut self, cx: &mut Context<Self>) {
        self.busy_task = Some("正在扫描本机监听端口…".into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let list = cx
                .background_executor()
                .spawn(async move { scan_listening_ports() })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.data.listeners = list;
                this.busy_task = None;
                cx.notify();
            });
        })
        .detach();
    }

    fn sync_caddy_for_conn(&mut self, conn_id: &str, cx: &mut Context<Self>) {
        let Some(conn) = self
            .data
            .settings
            .connections
            .iter()
            .find(|c| c.id == conn_id)
            .cloned()
        else {
            return;
        };
        let Some(password) = read_ssh_secret(&conn.id) else {
            self.data.set_banner(
                false,
                format!("「{}」尚未保存 SSH 密码，请编辑该服务器填入密码后再同步", conn.name),
            );
            cx.notify();
            return;
        };
        let routes = collect_caddy_routes(&conn, &self.data.proxies);
        self.busy_task = Some(format!("正在同步「{}」Caddy 域名…", conn.name));
        cx.notify();

        cx.spawn(async move |this, cx| {
            let conn_bg = conn.clone();
            let res = cx
                .background_executor()
                .spawn(async move { sync_caddy_over_ssh(&conn_bg, &password, &routes) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.busy_task = None;
                match res {
                    Ok(domains) => {
                        this.data.mark_caddy_synced(&conn.id, domains.clone());
                        this.data.set_banner(
                            true,
                            format!(
                                "已同步 {} 个域名到「{}」Caddy（{}），约 5~10 秒自动出证",
                                domains.len(),
                                conn.name,
                                domains.join("、")
                            ),
                        );
                    }
                    Err(e) => {
                        this.data
                            .set_banner(false, format!("同步「{}」Caddy 失败: {}", conn.name, e));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn install_caddy_for_conn(&mut self, conn_id: &str, cx: &mut Context<Self>) {
        let Some(conn) = self
            .data
            .settings
            .connections
            .iter()
            .find(|c| c.id == conn_id)
            .cloned()
        else {
            return;
        };
        let Some(password) = read_ssh_secret(&conn.id) else {
            self.data.set_banner(
                false,
                format!("「{}」尚未保存 SSH 密码，请先编辑服务器填入密码", conn.name),
            );
            cx.notify();
            return;
        };
        let routes = collect_caddy_routes(&conn, &self.data.proxies);
        self.busy_task = Some(format!("正在为「{}」安装并配置 Caddy…", conn.name));
        cx.notify();

        cx.spawn(async move |this, cx| {
            let conn_bg = conn.clone();
            let res = cx
                .background_executor()
                .spawn(async move { install_caddy_over_ssh(&conn_bg, &password, &routes) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.busy_task = None;
                match res {
                    Ok(domains) => {
                        this.data.mark_caddy_synced(&conn.id, domains.clone());
                        this.data.set_banner(
                            true,
                            format!(
                                "「{}」Caddy 一键安装完成，已同步 {} 个域名",
                                conn.name,
                                domains.len()
                            ),
                        );
                    }
                    Err(e) => {
                        this.data
                            .set_banner(false, format!("安装 Caddy 失败: {}", e));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn bootstrap_frps_for_conn(&mut self, conn_id: &str, cx: &mut Context<Self>) {
        let Some(conn) = self
            .data
            .settings
            .connections
            .iter()
            .find(|c| c.id == conn_id)
            .cloned()
        else {
            return;
        };
        let Some(password) = read_ssh_secret(&conn.id) else {
            self.data.set_banner(
                false,
                format!("「{}」尚未保存 SSH 密码，请先编辑服务器填入密码", conn.name),
            );
            cx.notify();
            return;
        };
        self.busy_task = Some(format!("正在为「{}」一键部署 frps…", conn.name));
        cx.notify();

        cx.spawn(async move |this, cx| {
            let conn_bg = conn.clone();
            let res = cx
                .background_executor()
                .spawn(async move { bootstrap_frps_over_ssh(&conn_bg, &password) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.busy_task = None;
                match res {
                    Ok(status) => {
                        this.data.set_banner(
                            true,
                            format!("「{}」frps 一键部署完成（服务状态：{}），正在刷新体检…", conn.name, status),
                        );
                        this.inspect_gateway_for_conn(&conn.id, cx);
                    }
                    Err(e) => {
                        this.data
                            .set_banner(false, format!("部署 frps 失败: {}", e));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn restart_frps_for_conn(&mut self, conn_id: &str, cx: &mut Context<Self>) {
        let Some(conn) = self
            .data
            .settings
            .connections
            .iter()
            .find(|c| c.id == conn_id)
            .cloned()
        else {
            return;
        };
        let Some(password) = read_ssh_secret(&conn.id) else {
            self.data
                .set_banner(false, format!("「{}」尚未保存 SSH 密码", conn.name));
            cx.notify();
            return;
        };
        self.busy_task = Some(format!("正在重启「{}」frps…", conn.name));
        cx.notify();

        cx.spawn(async move |this, cx| {
            let conn_bg = conn.clone();
            let res = cx
                .background_executor()
                .spawn(async move { control_frps_over_ssh(&conn_bg, &password, "restart") })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.busy_task = None;
                match res {
                    Ok(st) => this
                        .data
                        .set_banner(true, format!("「{}」frps 已重启（{}）", conn.name, st)),
                    Err(e) => this
                        .data
                        .set_banner(false, format!("重启 frps 失败: {}", e)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn inspect_gateway_for_conn(&mut self, conn_id: &str, cx: &mut Context<Self>) {
        let Some(conn) = self
            .data
            .settings
            .connections
            .iter()
            .find(|c| c.id == conn_id)
            .cloned()
        else {
            return;
        };
        let Some(password) = read_ssh_secret(&conn.id) else {
            self.data.set_banner(
                false,
                format!("「{}」尚未保存 SSH 密码，请先编辑服务器填入密码", conn.name),
            );
            cx.notify();
            return;
        };
        self.busy_task = Some(format!("正在探测「{}」网关与 frps 状态…", conn.name));
        cx.notify();

        cx.spawn(async move |this, cx| {
            let conn_bg = conn.clone();
            let res = cx
                .background_executor()
                .spawn(async move { inspect_remote_gateway(&conn_bg, &password) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.busy_task = None;
                match res {
                    Ok(rep) => {
                        let summary = this.data.apply_remote_report(&conn.id, rep);
                        this.data
                            .set_banner(true, format!("「{}」{}", conn.name, summary));
                    }
                    Err(e) => {
                        let msg = e.to_string();
                        this.data.server_errors.insert(conn.id.clone(), msg.clone());
                        this.data
                            .set_banner(false, format!("体检「{}」失败: {}", conn.name, msg));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn load_remote_logs_async(&mut self, unit: &'static str, cx: &mut Context<Self>) {
        let cid = self
            .data
            .selected_log_conn
            .clone()
            .or_else(|| self.data.settings.connections.first().map(|c| c.id.clone()));
        let Some(cid) = cid else {
            self.data.set_banner(false, "还没有配置服务器节点");
            cx.notify();
            return;
        };
        let Some(conn) = self
            .data
            .settings
            .connections
            .iter()
            .find(|c| c.id == cid)
            .cloned()
        else {
            return;
        };
        let Some(password) = read_ssh_secret(&conn.id) else {
            self.data.set_banner(false, "该服务器尚未保存 SSH 密码");
            cx.notify();
            return;
        };
        self.busy_task = Some(format!("正在拉取「{}」远端 {} 日志…", conn.name, unit));
        cx.notify();

        cx.spawn(async move |this, cx| {
            let conn_bg = conn.clone();
            let res = cx
                .background_executor()
                .spawn(async move { fetch_remote_logs(&conn_bg, &password, unit, 120) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.busy_task = None;
                match res {
                    Ok(lines) => {
                        let count = lines.len();
                        this.remote_logs = lines;
                        this.data.set_banner(
                            true,
                            format!("已拉取「{}」远端 {} 日志（{} 行）", conn.name, unit, count),
                        );
                    }
                    Err(e) => {
                        this.data.set_banner(false, format!("拉取远端日志失败: {}", e));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn check_update_async(&mut self, cx: &mut Context<Self>) {
        self.busy_task = Some("正在检查最新版本…".into());
        cx.notify();
        let cur = env!("CARGO_PKG_VERSION").to_string();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { check_for_update(&cur) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.busy_task = None;
                if let Some(info) = res {
                    this.data.set_banner(
                        true,
                        format!("发现新版本 v{}（{}）", info.latest_version, info.source),
                    );
                    this.data.update_info = Some(info);
                } else {
                    this.data.update_checked_msg =
                        format!("当前已是最新版本（v{}）", env!("CARGO_PKG_VERSION"));
                    this.data.set_banner(true, "当前已是最新版本");
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ---------------- 弹窗操作 ----------------

    fn open_new_proxy_modal(
        &mut self,
        preset_name: &str,
        preset_port: Option<u16>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.data.settings.connections.is_empty() {
            self.data
                .set_banner(false, "请先在「服务器」页添加一个服务器节点，再创建代理");
            self.tab = NavTab::Server;
            cx.notify();
            return;
        }
        self.editing_proxy_orig = None;
        self.proxy_conn_id = self
            .data
            .active_conn_filter
            .clone()
            .or_else(|| self.data.settings.connections.first().map(|c| c.id.clone()))
            .unwrap_or_default();
        self.proxy_type = ProxyType::Http;
        self.p_name
            .update(cx, |s, cx| s.set_value(preset_name.to_string(), window, cx));
        self.p_local_ip
            .update(cx, |s, cx| s.set_value("127.0.0.1".to_string(), window, cx));
        self.p_local_port.update(cx, |s, cx| {
            s.set_value(
                preset_port.map(|p| p.to_string()).unwrap_or_default(),
                window,
                cx,
            )
        });
        self.p_target
            .update(cx, |s, cx| s.set_value(String::new(), window, cx));
        self.modal = ActiveModal::ProxyEditor;
        cx.notify();
    }

    fn open_edit_proxy_modal(
        &mut self,
        item: ProxyItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editing_proxy_orig = Some(item.name.clone());
        self.proxy_conn_id = item.connection_id.clone();
        self.proxy_type = item.proxy_type.clone();
        self.p_name
            .update(cx, |s, cx| s.set_value(item.name.clone(), window, cx));
        self.p_local_ip
            .update(cx, |s, cx| s.set_value(item.local_ip.clone(), window, cx));
        self.p_local_port
            .update(cx, |s, cx| s.set_value(item.local_port.to_string(), window, cx));
        let target_val = match item.proxy_type {
            ProxyType::Http | ProxyType::Https => item.custom_domains.join(", "),
            ProxyType::Tcp | ProxyType::Udp => item
                .remote_port
                .map(|p| p.to_string())
                .unwrap_or_default(),
        };
        self.p_target
            .update(cx, |s, cx| s.set_value(target_val, window, cx));
        self.modal = ActiveModal::ProxyEditor;
        cx.notify();
    }

    fn submit_proxy_modal(&mut self, cx: &mut Context<Self>) {
        let name = self.p_name.read(cx).value().trim().to_string();
        let local_ip_raw = self.p_local_ip.read(cx).value().trim().to_string();
        let local_ip = if local_ip_raw.is_empty() {
            "127.0.0.1".to_string()
        } else {
            local_ip_raw
        };
        let local_port: u16 = self.p_local_port.read(cx).value().trim().parse().unwrap_or(0);
        let target_raw = self.p_target.read(cx).value().trim().to_string();

        let (remote_port, custom_domains) = match self.proxy_type {
            ProxyType::Tcp | ProxyType::Udp => (target_raw.parse::<u16>().ok(), vec![]),
            ProxyType::Http | ProxyType::Https => {
                let doms: Vec<String> = target_raw
                    .split([',', '，', ' '])
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                (None, doms)
            }
        };

        let cfg = ProxyConfig {
            name,
            proxy_type: self.proxy_type.clone(),
            local_ip,
            local_port,
            remote_port,
            custom_domains,
            use_compression: true,
        };
        let orig = self.editing_proxy_orig.clone();
        let cid = self.proxy_conn_id.clone();
        self.data.save_proxy(&cid, cfg, orig.as_deref());
        self.modal = ActiveModal::None;
        cx.notify();
    }

    fn open_server_modal(
        &mut self,
        existing: Option<ServerConnection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(c) = existing {
            self.editing_server_id = Some(c.id.clone());
            self.server_gw_mode = c.gateway_mode.clone();
            self.s_name
                .update(cx, |s, cx| s.set_value(c.name.clone(), window, cx));
            self.s_host
                .update(cx, |s, cx| s.set_value(c.host.clone(), window, cx));
            self.s_ssh_port
                .update(cx, |s, cx| s.set_value(c.ssh_port.to_string(), window, cx));
            self.s_ssh_user
                .update(cx, |s, cx| s.set_value(c.ssh_user.clone(), window, cx));
            self.s_ssh_pass
                .update(cx, |s, cx| s.set_value(String::new(), window, cx));
            self.s_frp_port
                .update(cx, |s, cx| s.set_value(c.frp_port.to_string(), window, cx));
            self.s_token
                .update(cx, |s, cx| s.set_value(c.auth_token.clone(), window, cx));
            self.s_vhost_port
                .update(cx, |s, cx| s.set_value(c.vhost_http_port.to_string(), window, cx));
        } else {
            self.editing_server_id = None;
            self.server_gw_mode = GatewayMode::ManagedCaddy;
            self.s_name
                .update(cx, |s, cx| s.set_value(String::new(), window, cx));
            self.s_host
                .update(cx, |s, cx| s.set_value(String::new(), window, cx));
            self.s_ssh_port
                .update(cx, |s, cx| s.set_value("22".to_string(), window, cx));
            self.s_ssh_user
                .update(cx, |s, cx| s.set_value("root".to_string(), window, cx));
            self.s_ssh_pass
                .update(cx, |s, cx| s.set_value(String::new(), window, cx));
            self.s_frp_port
                .update(cx, |s, cx| s.set_value("7000".to_string(), window, cx));
            self.s_token
                .update(cx, |s, cx| s.set_value(String::new(), window, cx));
            self.s_vhost_port
                .update(cx, |s, cx| s.set_value("8080".to_string(), window, cx));
        }
        self.modal = ActiveModal::ServerEditor;
        cx.notify();
    }

    fn submit_server_modal(&mut self, cx: &mut Context<Self>) {
        let host = self.s_host.read(cx).value().trim().to_string();
        if host.is_empty() {
            self.data.set_banner(false, "服务器地址不能为空");
            cx.notify();
            return;
        }
        let name_raw = self.s_name.read(cx).value().trim().to_string();
        let name = if name_raw.is_empty() {
            host.clone()
        } else {
            name_raw
        };
        let ssh_port: u16 = self.s_ssh_port.read(cx).value().trim().parse().unwrap_or(22);
        let ssh_user_raw = self.s_ssh_user.read(cx).value().trim().to_string();
        let ssh_user = if ssh_user_raw.is_empty() {
            "root".to_string()
        } else {
            ssh_user_raw
        };
        let ssh_pass = self.s_ssh_pass.read(cx).value().to_string();
        let frp_port: u16 = self
            .s_frp_port
            .read(cx)
            .value()
            .trim()
            .parse()
            .unwrap_or(7000);
        let auth_token = self.s_token.read(cx).value().trim().to_string();
        let vhost_http_port: u16 = self
            .s_vhost_port
            .read(cx)
            .value()
            .trim()
            .parse()
            .unwrap_or(8080);

        let existing = self.editing_server_id.as_ref().and_then(|id| {
            self.data
                .settings
                .connections
                .iter()
                .find(|c| &c.id == id)
                .cloned()
        });

        let conn = ServerConnection {
            id: existing.as_ref().map(|c| c.id.clone()).unwrap_or_default(),
            name,
            host,
            ssh_port,
            ssh_user,
            frp_port,
            auth_token,
            admin_port: existing.as_ref().map(|c| c.admin_port).unwrap_or(7400),
            admin_user: existing
                .as_ref()
                .map(|c| c.admin_user.clone())
                .unwrap_or_else(|| "admin".into()),
            admin_password: existing
                .as_ref()
                .map(|c| c.admin_password.clone())
                .unwrap_or_else(|| "frp-console-v2".into()),
            vhost_http_port,
            gateway_mode: self.server_gw_mode.clone(),
            caddy_synced_domains: existing
                .as_ref()
                .map(|c| c.caddy_synced_domains.clone())
                .unwrap_or_default(),
            enabled: true,
            tunnel_running: existing.as_ref().map(|c| c.tunnel_running).unwrap_or(false),
        };

        let saved_id = self.data.add_or_update_connection(
            conn,
            if ssh_pass.is_empty() {
                None
            } else {
                Some(ssh_pass)
            },
        );
        if let Some(idx) = self
            .data
            .settings
            .connections
            .iter()
            .position(|c| c.id == saved_id)
        {
            self.selected_server_idx = Some(idx);
        }
        self.modal = ActiveModal::None;
        // 添加/更新服务器后，若已保存 SSH 密码则立刻后台自动体检并回填 frps.toml
        if read_ssh_secret(&saved_id).is_some() {
            self.inspect_gateway_for_conn(&saved_id, cx);
        }
        cx.notify();
    }

    // ---------------- UI 渲染 ----------------

    fn render_title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        TitleBar::new()
            .bg(p.canvas)
            .border_b_1()
            .border_color(p.border_subtle)
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pr_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .size(px(18.0))
                                    .rounded_md()
                                    .bg(p.cyan.opacity(0.18))
                                    .border_1()
                                    .border_color(p.cyan.opacity(0.45))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(p.cyan)
                                    .child("F"),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.text)
                                    .child("FRP Console"),
                            ),
                    )
                    .child(div().w(px(360.0)).child(Input::new(&self.search_input).small()))
                    .child(
                        div().flex().items_center().gap_1().child(
                            Button::new("tb-theme")
                                .ghost()
                                .xsmall()
                                .label(if self.dark_mode { "浅色" } else { "深色" })
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.toggle_theme(window, cx);
                                })),
                        ),
                    ),
            )
    }

    fn render_nav_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let pending_list = self.data.pending_caddy_proxies();
        let pending_count = pending_list.len();
        let first_pending_cid = pending_list.first().map(|x| x.connection_id.clone());

        div()
            .h(px(40.0))
            .px_4()
            .bg(p.canvas)
            .border_b_1()
            .border_color(p.border_subtle)
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .h_full()
                    .flex()
                    .items_center()
                    .gap_1()
                    .children(NavTab::ALL.into_iter().map(|tab| {
                        let active = self.tab == tab;
                        let show_dot = tab == NavTab::Proxies && pending_count > 0;
                        div()
                            .id(("top-tab", tab as usize))
                            .h_full()
                            .px_3()
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .text_sm()
                            .border_b_2()
                            .when(active, |el| {
                                el.border_color(p.cyan)
                                    .text_color(p.text)
                                    .font_weight(FontWeight::SEMIBOLD)
                            })
                            .when(!active, |el| {
                                el.border_color(transparent_black())
                                    .text_color(p.text_muted)
                                    .hover(|h| h.text_color(p.text_secondary))
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.tab = tab;
                                if tab == NavTab::Discovery {
                                    this.trigger_scan_listeners_async(cx);
                                } else if tab == NavTab::Logs {
                                    this.data.refresh_frpc_logs();
                                }
                                cx.notify();
                            }))
                            .child(tab.title())
                            .when(show_dot, |el| {
                                el.child(div().size(px(6.0)).rounded_full().bg(p.amber))
                            })
                    })),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .when_some(first_pending_cid, |el, cid| {
                        el.child(
                            Button::new("nav-sync-caddy")
                                .primary()
                                .xsmall()
                                .label(format!("同步 Caddy ({})", pending_count))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.sync_caddy_for_conn(&cid, cx);
                                })),
                        )
                    })
                    .child(
                        Button::new("nav-probe")
                            .ghost()
                            .xsmall()
                            .label("三层探测")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.trigger_health_check_async(cx);
                            })),
                    )
                    .child(
                        Button::new("nav-add-proxy")
                            .primary()
                            .xsmall()
                            .label("+ 新增代理")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_new_proxy_modal("", None, window, cx);
                            })),
                    )
                    .child(
                        Button::new("toggle-inspector")
                            .ghost()
                            .xsmall()
                            .label(if self.show_inspector { "收起详情" } else { "展开详情" })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_inspector = !this.show_inspector;
                                cx.notify();
                            })),
                    ),
            )
    }

    fn render_metric_strip(&self) -> impl IntoElement {
        let p = self.palette();
        let total = self.data.proxies.len();
        let healthy = self
            .data
            .proxies
            .iter()
            .filter(|item| matches!(item.health, HealthStatus::Healthy { .. }))
            .count();
        let online_nodes = self
            .data
            .settings
            .connections
            .iter()
            .filter(|c| c.tunnel_running)
            .count();
        let total_nodes = self.data.settings.connections.len();
        let pending = self.data.pending_caddy_proxies().len();
        let latencies: Vec<u32> = self
            .data
            .proxies
            .iter()
            .filter_map(|item| match item.health {
                HealthStatus::Healthy { latency_ms } => Some(latency_ms),
                _ => None,
            })
            .collect();
        let avg_ms = if latencies.is_empty() {
            0
        } else {
            latencies.iter().sum::<u32>() / latencies.len() as u32
        };

        let kpi_card = |dot_color: Hsla,
                        title: &'static str,
                        right_meta: String,
                        main_val: String,
                        unit: &'static str,
                        sub: String,
                        ratio: f32| {
            div()
                .flex_1()
                .p_3()
                .rounded_lg()
                .bg(p.surface)
                .border_1()
                .border_color(p.border)
                .flex()
                .flex_col()
                .gap_1p5()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .child(div().size(px(6.0)).rounded_full().bg(dot_color))
                                .child(div().text_xs().text_color(p.text_secondary).child(title)),
                        )
                        .child(div().text_xs().text_color(p.text_muted).child(right_meta)),
                )
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap_1()
                        .child(
                            div()
                                .text_2xl()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.text)
                                .child(main_val),
                        )
                        .child(div().text_xs().text_color(p.text_muted).child(unit)),
                )
                .child(div().text_xs().text_color(p.text_muted).child(sub))
                .child(
                    div()
                        .h(px(2.5))
                        .w_full()
                        .rounded_full()
                        .bg(p.elevated)
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(relative(ratio.clamp(0.06, 1.0)))
                                .bg(dot_color),
                        ),
                )
        };

        div()
            .px_4()
            .pt_3()
            .pb_2()
            .flex()
            .gap_2p5()
            .child(kpi_card(
                p.cyan,
                "在线代理",
                format!("共 {} 条", total),
                format!("{}", healthy),
                "正常",
                if total == 0 {
                    "点击右上角「+ 新增代理」开始".into()
                } else {
                    format!(
                        "HTTP {} · TCP {}",
                        self.data
                            .proxies
                            .iter()
                            .filter(|x| matches!(x.proxy_type, ProxyType::Http | ProxyType::Https))
                            .count(),
                        self.data
                            .proxies
                            .iter()
                            .filter(|x| matches!(x.proxy_type, ProxyType::Tcp | ProxyType::Udp))
                            .count()
                    )
                },
                if total == 0 { 0.0 } else { healthy as f32 / total as f32 },
            ))
            .child(kpi_card(
                p.violet,
                "隧道节点",
                "独立 frpc 进程".into(),
                format!("{}/{}", online_nodes, total_nodes),
                "运行中",
                if total_nodes == 0 {
                    "前往「服务器」添加节点".into()
                } else {
                    self.data
                        .settings
                        .connections
                        .iter()
                        .map(|c| c.name.as_str())
                        .collect::<Vec<_>>()
                        .join(" · ")
                },
                if total_nodes == 0 {
                    0.0
                } else {
                    online_nodes as f32 / total_nodes as f32
                },
            ))
            .child(kpi_card(
                if pending > 0 { p.amber } else { p.emerald },
                "Caddy 同步",
                "80/443 自动 HTTPS".into(),
                if pending > 0 {
                    format!("{}", pending)
                } else {
                    "就绪".into()
                },
                if pending > 0 { "待同步" } else { "全部同步" },
                if pending > 0 {
                    "点击「同步 Caddy」写入并自动出证".into()
                } else {
                    "零侵入外部网关 / 自动托管".into()
                },
                if pending > 0 { 0.45 } else { 1.0 },
            ))
            .child(kpi_card(
                p.emerald,
                "平均延迟",
                format!("{} 个本机端口", self.data.listeners.len()),
                if avg_ms > 0 {
                    format!("{}", avg_ms)
                } else {
                    "--".into()
                },
                "ms",
                "后台每 5 秒自动静默探测".into(),
                if avg_ms > 0 { 0.78 } else { 0.1 },
            ))
    }

    fn render_proxies_table(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let query = self.search_input.read(cx).value().trim().to_lowercase();

        let filtered: Vec<(usize, &ProxyItem)> = self
            .data
            .proxies
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                if let Some(ref cid) = self.data.active_conn_filter
                    && &item.connection_id != cid {
                        return false;
                    }
                if query.is_empty() {
                    return true;
                }
                let hay = format!(
                    "{} {} {} {} {}",
                    item.name,
                    item.connection_name,
                    item.local_port,
                    item.public_address,
                    item.server_host
                )
                .to_lowercase();
                hay.contains(&query)
            })
            .collect();

        div()
            .flex_1()
            .h_full()
            .rounded_lg()
            .bg(p.surface)
            .border_1()
            .border_color(p.border)
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(
                div()
                    .px_3p5()
                    .py_2()
                    .border_b_1()
                    .border_color(p.border_subtle)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text)
                            .child(format!("{} 条代理", filtered.len())),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                Button::new("f-all")
                                    .xsmall()
                                    .ghost()
                                    .label("全部")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.data.active_conn_filter = None;
                                        cx.notify();
                                    })),
                            )
                            .children(self.data.settings.connections.iter().enumerate().map(
                                |(idx, c)| {
                                    let cid = c.id.clone();
                                    let active =
                                        self.data.active_conn_filter.as_deref() == Some(&c.id);
                                    let mut btn = Button::new(("f-conn", idx))
                                        .xsmall()
                                        .label(c.name.clone());
                                    btn = if active { btn.primary() } else { btn.ghost() };
                                    btn.on_click(cx.listener(move |this, _, _, cx| {
                                        this.data.active_conn_filter = Some(cid.clone());
                                        cx.notify();
                                    }))
                                },
                            )),
                    ),
            )
            .child(
                div()
                    .px_3p5()
                    .py_1p5()
                    .bg(p.surface_alt)
                    .border_b_1()
                    .border_color(p.border_subtle)
                    .flex()
                    .items_center()
                    .text_xs()
                    .text_color(p.text_muted)
                    .child(div().w(px(150.0)).child("名称"))
                    .child(div().w(px(120.0)).child("节点"))
                    .child(div().w(px(130.0)).child("本地端口"))
                    .child(div().flex_1().child("公网地址"))
                    .child(div().w(px(136.0)).text_right().child("状态")),
            )
            .child(
                div()
                    .id("proxies-scroll")
                    .flex_1()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .when(filtered.is_empty(), |el| {
                        el.items_center().justify_center().gap_2().child(
                            div()
                                .text_sm()
                                .text_color(p.text_muted)
                                .child("还没有代理映射 · 先到「服务器」添加节点，或点「+ 新增代理」"),
                        )
                    })
                    .children(filtered.into_iter().map(|(orig_idx, item)| {
                        let selected = self.selected_proxy_idx == Some(orig_idx);
                        let is_pending = matches!(item.caddy_sync, CaddySyncState::Pending { .. });
                        let (status_text, cell_bg, cell_fg) = if is_pending {
                            ("待同步 Caddy".to_string(), p.amber.opacity(0.16), p.amber)
                        } else {
                            match &item.health {
                                HealthStatus::Healthy { latency_ms } => (
                                    format!("{} ms", latency_ms),
                                    p.emerald.opacity(0.14),
                                    p.emerald,
                                ),
                                HealthStatus::Warning(m) => {
                                    (m.clone(), p.amber.opacity(0.16), p.amber)
                                }
                                HealthStatus::Unhealthy(m) => {
                                    (m.clone(), p.rose.opacity(0.16), p.rose)
                                }
                                HealthStatus::Unchecked => {
                                    ("待探测".to_string(), p.elevated, p.text_muted)
                                }
                            }
                        };

                        div()
                            .id(("proxy-row", orig_idx))
                            .h(px(38.0))
                            .flex_shrink_0()
                            .px_3p5()
                            .border_b_1()
                            .border_color(p.border_subtle)
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .text_xs()
                            .when(selected, |el| el.bg(p.elevated))
                            .when(!selected, |el| el.hover(|h| h.bg(p.hover.opacity(0.6))))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.selected_proxy_idx = Some(orig_idx);
                                this.show_inspector = true;
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .w(px(150.0))
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(div().size(px(6.0)).rounded_full().bg(cell_fg))
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(p.text)
                                            .child(item.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .px_1()
                                            .py_0p5()
                                            .rounded_sm()
                                            .bg(p.elevated)
                                            .text_color(p.text_muted)
                                            .child(item.proxy_type.badge_text()),
                                    ),
                            )
                            .child(
                                div()
                                    .w(px(120.0))
                                    .text_color(p.text_secondary)
                                    .child(item.connection_name.clone()),
                            )
                            .child(
                                div()
                                    .w(px(130.0))
                                    .text_color(p.text_secondary)
                                    .child(format!("{}:{}", item.local_ip, item.local_port)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_color(p.cyan)
                                    .child(item.public_address.clone()),
                            )
                            .child(
                                div().w(px(136.0)).flex().justify_end().child(
                                    div()
                                        .px_2()
                                        .py_0p5()
                                        .rounded_sm()
                                        .bg(cell_bg)
                                        .text_color(cell_fg)
                                        .font_weight(FontWeight::MEDIUM)
                                        .child(status_text),
                                ),
                            )
                    })),
            )
    }

    fn render_discovery_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let query = self.search_input.read(cx).value().trim().to_lowercase();
        let list: Vec<_> = self
            .data
            .listeners
            .iter()
            .filter(|l| {
                if query.is_empty() {
                    return true;
                }
                format!("{} {} {} {}", l.port, l.process_name, l.bind_addr, l.pid)
                    .to_lowercase()
                    .contains(&query)
            })
            .collect();

        div()
            .flex_1()
            .h_full()
            .rounded_lg()
            .bg(p.surface)
            .border_1()
            .border_color(p.border)
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(
                div()
                    .px_3p5()
                    .py_2()
                    .border_b_1()
                    .border_color(p.border_subtle)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text)
                            .child(format!("本机监听端口（共 {} 个）", list.len())),
                    )
                    .child(
                        Button::new("disc-refresh")
                            .ghost()
                            .xsmall()
                            .label("重新扫描")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.trigger_scan_listeners_async(cx);
                            })),
                    ),
            )
            .child(
                div()
                    .px_3p5()
                    .py_1p5()
                    .bg(p.surface_alt)
                    .border_b_1()
                    .border_color(p.border_subtle)
                    .flex()
                    .text_xs()
                    .text_color(p.text_muted)
                    .child(div().w(px(90.0)).child("端口"))
                    .child(div().w(px(140.0)).child("监听地址"))
                    .child(div().w(px(90.0)).child("PID"))
                    .child(div().flex_1().child("进程名"))
                    .child(div().w(px(110.0)).text_right().child("操作")),
            )
            .child(
                div()
                    .id("discovery-scroll")
                    .flex_1()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .children(list.into_iter().enumerate().map(|(idx, l)| {
                        let port = l.port;
                        let pname = l
                            .process_name
                            .trim_end_matches(".exe")
                            .to_ascii_lowercase();
                        div()
                            .h(px(36.0))
                            .flex_shrink_0()
                            .px_3p5()
                            .border_b_1()
                            .border_color(p.border_subtle)
                            .flex()
                            .items_center()
                            .text_xs()
                            .hover(|h| h.bg(p.hover.opacity(0.5)))
                            .child(
                                div()
                                    .w(px(90.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.cyan)
                                    .child(format!(":{}", l.port)),
                            )
                            .child(
                                div()
                                    .w(px(140.0))
                                    .text_color(p.text_secondary)
                                    .child(l.bind_addr.clone()),
                            )
                            .child(
                                div()
                                    .w(px(90.0))
                                    .text_color(p.text_muted)
                                    .child(l.pid.to_string()),
                            )
                            .child(div().flex_1().text_color(p.text).child(l.process_name.clone()))
                            .child(
                                div().w(px(110.0)).flex().justify_end().child(
                                    Button::new(("pub-port", idx))
                                        .ghost()
                                        .xsmall()
                                        .label("一键发布")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.open_new_proxy_modal(
                                                &pname,
                                                Some(port),
                                                window,
                                                cx,
                                            );
                                        })),
                                ),
                            )
                    })),
            )
    }

    fn render_server_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        div()
            .id("server-scroll")
            .flex_1()
            .h_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2p5()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text)
                            .child(format!(
                                "服务器节点（{} 台）",
                                self.data.settings.connections.len()
                            )),
                    )
                    .child(
                        Button::new("add-server")
                            .primary()
                            .xsmall()
                            .label("+ 添加服务器节点")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_server_modal(None, window, cx);
                            })),
                    ),
            )
            .when(self.data.settings.connections.is_empty(), |el| {
                el.child(
                    div()
                        .p_6()
                        .rounded_lg()
                        .bg(p.surface)
                        .border_1()
                        .border_color(p.border)
                        .text_sm()
                        .text_color(p.text_muted)
                        .child("暂无服务器节点 · 点击右上角「+ 添加服务器节点」配置你的第一台 FRP 服务端"),
                )
            })
            .children(self.data.settings.connections.iter().enumerate().map(|(idx, c)| {
                let cid = c.id.clone();
                let selected = self.selected_server_idx == Some(idx);
                let report = self.data.server_reports.get(&c.id);
                let last_err = self.data.server_errors.get(&c.id);
                let proxy_count = self
                    .data
                    .proxies
                    .iter()
                    .filter(|item| item.connection_id == c.id)
                    .count();
                let pending_count = self
                    .data
                    .proxies
                    .iter()
                    .filter(|item| {
                        item.connection_id == c.id
                            && matches!(item.caddy_sync, CaddySyncState::Pending { .. })
                    })
                    .count();

                // 三步状态胶囊：① SSH ② frps ③ 80/443 网关
                let (ssh_dot, ssh_text) = if let Some(rep) = report {
                    (p.emerald, format!("SSH {}ms", rep.ssh_latency_ms))
                } else if last_err.is_some() {
                    (p.rose, "SSH 连接失败".to_string())
                } else {
                    (p.text_muted, "SSH 待体检".to_string())
                };

                let (frps_dot, frps_text) = if let Some(rep) = report {
                    if !rep.frps_installed {
                        (p.amber, "frps 未安装".to_string())
                    } else if rep.frps_running {
                        let ver = if rep.frps_version.is_empty() {
                            String::new()
                        } else {
                            format!(" {}", rep.frps_version)
                        };
                        (p.emerald, format!("frps{} 运行中", ver))
                    } else {
                        (p.amber, "frps 未启动".to_string())
                    }
                } else {
                    (p.text_muted, format!("frps :{}", c.frp_port))
                };

                let (gw_dot, gw_text) = match c.gateway_mode {
                    GatewayMode::ManagedCaddy => {
                        if pending_count > 0 {
                            (p.amber, format!("Caddy 待同步 ({})", pending_count))
                        } else {
                            (
                                p.emerald,
                                format!("Caddy 托管 ({} 域名)", c.caddy_synced_domains.len()),
                            )
                        }
                    }
                    GatewayMode::ExternalGateway => (p.cyan, "外部网关共存".to_string()),
                    GatewayMode::None => (p.text_muted, "80/443 空闲 / 直连".to_string()),
                };

                let pill = |dot: Hsla, text: String| {
                    div()
                        .px_2()
                        .py_0p5()
                        .rounded_sm()
                        .bg(dot.opacity(0.12))
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(div().size(px(5.5)).rounded_full().bg(dot))
                        .child(div().text_xs().text_color(dot).child(text))
                };

                div()
                    .id(("srv-row", idx))
                    .p_3p5()
                    .flex_shrink_0()
                    .rounded_lg()
                    .cursor_pointer()
                    .border_1()
                    .when(selected, |el| el.bg(p.elevated).border_color(p.cyan.opacity(0.55)))
                    .when(!selected, |el| {
                        el.bg(p.surface)
                            .border_color(p.border)
                            .hover(|h| h.bg(p.hover.opacity(0.65)))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected_server_idx = Some(idx);
                        this.show_inspector = true;
                        cx.notify();
                    }))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div().size(px(8.0)).rounded_full().bg(if c.tunnel_running {
                                            p.emerald
                                        } else {
                                            p.text_muted
                                        }),
                                    )
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(p.text)
                                            .child(c.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(p.text_muted)
                                            .child(format!("{}:{}", c.host, c.ssh_port)),
                                    )
                                    .child(
                                        div()
                                            .px_1p5()
                                            .py_0p5()
                                            .rounded_sm()
                                            .bg(p.surface_alt)
                                            .text_xs()
                                            .text_color(p.text_secondary)
                                            .child(format!("{} 条代理", proxy_count)),
                                    ),
                            )
                            .child({
                                let mut b = Button::new(("srv-toggle", idx))
                                    .xsmall()
                                    .label(if c.tunnel_running {
                                        "停止隧道"
                                    } else {
                                        "启动隧道"
                                    });
                                b = if c.tunnel_running {
                                    b.ghost()
                                } else {
                                    b.primary()
                                };
                                b.on_click(cx.listener(move |this, _, _, cx| {
                                    this.data.toggle_tunnel(&cid);
                                    cx.notify();
                                }))
                            }),
                    )
                    // 三步状态胶囊条（一眼看清 SSH → frps → 网关状态）
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(pill(ssh_dot, ssh_text))
                            .child(div().text_xs().text_color(p.text_muted).child("→"))
                            .child(pill(frps_dot, frps_text))
                            .child(div().text_xs().text_color(p.text_muted).child("→"))
                            .child(pill(gw_dot, gw_text)),
                    )
            }))
    }

    /// 右侧「服务器控制台」抽屉（选中服务器时自动替代代理抽屉，避免列表堆满按钮）
    fn render_server_inspector(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let selected = self
            .selected_server_idx
            .and_then(|idx| self.data.settings.connections.get(idx))
            .or_else(|| self.data.settings.connections.first());

        let stat_box = |dot: Hsla, label: &'static str, value: String| {
            div()
                .flex_1()
                .p_2()
                .rounded_md()
                .bg(p.surface_alt)
                .border_1()
                .border_color(p.border_subtle)
                .flex()
                .flex_col()
                .gap_0p5()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(div().size(px(5.5)).rounded_full().bg(dot))
                        .child(div().text_xs().text_color(p.text_muted).child(label)),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.text)
                        .child(value),
                )
        };

        div()
            .w(px(316.0))
            .h_full()
            .rounded_lg()
            .bg(p.surface)
            .border_1()
            .border_color(p.border)
            .p_3p5()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text)
                            .child("服务器控制台"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.text_muted)
                            .child("智能引导运维"),
                    ),
            )
            .when(selected.is_none(), |el| {
                el.child(
                    div()
                        .text_xs()
                        .text_color(p.text_muted)
                        .child("添加并选中左侧服务器节点后，可在此一键体检、部署 frps、托管 Caddy 或查看远端配置。"),
                )
            })
            .when_some(selected, |el, c| {
                let conn_clone = c.clone();
                let cid_inspect = c.id.clone();
                let cid_boot = c.id.clone();
                let cid_restart = c.id.clone();
                let cid_inst_caddy = c.id.clone();
                let cid_sync = c.id.clone();
                let cid_reload = c.id.clone();
                let cid_del = c.id.clone();
                let cid_log_frps = c.id.clone();
                let cid_log_caddy = c.id.clone();
                let host = c.host.clone();
                let ssh_port = c.ssh_port;
                let ssh_user = c.ssh_user.clone();
                let vhost_port = c.vhost_http_port;

                let report = self.data.server_reports.get(&c.id).cloned();
                let last_err = self.data.server_errors.get(&c.id).cloned();
                let pending_count = self
                    .data
                    .proxies
                    .iter()
                    .filter(|item| {
                        item.connection_id == c.id
                            && matches!(item.caddy_sync, CaddySyncState::Pending { .. })
                    })
                    .count();

                let (ssh_dot, ssh_val) = if let Some(ref rep) = report {
                    (p.emerald, format!("{}ms", rep.ssh_latency_ms))
                } else if last_err.is_some() {
                    (p.rose, "连接失败".into())
                } else {
                    (p.text_muted, "未体检".into())
                };
                let (frps_dot, frps_val) = if let Some(ref rep) = report {
                    if !rep.frps_installed {
                        (p.amber, "未安装".into())
                    } else if rep.frps_running {
                        (
                            p.emerald,
                            if rep.frps_version.is_empty() {
                                "运行中".into()
                            } else {
                                rep.frps_version.clone()
                            },
                        )
                    } else {
                        (p.amber, "已停止".into())
                    }
                } else {
                    (p.text_muted, format!(":{}", c.frp_port))
                };
                let (gw_dot, gw_val) = match c.gateway_mode {
                    GatewayMode::ManagedCaddy => (
                        if pending_count > 0 { p.amber } else { p.emerald },
                        format!("Caddy ({})", c.caddy_synced_domains.len()),
                    ),
                    GatewayMode::ExternalGateway => (p.cyan, "外部网关".into()),
                    GatewayMode::None => (p.text_muted, "80/443 空闲".into()),
                };
                let (tun_dot, tun_val) = if c.tunnel_running {
                    (p.emerald, "运行中".into())
                } else {
                    (p.text_muted, "已停止".into())
                };

                // 按当前体检状态决定最核心的 1 个推荐主动作（消除按钮迷宫）
                let need_inspect = report.is_none();
                let need_deploy_frps = report.as_ref().is_some_and(|r| !r.frps_installed);
                let need_start_frps = report
                    .as_ref()
                    .is_some_and(|r| r.frps_installed && !r.frps_running);
                let need_install_caddy = report.as_ref().is_some_and(|r| {
                    r.frps_running && r.gateway_mode == GatewayMode::None
                });
                let need_sync_caddy =
                    c.gateway_mode == GatewayMode::ManagedCaddy && pending_count > 0;
                let is_ext = c.gateway_mode == GatewayMode::ExternalGateway;
                let remote_toml = report
                    .as_ref()
                    .map(|r| r.remote_frps_toml.clone())
                    .unwrap_or_default();
                let server_name_for_toml = c.name.clone();

                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2p5()
                        // 节点标题与 OS 信息
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_0p5()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(p.text)
                                        .child(format!("{} · {}", c.name, c.host)),
                                )
                                .when_some(report.as_ref(), |box_el, rep| {
                                    box_el.child(
                                        div()
                                            .text_xs()
                                            .text_color(p.text_muted)
                                            .child(rep.os_info.clone()),
                                    )
                                })
                                .when_some(last_err, |box_el, err| {
                                    box_el.child(
                                        div()
                                            .text_xs()
                                            .text_color(p.rose)
                                            .child(format!("错误：{}", err)),
                                    )
                                }),
                        )
                        // 2×2 紧凑指标格
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1p5()
                                .child(
                                    div()
                                        .flex()
                                        .gap_1p5()
                                        .child(stat_box(ssh_dot, "SSH", ssh_val))
                                        .child(stat_box(frps_dot, "frps", frps_val)),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .gap_1p5()
                                        .child(stat_box(gw_dot, "网关", gw_val))
                                        .child(stat_box(tun_dot, "本机隧道", tun_val)),
                                ),
                        )
                        // 智能推荐主动作（只高亮当前最需要的一步）
                        .when(need_inspect, |box_el| {
                            let cid = cid_inspect.clone();
                            box_el.child(
                                Button::new("si-primary-inspect")
                                    .primary()
                                    .small()
                                    .w_full()
                                    .label("连接并自动体检（读取 frps 配置）")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.inspect_gateway_for_conn(&cid, cx);
                                    })),
                            )
                        })
                        .when(need_deploy_frps, |box_el| {
                            let cid = cid_boot.clone();
                            box_el.child(
                                Button::new("si-primary-deploy")
                                    .primary()
                                    .small()
                                    .w_full()
                                    .label("一键部署 frps 服务端")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.bootstrap_frps_for_conn(&cid, cx);
                                    })),
                            )
                        })
                        .when(need_start_frps, |box_el| {
                            let cid = cid_restart.clone();
                            box_el.child(
                                Button::new("si-primary-start-frps")
                                    .primary()
                                    .small()
                                    .w_full()
                                    .label("启动远端 frps 服务")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.restart_frps_for_conn(&cid, cx);
                                    })),
                            )
                        })
                        .when(need_install_caddy, |box_el| {
                            let cid = cid_inst_caddy.clone();
                            box_el.child(
                                Button::new("si-primary-caddy")
                                    .primary()
                                    .small()
                                    .w_full()
                                    .label("启用 Caddy 自动 HTTPS (80/443)")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.install_caddy_for_conn(&cid, cx);
                                    })),
                            )
                        })
                        .when(need_sync_caddy, |box_el| {
                            let cid = cid_sync.clone();
                            box_el.child(
                                Button::new("si-primary-sync-caddy")
                                    .primary()
                                    .small()
                                    .w_full()
                                    .label(format!("立即同步 {} 个新域名到 Caddy", pending_count))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.sync_caddy_for_conn(&cid, cx);
                                    })),
                            )
                        })
                        .when(is_ext, |box_el| {
                            box_el.child(
                                Button::new("si-primary-nginx")
                                    .primary()
                                    .small()
                                    .w_full()
                                    .label("复制 Nginx 443 零侵入反代片段")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let snippet = render_external_gateway_snippet(
                                            "nginx",
                                            "your-domain.com",
                                            vhost_port,
                                        );
                                        cx.write_to_clipboard(ClipboardItem::new_string(snippet));
                                        this.data.set_banner(
                                            true,
                                            "已复制 Nginx 443 零侵入反代配置片段到剪贴板",
                                        );
                                        cx.notify();
                                    })),
                            )
                        })
                        // 分组次级操作
                        .child(
                            div()
                                .pt_2()
                                .border_t_1()
                                .border_color(p.border_subtle)
                                .flex()
                                .flex_wrap()
                                .gap_1()
                                .child(
                                    Button::new("si-recheck")
                                        .ghost()
                                        .xsmall()
                                        .label("重新体检")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.inspect_gateway_for_conn(&cid_inspect, cx);
                                        })),
                                )
                                .child(
                                    Button::new("si-reload")
                                        .ghost()
                                        .xsmall()
                                        .label("热重载隧道")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.data.reload_tunnel(&cid_reload);
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("si-restart-frps")
                                        .ghost()
                                        .xsmall()
                                        .label("重启 frps")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.restart_frps_for_conn(&cid_restart, cx);
                                        })),
                                )
                                .when(!remote_toml.is_empty(), |row| {
                                    row.child(
                                        Button::new("si-view-toml")
                                            .ghost()
                                            .xsmall()
                                            .label("查看 frps.toml")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.modal = ActiveModal::RemoteConfigViewer {
                                                    title: format!(
                                                        "{} · /etc/frp/frps.toml",
                                                        server_name_for_toml
                                                    ),
                                                    content: remote_toml.clone(),
                                                };
                                                cx.notify();
                                            })),
                                    )
                                })
                                .child(
                                    Button::new("si-log-frps")
                                        .ghost()
                                        .xsmall()
                                        .label("frps 日志")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.data.selected_log_conn =
                                                Some(cid_log_frps.clone());
                                            this.tab = NavTab::Logs;
                                            this.log_source = LogSource::RemoteFrps;
                                            this.load_remote_logs_async("frps", cx);
                                        })),
                                )
                                .child(
                                    Button::new("si-log-caddy")
                                        .ghost()
                                        .xsmall()
                                        .label("Caddy 日志")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.data.selected_log_conn =
                                                Some(cid_log_caddy.clone());
                                            this.tab = NavTab::Logs;
                                            this.log_source = LogSource::RemoteCaddy;
                                            this.load_remote_logs_async("caddy", cx);
                                        })),
                                )
                                .child(
                                    Button::new("si-ssh-term")
                                        .ghost()
                                        .xsmall()
                                        .label("系统终端 SSH")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Err(e) =
                                                open_system_ssh_terminal(&host, ssh_port, &ssh_user)
                                            {
                                                this.data.set_banner(
                                                    false,
                                                    format!("唤起系统终端失败: {}", e),
                                                );
                                                cx.notify();
                                            }
                                        })),
                                )
                                .child(
                                    Button::new("si-edit")
                                        .ghost()
                                        .xsmall()
                                        .label("编辑")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.open_server_modal(
                                                Some(conn_clone.clone()),
                                                window,
                                                cx,
                                            );
                                        })),
                                )
                                .child(
                                    Button::new("si-del")
                                        .ghost()
                                        .xsmall()
                                        .label("删除")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.data.delete_connection(&cid_del);
                                            this.selected_server_idx = None;
                                            cx.notify();
                                        })),
                                ),
                        ),
                )
            })
    }

    fn render_logs_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let lines: &[String] = match self.log_source {
            LogSource::App => &self.data.logs,
            LogSource::Frpc => &self.data.frpc_logs,
            LogSource::RemoteFrps | LogSource::RemoteCaddy => &self.remote_logs,
        };

        div()
            .flex_1()
            .h_full()
            .rounded_lg()
            .bg(p.surface)
            .border_1()
            .border_color(p.border)
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(
                div()
                    .px_3p5()
                    .py_2()
                    .border_b_1()
                    .border_color(p.border_subtle)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child({
                                let mut b = Button::new("log-app").xsmall().label("应用日志");
                                b = if self.log_source == LogSource::App {
                                    b.primary()
                                } else {
                                    b.ghost()
                                };
                                b.on_click(cx.listener(|this, _, _, cx| {
                                    this.log_source = LogSource::App;
                                    cx.notify();
                                }))
                            })
                            .child({
                                let mut b = Button::new("log-frpc").xsmall().label("本地 frpc.log");
                                b = if self.log_source == LogSource::Frpc {
                                    b.primary()
                                } else {
                                    b.ghost()
                                };
                                b.on_click(cx.listener(|this, _, _, cx| {
                                    this.log_source = LogSource::Frpc;
                                    this.data.refresh_frpc_logs();
                                    cx.notify();
                                }))
                            })
                            .child({
                                let mut b = Button::new("log-frps").xsmall().label("远端 frps");
                                b = if self.log_source == LogSource::RemoteFrps {
                                    b.primary()
                                } else {
                                    b.ghost()
                                };
                                b.on_click(cx.listener(|this, _, _, cx| {
                                    this.log_source = LogSource::RemoteFrps;
                                    this.load_remote_logs_async("frps", cx);
                                }))
                            })
                            .child({
                                let mut b = Button::new("log-caddy").xsmall().label("远端 Caddy");
                                b = if self.log_source == LogSource::RemoteCaddy {
                                    b.primary()
                                } else {
                                    b.ghost()
                                };
                                b.on_click(cx.listener(|this, _, _, cx| {
                                    this.log_source = LogSource::RemoteCaddy;
                                    this.load_remote_logs_async("caddy", cx);
                                }))
                            }),
                    )
                    .child(
                        Button::new("log-refresh")
                            .ghost()
                            .xsmall()
                            .label("刷新")
                            .on_click(cx.listener(|this, _, _, cx| {
                                match this.log_source {
                                    LogSource::Frpc => this.data.refresh_frpc_logs(),
                                    LogSource::RemoteFrps => this.load_remote_logs_async("frps", cx),
                                    LogSource::RemoteCaddy => {
                                        this.load_remote_logs_async("caddy", cx)
                                    }
                                    LogSource::App => {}
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .id("logs-scroll")
                    .flex_1()
                    .overflow_y_scroll()
                    .p_3p5()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .when(lines.is_empty(), |el| {
                        el.child(div().text_xs().text_color(p.text_muted).child("暂无日志输出"))
                    })
                    .children(lines.iter().map(|line| {
                        div()
                            .text_xs()
                            .text_color(p.text_secondary)
                            .child(line.clone())
                    })),
            )
    }

    fn render_settings_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let data_dir = frp_core::settings::data_dir().display().to_string();
        let frpc_path = if self.data.settings.frpc_path.is_empty() {
            "未检测到 frpc.exe".to_string()
        } else {
            self.data.settings.frpc_path.clone()
        };
        let dl_url = self
            .data
            .update_info
            .as_ref()
            .map(|u| u.download_url.clone());

        div()
            .flex_1()
            .h_full()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .p_4()
                    .rounded_lg()
                    .bg(p.surface)
                    .border_1()
                    .border_color(p.border)
                    .flex()
                    .flex_col()
                    .gap_2p5()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text)
                            .child("基础运行环境与启动选项"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.text_secondary)
                            .child(format!("v2 独立数据目录：{}", data_dir)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(p.text_secondary)
                                    .child(format!("frpc 路径：{}", frpc_path)),
                            )
                            .child(
                                Button::new("rediscover-frpc")
                                    .ghost()
                                    .xsmall()
                                    .label("自动探测 frpc.exe")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(found) = discover_frpc_binary() {
                                            this.data.settings.frpc_path = found.clone();
                                            let _ = save_settings(&this.data.settings);
                                            this.data
                                                .set_banner(true, format!("已发现 frpc: {}", found));
                                        } else {
                                            this.data.set_banner(
                                                false,
                                                "未找到 frpc.exe，请放入同级 resources/frpc/ 目录",
                                            );
                                        }
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .pt_1()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child({
                                let mut b = Button::new("toggle-autostart").xsmall().label(
                                    if self.launch_at_login {
                                        "开机自启：已开启"
                                    } else {
                                        "开机自启：已关闭"
                                    },
                                );
                                b = if self.launch_at_login {
                                    b.primary()
                                } else {
                                    b.ghost()
                                };
                                b.on_click(cx.listener(|this, _, _, cx| {
                                    let next = !this.launch_at_login;
                                    match set_launch_at_login(next) {
                                        Ok(()) => {
                                            this.launch_at_login = next;
                                            this.data.settings.launch_at_login = next;
                                            let _ = save_settings(&this.data.settings);
                                            this.data.set_banner(
                                                true,
                                                if next {
                                                    "已开启 Windows 开机自启"
                                                } else {
                                                    "已关闭 Windows 开机自启"
                                                },
                                            );
                                        }
                                        Err(e) => {
                                            this.data.set_banner(false, format!("设置失败: {}", e));
                                        }
                                    }
                                    cx.notify();
                                }))
                            })
                            .child({
                                let auto_r = self.data.settings.auto_reload;
                                let mut b = Button::new("toggle-autoreload").xsmall().label(
                                    if auto_r {
                                        "保存代理自动热重载：开启"
                                    } else {
                                        "保存代理自动热重载：关闭"
                                    },
                                );
                                b = if auto_r { b.primary() } else { b.ghost() };
                                b.on_click(cx.listener(|this, _, _, cx| {
                                    this.data.settings.auto_reload = !this.data.settings.auto_reload;
                                    let _ = save_settings(&this.data.settings);
                                    cx.notify();
                                }))
                            }),
                    ),
            )
            .child(
                div()
                    .p_4()
                    .rounded_lg()
                    .bg(p.surface)
                    .border_1()
                    .border_color(p.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.text)
                                    .child("版本更新（雨云国内镜像 + GitHub Releases）"),
                            )
                            .child(div().text_xs().text_color(p.text_secondary).child(
                                if let Some(ref info) = self.data.update_info {
                                    format!(
                                        "发现新版本 v{}（来源：{}）",
                                        info.latest_version, info.source
                                    )
                                } else if !self.data.update_checked_msg.is_empty() {
                                    self.data.update_checked_msg.clone()
                                } else {
                                    format!("当前版本：v{}", env!("CARGO_PKG_VERSION"))
                                },
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_1p5()
                            .when_some(dl_url, |el, url| {
                                el.child(
                                    Button::new("open-dl")
                                        .ghost()
                                        .xsmall()
                                        .label("前往下载")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Err(e) = open_url_in_browser(&url) {
                                                this.data.set_banner(
                                                    false,
                                                    format!("打开浏览器失败: {}", e),
                                                );
                                                cx.notify();
                                            }
                                        })),
                                )
                            })
                            .child(
                                Button::new("check-update")
                                    .primary()
                                    .xsmall()
                                    .label("检查更新")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.check_update_async(cx);
                                    })),
                            ),
                    ),
            )
    }

    fn render_inspector(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let selected = self
            .selected_proxy_idx
            .and_then(|idx| self.data.proxies.get(idx))
            .or_else(|| self.data.proxies.first());

        let detail_row = |dot: Hsla, label: &'static str, value: String, sub: String| {
            div()
                .p_2p5()
                .rounded_md()
                .bg(p.surface_alt)
                .border_1()
                .border_color(p.border_subtle)
                .flex()
                .items_start()
                .gap_2p5()
                .child(div().mt_1().size(px(8.0)).rounded_full().bg(dot))
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(div().text_xs().text_color(p.text_muted).child(label))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.text)
                                .child(value),
                        )
                        .child(div().text_xs().text_color(p.text_secondary).child(sub)),
                )
        };

        div()
            .w(px(300.0))
            .h_full()
            .rounded_lg()
            .bg(p.surface)
            .border_1()
            .border_color(p.border)
            .p_3p5()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text)
                            .child("链路详情"),
                    )
                    .child(div().text_xs().text_color(p.text_muted).child("三层实时诊断")),
            )
            .when(selected.is_none(), |el| {
                el.child(
                    div()
                        .text_xs()
                        .text_color(p.text_muted)
                        .child("选中左侧代理行可查看三层链路诊断与快捷操作。"),
                )
            })
            .when_some(selected, |el, item| {
                let item_edit = item.clone();
                let cid_sync = item.connection_id.clone();
                let cid_del = item.connection_id.clone();
                let pname_del = item.name.clone();
                let pub_addr = item.public_address.clone();
                let open_addr = item.public_address.clone();
                let can_open = open_addr.starts_with("http://") || open_addr.starts_with("https://");
                let is_pending = matches!(item.caddy_sync, CaddySyncState::Pending { .. });
                let (pub_dot, pub_val, pub_sub) = if is_pending {
                    (
                        p.amber,
                        "尚未同步到 Caddy".to_string(),
                        "本地隧道已配置，但 443 尚未写入该域名".to_string(),
                    )
                } else {
                    match &item.health {
                        HealthStatus::Healthy { latency_ms } => (
                            p.emerald,
                            format!("公网连通（{} ms）", latency_ms),
                            item.public_address.clone(),
                        ),
                        HealthStatus::Warning(w) => (p.amber, w.clone(), item.public_address.clone()),
                        HealthStatus::Unhealthy(e) => (p.rose, e.clone(), item.public_address.clone()),
                        HealthStatus::Unchecked => (
                            p.text_muted,
                            "等待后台探测…".to_string(),
                            item.public_address.clone(),
                        ),
                    }
                };

                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(detail_row(
                            p.cyan,
                            "1. 本地服务",
                            format!("{}:{}", item.local_ip, item.local_port),
                            format!("代理 {} ({})", item.name, item.proxy_type.badge_text()),
                        ))
                        .child(detail_row(
                            p.violet,
                            "2. FRP 隧道节点",
                            item.connection_name.clone(),
                            format!("服务端 {}", item.server_host),
                        ))
                        .child(detail_row(pub_dot, "3. 公网入口与 TLS", pub_val, pub_sub))
                        .when(is_pending, |box_el| {
                            box_el.child(
                                div().pt_1().child(
                                    Button::new("inspector-sync-caddy")
                                        .primary()
                                        .small()
                                        .w_full()
                                        .label("立即同步到服务器 Caddy")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.sync_caddy_for_conn(&cid_sync, cx);
                                        })),
                                ),
                            )
                        })
                        .child(
                            div()
                                .pt_1()
                                .flex()
                                .flex_wrap()
                                .gap_1p5()
                                .when(can_open, |row| {
                                    row.child(
                                        Button::new("insp-open")
                                            .ghost()
                                            .xsmall()
                                            .label("浏览器打开")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if let Err(e) = open_url_in_browser(&open_addr) {
                                                    this.data.set_banner(
                                                        false,
                                                        format!("打开失败: {}", e),
                                                    );
                                                    cx.notify();
                                                }
                                            })),
                                    )
                                })
                                .when(!pub_addr.is_empty(), |row| {
                                    row.child(
                                        Button::new("insp-copy")
                                            .ghost()
                                            .xsmall()
                                            .label("复制地址")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    pub_addr.clone(),
                                                ));
                                                this.data.set_banner(true, "已复制公网地址");
                                                cx.notify();
                                            })),
                                    )
                                })
                                .child(
                                    Button::new("insp-edit")
                                        .ghost()
                                        .xsmall()
                                        .label("编辑")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.open_edit_proxy_modal(
                                                item_edit.clone(),
                                                window,
                                                cx,
                                            );
                                        })),
                                )
                                .child(
                                    Button::new("insp-del")
                                        .ghost()
                                        .xsmall()
                                        .label("删除")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.data.delete_proxy(&cid_del, &pname_del);
                                            this.selected_proxy_idx = None;
                                            cx.notify();
                                        })),
                                ),
                        ),
                )
            })
    }

    fn render_modal(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.palette();
        match &self.modal {
            ActiveModal::None => None,
            ActiveModal::RemoteConfigViewer { title, content } => {
                let copy_text = content.clone();
                let title_text = title.clone();
                let lines: Vec<String> = content.lines().map(|l| l.to_string()).collect();
                Some(
                    div()
                        .absolute()
                        .inset_0()
                        .bg(hsla(0.0, 0.0, 0.0, 0.55))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .w(px(560.0))
                                .max_h(px(520.0))
                                .p_5()
                                .rounded_xl()
                                .bg(p.surface)
                                .border_1()
                                .border_color(p.border)
                                .flex()
                                .flex_col()
                                .gap_3()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(p.text)
                                                .child(title_text),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .gap_1p5()
                                                .child(
                                                    Button::new("rc-copy")
                                                        .ghost()
                                                        .xsmall()
                                                        .label("复制配置")
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                cx.write_to_clipboard(
                                                                    ClipboardItem::new_string(
                                                                        copy_text.clone(),
                                                                    ),
                                                                );
                                                                this.data.set_banner(
                                                                    true,
                                                                    "已复制远端 frps.toml 到剪贴板",
                                                                );
                                                                cx.notify();
                                                            },
                                                        )),
                                                )
                                                .child(
                                                    Button::new("rc-close")
                                                        .primary()
                                                        .xsmall()
                                                        .label("关闭")
                                                        .on_click(cx.listener(
                                                            |this, _, _, cx| {
                                                                this.modal = ActiveModal::None;
                                                                cx.notify();
                                                            },
                                                        )),
                                                ),
                                        ),
                                )
                                .child(
                                    div()
                                        .id("remote-toml-scroll")
                                        .flex_1()
                                        .overflow_y_scroll()
                                        .p_3()
                                        .rounded_md()
                                        .bg(p.surface_alt)
                                        .border_1()
                                        .border_color(p.border_subtle)
                                        .flex()
                                        .flex_col()
                                        .gap_0p5()
                                        .children(lines.into_iter().map(|line| {
                                            div()
                                                .text_xs()
                                                .text_color(p.text_secondary)
                                                .child(line)
                                        })),
                                ),
                        )
                        .into_any_element(),
                )
            }
            ActiveModal::ProxyEditor => {
                let is_domain = matches!(self.proxy_type, ProxyType::Http | ProxyType::Https);
                Some(
                    div()
                        .absolute()
                        .inset_0()
                        .bg(hsla(0.0, 0.0, 0.0, 0.55))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .w(px(460.0))
                                .p_5()
                                .rounded_xl()
                                .bg(p.surface)
                                .border_1()
                                .border_color(p.border)
                                .flex()
                                .flex_col()
                                .gap_3()
                                .child(
                                    div()
                                        .text_base()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(p.text)
                                        .child(if self.editing_proxy_orig.is_some() {
                                            "编辑代理映射"
                                        } else {
                                            "新增代理映射"
                                        }),
                                )
                                // 目标服务器选择
                                .when(self.data.settings.connections.len() > 1, |el| {
                                    el.child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .child(div().text_xs().text_color(p.text_muted).child("所属服务器节点"))
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_wrap()
                                                    .gap_1()
                                                    .children(
                                                        self.data
                                                            .settings
                                                            .connections
                                                            .iter()
                                                            .enumerate()
                                                            .map(|(i, c)| {
                                                                let cid = c.id.clone();
                                                                let active = self.proxy_conn_id == c.id;
                                                                let mut b = Button::new(("pm-srv", i))
                                                                    .xsmall()
                                                                    .label(c.name.clone());
                                                                b = if active { b.primary() } else { b.ghost() };
                                                                b.on_click(cx.listener(move |this, _, _, cx| {
                                                                    this.proxy_conn_id = cid.clone();
                                                                    cx.notify();
                                                                }))
                                                            }),
                                                    ),
                                            ),
                                    )
                                })
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1p5()
                                        .children([
                                            ProxyType::Http,
                                            ProxyType::Https,
                                            ProxyType::Tcp,
                                            ProxyType::Udp,
                                        ]
                                        .into_iter()
                                        .enumerate()
                                        .map(|(i, pt)| {
                                            let active = self.proxy_type == pt;
                                            let pt_c = pt.clone();
                                            let mut b = Button::new(("pt-btn", i))
                                                .xsmall()
                                                .label(pt.badge_text());
                                            b = if active { b.primary() } else { b.ghost() };
                                            b.on_click(cx.listener(move |this, _, _, cx| {
                                                this.proxy_type = pt_c.clone();
                                                cx.notify();
                                            }))
                                        })),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(div().text_xs().text_color(p.text_muted).child("代理名称"))
                                        .child(Input::new(&self.p_name).small()),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .gap_2()
                                        .child(
                                            div()
                                                .flex_1()
                                                .flex()
                                                .flex_col()
                                                .gap_1()
                                                .child(div().text_xs().text_color(p.text_muted).child("本地 IP"))
                                                .child(Input::new(&self.p_local_ip).small()),
                                        )
                                        .child(
                                            div()
                                                .w(px(140.0))
                                                .flex()
                                                .flex_col()
                                                .gap_1()
                                                .child(div().text_xs().text_color(p.text_muted).child("本地端口"))
                                                .child(Input::new(&self.p_local_port).small()),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(div().text_xs().text_color(p.text_muted).child(
                                            if is_domain {
                                                "绑定域名（多个用逗号分隔）"
                                            } else {
                                                "公网远端端口"
                                            },
                                        ))
                                        .child(Input::new(&self.p_target).small()),
                                )
                                .child(
                                    div()
                                        .pt_2()
                                        .flex()
                                        .justify_end()
                                        .gap_2()
                                        .child(
                                            Button::new("pm-cancel")
                                                .ghost()
                                                .small()
                                                .label("取消")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.modal = ActiveModal::None;
                                                    cx.notify();
                                                })),
                                        )
                                        .child(
                                            Button::new("pm-save")
                                                .primary()
                                                .small()
                                                .label("保存代理")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.submit_proxy_modal(cx);
                                                })),
                                        ),
                                ),
                        )
                        .into_any_element(),
                )
            }
            ActiveModal::ServerEditor => Some(
                div()
                    .absolute()
                    .inset_0()
                    .bg(hsla(0.0, 0.0, 0.0, 0.55))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .w(px(500.0))
                            .p_5()
                            .rounded_xl()
                            .bg(p.surface)
                            .border_1()
                            .border_color(p.border)
                            .flex()
                            .flex_col()
                            .gap_2p5()
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.text)
                                    .child(if self.editing_server_id.is_some() {
                                        "编辑服务器节点"
                                    } else {
                                        "添加服务器节点"
                                    }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex_1()
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .child(div().text_xs().text_color(p.text_muted).child("节点名称"))
                                            .child(Input::new(&self.s_name).small()),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .child(div().text_xs().text_color(p.text_muted).child("服务器地址"))
                                            .child(Input::new(&self.s_host).small()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .child(
                                        div()
                                            .w(px(90.0))
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .child(div().text_xs().text_color(p.text_muted).child("SSH 端口"))
                                            .child(Input::new(&self.s_ssh_port).small()),
                                    )
                                    .child(
                                        div()
                                            .w(px(110.0))
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .child(div().text_xs().text_color(p.text_muted).child("SSH 用户"))
                                            .child(Input::new(&self.s_ssh_user).small()),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .child(div().text_xs().text_color(p.text_muted).child("SSH 密码（DPAPI 加密）"))
                                            .child(Input::new(&self.s_ssh_pass).small()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .child(
                                        div()
                                            .w(px(100.0))
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .child(div().text_xs().text_color(p.text_muted).child("FRP 端口"))
                                            .child(Input::new(&self.s_frp_port).small()),
                                    )
                                    .child(
                                        div()
                                            .w(px(110.0))
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .child(div().text_xs().text_color(p.text_muted).child("vhostHTTP"))
                                            .child(Input::new(&self.s_vhost_port).small()),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .child(div().text_xs().text_color(p.text_muted).child("frps Token"))
                                            .child(Input::new(&self.s_token).small()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(div().text_xs().text_color(p.text_muted).child("80/443 网关策略"))
                                    .child(
                                        div()
                                            .flex()
                                            .gap_1p5()
                                            .children([
                                                GatewayMode::ManagedCaddy,
                                                GatewayMode::ExternalGateway,
                                                GatewayMode::None,
                                            ]
                                            .into_iter()
                                            .enumerate()
                                            .map(|(i, gm)| {
                                                let active = self.server_gw_mode == gm;
                                                let gm_c = gm.clone();
                                                let mut b = Button::new(("gm-btn", i))
                                                    .xsmall()
                                                    .label(gm.label());
                                                b = if active { b.primary() } else { b.ghost() };
                                                b.on_click(cx.listener(move |this, _, _, cx| {
                                                    this.server_gw_mode = gm_c.clone();
                                                    cx.notify();
                                                }))
                                            })),
                                    ),
                            )
                            .child(
                                div()
                                    .pt_2()
                                    .flex()
                                    .justify_end()
                                    .gap_2()
                                    .child(
                                        Button::new("sm-cancel")
                                            .ghost()
                                            .small()
                                            .label("取消")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.modal = ActiveModal::None;
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("sm-save")
                                            .primary()
                                            .small()
                                            .label("保存节点")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.submit_server_modal(cx);
                                            })),
                                    ),
                            ),
                    )
                    .into_any_element(),
            ),
        }
    }

    fn render_status_bar(&self) -> impl IntoElement {
        let p = self.palette();
        let right_text = self
            .busy_task
            .clone()
            .unwrap_or_else(|| "后台每 5 秒自动探测".to_string());
        let right_dot = if self.busy_task.is_some() {
            p.amber
        } else {
            p.emerald
        };

        div()
            .h(px(28.0))
            .px_4()
            .bg(p.canvas)
            .border_t_1()
            .border_color(p.border_subtle)
            .flex()
            .items_center()
            .justify_between()
            .text_xs()
            .text_color(p.text_muted)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_4()
                    .child(format!("v{}", env!("CARGO_PKG_VERSION")))
                    .child(format!("节点 {}", self.data.settings.connections.len()))
                    .child(format!("代理 {}", self.data.proxies.len()))
                    .child("DirectX 11 GPU · 原生托盘"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(div().size(px(6.0)).rounded_full().bg(right_dot))
                    .child(right_text),
            )
    }
}

/// 在后台线程池并发执行三层健康检查（绝不阻塞 GPUI 渲染线程）
fn probe_all_in_background(
    conns: Vec<ServerConnection>,
    proxies: Vec<ProxyItem>,
) -> HashMap<(String, String), HealthStatus> {
    let mut rt_maps = HashMap::new();
    for conn in &conns {
        if conn.tunnel_running
            && let Ok(m) = fetch_runtime_status(conn) {
                rt_maps.insert(conn.id.clone(), m);
            }
    }
    let mut out = HashMap::new();
    for item in &proxies {
        if let Some(conn) = conns.iter().find(|c| c.id == item.connection_id) {
            let st = check_proxy_health(item, conn, rt_maps.get(&conn.id));
            out.insert((item.connection_id.clone(), item.name.clone()), st);
        }
    }
    out
}

fn apply_health_results(
    proxies: &mut [ProxyItem],
    results: &HashMap<(String, String), HealthStatus>,
) {
    for item in proxies {
        if let Some(st) = results.get(&(item.connection_id.clone(), item.name.clone())) {
            item.health = st.clone();
        }
    }
}

impl Render for FrpConsoleApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let banner = self.data.status_banner.clone();

        let main_body = match self.tab {
            NavTab::Overview | NavTab::Proxies => self.render_proxies_table(cx).into_any_element(),
            NavTab::Discovery => self.render_discovery_view(cx).into_any_element(),
            NavTab::Server => self.render_server_view(cx).into_any_element(),
            NavTab::Logs => self.render_logs_view(cx).into_any_element(),
            NavTab::Settings => self.render_settings_view(cx).into_any_element(),
        };

        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.canvas)
            .text_color(p.text)
            .child(self.render_title_bar(cx))
            .child(self.render_nav_bar(cx))
            .when_some(banner, |el, (ok, msg)| {
                let accent = if ok { p.emerald } else { p.amber };
                el.child(
                    div()
                        .mx_4()
                        .mt_2()
                        .px_3()
                        .py_1p5()
                        .rounded_md()
                        .bg(accent.opacity(0.14))
                        .border_1()
                        .border_color(accent.opacity(0.35))
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_xs()
                        .text_color(accent)
                        .child(msg)
                        .child(
                            Button::new("dismiss-banner")
                                .ghost()
                                .xsmall()
                                .label("关闭")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.data.status_banner = None;
                                    cx.notify();
                                })),
                        ),
                )
            })
            .child(self.render_metric_strip())
            .child(
                div()
                    .flex_1()
                    .px_4()
                    .pb_3()
                    .pt_1()
                    .flex()
                    .gap_2p5()
                    .overflow_hidden()
                    .child(main_body)
                    .when(self.show_inspector, |el| {
                        if self.tab == NavTab::Server {
                            el.child(self.render_server_inspector(cx))
                        } else {
                            el.child(self.render_inspector(cx))
                        }
                    }),
            )
            .child(self.render_status_bar())
            .children(self.render_modal(cx))
    }
}
