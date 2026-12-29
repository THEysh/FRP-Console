use super::super::*;

impl FrpConsoleApp {
    fn server_metric_kv(&self, label: &'static str, val: String, color: Hsla) -> Div {
        let p = self.palette();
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
    }

    pub(super) fn render_server_overview_tab(
        &self,
        c: &ServerConnection,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let report = self.data.server_reports.get(&c.id).cloned();
        let last_err = self.data.server_errors.get(&c.id).cloned();
        let active_op_snap = self
            .remote_op
            .as_ref()
            .filter(|op| op.conn_id == c.id)
            .map(|op| (op.title.clone(), op.snapshot()));
        let has_active_op = active_op_snap.is_some();

        div()
            .flex()
            .flex_col()
            .gap_3()
                    // 远端部署 / 安装 / 卸载实时分步进度卡片
                    .when_some(active_op_snap, |el, (title, (cur, total, stage, line))| {
                        let ratio = if cur == 0 {
                            0.08_f32
                        } else {
                            (cur as f32 / total.max(1) as f32).clamp(0.08, 1.0)
                        };
                        let pct = ((cur as f64 / total.max(1) as f64) * 100.0).round() as u32;
                        el.child(
                            div()
                                .p_3p5()
                                .rounded_lg()
                                .bg(p.surface_alt)
                                .border_1()
                                .border_color(p.cyan.opacity(0.45))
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
                                                    div()
                                                        .size(px(7.0))
                                                        .rounded_full()
                                                        .bg(p.cyan),
                                                )
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(p.text)
                                                        .child(format!(
                                                            "{} · 步骤 {}/{}",
                                                            title, cur, total
                                                        )),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(p.cyan)
                                                .child(format!("{}%", pct)),
                                        ),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .h(px(6.0))
                                        .rounded_full()
                                        .bg(p.border_subtle)
                                        .overflow_hidden()
                                        .child(
                                            div()
                                                .h_full()
                                                .w(relative(ratio))
                                                .rounded_full()
                                                .bg(p.cyan),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_2()
                                        .text_xs()
                                        .child(
                                            div()
                                                .text_color(p.text_secondary)
                                                .child(stage),
                                        )
                                        .when(!line.is_empty(), |row| {
                                            row.child(
                                                div()
                                                    .max_w(px(320.0))
                                                    .overflow_hidden()
                                                    .text_color(p.text_muted)
                                                    .child(line),
                                            )
                                        }),
                                ),
                        )
                    })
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
            .child(self.render_server_guidance_cards(c, report.as_ref(), has_active_op, cx))
            .child(self.render_server_kpi_and_proxies(c, report.as_ref(), cx))
            .child(self.render_server_ops_toolbar(c, report.as_ref(), has_active_op, cx))
            .into_any_element()
    }

    fn render_server_guidance_cards(
        &self,
        c: &ServerConnection,
        report: Option<&frp_core::ssh::RemoteGatewayReport>,
        has_active_op: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette();
        let cid_inspect = c.id.clone();
        let cid_boot = c.id.clone();
        let cid_restart = c.id.clone();
        let cid_inst_caddy = c.id.clone();
        let cid_sync = c.id.clone();
        let pending_cnt = self
            .data
            .proxies
            .iter()
            .filter(|x| {
                x.connection_id == c.id && matches!(x.caddy_sync, CaddySyncState::Pending { .. })
            })
            .count();
        let need_inspect = !has_active_op && report.is_none();
        let need_deploy_frps = !has_active_op && report.is_some_and(|r| !r.frps_installed);
        let need_start_frps =
            !has_active_op && report.is_some_and(|r| r.frps_installed && !r.frps_running);
        let need_caddy = !has_active_op
            && report.is_some_and(|r| r.frps_running && r.gateway_mode == GatewayMode::None);
        let need_sync =
            !has_active_op && c.gateway_mode == GatewayMode::ManagedCaddy && pending_cnt > 0;

        div()
            .flex()
            .flex_col()
            .gap_3()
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
    }

    fn render_server_kpi_and_proxies(
        &self,
        c: &ServerConnection,
        report: Option<&frp_core::ssh::RemoteGatewayReport>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette();
        let cid_goto_proxies_kpi = c.id.clone();
        let cid_goto_proxies_card = c.id.clone();
        let cid_add_proxy_card = c.id.clone();
        let node_proxies: Vec<(usize, ProxyItem)> = self
            .data
            .proxies
            .iter()
            .enumerate()
            .filter(|(_, x)| x.connection_id == c.id)
            .map(|(i, x)| (i, x.clone()))
            .collect();
        let proxy_cnt = node_proxies.len();

        div()
            .flex()
            .flex_col()
            .gap_3()
                    // Argus 图 2 下半部风格：清晰的 3 列指标网格
                    .child(
                        div()
                            .flex()
                            .gap_2p5()
                            .child(self.server_metric_kv(
                                "SSH 延迟",
                                report
                                    .as_ref()
                                    .map(|r| format!("{} ms", r.ssh_latency_ms))
                                    .unwrap_or_else(|| "待体检".into()),
                                if report.is_some() { p.emerald } else { p.text_muted },
                            ))
                            .child(self.server_metric_kv(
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
                            .child(self.server_metric_kv(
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
                            .child(self.server_metric_kv(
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
                            .child(self.server_metric_kv(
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
    }

    fn render_server_ops_toolbar(
        &self,
        c: &ServerConnection,
        report: Option<&frp_core::ssh::RemoteGatewayReport>,
        has_active_op: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette();
        let cid_reload = c.id.clone();
        let cid_restart = c.id.clone();
        let cid_log_frps = c.id.clone();
        let cid_log_caddy = c.id.clone();
        let cid_del = c.id.clone();
        let cid_uninst_frps = c.id.clone();
        let cid_uninst_caddy = c.id.clone();
        let host = c.host.clone();
        let ssh_port = c.ssh_port;
        let ssh_user = c.ssh_user.clone();
        let frps_installed = report.is_some_and(|r| r.frps_installed);
        let is_managed_caddy = c.gateway_mode == GatewayMode::ManagedCaddy;
        let confirming_frps = self.pending_uninstall == Some((c.id.clone(), "frps"));
        let confirming_caddy = self.pending_uninstall == Some((c.id.clone(), "caddy"));

        div()
                    // 底部清爽运维操作条
                    .child(
                        div()
                            .pt_2()
                            .border_t_1()
                            .border_color(p.border_subtle)
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .when(c.tunnel_running, |row| {
                                let cid = cid_reload.clone();
                                row.child(self.subtle_btn("ws-reload", "热重载隧道").on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.data.reload_tunnel(&cid);
                                        cx.notify();
                                    }),
                                ))
                            })
                            .when(frps_installed, |row| {
                                let cid_r = cid_restart.clone();
                                let cid_l = cid_log_frps.clone();
                                row.child(self.subtle_btn("ws-restart-frps", "重启 frps").on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.restart_frps_for_conn(&cid_r, cx);
                                    }),
                                ))
                                .child(self.subtle_btn("ws-log-frps", "frps 日志").on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.data.selected_log_conn = Some(cid_l.clone());
                                        this.tab = NavTab::Logs;
                                        this.log_source = LogSource::RemoteFrps;
                                        this.load_remote_logs_async("frps", cx);
                                    }),
                                ))
                            })
                            .when(is_managed_caddy, |row| {
                                let cid_c = cid_log_caddy.clone();
                                row.child(self.subtle_btn("ws-log-caddy", "Caddy 日志").on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.data.selected_log_conn = Some(cid_c.clone());
                                        this.tab = NavTab::Logs;
                                        this.log_source = LogSource::RemoteCaddy;
                                        this.load_remote_logs_async("caddy", cx);
                                    }),
                                ))
                            })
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
                            .when(frps_installed && !has_active_op, |row| {
                                let cid_u = cid_uninst_frps.clone();
                                if confirming_frps {
                                    row.child(
                                        self.danger_btn("ws-uninst-frps-ok", "确认卸载 frps？")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.uninstall_frps_for_conn(&cid_u, cx);
                                            })),
                                    )
                                    .child(self.ghost_btn("ws-uninst-frps-no", "取消").on_click(
                                        cx.listener(|this, _, _, cx| {
                                            this.pending_uninstall = None;
                                            cx.notify();
                                        }),
                                    ))
                                } else {
                                    row.child(
                                        self.danger_btn("ws-uninst-frps", "卸载 frps").on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.pending_uninstall =
                                                    Some((cid_u.clone(), "frps"));
                                                this.data.set_banner(
                                                    false,
                                                    "再次点击「确认卸载 frps？」将移除远端 frps 服务与配置并停止本机隧道",
                                                );
                                                cx.notify();
                                            }),
                                        ),
                                    )
                                }
                            })
                            .when(is_managed_caddy && !has_active_op, |row| {
                                let cid_u = cid_uninst_caddy.clone();
                                if confirming_caddy {
                                    row.child(
                                        self.danger_btn("ws-uninst-caddy-ok", "确认彻底卸载 Caddy？")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.uninstall_caddy_for_conn(&cid_u, cx);
                                            })),
                                    )
                                    .child(self.ghost_btn("ws-uninst-caddy-no", "取消").on_click(
                                        cx.listener(|this, _, _, cx| {
                                            this.pending_uninstall = None;
                                            cx.notify();
                                        }),
                                    ))
                                } else {
                                    row.child(
                                        self.danger_btn("ws-uninst-caddy", "卸载 Caddy").on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.pending_uninstall =
                                                    Some((cid_u.clone(), "caddy"));
                                                this.data.set_banner(
                                                    false,
                                                    "再次点击「确认彻底卸载 Caddy？」将卸载远端 Caddy 软件包并删除托管配置",
                                                );
                                                cx.notify();
                                            }),
                                        ),
                                    )
                                }
                            })
                            .child(self.danger_btn("ws-del", "删除节点").on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.data.delete_connection(&cid_del);
                                    this.selected_server_idx = None;
                                    this.pending_uninstall = None;
                                    cx.notify();
                                },
                            ))),
                    )
    }
}
