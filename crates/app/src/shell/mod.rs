mod discovery;
mod logs;
mod modals;
mod proxies;
mod server;
mod settings;
mod tasks;

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use frp_core::{
    CaddySyncState, GatewayMode, HealthStatus, ProxyConfig, ProxyItem, ProxyType, ServerConnection,
    discovery::{count_established_by_local_port, scan_listening_ports},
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
    updater::{check_for_update, download_and_launch_update},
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
                        this.data.sample_traffic();
                        if this.data.check_tunnels_and_reconnect() {
                            cx.notify();
                        }
                        if this.data.proxies.is_empty() {
                            cx.notify();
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
                let (results, conn_counts) = cx
                    .background_executor()
                    .spawn(async move {
                        let health = probe_all_in_background(conns, proxies);
                        let counts = count_established_by_local_port();
                        (health, counts)
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    apply_health_results(&mut this.data.proxies, &results);
                    this.data.active_conns_by_port = conn_counts;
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
pub(super) fn format_rate(bps: u64) -> (String, &'static str) {
    if bps >= 1024 * 1024 {
        (format!("{:.1}", bps as f64 / (1024.0 * 1024.0)), "MB/s")
    } else if bps >= 1024 {
        (format!("{:.1}", bps as f64 / 1024.0), "KB/s")
    } else {
        (format!("{}", bps), "B/s")
    }
}

pub(super) fn format_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 * 1024 {
        format!("{:.2} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else {
        format!("{} B", bytes)
    }
}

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
