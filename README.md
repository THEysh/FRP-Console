# FRP-Console v2 (Rust + GPUI)

基于 **Rust + GPUI (`gpui-kit` / `gpui-component`)** 重构的极简、高性能 FRP 桌面控制台（`v2-gpui` 分支，DirectX 11 GPU 加速渲染）。

## 核心特性

- **Argus 风格无边框 GPU 界面**：自定义 `TitleBar`、顶部横向 Tab 栏、顶部 KPI 指标带、高密度代理表格、右侧可折叠三层链路详情抽屉与底部状态栏。
- **多连接 frpc 管理**：独立数据目录 `%LOCALAPPDATA%\frp-console-v2\`，每条服务器连接独立 `frpc.toml` 与子进程，支持启停与 Admin API 热重载。
- **三档零侵入 80/443 网关策略**：
  - **Caddy 自动 HTTPS**：单次原子 SSH 写入与校验回滚，持久化 `caddy_synced_domains`，代理页显式展示「待同步 Caddy」并支持就地一键同步。
  - **外部网关共存**：443 被 1Panel / 宝塔 / 宿主机 nginx 占用时绝不改原配置，一键复制标准 Nginx 反代配置片段。
  - **直连端口模式**：直接走独立 TCP/UDP 端口。
- **本机服务发现**：Windows 原生静默扫描本机监听端口与进程，一键发布为 FRP 代理。
- **三层健康检查**：本机端口 → FRP 隧道状态 → 公网可达与 TLS 精准归因（区分「尚未同步到 Caddy」与「Caddy 证书未就绪」）。
- **DPAPI 凭据加密与系统终端**：SSH 密码通过 Windows DPAPI 加密保存；一键唤起 Windows Terminal / PowerShell SSH。
- **实时日志与更新检查**：支持应用日志、本地 `frpc.log`、远端 `frps` / `caddy` 日志，以及雨云国内镜像 + GitHub Releases 更新检测。

## 本地开发与运行

```powershell
cargo test --workspace
cargo run -p frp-console
```

详细架构与 v1 废弃清单见 [docs/V2-ARCHITECTURE.md](docs/V2-ARCHITECTURE.md)。
