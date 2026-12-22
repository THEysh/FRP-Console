use super::*;

impl FrpConsoleApp {
    pub(super) fn render_discovery_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let query = self.search_input.read(cx).value().trim().to_lowercase();
        let mapped_ports: std::collections::HashSet<u16> =
            self.data.proxies.iter().map(|x| x.local_port).collect();

        let classify_port = |port: u16, proc_name: &str| -> (&'static str, Hsla, bool) {
            let lower = proc_name.to_ascii_lowercase();
            if mapped_ports.contains(&port) {
                return ("已穿透", p.emerald, true);
            }
            if matches!(
                port,
                80 | 443 | 3000 | 3001 | 4000 | 5000 | 5173 | 5174 | 7860 | 8000 | 8080 | 8081
                    | 8096 | 8188 | 8443 | 8888 | 9000 | 9090 | 11434 | 26296 | 44881
            ) || lower.contains("node")
                || lower.contains("python")
                || lower.contains("jellyfin")
                || lower.contains("nginx")
                || lower.contains("caddy")
                || lower.contains("docker")
                || lower.contains("wsl")
                || lower.contains("java")
                || lower.contains("go")
                || lower.contains("ollama")
            {
                return ("Web / 应用", p.cyan, true);
            }
            if matches!(port, 3306 | 5432 | 6379 | 27017 | 1433) {
                return ("数据库", p.violet, true);
            }
            if matches!(port, 22 | 3389 | 5900) {
                return ("远程访问", p.amber, true);
            }
            if port < 49152 && !lower.contains("svchost") && !lower.contains("system") {
                return ("本地服务", p.text_secondary, true);
            }
            ("系统端口", p.text_muted, false)
        };

        let total_all = self.data.listeners.len();
        let total_common = self
            .data
            .listeners
            .iter()
            .filter(|l| classify_port(l.port, &l.process_name).2)
            .count();
        let total_mapped = self
            .data
            .listeners
            .iter()
            .filter(|l| mapped_ports.contains(&l.port))
            .count();

        let list: Vec<_> = self
            .data
            .listeners
            .iter()
            .filter(|l| {
                let (_, _, is_common) = classify_port(l.port, &l.process_name);
                match self.discovery_filter {
                    DiscoveryFilter::Common => is_common,
                    DiscoveryFilter::All => true,
                    DiscoveryFilter::Mapped => mapped_ports.contains(&l.port),
                }
            })
            .filter(|l| {
                if query.is_empty() {
                    return true;
                }
                format!("{} {} {} {}", l.port, l.process_name, l.bind_addr, l.pid)
                    .to_lowercase()
                    .contains(&query)
            })
            .collect();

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
                            .py_2p5()
                            .border_b_1()
                            .border_color(p.border_subtle)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(p.text)
                                            .child(format!("本机监听端口（显示 {} / {}）", list.len(), total_all)),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .children(DiscoveryFilter::ALL.into_iter().map(|f| {
                                                let active = self.discovery_filter == f;
                                                let cnt = match f {
                                                    DiscoveryFilter::Common => total_common,
                                                    DiscoveryFilter::All => total_all,
                                                    DiscoveryFilter::Mapped => total_mapped,
                                                };
                                                let label = format!("{} ({})", f.title(), cnt);
                                                let btn = if active {
                                                    self.accent_btn(("disc-f", f as usize), label)
                                                } else {
                                                    self.ghost_btn(("disc-f", f as usize), label)
                                                };
                                                btn.on_click(cx.listener(move |this, _, _, cx| {
                                                    this.discovery_filter = f;
                                                    cx.notify();
                                                }))
                                            })),
                                    ),
                            )
                            .child(self.subtle_btn("disc-refresh", "重新扫描").on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.trigger_scan_listeners_async(cx);
                                }),
                            )),
                    )
                    .child(
                        div()
                            .px_4()
                            .py_1p5()
                            .bg(p.surface_alt)
                            .border_b_1()
                            .border_color(p.border_subtle)
                            .flex()
                            .text_xs()
                            .text_color(p.text_muted)
                            .child(div().w(px(90.0)).child("端口"))
                            .child(div().w(px(108.0)).child("分类"))
                            .child(div().w(px(140.0)).child("监听地址"))
                            .child(div().w(px(80.0)).child("PID"))
                            .child(div().flex_1().child("进程名"))
                            .child(div().w(px(110.0)).text_right().child("操作")),
                    )
                    .child(
                        div()
                            .id("discovery-scroll")
                            .flex_1()
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .when(list.is_empty(), |el| {
                                el.items_center().justify_center().child(
                                    div()
                                        .text_xs()
                                        .text_color(p.text_muted)
                                        .child("当前筛选下没有监听端口，可切换到「全部端口」或点击「重新扫描」"),
                                )
                            })
                            .children(list.into_iter().enumerate().map(|(idx, l)| {
                                let port = l.port;
                                let (cat_label, cat_color, _) = classify_port(l.port, &l.process_name);
                                let is_mapped = mapped_ports.contains(&port);
                                let pname = l
                                    .process_name
                                    .trim_end_matches(".exe")
                                    .to_ascii_lowercase();
                                div()
                                    .h(px(38.0))
                                    .flex_shrink_0()
                                    .px_4()
                                    .border_b_1()
                                    .border_color(p.border_subtle)
                                    .flex()
                                    .items_center()
                                    .text_xs()
                                    .hover(|h| h.bg(p.hover.opacity(0.5)))
                                    .child(
                                        div()
                                            .w(px(90.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(p.cyan)
                                            .child(format!(":{}", l.port)),
                                    )
                                    .child(
                                        div().w(px(108.0)).child(
                                            div()
                                                .px_1p5()
                                                .py_0p5()
                                                .rounded_sm()
                                                .bg(cat_color.opacity(0.14))
                                                .text_color(cat_color)
                                                .child(cat_label),
                                        ),
                                    )
                                    .child(
                                        div()
                                            .w(px(140.0))
                                            .text_color(p.text_secondary)
                                            .child(l.bind_addr.clone()),
                                    )
                                    .child(
                                        div()
                                            .w(px(80.0))
                                            .text_color(p.text_muted)
                                            .child(l.pid.to_string()),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .text_color(p.text)
                                            .child(l.process_name.clone()),
                                    )
                                    .child(
                                        div().w(px(110.0)).flex().justify_end().child({
                                            let btn = if is_mapped {
                                                self.subtle_btn(("pub-port", idx), "再建一条")
                                            } else {
                                                self.accent_btn(("pub-port", idx), "一键发布")
                                            };
                                            btn.on_click(cx.listener(move |this, _, window, cx| {
                                                this.open_new_proxy_modal(
                                                    &pname,
                                                    Some(port),
                                                    window,
                                                    cx,
                                                );
                                            }))
                                        }),
                                    )
                            })),
                    ),
            )
    }

    // ---------------- 日志页（全宽） ----------------

}
