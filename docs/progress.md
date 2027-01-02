# Retty 实现与验证

当前实现（`v3.0.0`，Daemon 协议 `24`）落实 [产品设计](design.md) 的三层对象模型与 [架构与状态约束](architecture.md) 的五节点边界。构建与使用入口见 [README](../README.md)。

---

## 1. 核心模块实现地图

| 能力领域 | 代码位置与行为摘要 |
| :--- | :--- |
| **纯核控制面** | `core/src/`（`retty-core`）：`HostLifecycleCore`、`PasteUploadCore`、`NotifyCore`（含聚焦响铃统一路由）、`RecoveryCore`、`PermissionsCore` 五个零 I/O、零墙钟状态机，由 `core/src/contracts.rs` 机械守护。 |
| **启动与持久化** | `src/app.rs` 恢复活跃工作区与终端；`src/storage.rs` 后台合并写入 `config.json` / `state.json`（同目录唯一临时文件 `fsync` + 原子替换 + 父目录 `fsync`），损坏配置文件自动切入临时工作区并拒绝覆写原字节。 |
| **双模态 UI 与图标** | `src/ui.rs`、`src/ui/tabs.rs`、`src/ui/switcher/`、`src/ui/tools.rs`、`src/ui/tools_network.rs` 实现横向/竖向双模式工作模态（含固定黑板标签与黑板模式终端联动状态点、左卡双行轻卡片与拖宽限位）与全屏三标签控制模态（总览图 + 右侧等高控制卡 / 文件传输 / 设置）；`src/ui/icons.rs` 与 `src/ui/icons/network.rs` 提供 24pt 光学尺寸图标族与全新设计的网络状态图标（直连 / 代理 / 代理异常 / 断连）。 |
| **Workspace 共享黑板** | `daemon/src/{board,board_cli}.rs`、`src/board.rs`、`src/ui/{board,markdown}.rs`、`core/src/notify.rs` 实现协议 `24` 工作区黑板（CRC32 WAL 原子压缩、流式 `board_watch_stream`、成员 `scope`/`branch`/`cwd` 自报与编号、公开帖子与合并被动回执、收件箱、`@human` 与未认领提醒、唯一置顶 Task 与点名派发、待命说明一键复制、按帖引用、检索、阻塞或流式监听、归档与导出）及工作模态独立固定黑板标签（Pinned Board Tab）。 |
| **统一报错条与诊断日志** | `src/ui/error_strip.rs` 在顶部居中统一呈现 `active_errors`；`src/debug_log.rs` 与 `net/src/diag.rs` 提供单锁 600 条脱敏内存缓冲、可选 2 MiB 滚动文件日志 `logs/retty.log`（`--debug` / `RETTY_LOG`）及 **设置 → 诊断日志** 报告导出。 |
| **外观、终端偏好与快捷键** | `src/appearance.rs`、`src/shortcuts.rs`、`src/ui/forms/settings/` 提供主题/字号/行高/光标/滚动速度/滚回深度/`Option as Meta`/词元字符集配置、实时终端预览、分类快捷键自定义与冲突检测；`i18n/app/` 中英文案经 `build.rs` 编译校验。 |
| **BSP 多页分屏** | `src/split.rs`、`src/app/groups.rs`、`src/app/restore.rs` 实现递归 BSP 分屏树、6 预设可视化 `SplitComposer`、拖拽切分与互换、单窗格放大及比例持久化。 |
| **终端引擎与输入** | `vt/`（`retty-vt`）、`src/terminal.rs`、`src/app/input.rs`、`src/interact.rs`、`src/render.rs`、`src/history.rs` 实现零唤醒空载调度、后台线程 Direct PTY 解析、零拷贝 `row_gen` 网格渲染与矢量方框/块元素绘制、单遍软折行重排、可配置 `500–100,000` 行滚回、IME 预编辑、Kitty/iTerm2/Sixel 原始 PNG/JPEG 透传内联图片、OSC 8/52/133/7501 与 DEC 2026/2027。 |
| **远端部署与组件运维** | `src/deploy.rs`、`src/hosts.rs`、`src/hosts/components.rs` 复用 SSH 探测架构与组件状态，自动上传内嵌双架构静态 musl `retty-daemon`（SHA-256 校验 + `--ensure [--restart]` 平滑替换主控核心）；总览机器控制卡支持 `retty-daemon` 巡检、重装与卸载。 |
| **网络转发、混合代理与 Mesh** | `net/`（`#![forbid(unsafe_code)]`）实现链接重写、按需端口转发、HTTP/1.1 keep-alive 连接池与 DNS 缓存反向混合代理（HTTP/CONNECT、SOCKS5、SOCKS4a + 系统代理接力）、零空载唤醒 Blind Relay / Mesh 与高速 `mesh exec`。 |
| **双向文件与剪贴板** | `src/inbox/`、`src/upload.rs`、`src/paste.rs` 与 `daemon/src/{transfer,cache,cli}.rs` 实现只读目录浏览、BDP 慢启动与 256 KiB 缓冲并发断点续传下载（同盘硬链接导出）、多机广播上传（`rsync`/`scp`/SSH stdin）、SHA-256 收据与 `PasteGuard` 远端粘贴上传。 |
| **批量导入与托盘** | `src/import.rs` 离线解析 `~/.ssh/config`（含 `Include`）与粘贴地址并去重；`src/tray.rs` 驱动原生状态栏摘要菜单。 |

