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

    pub(super) fn render_modal(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        match &self.modal {
            ActiveModal::None => None,
            ActiveModal::ProxyEditor => Some(self.render_proxy_modal(cx)),
            ActiveModal::ServerEditor => Some(self.render_server_modal(cx)),
        }
    }

}
