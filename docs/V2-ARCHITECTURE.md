# FRP-Console v2 精简架构与废弃清单

> 分支：`v2-gpui` · 技术栈：Rust + GPUI (`gpui-kit` / `gpui-component`) · 目标平台：Windows (DirectX GPU 渲染)

## 1. 废弃清单（v2 彻底不迁入）

- **Electron 主进程 / 渲染进程 / IPC / preload**
- **v1 配置与旧凭据迁移逻辑**（v2 全新数据目录，干净起步）
- **宿主机 nginx / 宝塔配置改配与自研 ACME / Cloudflare 证书签发器**
- **内置 xterm.js SSH 终端**（改为一键唤起系统 Windows Terminal / PowerShell SSH）
- **独立防火墙规则增删面板**（仅保留部署 frps / Caddy 时自动放行必需端口）
- **自定义 HTML 托盘弹窗**（改为原生系统托盘菜单 + 显示/隐藏主窗口）

## 2. 80 / 443 网关三档零侵入策略

1. **80/443 空闲（或已由 v2 托管 Caddy）** → **Caddy 自动 HTTPS**：一键安装、域名原子同步、自动签发/续期证书、持久化 `caddy_synced_domains`、代理页显式展示「待同步到 Caddy」并支持就地一键同步。
2. **80/443 被 nginx / 1Panel / 宝塔 / Traefik 占用** → **外部网关共存（零侵入）**：绝不修改宿主机已有配置；仅自动确保 `frps` 开启 `vhostHTTPPort`，并生成一键可复制的反代配置片段。
3. **仅是系统默认欢迎页 nginx（无真实站点）** → 二次确认后可选停用默认 nginx 并切换为 Caddy 自动 HTTPS。

## 3. 分阶段交付路线

- **Phase 1（当前）**：Cargo Workspace + `gpui-kit` 桌面骨架、深/浅色主题、侧边栏导航、中文输入法验证、全量代理视图与架构文档。
- **Phase 2**：`settings` / `config` / `frpc` 进程与热重载 / 多连接管理 / 服务发现 / 本地实时日志。
- **Phase 3**：`russh` SSH 引擎 / `frps` 一键部署 / Caddy 自动 HTTPS 与代理页一键同步 / 三层并发健康检查 / 远端日志。
- **Phase 4**：雨云对象存储 + GitHub Releases 自动更新、NSIS 安装包与 CI 自动发布。
