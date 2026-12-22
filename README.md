<div align="center">

<img src="assets/icon.png" width="96" height="96" alt="FRP Console Logo" />

# FRP Console

**基于 Rust + GPUI 构建的原生轻量级内网穿透桌面控制台**

多节点 `frpc` 托管 · 三层健康与 DNS 诊断 · 内核级实时流量 · SSH 一键部署 `frps` & Caddy 自动 HTTPS

[![Release](https://img.shields.io/github/v/release/THEysh/FRP-Console?style=flat-square&color=0d6efd)](https://github.com/THEysh/FRP-Console/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/THEysh/FRP-Console/total?style=flat-square&color=10b981)](https://github.com/THEysh/FRP-Console/releases)
[![CI](https://img.shields.io/github/actions/workflow/status/THEysh/FRP-Console/ci-v2.yml?branch=main&style=flat-square&label=build)](https://github.com/THEysh/FRP-Console/actions)
[![Platform](https://img.shields.io/badge/platform-Windows%20%7C%20macOS%20%7C%20Linux-6366f1?style=flat-square)](#下载与安装)
[![Rust](https://img.shields.io/badge/Rust-GPUI%20Native-f97316?style=flat-square)](#架构与技术栈)
[![License](https://img.shields.io/github/license/THEysh/FRP-Console?style=flat-square)](LICENSE)

[核心特性](#核心特性) · [界面预览](#界面预览) · [性能对比](#为什么重构为-v2) · [下载与安装](#下载与安装) · [快速上手](#快速上手) · [从源码构建](#从源码构建)

<br />

<img src="docs/screenshots/proxies-dark.png" width="960" alt="FRP Console v2 主界面（深色模式）" />

</div>

---

## 为什么重构为 v2？

FRP Console v2 彻底放弃了 Electron / Chromium，使用 **纯 Rust + GPUI（GPU 原生渲染）** 从零重写，砍掉冗余功能，专注「**丝滑、省内存、零侵入、排障一眼定位**」：

| 对比维度 | v1（Electron，已归档至 `v1-electron`） | v2（Rust + GPUI，当前 `main`） |
| :--- | :--- | :--- |
| **常驻内存** | ~400+ MB（4 个 Chromium 进程） | **~62 MB**（单进程原生渲染） |
| **渲染引擎** | HTML / CSS / Chromium | **DirectX 11 / Metal / Vulkan GPU 原生渲染** |
| **二进制体积** | ~180 MB 安装包 | **~29 MB** 单可执行文件（内置官方 `frpc`） |
| **子进程防泄漏** | 异常退出易残留孤儿 `frpc` 占端口 | **Windows Job Object 内核级绑定**，随主进程自动回收 |
| **远程运维** | 依赖外部 SSH 工具链 | **纯 Rust `russh`**，单次 RTT 完成体检、部署与 Caddy 同步 |

---

## 核心特性

- **多服务器独立 `frpc` 托管**：每台服务器独立配置目录、独立 `frpc` 进程与 Admin API 端口，支持热重载、启动自动拉起、异常退出自动重连与错误透出。
- **三层实时健康探测 & DNS A 记录核对**：后台全异步持续探测 **本机服务端口 → FRP 隧道注册状态 → 公网 DNS/TLS 可达性**；创建域名代理时支持弹窗内一键检测 DNS 是否已正确指向目标服务器 IP。
- **内核级实时流量与活跃连接监控**：直接通过操作系统内核 I/O 计数器（Windows `OtherTransferCount` / Linux `/proc/<pid>/io`）零开销采集实时隧道速率（`B/s · KB/s · MB/s`）、会话累计流量与每条代理的活跃 TCP 连接数。
- **纯 Rust SSH 一键部署与三档零侵入网关**：
  - **Caddy 自动 HTTPS**：80/443 空闲时一键安装配置 Caddy，保存代理后自动同步域名并签发 Let's Encrypt 证书。
  - **外部网关共存**：检测到 1Panel / 宝塔 / 宿主机 Nginx 占着 443 时**绝不篡改原配置**，一键复制标准 Nginx 反代配置片段。
  - **端口直连（TCP / UDP）**：无需域名与备案，直接通过 `服务器IP:远端端口` 访问本地 Web / SSH / RDP / 游戏服。
- **跨平台本机服务发现**：自动扫描本机 TCP 监听端口（Windows `netstat` / macOS `lsof` / Linux `ss`），智能过滤系统临时高端口并按「Web / 应用、数据库、远程访问」分类，一键发布为穿透代理。
- **原生桌面体验**：Argus 风格深浅双色主题、2×2 Bento 设置页、关闭窗口最小化到系统托盘静默挂机、Windows DPAPI 凭据加密、国内镜像 + GitHub Releases 应用内一键更新。

---

## 界面预览

<table>
  <tr>
    <td width="58%" valign="top">
      <p align="center"><b>服务器 Master-Detail 工作区（浅色模式）</b></p>
      <img src="docs/screenshots/server-workspace.png" alt="服务器工作区" />
      <p align="center"><sub>SSH 一键体检 · frps 自动部署 · 网关识别 · 本节点代理直达</sub></p>
    </td>
    <td width="42%" valign="top">
      <p align="center"><b>智能代理编辑器（深色模式）</b></p>
      <img src="docs/screenshots/proxy-modal-dns.png" alt="新增与编辑代理弹窗" />
      <p align="center"><sub>域名/端口分流 · 实时 DNS A 记录核对 · 公网访问预览</sub></p>
    </td>
  </tr>
</table>

---

## 下载与安装

前往 [**GitHub Releases**](https://github.com/THEysh/FRP-Console/releases/latest) 下载对应系统的安装包（均已内置官方 `frpc v0.61.0`，开箱即用）：

| 操作系统 | 架构 | 推荐安装包 | 便携 / 压缩包 |
| :--- | :--- | :--- | :--- |
| **Windows** | x64 | `FRP-Console-Setup-*-x64.exe`（NSIS 安装向导） | `FRP-Console-*-win-x64.zip` |
| **macOS** | Apple Silicon (M1–M4) | `FRP-Console-*-mac-arm64.dmg` | — |
| **macOS** | Intel | `FRP-Console-*-mac-x64.dmg` | — |
| **Linux** | x86_64 | `FRP-Console-*-linux-amd64.deb`（Debian / Ubuntu） | `FRP-Console-*-linux-x86_64.tar.gz` |

> **macOS 首次打开提示「已损坏 / 无法验证开发者」**：因个人开源项目未购入 Apple 开发者签名，首次拖入「应用程序」后在终端执行一次 `xattr -cr "/Applications/FRP Console.app"` 即可正常启动。

---

## 快速上手

1. **添加服务器**：进入「服务器」页 → 点 `+ 添加服务器` → 只需填写公网 IP 与 SSH 凭据，保存后自动体检并读取现有 `frps` 配置（若未安装可点「一键部署 `frps`」）。
2. **创建代理映射**：在服务器页点 `+ 添加代理`，或到「服务发现」选中本机已启动的服务点 `一键发布`：
   - **有域名**：选 `HTTP / HTTPS · 域名`，将域名 A 记录指向服务器 IP，点 `检测 DNS` 确认绿勾后保存，托管 Caddy 节点会自动同步并出证。
   - **无域名**：选 `TCP · 端口直连`，填入远端端口（确认云服务器安全组放行），直接通过 `服务器IP:端口` 访问。
3. **后台静默挂机**：点击窗口右上角 `×` 会自动收起到系统托盘，隧道持续在线不断线；右键托盘图标可一键启停全部隧道或彻底退出。

---

## 从源码构建

需要 **Rust 1.85+**（Edition 2024）。

```bash
# 克隆仓库
git clone https://github.com/THEysh/FRP-Console.git
cd FRP-Console

# 静态检查与单元测试
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# 编译并启动 Release 版本
cargo run --release -p frp-console
```

<details>
<summary>Linux (Ubuntu / Debian) 编译前置系统依赖</summary>

```bash
sudo apt-get update
sudo apt-get install -y \
  pkg-config cmake clang libclang-dev libssl-dev libfontconfig1-dev \
  libx11-dev libx11-xcb-dev libxkbcommon-dev libxkbcommon-x11-dev \
  libwayland-dev libxcb1-dev libxcb-shape0-dev libxcb-xfixes0-dev \
  libxcb-render0-dev libxcb-randr0-dev libxcb-xkb-dev \
  libvulkan-dev libasound2-dev libzstd-dev libdbus-1-dev libpipewire-0.3-dev
```

</details>

---

## 架构与技术栈

```text
FRP-Console/
├── crates/
│   ├── core/                 # 纯 Rust 核心引擎（无 UI 依赖，可独立单测）
│   │   ├── config.rs         # frpc.toml 双向解析 / 渲染 / 网关协议自动映射
│   │   ├── frpc.rs           # 多连接 frpc 进程管理 / Job Object / 内核流量采集
│   │   ├── health.rs         # 三层健康诊断 / DNS A 记录核对
│   │   ├── discovery.rs      # Win / macOS / Linux 监听端口发现与活跃连接统计
│   │   ├── ssh.rs            # 纯 Rust russh 体检 / frps 部署 / Caddy 原子同步
│   │   ├── settings.rs       # 独立配置存储 / DPAPI 加密 / 开机自启
│   │   └── updater.rs        # 国内镜像 + GitHub Releases 检查与应用内更新
│   └── app/                  # GPUI 原生桌面壳体
│       ├── main.rs           # 窗口生命周期 / 图标绑定 / 最小化托盘
│       ├── state.rs          # 应用状态 / 自动重连 / 实时流量与延迟采样
│       ├── palette.rs        # Argus 风格深浅双色 4 级设计令牌
│       ├── tray.rs           # 原生系统托盘菜单
│       └── shell/            # 模块化页面视图（proxies / server / discovery / logs / settings / modals / tasks）
├── build/                    # Windows NSIS 安装脚本与多尺寸图标
├── assets/                   # 应用品牌图标
└── docs/                     # 架构文档与界面截图
```

更多重构细节与 v1 废弃清单见 [docs/V2-ARCHITECTURE.md](docs/V2-ARCHITECTURE.md)。若需查阅旧版 Electron 源码，请切换至 [`v1-electron`](https://github.com/THEysh/FRP-Console/tree/v1-electron) 分支。

---

## 致谢与协议

- 底层穿透内核：[fatedier/frp](https://github.com/fatedier/frp)
- GPU 原生界面框架：[GPUI](https://github.com/zed-industries/zed) & [gpui-kit / gpui-component](https://github.com/longbridge/gpui-kit)
- 自动 HTTPS 网关：[Caddy](https://caddyserver.com/)
- 本项目基于 [MIT License](LICENSE) 开源。
