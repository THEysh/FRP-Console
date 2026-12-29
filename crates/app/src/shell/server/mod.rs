mod frps_toml;
mod gateway;
mod overview;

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
        let cid_add_proxy_hdr = c.id.clone();
        let report = self.data.server_reports.get(&c.id).cloned();

        let body: AnyElement = match self.server_sub_tab {
            ServerSubTab::Overview => self.render_server_overview_tab(c, cx),
            ServerSubTab::Gateway => self.render_server_gateway_tab(c, cx),
            ServerSubTab::FrpsToml => self.render_server_frps_toml_tab(c, cx),
        };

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
                            .when(
                                c.tunnel_running || !self.data.is_remote_frps_missing(&c.id),
                                |row| {
                                    let btn = if c.tunnel_running {
                                        self.subtle_btn("ws-tun-toggle", "停止隧道")
                                    } else {
                                        self.accent_btn("ws-tun-toggle", "启动隧道")
                                    };
                                    row.child(btn.on_click(cx.listener(move |this, _, _, cx| {
                                        this.data.toggle_tunnel(&cid_toggle);
                                        cx.notify();
                                    })))
                                },
                            )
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
