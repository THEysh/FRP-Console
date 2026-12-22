use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use frp_core::{
    CaddySyncState, GatewayMode, HealthStatus, ProxyConfig, ProxyItem, ProxyType, ServerConnection,
    discovery::scan_listening_ports,
    frpc::fetch_runtime_status,
    health::{DnsCheckResult, check_domain_dns, check_proxy_health},
    settings::{
        data_dir, discover_frpc_binary, is_launch_at_login_enabled, open_dir_in_explorer,
        open_url_in_browser, read_ssh_secret, save_settings, set_launch_at_login,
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ServerSubTab {
    Overview,
    Gateway,
    FrpsToml,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiscoveryFilter {
    Common,
    All,
    Mapped,
}

impl DiscoveryFilter {
    const ALL: [Self; 3] = [Self::Common, Self::All, Self::Mapped];

    fn title(self) -> &'static str {
        match self {
            Self::Common => "常用服务",
            Self::All => "全部端口",
            Self::Mapped => "已穿透",
        }
    }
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
    server_sub_tab: ServerSubTab,
    discovery_filter: DiscoveryFilter,
    dark_mode: bool,
    show_inspector: bool,
    show_activity_feed: bool,
    selected_proxy_idx: Option<usize>,
    selected_server_idx: Option<usize>,
    busy_task: Option<String>,
    launch_at_login: bool,
    data: AppData,
    search_input: Entity<InputState>,

    // 弹窗状态
    modal: ActiveModal,
    editing_proxy_orig: Option<String>,
    proxy_conn_id: String,
    proxy_type: ProxyType,
    p_name: Entity<InputState>,
    p_local_ip: Entity<InputState>,
    p_local_port: Entity<InputState>,
    p_target: Entity<InputState>,
    proxy_auto_sync_caddy: bool,
    proxy_dns_checking: bool,
    proxy_dns_result: Option<(String, DnsCheckResult)>,
    proxy_modal_error: Option<String>,
    server_modal_error: Option<String>,

    editing_server_id: Option<String>,
    s_name: Entity<InputState>,
    s_host: Entity<InputState>,
    s_ssh_port: Entity<InputState>,
    s_ssh_user: Entity<InputState>,
    s_ssh_pass: Entity<InputState>,
    s_frp_port: Entity<InputState>,
    s_token: Entity<InputState>,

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
        let p_target = cx.new(|cx| {
            InputState::new(window, cx).placeholder("域名（如 app.example.com）或远端端口")
        });

        let s_name = cx.new(|cx| InputState::new(window, cx).placeholder("可选，例如: 成都节点"));
        let s_host = cx.new(|cx| InputState::new(window, cx).placeholder("服务器公网 IP 或域名"));
        let s_ssh_port = cx.new(|cx| InputState::new(window, cx).placeholder("22"));
        let s_ssh_user = cx.new(|cx| InputState::new(window, cx).placeholder("root"));
        let s_ssh_pass = cx.new(|cx| {
            InputState::new(window, cx).placeholder("SSH 密码（DPAPI 加密保存，留空不修改）")
        });
        let s_frp_port = cx.new(|cx| InputState::new(window, cx).placeholder("留空自动读取 (7000)"));
        let s_token =
            cx.new(|cx| InputState::new(window, cx).placeholder("留空自动从服务器读取 / 部署时生成"));

        let sub = cx.observe(&search_input, |_, _, cx| cx.notify());
        let sub_pn = cx.observe(&p_name, |_, _, cx| cx.notify());
        let sub_pip = cx.observe(&p_local_ip, |_, _, cx| cx.notify());
        let sub_pp = cx.observe(&p_local_port, |_, _, cx| cx.notify());
        // 注意：InputState 光标闪烁与失焦也会触发 observe；仅在域名文本真正变化时才清除 DNS 检测结果！
        let sub_pt = cx.observe(&p_target, |this, state, cx| {
            let cur_dom = state
                .read(cx)
                .value()
                .trim()
                .split([',', '，', ' '])
                .find(|s| !s.trim().is_empty())
                .unwrap_or("")
                .to_string();
            if let Some((ref tested_dom, _)) = this.proxy_dns_result
                && *tested_dom != cur_dom
            {
                this.proxy_dns_result = None;
            }
            cx.notify();
        });
        let sub_sh = cx.observe(&s_host, |_, _, cx| cx.notify());
        let first_conn_id = data
            .settings
            .connections
            .first()
            .map(|c| c.id.clone())
            .unwrap_or_default();

        let app = Self {
            tab: NavTab::Proxies,
            server_sub_tab: ServerSubTab::Overview,
            discovery_filter: DiscoveryFilter::Common,
            dark_mode,
            show_inspector: true,
            show_activity_feed: true,
            selected_proxy_idx: if data.proxies.is_empty() { None } else { Some(0) },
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
            proxy_auto_sync_caddy: true,
            proxy_dns_checking: false,
            proxy_dns_result: None,
            proxy_modal_error: None,
            server_modal_error: None,
            editing_server_id: None,
            s_name,
            s_host,
            s_ssh_port,
            s_ssh_user,
            s_ssh_pass,
            s_frp_port,
            s_token,
            log_source: LogSource::App,
            remote_logs: vec![],
            _subscriptions: vec![sub, sub_pn, sub_pip, sub_pp, sub_pt, sub_sh],
        };

        // 后台静默定时三层探测（间隔跟随设置里的 poll_interval_secs）
        cx.spawn(async move |this, cx| {
            loop {
                let secs = this
                    .update(cx, |this, _| this.data.settings.poll_interval_secs.clamp(3, 60))
                    .unwrap_or(5);
                cx.background_executor().timer(Duration::from_secs(secs)).await;
                let snapshot = this
                    .update(cx, |this, cx| {
                        if this.data.check_tunnels_and_reconnect() {
                            cx.notify();
                        }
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
                    record_health_sample(&mut this.data);
                    cx.notify();
                });
            }
        })
        .detach();

        app
    }

    /// 供系统托盘菜单调用：启动全部隧道
    pub fn start_all_tunnels(&mut self, cx: &mut Context<Self>) {
        self.data.start_all_tunnels();
        cx.notify();
    }

    /// 供系统托盘菜单调用：停止全部隧道
    pub fn stop_all_tunnels(&mut self, cx: &mut Context<Self>) {
        self.data.stop_all_tunnels();
        cx.notify();
    }

    fn palette(&self) -> Palette {
        Palette::for_mode(self.dark_mode)
    }

    fn set_dark_mode(&mut self, dark: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.dark_mode = dark;
        self.data.settings.dark_mode = dark;
        let _ = save_settings(&self.data.settings);
        Theme::change(
            if dark {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            },
            Some(window),
            cx,
        );
        window.refresh();
        cx.notify();
    }

    // ---------------- Argus 风格克制按钮与开关原语 ----------------

    fn accent_btn(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
    ) -> Stateful<Div> {
        let p = self.palette();
        div()
            .id(id)
            .px_2p5()
            .py_1()
            .rounded_md()
            .cursor_pointer()
            .bg(p.cyan.opacity(0.16))
            .border_1()
            .border_color(p.cyan.opacity(0.42))
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(p.cyan)
            .hover(move |h| h.bg(p.cyan.opacity(0.24)).border_color(p.cyan.opacity(0.65)))
            .flex()
            .items_center()
            .justify_center()
            .child(label.into())
    }

    fn subtle_btn(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
    ) -> Stateful<Div> {
        let p = self.palette();
        div()
            .id(id)
            .px_2p5()
            .py_1()
            .rounded_md()
            .cursor_pointer()
            .bg(p.elevated)
            .border_1()
            .border_color(p.border)
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(p.text_secondary)
            .hover(move |h| h.bg(p.hover).text_color(p.text).border_color(p.border_strong))
            .flex()
            .items_center()
            .justify_center()
            .child(label.into())
    }

    fn ghost_btn(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
    ) -> Stateful<Div> {
        let p = self.palette();
        div()
            .id(id)
            .px_2()
            .py_1()
            .rounded_md()
            .cursor_pointer()
            .text_xs()
            .text_color(p.text_secondary)
            .hover(move |h| h.bg(p.elevated).text_color(p.text))
            .flex()
            .items_center()
            .justify_center()
            .child(label.into())
    }

    fn danger_btn(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
    ) -> Stateful<Div> {
        let p = self.palette();
        div()
            .id(id)
            .px_2()
            .py_1()
            .rounded_md()
            .cursor_pointer()
            .text_xs()
            .text_color(p.rose)
            .hover(move |h| h.bg(p.rose.opacity(0.14)))
            .flex()
            .items_center()
            .justify_center()
            .child(label.into())
    }

    fn toggle_switch(&self, id: impl Into<ElementId>, on: bool) -> Stateful<Div> {
        let p = self.palette();
        div()
            .id(id)
            .w(px(36.0))
            .h(px(20.0))
            .p(px(2.0))
            .rounded_full()
            .cursor_pointer()
            .flex()
            .items_center()
            .when(on, |el| {
                el.bg(p.cyan.opacity(0.85)).justify_end()
            })
            .when(!on, |el| {
                el.bg(p.elevated)
                    .border_1()
                    .border_color(p.border_strong)
                    .justify_start()
            })
            .child(
                div()
                    .size(px(14.0))
                    .rounded_full()
                    .bg(if on { p.canvas } else { p.text_secondary }),
            )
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
                record_health_sample(&mut this.data);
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
                format!("「{}」尚未保存 SSH 密码，请编辑节点填入密码后再同步", conn.name),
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
                        this.data.set_banner(false, format!("安装 Caddy 失败: {}", e));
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
                            format!("「{}」frps 一键部署完成（{}），正在刷新体检…", conn.name, status),
                        );
                        this.inspect_gateway_for_conn(&conn.id, cx);
                    }
                    Err(e) => {
                        this.data.set_banner(false, format!("部署 frps 失败: {}", e));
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
        self.busy_task = Some(format!("正在对「{}」进行单次 RTT 深度体检…", conn.name));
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
        self.proxy_auto_sync_caddy = true;
        self.proxy_dns_checking = false;
        self.proxy_dns_result = None;
        self.proxy_modal_error = None;
        self.modal = ActiveModal::ProxyEditor;
        cx.notify();
    }

    /// 从服务器详情页直接为指定节点打开新增代理弹窗（自动预选当前服务器）
    fn open_add_proxy_for_conn(
        &mut self,
        conn_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_new_proxy_modal("", None, window, cx);
        self.proxy_conn_id = conn_id.to_string();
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
        self.proxy_auto_sync_caddy = true;
        self.proxy_dns_checking = false;
        self.proxy_dns_result = None;
        self.proxy_modal_error = None;
        self.modal = ActiveModal::ProxyEditor;
        cx.notify();
    }

    fn trigger_modal_dns_check(&mut self, domain: String, expected_host: String, cx: &mut Context<Self>) {
        let trimmed = domain.trim().to_string();
        if trimmed.is_empty() {
            self.data.set_banner(false, "请先输入域名再检测 DNS");
            cx.notify();
            return;
        }
        self.proxy_dns_checking = true;
        self.proxy_dns_result = None;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let dom_bg = trimmed.clone();
            let host_bg = expected_host.clone();
            let res = cx
                .background_executor()
                .spawn(async move { check_domain_dns(&dom_bg, &host_bg) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.proxy_dns_checking = false;
                this.proxy_dns_result = Some((trimmed, res));
                cx.notify();
            });
        })
        .detach();
    }

    /// 从已有域名代理中推断用户常用的根域名后缀（例如 `finder.theysh.cn` → `theysh.cn`）
    fn infer_recent_root_domain(&self) -> Option<String> {
        for p in &self.data.proxies {
            for d in &p.custom_domains {
                let parts: Vec<&str> = d.trim().split('.').collect();
                if parts.len() >= 3 && !d.contains('*') {
                    return Some(parts[1..].join("."));
                }
            }
        }
        None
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
            custom_domains: custom_domains.clone(),
            use_compression: true,
        };
        // 校验失败时保留弹窗与所有已填内容，在弹窗内直接高亮错误提示，避免用户白填
        if let Err(e) = cfg.validate() {
            self.proxy_modal_error = Some(e.to_string());
            cx.notify();
            return;
        }
        let cid = self.proxy_conn_id.clone();
        let Some(target_conn) = self
            .data
            .settings
            .connections
            .iter()
            .find(|c| c.id == cid)
        else {
            self.proxy_modal_error = Some("目标服务器节点不存在，请先在「服务器」页添加节点".into());
            cx.notify();
            return;
        };

        let orig = self.editing_proxy_orig.clone();
        let should_auto_sync = self.proxy_auto_sync_caddy
            && matches!(self.proxy_type, ProxyType::Http | ProxyType::Https)
            && custom_domains.iter().any(|d| !d.contains('*'))
            && target_conn.gateway_mode == GatewayMode::ManagedCaddy;

        self.proxy_modal_error = None;
        self.data.save_proxy(&cid, cfg, orig.as_deref());
        self.modal = ActiveModal::None;
        if should_auto_sync {
            self.sync_caddy_for_conn(&cid, cx);
        } else {
            cx.notify();
        }
    }

    fn open_server_modal(
        &mut self,
        existing: Option<ServerConnection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(c) = existing {
            self.editing_server_id = Some(c.id.clone());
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
        } else {
            self.editing_server_id = None;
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
                .update(cx, |s, cx| s.set_value(String::new(), window, cx));
            self.s_token
                .update(cx, |s, cx| s.set_value(String::new(), window, cx));
        }
        self.server_modal_error = None;
        self.modal = ActiveModal::ServerEditor;
        cx.notify();
    }

    fn submit_server_modal(&mut self, cx: &mut Context<Self>) {
        let host = self.s_host.read(cx).value().trim().to_string();
        if host.is_empty() {
            self.server_modal_error = Some("服务器地址不能为空，请填写公网 IP 或域名".into());
            cx.notify();
            return;
        }
        self.server_modal_error = None;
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

        let existing = self.editing_server_id.as_ref().and_then(|id| {
            self.data
                .settings
                .connections
                .iter()
                .find(|c| &c.id == id)
                .cloned()
        });

        // 网关模式不再预选：新建时默认 None，连接体检后由服务器真实状态自动识别与引导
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
            vhost_http_port: existing.as_ref().map(|c| c.vhost_http_port).unwrap_or(8080),
            gateway_mode: existing
                .as_ref()
                .map(|c| c.gateway_mode.clone())
                .unwrap_or(GatewayMode::None),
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
        if read_ssh_secret(&saved_id).is_some() {
            self.inspect_gateway_for_conn(&saved_id, cx);
        }
        cx.notify();
    }

    // ---------------- 顶部 TitleBar & Argus 圆角 Tab 栏 ----------------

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
                                    .size(px(20.0))
                                    .rounded_md()
                                    .bg(rgb(0x0d6efd))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(0xffffff))
                                    .child(">_"),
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
                        self.ghost_btn("tb-theme", if self.dark_mode { "浅色" } else { "深色" })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                let next = !this.dark_mode;
                                this.set_dark_mode(next, window, cx);
                            })),
                    ),
            )
    }

    fn render_nav_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let pending_list = self.data.pending_caddy_proxies();
        let pending_count = pending_list.len();
        let first_pending_cid = pending_list.first().map(|x| x.connection_id.clone());
        let is_proxy_tab = self.tab == NavTab::Proxies;

        div()
            .h(px(42.0))
            .px_4()
            .bg(p.canvas)
            .border_b_1()
            .border_color(p.border_subtle)
            .flex()
            .items_center()
            .justify_between()
            .child(
                // Argus 图 2 风格：圆角高亮底块选中态
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .children(NavTab::ALL.into_iter().map(|tab| {
                        let active = self.tab == tab;
                        let show_dot = tab == NavTab::Proxies && pending_count > 0;
                        div()
                            .id(("top-tab", tab as usize))
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .text_sm()
                            .when(active, |el| {
                                el.bg(p.elevated)
                                    .border_1()
                                    .border_color(p.border_strong)
                                    .text_color(p.text)
                                    .font_weight(FontWeight::SEMIBOLD)
                            })
                            .when(!active, |el| {
                                el.text_color(p.text_muted)
                                    .hover(|h| h.bg(p.surface).text_color(p.text_secondary))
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
                            self.accent_btn("nav-sync-caddy", format!("同步 Caddy ({})", pending_count))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.sync_caddy_for_conn(&cid, cx);
                                })),
                        )
                    })
                    .when(is_proxy_tab, |el| {
                        el.child(self.ghost_btn("nav-probe", "三层探测").on_click(
                            cx.listener(|this, _, _, cx| {
                                this.trigger_health_check_async(cx);
                            }),
                        ))
                        .child(self.accent_btn("nav-add-proxy", "+ 新增代理").on_click(
                            cx.listener(|this, _, window, cx| {
                                this.open_new_proxy_modal("", None, window, cx);
                            }),
                        ))
                        .child(
                            self.ghost_btn(
                                "toggle-inspector",
                                if self.show_inspector { "收起详情" } else { "展开详情" },
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_inspector = !this.show_inspector;
                                cx.notify();
                            })),
                        )
                    })
                    .when(self.tab == NavTab::Server, |el| {
                        el.child(self.accent_btn("nav-add-srv", "+ 添加服务器").on_click(
                            cx.listener(|this, _, window, cx| {
                                this.open_server_modal(None, window, cx);
                            }),
                        ))
                    }),
            )
    }

    // ---------------- 概览 & 代理映射页 ----------------

    fn render_metric_strip(&self, cx: &mut Context<Self>) -> impl IntoElement {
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

        let spark_bars = |values: &[u32], color: Hsla| {
            let max_v = values.iter().copied().max().unwrap_or(1).max(1) as f32;
            let padded_len = 16usize;
            let start = values.len().saturating_sub(padded_len);
            let slice = &values[start..];
            let missing = padded_len.saturating_sub(slice.len());
            div()
                .h(px(20.0))
                .w_full()
                .flex()
                .items_end()
                .gap(px(2.0))
                .children((0..missing).map(|_| {
                    div()
                        .flex_1()
                        .h(px(2.0))
                        .rounded_xs()
                        .bg(p.elevated)
                }))
                .children(slice.iter().map(|&v| {
                    let pct = if v == 0 {
                        0.12
                    } else {
                        (v as f32 / max_v).clamp(0.18, 1.0)
                    };
                    div()
                        .flex_1()
                        .h(px(20.0 * pct))
                        .rounded_xs()
                        .bg(if v == 0 { p.elevated } else { color.opacity(0.75) })
                }))
        };

        let online_vals: Vec<u32> = self.data.online_history.iter().map(|&x| x as u32).collect();

        div()
            .px_4()
            .pt_3()
            .pb_2()
            .flex()
            .gap_2p5()
            .child(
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
                                    .child(div().size(px(6.0)).rounded_full().bg(p.cyan))
                                    .child(div().text_xs().text_color(p.text_secondary).child("在线代理")),
                            )
                            .child(div().text_xs().text_color(p.text_muted).child(format!("共 {} 条", total))),
                    )
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap_1p5()
                            .child(
                                div()
                                    .text_2xl()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(p.text)
                                    .child(format!("{}", healthy)),
                            )
                            .child(div().text_xs().text_color(p.text_muted).child("正常")),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.text_muted)
                            .child(format!(
                                "HTTP/S {} · TCP/UDP {}",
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
                            )),
                    )
                    .child(spark_bars(&online_vals, p.cyan)),
            )
            .child({
                let has_stopped = total_nodes > 0 && online_nodes < total_nodes;
                let ratio = if total_nodes == 0 {
                    0.0
                } else {
                    online_nodes as f32 / total_nodes as f32
                };
                div()
                    .flex_1()
                    .p_3()
                    .rounded_lg()
                    .bg(p.surface)
                    .border_1()
                    .border_color(if has_stopped {
                        p.amber.opacity(0.45)
                    } else {
                        p.border
                    })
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
                                    .child(
                                        div()
                                            .size(px(6.0))
                                            .rounded_full()
                                            .bg(if has_stopped { p.amber } else { p.violet }),
                                    )
                                    .child(div().text_xs().text_color(p.text_secondary).child("隧道节点")),
                            )
                            .when(has_stopped, |row| {
                                row.child(
                                    self.accent_btn("kpi-start-all", "▶ 启动全部")
                                        .py_0p5()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.start_all_tunnels(cx);
                                            this.trigger_health_check_async(cx);
                                        })),
                                )
                            })
                            .when(!has_stopped, |row| {
                                row.child(
                                    div()
                                        .text_xs()
                                        .text_color(p.text_muted)
                                        .child("独立 frpc 进程"),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap_1p5()
                            .child(
                                div()
                                    .text_2xl()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(p.text)
                                    .child(format!("{}/{}", online_nodes, total_nodes)),
                            )
                            .child(div().text_xs().text_color(p.text_muted).child("运行中")),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.text_muted)
                            .child(if total_nodes == 0 {
                                "前往「服务器」添加节点".into()
                            } else {
                                self.data
                                    .settings
                                    .connections
                                    .iter()
                                    .map(|c| c.name.as_str())
                                    .collect::<Vec<_>>()
                                    .join(" · ")
                            }),
                    )
                    .child(
                        div()
                            .h(px(3.0))
                            .w_full()
                            .rounded_full()
                            .bg(p.elevated)
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(ratio.clamp(0.04, 1.0)))
                                    .rounded_full()
                                    .bg(if has_stopped { p.amber } else { p.violet }),
                            ),
                    )
            })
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
            .child(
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
                                    .child(div().size(px(6.0)).rounded_full().bg(p.emerald))
                                    .child(div().text_xs().text_color(p.text_secondary).child("平均延迟")),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(p.text_muted)
                                    .child(format!("{} 个本机端口", self.data.listeners.len())),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap_1p5()
                            .child(
                                div()
                                    .text_2xl()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(p.text)
                                    .child(if avg_ms > 0 {
                                        format!("{}", avg_ms)
                                    } else {
                                        "--".into()
                                    }),
                            )
                            .child(div().text_xs().text_color(p.text_muted).child("ms")),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.text_muted)
                            .child(format!("每 {} 秒静默探测 · 实时趋势", self.data.settings.poll_interval_secs)),
                    )
                    .child(spark_bars(&self.data.latency_history, p.emerald)),
            )
    }

    /// 代理页底部可折叠「实时动态」面板：直接呈现最近 6 条隧道与探测动态，告别大面积空白
    fn render_activity_strip(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let recent: Vec<String> = self.data.logs.iter().rev().take(6).cloned().collect();

        div()
            .px_4()
            .pb_2p5()
            .child(
                div()
                    .w_full()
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
                            .py_1p5()
                            .bg(p.surface_alt)
                            .when(self.show_activity_feed, |el| {
                                el.border_b_1().border_color(p.border_subtle)
                            })
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(div().size(px(6.0)).rounded_full().bg(p.emerald))
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(p.text)
                                            .child("实时动态"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(p.text_muted)
                                            .child(format!("最近 {} 条事件", recent.len())),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(self.ghost_btn("act-all-logs", "完整日志 →").on_click(
                                        cx.listener(|this, _, _, cx| {
                                            this.tab = NavTab::Logs;
                                            cx.notify();
                                        }),
                                    ))
                                    .child(
                                        self.ghost_btn(
                                            "act-toggle",
                                            if self.show_activity_feed { "收起" } else { "展开" },
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.show_activity_feed = !this.show_activity_feed;
                                            cx.notify();
                                        })),
                                    ),
                            ),
                    )
                    .when(self.show_activity_feed, |box_el| {
                        box_el.child(
                            div()
                                .h(px(96.0))
                                .px_3p5()
                                .py_2()
                                .overflow_hidden()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .children(recent.into_iter().map(|line| {
                                    let tone = if line.contains("[WARN]") || line.contains("失败") || line.contains("异常") {
                                        p.amber
                                    } else if line.contains("[OK]") || line.contains("自动启动") || line.contains("就绪") {
                                        p.emerald
                                    } else {
                                        p.text_secondary
                                    };
                                    div()
                                        .w_full()
                                        .overflow_hidden()
                                        .text_xs()
                                        .text_color(tone)
                                        .child(line)
                                })),
                        )
                    }),
            )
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
                    && &item.connection_id != cid
                {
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
            .min_w_0()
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
                            .child({
                                let active = self.data.active_conn_filter.is_none();
                                let btn = if active {
                                    self.subtle_btn("f-all", "全部")
                                } else {
                                    self.ghost_btn("f-all", "全部")
                                };
                                btn.on_click(cx.listener(|this, _, _, cx| {
                                    this.data.active_conn_filter = None;
                                    cx.notify();
                                }))
                            })
                            .children(self.data.settings.connections.iter().enumerate().map(
                                |(idx, c)| {
                                    let cid = c.id.clone();
                                    let active =
                                        self.data.active_conn_filter.as_deref() == Some(&c.id);
                                    let btn = if active {
                                        self.subtle_btn(("f-conn", idx), c.name.clone())
                                    } else {
                                        self.ghost_btn(("f-conn", idx), c.name.clone())
                                    };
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
                    .child(div().w(px(110.0)).child("节点"))
                    .child(div().w(px(124.0)).child("本地端口"))
                    .child(div().flex_1().min_w_0().child("公网地址"))
                    .child(div().w(px(108.0)).text_right().child("状态"))
                    .child(div().w(px(116.0)).text_right().child("快捷操作")),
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
                        // 表格状态列永远只显示精炼短标签，长报错详情完整展示在右侧抽屉，绝不溢出！
                        let (status_text, cell_bg, cell_fg) = if is_pending {
                            ("待同步 Caddy".to_string(), p.amber.opacity(0.16), p.amber)
                        } else {
                            match &item.health {
                                HealthStatus::Healthy { latency_ms } => (
                                    format!("{} ms", latency_ms),
                                    p.emerald.opacity(0.15),
                                    p.emerald,
                                ),
                                HealthStatus::Warning(m) => {
                                    (short_status_badge(m), p.amber.opacity(0.16), p.amber)
                                }
                                HealthStatus::Unhealthy(m) => {
                                    (short_status_badge(m), p.rose.opacity(0.16), p.rose)
                                }
                                HealthStatus::Unchecked => {
                                    ("待探测".to_string(), p.elevated, p.text_muted)
                                }
                            }
                        };

                        div()
                            .id(("proxy-row", orig_idx))
                            .h(px(40.0))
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
                                    .overflow_hidden()
                                    .child(div().size(px(6.0)).flex_shrink_0().rounded_full().bg(cell_fg))
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(p.text)
                                            .child(item.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .px_1p5()
                                            .py_0p5()
                                            .rounded_sm()
                                            .bg(p.surface_alt)
                                            .text_color(p.text_muted)
                                            .child(item.proxy_type.badge_text()),
                                    ),
                            )
                            .child(
                                div()
                                    .w(px(110.0))
                                    .overflow_hidden()
                                    .text_color(p.text_secondary)
                                    .child(item.connection_name.clone()),
                            )
                            .child(
                                div()
                                    .w(px(124.0))
                                    .text_color(p.text_secondary)
                                    .child(format!("{}:{}", item.local_ip, item.local_port)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_color(p.cyan)
                                    .child(item.public_address.clone()),
                            )
                            .child({
                                let conn_running = self
                                    .data
                                    .settings
                                    .connections
                                    .iter()
                                    .find(|c| c.id == item.connection_id)
                                    .is_some_and(|c| c.tunnel_running);
                                let cid_start = item.connection_id.clone();
                                div()
                                    .w(px(108.0))
                                    .flex_shrink_0()
                                    .flex()
                                    .justify_end()
                                    .when(!conn_running, |cell| {
                                        cell.on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .child(
                                            div()
                                                .id(("row-start-tun", orig_idx))
                                                .px_2()
                                                .py_0p5()
                                                .rounded_sm()
                                                .cursor_pointer()
                                                .bg(p.amber.opacity(0.18))
                                                .border_1()
                                                .border_color(p.amber.opacity(0.45))
                                                .hover(|h| h.bg(p.amber.opacity(0.28)))
                                                .text_color(p.amber)
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.data.toggle_tunnel(&cid_start);
                                                    this.trigger_health_check_async(cx);
                                                }))
                                                .child("▶ 启动隧道"),
                                        )
                                    })
                                    .when(conn_running, |cell| {
                                        cell.child(
                                            div()
                                                .px_2()
                                                .py_0p5()
                                                .rounded_sm()
                                                .bg(cell_bg)
                                                .text_color(cell_fg)
                                                .font_weight(FontWeight::MEDIUM)
                                                .child(status_text),
                                        )
                                    })
                            })
                            .child({
                                let copy_addr = item.public_address.clone();
                                let open_url = if item.public_address.starts_with("http://")
                                    || item.public_address.starts_with("https://")
                                {
                                    Some(item.public_address.clone())
                                } else if item.proxy_type == ProxyType::Tcp {
                                    item.remote_port
                                        .map(|rp| format!("http://{}:{}", item.server_host, rp))
                                } else {
                                    None
                                };
                                let edit_item = item.clone();
                                div()
                                    .w(px(116.0))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .gap_0p5()
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .when_some(open_url, |row, url| {
                                        row.child(self.ghost_btn(("row-open", orig_idx), "打开").on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                if let Err(e) = open_url_in_browser(&url) {
                                                    this.data.set_banner(
                                                        false,
                                                        format!("打开失败: {}", e),
                                                    );
                                                    cx.notify();
                                                }
                                            }),
                                        ))
                                    })
                                    .when(!copy_addr.is_empty(), |row| {
                                        row.child(self.ghost_btn(("row-copy", orig_idx), "复制").on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    copy_addr.clone(),
                                                ));
                                                this.data.set_banner(
                                                    true,
                                                    format!("已复制 {}", copy_addr),
                                                );
                                                cx.notify();
                                            }),
                                        ))
                                    })
                                    .child(self.ghost_btn(("row-edit", orig_idx), "编辑").on_click(
                                        cx.listener(move |this, _, window, cx| {
                                            this.open_edit_proxy_modal(
                                                edit_item.clone(),
                                                window,
                                                cx,
                                            );
                                        }),
                                    ))
                            })
                    })),
            )
    }

    fn render_proxy_inspector(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let selected = self
            .selected_proxy_idx
            .and_then(|idx| self.data.proxies.get(idx))
            .or_else(|| self.data.proxies.first());

        let detail_row = |dot: Hsla, label: &'static str, value: String, sub: String| {
            div()
                .w_full()
                .p_3()
                .rounded_md()
                .bg(p.surface_alt)
                .border_1()
                .border_color(p.border_subtle)
                .flex()
                .items_start()
                .gap_2p5()
                .overflow_hidden()
                .child(div().mt_1().size(px(8.0)).flex_shrink_0().rounded_full().bg(dot))
                .child(
                    // min_w_0 + overflow_hidden 确保长英文报错自动换行，绝不冲出卡片边界！
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(div().text_xs().text_color(p.text_muted).child(label))
                        .child(
                            div()
                                .w_full()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.text)
                                .child(value),
                        )
                        .child(
                            div()
                                .w_full()
                                .text_xs()
                                .text_color(p.text_secondary)
                                .child(sub),
                        ),
                )
        };

        div()
            .w(px(312.0))
            .flex_shrink_0()
            .h_full()
            .rounded_lg()
            .bg(p.surface)
            .border_1()
            .border_color(p.border)
            .p_3p5()
            .overflow_hidden()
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
                let cid_start = item.connection_id.clone();
                let cid_del = item.connection_id.clone();
                let pname_del = item.name.clone();
                let pub_addr = item.public_address.clone();
                let open_addr = if item.public_address.starts_with("http://")
                    || item.public_address.starts_with("https://")
                {
                    item.public_address.clone()
                } else if item.proxy_type == ProxyType::Tcp {
                    item.remote_port
                        .map(|rp| format!("http://{}:{}", item.server_host, rp))
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                let can_open = !open_addr.is_empty();
                let is_tcp_http_open = item.proxy_type == ProxyType::Tcp && can_open;
                let tunnel_running = self
                    .data
                    .settings
                    .connections
                    .iter()
                    .find(|c| c.id == item.connection_id)
                    .is_some_and(|c| c.tunnel_running);
                let is_pending = matches!(item.caddy_sync, CaddySyncState::Pending { .. });
                let is_dns_issue = matches!(
                    &item.health,
                    HealthStatus::Unhealthy(m) if m.contains("DNS") || m.contains("域名未解析")
                );
                let server_host_copy = item.server_host.clone();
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
                        HealthStatus::Warning(w) => {
                            (p.amber, w.clone(), item.public_address.clone())
                        }
                        HealthStatus::Unhealthy(e) => {
                            (p.rose, e.clone(), item.public_address.clone())
                        }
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
                            if tunnel_running { p.emerald } else { p.amber },
                            "2. FRP 隧道节点",
                            format!(
                                "{} · {}",
                                item.connection_name,
                                if tunnel_running { "运行中" } else { "未启动" }
                            ),
                            format!("服务端 {}", item.server_host),
                        ))
                        .when(!tunnel_running, |box_el| {
                            box_el.child(
                                self.accent_btn("inspector-start-tunnel", "立即启动隧道")
                                    .w_full()
                                    .py_1p5()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.data.toggle_tunnel(&cid_start);
                                        cx.notify();
                                    })),
                            )
                        })
                        .child(detail_row(pub_dot, "3. DNS 与公网入口", pub_val, pub_sub))
                        .when(is_pending, |box_el| {
                            box_el.child(
                                div().pt_1().child(
                                    self.accent_btn("inspector-sync-caddy", "立即同步到服务器 Caddy")
                                        .w_full()
                                        .py_1p5()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.sync_caddy_for_conn(&cid_sync, cx);
                                        })),
                                ),
                            )
                        })
                        .when(is_dns_issue, |box_el| {
                            box_el.child(
                                div()
                                    .flex()
                                    .gap_1p5()
                                    .child(
                                        self.subtle_btn(
                                            "insp-copy-ip",
                                            format!("复制 A 记录 IP ({})", server_host_copy),
                                        )
                                        .flex_1()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                server_host_copy.clone(),
                                            ));
                                            this.data.set_banner(
                                                true,
                                                format!("已复制服务器 IP {}，请配置域名 A 记录", server_host_copy),
                                            );
                                            cx.notify();
                                        })),
                                    )
                                    .child(self.accent_btn("insp-reprobe", "重测").on_click(
                                        cx.listener(|this, _, _, cx| {
                                            this.trigger_health_check_async(cx);
                                        }),
                                    )),
                            )
                        })
                        .child(
                            div()
                                .pt_2()
                                .border_t_1()
                                .border_color(p.border_subtle)
                                .flex()
                                .flex_wrap()
                                .gap_1p5()
                                .when(can_open, |row| {
                                    row.child(
                                        self.subtle_btn(
                                            "insp-open",
                                            if is_tcp_http_open {
                                                "浏览器打开 (HTTP)"
                                            } else {
                                                "浏览器打开"
                                            },
                                        )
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
                                    row.child(self.subtle_btn("insp-copy", "复制地址").on_click(
                                        cx.listener(move |this, _, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                pub_addr.clone(),
                                            ));
                                            this.data.set_banner(true, "已复制公网地址");
                                            cx.notify();
                                        }),
                                    ))
                                })
                                .child(self.ghost_btn("insp-edit", "编辑").on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.open_edit_proxy_modal(item_edit.clone(), window, cx);
                                    },
                                )))
                                .child(self.danger_btn("insp-del", "删除").on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.data.delete_proxy(&cid_del, &pname_del);
                                        this.selected_proxy_idx = None;
                                        cx.notify();
                                    },
                                ))),
                        ),
                )
            })
    }

    // ---------------- 服务器页（Argus 图 2 Master-Detail 全宽工作区） ----------------

    fn render_server_master_detail(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let selected = self
            .selected_server_idx
            .and_then(|idx| self.data.settings.connections.get(idx))
            .or_else(|| self.data.settings.connections.first());

        div()
            .flex_1()
            .h_full()
            .px_4()
            .py_3()
            .flex()
            .gap_3()
            .overflow_hidden()
            // 左侧 256px 服务器节点列表（Argus 图 2 左侧设备列风格）
            .child(
                div()
                    .w(px(256.0))
                    .flex_shrink_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .id("srv-master-scroll")
                            .flex_1()
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .when(self.data.settings.connections.is_empty(), |el| {
                                el.child(
                                    div()
                                        .p_4()
                                        .rounded_lg()
                                        .bg(p.surface)
                                        .border_1()
                                        .border_color(p.border)
                                        .text_xs()
                                        .text_color(p.text_muted)
                                        .child("暂无节点，点击右上角「+ 添加服务器」"),
                                )
                            })
                            .children(self.data.settings.connections.iter().enumerate().map(
                                |(idx, c)| {
                                    let is_sel = selected.is_some_and(|s| s.id == c.id);
                                    let rep = self.data.server_reports.get(&c.id);
                                    let proxy_cnt = self
                                        .data
                                        .proxies
                                        .iter()
                                        .filter(|x| x.connection_id == c.id)
                                        .count();
                                    let dot = if c.tunnel_running {
                                        p.emerald
                                    } else if rep.is_some() {
                                        p.cyan
                                    } else {
                                        p.text_muted
                                    };
                                    let meta = if let Some(r) = rep {
                                        format!("{}ms · {} 代理", r.ssh_latency_ms, proxy_cnt)
                                    } else {
                                        format!("{} · {} 代理", c.host, proxy_cnt)
                                    };

                                    div()
                                        .id(("srv-m-item", idx))
                                        .p_3()
                                        .flex_shrink_0()
                                        .rounded_lg()
                                        .cursor_pointer()
                                        .border_1()
                                        .when(is_sel, |el| {
                                            el.bg(p.elevated).border_color(p.border_strong)
                                        })
                                        .when(!is_sel, |el| {
                                            el.bg(p.surface)
                                                .border_color(p.border_subtle)
                                                .hover(|h| h.bg(p.surface_alt))
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.selected_server_idx = Some(idx);
                                            cx.notify();
                                        }))
                                        .flex()
                                        .flex_col()
                                        .gap_1()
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
                                                            div()
                                                                .size(px(7.0))
                                                                .rounded_full()
                                                                .bg(dot),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_sm()
                                                                .font_weight(FontWeight::SEMIBOLD)
                                                                .text_color(p.text)
                                                                .child(c.name.clone()),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(if c.tunnel_running {
                                                            p.emerald
                                                        } else {
                                                            p.text_muted
                                                        })
                                                        .child(if c.tunnel_running {
                                                            "在线"
                                                        } else {
                                                            "已停"
                                                        }),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(p.text_muted)
                                                .child(meta),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(p.text_secondary)
                                                .child(c.gateway_mode.label()),
                                        )
                                },
                            )),
                    ),
            )
            // 右侧全宽主工作区（Argus 图 2 右侧大面板风格）
            .child(self.render_server_detail_workspace(selected, cx))
    }

    fn render_server_detail_workspace(
        &self,
        selected: Option<&ServerConnection>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette();
        let Some(c) = selected else {
            return div()
                .flex_1()
                .h_full()
                .rounded_lg()
                .bg(p.surface)
                .border_1()
                .border_color(p.border)
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.text)
                        .child("添加你的第一台 FRP 服务器"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(p.text_muted)
                        .child("只需填写 IP 与 SSH 密码，连接后系统会自动体检并读取 frps 配置与 80/443 网关状态"),
                )
                .child(
                    self.accent_btn("empty-add-srv", "+ 添加服务器")
                        .px_4()
                        .py_1p5()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_server_modal(None, window, cx);
                        })),
                );
        };

        let conn_clone = c.clone();
        let cid_toggle = c.id.clone();
        let cid_inspect = c.id.clone();
        let cid_reload = c.id.clone();
        let cid_boot = c.id.clone();
        let cid_restart = c.id.clone();
        let cid_inst_caddy = c.id.clone();
        let cid_sync = c.id.clone();
        let cid_del = c.id.clone();
        let cid_log_frps = c.id.clone();
        let cid_log_caddy = c.id.clone();
        let cid_add_proxy_hdr = c.id.clone();
        let cid_add_proxy_card = c.id.clone();
        let cid_goto_proxies_kpi = c.id.clone();
        let cid_goto_proxies_card = c.id.clone();
        let host = c.host.clone();
        let ssh_port = c.ssh_port;
        let ssh_user = c.ssh_user.clone();
        let vhost_port = c.vhost_http_port;

        let report = self.data.server_reports.get(&c.id).cloned();
        let last_err = self.data.server_errors.get(&c.id).cloned();
        let node_proxies: Vec<(usize, ProxyItem)> = self
            .data
            .proxies
            .iter()
            .enumerate()
            .filter(|(_, x)| x.connection_id == c.id)
            .map(|(i, x)| (i, x.clone()))
            .collect();
        let proxy_cnt = node_proxies.len();
        let pending_cnt = self
            .data
            .proxies
            .iter()
            .filter(|x| {
                x.connection_id == c.id && matches!(x.caddy_sync, CaddySyncState::Pending { .. })
            })
            .count();

        let sub_tab_pill = |st: ServerSubTab, label: &'static str| {
            let active = self.server_sub_tab == st;
            div()
                .id(("srv-sub", st as usize))
                .px_2p5()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .text_xs()
                .when(active, |el| {
                    el.bg(p.elevated)
                        .border_1()
                        .border_color(p.border_strong)
                        .text_color(p.text)
                        .font_weight(FontWeight::SEMIBOLD)
                })
                .when(!active, |el| {
                    el.text_color(p.text_muted)
                        .hover(|h| h.text_color(p.text_secondary))
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.server_sub_tab = st;
                    cx.notify();
                }))
                .child(label)
        };

        let metric_kv = |label: &'static str, val: String, color: Hsla| {
            div()
                .flex_1()
                .p_3()
                .rounded_md()
                .bg(p.surface_alt)
                .border_1()
                .border_color(p.border_subtle)
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_xs().text_color(p.text_muted).child(label))
                .child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(color)
                        .child(val),
                )
        };

        let body: AnyElement = match self.server_sub_tab {
            ServerSubTab::Overview => {
                let need_inspect = report.is_none();
                let need_deploy_frps = report.as_ref().is_some_and(|r| !r.frps_installed);
                let need_start_frps = report
                    .as_ref()
                    .is_some_and(|r| r.frps_installed && !r.frps_running);
                let need_caddy = report
                    .as_ref()
                    .is_some_and(|r| r.frps_running && r.gateway_mode == GatewayMode::None);
                let need_sync = c.gateway_mode == GatewayMode::ManagedCaddy && pending_cnt > 0;

                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .when_some(last_err, |el, err| {
                        el.child(
                            div()
                                .p_3()
                                .rounded_md()
                                .bg(p.rose.opacity(0.12))
                                .border_1()
                                .border_color(p.rose.opacity(0.35))
                                .text_xs()
                                .text_color(p.rose)
                                .child(format!("最近一次 SSH 体检失败：{}", err)),
                        )
                    })
                    // 智能下一步引导卡片（连接后根据真实状态动态呈现）
                    .when(need_inspect, |el| {
                        let cid = cid_inspect.clone();
                        el.child(
                            div()
                                .p_3p5()
                                .rounded_lg()
                                .bg(p.surface_alt)
                                .border_1()
                                .border_color(p.cyan.opacity(0.35))
                                .flex()
                                .items_center()
                                .justify_between()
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
                                                .child("尚未体检该服务器"),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(p.text_secondary)
                                                .child("点击右侧按钮自动检测 OS、frps 状态、读取 frps.toml 并识别 80/443 网关"),
                                        ),
                                )
                                .child(self.accent_btn("ws-inspect-now", "立即体检").on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.inspect_gateway_for_conn(&cid, cx);
                                    }),
                                )),
                        )
                    })
                    .when(need_deploy_frps, |el| {
                        let cid = cid_boot.clone();
                        el.child(
                            div()
                                .p_3p5()
                                .rounded_lg()
                                .bg(p.amber.opacity(0.10))
                                .border_1()
                                .border_color(p.amber.opacity(0.35))
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_0p5()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(p.amber)
                                                .child("检测到服务器尚未安装 frps"),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(p.text_secondary)
                                                .child("将自动下载 frps v0.61.0、生成强随机 Token 并注册 systemd 服务"),
                                        ),
                                )
                                .child(self.accent_btn("ws-boot-frps", "一键部署 frps").on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.bootstrap_frps_for_conn(&cid, cx);
                                    }),
                                )),
                        )
                    })
                    .when(need_start_frps, |el| {
                        let cid = cid_restart.clone();
                        el.child(
                            div()
                                .p_3p5()
                                .rounded_lg()
                                .bg(p.amber.opacity(0.10))
                                .border_1()
                                .border_color(p.amber.opacity(0.35))
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(p.text)
                                        .child("frps 已安装但未运行，点击立即启动"),
                                )
                                .child(self.accent_btn("ws-start-frps", "启动 frps").on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.restart_frps_for_conn(&cid, cx);
                                    }),
                                )),
                        )
                    })
                    .when(need_caddy, |el| {
                        let cid = cid_inst_caddy.clone();
                        el.child(
                            div()
                                .p_3p5()
                                .rounded_lg()
                                .bg(p.surface_alt)
                                .border_1()
                                .border_color(p.cyan.opacity(0.35))
                                .flex()
                                .items_center()
                                .justify_between()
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
                                                .child("80/443 端口空闲 · 推荐启用 Caddy 自动 HTTPS"),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(p.text_secondary)
                                                .child("自动申请并续期 Let's Encrypt 证书，所有 HTTP/HTTPS 代理免端口直连"),
                                        ),
                                )
                                .child(self.accent_btn("ws-inst-caddy", "启用 Caddy 自动 HTTPS").on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.install_caddy_for_conn(&cid, cx);
                                    }),
                                )),
                        )
                    })
                    .when(need_sync, |el| {
                        let cid = cid_sync.clone();
                        el.child(
                            div()
                                .p_3p5()
                                .rounded_lg()
                                .bg(p.amber.opacity(0.10))
                                .border_1()
                                .border_color(p.amber.opacity(0.35))
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(p.amber)
                                        .child(format!("有 {} 条域名代理尚未同步到 Caddy", pending_cnt)),
                                )
                                .child(self.accent_btn("ws-sync-caddy", "立即同步 Caddy").on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.sync_caddy_for_conn(&cid, cx);
                                    }),
                                )),
                        )
                    })
                    // Argus 图 2 下半部风格：清晰的 3 列指标网格
                    .child(
                        div()
                            .flex()
                            .gap_2p5()
                            .child(metric_kv(
                                "SSH 延迟",
                                report
                                    .as_ref()
                                    .map(|r| format!("{} ms", r.ssh_latency_ms))
                                    .unwrap_or_else(|| "待体检".into()),
                                if report.is_some() { p.emerald } else { p.text_muted },
                            ))
                            .child(metric_kv(
                                "frps 服务端",
                                report
                                    .as_ref()
                                    .map(|r| {
                                        if !r.frps_installed {
                                            "未安装".into()
                                        } else if r.frps_running {
                                            format!("运行中 {}", r.frps_version)
                                        } else {
                                            "已停止".into()
                                        }
                                    })
                                    .unwrap_or_else(|| format!("端口 :{}", c.frp_port)),
                                if report.as_ref().is_some_and(|r| r.frps_running) {
                                    p.emerald
                                } else {
                                    p.text
                                },
                            ))
                            .child(metric_kv(
                                "80/443 网关模式",
                                c.gateway_mode.label().into(),
                                match c.gateway_mode {
                                    GatewayMode::ManagedCaddy => p.emerald,
                                    GatewayMode::ExternalGateway => p.cyan,
                                    GatewayMode::None => p.text_muted,
                                },
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2p5()
                            .child(metric_kv(
                                "FRP 端口 / vhostHTTP",
                                format!(":{} / :{}", c.frp_port, c.vhost_http_port),
                                p.text,
                            ))
                            .child(
                                div()
                                    .id("ws-kpi-proxies")
                                    .flex_1()
                                    .p_3()
                                    .rounded_md()
                                    .bg(p.surface_alt)
                                    .border_1()
                                    .border_color(p.border_subtle)
                                    .cursor_pointer()
                                    .hover(|h| h.bg(p.hover.opacity(0.75)).border_color(p.cyan.opacity(0.45)))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.data.active_conn_filter = Some(cid_goto_proxies_kpi.clone());
                                        this.tab = NavTab::Proxies;
                                        cx.notify();
                                    }))
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .child(div().text_xs().text_color(p.text_muted).child("挂载代理数"))
                                            .child(div().text_xs().text_color(p.cyan).child("管理 →")),
                                    )
                                    .child(
                                        div()
                                            .text_base()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(p.cyan)
                                            .child(format!("{} 条", proxy_cnt)),
                                    ),
                            )
                            .child(metric_kv(
                                "已同步 Caddy 域名",
                                format!("{} 个", c.caddy_synced_domains.len()),
                                p.violet,
                            )),
                    )
                    // 本节点代理快捷入口卡片（支持直接为当前服务器新增代理或跳转查看）
                    .child(
                        div()
                            .p_3()
                            .rounded_lg()
                            .bg(p.surface_alt)
                            .border_1()
                            .border_color(p.border_subtle)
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
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(p.text)
                                            .child(format!("本节点代理映射（{}）", proxy_cnt)),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .when(proxy_cnt > 0, |row| {
                                                let cid = cid_goto_proxies_card.clone();
                                                row.child(self.ghost_btn("ws-view-proxies", "查看全部 →").on_click(
                                                    cx.listener(move |this, _, _, cx| {
                                                        this.data.active_conn_filter = Some(cid.clone());
                                                        this.tab = NavTab::Proxies;
                                                        cx.notify();
                                                    }),
                                                ))
                                            })
                                            .child(
                                                self.accent_btn("ws-card-add-proxy", "+ 为此节点添加代理")
                                                    .on_click(cx.listener(move |this, _, window, cx| {
                                                        this.open_add_proxy_for_conn(
                                                            &cid_add_proxy_card,
                                                            window,
                                                            cx,
                                                        );
                                                    })),
                                            ),
                                    ),
                            )
                            .when(node_proxies.is_empty(), |box_el| {
                                box_el.child(
                                    div()
                                        .text_xs()
                                        .text_color(p.text_muted)
                                        .child("当前节点还没有代理映射，点击右上角「+ 为此节点添加代理」即可直接配置域名或端口穿透。"),
                                )
                            })
                            .when(!node_proxies.is_empty(), |box_el| {
                                box_el.child(div().flex().flex_col().gap_1().children(
                                    node_proxies.into_iter().take(4).map(|(orig_idx, item)| {
                                        let dot = match item.health {
                                            HealthStatus::Healthy { .. } => p.emerald,
                                            HealthStatus::Warning(_) => p.amber,
                                            HealthStatus::Unhealthy(_) => p.rose,
                                            HealthStatus::Unchecked => p.text_muted,
                                        };
                                        let cid_item = item.connection_id.clone();
                                        div()
                                            .id(("ws-np-row", orig_idx))
                                            .px_2p5()
                                            .py_1p5()
                                            .rounded_md()
                                            .bg(p.surface)
                                            .border_1()
                                            .border_color(p.border_subtle)
                                            .cursor_pointer()
                                            .hover(|h| h.bg(p.hover.opacity(0.6)))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.data.active_conn_filter = Some(cid_item.clone());
                                                this.selected_proxy_idx = Some(orig_idx);
                                                this.show_inspector = true;
                                                this.tab = NavTab::Proxies;
                                                cx.notify();
                                            }))
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap_2()
                                            .text_xs()
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap_2()
                                                    .child(div().size(px(6.0)).rounded_full().bg(dot))
                                                    .child(
                                                        div()
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(p.text)
                                                            .child(item.name),
                                                    )
                                                    .child(
                                                        div()
                                                            .px_1p5()
                                                            .py_0p5()
                                                            .rounded_sm()
                                                            .bg(p.surface_alt)
                                                            .text_color(p.text_muted)
                                                            .child(item.proxy_type.badge_text()),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .text_color(p.cyan)
                                                    .child(item.public_address),
                                            )
                                    }),
                                ))
                            }),
                    )
                    .when(!c.caddy_synced_domains.is_empty(), |el| {
                        el.child(
                            div()
                                .p_2p5()
                                .rounded_lg()
                                .bg(p.surface_alt)
                                .border_1()
                                .border_color(p.border_subtle)
                                .flex()
                                .items_center()
                                .flex_wrap()
                                .gap_1p5()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(p.text_muted)
                                        .child("已托管 HTTPS 域名："),
                                )
                                .children(c.caddy_synced_domains.iter().map(|d| {
                                    div()
                                        .px_2()
                                        .py_0p5()
                                        .rounded_sm()
                                        .bg(p.emerald.opacity(0.14))
                                        .text_xs()
                                        .text_color(p.emerald)
                                        .child(d.clone())
                                })),
                        )
                    })
                    // 底部清爽运维操作条
                    .child(
                        div()
                            .pt_2()
                            .border_t_1()
                            .border_color(p.border_subtle)
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(self.subtle_btn("ws-reload", "热重载隧道").on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.data.reload_tunnel(&cid_reload);
                                    cx.notify();
                                }),
                            ))
                            .child(self.subtle_btn("ws-restart-frps", "重启 frps").on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.restart_frps_for_conn(&cid_restart, cx);
                                }),
                            ))
                            .child(self.subtle_btn("ws-log-frps", "frps 日志").on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.data.selected_log_conn = Some(cid_log_frps.clone());
                                    this.tab = NavTab::Logs;
                                    this.log_source = LogSource::RemoteFrps;
                                    this.load_remote_logs_async("frps", cx);
                                }),
                            ))
                            .child(self.subtle_btn("ws-log-caddy", "Caddy 日志").on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.data.selected_log_conn = Some(cid_log_caddy.clone());
                                    this.tab = NavTab::Logs;
                                    this.log_source = LogSource::RemoteCaddy;
                                    this.load_remote_logs_async("caddy", cx);
                                }),
                            ))
                            .child(self.subtle_btn("ws-ssh-term", "系统终端 SSH").on_click(
                                cx.listener(move |this, _, _, cx| {
                                    if let Err(e) =
                                        open_system_ssh_terminal(&host, ssh_port, &ssh_user)
                                    {
                                        this.data
                                            .set_banner(false, format!("唤起系统终端失败: {}", e));
                                        cx.notify();
                                    }
                                }),
                            ))
                            .child(self.danger_btn("ws-del", "删除节点").on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.data.delete_connection(&cid_del);
                                    this.selected_server_idx = None;
                                    cx.notify();
                                },
                            ))),
                    )
                    .into_any_element()
            }
            ServerSubTab::Gateway => {
                let snippet =
                    render_external_gateway_snippet("nginx", "your-domain.com", vhost_port);
                let snippet_copy = snippet.clone();
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .p_3p5()
                            .rounded_lg()
                            .bg(p.surface_alt)
                            .border_1()
                            .border_color(p.border_subtle)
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
                                            .child(format!("当前网关模式：{}", c.gateway_mode.label())),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(p.text_secondary)
                                            .child(match c.gateway_mode {
                                                GatewayMode::ManagedCaddy => format!(
                                                    "已同步域名：{}",
                                                    if c.caddy_synced_domains.is_empty() {
                                                        "暂无".into()
                                                    } else {
                                                        c.caddy_synced_domains.join("、")
                                                    }
                                                ),
                                                GatewayMode::ExternalGateway => format!(
                                                    "检测到 443 已被其它网关占用，保持零侵入共存（frps 上游 127.0.0.1:{}）",
                                                    vhost_port
                                                ),
                                                GatewayMode::None => {
                                                    "80/443 空闲，可一键安装 Caddy 自动 HTTPS 或直接走独立端口".into()
                                                }
                                            }),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap_1p5()
                                    .when(c.gateway_mode != GatewayMode::ExternalGateway, |row| {
                                        let cid = cid_inst_caddy.clone();
                                        row.child(self.subtle_btn("gw-inst", "安装/修复 Caddy").on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.install_caddy_for_conn(&cid, cx);
                                            }),
                                        ))
                                    })
                                    .when(c.gateway_mode == GatewayMode::ManagedCaddy, |row| {
                                        let cid = cid_sync.clone();
                                        row.child(self.accent_btn("gw-sync", "同步全部域名").on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.sync_caddy_for_conn(&cid, cx);
                                            }),
                                        ))
                                    })
                                    .when(c.gateway_mode == GatewayMode::ExternalGateway, |row| {
                                        row.child(self.accent_btn("gw-copy", "复制 Nginx 反代片段").on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    snippet_copy.clone(),
                                                ));
                                                this.data.set_banner(true, "已复制 Nginx 反代片段");
                                                cx.notify();
                                            }),
                                        ))
                                    }),
                            ),
                    )
                    .when(c.gateway_mode == GatewayMode::ExternalGateway, |el| {
                        el.child(
                            div()
                                .p_3()
                                .rounded_md()
                                .bg(p.canvas)
                                .border_1()
                                .border_color(p.border_subtle)
                                .flex()
                                .flex_col()
                                .gap_0p5()
                                .children(snippet.lines().map(|line| {
                                    div()
                                        .text_xs()
                                        .text_color(p.text_secondary)
                                        .child(line.to_string())
                                })),
                        )
                    })
                    .into_any_element()
            }
            ServerSubTab::FrpsToml => {
                let toml_text = report
                    .as_ref()
                    .map(|r| r.remote_frps_toml.clone())
                    .unwrap_or_default();
                let copy_toml = toml_text.clone();
                div()
                    .flex_1()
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
                                    .text_xs()
                                    .text_color(p.text_muted)
                                    .child("远端 /etc/frp/frps.toml（只读快照，点击「重新体检」刷新）"),
                            )
                            .when(!toml_text.is_empty(), |row| {
                                row.child(self.subtle_btn("toml-copy", "复制配置").on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            copy_toml.clone(),
                                        ));
                                        this.data.set_banner(true, "已复制 frps.toml");
                                        cx.notify();
                                    }),
                                ))
                            }),
                    )
                    .child(
                        div()
                            .id("ws-toml-scroll")
                            .flex_1()
                            .overflow_y_scroll()
                            .p_3()
                            .rounded_md()
                            .bg(p.canvas)
                            .border_1()
                            .border_color(p.border_subtle)
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .when(toml_text.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_xs()
                                        .text_color(p.text_muted)
                                        .child("尚未拉取到 /etc/frp/frps.toml，请点击右上角「重新体检」"),
                                )
                            })
                            .children(toml_text.lines().map(|l| {
                                div()
                                    .text_xs()
                                    .text_color(p.text_secondary)
                                    .child(l.to_string())
                            })),
                    )
                    .into_any_element()
            }
        };

        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .rounded_lg()
            .bg(p.surface)
            .border_1()
            .border_color(p.border)
            .p_5()
            .overflow_hidden()
            .flex()
            .flex_col()
            .gap_4()
            // 顶部大标题 + 胶囊子标签 + 启停/体检/编辑
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .text_xl()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(p.text)
                                    .child(c.name.clone()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(sub_tab_pill(ServerSubTab::Overview, "概览"))
                                    .child(sub_tab_pill(ServerSubTab::Gateway, "网关配置"))
                                    .child(sub_tab_pill(ServerSubTab::FrpsToml, "frps.toml")),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(self.accent_btn("ws-hdr-add-proxy", "+ 添加代理").on_click(
                                cx.listener(move |this, _, window, cx| {
                                    this.open_add_proxy_for_conn(&cid_add_proxy_hdr, window, cx);
                                }),
                            ))
                            .child({
                                let btn = if c.tunnel_running {
                                    self.subtle_btn("ws-tun-toggle", "停止隧道")
                                } else {
                                    self.accent_btn("ws-tun-toggle", "启动隧道")
                                };
                                btn.on_click(cx.listener(move |this, _, _, cx| {
                                    this.data.toggle_tunnel(&cid_toggle);
                                    cx.notify();
                                }))
                            })
                            .child(self.subtle_btn("ws-recheck", "重新体检").on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.inspect_gateway_for_conn(&cid_inspect, cx);
                                }),
                            ))
                            .child(self.ghost_btn("ws-edit", "编辑").on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.open_server_modal(Some(conn_clone.clone()), window, cx);
                                },
                            ))),
                    ),
            )
            // OS 副标题
            .child(
                div()
                    .text_xs()
                    .text_color(p.text_muted)
                    .child(format!(
                        "{}:{} (SSH {}) · {}",
                        c.host,
                        c.ssh_port,
                        c.ssh_user,
                        report
                            .as_ref()
                            .map(|r| r.os_info.as_str())
                            .unwrap_or("尚未体检")
                    )),
            )
            .child(div().flex_1().min_h_0().flex().flex_col().child(body))
    }

    // ---------------- 服务发现页（全宽） ----------------

    fn render_discovery_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let query = self.search_input.read(cx).value().trim().to_lowercase();
        let mapped_ports: std::collections::HashSet<u16> =
            self.data.proxies.iter().map(|x| x.local_port).collect();

        let classify_port = |port: u16, proc_name: &str| -> (&'static str, Hsla, bool) {
            let lower = proc_name.to_ascii_lowercase();
            if mapped_ports.contains(&port) {
                return ("已穿透", p.emerald, true);
            }
            if matches!(
                port,
                80 | 443 | 3000 | 3001 | 4000 | 5000 | 5173 | 5174 | 7860 | 8000 | 8080 | 8081
                    | 8096 | 8188 | 8443 | 8888 | 9000 | 9090 | 11434 | 26296 | 44881
            ) || lower.contains("node")
                || lower.contains("python")
                || lower.contains("jellyfin")
                || lower.contains("nginx")
                || lower.contains("caddy")
                || lower.contains("docker")
                || lower.contains("wsl")
                || lower.contains("java")
                || lower.contains("go")
                || lower.contains("ollama")
            {
                return ("Web / 应用", p.cyan, true);
            }
            if matches!(port, 3306 | 5432 | 6379 | 27017 | 1433) {
                return ("数据库", p.violet, true);
            }
            if matches!(port, 22 | 3389 | 5900) {
                return ("远程访问", p.amber, true);
            }
            if port < 49152 && !lower.contains("svchost") && !lower.contains("system") {
                return ("本地服务", p.text_secondary, true);
            }
            ("系统端口", p.text_muted, false)
        };

        let total_all = self.data.listeners.len();
        let total_common = self
            .data
            .listeners
            .iter()
            .filter(|l| classify_port(l.port, &l.process_name).2)
            .count();
        let total_mapped = self
            .data
            .listeners
            .iter()
            .filter(|l| mapped_ports.contains(&l.port))
            .count();

        let list: Vec<_> = self
            .data
            .listeners
            .iter()
            .filter(|l| {
                let (_, _, is_common) = classify_port(l.port, &l.process_name);
                match self.discovery_filter {
                    DiscoveryFilter::Common => is_common,
                    DiscoveryFilter::All => true,
                    DiscoveryFilter::Mapped => mapped_ports.contains(&l.port),
                }
            })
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
            .px_4()
            .py_3()
            .child(
                div()
                    .size_full()
                    .rounded_lg()
                    .bg(p.surface)
                    .border_1()
                    .border_color(p.border)
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .px_4()
                            .py_2p5()
                            .border_b_1()
                            .border_color(p.border_subtle)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(p.text)
                                            .child(format!("本机监听端口（显示 {} / {}）", list.len(), total_all)),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .children(DiscoveryFilter::ALL.into_iter().map(|f| {
                                                let active = self.discovery_filter == f;
                                                let cnt = match f {
                                                    DiscoveryFilter::Common => total_common,
                                                    DiscoveryFilter::All => total_all,
                                                    DiscoveryFilter::Mapped => total_mapped,
                                                };
                                                let label = format!("{} ({})", f.title(), cnt);
                                                let btn = if active {
                                                    self.accent_btn(("disc-f", f as usize), label)
                                                } else {
                                                    self.ghost_btn(("disc-f", f as usize), label)
                                                };
                                                btn.on_click(cx.listener(move |this, _, _, cx| {
                                                    this.discovery_filter = f;
                                                    cx.notify();
                                                }))
                                            })),
                                    ),
                            )
                            .child(self.subtle_btn("disc-refresh", "重新扫描").on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.trigger_scan_listeners_async(cx);
                                }),
                            )),
                    )
                    .child(
                        div()
                            .px_4()
                            .py_1p5()
                            .bg(p.surface_alt)
                            .border_b_1()
                            .border_color(p.border_subtle)
                            .flex()
                            .text_xs()
                            .text_color(p.text_muted)
                            .child(div().w(px(90.0)).child("端口"))
                            .child(div().w(px(108.0)).child("分类"))
                            .child(div().w(px(140.0)).child("监听地址"))
                            .child(div().w(px(80.0)).child("PID"))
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
                            .when(list.is_empty(), |el| {
                                el.items_center().justify_center().child(
                                    div()
                                        .text_xs()
                                        .text_color(p.text_muted)
                                        .child("当前筛选下没有监听端口，可切换到「全部端口」或点击「重新扫描」"),
                                )
                            })
                            .children(list.into_iter().enumerate().map(|(idx, l)| {
                                let port = l.port;
                                let (cat_label, cat_color, _) = classify_port(l.port, &l.process_name);
                                let is_mapped = mapped_ports.contains(&port);
                                let pname = l
                                    .process_name
                                    .trim_end_matches(".exe")
                                    .to_ascii_lowercase();
                                div()
                                    .h(px(38.0))
                                    .flex_shrink_0()
                                    .px_4()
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
                                        div().w(px(108.0)).child(
                                            div()
                                                .px_1p5()
                                                .py_0p5()
                                                .rounded_sm()
                                                .bg(cat_color.opacity(0.14))
                                                .text_color(cat_color)
                                                .child(cat_label),
                                        ),
                                    )
                                    .child(
                                        div()
                                            .w(px(140.0))
                                            .text_color(p.text_secondary)
                                            .child(l.bind_addr.clone()),
                                    )
                                    .child(
                                        div()
                                            .w(px(80.0))
                                            .text_color(p.text_muted)
                                            .child(l.pid.to_string()),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .text_color(p.text)
                                            .child(l.process_name.clone()),
                                    )
                                    .child(
                                        div().w(px(110.0)).flex().justify_end().child({
                                            let btn = if is_mapped {
                                                self.subtle_btn(("pub-port", idx), "再建一条")
                                            } else {
                                                self.accent_btn(("pub-port", idx), "一键发布")
                                            };
                                            btn.on_click(cx.listener(move |this, _, window, cx| {
                                                this.open_new_proxy_modal(
                                                    &pname,
                                                    Some(port),
                                                    window,
                                                    cx,
                                                );
                                            }))
                                        }),
                                    )
                            })),
                    ),
            )
    }

    // ---------------- 日志页（全宽） ----------------

    fn render_logs_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let lines: &[String] = match self.log_source {
            LogSource::App => &self.data.logs,
            LogSource::Frpc => &self.data.frpc_logs,
            LogSource::RemoteFrps | LogSource::RemoteCaddy => &self.remote_logs,
        };

        let src_btn = |src: LogSource, label: &'static str| {
            let active = self.log_source == src;
            if active {
                self.subtle_btn(("log-src", src as usize), label)
            } else {
                self.ghost_btn(("log-src", src as usize), label)
            }
        };

        div()
            .flex_1()
            .h_full()
            .px_4()
            .py_3()
            .child(
                div()
                    .size_full()
                    .rounded_lg()
                    .bg(p.surface)
                    .border_1()
                    .border_color(p.border)
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .px_4()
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
                                    .gap_1p5()
                                    .child(src_btn(LogSource::App, "应用日志").on_click(
                                        cx.listener(|this, _, _, cx| {
                                            this.log_source = LogSource::App;
                                            cx.notify();
                                        }),
                                    ))
                                    .child(src_btn(LogSource::Frpc, "本地 frpc.log").on_click(
                                        cx.listener(|this, _, _, cx| {
                                            this.log_source = LogSource::Frpc;
                                            this.data.refresh_frpc_logs();
                                            cx.notify();
                                        }),
                                    ))
                                    .child(src_btn(LogSource::RemoteFrps, "远端 frps").on_click(
                                        cx.listener(|this, _, _, cx| {
                                            this.log_source = LogSource::RemoteFrps;
                                            this.load_remote_logs_async("frps", cx);
                                        }),
                                    ))
                                    .child(
                                        src_btn(LogSource::RemoteCaddy, "远端 Caddy").on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.log_source = LogSource::RemoteCaddy;
                                                this.load_remote_logs_async("caddy", cx);
                                            }),
                                        ),
                                    ),
                            )
                            .child(self.subtle_btn("log-refresh", "刷新").on_click(cx.listener(
                                |this, _, _, cx| {
                                    match this.log_source {
                                        LogSource::Frpc => this.data.refresh_frpc_logs(),
                                        LogSource::RemoteFrps => {
                                            this.load_remote_logs_async("frps", cx)
                                        }
                                        LogSource::RemoteCaddy => {
                                            this.load_remote_logs_async("caddy", cx)
                                        }
                                        LogSource::App => {}
                                    }
                                    cx.notify();
                                },
                            ))),
                    )
                    .child(
                        div()
                            .id("logs-scroll")
                            .flex_1()
                            .overflow_y_scroll()
                            .p_4()
                            .bg(p.canvas.opacity(0.6))
                            .flex()
                            .flex_col()
                            .gap_1()
                            .when(lines.is_empty(), |el| {
                                el.child(
                                    div().text_xs().text_color(p.text_muted).child("暂无日志输出"),
                                )
                            })
                            .children(lines.iter().map(|line| {
                                div()
                                    .text_xs()
                                    .text_color(p.text_secondary)
                                    .child(line.clone())
                            })),
                    ),
            )
    }

    // ---------------- 设置页（Argus 两栏 Master-Detail 专业设置面板） ----------------

    fn render_settings_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let data_path = data_dir();
        let data_path_str = data_path.display().to_string();
        let frpc_path_str = if self.data.settings.frpc_path.is_empty() {
            "未检测到 frpc.exe".to_string()
        } else {
            self.data.settings.frpc_path.clone()
        };
        let frpc_dir = PathBuf::from(&self.data.settings.frpc_path)
            .parent()
            .map(|d| d.to_path_buf());
        let dl_url = self
            .data
            .update_info
            .as_ref()
            .map(|u| u.download_url.clone());
        let cur_secs = self.data.settings.poll_interval_secs;

        let bento_card = |accent: Hsla, title: &'static str, subtitle: &'static str, body: AnyElement| {
            div()
                .flex_1()
                .min_w_0()
                .rounded_lg()
                .bg(p.surface)
                .border_1()
                .border_color(p.border)
                .p_4()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .pb_2()
                        .border_b_1()
                        .border_color(p.border_subtle)
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(div().size(px(7.0)).rounded_full().bg(accent))
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(p.text)
                                        .child(title),
                                ),
                        )
                        .child(div().text_xs().text_color(p.text_muted).child(subtitle)),
                )
                .child(body)
        };

        let row_item = |title: &'static str, desc: String, right: AnyElement| {
            div()
                .py_2()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.text)
                                .child(title),
                        )
                        .child(div().text_xs().text_color(p.text_muted).child(desc)),
                )
                .child(div().flex_shrink_0().child(right))
        };

        // 1. 外观与系统卡片
        let card_general = bento_card(
            p.cyan,
            "外观与系统",
            "主题 · 自启 · 托盘",
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(row_item(
                    "界面主题",
                    "Argus 深炭黑护眼配色 / 极简浅色".into(),
                    div()
                        .flex()
                        .gap_1()
                        .child({
                            let b = if self.dark_mode {
                                self.accent_btn("set-dark", "深色")
                            } else {
                                self.subtle_btn("set-dark", "深色")
                            };
                            b.on_click(cx.listener(|this, _, window, cx| {
                                this.set_dark_mode(true, window, cx);
                            }))
                        })
                        .child({
                            let b = if !self.dark_mode {
                                self.accent_btn("set-light", "浅色")
                            } else {
                                self.subtle_btn("set-light", "浅色")
                            };
                            b.on_click(cx.listener(|this, _, window, cx| {
                                this.set_dark_mode(false, window, cx);
                            }))
                        })
                        .into_any_element(),
                ))
                .child(row_item(
                    "Windows 开机自启",
                    "写入 HKCU\\...\\Run，无需管理员权限".into(),
                    self.toggle_switch("sw-autostart", self.launch_at_login)
                        .on_click(cx.listener(|this, _, _, cx| {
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
                        .into_any_element(),
                ))
                .child(row_item(
                    "关闭窗口最小化到托盘",
                    "点 X 后隐藏至系统托盘继续后台穿透，右键托盘彻底退出".into(),
                    div()
                        .px_2()
                        .py_0p5()
                        .rounded_sm()
                        .bg(p.emerald.opacity(0.14))
                        .text_xs()
                        .text_color(p.emerald)
                        .child("已启用")
                        .into_any_element(),
                ))
                .into_any_element(),
        );

        // 2. 隧道与健康探测卡片
        let card_tunnel = bento_card(
            p.violet,
            "隧道与健康探测",
            "热重载 · 自动重连 · 频率",
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(row_item(
                    "保存代理自动热重载",
                    "通过 frpc Admin API 无缝生效，未启动节点自动拉起".into(),
                    self.toggle_switch("sw-autoreload", self.data.settings.auto_reload)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.data.settings.auto_reload = !this.data.settings.auto_reload;
                            let _ = save_settings(&this.data.settings);
                            cx.notify();
                        }))
                        .into_any_element(),
                ))
                .child(row_item(
                    "启动自动拉起 & 断线重连",
                    "应用启动自动连上已启用节点，异常退出自动重连".into(),
                    self.toggle_switch("sw-autoreconn", self.data.settings.auto_reconnect)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.data.settings.auto_reconnect =
                                !this.data.settings.auto_reconnect;
                            let _ = save_settings(&this.data.settings);
                            cx.notify();
                        }))
                        .into_any_element(),
                ))
                .child(row_item(
                    "三层探测间隔",
                    "后台全异步探测本地端口、隧道与公网 DNS/TLS".into(),
                    div()
                        .flex()
                        .gap_1()
                        .children([3u64, 5, 10, 30].into_iter().map(|sec| {
                            let active = cur_secs == sec;
                            let b = if active {
                                self.accent_btn(("poll-sec", sec as usize), format!("{}s", sec))
                            } else {
                                self.subtle_btn(("poll-sec", sec as usize), format!("{}s", sec))
                            };
                            b.on_click(cx.listener(move |this, _, _, cx| {
                                this.data.settings.poll_interval_secs = sec;
                                let _ = save_settings(&this.data.settings);
                                this.data
                                    .set_banner(true, format!("后台探测间隔已调整为 {} 秒", sec));
                                cx.notify();
                            }))
                        }))
                        .into_any_element(),
                ))
                .into_any_element(),
        );

        // 3. 运行环境与路径卡片
        let card_paths = bento_card(
            p.emerald,
            "运行环境与数据路径",
            "独立配置 · DPAPI 加密",
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .p_2p5()
                        .rounded_md()
                        .bg(p.surface_alt)
                        .border_1()
                        .border_color(p.border_subtle)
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
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(p.text)
                                        .child("frpc 可执行文件"),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .gap_1()
                                        .when_some(frpc_dir, |row, dir| {
                                            row.child(self.subtle_btn("open-frpc-dir", "打开目录").on_click(
                                                cx.listener(move |this, _, _, cx| {
                                                    if let Err(e) = open_dir_in_explorer(&dir) {
                                                        this.data.set_banner(false, format!("打开失败: {}", e));
                                                        cx.notify();
                                                    }
                                                }),
                                            ))
                                        })
                                        .child(self.accent_btn("rediscover-frpc", "自动探测").on_click(
                                            cx.listener(|this, _, _, cx| {
                                                if let Some(found) = discover_frpc_binary() {
                                                    this.data.settings.frpc_path = found.clone();
                                                    let _ = save_settings(&this.data.settings);
                                                    this.data.set_banner(true, format!("已发现 frpc: {}", found));
                                                } else {
                                                    this.data.set_banner(
                                                        false,
                                                        "未找到 frpc.exe，请放入 resources/frpc/ 目录",
                                                    );
                                                }
                                                cx.notify();
                                            }),
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.text_muted)
                                .overflow_hidden()
                                .child(frpc_path_str),
                        ),
                )
                .child(
                    div()
                        .p_2p5()
                        .rounded_md()
                        .bg(p.surface_alt)
                        .border_1()
                        .border_color(p.border_subtle)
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
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(p.text)
                                        .child("v2 独立数据目录"),
                                )
                                .child(self.subtle_btn("open-data-dir", "打开目录").on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        if let Err(e) = open_dir_in_explorer(&data_path) {
                                            this.data.set_banner(false, format!("打开失败: {}", e));
                                            cx.notify();
                                        }
                                    }),
                                )),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.text_muted)
                                .overflow_hidden()
                                .child(data_path_str),
                        ),
                )
                .into_any_element(),
        );

        // 4. 关于与版本更新卡片
        let card_about = bento_card(
            p.amber,
            "关于与版本更新",
            "雨云镜像 + GitHub Releases",
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .child(
                                    div()
                                        .size(px(40.0))
                                        .rounded_lg()
                                        .bg(rgb(0x0d6efd))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_base()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(rgb(0xffffff))
                                        .child(">_"),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_0p5()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(p.text)
                                                .child(format!(
                                                    "FRP Console v{}",
                                                    env!("CARGO_PKG_VERSION")
                                                )),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(p.text_muted)
                                                .child("Rust · GPUI DirectX 11 · 原生托盘 · Job Object"),
                                        ),
                                ),
                        )
                        .child(self.subtle_btn("open-gh", "GitHub").on_click(cx.listener(
                            |this, _, _, cx| {
                                if let Err(e) =
                                    open_url_in_browser("https://github.com/THEysh/FRP-Console")
                                {
                                    this.data.set_banner(false, format!("打开失败: {}", e));
                                    cx.notify();
                                }
                            },
                        ))),
                )
                .child(
                    div()
                        .p_2p5()
                        .rounded_md()
                        .bg(p.surface_alt)
                        .border_1()
                        .border_color(p.border_subtle)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_xs()
                                .text_color(p.text_secondary)
                                .child(if let Some(ref info) = self.data.update_info {
                                    format!(
                                        "发现新版本 v{}（来源：{}）",
                                        info.latest_version, info.source
                                    )
                                } else if !self.data.update_checked_msg.is_empty() {
                                    self.data.update_checked_msg.clone()
                                } else {
                                    "优先通过雨云国内镜像检测，失败自动降级 GitHub Releases".into()
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .gap_1p5()
                                .when_some(dl_url, |row, url| {
                                    row.child(self.subtle_btn("open-dl", "前往下载").on_click(
                                        cx.listener(move |this, _, _, cx| {
                                            if let Err(e) = open_url_in_browser(&url) {
                                                this.data
                                                    .set_banner(false, format!("打开失败: {}", e));
                                                cx.notify();
                                            }
                                        }),
                                    ))
                                })
                                .child(self.accent_btn("check-update", "检查更新").on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.check_update_async(cx);
                                    }),
                                )),
                        ),
                )
                .into_any_element(),
        );

        // 2×2 Bento 卡片网格：一屏完整呈现，告别大面积留白与过度分页
        div()
            .id("settings-bento-scroll")
            .flex_1()
            .h_full()
            .overflow_y_scroll()
            .px_4()
            .py_3()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .w_full()
                    .flex()
                    .gap_3()
                    .child(card_general)
                    .child(card_tunnel),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .gap_3()
                    .child(card_paths)
                    .child(card_about),
            )
    }

    // ---------------- 弹窗（精简添加服务器 + 代理编辑器） ----------------

    fn render_modal(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.palette();
        match &self.modal {
            ActiveModal::None => None,
            ActiveModal::ProxyEditor => {
                let is_domain = matches!(self.proxy_type, ProxyType::Http | ProxyType::Https);
                let target_conn = self
                    .data
                    .settings
                    .connections
                    .iter()
                    .find(|c| c.id == self.proxy_conn_id)
                    .or_else(|| self.data.settings.connections.first());
                let target_host = target_conn
                    .map(|c| c.host.clone())
                    .unwrap_or_else(|| "服务器IP".into());
                let is_managed_caddy =
                    target_conn.is_some_and(|c| c.gateway_mode == GatewayMode::ManagedCaddy);
                let is_gateway_https = target_conn.is_some_and(|c| {
                    matches!(
                        c.gateway_mode,
                        GatewayMode::ManagedCaddy | GatewayMode::ExternalGateway
                    )
                });
                let vhost_http_port = target_conn.map(|c| c.vhost_http_port).unwrap_or(8080);

                let cur_name = self.p_name.read(cx).value().trim().to_string();
                let cur_ip = {
                    let s = self.p_local_ip.read(cx).value().trim().to_string();
                    if s.is_empty() { "127.0.0.1".into() } else { s }
                };
                let cur_lport = self.p_local_port.read(cx).value().trim().to_string();
                let cur_target = self.p_target.read(cx).value().trim().to_string();

                // 推断常用根域名，辅助一键补全子域名（如 jellyfin.theysh.cn）
                let suggested_domain: Option<String> = if is_domain && cur_target.is_empty() {
                    self.infer_recent_root_domain().map(|root| {
                        let sub = cur_name
                            .chars()
                            .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
                            .collect::<String>()
                            .to_ascii_lowercase();
                        if sub.is_empty() {
                            format!("app.{}", root)
                        } else {
                            format!("{}.{}", sub, root)
                        }
                    })
                } else {
                    None
                };

                // 实时公网访问地址预览
                let preview_text = if is_domain {
                    let first_dom = cur_target
                        .split([',', '，', ' '])
                        .find(|s| !s.trim().is_empty())
                        .unwrap_or("your-domain.com");
                    let scheme = if is_gateway_https || self.proxy_type == ProxyType::Https {
                        "https"
                    } else {
                        "http"
                    };
                    let port_suffix = if !is_gateway_https && scheme == "http" && vhost_http_port != 80 {
                        format!(":{}", vhost_http_port)
                    } else {
                        String::new()
                    };
                    format!(
                        "{}://{}{}  →  {}:{}",
                        scheme,
                        first_dom,
                        port_suffix,
                        cur_ip,
                        if cur_lport.is_empty() { "端口" } else { &cur_lport }
                    )
                } else {
                    let rp = if cur_target.is_empty() {
                        "远端端口"
                    } else {
                        &cur_target
                    };
                    format!(
                        "{}:{}  →  {}:{}",
                        target_host,
                        rp,
                        cur_ip,
                        if cur_lport.is_empty() { "端口" } else { &cur_lport }
                    )
                };

                let host_for_copy = target_host.clone();
                let host_for_dns = target_host.clone();
                let domain_for_dns = cur_target
                    .split([',', '，', ' '])
                    .find(|s| !s.trim().is_empty())
                    .unwrap_or("")
                    .to_string();
                let lport_for_copy = cur_lport.clone();

                Some(
                    div()
                        .absolute()
                        .inset_0()
                        .bg(hsla(0.0, 0.0, 0.0, 0.56))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .w(px(520.0))
                                .p_5()
                                .rounded_xl()
                                .bg(p.surface)
                                .border_1()
                                .border_color(p.border_strong)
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
                                .when(self.data.settings.connections.len() > 1, |el| {
                                    el.child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(p.text_muted)
                                                    .child("所属服务器节点"),
                                            )
                                            .child(div().flex().flex_wrap().gap_1().children(
                                                self.data.settings.connections.iter().enumerate().map(
                                                    |(i, c)| {
                                                        let cid = c.id.clone();
                                                        let active = self.proxy_conn_id == c.id;
                                                        let b = if active {
                                                            self.accent_btn(("pm-srv", i), c.name.clone())
                                                        } else {
                                                            self.subtle_btn(("pm-srv", i), c.name.clone())
                                                        };
                                                        b.on_click(cx.listener(move |this, _, _, cx| {
                                                            this.proxy_conn_id = cid.clone();
                                                            this.proxy_dns_result = None;
                                                            cx.notify();
                                                        }))
                                                    },
                                                ),
                                            )),
                                    )
                                })
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1p5()
                                        .child(div().flex().items_center().gap_1p5().children(
                                            [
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
                                                let label = match pt {
                                                    ProxyType::Http => "HTTP · 域名",
                                                    ProxyType::Https => "HTTPS · 域名",
                                                    ProxyType::Tcp => "TCP · 端口直连",
                                                    ProxyType::Udp => "UDP · 端口",
                                                };
                                                let b = if active {
                                                    self.accent_btn(("pt-btn", i), label)
                                                } else {
                                                    self.subtle_btn(("pt-btn", i), label)
                                                };
                                                b.on_click(cx.listener(move |this, _, _, cx| {
                                                    this.proxy_type = pt_c.clone();
                                                    this.proxy_dns_result = None;
                                                    cx.notify();
                                                }))
                                            }),
                                        ))
                                        .child(
                                            div()
                                                .px_2p5()
                                                .py_1p5()
                                                .rounded_md()
                                                .bg(p.surface_alt)
                                                .border_1()
                                                .border_color(p.border_subtle)
                                                .text_xs()
                                                .text_color(p.text_secondary)
                                                .child(if is_domain {
                                                    "域名访问：适合网站 / 面板 / Jellyfin，自动走服务器 443 HTTPS 证书。若没有域名请直接切换到「TCP · 端口直连」。"
                                                } else {
                                                    "端口直连：无需域名与备案，直接通过 服务器IP:远端端口 访问（本地网页、SSH、远程桌面、游戏服均通用）。"
                                                }),
                                        ),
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
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(p.text_muted)
                                                        .child("本地 IP"),
                                                )
                                                .child(Input::new(&self.p_local_ip).small()),
                                        )
                                        .child(
                                            div()
                                                .w(px(150.0))
                                                .flex()
                                                .flex_col()
                                                .gap_1()
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(p.text_muted)
                                                        .child("本地端口"),
                                                )
                                                .child(Input::new(&self.p_local_port).small()),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1p5()
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .child(div().text_xs().text_color(p.text_muted).child(
                                                    if is_domain {
                                                        "绑定域名"
                                                    } else {
                                                        "公网远端端口（1~65535）"
                                                    },
                                                ))
                                                .when(!is_domain && !lport_for_copy.is_empty(), |row| {
                                                    let lp = lport_for_copy.clone();
                                                    row.child(
                                                        self.ghost_btn("pm-same-port", format!("同本地端口 ({})", lp))
                                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                                this.p_target.update(cx, |s, cx| {
                                                                    s.set_value(lp.clone(), window, cx);
                                                                });
                                                                cx.notify();
                                                            })),
                                                    )
                                                })
                                                .when_some(suggested_domain, |row, dom| {
                                                    row.child(
                                                        self.ghost_btn("pm-fill-dom", format!("填入 {}", dom))
                                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                                this.p_target.update(cx, |s, cx| {
                                                                    s.set_value(dom.clone(), window, cx);
                                                                });
                                                                cx.notify();
                                                            })),
                                                    )
                                                }),
                                        )
                                        .child(Input::new(&self.p_target).small())
                                        .when(is_domain, |box_el| {
                                            box_el.child(
                                                div()
                                                    .p_2p5()
                                                    .rounded_md()
                                                    .bg(p.surface_alt)
                                                    .border_1()
                                                    .border_color(p.border_subtle)
                                                    .flex()
                                                    .flex_col()
                                                    .gap_1p5()
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .items_center()
                                                            .justify_between()
                                                            .gap_2()
                                                            .child(
                                                                div()
                                                                    .text_xs()
                                                                    .text_color(p.text_secondary)
                                                                    .child(format!(
                                                                        "请先将域名 A 记录指向 {}",
                                                                        target_host
                                                                    )),
                                                            )
                                                            .child(
                                                                div()
                                                                    .flex()
                                                                    .items_center()
                                                                    .gap_1()
                                                                    .child(
                                                                        self.subtle_btn("pm-copy-ip", "复制 IP")
                                                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                                                cx.write_to_clipboard(
                                                                                    ClipboardItem::new_string(host_for_copy.clone()),
                                                                                );
                                                                                this.data.set_banner(
                                                                                    true,
                                                                                    format!("已复制服务器 IP {}", host_for_copy),
                                                                                );
                                                                                cx.notify();
                                                                            })),
                                                                    )
                                                                    .child(
                                                                        self.accent_btn(
                                                                            "pm-check-dns",
                                                                            if self.proxy_dns_checking {
                                                                                "检测中…"
                                                                            } else {
                                                                                "检测 DNS"
                                                                            },
                                                                        )
                                                                        .on_click(cx.listener(move |this, _, _, cx| {
                                                                            this.trigger_modal_dns_check(
                                                                                domain_for_dns.clone(),
                                                                                host_for_dns.clone(),
                                                                                cx,
                                                                            );
                                                                        })),
                                                                    ),
                                                            ),
                                                    )
                                                    .when_some(self.proxy_dns_result.clone(), |el, (dom, res)| {
                                                        let (fg, text) = match res {
                                                            DnsCheckResult::Matched { resolved_ips } => (
                                                                p.emerald,
                                                                format!(
                                                                    "✓ {} DNS 已生效（解析到 {}）",
                                                                    dom,
                                                                    resolved_ips.join(", ")
                                                                ),
                                                            ),
                                                            DnsCheckResult::Mismatch {
                                                                resolved_ips,
                                                                expected_ip,
                                                            } => (
                                                                p.rose,
                                                                format!(
                                                                    "✗ DNS 指向错误：当前解析到 {}，应指向 {}（否则域名不生效且无法出证）",
                                                                    resolved_ips.join(", "),
                                                                    expected_ip
                                                                ),
                                                            ),
                                                            DnsCheckResult::NotResolved { .. } => (
                                                                p.amber,
                                                                format!(
                                                                    "⚠ 未查到 {} 的 A 记录，请先在域名服务商添加解析再等待生效",
                                                                    dom
                                                                ),
                                                            ),
                                                        };
                                                        el.child(
                                                            div()
                                                                .text_xs()
                                                                .font_weight(FontWeight::MEDIUM)
                                                                .text_color(fg)
                                                                .child(text),
                                                        )
                                                    }),
                                            )
                                        })
                                        .when(!is_domain, |box_el| {
                                            box_el.child(
                                                div()
                                                    .text_xs()
                                                    .text_color(p.text_muted)
                                                    .child("提示：若公网无法访问，请检查云服务器安全组是否放行该远端端口"),
                                            )
                                        }),
                                )
                                .when(is_domain && is_managed_caddy, |el| {
                                    el.child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .px_2p5()
                                            .py_1p5()
                                            .rounded_md()
                                            .bg(p.surface_alt)
                                            .border_1()
                                            .border_color(p.border_subtle)
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(p.text_secondary)
                                                    .child("保存后自动同步到服务器 Caddy（一步完成 HTTPS 出证）"),
                                            )
                                            .child(
                                                self.toggle_switch("pm-auto-caddy", self.proxy_auto_sync_caddy)
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.proxy_auto_sync_caddy =
                                                            !this.proxy_auto_sync_caddy;
                                                        cx.notify();
                                                    })),
                                            ),
                                    )
                                })
                                .child(
                                    div()
                                        .px_2p5()
                                        .py_2()
                                        .rounded_md()
                                        .bg(p.cyan.opacity(0.08))
                                        .border_1()
                                        .border_color(p.cyan.opacity(0.28))
                                        .flex()
                                        .flex_col()
                                        .gap_0p5()
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(p.text_muted)
                                                .child("公网访问预览"),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(p.cyan)
                                                .child(preview_text),
                                        ),
                                )
                                .when_some(self.proxy_modal_error.clone(), |el, err| {
                                    el.child(
                                        div()
                                            .px_2p5()
                                            .py_2()
                                            .rounded_md()
                                            .bg(p.rose.opacity(0.12))
                                            .border_1()
                                            .border_color(p.rose.opacity(0.45))
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(p.rose)
                                            .child(format!("无法保存：{}", err)),
                                    )
                                })
                                .child(
                                    div()
                                        .pt_1()
                                        .flex()
                                        .justify_end()
                                        .gap_2()
                                        .child(self.subtle_btn("pm-cancel", "取消").on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.proxy_modal_error = None;
                                                this.modal = ActiveModal::None;
                                                cx.notify();
                                            }),
                                        ))
                                        .child(self.accent_btn("pm-save", "保存代理").on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.submit_proxy_modal(cx);
                                            }),
                                        )),
                                ),
                        )
                        .into_any_element(),
                )
            }
            ActiveModal::ServerEditor => Some(
                div()
                    .absolute()
                    .inset_0()
                    .bg(hsla(0.0, 0.0, 0.0, 0.58))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .w(px(480.0))
                            .p_5()
                            .rounded_xl()
                            .bg(p.surface)
                            .border_1()
                            .border_color(p.border_strong)
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_0p5()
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
                                            .text_xs()
                                            .text_color(p.text_muted)
                                            .child("只需填写 IP 与 SSH 凭据；连接后自动读取 frps 配置并探测 80/443 网关状态"),
                                    ),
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
                                            .child(div().text_xs().text_color(p.text_muted).child("服务器地址 *"))
                                            .child(Input::new(&self.s_host).small()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .child(
                                        div()
                                            .w(px(86.0))
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .child(div().text_xs().text_color(p.text_muted).child("SSH 端口"))
                                            .child(Input::new(&self.s_ssh_port).small()),
                                    )
                                    .child(
                                        div()
                                            .w(px(100.0))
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
                                    .pt_2()
                                    .border_t_1()
                                    .border_color(p.border_subtle)
                                    .flex()
                                    .gap_2()
                                    .child(
                                        div()
                                            .w(px(130.0))
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .child(div().text_xs().text_color(p.text_muted).child("FRP 端口（可选）"))
                                            .child(Input::new(&self.s_frp_port).small()),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .child(div().text_xs().text_color(p.text_muted).child("frps Token（可选）"))
                                            .child(Input::new(&self.s_token).small()),
                                    ),
                            )
                            .when_some(self.server_modal_error.clone(), |el, err| {
                                el.child(
                                    div()
                                        .px_2p5()
                                        .py_2()
                                        .rounded_md()
                                        .bg(p.rose.opacity(0.12))
                                        .border_1()
                                        .border_color(p.rose.opacity(0.45))
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(p.rose)
                                        .child(format!("无法保存：{}", err)),
                                )
                            })
                            .child(
                                div()
                                    .pt_2()
                                    .flex()
                                    .justify_end()
                                    .gap_2()
                                    .child(self.subtle_btn("sm-cancel", "取消").on_click(
                                        cx.listener(|this, _, _, cx| {
                                            this.server_modal_error = None;
                                            this.modal = ActiveModal::None;
                                            cx.notify();
                                        }),
                                    ))
                                    .child(self.accent_btn("sm-save", "保存并自动体检").on_click(
                                        cx.listener(|this, _, _, cx| {
                                            this.submit_server_modal(cx);
                                        }),
                                    )),
                            ),
                    )
                    .into_any_element(),
            ),
        }
    }

    fn render_status_bar(&self) -> impl IntoElement {
        let p = self.palette();
        let right_text = self.busy_task.clone().unwrap_or_else(|| {
            format!("每 {} 秒自动探测", self.data.settings.poll_interval_secs)
        });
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

/// 将完整健康检查错误压缩为适合表格单元格展示的简短状态标签（绝不撑爆表格列）
fn short_status_badge(msg: &str) -> String {
    if msg.starts_with("隧道异常") {
        "隧道异常".into()
    } else if msg.starts_with("本地端口") {
        "本地不可达".into()
    } else if msg.contains("DNS 指向错误") {
        "DNS 指向错误".into()
    } else if msg.contains("DNS 未解析") || msg.contains("域名未解析") {
        "DNS 未解析".into()
    } else if msg.contains("公网端口") {
        "公网端口不通".into()
    } else if msg.contains("Caddy 证书") {
        "证书未就绪".into()
    } else if msg.contains("尚未同步") {
        "待同步 Caddy".into()
    } else if msg.contains("404") {
        "路径 404".into()
    } else if msg.contains("超时") {
        "探测超时".into()
    } else if msg.chars().count() > 10 {
        format!("{}…", msg.chars().take(9).collect::<String>())
    } else {
        msg.to_string()
    }
}

fn probe_all_in_background(
    conns: Vec<ServerConnection>,
    proxies: Vec<ProxyItem>,
) -> HashMap<(String, String), HealthStatus> {
    let mut rt_maps = HashMap::new();
    for conn in &conns {
        if conn.tunnel_running
            && let Ok(m) = fetch_runtime_status(conn)
        {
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

fn record_health_sample(data: &mut AppData) {
    let healthy = data
        .proxies
        .iter()
        .filter(|item| matches!(item.health, HealthStatus::Healthy { .. }))
        .count();
    let latencies: Vec<u32> = data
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
    data.online_history.push(healthy);
    if data.online_history.len() > 20 {
        let drop_n = data.online_history.len() - 20;
        data.online_history.drain(0..drop_n);
    }
    data.latency_history.push(avg_ms);
    if data.latency_history.len() > 20 {
        let drop_n = data.latency_history.len() - 20;
        data.latency_history.drain(0..drop_n);
    }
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

        // 按页面定制专属布局，不再所有页面硬挂 KPI 卡片和代理抽屉！
        let page_content: AnyElement = match self.tab {
            NavTab::Proxies => div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(self.render_metric_strip(cx))
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .px_4()
                        .pb_2()
                        .pt_1()
                        .flex()
                        .gap_2p5()
                        .overflow_hidden()
                        .child(self.render_proxies_table(cx))
                        .when(self.show_inspector, |el| {
                            el.child(self.render_proxy_inspector(cx))
                        }),
                )
                .child(self.render_activity_strip(cx))
                .into_any_element(),
            NavTab::Discovery => self.render_discovery_view(cx).into_any_element(),
            NavTab::Server => self.render_server_master_detail(cx).into_any_element(),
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
            .child(page_content)
            .child(self.render_status_bar())
            // Argus 图 1 风格：底部居中轻量浮动 Toast，绝不把页面布局往下顶
            .when_some(banner, |el, (ok, msg)| {
                let accent = if ok { p.emerald } else { p.amber };
                el.child(
                    div()
                        .absolute()
                        .bottom(px(40.0))
                        .left_0()
                        .right_0()
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .max_w(px(560.0))
                                .px_3p5()
                                .py_2()
                                .rounded_lg()
                                .bg(p.elevated)
                                .border_1()
                                .border_color(accent.opacity(0.45))
                                .flex()
                                .items_center()
                                .gap_3()
                                .child(div().size(px(7.0)).flex_shrink_0().rounded_full().bg(accent))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_xs()
                                        .text_color(p.text)
                                        .child(msg),
                                )
                                .child(
                                    self.ghost_btn("dismiss-toast", "×").on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.data.status_banner = None;
                                            cx.notify();
                                        },
                                    )),
                                ),
                        ),
                )
            })
            .children(self.render_modal(cx))
    }
}
