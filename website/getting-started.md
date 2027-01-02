# 安装、更新与快速开始

## 平台支持矩阵

| 平台 | 架构 | 推荐方式 | 完整功能范围 |
| --- | --- | --- | --- |
| **macOS** | Apple Silicon (`arm64`) / Intel (`x86_64`) | Homebrew Cask / 一键脚本 / DMG | 完整功能（本机与远端托管、BSP 多页分屏、文件收发、转发/网络共享与 Mesh） |
| **Linux** | `x86_64` / `arm64` | `.deb` 安装包 / `.tar.gz` 便携包 | 完整功能（`.deb` 同时安装 `retty` 与 `retty-daemon`） |
| **Windows** | `x86_64` | 当前用户 `.msi` / 便携 `.zip` | 原生 ConPTY（PowerShell / `cmd.exe`）+ 系统 OpenSSH；托管 daemon、文件收发与反向网络共享仅限 Unix 桌面端 |

---

## macOS 安装（推荐 Homebrew Cask）

### 方式一：Homebrew Cask（推荐）

一步安装 `Retty.app` 与命令行入口 `retty`，自动校验 SHA-256 摘要并免去手动清理隔离属性：

```bash
# 安装
brew install --cask isitlive/tap/retty

# 后续升级
brew upgrade --cask retty

# 卸载（不删除 ~/.config/retty 配置与正在运行的后台 daemon）
brew uninstall --cask retty
```

### 方式二：终端一键安装脚本（无需 Homebrew）

