# 端口转发、网络共享与 Mesh 互联

Retty 的网络层由 `#![forbid(unsafe_code)]` 纯 Rust crate `retty-net` 与可选的 Linux cgroup v2 eBPF 辅助进程 `retty-net-helper`（协议 `2`）构成，将远程开发最频繁的三件事——访问远程本地服务、共享本机网络、通过 Blind Relay / Mesh 跨机互联——做成低负担的默认体验。

---

## 网络图标与顶栏实时状态

工作模态顶栏右侧常驻当前焦点终端的**实际联网状态芯片**（读取该终端真实驱动与健康状态，而不只是机器设置偏好），控制模态总览与设置图例共用同一套光学尺寸图标语义：

| 状态 | 含义 |
| --- | --- |
| **直连** | 远程程序直接走服务器自身网络，不经过本机代理 |
| **环境代理** | 已注入 `HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY`，读取代理变量的程序走本机网络 |
| **透明代理** | 已挂载会话级 cgroup v2 eBPF，进程无需读取代理变量即可透明走本机网络 |
| **代理已断开** | 原先启用的代理隧道或 helper 已失效（可重连或刷新恢复） |
| **代理未生效** | 请求启用共享但未能建立可用代理通道（顶部报错条与控制卡会展示具体原因） |
| **端口转发 / 盲中继** | 独立于出站代理模式，分别展示活跃本地端口映射数与经由 Blind Relay 中转的连接拓扑 |

---

## 按需与手动端口转发

当远程终端输出 `http://localhost:3000`、`http://127.0.0.1:8080`、`http://0.0.0.0:5173`、`http://[::1]:8000` 或带 `OSC 8` 超链接的环回地址时：

1. 直接点击链接（或在开启「按住修饰键点开链接」时 `⌘/Ctrl + Click`），Retty 自动识别环回目标；
2. 优先在桌面端 `127.0.0.1` 独占绑定与远端相同的端口号（若已占用则交由系统分配，绝不向本机已有服务发起探测）；
3. 经独立网络 SSH ControlMaster（与终端/文件通道物理分离）复用 `ssh -W` 建立转发，并在本机浏览器中打开目标地址（完整保留路径、查询串与 fragment）。

### 手动添加与管理转发

按 `⌘ Shift B`（Linux / Windows `Ctrl Alt B`）或在控制模态 **总览** 中选中目标远端机器卡打开右侧控制卡，在 **端口转发** 旁点击 `+` 即可手动转发 PostgreSQL、Redis 等无链接服务：

- 支持填写远端端口或 `host:port`（如 `5432` 或 `10.0.0.8:6379`）与可选本机端口；
- 手动添加的转发默认自动 **固定（Pinned）**，不会因闲置超时回收，并内置自环防护；
- 默认回收策略：无活动连接且未固定空闲 **`15 分钟`** 后自动回收（检查间隔 `5 秒`，半关闭宽限 `30 秒`），WebSocket / SSE / keep-alive 长连接期间永不误回收；
- 新建 SSH 连接默认启用无损压缩，可通过环境变量 `RETTY_SSH_COMPRESSION=0` 关闭。

---

## 共享本机网络（环境变量 & 可选 eBPF 透明代理）

在总览的远端机器控制卡中，可为每台主机独立选择三态共享策略：**直连 / 环境变量 / 自动（透明优先）**。

- Retty 通过独立网络 ControlMaster 建立 SSH `-R` 反向混合代理通道（SOCKS5 + HTTP CONNECT，每机按 FNV-1a 默认映射到远端 `127.0.0.1:20000..30000`；端口冲突时自动协商回退端口，失败仅告警且不断开终端）。
- 驱动由 `retty-daemon` 探测 `retty-net-helper` 实时能力决定：

| 驱动模式 | 原理 | 权限要求 | 适用场景 |
| --- | --- | --- | --- |
| **`Env`（无特权默认）** | 注入 `HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY`（`socks5h://127.0.0.1:<port>`）与 `NO_PROXY` | 无需 root | 通用 Linux / macOS 服务器，支持 `curl`、Git、Go、Python、Node 等代理感知工具 |
| **`eBPF`（Linux 可选透明代理）** | 通过 `retty-net-helper`（协议 `2`）在会话专属 cgroup 挂载 BPF 重定向 + 双栈 Fake-IP DNS（`198.18.0.0/15` 与 `2001:2:0:7e77::/64`）+ 二进制 `LookupOrigDst`（`0xB1`） | 仅需显式 `sudo retty-net-helper install` | 让忽略代理环境变量的二进制、SDK 或构建工具透明走本机网络，绝不污染宿主机其他进程 |

::: warning 为什么 `自动` 永不静默降级到全局 TUN
`Auto` 仅在探测到 `retty-net-helper` 协议兼容且 eBPF 就绪时启用会话级透明代理，否则优雅回退到无特权 `Env`，**绝不接管全局 TUN**，避免破坏 `sudo`、宿主机回环语义以及 Tailscale / VPN 等已有路由。
:::

### 安装、热重载与组件管理（`retty-net-helper`）

桌面安装包已内嵌 Linux `x86_64` 与 `aarch64` 静态 musl `retty-net-helper`：

