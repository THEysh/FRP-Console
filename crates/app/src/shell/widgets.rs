use super::*;

impl FrpConsoleApp {
    // ---------------- Argus 风格克制按钮与开关原语 ----------------

    pub(super) fn accent_btn(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
    ) -> Stateful<Div> {
        let p = self.palette();
        div()
            .id(id)
            .px_2p5()
            .py_1()
            .rounded_md()
            .cursor_pointer()
            .bg(p.cyan.opacity(0.16))
            .border_1()
            .border_color(p.cyan.opacity(0.42))
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(p.cyan)
            .hover(move |h| h.bg(p.cyan.opacity(0.24)).border_color(p.cyan.opacity(0.65)))
            .flex()
            .items_center()
            .justify_center()
            .child(label.into())
    }

    pub(super) fn subtle_btn(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
    ) -> Stateful<Div> {
        let p = self.palette();
        div()
            .id(id)
            .px_2p5()
            .py_1()
            .rounded_md()
            .cursor_pointer()
            .bg(p.elevated)
            .border_1()
            .border_color(p.border)
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(p.text_secondary)
            .hover(move |h| h.bg(p.hover).text_color(p.text).border_color(p.border_strong))
            .flex()
            .items_center()
            .justify_center()
            .child(label.into())
    }

    pub(super) fn ghost_btn(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
    ) -> Stateful<Div> {
        let p = self.palette();
        div()
            .id(id)
            .px_2()
            .py_1()
            .rounded_md()
            .cursor_pointer()
            .text_xs()
            .text_color(p.text_secondary)
            .hover(move |h| h.bg(p.elevated).text_color(p.text))
            .flex()
            .items_center()
            .justify_center()
            .child(label.into())
    }

    pub(super) fn danger_btn(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
    ) -> Stateful<Div> {
        let p = self.palette();
        div()
            .id(id)
            .px_2()
            .py_1()
            .rounded_md()
            .cursor_pointer()
            .text_xs()
            .text_color(p.rose)
            .hover(move |h| h.bg(p.rose.opacity(0.14)))
            .flex()
            .items_center()
            .justify_center()
            .child(label.into())
    }

    pub(super) fn toggle_switch(&self, id: impl Into<ElementId>, on: bool) -> Stateful<Div> {
        let p = self.palette();
        div()
            .id(id)
            .w(px(36.0))
            .h(px(20.0))
            .p(px(2.0))
            .rounded_full()
            .cursor_pointer()
            .flex()
            .items_center()
            .when(on, |el| {
                el.bg(p.cyan.opacity(0.85)).justify_end()
            })
            .when(!on, |el| {
                el.bg(p.elevated)
                    .border_1()
                    .border_color(p.border_strong)
                    .justify_start()
            })
            .child(
                div()
                    .size(px(14.0))
                    .rounded_full()
                    .bg(if on { p.canvas } else { p.text_secondary }),
            )
    }

    // ---------------- 全异步后台任务 ----------------


    pub(super) fn render_title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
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
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .size(px(20.0))
                                    .rounded_md()
                                    .bg(rgb(0x0d6efd))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(0xffffff))
                                    .child(">_"),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.text)
                                    .child("FRP Console"),
                            ),
                    )
                    .child(div().w(px(300.0)).child(Input::new(&self.search_input).small()))
                    .child(
                        self.ghost_btn("tb-theme", if self.dark_mode { "浅色" } else { "深色" })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                let next = !this.dark_mode;
                                this.set_dark_mode(next, window, cx);
                            })),
                    ),
            )
    }

    pub(super) fn render_nav_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let pending_list = self.data.pending_caddy_proxies();
        let pending_count = pending_list.len();
        let first_pending_cid = pending_list.first().map(|x| x.connection_id.clone());
        let is_proxy_tab = self.tab == NavTab::Proxies;

        div()
            .h(px(42.0))
            .px_4()
            .bg(p.canvas)
            .border_b_1()
            .border_color(p.border_subtle)
            .flex()
            .items_center()
            .justify_between()
            .child(
                // Argus 图 2 风格：圆角高亮底块选中态
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .children(NavTab::ALL.into_iter().map(|tab| {
                        let active = self.tab == tab;
                        let show_dot = tab == NavTab::Proxies && pending_count > 0;
                        div()
                            .id(("top-tab", tab as usize))
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .text_sm()
                            .when(active, |el| {
                                el.bg(p.elevated)
                                    .border_1()
                                    .border_color(p.border_strong)
                                    .text_color(p.text)
                                    .font_weight(FontWeight::SEMIBOLD)
                            })
                            .when(!active, |el| {
                                el.text_color(p.text_muted)
                                    .hover(|h| h.bg(p.surface).text_color(p.text_secondary))
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.tab = tab;
                                if tab == NavTab::Discovery {
                                    this.trigger_scan_listeners_async(cx);
                                } else if tab == NavTab::Logs {
                                    this.data.refresh_frpc_logs();
                                }
                                cx.notify();
                            }))
                            .child(tab.title())
                            .when(show_dot, |el| {
                                el.child(div().size(px(6.0)).rounded_full().bg(p.amber))
                            })
                    })),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .when_some(first_pending_cid, |el, cid| {
                        el.child(
                            self.accent_btn("nav-sync-caddy", format!("同步 Caddy ({})", pending_count))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.sync_caddy_for_conn(&cid, cx);
                                })),
                        )
                    })
                    .when(is_proxy_tab, |el| {
                        el.child(self.accent_btn("nav-add-proxy", "+ 新增代理").on_click(
                            cx.listener(|this, _, window, cx| {
                                this.open_new_proxy_modal("", None, window, cx);
                            }),
                        ))
                        .child(
                            self.ghost_btn(
                                "toggle-inspector",
                                if self.show_inspector { "收起详情" } else { "展开详情" },
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_inspector = !this.show_inspector;
                                cx.notify();
                            })),
                        )
                    })
                    .when(self.tab == NavTab::Server, |el| {
                        el.child(self.accent_btn("nav-add-srv", "+ 添加服务器").on_click(
                            cx.listener(|this, _, window, cx| {
                                this.open_server_modal(None, window, cx);
                            }),
                        ))
                    }),
            )
    }

    // ---------------- 概览 & 代理映射页 ----------------


}
