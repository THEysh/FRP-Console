use super::*;

impl FrpConsoleApp {
    pub(super) fn trigger_health_check_async(&mut self, cx: &mut Context<Self>) {
        self.data.rebuild_proxy_items();
        let conns = self.data.settings.connections.clone();
        let proxies = self.data.proxies.clone();
        self.busy_task = Some("正在执行三层健康探测…".into());
        cx.notify();

        cx.spawn(async move |this, cx| {
            let results = cx
                .background_executor()
                .spawn(async move { probe_all_in_background(conns, proxies) })
                .await;
            let _ = this.update(cx, |this, cx| {
                apply_health_results(&mut this.data.proxies, &results);
                record_health_sample(&mut this.data);
                this.busy_task = None;
                this.data.set_banner(true, "三层健康探测已完成");
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn trigger_scan_listeners_async(&mut self, cx: &mut Context<Self>) {
        self.busy_task = Some("正在扫描本机监听端口…".into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let list = cx
                .background_executor()
                .spawn(async move { scan_listening_ports() })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.data.listeners = list;
                this.busy_task = None;
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn sync_caddy_for_conn(&mut self, conn_id: &str, cx: &mut Context<Self>) {
        let Some(conn) = self
            .data
            .settings
            .connections
            .iter()
            .find(|c| c.id == conn_id)
            .cloned()
        else {
            return;
        };
        let Some(password) = read_ssh_secret(&conn.id) else {
            self.data.set_banner(
                false,
                format!("「{}」尚未保存 SSH 密码，请编辑节点填入密码后再同步", conn.name),
            );
            cx.notify();
            return;
        };
        let routes = collect_caddy_routes(&conn, &self.data.proxies);
        if routes.is_empty() {
            self.data.set_banner(
                false,
                format!("「{}」当前没有可同步的 HTTP/HTTPS 域名，已拒绝清空远端 Caddy 配置", conn.name),
            );
            cx.notify();
            return;
        }
        self.busy_task = Some(format!("正在同步「{}」Caddy 域名…", conn.name));
        cx.notify();

        cx.spawn(async move |this, cx| {
            let conn_bg = conn.clone();
            let res = cx
                .background_executor()
                .spawn(async move { sync_caddy_over_ssh(&conn_bg, &password, &routes) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.busy_task = None;
                match res {
                    Ok(outcome) => {
                        this.data.mark_caddy_synced(&conn.id, outcome.domains.clone());
                        let removed_hint = if outcome.removed.is_empty() {
                            String::new()
                        } else {
                            format!(
                                "；已移除 {} 个旧域名（{}）",
                                outcome.removed.len(),
                                outcome.removed.join("、")
                            )
                        };
                        this.data.set_banner(
                            true,
                            format!(
                                "已同步 {} 个域名到「{}」Caddy（{}）{}，约 5~10 秒自动出证",
                                outcome.domains.len(),
                                conn.name,
                                outcome.domains.join("、"),
                                removed_hint
                            ),
                        );
                    }
                    Err(e) => {
                        this.data
                            .set_banner(false, format!("同步「{}」Caddy 失败: {}", conn.name, e));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn spawn_remote_op_poller(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
                let keep_going = this
                    .update(cx, |this, cx| {
                        if this.remote_op.is_some() {
                            cx.notify();
                            true
                        } else {
                            false
                        }
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn install_caddy_for_conn(&mut self, conn_id: &str, cx: &mut Context<Self>) {
        if self.remote_op.is_some() {
            self.data.set_banner(false, "已有远端部署/卸载任务正在执行，请稍候");
            cx.notify();
            return;
        }
        let Some(conn) = self
            .data
            .settings
            .connections
            .iter()
            .find(|c| c.id == conn_id)
            .cloned()
        else {
            return;
        };
        let Some(password) = read_ssh_secret(&conn.id) else {
            self.data.set_banner(
                false,
                format!("「{}」尚未保存 SSH 密码，请先编辑服务器填入密码", conn.name),
            );
            cx.notify();
            return;
        };
        let routes = collect_caddy_routes(&conn, &self.data.proxies);
        let prog = std::sync::Arc::new(RemoteOpProgress::new(
            conn.id.clone(),
            format!("安装并配置 Caddy · {}", conn.name),
            4,
        ));
        self.remote_op = Some(prog.clone());
        self.pending_uninstall = None;
        self.busy_task = Some(format!("正在为「{}」安装并配置 Caddy…", conn.name));
        self.spawn_remote_op_poller(cx);
        cx.notify();

        cx.spawn(async move |this, cx| {
            let conn_bg = conn.clone();
            let prog_bg = prog.clone();
            let res = cx
                .background_executor()
                .spawn(async move {
                    install_caddy_over_ssh_with_progress(&conn_bg, &password, &routes, Some(prog_bg))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.remote_op = None;
                this.busy_task = None;
                match res {
                    Ok(domains) => {
                        this.data.mark_caddy_synced(&conn.id, domains.clone());
                        this.data.set_banner(
                            true,
                            format!(
                                "「{}」Caddy 一键安装完成，已同步 {} 个域名",
                                conn.name,
                                domains.len()
                            ),
                        );
                        this.inspect_gateway_for_conn(&conn.id, cx);
                    }
                    Err(e) => {
                        this.data.set_banner(false, format!("安装 Caddy 失败: {}", e));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn uninstall_caddy_for_conn(&mut self, conn_id: &str, cx: &mut Context<Self>) {
        if self.remote_op.is_some() {
            self.data.set_banner(false, "已有远端部署/卸载任务正在执行，请稍候");
            cx.notify();
            return;
        }
        let Some(conn) = self
            .data
            .settings
            .connections
            .iter()
            .find(|c| c.id == conn_id)
            .cloned()
        else {
            return;
        };
        let Some(password) = read_ssh_secret(&conn.id) else {
            self.data.set_banner(
                false,
                format!("「{}」尚未保存 SSH 密码，请先编辑服务器填入密码", conn.name),
            );
            cx.notify();
            return;
        };
        let prog = std::sync::Arc::new(RemoteOpProgress::new(
            conn.id.clone(),
            format!("彻底卸载 Caddy · {}", conn.name),
            3,
        ));
        self.remote_op = Some(prog.clone());
        self.pending_uninstall = None;
        self.busy_task = Some(format!("正在从「{}」卸载 Caddy…", conn.name));
        self.spawn_remote_op_poller(cx);
        cx.notify();

        cx.spawn(async move |this, cx| {
            let conn_bg = conn.clone();
            let prog_bg = prog.clone();
            let res = cx
                .background_executor()
                .spawn(async move {
                    uninstall_caddy_over_ssh_with_progress(&conn_bg, &password, Some(prog_bg))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.remote_op = None;
                this.busy_task = None;
                match res {
                    Ok(()) => {
                        this.data.clear_managed_caddy(&conn.id);
                        this.data.set_banner(
                            true,
                            format!("「{}」已彻底卸载 Caddy 并清理托管配置，正在刷新体检…", conn.name),
                        );
                        this.inspect_gateway_for_conn(&conn.id, cx);
                    }
                    Err(e) => {
                        this.data.set_banner(false, format!("卸载 Caddy 失败: {}", e));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn bootstrap_frps_for_conn(&mut self, conn_id: &str, cx: &mut Context<Self>) {
        if self.remote_op.is_some() {
            self.data.set_banner(false, "已有远端部署/卸载任务正在执行，请稍候");
            cx.notify();
            return;
        }
        let Some(conn) = self
            .data
            .settings
            .connections
            .iter()
            .find(|c| c.id == conn_id)
            .cloned()
        else {
            return;
        };
        let Some(password) = read_ssh_secret(&conn.id) else {
            self.data.set_banner(
                false,
                format!("「{}」尚未保存 SSH 密码，请先编辑服务器填入密码", conn.name),
            );
            cx.notify();
            return;
        };
        let prog = std::sync::Arc::new(RemoteOpProgress::new(
            conn.id.clone(),
            format!("一键部署 frps · {}", conn.name),
            5,
        ));
        self.remote_op = Some(prog.clone());
        self.pending_uninstall = None;
        self.busy_task = Some(format!("正在为「{}」一键部署 frps…", conn.name));
        self.spawn_remote_op_poller(cx);
        cx.notify();

        cx.spawn(async move |this, cx| {
            let conn_bg = conn.clone();
            let prog_bg = prog.clone();
            let res = cx
                .background_executor()
                .spawn(async move {
                    bootstrap_frps_over_ssh_with_progress(&conn_bg, &password, Some(prog_bg))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.remote_op = None;
                this.busy_task = None;
                match res {
                    Ok(status) => {
                        this.data.set_banner(
                            true,
                            format!("「{}」frps 一键部署完成（{}），正在刷新体检…", conn.name, status),
                        );
                        this.inspect_gateway_for_conn(&conn.id, cx);
                    }
                    Err(e) => {
                        this.data.set_banner(false, format!("部署 frps 失败: {}", e));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn uninstall_frps_for_conn(&mut self, conn_id: &str, cx: &mut Context<Self>) {
        if self.remote_op.is_some() {
            self.data.set_banner(false, "已有远端部署/卸载任务正在执行，请稍候");
            cx.notify();
            return;
        }
        let Some(conn) = self
            .data
            .settings
            .connections
            .iter()
            .find(|c| c.id == conn_id)
            .cloned()
        else {
            return;
        };
        let Some(password) = read_ssh_secret(&conn.id) else {
            self.data.set_banner(
                false,
                format!("「{}」尚未保存 SSH 密码，请先编辑服务器填入密码", conn.name),
            );
            cx.notify();
            return;
        };
        let prog = std::sync::Arc::new(RemoteOpProgress::new(
            conn.id.clone(),
            format!("卸载 frps 服务端 · {}", conn.name),
            3,
        ));
        self.remote_op = Some(prog.clone());
        self.pending_uninstall = None;
        self.busy_task = Some(format!("正在从「{}」卸载 frps…", conn.name));
        self.spawn_remote_op_poller(cx);
        cx.notify();

        cx.spawn(async move |this, cx| {
            let conn_bg = conn.clone();
            let prog_bg = prog.clone();
            let res = cx
                .background_executor()
                .spawn(async move {
                    uninstall_frps_over_ssh_with_progress(&conn_bg, &password, Some(prog_bg))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.remote_op = None;
                this.busy_task = None;
                match res {
                    Ok(()) => {
                        // 远端 frps 已卸载，同步停止本机对应 frpc 隧道并刷新体检
                        this.data.desired_running.remove(&conn.id);
                        this.data.frpc.stop(&conn.id);
                        this.data.rebuild_proxy_items();
                        this.data.set_banner(
                            true,
                            format!("「{}」已卸载远端 frps 并停止本机隧道，正在刷新体检…", conn.name),
                        );
                        this.inspect_gateway_for_conn(&conn.id, cx);
                    }
                    Err(e) => {
                        this.data.set_banner(false, format!("卸载 frps 失败: {}", e));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn restart_frps_for_conn(&mut self, conn_id: &str, cx: &mut Context<Self>) {
        let Some(conn) = self
            .data
            .settings
            .connections
            .iter()
            .find(|c| c.id == conn_id)
            .cloned()
        else {
            return;
        };
        if self.data.is_remote_frps_missing(&conn.id) {
            self.data.set_banner(
                false,
                format!("「{}」远端尚未安装 frps，请先点击「一键部署 frps」", conn.name),
            );
            cx.notify();
            return;
        }
        let Some(password) = read_ssh_secret(&conn.id) else {
            self.data
                .set_banner(false, format!("「{}」尚未保存 SSH 密码", conn.name));
            cx.notify();
            return;
        };
        self.busy_task = Some(format!("正在重启「{}」frps…", conn.name));
        cx.notify();

        cx.spawn(async move |this, cx| {
            let conn_bg = conn.clone();
            let res = cx
                .background_executor()
                .spawn(async move { control_frps_over_ssh(&conn_bg, &password, "restart") })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.busy_task = None;
                match res {
                    Ok(st) => this
                        .data
                        .set_banner(true, format!("「{}」frps 已重启（{}）", conn.name, st)),
                    Err(e) => this
                        .data
                        .set_banner(false, format!("重启 frps 失败: {}", e)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn inspect_gateway_for_conn(&mut self, conn_id: &str, cx: &mut Context<Self>) {
        let Some(conn) = self
            .data
            .settings
            .connections
            .iter()
            .find(|c| c.id == conn_id)
            .cloned()
        else {
            return;
        };
        let Some(password) = read_ssh_secret(&conn.id) else {
            self.data.set_banner(
                false,
                format!("「{}」尚未保存 SSH 密码，请先编辑服务器填入密码", conn.name),
            );
            cx.notify();
            return;
        };
        self.busy_task = Some(format!("正在对「{}」进行单次 RTT 深度体检…", conn.name));
        cx.notify();

        cx.spawn(async move |this, cx| {
            let conn_bg = conn.clone();
            let res = cx
                .background_executor()
                .spawn(async move { inspect_remote_gateway(&conn_bg, &password) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.busy_task = None;
                match res {
                    Ok(rep) => {
                        let summary = this.data.apply_remote_report(&conn.id, rep);
                        this.data
                            .set_banner(true, format!("「{}」{}", conn.name, summary));
                    }
                    Err(e) => {
                        let msg = e.to_string();
                        this.data.server_errors.insert(conn.id.clone(), msg.clone());
                        this.data
                            .set_banner(false, format!("体检「{}」失败: {}", conn.name, msg));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn load_remote_logs_async(&mut self, unit: &'static str, cx: &mut Context<Self>) {
        let cid = self
            .data
            .selected_log_conn
            .clone()
            .or_else(|| self.data.settings.connections.first().map(|c| c.id.clone()));
        let Some(cid) = cid else {
            self.data.set_banner(false, "还没有配置服务器节点");
            cx.notify();
            return;
        };
        let Some(conn) = self
            .data
            .settings
            .connections
            .iter()
            .find(|c| c.id == cid)
            .cloned()
        else {
            return;
        };
        if unit == "frps" && self.data.is_remote_frps_missing(&conn.id) {
            self.remote_logs.clear();
            self.data.set_banner(
                false,
                format!("「{}」远端尚未安装 frps，暂无远端 frps 日志", conn.name),
            );
            cx.notify();
            return;
        }
        if unit == "caddy" && conn.gateway_mode != GatewayMode::ManagedCaddy {
            self.remote_logs.clear();
            self.data.set_banner(
                false,
                format!("「{}」未启用托管 Caddy，暂无 Caddy 日志", conn.name),
            );
            cx.notify();
            return;
        }
        let Some(password) = read_ssh_secret(&conn.id) else {
            self.data.set_banner(false, "该服务器尚未保存 SSH 密码");
            cx.notify();
            return;
        };
        self.busy_task = Some(format!("正在拉取「{}」远端 {} 日志…", conn.name, unit));
        cx.notify();

        cx.spawn(async move |this, cx| {
            let conn_bg = conn.clone();
            let res = cx
                .background_executor()
                .spawn(async move { fetch_remote_logs(&conn_bg, &password, unit, 120) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.busy_task = None;
                match res {
                    Ok(lines) => {
                        let count = lines.len();
                        this.remote_logs = lines;
                        this.data.set_banner(
                            true,
                            format!("已拉取「{}」远端 {} 日志（{} 行）", conn.name, unit, count),
                        );
                    }
                    Err(e) => {
                        this.data.set_banner(false, format!("拉取远端日志失败: {}", e));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn check_update_async(&mut self, cx: &mut Context<Self>) {
        self.busy_task = Some("正在检查最新版本…".into());
        cx.notify();
        let cur = env!("CARGO_PKG_VERSION").to_string();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { check_for_update(&cur) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.busy_task = None;
                if let Some(info) = res {
                    this.data.set_banner(
                        true,
                        format!("发现新版本 v{}（{}）", info.latest_version, info.source),
                    );
                    this.data.update_info = Some(info);
                } else {
                    this.data.update_checked_msg =
                        format!("当前已是最新版本（v{}）", env!("CARGO_PKG_VERSION"));
                    this.data.set_banner(true, "当前已是最新版本");
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn cancel_update_download(&mut self, cx: &mut Context<Self>) {
        if let Some(ref prog) = self.update_download {
            prog.cancel();
            cx.notify();
        }
    }

    pub(super) fn download_and_install_update_async(
        &mut self,
        url: String,
        version: String,
        cx: &mut Context<Self>,
    ) {
        if self.update_download.is_some() {
            return;
        }
        let progress = std::sync::Arc::new(DownloadProgress::new());
        let use_mirror = self.update_use_mirror;
        self.update_download = Some(progress.clone());
        self.busy_task = Some(format!("正在下载 v{} 安装包…", version));
        cx.notify();

        // 下载期间每 150ms 刷新一次进度条与实时速率，下载结束后自动退出
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
                let keep_going = this
                    .update(cx, |this, cx| {
                        if this.update_download.is_some() {
                            cx.notify();
                            true
                        } else {
                            false
                        }
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();

        cx.spawn(async move |this, cx| {
            let ver_bg = version.clone();
            let prog_bg = progress.clone();
            let res = cx
                .background_executor()
                .spawn(async move {
                    download_and_launch_update_with_progress(&url, &ver_bg, use_mirror, prog_bg)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.update_download = None;
                this.busy_task = None;
                match res {
                    Ok(DownloadOutcome::Completed(path)) => {
                        let is_win_exe = cfg!(windows)
                            && path
                                .extension()
                                .and_then(|e| e.to_str())
                                .is_some_and(|e| e.eq_ignore_ascii_case("exe"));
                        this.data.set_banner(
                            true,
                            if is_win_exe {
                                format!("v{} 下载完成，正在静默覆盖安装并自动重启…", version)
                            } else {
                                format!(
                                    "v{} 安装包已下载（{}）",
                                    version,
                                    path.file_name()
                                        .and_then(|n| n.to_str())
                                        .unwrap_or("installer")
                                )
                            },
                        );
                        if is_win_exe {
                            // 立即停止隧道并退出旧版进程，让静默安装器无障碍覆盖文件并自动重启新版
                            this.data.stop_all_tunnels();
                            cx.spawn(async move |_, cx| {
                                cx.background_executor()
                                    .timer(Duration::from_millis(250))
                                    .await;
                                cx.update(|cx| cx.quit());
                            })
                            .detach();
                        }
                    }
                    Ok(DownloadOutcome::Cancelled) => {
                        this.data.set_banner(true, "已取消下载更新");
                    }
                    Err(e) => {
                        this.data.set_banner(
                            false,
                            format!("下载安装失败（可切换线路或点发布页手动下载）：{:#}", e),
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}