- **可视化组件卡片**：在总览的远端机器控制卡中可直接查看 `retty-net-helper` 运行状态、协议版本与能力标签（`eBPF`、`IPv6`、`binary_lookup`、`hot_reload`），点击按钮即可自动通过 SSH 暂存二进制并打开可见终端由你审阅执行 `sudo` 安装、升级或卸载（绝不静默提权）。
- **零中断原地热重载**：升级已运行的 `retty-net-helper` 时，确定性编译的 eBPF 对象会通过 `Reload` RPC 原地移交监听 socket、复用已 pin 的 eBPF maps 并平滑排空在途请求，**不中断正在运行的终端网络连接**；即使发生完全重启，活跃 `pty-holder` 会话也会自动重新挂接。
- **严格隔离边界**：绝不修改全局 `iptables`、`nftables` 或 `/etc/resolv.conf`；仅挂载在 `/sys/fs/cgroup/retty.slice/session-<uid>-<id>`；默认旁路回环、RFC1918 私网、链路本地与多播；每次 RPC 强制校验内核 `SO_PEERCRED` UID。

#### 前置系统依赖

执行 `sudo retty-net-helper install` 前会预检以下 6 项 Linux 环境：

| 依赖项 | 检查路径 / 要求 | 说明 |
| --- | --- | --- |
| **cgroup v2** | `/sys/fs/cgroup/cgroup.controllers` | 统一层级 cgroup v2（现代 systemd 发行版默认开启） |
| **bpffs** | `/sys/fs/bpf` | 已挂载的 BPF 文件系统目录 |
| **`clang`** | `/usr/bin/clang` 或 `/usr/local/bin/clang` | 确定性编译会话级 cgroup eBPF 目标文件 |
| **`bpftool`** | `/usr/sbin/bpftool`、`/sbin/bpftool`、`/usr/bin/bpftool` 或 `/usr/local/{sbin,bin}/bpftool` | 加载并管理 cgroup BPF 程序（兼容 `bpftool v5.15+`） |
| **Linux UAPI 头文件** | `/usr/include/linux/bpf.h` | 提供内核 BPF 结构体与常量定义 |
| **systemd** | `/usr/bin/systemctl` 或 `/bin/systemctl` | 管理 `retty-net-helper.service` |

```bash
# Ubuntu（务必同时安装 linux-tools-$(uname -r)）
sudo apt-get update && sudo apt-get install -y clang linux-libc-dev linux-tools-common "linux-tools-$(uname -r)"

# Debian 12+
sudo apt-get update && sudo apt-get install -y clang linux-libc-dev bpftool

# Fedora / RHEL / Rocky / Alma
sudo dnf install -y clang kernel-headers bpftool

# Arch Linux
sudo pacman -S clang linux-api-headers bpf

# 检查并安装 / 查看状态 / 卸载
bpftool --version
sudo retty-net-helper install
retty-net-helper status --json
sudo retty-net-helper uninstall
```

::: tip `bpftool` 路径与自定义内核说明
- `retty-net-helper` 仅检查 `/usr/sbin`、`/sbin`、`/usr/bin`、`/usr/local/sbin`、`/usr/local/bin` 下的 `bpftool`。若安装在其他路径，可先软链：`sudo ln -sf "$(command -v bpftool)" /usr/local/bin/bpftool`。
- Ubuntu 使用云厂商或自定义内核缺少精确 `linux-tools-$(uname -r)` 时，可先装 `linux-tools-generic`，再将 `/usr/lib/linux-tools/*/bpftool` 软链到 `/usr/sbin/bpftool` 并确认 `bpftool --version` 正常输出。
:::

---

## Blind Relay、拓扑图与跨机 Mesh

在 **设置 → 服务器** 中可以直观查看所有服务器的直连、多路路由、多跳 `ProxyJump` 与 **Blind Relay** 拓扑结构。Blind Relay 仅透传端到端加密的 SSH 流量，中继节点无法解密会话内容。

### 独立或守护进程托管 Blind Relay

```bash
# 生成高熵共享密钥
retty relay token

# 方式一：由当前主机 retty-daemon 托管内置 Hub 并配置策略
retty relay host --listen 0.0.0.0:7443 --token "$TOKEN"
retty relay join --server hub.example.com:7443 --node gpu-01 --token "$TOKEN" --allow-send --no-exec
retty relay policy --allow-exec --json
retty relay status --json

# 方式二：作为独立进程启动 Relay / Agent / OpenSSH ProxyCommand
retty relay serve --listen 0.0.0.0:7443 --token "$TOKEN"
retty relay agent --server hub.example.com:7443 --node gpu-01 --target 127.0.0.1:22 --token "$TOKEN"
retty relay connect --server hub.example.com:7443 --node gpu-01 --token "$TOKEN"
```

### 跨机节点发现、授权执行与直传

当多台托管主机接入同一 Relay Hub 后，无需在服务器之间互相配置 SSH 私钥即可协作（默认关闭远程执行 `allow_exec=false`，需在目标节点通过 `retty relay policy --allow-exec` 显式放行）：

```bash
# 列出在线互联节点
retty peers --json

# 在已授权节点上执行命令（支持指定目录、超时与 JSON 输出）
retty exec gpu-01 --cwd /workspace --timeout 60 --json -- nvidia-smi

# 从当前服务器直接向目标节点发送文件
retty send --to gpu-01 -- ./checkpoint.pt
```
