use super::*;

impl FrpConsoleApp {
    pub(super) fn open_server_modal(
        &mut self,
        existing: Option<ServerConnection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(c) = existing {
            self.editing_server_id = Some(c.id.clone());
            self.s_name
                .update(cx, |s, cx| s.set_value(c.name.clone(), window, cx));
            self.s_host
                .update(cx, |s, cx| s.set_value(c.host.clone(), window, cx));
            self.s_ssh_port
                .update(cx, |s, cx| s.set_value(c.ssh_port.to_string(), window, cx));
            self.s_ssh_user
                .update(cx, |s, cx| s.set_value(c.ssh_user.clone(), window, cx));
            self.s_ssh_pass
                .update(cx, |s, cx| s.set_value(String::new(), window, cx));
            self.s_frp_port
                .update(cx, |s, cx| s.set_value(c.frp_port.to_string(), window, cx));
            self.s_token
                .update(cx, |s, cx| s.set_value(c.auth_token.clone(), window, cx));
        } else {
            self.editing_server_id = None;
            self.s_name
                .update(cx, |s, cx| s.set_value(String::new(), window, cx));
            self.s_host
                .update(cx, |s, cx| s.set_value(String::new(), window, cx));
            self.s_ssh_port
                .update(cx, |s, cx| s.set_value("22".to_string(), window, cx));
            self.s_ssh_user
                .update(cx, |s, cx| s.set_value("root".to_string(), window, cx));
            self.s_ssh_pass
                .update(cx, |s, cx| s.set_value(String::new(), window, cx));
            self.s_frp_port
                .update(cx, |s, cx| s.set_value(String::new(), window, cx));
            self.s_token
                .update(cx, |s, cx| s.set_value(String::new(), window, cx));
        }
        self.server_modal_error = None;
        self.modal = ActiveModal::ServerEditor;
        cx.notify();
    }

    pub(super) fn submit_server_modal(&mut self, cx: &mut Context<Self>) {
        let host_raw = self.s_host.read(cx).value().trim().to_string();
        let host = host_raw
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .trim_end_matches('/')
            .to_string();
        if host.is_empty() || host.contains(char::is_whitespace) {
            self.server_modal_error = Some("服务器地址无效，请填写公网 IP 或域名（不含空格）".into());
            cx.notify();
            return;
        }
        let ssh_port_raw = self.s_ssh_port.read(cx).value().trim().to_string();
        let ssh_port: u16 = if ssh_port_raw.is_empty() {
            22
        } else {
            match ssh_port_raw.parse::<u16>() {
                Ok(p) if p > 0 => p,
                _ => {
                    self.server_modal_error = Some("SSH 端口必须是 1~65535 之间的数字".into());
                    cx.notify();
                    return;
                }
            }
        };
        let frp_port_raw = self.s_frp_port.read(cx).value().trim().to_string();
        let frp_port: u16 = if frp_port_raw.is_empty() {
            7000
        } else {
            match frp_port_raw.parse::<u16>() {
                Ok(p) if p > 0 => p,
                _ => {
                    self.server_modal_error = Some("FRP 端口必须是 1~65535 之间的数字".into());
                    cx.notify();
                    return;
                }
            }
        };
        self.server_modal_error = None;
        let name_raw = self.s_name.read(cx).value().trim().to_string();
        let name = if name_raw.is_empty() {
            host.clone()
        } else {
            name_raw
        };
        let ssh_user_raw = self.s_ssh_user.read(cx).value().trim().to_string();
        let ssh_user = if ssh_user_raw.is_empty() {
            "root".to_string()
        } else {
            ssh_user_raw
        };
        let ssh_pass = self.s_ssh_pass.read(cx).value().to_string();
        let auth_token = self.s_token.read(cx).value().trim().to_string();

        let existing = self.editing_server_id.as_ref().and_then(|id| {
            self.data
                .settings
                .connections
                .iter()
                .find(|c| &c.id == id)
                .cloned()
        });

        // 网关模式不再预选：新建时默认 None，连接体检后由服务器真实状态自动识别与引导
        let conn = ServerConnection {
            id: existing.as_ref().map(|c| c.id.clone()).unwrap_or_default(),
            name,
            host,
            ssh_port,
            ssh_user,
            frp_port,
            auth_token,
            admin_port: existing.as_ref().map(|c| c.admin_port).unwrap_or(7400),
            admin_user: existing
                .as_ref()
                .map(|c| c.admin_user.clone())
                .unwrap_or_else(|| "admin".into()),
            admin_password: existing
                .as_ref()
                .map(|c| c.admin_password.clone())
                .unwrap_or_else(|| "frp-console-v2".into()),
            vhost_http_port: existing.as_ref().map(|c| c.vhost_http_port).unwrap_or(8080),
            gateway_mode: existing
                .as_ref()
                .map(|c| c.gateway_mode.clone())
                .unwrap_or(GatewayMode::None),
            caddy_synced_domains: existing
                .as_ref()
                .map(|c| c.caddy_synced_domains.clone())
                .unwrap_or_default(),
            enabled: true,
            tunnel_running: existing.as_ref().map(|c| c.tunnel_running).unwrap_or(false),
        };

        let saved_id = self.data.add_or_update_connection(
            conn,
            if ssh_pass.is_empty() {
                None
            } else {
                Some(ssh_pass)
            },
        );
        if let Some(idx) = self
            .data
            .settings
            .connections
            .iter()
            .position(|c| c.id == saved_id)
        {
            self.selected_server_idx = Some(idx);
        }
        self.modal = ActiveModal::None;
        if read_ssh_secret(&saved_id).is_some() {
            self.inspect_gateway_for_conn(&saved_id, cx);
        }
        cx.notify();
    }

