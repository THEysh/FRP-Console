use super::*;

impl FrpConsoleApp {
    pub(super) fn open_new_proxy_modal(
        &mut self,
        preset_name: &str,
        preset_port: Option<u16>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.data.settings.connections.is_empty() {
            self.data
                .set_banner(false, "请先在「服务器」页添加一个服务器节点，再创建代理");
            self.tab = NavTab::Server;
            cx.notify();
            return;
        }
        self.editing_proxy_orig = None;
        self.editing_proxy_orig_conn = None;
        self.proxy_conn_id = self
            .data
            .active_conn_filter
            .clone()
            .or_else(|| self.data.settings.connections.first().map(|c| c.id.clone()))
            .unwrap_or_default();
        self.proxy_type = ProxyType::Http;
        self.p_name
            .update(cx, |s, cx| s.set_value(preset_name.to_string(), window, cx));
        self.p_local_ip
            .update(cx, |s, cx| s.set_value("127.0.0.1".to_string(), window, cx));
        self.p_local_port.update(cx, |s, cx| {
            s.set_value(
                preset_port.map(|p| p.to_string()).unwrap_or_default(),
                window,
                cx,
            )
        });
        self.p_target
            .update(cx, |s, cx| s.set_value(String::new(), window, cx));
        self.proxy_auto_sync_caddy = true;
        self.proxy_dns_checking = false;
        self.proxy_dns_result = None;
        self.proxy_modal_error = None;
        self.modal = ActiveModal::ProxyEditor;
        cx.notify();
    }

    /// 从服务器详情页直接为指定节点打开新增代理弹窗（自动预选当前服务器）
    pub(super) fn open_add_proxy_for_conn(
        &mut self,
        conn_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_new_proxy_modal("", None, window, cx);
        self.proxy_conn_id = conn_id.to_string();
        cx.notify();
    }

    pub(super) fn open_edit_proxy_modal(
        &mut self,
        item: ProxyItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editing_proxy_orig = Some(item.name.clone());
        self.editing_proxy_orig_conn = Some(item.connection_id.clone());
        self.proxy_conn_id = item.connection_id.clone();
        self.proxy_type = item.proxy_type.clone();
        self.p_name
            .update(cx, |s, cx| s.set_value(item.name.clone(), window, cx));
        self.p_local_ip
            .update(cx, |s, cx| s.set_value(item.local_ip.clone(), window, cx));
        self.p_local_port
            .update(cx, |s, cx| s.set_value(item.local_port.to_string(), window, cx));
        let target_val = match item.proxy_type {
            ProxyType::Http | ProxyType::Https => item.custom_domains.join(", "),
            ProxyType::Tcp | ProxyType::Udp => item
                .remote_port
                .map(|p| p.to_string())
                .unwrap_or_default(),
        };
        self.p_target
            .update(cx, |s, cx| s.set_value(target_val, window, cx));
        self.proxy_auto_sync_caddy = true;
        self.proxy_dns_checking = false;
        self.proxy_dns_result = None;
        self.proxy_modal_error = None;
        self.modal = ActiveModal::ProxyEditor;
        cx.notify();
    }