---

## 2. 自动化验证矩阵

### 日常与 CI 统一入口（`./scripts/check.sh`）
单条命令串联以下全部门禁（`v3.0.0` 全绿）：
1. `cargo fmt --all -- --check`
2. `python3 -I -m unittest discover -s scripts -p 'test_*.py' -v`（12 项脚本单测：版本门禁、Homebrew Cask 渲染、Rune 上游同步与二分）
3. `cargo clippy --workspace --all-targets --locked -- -D warnings`
4. `cargo check -p retty-daemon --locked --target x86_64-unknown-linux-musl`
5. `cargo test --workspace --locked`（含 `retty-core` 契约、`retty-vt` 状态机/重排/图形/TUI 回放、`retty-net` 代理/转发/脱敏/Relay、`retty-daemon` 验收、`retty` 无窗口布局审计/图标轮廓覆盖/随机猴测试）
6. `python3 -I scripts/check_skill_version.py --cargo-check-cli`（验证 workspace 版本、`SKILL.md` frontmatter、`docs/`、`website/` 与实测 CLI JSON 输出完全一致）

### 真实接缝与平台回归套件
- **回环 OpenSSH 端到端套件（`sh scripts/test-ssh.sh`）**：启动隔离临时 `sshd`，执行真实 SSH 集成测试，覆盖自动部署、连接复用、Blind Relay / 多路路由无感切换、端口占用自动回退、弱网断点续传、终端协商、远端组件巡检 + `--ensure --restart` 进程替换 + 卸载等全链路。
- **弱网限速回环（`RETTY_TEST_SLOW_LINK=1 sh scripts/test-ssh.sh`）**：验证 64 MiB 传输中断重连期间交互输入不被阻塞。
- **Xvfb 原生桌面与终端图形/按键接缝**：`scripts/test-desktop.py`、`scripts/test-keys.py`、`scripts/test-terminal.py`、`scripts/test-terminal-graphics.py`、`scripts/test-terminal-tui.py`。
- **深度随机化与 `cargo-fuzz`**（Nightly 流水线）：`vt_parser`、`proxy_and_relay`、`daemon_protocol_and_graphics` 与高步数 `headless_ui_randomized_monkey_invariants`。
- **macOS / Windows CI 覆盖**：[desktop-packages.yml](../.github/workflows/desktop-packages.yml) 采用 `macos-arm64`（`macos-latest`）与 `macos-x86_64`（`macos-15-intel`）双架构并行构建，配合 [macos-fallback-rescue.yml](../.github/workflows/macos-fallback-rescue.yml) 自动识别并定向重跑因 hosted runner 配额取消的任务；Windows 原生 ConPTY + SendInput 由 `scripts/test-windows-desktop.ps1` 验证。

---

## 3. 已知边界

- 托管模式依赖 OpenSSH 非交互登录、Unix socket 转发与可执行用户主目录；密码交互或禁用转发的服务器可使用普通 SSH 模式。
- 反向网络共享通过代理环境变量（`HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY` / `NO_PROXY`）生效，适用于遵守代理变量的程序。
- Windows 桌面端当前仅支持本地 ConPTY 与普通 OpenSSH（不含托管 daemon、收发箱与反向网络共享）。
- 物理 ARM64 主机、广域高丢包网络与各类第三方输入法细节仍需持续实机复测。

---

## 4. 历史性能基线参考

### 发布版 CPU 文本样式生成（Linux，`perf_render` 120×40 中英混排 500 次采样）

```sh
cargo test --release --locked -p retty perf_render -- --ignored --nocapture
```

| 场景 | 优化前中位数 | 优化后中位数 | 优化后 P95 |
| --- | ---: | ---: | ---: |
| 普通画面 | 242 µs | 103 µs | 122 µs |
| 启用搜索高亮 | 790 µs | 256 µs | 266 µs |

### 弱网流控对比（双方向 +30 ms 延迟、2 MiB/s 限速、64 MiB 下载期间 9 次 Shell 往返）

| 静态 Linux x86_64 服务端 | 中位数 | 最慢一次 |
| --- | ---: | ---: |
| 早期无流控连续发送 | 1074 ms | 1151 ms |
| 启用接收端自适应额度流控 | 114 ms | 147 ms |

### macOS Apple Silicon 早期 Debug 离屏基线（`1280×800 @2x`，121 帧 60 fps）

| 测量项 | 指标与结果 |
| --- | --- |
| 离屏空载渲染（`/bin/sh`） | GPU 初始化 `18.3 ms`；首帧 `35.94 ms`；帧 CPU `mean 0.334 ms`、`p50 0.220 ms`、`p95 0.277 ms`、`p99 7.090 ms`；超 16.67 ms 预算 `0/120` 帧 |
| 本地 daemon 生命周期（5 次均值） | 冷启动 + `hello`：`10.39 ms`；创建会话 `1.99 ms`；首帧挂接 `14.18 ms`；快照 `14.03 ms` |
