# FRP Console 架构与代码规范标准（DEVELOPMENT.md）

> 本文档为 **FRP Console（Rust + GPUI）** 的正式工程标准。所有后续开发、Bug 修复与重构均须严格遵守，并由自动化检查脚本（`scripts/check_standards.py`）、Clippy 与测试套件在本地和 CI 强制门禁。

---

## 1. 分层架构与依赖红线

项目采用双 Crate 严格单向分层：

```
crates/app  (frp-console)   ──▶  GPUI 界面、交互状态、系统托盘、单实例互斥、崩溃日志
        │
        ▼ (单向依赖，严禁反向引用)
crates/core (frp-core)      ──▶  纯业务逻辑与系统能力（配置/加密/frpc/SSH/健康探测/服务发现/更新器）
```

- **`frp-core` 零 UI 依赖**：严禁在 `crates/core` 引入 `gpui`、`gpui-kit` 或 `tray-icon`，保证核心能力可脱离 GUI 独立跑单测与沙盒 E2E。
- **异步与阻塞隔离**：所有网络 I/O、SSH、磁盘大读写、端口扫描必须在 `cx.background_executor().spawn(...)` 后台线程执行，严禁阻塞 GPUI 主渲染线程。
- **原子进度模型**：长耗时后台任务（应用内更新、远程 SSH 部署/卸载）统一采用 `Arc<Progress>`（原子计数 + 轻量 `Mutex<String>`），UI 仅在任务活跃期以 150ms 定时器轮询刷新，空闲期 0 唤醒。

---

## 2. 文件与函数规模红线（仅计生产代码，不含 `#[cfg(test)]`）

| 维度 | 软告警阈值 | 硬拆分红线（CI 强制） | 处理策略 |
|------|------------|-----------------------|----------|
| 单个 `.rs` 文件（生产代码） | 600 行 | **≤ 850 行** | 超线必须按职责拆分为子模块目录（如 `server/{mod,overview,gateway,frps_toml}.rs`、`ssh/{mod,frps,gateway}.rs`） |
| 单个业务/渲染函数（生产代码） | 150 行 | **≤ 300 行** | GPUI 声明式页面按「卡片 / 区块」提取私有渲染方法，禁止出现 500+ 行巨型函数 |
| 单模块公开 API | 最小暴露 | — | 仅通过 `pub(super)` 或 `lib.rs` 暴露必要契约，避免跨模块直接操作内部字段 |

---

## 3. 错误处理、安全与长跑稳定性红线

1. **生产代码零 panic 原则（CI 强制）**
   - 除 `#[cfg(test)]`、`crates/*/tests/` 与 `build.rs` 外，**严禁使用 `.unwrap()`、`.expect()`、`todo!()`、`unimplemented!()`、`panic!()`**。
   - 所有可失败路径返回 `anyhow::Result<T>` 或优雅降级，并携带人类可读的中文上下文。
2. **远程 SSH 脚本安全规范（CI 强制）**
   - 统一使用 `SUDO=""; if [ "$(id -u)" -ne 0 ]; then SUDO="sudo"; fi`。
   - **向命令传递环境变量必须使用 `$SUDO env KEY=VAL cmd`**，严禁 `$SUDO KEY=VAL cmd`（`root` 下 `$SUDO` 为空会导致 `command not found`）。
   - **外部网关零侵入红线**：当 `gateway_mode == ExternalGateway`（443 已被 Nginx / 面板占用）时，严禁安装、覆盖或卸载远端网关软件。
   - **破坏性操作二次确认**：远程卸载 `frps` / `Caddy` 必须经过前端二次确认，并明确提示影响范围。
3. **本地配置与长跑内存上限**
   - 配置文件写入一律走 `write_atomic`（PID 隔离临时文件 + 替换失败清理），防止断电或杀软锁文件破坏配置。
   - 数据目录统一经 `frp_core::settings::data_dir()` 获取，支持 `FRP_CONSOLE_DATA_DIR` 环境变量以便 E2E 沙盒完全隔离。
   - 内存队列/历史数组必须有界（应用日志 ≤ 300 条、趋势采样 ≤ 20 点、本地日志文件仅 `SeekFrom::End` 读尾部 ≤ 64 KB、托盘事件循环 `while let` 一次排空）。

---

## 4. GPUI 界面与交互规范

1. **浮层与遮罩防穿透**
   - 所有 `.absolute()` 模态弹窗遮罩与浮动 Toast 卡片**必须**加 `.occlude()` + 左右键 `on_mouse_down` 与 `on_scroll` 的 `cx.stop_propagation()`。
   - 模态弹窗卡片必须加 `.max_h(relative(0.92)).overflow_y_scroll()`，保证 `920×600` 最小窗口下底部操作按钮始终可见。
