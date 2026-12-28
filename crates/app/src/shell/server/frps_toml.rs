use super::super::*;

impl FrpConsoleApp {
    pub(super) fn render_server_frps_toml_tab(
        &self,
        c: &ServerConnection,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let report = self.data.server_reports.get(&c.id).cloned();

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
}