    pub(super) fn trigger_modal_dns_check(&mut self, domain: String, expected_host: String, cx: &mut Context<Self>) {
        let trimmed = domain.trim().to_string();
        if trimmed.is_empty() {
            self.data.set_banner(false, "请先输入域名再检测 DNS");
            cx.notify();
            return;
        }
        self.proxy_dns_checking = true;
        self.proxy_dns_result = None;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let dom_bg = trimmed.clone();
            let host_bg = expected_host.clone();
            let res = cx
                .background_executor()
                .spawn(async move { check_domain_dns(&dom_bg, &host_bg) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.proxy_dns_checking = false;
                this.proxy_dns_result = Some((trimmed, res));
                cx.notify();
            });
        })
        .detach();
    }

    /// 从已有域名代理中推断用户常用的根域名后缀（例如 `finder.theysh.cn` → `theysh.cn`）
    pub(super) fn infer_recent_root_domain(&self) -> Option<String> {
        for p in &self.data.proxies {
            for d in &p.custom_domains {
                let parts: Vec<&str> = d.trim().split('.').collect();
                if parts.len() >= 3 && !d.contains('*') {
                    return Some(parts[1..].join("."));
                }
            }
        }
        None
    }

    pub(super) fn submit_proxy_modal(&mut self, cx: &mut Context<Self>) {
        let name = self.p_name.read(cx).value().trim().to_string();
        let local_ip_raw = self.p_local_ip.read(cx).value().trim().to_string();
        let local_ip = if local_ip_raw.is_empty() {
            "127.0.0.1".to_string()
        } else {
            local_ip_raw
        };
        let local_port: u16 = self.p_local_port.read(cx).value().trim().parse().unwrap_or(0);
        let target_raw = self.p_target.read(cx).value().trim().to_string();

        let (remote_port, custom_domains) = match self.proxy_type {
            ProxyType::Tcp | ProxyType::Udp => (target_raw.parse::<u16>().ok(), vec![]),
            ProxyType::Http | ProxyType::Https => {
                let doms: Vec<String> = target_raw
                    .split([',', '，', ' '])
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                (None, doms)
            }
        };

        let cfg = ProxyConfig {
            name,
            proxy_type: self.proxy_type.clone(),
            local_ip,
            local_port,
            remote_port,
            custom_domains: custom_domains.clone(),
            use_compression: true,
        };
        // 校验失败时保留弹窗与所有已填内容，在弹窗内直接高亮错误提示，避免用户白填
        if let Err(e) = cfg.validate() {
            self.proxy_modal_error = Some(e.to_string());
            cx.notify();
            return;
        }
        let cid = self.proxy_conn_id.clone();
        let Some(target_conn) = self
            .data
            .settings
            .connections
            .iter()
            .find(|c| c.id == cid)
        else {
            self.proxy_modal_error = Some("目标服务器节点不存在，请先在「服务器」页添加节点".into());
            cx.notify();
            return;
        };

        let orig = self.editing_proxy_orig.clone();
        let orig_conn = self.editing_proxy_orig_conn.clone();
        let is_moving_conn = orig_conn.as_deref().is_some_and(|oc| oc != cid);
        let exclude_name = if is_moving_conn { None } else { orig.as_deref() };
        if self
            .data
            .has_duplicate_proxy_name(&cid, &cfg.name, exclude_name)
        {
            self.proxy_modal_error = Some(format!(
                "节点「{}」下已存在同名代理「{}」，请更换名称",
                target_conn.name, cfg.name
            ));
            cx.notify();
            return;
        }
        let should_auto_sync = self.proxy_auto_sync_caddy
            && matches!(self.proxy_type, ProxyType::Http | ProxyType::Https)
            && custom_domains.iter().any(|d| !d.contains('*'))
            && target_conn.gateway_mode == GatewayMode::ManagedCaddy;

        self.proxy_modal_error = None;
        if is_moving_conn
            && let (Some(old_cid), Some(old_name)) = (orig_conn.as_deref(), orig.as_deref())
        {
            self.data.delete_proxy(old_cid, old_name);
            self.data.save_proxy(&cid, cfg, None);
        } else {
            self.data.save_proxy(&cid, cfg, orig.as_deref());
        }
        self.modal = ActiveModal::None;
        if should_auto_sync {
            self.sync_caddy_for_conn(&cid, cx);
        } else {
            cx.notify();
        }
    }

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


    pub(super) fn render_modal(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.palette();
        match &self.modal {
            ActiveModal::None => None,
            ActiveModal::ProxyEditor => {
                let is_domain = matches!(self.proxy_type, ProxyType::Http | ProxyType::Https);
                let target_conn = self
                    .data
                    .settings
                    .connections
                    .iter()
                    .find(|c| c.id == self.proxy_conn_id)
                    .or_else(|| self.data.settings.connections.first());
                let target_host = target_conn
                    .map(|c| c.host.clone())
                    .unwrap_or_else(|| "服务器IP".into());
                let is_managed_caddy =
                    target_conn.is_some_and(|c| c.gateway_mode == GatewayMode::ManagedCaddy);
                let is_gateway_https = target_conn.is_some_and(|c| {
                    matches!(
                        c.gateway_mode,
                        GatewayMode::ManagedCaddy | GatewayMode::ExternalGateway
                    )
                });
                let vhost_http_port = target_conn.map(|c| c.vhost_http_port).unwrap_or(8080);

                let cur_name = self.p_name.read(cx).value().trim().to_string();
                let cur_ip = {
                    let s = self.p_local_ip.read(cx).value().trim().to_string();
                    if s.is_empty() { "127.0.0.1".into() } else { s }
                };
                let cur_lport = self.p_local_port.read(cx).value().trim().to_string();
                let cur_target = self.p_target.read(cx).value().trim().to_string();

                // 推断常用根域名，辅助一键补全子域名（如 jellyfin.theysh.cn）
                let suggested_domain: Option<String> = if is_domain && cur_target.is_empty() {
                    self.infer_recent_root_domain().map(|root| {
                        let sub = cur_name
                            .chars()
                            .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
                            .collect::<String>()
                            .to_ascii_lowercase();
                        if sub.is_empty() {
                            format!("app.{}", root)
                        } else {
                            format!("{}.{}", sub, root)
                        }
                    })
                } else {
                    None
                };

                // 实时公网访问地址预览
                let preview_text = if is_domain {
                    let first_dom = cur_target
                        .split([',', '，', ' '])
                        .find(|s| !s.trim().is_empty())
                        .unwrap_or("your-domain.com");
                    let scheme = if is_gateway_https || self.proxy_type == ProxyType::Https {
                        "https"
                    } else {
                        "http"
                    };
                    let port_suffix = if !is_gateway_https && scheme == "http" && vhost_http_port != 80 {
                        format!(":{}", vhost_http_port)
                    } else {
                        String::new()
                    };
                    format!(
                        "{}://{}{}  →  {}:{}",
                        scheme,
                        first_dom,
                        port_suffix,
                        cur_ip,
                        if cur_lport.is_empty() { "端口" } else { &cur_lport }
                    )
                } else {
                    let rp = if cur_target.is_empty() {
                        "远端端口"
                    } else {
                        &cur_target
                    };
                    format!(
                        "{}:{}  →  {}:{}",
                        target_host,
                        rp,
                        cur_ip,
                        if cur_lport.is_empty() { "端口" } else { &cur_lport }
                    )
                };

                let host_for_copy = target_host.clone();
                let host_for_dns = target_host.clone();
                let domain_for_dns = cur_target
                    .split([',', '，', ' '])
                    .find(|s| !s.trim().is_empty())
                    .unwrap_or("")
                    .to_string();
                let lport_for_copy = cur_lport.clone();

                // 识别常见非网页 TCP 协议端口，防止误选 HTTP/HTTPS 导致 502 公网异常
                let non_http_port_hint: Option<&'static str> = if is_domain {
                    match cur_lport.parse::<u16>().ok() {
                        Some(3389) => Some("3389 是 Windows 远程桌面 (RDP) 协议，无法走 HTTP/HTTPS，请改用「TCP · 端口直连」（域名可直接用 域名:远端端口 连接）"),
                        Some(22) => Some("22 是 SSH 协议，无法走 HTTP/HTTPS，请改用「TCP · 端口直连」"),
                        Some(3306) => Some("3306 是 MySQL 数据库协议，请改用「TCP · 端口直连」"),
                        Some(5432) => Some("5432 是 PostgreSQL 数据库协议，请改用「TCP · 端口直连」"),
                        Some(6379) => Some("6379 是 Redis 协议，请改用「TCP · 端口直连」"),
                        Some(27017) => Some("27017 是 MongoDB 协议，请改用「TCP · 端口直连」"),
                        _ => None,
                    }
                } else {
                    None
                };

                Some(
                    div()
                        .id("modal-proxy-backdrop")
                        .occlude()
                        .absolute()
                        .inset_0()
                        .bg(hsla(0.0, 0.0, 0.0, 0.56))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                        .on_scroll(|_, _, cx| cx.stop_propagation())
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .id("modal-proxy-card")
                                .w(px(520.0))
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
                                        .text_base()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(p.text)
                                        .child(if self.editing_proxy_orig.is_some() {
                                            "编辑代理映射"
                                        } else {
                                            "新增代理映射"
                                        }),
                                )
                                .when(self.data.settings.connections.len() > 1, |el| {
                                    el.child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(p.text_muted)
                                                    .child("所属服务器节点"),
                                            )
                                            .child(div().flex().flex_wrap().gap_1().children(
                                                self.data.settings.connections.iter().enumerate().map(
                                                    |(i, c)| {
                                                        let cid = c.id.clone();
                                                        let active = self.proxy_conn_id == c.id;
                                                        let b = if active {
                                                            self.accent_btn(("pm-srv", i), c.name.clone())
                                                        } else {
                                                            self.subtle_btn(("pm-srv", i), c.name.clone())
                                                        };
                                                        b.on_click(cx.listener(move |this, _, _, cx| {
                                                            this.proxy_conn_id = cid.clone();
                                                            this.proxy_dns_result = None;
                                                            cx.notify();
                                                        }))
                                                    },
                                                ),
                                            )),
                                    )
                                })
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1p5()
                                        .child(div().flex().items_center().gap_1p5().children(
                                            [
                                                ProxyType::Http,
                                                ProxyType::Https,
                                                ProxyType::Tcp,
                                                ProxyType::Udp,
                                            ]
                                            .into_iter()
                                            .enumerate()
                                            .map(|(i, pt)| {
                                                let active = self.proxy_type == pt;
                                                let pt_c = pt.clone();
                                                let label = match pt {
                                                    ProxyType::Http => "HTTP · 域名",
                                                    ProxyType::Https => "HTTPS · 域名",
                                                    ProxyType::Tcp => "TCP · 端口直连",
                                                    ProxyType::Udp => "UDP · 端口",
                                                };
                                                let b = if active {
                                                    self.accent_btn(("pt-btn", i), label)
                                                } else {
                                                    self.subtle_btn(("pt-btn", i), label)
                                                };
                                                b.on_click(cx.listener(move |this, _, window, cx| {
                                                    let was_domain = matches!(
                                                        this.proxy_type,
                                                        ProxyType::Http | ProxyType::Https
                                                    );
                                                    let now_domain = matches!(
                                                        pt_c,
                                                        ProxyType::Http | ProxyType::Https
                                                    );
                                                    if was_domain != now_domain {
                                                        let cur = this
                                                            .p_target
                                                            .read(cx)
                                                            .value()
                                                            .trim()
                                                            .to_string();
                                                        let mismatch = if now_domain {
                                                            cur.parse::<u16>().is_ok()
                                                        } else {
                                                            !cur.is_empty()
                                                                && cur.parse::<u16>().is_err()
                                                        };
                                                        if mismatch {
                                                            this.p_target.update(cx, |s, cx| {
                                                                s.set_value(
                                                                    String::new(),
                                                                    window,
                                                                    cx,
                                                                );
                                                            });
                                                        }
                                                    }
                                                    this.proxy_type = pt_c.clone();
                                                    this.proxy_dns_result = None;
                                                    this.proxy_modal_error = None;
                                                    cx.notify();
                                                }))
                                            }),
                                        ))
                                        .child(
                                            div()
                                                .px_2p5()
                                                .py_1p5()
                                                .rounded_md()
                                                .bg(p.surface_alt)
                                                .border_1()
                                                .border_color(p.border_subtle)
                                                .text_xs()
                                                .text_color(p.text_secondary)
                                                .child(if is_domain {
                                                    "域名访问：适合网站 / 面板 / Jellyfin，自动走服务器 443 HTTPS 证书。若没有域名请直接切换到「TCP · 端口直连」。"
                                                } else {
                                                    "端口直连：无需域名与备案，直接通过 服务器IP:远端端口 访问（本地网页、SSH、远程桌面、游戏服均通用）。"
                                                }),
                                        )
                                        .when_some(non_http_port_hint, |col, hint| {
                                            col.child(
                                                div()
                                                    .px_2p5()
                                                    .py_2()
                                                    .rounded_md()
                                                    .bg(p.amber.opacity(0.12))
                                                    .border_1()
                                                    .border_color(p.amber.opacity(0.45))
                                                    .flex()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap_2()
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .text_xs()
                                                            .text_color(p.amber)
                                                            .child(hint),
                                                    )
                                                    .child(
                                                        self.accent_btn(
                                                            "switch-to-tcp-hint",
                                                            "切为 TCP",
                                                        )
                                                        .on_click(cx.listener(
                                                            |this, _, window, cx| {
                                                                let cur = this
                                                                    .p_target
                                                                    .read(cx)
                                                                    .value()
                                                                    .trim()
                                                                    .to_string();
                                                                if !cur.is_empty()
                                                                    && cur.parse::<u16>().is_err()
                                                                {
                                                                    this.p_target.update(
                                                                        cx,
                                                                        |s, cx| {
                                                                            s.set_value(
                                                                                String::new(),
                                                                                window,
                                                                                cx,
                                                                            );
                                                                        },
                                                                    );
                                                                }
                                                                this.proxy_type = ProxyType::Tcp;
                                                                this.proxy_dns_result = None;
                                                                this.proxy_modal_error = None;
                                                                cx.notify();
                                                            },
                                                        )),
                                                    ),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(div().text_xs().text_color(p.text_muted).child("代理名称"))
                                        .child(Input::new(&self.p_name).small()),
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
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(p.text_muted)
                                                        .child("本地 IP"),
                                                )
                                                .child(Input::new(&self.p_local_ip).small()),
                                        )
                                        .child(
                                            div()
                                                .w(px(150.0))
                                                .flex()
                                                .flex_col()
                                                .gap_1()
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(p.text_muted)
                                                        .child("本地端口"),
                                                )
                                                .child(Input::new(&self.p_local_port).small()),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1p5()
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .child(div().text_xs().text_color(p.text_muted).child(
                                                    if is_domain {
                                                        "绑定域名"
                                                    } else {
                                                        "公网远端端口（1~65535）"
                                                    },
                                                ))
                                                .when(!is_domain && !lport_for_copy.is_empty(), |row| {
                                                    let lp = lport_for_copy.clone();
                                                    row.child(
                                                        self.ghost_btn("pm-same-port", format!("同本地端口 ({})", lp))
                                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                                this.p_target.update(cx, |s, cx| {
                                                                    s.set_value(lp.clone(), window, cx);
                                                                });
                                                                cx.notify();
                                                            })),
                                                    )
                                                })
                                                .when_some(suggested_domain, |row, dom| {
                                                    row.child(
                                                        self.ghost_btn("pm-fill-dom", format!("填入 {}", dom))
                                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                                this.p_target.update(cx, |s, cx| {
                                                                    s.set_value(dom.clone(), window, cx);
                                                                });
                                                                cx.notify();
                                                            })),
                                                    )
                                                }),
                                        )
                                        .child(Input::new(&self.p_target).small())
                                        .when(is_domain, |box_el| {
                                            box_el.child(
                                                div()
                                                    .p_2p5()
                                                    .rounded_md()
                                                    .bg(p.surface_alt)
                                                    .border_1()
                                                    .border_color(p.border_subtle)
                                                    .flex()
                                                    .flex_col()
                                                    .gap_1p5()
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .items_center()
                                                            .justify_between()
                                                            .gap_2()
                                                            .child(
                                                                div()
                                                                    .text_xs()
                                                                    .text_color(p.text_secondary)
                                                                    .child(format!(
                                                                        "请先将域名 A 记录指向 {}",
                                                                        target_host
                                                                    )),
                                                            )
                                                            .child(
                                                                div()
                                                                    .flex()
                                                                    .items_center()
                                                                    .gap_1()
                                                                    .child(
                                                                        self.subtle_btn("pm-copy-ip", "复制 IP")
                                                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                                                cx.write_to_clipboard(
                                                                                    ClipboardItem::new_string(host_for_copy.clone()),
                                                                                );
                                                                                this.data.set_banner(
                                                                                    true,
                                                                                    format!("已复制服务器 IP {}", host_for_copy),
                                                                                );
                                                                                cx.notify();
                                                                            })),
                                                                    )
                                                                    .child(
                                                                        self.accent_btn(
                                                                            "pm-check-dns",
                                                                            if self.proxy_dns_checking {
                                                                                "检测中…"
                                                                            } else {
                                                                                "检测 DNS"
                                                                            },
                                                                        )
                                                                        .on_click(cx.listener(move |this, _, _, cx| {
                                                                            this.trigger_modal_dns_check(
                                                                                domain_for_dns.clone(),
                                                                                host_for_dns.clone(),
                                                                                cx,
                                                                            );
                                                                        })),
                                                                    ),
                                                            ),
                                                    )
                                                    .when_some(self.proxy_dns_result.clone(), |el, (dom, res)| {
                                                        let (fg, text) = match res {
                                                            DnsCheckResult::Matched { resolved_ips } => (
                                                                p.emerald,
                                                                format!(
                                                                    "✓ {} DNS 已生效（解析到 {}）",
                                                                    dom,
                                                                    resolved_ips.join(", ")
                                                                ),
                                                            ),
                                                            DnsCheckResult::Mismatch {
                                                                resolved_ips,
                                                                expected_ip,
                                                            } => (
                                                                p.rose,
                                                                format!(
                                                                    "✗ DNS 指向错误：当前解析到 {}，应指向 {}（否则域名不生效且无法出证）",
                                                                    resolved_ips.join(", "),
                                                                    expected_ip
                                                                ),
                                                            ),
                                                            DnsCheckResult::NotResolved { .. } => (
                                                                p.amber,
                                                                format!(
                                                                    "⚠ 未查到 {} 的 A 记录，请先在域名服务商添加解析再等待生效",
                                                                    dom
                                                                ),
                                                            ),
                                                        };
                                                        el.child(
                                                            div()
                                                                .text_xs()
                                                                .font_weight(FontWeight::MEDIUM)
                                                                .text_color(fg)
                                                                .child(text),
                                                        )
                                                    }),
                                            )
                                        })
                                        .when(!is_domain, |box_el| {
                                            box_el.child(
                                                div()
                                                    .text_xs()
                                                    .text_color(p.text_muted)
                                                    .child("提示：若公网无法访问，请检查云服务器安全组是否放行该远端端口"),
                                            )
                                        }),
                                )
                                .when(is_domain && is_managed_caddy, |el| {
                                    el.child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .px_2p5()
                                            .py_1p5()
                                            .rounded_md()
                                            .bg(p.surface_alt)
                                            .border_1()
                                            .border_color(p.border_subtle)
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(p.text_secondary)
                                                    .child("保存后自动同步到服务器 Caddy（一步完成 HTTPS 出证）"),
                                            )
                                            .child(
                                                self.toggle_switch("pm-auto-caddy", self.proxy_auto_sync_caddy)
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.proxy_auto_sync_caddy =
                                                            !this.proxy_auto_sync_caddy;
                                                        cx.notify();
                                                    })),
                                            ),
                                    )
                                })
                                .child(
                                    div()
                                        .px_2p5()
                                        .py_2()
                                        .rounded_md()
                                        .bg(p.cyan.opacity(0.08))
                                        .border_1()
                                        .border_color(p.cyan.opacity(0.28))
                                        .flex()
                                        .flex_col()
                                        .gap_0p5()
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(p.text_muted)
                                                .child("公网访问预览"),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(p.cyan)
                                                .child(preview_text),
                                        ),
                                )
                                .when_some(self.proxy_modal_error.clone(), |el, err| {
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
                                        .pt_1()
                                        .flex()
                                        .justify_end()
                                        .gap_2()
                                        .child(self.subtle_btn("pm-cancel", "取消").on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.proxy_modal_error = None;
                                                this.modal = ActiveModal::None;
                                                cx.notify();
                                            }),
                                        ))
                                        .child(self.accent_btn("pm-save", "保存代理").on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.submit_proxy_modal(cx);
                                            }),
                                        )),
                                ),
                        )
                        .into_any_element(),
                )
            }
            ActiveModal::ServerEditor => Some(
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
                    .into_any_element(),
            ),
        }
    }

}
