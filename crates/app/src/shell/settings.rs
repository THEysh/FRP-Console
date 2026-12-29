use super::*;

impl FrpConsoleApp {
    fn settings_bento_card(
        &self,
        accent: Hsla,
        title: &'static str,
        subtitle: &'static str,
        body: AnyElement,
    ) -> Div {
        let p = self.palette();
        div()
            .flex_1()
            .min_w_0()
            .rounded_lg()
            .bg(p.surface)
            .border_1()
            .border_color(p.border)
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .pb_2()
                    .border_b_1()
                    .border_color(p.border_subtle)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().size(px(7.0)).rounded_full().bg(accent))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.text)
                                    .child(title),
                            ),
                    )
                    .child(div().text_xs().text_color(p.text_muted).child(subtitle)),
            )
            .child(body)
    }

    fn settings_row_item(&self, title: &'static str, desc: String, right: AnyElement) -> Div {
        let p = self.palette();
        div()
            .py_2()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.text)
                            .child(title),
                    )
                    .child(div().text_xs().text_color(p.text_muted).child(desc)),
            )
            .child(div().flex_shrink_0().child(right))
    }

    fn render_settings_card_general(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette();
        self.settings_bento_card(
            p.cyan,
            "外观与系统",
            "主题 · 自启 · 托盘",
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(self.settings_row_item(
                    "界面主题",
                    "Argus 深炭黑护眼配色 / 极简浅色".into(),
                    div()
                        .flex()
                        .gap_1()
                        .child({
                            let b = if self.dark_mode {
                                self.accent_btn("set-dark", "深色")
                            } else {
                                self.subtle_btn("set-dark", "深色")
                            };
                            b.on_click(cx.listener(|this, _, window, cx| {
                                this.set_dark_mode(true, window, cx);
                            }))
                        })
                        .child({
                            let b = if !self.dark_mode {
                                self.accent_btn("set-light", "浅色")
                            } else {
                                self.subtle_btn("set-light", "浅色")
                            };
                            b.on_click(cx.listener(|this, _, window, cx| {
                                this.set_dark_mode(false, window, cx);
                            }))
                        })
                        .into_any_element(),
                ))
                .child(self.settings_row_item(
                    "开机自启",
                    if cfg!(windows) {
                        "写入 HKCU\\...\\Run，无需管理员权限".into()
                    } else if cfg!(target_os = "macos") {
                        "写入 ~/Library/LaunchAgents，登录自动启动".into()
                    } else {
                        "写入 ~/.config/autostart，桌面登录自动启动".into()
                    },
                    self.toggle_switch("sw-autostart", self.launch_at_login)
                        .on_click(cx.listener(|this, _, _, cx| {
                            let next = !this.launch_at_login;
                            match set_launch_at_login(next) {
                                Ok(()) => {
                                    this.launch_at_login = next;
                                    this.data.settings.launch_at_login = next;
                                    let _ = save_settings(&this.data.settings);
                                    this.data.set_banner(
                                        true,
                                        if next {
                                            "已开启开机自启"
                                        } else {
                                            "已关闭开机自启"
                                        },
                                    );
                                }
                                Err(e) => {
                                    this.data.set_banner(false, format!("设置失败: {}", e));
                                }
                            }
                            cx.notify();
                        }))
                        .into_any_element(),
                ))
                .child(self.settings_row_item(
                    "关闭窗口最小化到托盘",
                    if cfg!(windows) {
                        "点 X 后隐藏至系统托盘继续后台穿透，自动降低后台探测开销".into()
                    } else {
                        "当前系统按原生窗口行为关闭（托盘隐藏为 Windows 专属）".into()
                    },
                    div()
                        .px_2()
                        .py_0p5()
                        .rounded_sm()
                        .bg(if cfg!(windows) {
                            p.emerald.opacity(0.14)
                        } else {
                            p.elevated
                        })
                        .text_xs()
                        .text_color(if cfg!(windows) { p.emerald } else { p.text_muted })
                        .child(if cfg!(windows) { "已启用" } else { "原生行为" })
                        .into_any_element(),
                ))
                .into_any_element(),
        )
    }

    fn render_settings_card_tunnel(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette();
        let cur_secs = self.data.settings.poll_interval_secs;
        self.settings_bento_card(
            p.violet,
            "隧道与健康探测",
            "热重载 · 自动重连 · 频率",
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(self.settings_row_item(
                    "保存代理自动热重载",
                    "通过 frpc Admin API 无缝生效，未启动节点自动拉起".into(),
                    self.toggle_switch("sw-autoreload", self.data.settings.auto_reload)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.data.settings.auto_reload = !this.data.settings.auto_reload;
                            let _ = save_settings(&this.data.settings);
                            cx.notify();
                        }))
                        .into_any_element(),
                ))
                .child(self.settings_row_item(
                    "启动自动拉起 & 断线重连",
                    "应用启动自动连上已启用节点，异常退出自动重连".into(),
                    self.toggle_switch("sw-autoreconn", self.data.settings.auto_reconnect)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.data.settings.auto_reconnect =
                                !this.data.settings.auto_reconnect;
                            let _ = save_settings(&this.data.settings);
                            cx.notify();
                        }))
                        .into_any_element(),
                ))
                .child(self.settings_row_item(
                    "三层探测间隔",
                    "后台全异步探测本地端口、隧道与公网 DNS/TLS".into(),
                    div()
                        .flex()
                        .gap_1()
                        .children([3u64, 5, 10, 30].into_iter().map(|sec| {
                            let active = cur_secs == sec;
                            let b = if active {
                                self.accent_btn(("poll-sec", sec as usize), format!("{}s", sec))
                            } else {
                                self.subtle_btn(("poll-sec", sec as usize), format!("{}s", sec))
                            };
                            b.on_click(cx.listener(move |this, _, _, cx| {
                                this.data.settings.poll_interval_secs = sec;
                                let _ = save_settings(&this.data.settings);
                                this.data
                                    .set_banner(true, format!("后台探测间隔已调整为 {} 秒", sec));
                                cx.notify();
                            }))
                        }))
                        .into_any_element(),
                ))
                .into_any_element(),
        )
    }

    fn render_settings_card_paths(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette();
        let data_path = data_dir();
        let data_path_str = data_path.display().to_string();
        let frpc_bin_label = if cfg!(windows) { "frpc.exe" } else { "frpc" };
        let frpc_path_str = if self.data.settings.frpc_path.is_empty() {
            format!("未检测到 {}", frpc_bin_label)
        } else {
            self.data.settings.frpc_path.clone()
        };
        let frpc_dir = PathBuf::from(&self.data.settings.frpc_path)
            .parent()
            .map(|d| d.to_path_buf());
        self.settings_bento_card(
            p.emerald,
            "运行环境与数据路径",
            "独立配置 · DPAPI 加密",
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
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
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(p.text)
                                        .child("frpc 可执行文件"),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .gap_1()
                                        .when_some(frpc_dir, |row, dir| {
                                            row.child(self.subtle_btn("open-frpc-dir", "打开目录").on_click(
                                                cx.listener(move |this, _, _, cx| {
                                                    if let Err(e) = open_dir_in_explorer(&dir) {
                                                        this.data.set_banner(false, format!("打开失败: {}", e));
                                                        cx.notify();
                                                    }
                                                }),
                                            ))
                                        })
                                        .child(self.accent_btn("rediscover-frpc", "自动探测").on_click(
                                            cx.listener(|this, _, _, cx| {
                                                if let Some(found) = discover_frpc_binary() {
                                                    this.data.settings.frpc_path = found.clone();
                                                    let _ = save_settings(&this.data.settings);
                                                    this.data.set_banner(true, format!("已发现 frpc: {}", found));
                                                } else {
                                                    this.data.set_banner(
                                                        false,
                                                        format!(
                                                            "未找到 {}，请放入 resources/frpc/ 目录",
                                                            if cfg!(windows) { "frpc.exe" } else { "frpc" }
                                                        ),
                                                    );
                                                }
                                                cx.notify();
                                            }),
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.text_muted)
                                .overflow_hidden()
                                .child(frpc_path_str),
                        ),
                )
                .child(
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
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(p.text)
                                        .child("应用数据目录"),
                                )
                                .child(self.subtle_btn("open-data-dir", "打开目录").on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        if let Err(e) = open_dir_in_explorer(&data_path) {
                                            this.data.set_banner(false, format!("打开失败: {}", e));
                                            cx.notify();
                                        }
                                    }),
                                )),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.text_muted)
                                .overflow_hidden()
                                .child(data_path_str),
                        ),
                )
                .into_any_element(),
        )
    }

    fn render_settings_card_about(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette();
        let update_snap = self.data.update_info.clone();
        self.settings_bento_card(
            p.amber,
            "关于与版本更新",
            "雨云镜像 + GitHub Releases",
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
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
                                        .size(px(40.0))
                                        .rounded_lg()
                                        .bg(rgb(0x0d6efd))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_base()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(rgb(0xffffff))
                                        .child(">_"),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_0p5()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(p.text)
                                                .child(format!(
                                                    "FRP Console v{}",
                                                    env!("CARGO_PKG_VERSION")
                                                )),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(p.text_muted)
                                                .child(if cfg!(windows) {
                                                    "Rust · GPUI DirectX 11 · 原生托盘 · Job Object"
                                                } else if cfg!(target_os = "macos") {
                                                    "Rust · GPUI Metal · 菜单栏托盘 · macOS 原生"
                                                } else {
                                                    "Rust · GPUI Vulkan · Wayland / X11 原生"
                                                }),
                                        ),
                                ),
                        )
                        .child(self.subtle_btn("open-gh", "GitHub").on_click(cx.listener(
                            |this, _, _, cx| {
                                if let Err(e) =
                                    open_url_in_browser("https://github.com/THEysh/FRP-Console")
                                {
                                    this.data.set_banner(false, format!("打开失败: {}", e));
                                    cx.notify();
                                }
                            },
                        ))),
                )
                .child({
                    let download_snap = self.update_download.as_ref().map(|p| p.snapshot());
                    let use_mirror = self.update_use_mirror;
                    div()
                        .p_2p5()
                        .rounded_md()
                        .bg(p.surface_alt)
                        .border_1()
                        .border_color(p.border_subtle)
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_xs()
                                        .text_color(p.text_secondary)
                                        .child(if let Some(ref info) = self.data.update_info {
                                            format!(
                                                "发现新版本 v{}（来源：{}）",
                                                info.latest_version, info.source
                                            )
                                        } else if !self.data.update_checked_msg.is_empty() {
                                            self.data.update_checked_msg.clone()
                                        } else {
                                            "优先国内镜像加速下载，失败自动回退 GitHub Releases".into()
                                        }),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1p5()
                                        .when(download_snap.is_none(), |row| {
                                            row.when_some(update_snap, |r, info| {
                                                let dl = info.download_url.clone();
                                                let ver = info.latest_version.clone();
                                                let page = info.page_url.clone();
                                                r.child(
                                                    self.subtle_btn("open-dl-page", "发布页")
                                                        .on_click(cx.listener(move |this, _, _, cx| {
                                                            if let Err(e) =
                                                                open_url_in_browser(&page)
                                                            {
                                                                this.data.set_banner(
                                                                    false,
                                                                    format!("打开失败: {}", e),
                                                                );
                                                                cx.notify();
                                                            }
                                                        })),
                                                )
                                                .child(
                                                    self.accent_btn(
                                                        "auto-install-upd",
                                                        "一键静默更新",
                                                    )
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.download_and_install_update_async(
                                                            dl.clone(),
                                                            ver.clone(),
                                                            cx,
                                                        );
                                                    })),
                                                )
                                            })
                                            .child(
                                                self.subtle_btn("check-update", "检查更新")
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.check_update_async(cx);
                                                    })),
                                            )
                                        })
                                        .when(download_snap.is_some(), |row| {
                                            row.child(
                                                self.danger_btn("cancel-upd-dl", "取消下载")
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.cancel_update_download(cx);
                                                    })),
                                            )
                                        }),
                                ),
                        )
                        // 下载线路选择（仅未下载时可切换）
                        .when(download_snap.is_none(), |box_div| {
                            box_div.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .pt_1()
                                    .border_t_1()
                                    .border_color(p.border_subtle)
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(p.text_muted)
                                            .child("下载线路（国内推荐开启 GitHub 镜像加速）"),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .gap_1()
                                            .child(
                                                if use_mirror {
                                                    self.accent_btn("upd-route-mirror", "镜像加速")
                                                } else {
                                                    self.subtle_btn("upd-route-mirror", "镜像加速")
                                                }
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.update_use_mirror = true;
                                                    cx.notify();
                                                })),
                                            )
                                            .child(
                                                if !use_mirror {
                                                    self.accent_btn(
                                                        "upd-route-direct",
                                                        "GitHub 直连",
                                                    )
                                                } else {
                                                    self.subtle_btn(
                                                        "upd-route-direct",
                                                        "GitHub 直连",
                                                    )
                                                }
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.update_use_mirror = false;
                                                    cx.notify();
                                                })),
                                            ),
                                    ),
                            )
                        })
                        // 实时下载进度条 + 速率 + 已下载/总大小
                        .when_some(download_snap, |box_div, (done, total, bps, stage)| {
                            let ratio = if total > 0 {
                                (done as f32 / total as f32).clamp(0.02, 1.0)
                            } else if done > 0 {
                                0.35
                            } else {
                                0.08
                            };
                            let (spd_num, spd_unit) = format_rate(bps);
                            let pct_str = if total > 0 {
                                format!(
                                    "{:.1} / {:.1} MB · {} {} · {}%",
                                    done as f64 / 1_048_576.0,
                                    total as f64 / 1_048_576.0,
                                    spd_num,
                                    spd_unit,
                                    ((done as f64 / total as f64) * 100.0).round() as u32
                                )
                            } else if done > 0 {
                                format!(
                                    "已下载 {:.1} MB · {} {}",
                                    done as f64 / 1_048_576.0,
                                    spd_num,
                                    spd_unit
                                )
                            } else {
                                "等待节点响应…".into()
                            };
                            box_div.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1p5()
                                    .pt_1()
                                    .border_t_1()
                                    .border_color(p.border_subtle)
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .text_xs()
                                            .child(
                                                div()
                                                    .text_color(p.text_secondary)
                                                    .child(stage),
                                            )
                                            .child(
                                                div()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(p.cyan)
                                                    .child(pct_str),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .h(px(6.0))
                                            .rounded_full()
                                            .bg(p.border_subtle)
                                            .overflow_hidden()
                                            .child(
                                                div()
                                                    .h_full()
                                                    .w(relative(ratio))
                                                    .rounded_full()
                                                    .bg(p.cyan),
                                            ),
                                    ),
                            )
                        })
                })
                .into_any_element(),
        )
    }

    pub(super) fn render_settings_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("settings-bento-scroll")
            .flex_1()
            .h_full()
            .overflow_y_scroll()
            .px_4()
            .py_3()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .w_full()
                    .flex()
                    .gap_3()
                    .child(self.render_settings_card_general(cx))
                    .child(self.render_settings_card_tunnel(cx)),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .gap_3()
                    .child(self.render_settings_card_paths(cx))
                    .child(self.render_settings_card_about(cx)),
            )
    }
}
