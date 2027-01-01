# 常见问题与排障（FAQ）

## 安装与平台支持

### macOS 首次打开提示「已损坏」或「无法验证开发者」？

当前 macOS 发布包使用本机 ad-hoc 签名（未做 Apple Developer 公证）。通过浏览器下载的 `.dmg` 会被系统附带 `com.apple.quarantine` 标记。

最省心的方式是通过 Homebrew Cask 或终端一键脚本安装与更新（均在严格校验 SHA-256 后自动处理 quarantine 标记）：

```bash
brew install --cask isitlive/tap/retty
# 或无需 Homebrew：
curl -fsSL https://isitlive.github.io/retty/install-macos.sh | bash
```

如果已手动下载并拖入 `/Applications/Retty.app`，核对 `.sha256` 一致后执行：

```bash
xattr -dr com.apple.quarantine /Applications/Retty.app
```

### Windows 版和 macOS / Linux 版的功能差异是什么？

Windows 版支持原生 ConPTY（PowerShell / `cmd.exe`）、系统 OpenSSH 远程连接、BSP 分屏、快捷键自定义、现代终端协议、诊断日志与自动更新。由于 `retty-daemon`、Unix 域套接字与 OpenSSH ControlMaster 依赖 Unix 语义，**本机/远端托管 daemon、双向文件传输与反向网络共享目前仅限 macOS 和 Linux 桌面端**。

### 更新 Retty 会杀掉我后台正在运行的 Shell 吗？

不会。关闭桌面窗口更新 `Retty.app` 或 Linux `.deb` 时，后台的 `retty --daemon` 与远端 `~/.retty/remote/daemon` 继续保持所有 Shell 运行。新版启动重连后，若旧 daemon 为协议 `7–23` 且仍有活跃终端，Retty 会平滑替换主控核心进程，原有活跃终端继续留在 `pty-holder` 上完全不断线。

---

## 远端 SSH 与托管 Daemon

### 远端服务器需要安装 Rust、root 权限或 systemd 吗？

均不需要。macOS 与 Linux 桌面包已内嵌 Linux `x86_64` 与 `aarch64` 双架构静态 musl `retty-daemon`，首次 SSH 连接时自动识别架构、校验 SHA-256 并原子安装到 `~/.retty/remote/`，不写全局目录，也不修改 `.bashrc` / `.zshrc`。

### 如何手动重装或卸载远端 `retty-daemon`？

按 `⌘ K`（Linux `Ctrl Shift K`）打开控制模态 **总览**，点击目标远端机器卡打开右侧控制卡（或在工作模态直接按 `⌘ Shift B` / `Ctrl Alt B`），展开 **连接详情** 即可查看 **远端组件** 卡片中 `retty-daemon` 的运行状态与协议能力：
- 点击 **重装** 会校验覆盖远端二进制并执行 `--ensure --restart`，原地替换主控进程而不杀死活跃终端；
- 点击 **删除** 会在二次确认后停止远端 daemon 并清理 `~/.retty/remote`（保留本地服务器配置）。

### 为什么某台服务器断线后没有继续自动重连？

`RecoveryCore` 会对网络波动按 `1 / 2 / 5 / 10 / 30 / 60s` 退避重试，但遇到以下三种情况会主动停止重试：
1. 你在界面中主动点击了断开；
2. SSH 认证失败（例如密钥未加载、需要交互式口令或 2FA）；
3. 远端主机密钥变更校验失败（`Host key verification failed`）。

在终端或控制卡重新触发连接，或先在普通终端跑一次 `ssh <host>` 确认认证与主机密钥无误即可恢复。

### 远端传输大量已压缩数据时能否关闭 SSH 压缩？

可以。新建 SSH 连接默认启用无损压缩；如果在高速内网或频繁传输已压缩大文件，启动 Retty 前设置环境变量 `RETTY_SSH_COMPRESSION=0` 即可关闭。

---

## 端口转发与网络共享

### 点击远程终端里的 `localhost:8080` 没有自动触发转发？

请核对两点：
1. 链接必须带 scheme（如 `http://localhost:8080` 或 `https://127.0.0.1:8443`）；裸文本 `localhost:8080` 不会被当作 URL 解析。
2. 远端服务必须真实在对应端口监听；如果远端拒绝连接，首次访问浏览器时会返回关闭并在总览的机器控制卡与顶部报错条中展示具体错误原因。

### 开启「共享本机网络」后，为什么部分程序不走代理？

Retty 的网络共享采用零 root 的 SSH `-R` 反向混合代理（HTTP / `CONNECT`、SOCKS5、SOCKS4a），通过注入 `HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY=socks5h://...` 与 `NO_PROXY` 生效，且需要服务器 `sshd_config` 允许 `AllowTcpForwarding`。

- 如果旧终端是在开启共享前打开的，请新建终端以获取最新代理环境变量；
- 仅对遵守标准代理环境变量的程序生效（部分运行时如 Node.js `fetch` 需设置 `NODE_USE_ENV_PROXY=1` 或为该工具显式指定代理参数）。

---

## 文件传输、缓存与诊断排障

### 远端执行 `retty send` 后文件去了哪里？

执行 `retty send -- 文件名` 后，可用 `retty outbox --json` 检查待发队列；在桌面按 `⌘ Shift I`（Linux `Ctrl Shift I`）打开控制模态 **文件传输**，在左侧 **传输记录** 查看已接收文件，或切换到 **文件浏览** 直接浏览在线机器目录并拉取/上传文件。桌面发往远端的文件位于目标主机的 `~/.retty/inbox/`，可用 `retty inbox --json` 查询。

### 为什么在远程终端粘贴截图或文件后没有立刻插入路径？

粘贴图片或文件会后台上传至 `~/.retty/cache/`；如果上传期间你继续输入了字符、切换了标签或处于 IME 组字状态，`PasteUploadCore` 会阻止晚到的回调误插到错误位置，转为标签栏的延迟插入提示，确认无误后再点一下即可填入。

### 遇到连接、代理或终端异常如何收集日志反馈？

1. 屏幕顶部居中的统一报错条提供一键 **复制** 与直达 **日志** 的按钮；
2. 打开 **设置 → 诊断日志**，可以查看所有活跃报错与脱敏后的近期日志，直接点击 **复制诊断报告**（已自动抹除 Token、密码、`Authorization`、`Cookie` 等敏感字段）；
3. 如需记录更详细的排障过程，可在 **设置 → 诊断日志** 中开启文件日志（写入 `<config_dir>/logs/retty.log`），或通过命令行 `retty --debug` / `RETTY_LOG=debug` 启动；
4. 清理缓存或隔离测试：剪贴板临时缓存位于 `~/.retty/cache/`（上限 `8 GiB`，24 小时自动清理）可安全清空；桌面配置位于 `~/.config/retty`（macOS / Linux）或 `%LOCALAPPDATA%\Retty`（Windows），可通过 `RETTY_CONFIG_DIR` 隔离目录复现。附带 `retty --version`、系统版本与脱敏诊断报告前往 [GitHub Issues](https://github.com/isitlive/retty/issues) 反馈即可。
