use frp_core::{CaddySyncState, GatewayMode, HealthStatus, ProxyItem};
use gpui_kit::{
    component::{
        ActiveTheme, Sizable, Theme, ThemeMode,
        button::{Button, ButtonVariants},
        input::{Input, InputState},
    },
    prelude::FluentBuilder,
    *,
};

use crate::state::{AppData, NavTab};

pub struct FrpConsoleApp {
    tab: NavTab,
    dark_mode: bool,
    data: AppData,
    search_input: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
}

impl FrpConsoleApp {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("搜索代理名称、域名或本地端口（支持中文输入法验证）…")
        });
        let sub = cx.observe(&search_input, |_, _, cx| cx.notify());

        Self {
            tab: NavTab::Proxies,
            dark_mode: true,
            data: AppData::demo(),
            search_input,
            _subscriptions: vec![sub],
        }
    }

    fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dark_mode = !self.dark_mode;
        let mode = if self.dark_mode {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        };
        Theme::change(mode, Some(window), cx);
        cx.notify();
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let bg = theme.sidebar;
        let border = theme.sidebar_border;
        let fg = theme.sidebar_foreground;
        let muted = theme.muted_foreground;
        let active_bg = theme.sidebar_accent;
        let active_fg = theme.sidebar_accent_foreground;

        let online_conns = self
            .data
            .connections
            .iter()
            .filter(|c| c.tunnel_running)
            .count();

        div()
            .w(px(224.0))
            .h_full()
            .flex()
            .flex_col()
            .bg(bg)
            .border_r_1()
            .border_color(border)
            .p_3()
            .gap_3()
            .child(
                // 顶部品牌区
                div()
                    .px_2()
                    .py_2()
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
                                    .text_base()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(fg)
                                    .child("FRP 控制台"),
                            )
                            .child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded_md()
                                    .bg(active_bg)
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(active_fg)
                                    .child("v2 GPUI"),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child("Rust 原生 GPU 桌面端"),
                    ),
            )
            .child(
                // 导航菜单
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(NavTab::ALL.into_iter().map(|tab| {
                        let selected = self.tab == tab;
                        let pending_badge = if tab == NavTab::Proxies {
                            self.data.pending_caddy_proxies().len()
                        } else {
                            0
                        };

                        div()
                            .id(("nav", tab as usize))
                            .px_3()
                            .py_2()
                            .rounded_md()
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_sm()
                            .when(selected, |el| {
                                el.bg(active_bg)
                                    .text_color(active_fg)
                                    .font_weight(FontWeight::SEMIBOLD)
                            })
                            .when(!selected, |el| {
                                el.text_color(fg).hover(|h| h.bg(active_bg.opacity(0.5)))
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.tab = tab;
                                cx.notify();
                            }))
                            .child(tab.title())
                            .when(pending_badge > 0, |el| {
                                el.child(
                                    div()
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded_full()
                                        .bg(hsla(38.0 / 360.0, 0.92, 0.50, 0.20))
                                        .text_color(hsla(38.0 / 360.0, 0.95, 0.62, 1.0))
                                        .text_xs()
                                        .child(format!("{}", pending_badge)),
                                )
                            })
                    })),
            )
            .child(
                // 底部运行状态 + 主题切换
                div()
                    .pt_3()
                    .border_t_1()
                    .border_color(border)
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .px_2()
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_xs()
                            .text_color(muted)
                            .child(format!(
                                "隧道节点：{}/{} 在线",
                                online_conns,
                                self.data.connections.len()
                            )),
                    )
                    .child(
                        Button::new("toggle-theme")
                            .ghost()
                            .small()
                            .w_full()
                            .label(if self.dark_mode {
                                "切换浅色主题"
                            } else {
                                "切换深色主题"
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_theme(window, cx);
                            })),
                    ),
            )
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .px_6()
            .py_4()
            .border_b_1()
            .border_color(theme.border)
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
                            .text_xl()
                            .font_weight(FontWeight::BOLD)
                            .text_color(theme.foreground)
                            .child(self.tab.title()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(self.tab.subtitle()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .px_2p5()
                            .py_1()
                            .rounded_md()
                            .bg(theme.secondary)
                            .text_xs()
                            .text_color(theme.secondary_foreground)
                            .child("Phase 1 · GPUI 原型验证"),
                    ),
            )
    }

    fn render_overview(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let total_proxies = self.data.proxies.len();
        let healthy = self
            .data
            .proxies
            .iter()
            .filter(|p| matches!(p.health, HealthStatus::Healthy { .. }))
            .count();
        let pending_caddy = self.data.pending_caddy_proxies().len();
        let total_conns = self.data.connections.len();

        let stat_card = |label: &'static str, value: String, hint: &'static str| {
            div()
                .flex_1()
                .p_4()
                .rounded_lg()
                .bg(theme.secondary.opacity(0.45))
                .border_1()
                .border_color(theme.border)
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_xs().text_color(theme.muted_foreground).child(label))
                .child(
                    div()
                        .text_2xl()
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.foreground)
                        .child(value),
                )
                .child(div().text_xs().text_color(theme.muted_foreground).child(hint))
        };

        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .gap_3()
                    .child(stat_card("代理总数", total_proxies.to_string(), "跨所有服务器连接"))
                    .child(stat_card("三层连通", healthy.to_string(), "本地 → 隧道 → 公网"))
                    .child(stat_card("待同步 Caddy", pending_caddy.to_string(), "支持代理页一键同步"))
                    .child(stat_card("服务器节点", total_conns.to_string(), "独立 frpc 进程管理")),
            )
            .child(
                div()
                    .p_4()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.secondary.opacity(0.25))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child("v2 精简架构进度"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("• Phase 1（已完成）：Rust Workspace + gpui-kit 1.1 桌面骨架、深浅色主题、中文输入法与代理交互闭环"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("• Phase 2（下一阶段）：真实 frpc 进程守护、配置读写、本机端口扫描与实时日志"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("• Phase 3：russh 单次 RTT 运维、frps 秒装、Caddy 自动 HTTPS 与三层并发健康检查"),
                    ),
            )
    }

    fn render_proxies(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let secondary = cx.theme().secondary;
        let query = self.search_input.read(cx).value().trim().to_lowercase();
        let pending = self.data.pending_caddy_proxies();
        let pending_domains: Vec<String> = pending
            .iter()
            .flat_map(|p| match &p.caddy_sync {
                CaddySyncState::Pending { missing_domains } => missing_domains.clone(),
                _ => vec![],
            })
            .collect();

        let filtered: Vec<&ProxyItem> = self
            .data
            .proxies
            .iter()
            .filter(|p| {
                if let Some(ref cid) = self.data.active_conn_filter {
                    if &p.connection_id != cid {
                        return false;
                    }
                }
                if query.is_empty() {
                    return true;
                }
                let hay = format!(
                    "{} {} {} {} {}",
                    p.name, p.connection_name, p.local_port, p.public_address, p.server_host
                )
                .to_lowercase();
                hay.contains(&query)
            })
            .collect();

        div()
            .flex()
            .flex_col()
            .gap_4()
            // 顶部待同步到 Caddy 显式横幅
            .when(!pending_domains.is_empty(), |el| {
                el.child(
                    div()
                        .p_3p5()
                        .rounded_lg()
                        .bg(hsla(38.0 / 360.0, 0.90, 0.50, 0.12))
                        .border_1()
                        .border_color(hsla(38.0 / 360.0, 0.90, 0.50, 0.38))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_0p5()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(hsla(38.0 / 360.0, 0.95, 0.65, 1.0))
                                        .child("有域名尚未同步到服务器 Caddy（HTTPS 握手会失败）"),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(fg.opacity(0.85))
                                        .child(format!(
                                            "待同步域名：{} · 点击右侧按钮即可写入 Caddyfile 并自动申请证书",
                                            pending_domains.join("、")
                                        )),
                                ),
                        )
                        .child(
                            Button::new("sync-caddy-now")
                                .primary()
                                .small()
                                .label("立即同步到 Caddy")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.data.sync_all_pending_caddy();
                                    cx.notify();
                                })),
                        ),
                )
            })
            // 搜索栏 + 连接筛选芯片
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(div().w(px(360.0)).child(Input::new(&self.search_input)))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(
                                Button::new("filter-all")
                                    .small()
                                    .ghost()
                                    .label(format!("全部 ({})", self.data.proxies.len()))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.data.active_conn_filter = None;
                                        cx.notify();
                                    })),
                            )
                            .children(self.data.connections.iter().enumerate().map(|(idx, c)| {
                                let cid = c.id.clone();
                                let active = self.data.active_conn_filter.as_deref() == Some(&c.id);
                                let mut btn = Button::new(("filter-conn", idx))
                                    .small()
                                    .label(c.name.clone());
                                btn = if active { btn.primary() } else { btn.ghost() };
                                btn.on_click(cx.listener(move |this, _, _, cx| {
                                    this.data.active_conn_filter = Some(cid.clone());
                                    cx.notify();
                                }))
                            })),
                    ),
            )
            // 代理列表卡片
            .child(
                div()
                    .rounded_lg()
                    .border_1()
                    .border_color(border)
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .px_4()
                            .py_2p5()
                            .bg(secondary.opacity(0.55))
                            .border_b_1()
                            .border_color(border)
                            .flex()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(muted)
                            .child(div().w(px(160.0)).child("名称 / 协议"))
                            .child(div().w(px(160.0)).child("服务器"))
                            .child(div().w(px(170.0)).child("本地服务"))
                            .child(div().flex_1().child("公网地址"))
                            .child(div().w(px(170.0)).child("状态")),
                    )
                    .children(filtered.into_iter().map(|p| {
                        let is_pending = matches!(p.caddy_sync, CaddySyncState::Pending { .. });
                        let (badge_text, badge_bg, badge_fg) = if is_pending {
                            (
                                "待同步到 Caddy".to_string(),
                                hsla(38.0 / 360.0, 0.90, 0.50, 0.18),
                                hsla(38.0 / 360.0, 0.95, 0.65, 1.0),
                            )
                        } else {
                            match &p.health {
                                HealthStatus::Healthy { latency_ms } => (
                                    format!("在线 · {}ms", latency_ms),
                                    hsla(142.0 / 360.0, 0.72, 0.45, 0.18),
                                    hsla(142.0 / 360.0, 0.78, 0.60, 1.0),
                                ),
                                HealthStatus::Warning(msg) => (
                                    msg.clone(),
                                    hsla(38.0 / 360.0, 0.90, 0.50, 0.18),
                                    hsla(38.0 / 360.0, 0.95, 0.65, 1.0),
                                ),
                                HealthStatus::Unhealthy(msg) => (
                                    msg.clone(),
                                    hsla(0.0, 0.80, 0.55, 0.18),
                                    hsla(0.0, 0.85, 0.68, 1.0),
                                ),
                                HealthStatus::Unchecked => (
                                    "待检测".to_string(),
                                    secondary,
                                    muted,
                                ),
                            }
                        };

                        div()
                            .px_4()
                            .py_3()
                            .border_b_1()
                            .border_color(border.opacity(0.6))
                            .flex()
                            .items_center()
                            .text_sm()
                            .hover(|h| h.bg(secondary.opacity(0.28)))
                            .child(
                                div()
                                    .w(px(160.0))
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(fg)
                                            .child(p.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .px_1p5()
                                            .py_0p5()
                                            .rounded_sm()
                                            .bg(secondary)
                                            .text_xs()
                                            .text_color(muted)
                                            .child(p.proxy_type.badge_text()),
                                    ),
                            )
                            .child(
                                div()
                                    .w(px(160.0))
                                    .flex()
                                    .flex_col()
                                    .child(div().text_color(fg).child(p.connection_name.clone()))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(muted)
                                            .child(p.server_host.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .w(px(170.0))
                                    .text_xs()
                                    .text_color(fg.opacity(0.9))
                                    .child(format!("{}:{}", p.local_ip, p.local_port)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_xs()
                                    .text_color(hsla(205.0 / 360.0, 0.85, 0.68, 1.0))
                                    .child(p.public_address.clone()),
                            )
                            .child(
                                div().w(px(170.0)).flex().items_center().child(
                                    div()
                                        .px_2p5()
                                        .py_1()
                                        .rounded_full()
                                        .bg(badge_bg)
                                        .text_color(badge_fg)
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .child(badge_text),
                                ),
                            )
                    })),
            )
    }

    fn render_server(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .children(self.data.connections.iter().enumerate().map(|(idx, c)| {
                let gw_desc = match c.gateway_mode {
                    GatewayMode::ManagedCaddy => format!(
                        "Caddy 自动 HTTPS 托管中 · 已同步 {} 个域名（{}）",
                        c.caddy_synced_domains.len(),
                        if c.caddy_synced_domains.is_empty() {
                            "无".to_string()
                        } else {
                            c.caddy_synced_domains.join("、")
                        }
                    ),
                    GatewayMode::ExternalGateway => format!(
                        "外部网关共存模式（零侵入）· 上游地址 http://127.0.0.1:{}",
                        c.vhost_http_port
                    ),
                    GatewayMode::None => "直连端口模式（未启用 80/443 反代）".to_string(),
                };

                div()
                    .p_4()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.secondary.opacity(0.3))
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
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_base()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.foreground)
                                            .child(c.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .px_2()
                                            .py_0p5()
                                            .rounded_md()
                                            .bg(theme.secondary)
                                            .text_xs()
                                            .text_color(theme.secondary_foreground)
                                            .child(c.gateway_mode.label()),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(format!(
                                        "{}:{} (SSH {}) · frps :{}",
                                        c.host, c.ssh_port, c.ssh_user, c.frp_port
                                    )),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.foreground.opacity(0.85))
                                    .child(gw_desc),
                            ),
                    )
                    .child(
                        Button::new(("ssh-open", idx))
                            .ghost()
                            .small()
                            .label("在系统终端打开 SSH"),
                    )
            }))
    }

    fn render_logs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .p_4()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .bg(theme.secondary.opacity(0.3))
            .flex()
            .flex_col()
            .gap_1p5()
            .children(self.data.logs.iter().map(|line| {
                div()
                    .text_xs()
                    .text_color(theme.foreground.opacity(0.9))
                    .child(line.clone())
            }))
    }

    fn render_placeholder(&self, title: &'static str, desc: &'static str, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .p_6()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .bg(theme.secondary.opacity(0.25))
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.foreground)
                    .child(title),
            )
            .child(div().text_sm().text_color(theme.muted_foreground).child(desc))
    }
}

impl Render for FrpConsoleApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bg = cx.theme().background;
        let fg = cx.theme().foreground;
        let content = match self.tab {
            NavTab::Overview => self.render_overview(cx).into_any_element(),
            NavTab::Proxies => self.render_proxies(cx).into_any_element(),
            NavTab::Discovery => self
                .render_placeholder(
                    "服务发现（Phase 2 接入）",
                    "将通过 Windows 原生端口枚举扫描本机监听服务（进程名、PID、绑定地址），一键生成 FRP 代理映射。",
                    cx,
                )
                .into_any_element(),
            NavTab::Server => self.render_server(cx).into_any_element(),
            NavTab::Logs => self.render_logs(cx).into_any_element(),
            NavTab::Settings => self
                .render_placeholder(
                    "应用设置（Phase 2 / Phase 4 接入）",
                    "支持 Windows 开机自启、DPAPI 凭据保护、雨云对象存储 + GitHub Releases 自动更新。",
                    cx,
                )
                .into_any_element(),
        };

        div()
            .size_full()
            .flex()
            .bg(bg)
            .text_color(fg)
            .child(self.render_sidebar(cx))
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(self.render_header(cx))
                    .child(div().flex_1().p_6().overflow_hidden().child(content)),
            )
    }
}
