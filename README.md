<p align="center">
  <img src="assets/icon.png" alt="Retty 图标" width="128" />
</p>

# Retty

> 面向本地与云服务器的原生终端工作区。

Retty 基于 Rust 与 [Rune](https://github.com/anomalyco/rune) 原生 GPU 渲染构建，零 Electron、零 WebView。连接 Linux 服务器时，Retty 复用系统 OpenSSH 自动探测远端架构并部署单文件静态 musl `retty-daemon`，无需预装 Rust、root 权限、systemd 服务或修改 Shell 配置文件。

[在线文档](https://isitlive.github.io/retty/) · [快速开始](https://isitlive.github.io/retty/getting-started) · [架构与状态约束](docs/architecture.md) · [参与贡献](CONTRIBUTING.md) · [MIT 协议](LICENSE) · [路线图 Roadmap (#32)](https://github.com/isitlive/retty/issues/32)

---

## 核心特性

- **双模态工作区（工作模态 / 控制模态）**：工作模态下终端独享 100% 窗口宽度；按 `⌘ K` / `Ctrl Shift K` 进入全屏控制模态，在 **总览 · 文件传输 · 设置** 之间切换，不打断后台终端焦点。
- **关窗不掉线与零配置部署**：会话由本机或远端 `retty-daemon`（协议 `21`）+ `pty-holder` 进程池承载。桌面端内嵌 Linux `x86_64` / `aarch64` 静态 musl 二进制，SHA-256 校验后原子安装，支持平滑无感升级与原位重建。
- **BSP 多页分屏与可视化编排**：支持任意递归分屏、拖拽重切或互换窗格、放大单窗格，并内置 6 种分屏预设的图形化编排器，布局与比例持久化恢复。
- **双向文件传输与剪贴板上传**：在控制模态的「文件传输」中只读浏览在线主机目录、跨目录下载或多机广播上传（支持断点续传与 SHA-256 校验）；远程终端直接 `⌘ V` / `Ctrl Shift V` 粘贴截图或文件时自动上传至 `~/.retty/cache/` 并安全填入路径。
- **网络加速、端口转发与 Mesh**：
  - 点击远端终端中的 `localhost` / OSC 8 链接，自动按需建立并空闲回收本地转发；
  - 支持每机三态共享本机网络（**直连 / 环境变量 / 自动透明优先**），搭配可选隔离的 Linux cgroup v2 eBPF 辅助进程 `retty-net-helper`（协议 `2`，支持双栈 Fake-IP 与原地无感热重载）；
  - 内置 **Blind Relay / Mesh**（`retty relay` / `retty peers` / `retty exec`），无需额外跳板脚本即可直连内网节点；
  - 统一的光学尺寸网络图标体系与顶部实时状态芯片，清晰区分直连、环境代理、透明代理、代理断开与未生效状态。
- **统一报错条与诊断日志**：全应用异常统一收口至屏幕顶部居中报错条，配合 **设置 → 诊断日志**（脱敏内存环形缓冲、可选轮转日志文件 `logs/retty.log`、一键复制脱敏诊断报告）。
- **现代终端协议与精细偏好**：支持 Kitty 键盘协议 / `modifyOtherKeys`、OSC 8 超链接、OSC 10/11/2031 主题查询、OSC 52 剪贴板、OSC 133 命令块、OSC 7501 程序状态、DEC 2026 同步刷新、DEC 2027 字素簇与 Kitty / iTerm2 / Sixel 内联图片；支持自定义滚回深度（`500–100,000` 行）、滚轮速度、输入自动回底、行高、光标形态与 `Option as Meta`。

---

## 下载与安装

### macOS（Homebrew 推荐 / 一键脚本）

```sh
# 方式一：Homebrew Cask（推荐，自动安装 Retty.app 与 retty CLI）
brew install --cask isitlive/tap/retty
# 后续升级：brew upgrade --cask retty

# 方式二：终端一键安装脚本（HTTPS + SHA-256 校验）
curl -fsSL https://isitlive.github.io/retty/install-macos.sh | bash
```

正式版可在 [GitHub Releases](https://github.com/isitlive/retty/releases/latest) 获取，开发构建可在 [Desktop installers](https://github.com/isitlive/retty/actions/workflows/desktop-packages.yml) Artifacts 下载。各平台均附带安装包、便携包与 `.sha256` 校验文件：

| 平台 | 架构 | 安装包 | 便携包 | 支持范围 |
| --- | --- | --- | --- | --- |
| macOS | Apple Silicon (`arm64`) / Intel (`x86_64`) | DMG | `tar.gz` | 完整功能（本机与远端托管、多页分屏、文件传输、转发/共享/eBPF 管理与 Mesh） |
| Linux | `x86_64` / `arm64` | DEB | `tar.gz` | 完整功能（`.deb` 同时安装 `retty`、`retty-daemon` 与 `retty-net-helper`） |
| Windows | `x86_64` | 当前用户 MSI | ZIP | 原生 ConPTY（PowerShell / `cmd.exe`）+ 系统 OpenSSH；托管 daemon、文件传输与反向共享仅限 Unix 桌面端 |

- **自动更新**：默认后台检查 GitHub Releases（可在「设置 → 外观 → 更多偏好设置」调整），下载前强制核验 SHA-256 摘要与版本号。也支持命令行 `retty --check-update` 与 `retty --update`。
- **签名说明**：macOS 构建默认使用临时签名（未公证）；Windows 安装包未做发布者签名。

---

## 常用快捷键

以下为默认键位，均可在 **设置 → 快捷键** 中按需自定义与冲突检测：

| 操作 | macOS | Linux / Windows |
| --- | --- | --- |
| 打开工作区总览（控制模态） | `⌘ K` | `Ctrl Shift K` |
| 选择 / 连接机器 | `⌘ Shift O` | `Ctrl Shift O` |
| 打开 / 收起当前机器控制卡 | `⌘ Shift B` | `Ctrl Alt B` |
| 打开设置 | `⌘ ,` | `Ctrl ,` |
| 新建工作区 | `⌘ N` | `Ctrl Shift N` |
| 新建 / 关闭终端 | `⌘ T` / `⌘ W` | `Ctrl Shift T` / `Ctrl Shift W` |
| 切换上一个 / 下一个标签 | `⌘ [` / `⌘ ]` | `Ctrl Shift [` / `Ctrl Shift ]` |
| 向右 / 向下分屏 | `⌘ D` / `⌘ Shift D` | `Ctrl Shift D` / `Ctrl Alt D` |
| 切换分屏窗格 / 调整分隔线 | `⌘ Shift 方向键` / `⌘ Shift ⌥ 方向键` | `Ctrl Shift 方向键` / `Ctrl Shift Alt 方向键` |
| 清空当前终端历史 | `⌘ Shift K` | `Ctrl Alt K` |
| 查找历史 / 下一个 / 上一个 | `⌘ F` / `⌘ G` / `⌘ Shift G` | `Ctrl Shift F` / `Ctrl Shift G` / `Ctrl Alt G` |
| 命令块导航（OSC 133） | `⌘ ↑` / `⌘ ↓` | `Ctrl Alt ↑` / `Ctrl Alt ↓` |
| 复制命令 / 复制输出（OSC 133） | `⇧ ⌥ ⌘ C` / `⇧ ⌥ ⌘ O` | `Ctrl Shift Alt C` / `Ctrl Shift Alt O` |
| 跳到下一个待处理终端 | `⌘ Shift U` | `Ctrl Shift U` |
| 打开文件传输（Unix） | `⌘ Shift I` | `Ctrl Shift I` |
| 粘贴文本、截图或文件 | `⌘ V` | `Ctrl Shift V` |
| 放大 / 缩小 / 重置字号 | `⌘ =` / `⌘ -` / `⌘ 0` | `Ctrl Shift =` / `Ctrl Shift -` / `Ctrl Shift 0` |

---

## 控制模态、远端托管与网络组件

### 机器、工作区与 SSH 导入

- **总览与机器控制卡**：按 `⌘ K` / `Ctrl Shift K` 进入总览，三层树清晰展示「在线机器 → 工作区 → 终端」；选中任意远端机器卡即可在右侧展开等高控制卡，查看实时延迟曲线、切换网络共享模式（直连 / 环境变量 / 自动）、管理端口转发与多路路由，以及巡检/重装/卸载远端组件。
- **服务器档案与 SSH 导入**：在 **设置 → 服务器** 查看直连、跳板（`ProxyJump`）与 Blind Relay 拓扑，支持批量从 `~/.ssh/config`（含 `Include`）导入主机别名。仅保存定义不会自动联网探测或创建终端。

### Daemon 自动部署与无感升级（协议 21）

建立托管连接时，Retty 复用当前 SSH 连接检测远端架构与运行状态，仅在缺失或构建指纹变化时上传内嵌静态二进制至 `~/.retty/remote/daemon`（监听私有 Unix socket，不开放公网端口）：

| 远端状态 | Retty 行为 |
| --- | --- |
| 未安装或 socket 失效 | 上传匹配架构的静态 musl daemon，校验 SHA-256 后原子安装并启动 |
| 当前构建已在运行 | 直接复用现有进程，零上传开销 |
| 旧构建空闲（无活跃终端/传输） | 原子替换并平滑切换为新进程 |
| 协议 7–21 旧构建仍有活跃终端、传输空闲 | 立即退役并替换主控核心进程；**新开标签使用新版进程，旧标签继续由原 `pty-holder` 承载，完全保留现场** |
| 协议不兼容且仍有活跃任务 | 保持原进程并给出明确提示，绝不强杀用户任务 |

在总览的远端机器控制卡中，也可以直接查看 `retty-daemon` 与 `retty-net-helper` 的运行状态与能力标签，执行手动重装（`--ensure --restart`，不杀死已有终端）、安装/升级或卸载。

- **断线重连**：意外断线按 `1 / 2 / 5 / 10 / 30 / 60s` 指数退避自动重挂原会话；休眠唤醒触发带不可变 `probe_id` 的探活；主动断开、SSH 认证失败或主机密钥不匹配自动停止重试。
- **可选 eBPF 透明代理（`retty-net-helper`）**：Linux 远端如需让不读代理环境变量的进程透明走本机网络，可在机器控制卡一键暂存并在可见终端执行显式 `sudo retty-net-helper install`。组件仅挂载于 `/sys/fs/cgroup/retty.slice`，绝不改动全局 `iptables` 或 `/etc/resolv.conf`，升级时默认通过 `Reload` RPC 原地热重载、保留监听 socket 与已 pin eBPF maps。

---

## CLI 伴生命令与双向文件传输

在托管终端中可直接调用 `retty`（或 `"$RETTY_CLI"`），无需注册插件或修改第三方工具配置：

```sh
# 环境发现与版本绑定 Skill
retty context --json                  # 会话环境、daemon 协议与网络驱动状态
retty skill [--json|--path|--output SKILL.md]

# 多端只读观察
retty sessions [--json]               # 列出托管会话
retty observe <SESSION_ID>            # 只读跟随终端画面（不发输入、不改尺寸）

# 双向文件传输
retty send [--to NODE] [--json] [--] FILE...
retty inbox [--json]                  # 查看桌面发来的已校验文件（~/.retty/inbox/）
retty outbox [--json]                 # 查看待桌面接收的出站队列
retty cancel [--json] <TRANSFER_ID>
retty cache put [--json] [--name clipboard.png] < FILE

# 跨机 Mesh 与 Blind Relay
retty peers [--json]                  # 发现同 Relay Hub 上的在线节点
retty exec <NODE> [--cwd DIR] [--timeout SECS] [--json] [--] CMD [ARGS...]
retty relay host|join|leave|policy|status
retty relay token|serve|agent|connect # 独立 Blind Relay 工具命令
```

- **桌面端文件传输**：按 `⌘ Shift I` / `Ctrl Shift I` 打开控制模态「文件传输」，左侧切换「传输记录」与在线主机「文件浏览」（只读浏览、跨目录下载、多机拖放上传，单文件上限 4 GiB，支持暂停、断点续传与 SHA-256 校验）。
- **程序状态信号（OSC 7501）**：支持 [OSC 7501](https://control-codes.page/osc/program-status/)、`OSC 9;4`、`OSC 9 / 777 / 99` 与 `BEL`，在标签与总览中以统一状态图标提示工作、等待输入、出错与完成：
  ```sh
  printf '\033]7501;state=blocked:kind=question\007'
  printf '\033]7501;state=clear\007'
  ```

---

## 从源码构建与验证

前置依赖：稳定版 Rust（全工作区使用 `--locked`）；macOS 需 Xcode Command Line Tools；Linux 打 DEB 需 `dpkg-dev` 与 `desktop-file-utils`；Windows 打 MSI 需 Rust MSVC、Windows SDK 与 WiX 3。

```sh
# 本地与 CI 统一门禁（格式化 / 脚本单测 / Clippy / musl 交叉检查 / 全工作区测试 / Skill 版本一致性）
./scripts/check.sh

# 构建立即可用的发布包并启动（macOS / Linux）
./run.sh

# 构建各平台安装包与 SHA-256 校验文件
./scripts/build-macos.sh --dmg   # macOS .app + DMG + tar.gz
./scripts/build-linux.sh         # Linux DEB + tar.gz（内嵌双架构 musl daemon + net-helper）
./scripts/build-windows.ps1      # Windows PowerShell 7: MSI + ZIP
```

### 分层测试命令

```sh
# 零 I/O 核心状态机边界契约（亚秒级）
cargo test --locked -p retty-core

# 全工作区单元测试与集成测试
cargo test --locked --workspace

# 隔离回环 OpenSSH 端到端套件（Linux，17 项真实 sshd 场景）
sh scripts/test-ssh.sh

# 原生 Win32 桌面 SendInput + MoveWindow + ConPTY 测试（Windows PowerShell 7）
./scripts/test-windows-desktop.ps1
```

---

## 配置、日志与隐私

配置目录默认位于 `$XDG_CONFIG_HOME/retty`（Linux/macOS，回退 `~/.config/retty`）或 `%LOCALAPPDATA%\Retty`（Windows），可通过 `RETTY_CONFIG_DIR` 覆盖：

- `config.json` / `state.json`：机器、工作区、外观/终端偏好与标签/分屏运行态（采用唯一临时文件 + `fsync` + 原子替换写入，损坏文件拒绝静默覆写）。
- `inbox/` 与 `sent.json`：桌面收件副本、收据及最近 256 次发送记录。
- `logs/retty.log`（可选）：开启 **设置 → 诊断日志** 文件记录，或通过 `retty --debug` / `RETTY_LOG=debug` 启动时写入（2 MiB 滚动保留 1 份备份）；所有日志与诊断报告导出均自动脱敏 Token、密码、Authorization/Cookie 等凭据。

SSH 认证始终交给系统 OpenSSH，Retty 不保存密码；环境变量与工作区初始化命令以明文保存，请勿写入密钥或口令。

---

## 文档索引

- [在线文档站（中英双语）](https://isitlive.github.io/retty/)：设计理念、安装与更新、工作区指南、远端托管、端口转发与 eBPF/Mesh、CLI 伴生命令与 FAQ
- [架构与状态约束](docs/architecture.md)：五节点边界、`retty-core` 纯核状态机、唯一写者矩阵与扩展规范
- [产品与技术设计](docs/design.md)：对象模型、双平面交互、光学图标体系与设计演进记录
- [实现与验证](docs/progress.md)：核心模块映射、测试分层与性能基线
- [终端兼容性](docs/terminal-compatibility.md) · [内联图片兼容性](docs/graphics-compatibility.md) · [终端性能复测](docs/terminal-performance.md)
- [Daemon 协议与生命周期](daemon/README.md) · [网络算子库](net/README.md) · [路线图 Roadmap (#32)](https://github.com/isitlive/retty/issues/32)

---

## 参与贡献与许可证

- **参与贡献**：欢迎提交 Issue 与 Pull Request，贡献流程、架构红线与本地验证方式见 [CONTRIBUTING.md](CONTRIBUTING.md)。
- **开源协议**：本项目基于 [MIT License](LICENSE) 开源；内嵌的第三方组件与字体保留各自原有协议（详见 [vt/LICENSE-APACHE.txt](vt/LICENSE-APACHE.txt)、[assets/Lucide-LICENSE.txt](assets/Lucide-LICENSE.txt)、[assets/fonts/Manrope-OFL.txt](assets/fonts/Manrope-OFL.txt) 与 [assets/fonts/OFL.txt](assets/fonts/OFL.txt)）。
