<p align="center">
  <img src="assets/icon.png" alt="Retty 图标" width="128" />
</p>

# Retty

> 面向本地与云服务器的原生终端工作区。

Retty 使用 Rust 与 [Rune](https://github.com/anomalyco/rune) 构建，兼顾原生桌面性能与持久化远程开发体验。通过 SSH 连接服务器时，Retty 会自动识别远端平台并部署或复用单文件静态 `retty-daemon`，无需预装 Rust、root 权限或 systemd 服务。

[在线文档](https://isitlive.github.io/retty/) · [终端与分屏](website/public/images/workspace-zh.png) · [工作区总览](website/public/images/overview-zh.png) · [文件传输](website/public/images/files-zh.png) · [路线图 Roadmap (#32)](https://github.com/isitlive/retty/issues/32)

---

## 核心特性

- **关窗不掉线**：会话由本机或远端 `retty-daemon`（协议 `20`）托管，重连自动恢复 Shell、进程、目录、屏幕与滚回历史，不重放初始化命令与未提交输入。
- **零配置远端部署**：桌面端内置 Linux `x86_64` / `aarch64` 静态 musl daemon，首次连接按 SHA-256 校验上传并原子安装，后续代码变更按构建指纹自动无感升级。
- **机器、工作区与分屏**　点击机器进入主页，按需创建工作区或临时终端。用 `⌘ K` / `Ctrl Shift K` 切换终端。组合或拆开分屏时，终端中的进程继续运行。
- **双向文件与剪贴板**　从机器行的文件夹浏览、下载和上传文件，在「传输记录」查看进度。文件传输支持暂停、断点续传与 SHA-256 校验。直接使用 `⌘ V` / `Ctrl Shift V` 粘贴截图或文件时，Retty 会上传到远端缓存并插入路径。
- **延迟、端口转发与网络共享**　点击机器行的延迟值查看历史、添加转发或开启共享。也可直接点击远程终端中的 `localhost` 链接建立或复用本地转发。
- **画布**　从终端菜单打开，或运行 `retty view report.md` 在终端旁阅读 Markdown、公式、图表与图片。可在副本上编辑并把反馈发回终端。
- **现代终端协议**：支持 Kitty 键盘协议 / `modifyOtherKeys`（区分 `Shift+Enter` 与 `Enter`）、OSC 8 超链接、OSC 10/11/2031 主题查询、OSC 133 命令块、DEC 2026 同步刷新、DEC 2027 字素簇及 Kitty / iTerm2 / Sixel 内联图片。

---

## 下载与安装

### macOS（Homebrew 推荐 / 一键脚本）

```sh
# 方式一：Homebrew Cask（推荐，安装与升级一步到位，自动装好 Retty.app 与 retty CLI）
brew install --cask isitlive/tap/retty
# 后续升级：brew upgrade --cask retty

# 方式二：零成本终端一键脚本（HTTPS + SHA-256 校验，免 Gatekeeper 弹窗）
curl -fsSL https://isitlive.github.io/retty/install-macos.sh | bash
```

正式版可在 [GitHub Releases](https://github.com/isitlive/retty/releases) 下载，开发期产物可在 [Desktop installers](https://github.com/isitlive/retty/actions/workflows/desktop-packages.yml) Artifacts 获取。每个平台均附带安装包、便携包与 SHA-256 校验文件。

| 平台 | 架构 | 安装包 | 便携包 | 支持范围 |
| --- | --- | --- | --- | --- |
| macOS | Apple Silicon (`arm64`) / Intel (`x86_64`) | DMG | `tar.gz` | 完整功能（本机与远端托管、画布、文件传输、转发/共享） |
| Linux | `x86_64` / `arm64` | DEB | `tar.gz` | 完整功能（本机与远端托管、画布、文件传输、转发/共享） |
| Windows | `x86_64` | 当前用户 MSI | ZIP | 原生 ConPTY（PowerShell / `cmd.exe`）+ 系统 OpenSSH；托管 daemon、文件传输与反向共享仅限 Unix 桌面端 |

- **自动更新**：默认后台检查 GitHub Releases（可在「设置 → 外观 → 更多偏好设置」关闭或手动检查），下载前强制校验 SHA-256 摘要，并核对版本与签名。支持命令行 `retty --check-update` 与 `retty --update`。
- **签名说明**：macOS 构建默认采用本机临时签名（未公证）；Windows 安装包未做发布者签名。

---

## 常用快捷键

| 操作 | macOS | Linux / Windows |
| --- | --- | --- |
| 设置 | `⌘ ,` | `Ctrl ,` |
| 工作区总览 | `⌘ K` | `Ctrl Shift K` |
| 新建工作区 | `⌘ N` | `Ctrl Shift N` |
| 新建 / 关闭终端 | `⌘ T` / `⌘ W` | `Ctrl Shift T` / `Ctrl Shift W` |
| 切换标签 | `⌘ [` / `]` | `Ctrl Shift [` / `]` |
| 向右 / 向下分屏 | `⌘ D` / `⌘ Shift D` | `Ctrl Shift D` / `Ctrl Alt D` |
| 选择机器 | `⌘ Shift O` | `Ctrl Shift O` |
| 展开或收起侧栏 | `⌘ B` | `Ctrl Shift B` |
| 连接与端口 | `⌘ Shift B` | `Ctrl Alt B` |
| 通知 / 下一个待处理终端 | `⌘ Shift M` / `⌘ Shift U` | `Ctrl Shift M` / `Ctrl Shift U` |
| 切换窗格 / 调整分隔线 | `⌘ Shift 方向键` / `⌘ Shift ⌥ 方向键` | `Ctrl Shift 方向键` / `Ctrl Shift Alt 方向键` |
| 粘贴文本、截图或文件 | `⌘ V` | `Ctrl Shift V` |
| 查找历史 / 搜索文件传输 | `⌘ F` | `Ctrl Shift F` |
| 打开 / 收起画布 | `⌘ Shift E` | `Ctrl Shift E` |
| 全屏 / 并排切换 | `⌥ ⌘ E` | `Ctrl Alt E` |
| 画布发送并回车 / 仅填入 | `⌘ Enter` / `⌘ Shift Enter` | `Ctrl Enter` / `Ctrl Shift Enter` |
| 打开文件传输（Unix） | `⌘ Shift I` | `Ctrl Shift I` |
| 命令块导航 / 复制命令或输出（OSC 133） | `⌘ ↑/↓` · `⇧⌥⌘ C/O` | `Ctrl Alt ↑/↓` · `Ctrl Shift Alt C/O` |

---

## 服务器托管与自动化

点击侧栏的机器名或用「机器」旁的 **+** 选择服务器。机器主页提供「新建工作区」和「新建临时终端」，也可以回到已有的临时终端。进入机器只建立所需的连接。新建工作区后会保留空白页，直到你明确创建终端。

| 想做的事 | 入口 |
| --- | --- |
| 浏览、上传或下载文件 | 托管机器行的文件夹。面板下方的「传输记录」可查收发进度和历史 |
| 查看延迟、共享本机网络或管理转发 | 点击机器行的信号和毫秒数。更多诊断在「连接详情」 |
| 编辑服务器 | 右键点击机器名，或打开「设置 → 服务器」 |
| 查看终端提醒和待收文件 | 右上角的铃铛 |
| 按状态找终端 | 打开工作区总览，点顶部对应的状态计数 |

### SSH 导入和密钥

在「设置 → 服务器」添加地址或从 `~/.ssh/config` 批量导入。读取本地配置时会处理 `Include`。导入预览默认收起 GitHub、GitLab 等代码托管服务，展开后可以逐项勾选。只保存定义时不会创建工作区或终端。重启后，尚未使用的导入项不会被逐台探测。

- 导入使用具体的 `Host` 别名和 `HostName` 地址，`IdentityFile` 仅提供可选的密钥路径。Retty 用独立的 SSH 通道连接这些新导入的主机。请在服务器详情中填写需要的用户名、端口、跳板与备用通道。已有连接定义保持原有行为。
- 可在列表下方设默认 SSH 密钥。通道指定的密钥优先，其次是服务器密钥、默认密钥。留空时交给 OpenSSH 选择。配置中只保存路径。
- 服务器超过 8 台时可按 `/` 搜索名称、别名、地址、用户名和端口，用方向键与回车选择。在多台服务器间切换会保留各自的修改，保存后用于后续连接。

### Daemon 自动部署与无感升级

每次建立托管连接时，Retty 通过现有 SSH 连接检测远端架构与运行态，仅在构建指纹变化时上传内嵌的 `retty-daemon`（位于远端 `~/.retty/remote/`，私有 Unix socket，不开放公网端口、不修改 Shell 配置）：

| 远端状态 | Retty 行为 |
| --- | --- |
| 未安装或 socket 失效 | 上传匹配架构的静态 daemon，校验 SHA-256 后原子安装并启动 |
| 当前构建已在运行 | 直接复用，不重复上传 |
| 旧构建空闲（无活跃终端/传输） | 原子替换后平滑切换为新进程 |
| 协议 7–20 旧构建仍有活跃终端、传输空闲 | 立即切换主控核心进程；新标签用新版 PTY 进程，旧标签继续沿用原进程保留现场 |
| 协议不兼容且仍有活跃任务 | 保持原进程并提示，不强杀用户任务 |

- **断线重连**：意外断线按 `1 / 2 / 5 / 10 / 30 / 60s` 退避重挂原会话；主动断开、认证失败或主机密钥错误会停止重试。
- **只读观察**：在托管主机上执行 `retty sessions` 与 `retty observe <会话ID>` 可多端只读跟随画面，不发送输入也不改窗口尺寸。
- **网络转发与压缩**：新建 SSH 连接默认启用无损压缩（可用 `RETTY_SSH_COMPRESSION=0` 关闭）；托管模式将终端/文件通道与端口转发通道分离；点击远程 `http://localhost:PORT` 或 OSC 8 链接自动建立本地映射。

---

## 画布与文件收发

在运行中的标签按 `⇧ ⌘ E` 或 `Ctrl Shift E` 打开画布。可从终端选区开始，也可以在 macOS 或 Linux 的托管终端中运行以下示例。

```sh
retty context --json
printf '# Build report\n\n8 tests passed.\n' | retty view --title report.md
```

![终端测试输出与画布中的报告](website/public/images/canvas-zh.png)

- 选择「仅填入」可在终端内检查内容。选择「发送并回车」会将内容提交给当前程序，在 Shell 中可能直接执行命令。
- 超过 2048 个 UTF-8 字节、指定「作为文件」，或程序未启用括号粘贴且文本含换行时，终端收到文件路径。上传中切换标签会取消这次投递。已填入的内容会留在原终端，待发的回车会取消。
- 收起画布会保留当前标签里的编辑。结束会话或退出应用前请另存重要内容。详细步骤见[画布与文件传输](website/agents/index.md)。

### 双向文件传输

在机器行点文件夹进入只读目录浏览器。下载可直接选择文件，也可按路径拉取。上传和拖放先确认接收机器，文件送到对方的 Retty 收件箱（`~/.retty/inbox/`）。在远程终端粘贴文件则会上传到缓存并插入路径。

```sh
# Agent / 远端脚本发文件到桌面（离线自动排队，重连后校验 SHA-256 续传）
retty send ./report.pdf
retty send --json -- "实验结果 01.csv" ./chart.png

# Agent 查看桌面主动发来的文件（位于 ~/.retty/inbox/）
retty inbox --json
```

- **收文件**　点机器行的文件夹选择远端文件。可以跨目录多选、筛选文件名或粘贴多行路径。接收列表支持暂停、续传、批量导出和自动保存副本。
- **发文件**　在所选机器的文件面板点「上传」，或把本机文件拖到这里。确认文件和目标机器后发送，单文件上限 4 GiB。点顶栏进度查看任务，点「传输记录」查看已接收和已发送文件。
- 剪贴板粘贴的图片与远端文件存放在独立缓存目录 `~/.retty/cache/`（上限 8 GiB，超过 24 小时自动清理）；普通多行粘贴保留浮动确认，防止误执行命令。

### 外部程序状态信号（OSC 7501）

支持 [OSC 7501](https://control-codes.page/osc/program-status/) 的程序可在标签、后台页面或收起的机器行展示工作/等待/出错/完成标记：

```sh
printf '\033]7501;state=blocked:kind=question\007'
printf '\033]7501;state=clear\007'
```

---

## 从源码构建与验证

前置依赖：较新的稳定版 Rust（全工作区固定 `Cargo.lock`，统一使用 `--locked`）；macOS 需 Xcode Command Line Tools；Linux 打 DEB 包需 `dpkg-dev` 与 `desktop-file-utils`；Windows 打 MSI 包需 Rust MSVC、Windows SDK 与 WiX 3。

```sh
# 构建立即可用的发布包并启动（macOS / Linux）
./run.sh

# 仅构建各平台安装包与校验文件
./scripts/build-macos.sh --dmg   # macOS .app + DMG + tar.gz
./scripts/build-linux.sh         # Linux DEB + tar.gz（内嵌双架构 musl daemon）
./scripts/build-windows.ps1      # Windows PowerShell 7: MSI + ZIP
```

### 常用检查与测试

```sh
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace

# 零 I/O 核心状态机单测（毫秒级）
cargo test --locked -p retty core::

# 隔离回环 OpenSSH 端到端套件（Linux）
scripts/test-ssh.sh

# 原生 Win32 桌面 SendInput + MoveWindow + ConPTY 测试（Windows PowerShell 7）
./scripts/test-windows-desktop.ps1
```

---

## 配置与隐私

配置目录默认位于 `$XDG_CONFIG_HOME/retty`（Linux/macOS，回退 `~/.config/retty`）或 `%LOCALAPPDATA%\Retty`（Windows），可通过 `RETTY_CONFIG_DIR` 覆盖：

- `config.json` / `state.json`：机器、工作区、外观设置与标签/分屏运行态。
- 画布中未发出的文字和文档修改留在内存中，未写回原文件。
- `inbox/` 与 `sent.json`：桌面收件副本、收据及最近 256 次发送记录。

SSH 认证始终交给系统 OpenSSH，Retty 不保存密码；环境变量与工作区初始化命令以明文保存，请勿写入密钥或口令。

---

## 文档索引

- [在线文档站（中英双语）](https://isitlive.github.io/retty/)：产品理念、安装与更新、工作区指南、远端托管、端口转发与 eBPF/Mesh、画布与架构总览
- [路线图 Roadmap (#32)](https://github.com/isitlive/retty/issues/32)：通知、统一 Hook 与移动端 Companion、草稿本多媒体、多节点网络、日志与自定义快捷键演进规划
- [架构与状态约束](docs/architecture.md)：五节点边界、`core/` 零 I/O 状态机、唯一写者矩阵与扩展规范
- [产品设计](docs/design.md)：对象模型、交互细则与 Agent 接入协议
- [终端兼容性](docs/terminal-compatibility.md) · [内联图片兼容性](docs/graphics-compatibility.md) · [终端性能复测](docs/terminal-performance.md)
- [实现与验证](docs/progress.md) · [macOS 原生回归](docs/macos-testing.md)
- [Daemon 协议与生命周期](daemon/README.md) · [网络通道](net/README.md)
