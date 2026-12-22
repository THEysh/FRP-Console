use frp_core::{CaddySyncState, GatewayMode, HealthStatus, ProxyItem};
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

pub struct FrpConsoleApp {
    tab: NavTab,
    dark_mode: bool,
    show_inspector: bool,
    selected_proxy_idx: Option<usize>,
    data: AppData,
    search_input: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
}

impl FrpConsoleApp {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("搜索代理名称、域名、端口或服务器…")
        });
        let sub = cx.observe(&search_input, |_, _, cx| cx.notify());

        Self {
            tab: NavTab::Proxies,
            dark_mode: true,
            show_inspector: true,
            selected_proxy_idx: Some(1), // 默认选中待同步的 jellyfin，方便直观看到右侧详情抽屉
            data: AppData::demo(),
            search_input,
            _subscriptions: vec![sub],
        }
    }

    fn palette(&self) -> Palette {
        Palette::for_mode(self.dark_mode)
    }

    fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dark_mode = !self.dark_mode;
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

    /// 顶部无边框自定义 TitleBar（Argus 风格：左品牌 + 中全局搜索 + 右快捷控制与原生窗口按钮）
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
                        // 左侧品牌标志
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
                    .child(
                        // 居中搜索框
                        div()
                            .w(px(340.0))
                            .child(Input::new(&self.search_input).small()),
                    )
                    .child(
                        // 右侧主题切换
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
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

    /// 顶部横向导航 Tab 栏（Argus 风格：底边高亮线 + 右侧动作工具组）
    fn render_nav_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let pending_count = self.data.pending_caddy_proxies().len();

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
                                cx.notify();
                            }))
                            .child(tab.title())
                            .when(show_dot, |el| {
                                el.child(
                                    div()
                                        .size(px(6.0))
                                        .rounded_full()
                                        .bg(p.amber),
                                )
                            })
                    })),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .when(pending_count > 0, |el| {
                        el.child(
                            Button::new("nav-sync-caddy")
                                .primary()
                                .xsmall()
                                .label(format!("同步 Caddy ({})", pending_count))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.data.sync_all_pending_caddy();
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        Button::new("toggle-inspector")
                            .ghost()
                            .xsmall()
                            .label(if self.show_inspector {
                                "收起详情"
                            } else {
                                "展开详情"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_inspector = !this.show_inspector;
                                cx.notify();
                            })),
                    ),
            )
    }

    /// Argus 风格顶部指标卡片带（带彩色圆点、大字号等宽指标与底部极细进度/光晕条）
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
            .connections
            .iter()
            .filter(|c| c.tunnel_running)
            .count();
        let total_nodes = self.data.connections.len();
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
                .p_3p5()
                .rounded_lg()
                .bg(p.surface)
                .border_1()
                .border_color(p.border)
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
                                .gap_1p5()
                                .child(div().size(px(6.0)).rounded_full().bg(dot_color))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(p.text_secondary)
                                        .child(title),
                                ),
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
                    // 底部极细趋势指示条
                    div()
                        .h(px(2.5))
                        .w_full()
                        .rounded_full()
                        .bg(p.elevated)
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(relative(ratio.clamp(0.08, 1.0)))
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
                format!(
                    "HTTP {} · TCP {}",
                    self.data
                        .proxies
                        .iter()
                        .filter(|x| matches!(x.proxy_type, frp_core::ProxyType::Http | frp_core::ProxyType::Https))
                        .count(),
                    self.data
                        .proxies
                        .iter()
                        .filter(|x| matches!(x.proxy_type, frp_core::ProxyType::Tcp))
                        .count()
                ),
                if total == 0 {
                    0.0
                } else {
                    healthy as f32 / total as f32
                },
            ))
            .child(kpi_card(
                p.violet,
                "隧道节点",
                "多连接并发".into(),
                format!("{}/{}", online_nodes, total_nodes),
                "在线",
                self.data
                    .connections
                    .iter()
                    .map(|c| c.name.as_str())
                    .collect::<Vec<_>>()
                    .join(" · "),
                if total_nodes == 0 {
                    0.0
                } else {
                    online_nodes as f32 / total_nodes as f32
                },
            ))
            .child(kpi_card(
                if pending > 0 { p.amber } else { p.emerald },
                "Caddy 同步",
                "80/443 HTTPS".into(),
                if pending > 0 {
                    format!("{}", pending)
                } else {
                    "就绪".into()
                },
                if pending > 0 { "待同步" } else { "全部同步" },
                if pending > 0 {
                    "点击顶部或右侧立即同步".into()
                } else {
                    "自动签发与续期证书".into()
                },
                if pending > 0 { 0.45 } else { 1.0 },
            ))
            .child(kpi_card(
                p.emerald,
                "三层延迟",
                "自动探测".into(),
                format!("{}", avg_ms),
                "ms",
                "本机端口 → 隧道 → 公网".into(),
                0.72,
            ))
    }

    /// 主代理表格（高密度行 + 热度色块状态徽标 + 行选中联动右侧抽屉）
    fn render_proxies_table(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let query = self.search_input.read(cx).value().trim().to_lowercase();
        let pending_domains: Vec<String> = self
            .data
            .pending_caddy_proxies()
            .iter()
            .flat_map(|item| match &item.caddy_sync {
                CaddySyncState::Pending { missing_domains } => missing_domains.clone(),
                _ => vec![],
            })
            .collect();

        let filtered: Vec<(usize, &ProxyItem)> = self
            .data
            .proxies
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                if let Some(ref cid) = self.data.active_conn_filter {
                    if &item.connection_id != cid {
                        return false;
                    }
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
            // 表格工具条（计数 + 节点筛选芯片）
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
                            .gap_2()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.text)
                                    .child(format!("{} 条代理", filtered.len())),
                            )
                            .when(!pending_domains.is_empty(), |el| {
                                el.child(
                                    div()
                                        .px_2()
                                        .py_0p5()
                                        .rounded_sm()
                                        .bg(p.amber.opacity(0.14))
                                        .text_color(p.amber)
                                        .text_xs()
                                        .child(format!(
                                            "待同步 Caddy：{}",
                                            pending_domains.join("、")
                                        )),
                                )
                            }),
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
                            .children(self.data.connections.iter().enumerate().map(|(idx, c)| {
                                let cid = c.id.clone();
                                let active = self.data.active_conn_filter.as_deref() == Some(&c.id);
                                let mut btn = Button::new(("f-conn", idx))
                                    .xsmall()
                                    .label(c.name.clone());
                                btn = if active { btn.primary() } else { btn.ghost() };
                                btn.on_click(cx.listener(move |this, _, _, cx| {
                                    this.data.active_conn_filter = Some(cid.clone());
                                    cx.notify();
                                }))
                            })),
                    ),
            )
            // 列头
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
                    .child(div().w(px(130.0)).child("节点"))
                    .child(div().w(px(135.0)).child("本地端口"))
                    .child(div().flex_1().child("公网地址"))
                    .child(div().w(px(136.0)).text_right().child("状态")),
            )
            // 数据行
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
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
                                    ("待检测".to_string(), p.elevated, p.text_muted)
                                }
                            }
                        };

                        div()
                            .id(("proxy-row", orig_idx))
                            .h(px(38.0))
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
                                    .child(
                                        div()
                                            .size(px(6.0))
                                            .rounded_full()
                                            .bg(cell_fg),
                                    )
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
                                    .w(px(130.0))
                                    .text_color(p.text_secondary)
                                    .child(item.connection_name.clone()),
                            )
                            .child(
                                div()
                                    .w(px(135.0))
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
                                div()
                                    .w(px(136.0))
                                    .flex()
                                    .justify_end()
                                    .child(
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

    /// 右侧可折叠详情抽屉（Argus "本机配置" 卡片风格）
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
                .child(
                    div()
                        .mt_1()
                        .size(px(8.0))
                        .rounded_full()
                        .bg(dot),
                )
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
            .w(px(296.0))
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
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.text_muted)
                            .child("三层实时诊断"),
                    ),
            )
            .when_some(selected, |el, item| {
                let is_pending = matches!(item.caddy_sync, CaddySyncState::Pending { .. });
                let (pub_dot, pub_val, pub_sub) = if is_pending {
                    (
                        p.amber,
                        "尚未同步到 Caddy".to_string(),
                        "本地隧道已通，但 443 未写入域名配置".to_string(),
                    )
                } else {
                    match &item.health {
                        HealthStatus::Healthy { latency_ms } => (
                            p.emerald,
                            format!("公网 HTTPS 正常（{} ms）", latency_ms),
                            item.public_address.clone(),
                        ),
                        HealthStatus::Warning(w) => (p.amber, w.clone(), item.public_address.clone()),
                        HealthStatus::Unhealthy(e) => (p.rose, e.clone(), item.public_address.clone()),
                        HealthStatus::Unchecked => (
                            p.text_muted,
                            "等待首次探测".to_string(),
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
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.data.sync_all_pending_caddy();
                                            cx.notify();
                                        })),
                                ),
                            )
                        }),
                )
            })
    }

    fn render_server_view(&self) -> impl IntoElement {
        let p = self.palette();
        div()
            .flex_1()
            .h_full()
            .flex()
            .flex_col()
            .gap_2p5()
            .children(self.data.connections.iter().enumerate().map(|(idx, c)| {
                let (dot, gw_desc) = match c.gateway_mode {
                    GatewayMode::ManagedCaddy => (
                        p.emerald,
                        format!(
                            "Caddy 自动 HTTPS · 已同步域名：{}",
                            if c.caddy_synced_domains.is_empty() {
                                "暂无".to_string()
                            } else {
                                c.caddy_synced_domains.join("、")
                            }
                        ),
                    ),
                    GatewayMode::ExternalGateway => (
                        p.cyan,
                        format!(
                            "外部网关共存（零侵入）· 1Panel / 宝塔 / nginx 上游填 http://127.0.0.1:{}",
                            c.vhost_http_port
                        ),
                    ),
                    GatewayMode::None => (p.text_muted, "直连端口模式（不占 80/443）".to_string()),
                };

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
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(div().size(px(8.0)).rounded_full().bg(dot))
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(p.text)
                                            .child(c.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .px_2()
                                            .py_0p5()
                                            .rounded_sm()
                                            .bg(p.elevated)
                                            .text_xs()
                                            .text_color(p.text_secondary)
                                            .child(c.gateway_mode.label()),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(p.text_muted)
                                    .child(format!(
                                        "{}:{} (SSH {}) · frps :{}",
                                        c.host, c.ssh_port, c.ssh_user, c.frp_port
                                    )),
                            )
                            .child(div().text_xs().text_color(p.text_secondary).child(gw_desc)),
                    )
                    .child(
                        Button::new(("srv-ssh", idx))
                            .ghost()
                            .small()
                            .label("在系统终端打开 SSH"),
                    )
            }))
    }

    fn render_logs_view(&self) -> impl IntoElement {
        let p = self.palette();
        div()
            .flex_1()
            .h_full()
            .p_3p5()
            .rounded_lg()
            .bg(p.surface)
            .border_1()
            .border_color(p.border)
            .flex()
            .flex_col()
            .gap_1p5()
            .children(self.data.logs.iter().map(|line| {
                div()
                    .text_xs()
                    .text_color(p.text_secondary)
                    .child(line.clone())
            }))
    }

    fn render_placeholder(&self, title: &'static str, desc: &'static str) -> impl IntoElement {
        let p = self.palette();
        div()
            .flex_1()
            .h_full()
            .p_5()
            .rounded_lg()
            .bg(p.surface)
            .border_1()
            .border_color(p.border)
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.text)
                    .child(title),
            )
            .child(div().text_xs().text_color(p.text_secondary).child(desc))
    }

    /// 底部 Argus 风格状态栏
    fn render_status_bar(&self) -> impl IntoElement {
        let p = self.palette();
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
                    .child("v2.0.0-alpha.1")
                    .child(format!("连接 {}", self.data.connections.len()))
                    .child(format!("代理 {}", self.data.proxies.len()))
                    .child("DirectX 11 GPU"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(div().size(px(6.0)).rounded_full().bg(p.emerald))
                            .child("每 3 秒自动探测"),
                    ),
            )
    }
}

impl Render for FrpConsoleApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let main_body = match self.tab {
            NavTab::Overview | NavTab::Proxies => self.render_proxies_table(cx).into_any_element(),
            NavTab::Discovery => self
                .render_placeholder(
                    "本机服务发现（即将接入）",
                    "自动扫描 Windows 本机监听端口（进程名、PID、监听地址），一键创建 FRP 代理。",
                )
                .into_any_element(),
            NavTab::Server => self.render_server_view().into_any_element(),
            NavTab::Logs => self.render_logs_view().into_any_element(),
            NavTab::Settings => self
                .render_placeholder(
                    "系统设置（即将接入）",
                    "包含数据目录管理、Windows 开机自启、DPAPI 凭据加密、雨云对象存储 + GitHub Releases 自动更新。",
                )
                .into_any_element(),
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.canvas)
            .text_color(p.text)
            .child(self.render_title_bar(cx))
            .child(self.render_nav_bar(cx))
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
                    .when(self.show_inspector, |el| el.child(self.render_inspector(cx))),
            )
            .child(self.render_status_bar())
    }
}
