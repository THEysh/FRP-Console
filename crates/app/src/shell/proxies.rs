use super::*;

impl FrpConsoleApp {
    pub(super) fn render_metric_strip(&self, cx: &mut Context<Self>) -> impl IntoElement {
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
            .child({
                let (rate_num, rate_unit) = format_rate(self.data.total_bps);
                let total_conns: u32 = self
                    .data
                    .proxies
                    .iter()
                    .map(|item| {
                        self.data
                            .active_conns_by_port
                            .get(&item.local_port)
                            .copied()
                            .unwrap_or(0)
                    })
                    .sum();
                let accent = if pending > 0 { p.amber } else { p.violet };
                div()
                    .flex_1()
                    .p_3()
                    .rounded_lg()
                    .bg(p.surface)
                    .border_1()
                    .border_color(if pending > 0 {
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
                                    .child(div().size(px(6.0)).rounded_full().bg(accent))
                                    .child(div().text_xs().text_color(p.text_secondary).child("实时流量")),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(if pending > 0 { p.amber } else { p.text_muted })
                                    .child(if pending > 0 {
                                        format!("{} 条待同步 Caddy", pending)
                                    } else {
                                        format!("{} 活跃连接", total_conns)
                                    }),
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
                                    .child(rate_num),
                            )
                            .child(div().text_xs().text_color(p.text_muted).child(rate_unit)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.text_muted)
                            .child(format!(
                                "本次会话累计 {}",
                                format_bytes(self.data.total_session_bytes)
                            )),
                    )
                    .child(spark_bars(&self.data.traffic_history_kbps, accent))
            })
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
    pub(super) fn render_activity_strip(&self, cx: &mut Context<Self>) -> impl IntoElement {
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
                                .id("act-scroll")
                                .h(px(88.0))
                                .px_3p5()
                                .py_1p5()
                                .overflow_y_scroll()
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
                                        .h(px(18.0))
                                        .flex_shrink_0()
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_xs()
                                        .text_color(tone)
                                        .child(line)
                                })),
                        )
                    }),
            )
    }

    pub(super) fn render_proxies_table(&self, cx: &mut Context<Self>) -> impl IntoElement {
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
                    .child(div().w(px(124.0)).child("名称"))
                    .child(div().w(px(76.0)).child("节点"))
                    .child(div().w(px(108.0)).child("本地端口"))
                    .child(div().flex_1().min_w_0().child("公网地址"))
                    .child(div().w(px(44.0)).pr_2().text_right().child("连接"))
                    .child(div().w(px(92.0)).pr_2().text_right().child("状态"))
                    .child(div().w(px(108.0)).text_right().child("快捷操作")),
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
                                    .w(px(124.0))
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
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
                                    .w(px(76.0))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_color(p.text_secondary)
                                    .child(item.connection_name.clone()),
                            )
                            .child(
                                div()
                                    .w(px(108.0))
                                    .whitespace_nowrap()
                                    .text_color(p.text_secondary)
                                    .child(format!("{}:{}", item.local_ip, item.local_port)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_color(p.cyan)
                                    .child(item.public_address.clone()),
                            )
                            .child({
                                let conns = self
                                    .data
                                    .active_conns_by_port
                                    .get(&item.local_port)
                                    .copied()
                                    .unwrap_or(0);
                                div()
                                    .w(px(44.0))
                                    .pr_2()
                                    .flex_shrink_0()
                                    .text_right()
                                    .font_weight(if conns > 0 {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if conns > 0 { p.emerald } else { p.text_muted })
                                    .child(format!("{}", conns))
                            })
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
                                    .w(px(92.0))
                                    .pr_2()
                                    .overflow_hidden()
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

    pub(super) fn render_proxy_inspector(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let selected = self
            .selected_proxy_idx
            .and_then(|idx| self.data.proxies.get(idx))
            .or_else(|| self.data.proxies.first());

        let detail_row = |dot: Hsla, label: &'static str, value: String, sub: String| {
            div()
                .w_full()
                .flex_shrink_0()
                .p_2p5()
                .rounded_md()
                .bg(p.surface_alt)
                .border_1()
                .border_color(p.border_subtle)
                .flex()
                .items_start()
                .gap_2()
                .overflow_hidden()
                .child(div().mt_1().size(px(7.0)).flex_shrink_0().rounded_full().bg(dot))
                .child(
                    // min_w_0 + overflow_hidden 确保长英文报错自动换行，绝不冲出卡片边界！
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .gap_0p5()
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
            .w(px(284.0))
            .flex_shrink_0()
            .h_full()
            .rounded_lg()
            .bg(p.surface)
            .border_1()
            .border_color(p.border)
            .p_3()
            .overflow_hidden()
            .flex()
            .flex_col()
            .gap_2p5()
            .child(
                div()
                    .flex_shrink_0()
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
                        self.subtle_btn(
                            "insp-probe-now",
                            if self.busy_task.is_some() {
                                "探测中…"
                            } else {
                                "三层探测"
                            },
                        )
                        .py_0p5()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.trigger_health_check_async(cx);
                        })),
                    ),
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
                        .id("insp-scroll")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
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
                        }),
                )
                .child(
                    div()
                        .flex_shrink_0()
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
                )
            })
    }

    // ---------------- 服务器页（Argus 图 2 Master-Detail 全宽工作区） ----------------

}
