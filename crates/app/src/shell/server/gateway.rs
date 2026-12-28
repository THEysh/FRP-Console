use super::super::*;

impl FrpConsoleApp {
    pub(super) fn render_server_gateway_tab(
        &self,
        c: &ServerConnection,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let cid_inst_caddy = c.id.clone();
        let cid_sync = c.id.clone();
        let vhost_port = c.vhost_http_port;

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
}
