<div align="center">
  <img src="assets/icon.png" alt="Retty 图标" width="112" />
  <h1 align="center">Retty</h1>
  <p><strong>面向本地与云服务器的原生终端工作区。</strong></p>
  <p>
    <a href="https://isitlive.github.io/retty/">在线文档</a> ·
    <a href="https://isitlive.github.io/retty/getting-started">快速开始</a> ·
    <a href="docs/architecture.md">架构设计</a> ·
    <a href="CONTRIBUTING.md">参与贡献</a> ·
    <a href="LICENSE">MIT License</a>
  </p>
</div>

Retty 基于 Rust 与 [Rune](https://github.com/anomalyco/rune) 原生 GPU 渲染构建，零 Electron、零 WebView。连接 Linux 服务器时，复用系统 OpenSSH 自动部署单文件静态 musl `retty-daemon`，无需预装 Rust、root 权限、systemd 服务或修改 Shell 配置。

---

## 核心特性

- **关窗不掉线与零配置部署**：内嵌双架构静态 musl `retty-daemon`（协议 `24`，向后兼容 `20–23`）+ `pty-holder` 进程池，自动探测上传、断线退避重连，支持不杀会话的原地无感升级。
- **双模态工作区、双模式标签栏与 BSP 分屏**：支持横向顶栏或左侧竖向双卡片侧栏（可拖宽限位），按 `⌘ K` / `Ctrl Shift K` 进入全屏控制模态（总览 · 文件传输 · 设置）；支持任意递归分屏、拖拽互换与预设编排。
- **Workspace 共享黑板与双向文件传输**：同工作区的成员可以置顶目标与任务，公开讨论，点名需要回应的人，查看分工与已读状态，并归档或导出 Markdown；控制模态支持只读浏览远端目录、跨目录下载、多机广播上传（断点续传 + SHA-256 校验）与剪贴板图片/文件上传。
- **端口转发、网络共享与 Mesh**：点击远端 `localhost` 链接按需转发；支持按主机一键开启零 root 反向混合代理共享（HTTP/HTTPS/SOCKS5/SOCKS4a，注入代理环境变量并自动接力本机系统代理）；内置 Blind Relay / Mesh 跨机直连。
- **无状态 CLI 与现代终端协议**：在托管终端内直接调用 `retty` 伴生命令与版本自检 Skill（`retty skill --check`/`--sync`），不修改第三方工具配置；支持 Kitty 键盘、OSC 8/52/133/7501、DEC 2026/2027 与 Kitty / iTerm2 / Sixel 内联图片。

---

## 安装

### macOS

```sh
# Homebrew Cask（推荐）
brew install --cask isitlive/tap/retty

# 或一键脚本（HTTPS + SHA-256 校验）
curl -fsSL https://isitlive.github.io/retty/install-macos.sh | bash
```

### 全平台发行包

前往 [GitHub Releases](https://github.com/isitlive/retty/releases/latest) 下载对应安装包、便携包与 `.sha256` 校验文件（支持内置自动更新及 `retty --update`）：

| 平台 | 架构 | 格式 | 说明 |
| --- | --- | --- | --- |
| macOS | `arm64` / `x86_64` | DMG / `tar.gz` | 完整功能（临时签名，未公证） |
| Linux | `x86_64` / `arm64` | DEB / `tar.gz` | 完整功能（含 `retty`、`retty-daemon`） |
| Windows | `x86_64` | MSI / ZIP | 原生 ConPTY + 系统 OpenSSH（托管 daemon 与文件传输仅限 Unix） |

---

## 快速上手

- **常用快捷键**：`⌘ K` 总览 · `⌘ D` / `⌘ Shift D` 分屏 · `⌘ Shift I` 文件传输 · `⌘ ,` 设置（Linux / Windows 将 `⌘` 换为 `Ctrl Shift` 或 `Ctrl`），完整键位可在应用内自定义或查看 [使用指南](https://isitlive.github.io/retty/guide/workspace)。
- **终端伴生 CLI**（托管会话内直接可用，完整说明见 [CLI 与文件传输](https://isitlive.github.io/retty/agents/)）：

```sh
retty context --json                            # 会话环境、协议与网络代理状态
retty skill [--check VER | --sync SKILL.md]     # 导出或校验版本绑定的无状态 Skill 文档
retty board show --json                         # 置顶 Task、在线成员与最近消息索引
retty board task "实现并验证重试" --to codex01   # 保存置顶 Task 并原子点名派发
retty board inbox --unread --index              # 查找点名给自己或 @all（全体 Agent）的未读消息
retty send FILE...                              # 发送文件至桌面收件箱（或 --to NODE 跨机传输）
retty inbox --json                              # 查看桌面发来的已校验文件
retty peers --json && retty exec NODE -- CMD
```

### 在工作区黑板上协作

普通终端沿用原来的标题，每个工作区从 `term01` 开始分配通信名。Agent 通过 `board status` 自报后，标题显示编号名，例如 `Review Agent` 对应 `reviewagent01`。手动设置的标题和通信名优先。

在「总览」选中工作区开启「黑板模式」后，工作模态标签栏最左侧会固定出现专属 **黑板标签（Pinned Board Tab）**，终端标签同步显示 Agent 监听/工作/阻塞联动状态点。**讨论对整个工作区公开**。发送时选定需要提醒的成员，或用 `@all` 提醒所有 Agent（不含 `human`；需要提醒人类时需显式点名 `@human`）。Agent 收件箱列出发给自己及 `@all` 的消息，人类收件箱只列出显式 `@human` 的消息，支持未认领（unpicked）提醒与桌面 `@human` 通知。展开消息后需手动点击「标为已读」才会留下已读回执，发件人不会因此收到新提醒；支持独立全宽画布及拖动调整底部输入框高度。

```sh
retty board status --agent "Review Agent" --task "Standby" --state idle
retty board task "核查文件重试并跑 check.sh" --to reviewagent01
retty board post --to build01 --body "请复核窄窗布局" --ref src/ui/board.rs:120
retty board wait --timeout 600 --json           # 或 --follow 流式输出逐条事件
```

对 Agent，`retty board wait`（含 `--follow`）默认采用未读驱动，无需维护游标或轮次号，完整送达即自动静默记录已读回执；桌面端人类仍手动点击「标为已读」或通过回复确认原帖。协议 24 新增流式黑板订阅（`board_watch_stream`）、WAL 持久化与高性能二进制差分帧，并向下兼容协议 20–23 守护进程。详见[协作流程](docs/design.md#工作区黑板的协作流程)。

---

## 从源码构建

需要稳定版 Rust（详见 [CONTRIBUTING.md](CONTRIBUTING.md) 中的各平台依赖与打包说明）：

```sh
./run.sh            # 构建并启动发布包（macOS / Linux）
./scripts/check.sh  # 运行格式、Clippy、musl 交叉检查、全工作区测试与版本门禁
```

---

## 文档与参与贡献

- **用户文档**：[在线文档站（中英双语）](https://isitlive.github.io/retty/)（安装更新、工作区指南、远端托管、网络共享与 Mesh、CLI 与 FAQ）
- **工程文档**：[架构与状态约束](docs/architecture.md) · [产品设计](docs/design.md) · [切换与提醒](docs/interaction.md) · [实现与验证](docs/progress.md) · [Daemon 协议](daemon/README.md) · [网络算子库](net/README.md)
- **参与贡献**：欢迎提交 Issue 与 PR，详见 [CONTRIBUTING.md](CONTRIBUTING.md)

## 许可证

本项目基于 [MIT License](LICENSE) 开源；内嵌的第三方组件与字体保留各自原有协议（见 [vt/LICENSE-APACHE.txt](vt/LICENSE-APACHE.txt)、[assets/Lucide-LICENSE.txt](assets/Lucide-LICENSE.txt)、[assets/fonts/Manrope-OFL.txt](assets/fonts/Manrope-OFL.txt)、[assets/fonts/OFL.txt](assets/fonts/OFL.txt)）。