2. **表单与状态保护**
   - 表单校验失败时必须**保留弹窗与所有已填内容**，在弹窗内行内高亮报错。
   - `InputState` 的 `cx.observe` 回调会因光标闪烁与失焦触发，严禁在其中无条件重置状态，必须先确认弹窗激活且文本确实变化。
3. **品牌与文案一致性**
   - 用户可见界面、托盘提示、安装包、生成配置注释统一使用 **「FRP 控制台」 / 「FRP Console」**，不再出现内部代号（如 `v2`）。
   - 底层配置存储目录名（`frp-console-v2`）保持兼容稳定，避免老用户升级丢失数据。

---

## 5. 依赖、自动化门禁与发布流程

- **依赖克制**：新增任何第三方 crate 前必须确认标准库或现有依赖无法简洁解决。
- **合并前强制门禁（本地与 CI 均须 100% 通过）**：
  1. `python scripts/check_standards.py`（自动检查生产代码零 panic、零 `$SUDO KEY=VAL`、文件 ≤ 850 行、函数 ≤ 300 行）
  2. `cargo clippy --workspace --all-targets -- -D warnings`（0 警告）
  3. `cargo test --workspace`（全部单元测试 + `crates/core/tests/e2e.rs` 隔离沙盒 E2E 通过）
- **回归测试要求**：每修复一个真实 Bug 或新增核心状态流转，必须补充至少 1 条对应的单元测试或 E2E 回归用例。
- **版本发布**：同步更新根 `Cargo.toml` 与 `build/installer-v2.nsi` 版本号，推送 `v2-gpui`、`main` 与 `vX.Y.Z` 注解标签，由 GitHub Actions 自动构建三端产物。

---

## 6. 跨平台编译、子进程与打包红线

1. **条件编译严格隔离**
   - Windows 专属 API（DPAPI、Job Object、`Win32_*`）必须用 `#[cfg(windows)]` 隔离，并始终提供 `#[cfg(not(windows))]` 兜底实现，确保 Linux / macOS CI 零警告通过。
2. **Windows 子进程与网络保护**
   - 所有后台调用的外部命令（`frpc.exe`、`netstat`、`reg`、`powershell`）必须设置 `CREATE_NO_WINDOW (0x0800_0000)`，防止弹出黑框闪烁。
   - `frpc` 子进程必须挂载 Windows Job Object（`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`）防孤儿进程占端口，并在启动前剥离 `HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY`（含小写）环境变量，防止本机代理拦截 FRP 握手。
3. **NSIS 与资源打包红线**
   - `build/installer-v2.nsi` 首行必须保留 `Unicode true`。
   - `build/icon.ico` 中 ≤ 128px 尺寸帧必须使用标准 32-bit BGRA BMP DIB 格式（NSIS 3.x 不兼容纯 PNG 帧图标）。
   - 应用内静默覆盖更新传给 NSIS 的 `/D=<安装目录>` 必须通过 `CommandExt::raw_arg` 置于最后一个参数且不加引号。

---

## 7. 配置向后兼容与敏感凭据红线

1. **配置平滑升级**：`AppSettings`、`ServerConnection` 等持久化结构体新增字段**必须**标注 `#[serde(default)]`（或默认值函数），确保老版本 `settings.json` 升级后零报错反序列化。
2. **敏感信息脱敏**：SSH 密码、Auth Token、私钥严禁写入 `settings.json`、应用日志、Toast 或 `crash.log`；SSH 密码一律经 DPAPI 加密写入 `secrets.json`。
3. **节点删除彻底清理**：删除服务器节点时，必须同步停止并移除关联 `frpc`、`desired_running`、体检缓存及 `secrets.json` 中的对应密钥（`save_ssh_secret(id, "")`）。

---

## 8. 提交纪律与本地排障速查

- **约定式提交**：统一使用 `feat:` / `fix:` / `refactor:` / `chore:` / `release:` 前缀；功能变更与纯结构重构分开提交，修复 Bug 保持最小改动。
- **本地一键门禁（提交前必跑）**：
  ```powershell
  python scripts/check_standards.py; cargo clippy --workspace --all-targets -- -D warnings; cargo test --workspace
  ```
- **数据目录与崩溃排查**：
  - Windows 运行数据与 `crash.log`：`%LOCALAPPDATA%\frp-console-v2\`
  - 隔离沙盒运行 E2E：`cargo test -p frp-core --test e2e -- --nocapture`（通过 `FRP_CONSOLE_DATA_DIR` 自动隔离，零干扰线上配置）

