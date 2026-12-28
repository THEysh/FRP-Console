use super::*;

impl FrpConsoleApp {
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
