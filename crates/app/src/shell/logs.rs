use super::*;

impl FrpConsoleApp {
    pub(super) fn render_logs_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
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

}
