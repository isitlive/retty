# 参与贡献（Contributing to Retty）

感谢关注并参与 Retty 的开发！无论是反馈 Bug、补充文档与翻译、改进终端兼容性还是提交代码，都非常欢迎。

在投入较大功能或架构改动之前，建议先查看 [路线图 Roadmap (#32)](https://github.com/isitlive/retty/issues/32) 与 [架构与状态约束](docs/architecture.md) 中的「核心立意与坚决不做清单（Non-Goals）」，并通过 [GitHub Issues](https://github.com/isitlive/retty/issues) 沟通方向，避免做不符合项目定位的返工。

---

## 1. 报告 Bug 与提出建议

### 报告 Bug

提交 Issue 时请尽量包含以下信息，便于快速定位：

- `retty --version` 输出、本地操作系统与架构（macOS / Linux / Windows），如涉及远端会话请同时注明远端系统与架构；
- 最小复现步骤、预期行为与实际表现；
- 复现配置问题时，可通过环境变量 `RETTY_CONFIG_DIR` 指向临时目录隔离本地配置；
- 在 **设置 → 诊断日志** 中导出自动脱敏后的诊断报告（或通过 `retty --debug` 启动复现），UI/渲染问题建议附上截图与终端行列尺寸；
- **隐私安全**：请勿在 Issue 或附件中粘贴密码、私钥、Cookie、Token 或未脱敏的内网敏感信息。

### 提出功能建议

请描述具体使用场景、现有痛点以及期望的交互方式，并先确认该需求与 Retty 的核心立意一致（不引入内置 IDE/Diff Review、Git Worktree 管理器、重型多 Agent 编排器、内置浏览器或第三方 Agent 私有硬编码）。

---

## 2. 开发环境准备

### 通用依赖

- **Rust 稳定版工具链**：版本要求见根 [`Cargo.toml`](Cargo.toml) 的 `rust-version`，并安装 `rustfmt`、`clippy` 组件以及静态 musl 目标：
  ```sh
  rustup component add rustfmt clippy
  rustup target add x86_64-unknown-linux-musl
  # 本地构建全架构发布包（./run.sh / ./scripts/bundle.sh）时另需：
  rustup target add aarch64-unknown-linux-musl
  ```
- **Python 3**：用于运行 `scripts/` 下的脚本单测与版本一致性门禁。

### 平台依赖

- **Linux（Debian / Ubuntu 示例）**：
  ```sh
  sudo apt-get install -y --no-install-recommends \
    pkg-config clang binutils linux-libc-dev \
    libxkbcommon-dev libwayland-dev libfontconfig1-dev \
    libx11-dev libx11-xcb-dev libxkbcommon-x11-dev
  ```
  打包 `.deb` 另需 `dpkg-dev` 与 `desktop-file-utils`。
- **macOS**：安装 Xcode Command Line Tools（`xcode-select --install`）。
- **Windows**：Rust MSVC 工具链与 Windows SDK（打包 MSI 另需 WiX 3）。

### 本地构建与运行

```sh
# macOS / Linux：构建带内嵌静态 daemon 的发布包并启动
./run.sh

# 仅快速编译检查工作区
cargo check --workspace --locked
```

---

## 3. 代码地图与架构红线

提交代码前请先阅读 [`AGENTS.md`](AGENTS.md) 与 [`docs/architecture.md`](docs/architecture.md)。Workspace 分层如下：

| 路径 | 职责 |
| --- | --- |
| `core/`（`retty-core`） | 纯同步、零 I/O、零墙钟、零 UI 依赖的控制面状态机（`HostLifecycleCore` / `PasteUploadCore` / `NotifyCore` / `RecoveryCore` / `PermissionsCore`） |
| `src/`（`retty`） | Rune 原生桌面 UI 与 Desktop Shell 适配器（执行 `retty-core` 返回的 `Effect`，承载 `retty-vt` 与 GPU 渲染数据面） |
| `daemon/`（`retty-daemon`） | 单机/远端守护进程（`HostMux` / `pty-holder` / `outbox` / `cache` / `inbox` / Mesh Relay / CLI 与 `retty skill`） |
| `vt/`（`retty-vt`） | 零 UI 依赖的 VT100/ANSI/OSC 解析器与软折行重排 |
| `net/`（`retty-net`） | `#![forbid(unsafe_code)]` 链接识别、端口转发、反向混合代理、Fake-IP DNS、透明桥接与 Blind Relay |
| `net-helper/`（`retty-net-helper`） | 可选、隔离的 Linux cgroup v2 eBPF 透明网络辅助进程（仅由用户显式 `sudo` 安装） |
| `i18n/app/` | 桌面端中英文案（`zh-CN.json`、`en.json`，`build.rs` 编译期校验键集一致） |
| `fuzz/` | `cargo-fuzz` 模糊测试目标 |
| `website/` | VitePress 中英双语文档站 |
| `scripts/` | 跨平台打包、回环 SSH / Xvfb / Win32 接缝测试与门禁脚本 |

### 核心约束（由测试与 CI 机械守护）

1. **守住 `retty-core` 纯核边界**：`core/src/` 严禁磁盘、网络、线程、系统墙钟（`Instant::now` / `SystemTime::now`）或 `rune` / `retty-daemon` 依赖；外部时间与事件显式传入，状态机只返回不可变 `Effect`。
2. **守住 UI 层边界**：`src/ui/` 不直接写盘、发 RPC、启动线程或直接写 PTY；可派生状态现场计算，不存冗余可变副本。
3. **版本栅栏、唯一写者与损坏免疫**：异步与定时回调携带不可变版本栅栏（如 `PasteGuard` / `HostGeneration` / `probe_id`）；持久化文件只由唯一写者通过「唯一临时文件 → `fsync` → 原子改名 → 父目录 `fsync`」落盘，遇到损坏文件拒绝静默覆写原字节。
4. **零厂商硬编码**：严禁在 `daemon/src/` 或桌面端硬编码第三方 Agent 的私有环境变量、私有路径或 transcript 启发式规则，严禁修改第三方工具私有配置。
5. **受保护契约文件**：改动 `AGENTS.md`、`docs/architecture.md`、`core/src/contracts.rs`、`src/tests/contracts.rs` 或 `daemon/tests/contracts.rs` 需要维护者显式审查（见 [`.github/CODEOWNERS`](.github/CODEOWNERS)），禁止通过删除或弱化契约断言凑测试通过。
6. **国际化同步**：新增或修改桌面 UI 可见文案时，需同步更新 [`i18n/app/zh-CN.json`](i18n/app/zh-CN.json) 与 [`i18n/app/en.json`](i18n/app/en.json)。

---

## 4. 本地验证与测试

提交 Pull Request 前，请先运行与 CI 一致的本地门禁脚本：

```sh
./scripts/check.sh
```

该脚本依次执行：

1. `cargo fmt --all -- --check`
2. `python3 -I -m unittest discover -s scripts -p 'test_*.py' -v`
3. `cargo clippy --workspace --all-targets --locked -- -D warnings`
4. `cargo check -p retty-daemon -p retty-net-helper --locked --target x86_64-unknown-linux-musl`
5. `cargo test --workspace --locked`
6. `python3 -I scripts/check_skill_version.py --cargo-check-cli`

按改动范围可选运行以下专项测试：

```sh
# 亚秒级纯核状态机契约回归
cargo test --locked -p retty-core

# 回环 OpenSSH 端到端套件（Linux；涉及 SSH、部署、daemon、文件传输或网络共享改动时推荐运行）
sh scripts/test-ssh.sh

# Windows 原生桌面 ConPTY + SendInput 套件（Windows PowerShell 7）
./scripts/test-windows-desktop.ps1

# 文档站本地预览与构建检查
cd website && npm ci && npm run docs:build
```

---

## 5. 提交与 Pull Request 流程

1. Fork 本仓库并从 `main` 创建语义清晰的分支（如 `fix/vt-wrap-edge`、`feat/settings-proxy-hint`）。
2. 提交信息推荐使用 [Conventional Commits](https://www.conventionalcommits.org/) 风格，与仓库历史保持一致，例如：
   - `feat(ui): ...`
   - `fix(daemon): ...`
   - `refactor(core): ...`
   - `docs: ...`
   - `test: ...`
   - `chore: ...`
3. 保持 PR 聚焦：每个 PR 尽量只解决一个明确问题；若改动涉及依赖，请确保 `Cargo.lock` 已同步更新（CI 全部使用 `--locked`）。
4. 涉及用户可见行为、协议版本、快捷键或架构拓扑的改动，请同步补充回归测试与文档。
5. 在 PR 描述中简要说明：**修改背景 / 改动摘要 / 本地验证命令与结果**；UI 或渲染变更请附前后对比截图。

---

## 6. 许可证

Retty 基于 [MIT License](LICENSE) 开源发布。向本仓库提交贡献即表示你同意将所提交的内容按照相同的 MIT 协议授权给本项目及所有用户。