    // ---------------- 顶部 TitleBar & Argus 圆角 Tab 栏 ----------------


    pub(super) fn render_server_modal(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
                div()
                    .id("modal-server-backdrop")
                    .occlude()
                    .absolute()
                    .inset_0()
                    .bg(hsla(0.0, 0.0, 0.0, 0.58))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                    .on_scroll(|_, _, cx| cx.stop_propagation())
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .id("modal-server-card")
                            .w(px(480.0))
                            .max_h(relative(0.92))
                            .overflow_y_scroll()
                            .p_5()
                            .rounded_xl()
                            .bg(p.surface)
                            .border_1()
                            .border_color(p.border_strong)
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .text_base()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(p.text)
                                            .child(if self.editing_server_id.is_some() {
                                                "编辑服务器节点"
                                            } else {
                                                "添加服务器节点"
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(p.text_muted)
                                            .child("只需填写 IP 与 SSH 凭据；连接后自动读取 frps 配置并探测 80/443 网关状态"),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex_1()
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .child(div().text_xs().text_color(p.text_muted).child("节点名称"))
                                            .child(Input::new(&self.s_name).small()),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .child(div().text_xs().text_color(p.text_muted).child("服务器地址 *"))
                                            .child(Input::new(&self.s_host).small()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .child(
                                        div()
                                            .w(px(86.0))
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .child(div().text_xs().text_color(p.text_muted).child("SSH 端口"))
                                            .child(Input::new(&self.s_ssh_port).small()),
                                    )
                                    .child(
                                        div()
                                            .w(px(100.0))
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .child(div().text_xs().text_color(p.text_muted).child("SSH 用户"))
                                            .child(Input::new(&self.s_ssh_user).small()),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .child(div().text_xs().text_color(p.text_muted).child("SSH 密码（DPAPI 加密）"))
                                            .child(Input::new(&self.s_ssh_pass).small()),
                                    ),
                            )
                            .child(
                                div()
                                    .pt_2()
                                    .border_t_1()
                                    .border_color(p.border_subtle)
                                    .flex()
                                    .gap_2()
                                    .child(
                                        div()
                                            .w(px(130.0))
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .child(div().text_xs().text_color(p.text_muted).child("FRP 端口（可选）"))
                                            .child(Input::new(&self.s_frp_port).small()),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .child(div().text_xs().text_color(p.text_muted).child("frps Token（可选）"))
                                            .child(Input::new(&self.s_token).small()),
                                    ),
                            )
                            .when_some(self.server_modal_error.clone(), |el, err| {
                                el.child(
                                    div()
                                        .px_2p5()
                                        .py_2()
                                        .rounded_md()
                                        .bg(p.rose.opacity(0.12))
                                        .border_1()
                                        .border_color(p.rose.opacity(0.45))
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(p.rose)
                                        .child(format!("无法保存：{}", err)),
                                )
                            })
                            .child(
                                div()
                                    .pt_2()
                                    .flex()
                                    .justify_end()
                                    .gap_2()
                                    .child(self.subtle_btn("sm-cancel", "取消").on_click(
                                        cx.listener(|this, _, _, cx| {
                                            this.server_modal_error = None;
                                            this.modal = ActiveModal::None;
                                            cx.notify();
                                        }),
                                    ))
                                    .child(self.accent_btn("sm-save", "保存并自动体检").on_click(
                                        cx.listener(|this, _, _, cx| {
                                            this.submit_server_modal(cx);
                                        }),
                                    )),
                            ),
                    )
                    .into_any_element()
    }
}
