use super::*;

impl FrpConsoleApp {
    pub(super) fn render_server_master_detail(&self, cx: &mut Context<Self>) -> impl IntoElement {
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

    pub(super) fn render_server_detail_workspace(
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

}
