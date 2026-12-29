# FRP Console 架构与开发规范（DEVELOPMENT.md）

> 本文档为 **FRP Console（Rust + GPUI）** 长期演进的工程红线与编码标准。所有新增功能、Bug 修复与重构均须严格遵守，防止代码臃肿、职责耦合与回归隐患。

---

## 1. 分层架构与依赖方向

项目采用双 Crate 严格单向分层：

```
crates/app  (frp-console)   ──▶  GPUI 界面、交互状态、系统托盘、单实例互斥、崩溃日志
        │
        ▼ (单向依赖，严禁反向引用)
crates/core (frp-core)      ──▶  纯业务逻辑与系统能力（配置/加密/frpc/SSH/健康探测/服务发现/更新器）
```

- **`frp-core` 零 UI 依赖**：严禁在 `crates/core` 引入 `gpui`、`gpui-kit` 或 `tray-icon`，保证所有核心能力可脱离 GUI 独立跑单测与沙盒 E2E。
- **异步与阻塞隔离**：所有网络 I/O、SSH、磁盘大读写、端口扫描必须在 `cx.background_executor().spawn(...)` 后台线程执行，严禁阻塞 GPUI 主渲染线程。
- **原子状态进度模型**：长时间后台任务（应用更新下载、远程 SSH 部署/卸载）统一通过 `Arc<Progress>`（`AtomicU64` / `AtomicBool` + 轻量 `Mutex<String>`）向 UI 暴露只读快照，UI 仅在任务运行期间以 150ms 定时器轮询刷新，空闲期 0 唤醒。

---

## 2. 文件规模与模块拆分红线

| 维度 | 软告警阈值 | 硬拆分红线 | 处理策略 |
|------|------------|------------|----------|
| 单个 `.rs` 文件 | 600 行 | **850 行** | 超过红线必须按职责拆为子模块目录（如 `server/{mod,overview,gateway,frps_toml}.rs`、`ssh/{mod,frps,caddy}.rs`） |
| 单个渲染/业务函数 | 150 行 | **300 行** | 提取独立私有渲染函数或子模块方法，禁止出现 500+ 行巨型 `match` |
| 单模块公开 API | 最小暴露 | — | 仅通过 `pub(super)` 或 `lib.rs` 暴露必要契约，避免跨模块直接操作内部字段 |

---

## 3. 错误处理、安全与长跑稳定性红线

1. **生产代码零 panic 原则**
   - 除 `#[cfg(test)]` 与 `build.rs` 外，**严禁使用 `.unwrap()`、`.expect()`、`todo!()`、`unimplemented!()`、`panic!()`**。
   - 所有可失败路径返回 `anyhow::Result<T>` 或优雅降级，并携带人类可读的中文上下文。
2. **远程 SSH 脚本安全规范**
   - 统一使用 `SUDO="" ; [ "$(id -u)" -ne 0 ] && SUDO="sudo"`；**向命令传递环境变量必须使用 `$SUDO env KEY=VAL cmd`**，严禁 `$SUDO KEY=VAL cmd`（`root` 下 `$SUDO` 为空会引发 `command not found`）。
   - 所有远端网关操作必须遵守**零侵入红线**：当 `gateway_mode == ExternalGateway`（443 已被 Nginx / 面板等占用）时，严禁安装、覆盖或卸载远端网关软件。
   - 破坏性远端操作（卸载 `frps`、卸载 `Caddy`）必须经过**前端二次确认**，并在执行前明确提示影响范围。
3. **本地配置与长跑内存上限**
   - 配置文件写入一律走 `write_atomic`（PID 隔离临时文件 + 替换失败清理），防止断电或杀软锁文件破坏 `settings.json`。
   - 数据目录统一经 `frp_core::settings::data_dir()` 获取，支持 `FRP_CONSOLE_DATA_DIR` 环境变量以便 E2E 沙盒完全隔离。
   - 所有内存队列/历史数组必须设置固定上限（应用日志 ≤ 300 条、趋势采样 ≤ 20 点、本地日志文件读取仅 `SeekFrom::End` 尾部 ≤ 64 KB、托盘事件循环 `while let` 一次性排空）。

---

## 4. UI / 交互设计规范（GPUI）

1. **浮层与遮罩防穿透**
   - 所有 `.absolute()` 模态弹窗遮罩与浮动 Toast 卡片**必须**加 `.occlude()` + `on_mouse_down`（左右键）与 `on_scroll` 的 `cx.stop_propagation()`，杜绝点击或滚动穿透下层控件。
   - 模态弹窗卡片必须加 `.max_h(relative(0.92)).overflow_y_scroll()`，保证 `920×600` 最小窗口下底部操作按钮始终可见。
2. **表单与报错体验**
   - 表单校验失败时必须**保留弹窗与所有已填内容**，在弹窗内行内高亮报错，严禁清空表单或关闭弹窗。
   - `InputState` 的 `cx.observe` 回调会因光标闪烁与失焦触发，严禁在其中无条件重置状态，必须先判断当前弹窗激活且文本确实变化。
3. **品牌与文案一致性**
   - 用户可见界面、托盘提示、安装包、生成配置注释统一使用 **「FRP 控制台」 / 「FRP Console」**，不再出现内部代号（如 `v2`）。
   - 底层配置存储目录名（`frp-console-v2`）保持兼容稳定，避免老用户升级丢失数据。

---

## 5. 依赖、测试与发布门禁

- **依赖克制**：新增任何第三方 crate 前必须确认标准库或现有依赖无法简洁解决，避免编译时间与二进制体积膨胀。
- **合并前强制门禁（缺一不可）**：
  1. `cargo clippy --workspace --all-targets -- -D warnings` → **0 警告**
  2. `cargo test --workspace` → **全部单元测试 + 隔离沙盒 E2E（`crates/core/tests/e2e.rs`）通过**
  3. 每次修复真实 Bug 或新增核心状态流转，必须补充至少 1 条对应的单元测试或 E2E 回归用例。
- **版本发布规范**：同步更新根 `Cargo.toml` 与 `build/installer-v2.nsi` 的版本号，推送 `v2-gpui`、`main` 与 `vX.Y.Z` 注解标签，由 GitHub Actions 自动构建 Windows / Linux / macOS 全平台产物。