脚本内置于文档站（源码位于 [scripts/install-macos.sh](https://github.com/isitlive/retty/blob/main/scripts/install-macos.sh)）：

```bash
curl -fsSL https://isitlive.github.io/retty/install-macos.sh | bash
```

脚本会从最新正式版下载适合这台 Mac 的 `Retty-<version>-<arch>.dmg` 和对应的 `.dmg.sha256` 校验文件。Apple 芯片对应 `arm64`，Intel 对应 `x86_64`。如果 SHA-256 校验失败，脚本会在挂载磁盘映像前停止。

校验通过后，脚本将 `Retty.app` 安装到 `/Applications`，清除隔离属性，并在 `/usr/local/bin` 中创建 `retty` 命令的符号链接。目录不可写时，分别改用 `~/Applications` 和 `~/.local/bin`。

### 常用脚本参数

```bash
# 预演：只输出将要下载的版本、URL 和目标路径，不写磁盘
curl -fsSL https://isitlive.github.io/retty/install-macos.sh | bash -s -- --dry-run

# 安装指定版本
curl -fsSL https://isitlive.github.io/retty/install-macos.sh | bash -s -- --version v3.0.1

# 卸载 Retty.app 与 CLI 软链（不删除配置、文件传输记录或后台 daemon）
curl -fsSL https://isitlive.github.io/retty/install-macos.sh | bash -s -- --uninstall
```

### 手动下载 DMG

从 [GitHub Releases](https://github.com/isitlive/retty/releases/latest) 下载匹配的 `.dmg` 和 `.dmg.sha256`，放在同一目录。进入该目录后运行对应的校验命令。

| Mac | 校验命令 |
| --- | --- |
| Apple 芯片 | `shasum -a 256 -c Retty-3.0.1-arm64.dmg.sha256` |
| Intel | `shasum -a 256 -c Retty-3.0.1-x86_64.dmg.sha256` |

确认输出为 `OK` 后，打开磁盘映像，将 `Retty.app` 拖入「应用程序」。当前版本使用本地签名，未经过 Apple 公证。如果首次打开提示无法验证开发者，请先确认下载来源和校验结果，再运行以下命令。

```bash
xattr -dr com.apple.quarantine /Applications/Retty.app
```

---

## Linux（DEB 与便携包）

从 [GitHub Releases](https://github.com/isitlive/retty/releases/latest) 下载安装包和同名的 `.sha256` 文件。`.deb` 包含 `/usr/bin/retty`、`/usr/bin/retty-daemon` 与桌面入口。

以下命令适用于 x86-64。如果 `uname -m` 输出 `aarch64`，请把 DEB 文件名中的 `amd64` 换成 `arm64`，便携包文件名中的 `x86_64` 换成 `aarch64`。

- **Debian / Ubuntu（`.deb`）**：
  ```bash
  sha256sum -c retty_3.0.1_amd64.deb.sha256
  sudo apt install ./retty_3.0.1_amd64.deb
  ```
- **通用发行版（`.tar.gz`）**：
  ```bash
  sha256sum -c retty-linux-x86_64.tar.gz.sha256
  tar -xzf retty-linux-x86_64.tar.gz
  ```

---

## Windows（MSI 与便携 ZIP）

前往 [GitHub Releases](https://github.com/isitlive/retty/releases/latest) 下载：

- **当前用户 MSI 安装包（推荐）**：`Retty-<version>-windows-x86_64.msi`，支持覆盖升级与系统「已安装的应用」干净卸载。
- **便携 ZIP 包**：`Retty-<version>-windows-x86_64.zip`，解压后直接运行 `retty.exe`。

在 PowerShell 中计算安装包的 SHA-256 值，与同名 `.sha256` 文件中的值核对。两者一致后再安装。

```powershell
Get-FileHash .\Retty-3.0.1-windows-x86_64.msi -Algorithm SHA256
```

::: info 自动更新与调试启动
Retty 默认在后台检查 GitHub Releases（可在 **设置 → 外观 → 更多偏好设置** 中关闭或手动检查），下载更新前强制核验 SHA-256 摘要与版本号。也支持命令行启动参数：
```bash
retty --check-update     # 检查新版本
retty --update           # 下载、校验并应用更新
retty --debug            # 开启文件级脱敏诊断日志（logs/retty.log），等价于 RETTY_LOG=debug
```
:::

---

## 首次使用：5 分钟上手

1. **打开即进入工作模态**：首次启动自动打开本机终端，独享 100% 窗口宽度。
2. **连接远端服务器**：按 `⌘ Shift O`（Linux / Windows `Ctrl Shift O`）或按 `⌘ K`（`Ctrl Shift K`）进入控制模态「总览」，点击 **+ 连接机器**，或在 **设置 → 服务器** 从 `~/.ssh/config`（自动解析 `Include`）批量导入。
3. **自动部署与机器控制**：首次连接 Linux 服务器时，Retty 自动校验并上传内嵌的静态 musl `retty-daemon`（协议 `24`，兼容 `20–23`）。在总览中选中远端机器卡即可管理延迟曲线、端口转发与网络共享开关（展开 **连接详情** 可查看和重装/卸载远端组件）；选中工作区卡可调整配置并开启 **黑板模式**（在工作模态固定显示专属黑板标签）。
4. **自由分屏与双模式标签栏**：在工作模态中按 `⌘ D` / `⌘ Shift D`（Linux / Windows `Ctrl Shift D` / `Ctrl Alt D`）向右或向下直接分屏，或使用分屏编排器一键应用预设布局；在 **设置 → 外观** 中可随时切换横向顶栏或左侧竖向双卡片侧栏。
5. **双向文件传输与 CLI 协作**：按 `⌘ Shift I`（Linux `Ctrl Shift I`）打开控制模态「文件传输」浏览远端目录或上传下载；远端脚本与 Agent 可直接运行 `retty board show`、`retty send ./report.pdf` 或 `retty context --json`。

---

## 常用快捷键

全部快捷键均可在 **设置 → 快捷键** 中自定义与冲突检测：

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
| 切换窗格 / 调整分隔线 | `⌘ Shift 方向键` / `⌘ Shift ⌥ 方向键` | `Ctrl Shift 方向键` / `Ctrl Shift Alt 方向键` |
| 清空当前终端历史 | `⌘ Shift K` | `Ctrl Alt K` |
| 查找历史 / 下一个 / 上一个 | `⌘ F` / `⌘ G` / `⌘ Shift G` | `Ctrl Shift F` / `Ctrl Shift G` / `Ctrl Alt G` |
| 命令块导航（OSC 133） | `⌘ ↑` / `⌘ ↓` | `Ctrl Alt ↑` / `Ctrl Alt ↓` |
| 复制命令 / 输出（OSC 133） | `⇧ ⌥ ⌘ C` / `⇧ ⌥ ⌘ O` | `Ctrl Shift Alt C` / `Ctrl Shift Alt O` |
| 跳到下一个待处理终端 | `⌘ Shift U` | `Ctrl Shift U` |
| 打开文件传输（Unix） | `⌘ Shift I` | `Ctrl Shift I` |
| 粘贴文本、截图或文件 | `⌘ V` | `Ctrl Shift V` |
| 放大 / 缩小 / 重置字号 | `⌘ =` / `⌘ -` / `⌘ 0` | `Ctrl Shift =` / `Ctrl Shift -` / `Ctrl Shift 0` |
