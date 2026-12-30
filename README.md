<p align="center">
  <img src="assets/icon.png" alt="Retty 图标" width="112" />
</p>

# Retty

> 面向本地与云服务器的原生终端工作区。

Retty 基于 Rust 与 [Rune](https://github.com/anomalyco/rune) 原生 GPU 渲染构建，零 Electron、零 WebView。连接 Linux 服务器时，复用系统 OpenSSH 自动部署单文件静态 musl `retty-daemon`，无需预装 Rust、root 权限、systemd 服务或修改 Shell 配置。

[在线文档](https://isitlive.github.io/retty/) · [快速开始](https://isitlive.github.io/retty/getting-started) · [架构设计](docs/architecture.md) · [参与贡献](CONTRIBUTING.md) · [路线图 (#32)](https://github.com/isitlive/retty/issues/32) · [MIT License](LICENSE)

---

## 核心特性

- **关窗不掉线与零配置部署**：内嵌双架构静态 musl `retty-daemon` + `pty-holder` 进程池，自动探测上传、断线退避重连，支持不杀会话的原地无感升级。
- **双模态工作区与 BSP 分屏**：工作模态终端独享 100% 宽度，按 `⌘ K` / `Ctrl Shift K` 进入全屏控制模态（总览 · 文件传输 · 设置）；支持任意递归分屏、拖拽互换与预设编排。
- **双向文件传输与剪贴板上传**：只读浏览远端目录、跨目录下载、多机广播上传（断点续传 + SHA-256 校验）；远端粘贴截图或文件自动上传至 `~/.retty/cache/` 并填入路径。
- **端口转发、网络共享与 Mesh**：点击远端 `localhost` 链接按需转发；支持直连 / 环境变量 / 可选隔离的 Linux cgroup v2 eBPF 透明代理；内置 Blind Relay / Mesh 跨机直连。
- **无状态 CLI 与现代终端协议**：在托管终端内直接调用 `retty` 伴生命令，不修改第三方工具配置；支持 Kitty 键盘、OSC 8/52/133/7501、DEC 2026/2027 与 Kitty / iTerm2 / Sixel 内联图片。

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
| Linux | `x86_64` / `arm64` | DEB / `tar.gz` | 完整功能（含 `retty`、`retty-daemon`、`retty-net-helper`） |
| Windows | `x86_64` | MSI / ZIP | 原生 ConPTY + 系统 OpenSSH（托管 daemon 与文件传输仅限 Unix） |

---

## 快速上手

- **常用快捷键**：`⌘ K` 总览 · `⌘ D` / `⌘ Shift D` 分屏 · `⌘ Shift I` 文件传输 · `⌘ ,` 设置（Linux / Windows 将 `⌘` 换为 `Ctrl Shift` 或 `Ctrl`），完整键位可在应用内自定义或查看 [使用指南](https://isitlive.github.io/retty/guide/workspace)。
- **终端伴生 CLI**（托管会话内直接可用，完整说明见 [CLI 与文件传输](https://isitlive.github.io/retty/agents/)）：

```sh
retty context --json                  # 会话环境、协议与网络驱动状态
retty skill [--output SKILL.md]       # 导出版本绑定的无状态 Skill 文档
retty send FILE...                    # 发送文件至桌面收件箱（或 --to NODE 跨机传输）
retty inbox --json                    # 查看桌面发来的已校验文件
retty peers --json && retty exec NODE -- CMD
```

---

## 从源码构建

需要稳定版 Rust（详见 [CONTRIBUTING.md](CONTRIBUTING.md) 中的各平台依赖与打包说明）：

```sh
./run.sh            # 构建并启动发布包（macOS / Linux）
./scripts/check.sh  # 运行格式、Clippy、musl 交叉检查、全工作区测试与版本门禁
```

---

## 文档与参与贡献

- **用户文档**：[在线文档站（中英双语）](https://isitlive.github.io/retty/)（安装更新、工作区指南、远端托管、eBPF/Mesh、CLI 与 FAQ）
- **工程文档**：[架构与状态约束](docs/architecture.md) · [产品设计](docs/design.md) · [实现与验证](docs/progress.md) · [Daemon 协议](daemon/README.md) · [网络算子库](net/README.md)
- **参与贡献**：欢迎提交 Issue 与 PR，详见 [CONTRIBUTING.md](CONTRIBUTING.md)

## 许可证

本项目基于 [MIT License](LICENSE) 开源；内嵌的第三方组件与字体保留各自原有协议（见 [vt/LICENSE-APACHE.txt](vt/LICENSE-APACHE.txt)、[assets/Lucide-LICENSE.txt](assets/Lucide-LICENSE.txt)、[assets/fonts/Manrope-OFL.txt](assets/fonts/Manrope-OFL.txt)、[assets/fonts/OFL.txt](assets/fonts/OFL.txt)）。
