# 端口转发、网络共享与 Mesh 互联

Retty 的网络层由 `#![forbid(unsafe_code)]` 纯 Rust crate `retty-net` 构成，将远程开发最频繁的三件事——访问远程本地服务、共享本机网络、通过 Blind Relay / Mesh 跨机互联——做成零 root、低负担的默认体验。

---

## 网络图标与顶栏实时状态

工作模态顶栏右侧常驻当前焦点终端的**实际联网状态芯片**（读取该终端真实驱动与健康状态，而不只是机器设置偏好），控制模态总览与设置图例共用同一套光学尺寸图标语义：

| 状态 | 含义 |
| --- | --- |
| **直连** | 远程程序直接走服务器自身网络，不经过本机代理 |
| **环境代理** | 已注入 `HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY`，读取代理变量的程序走本机网络 |
| **代理已断开** | 原先启用的代理隧道已失效（可重连或新建终端恢复） |
| **端口转发 / 盲中继** | 独立于出站代理模式，分别展示活跃本地端口映射数与经由 Blind Relay 中转的连接拓扑 |

若共享代理未能成功建立，顶部报错条与机器控制卡会直接展示具体失败原因。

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

## 共享本机网络（反向混合代理）

在总览的远端机器控制卡中，可为每台主机独立开关 **共享本机网络**（零 root、不修改宿主机网络栈）：

- Retty 通过独立网络 ControlMaster 建立 SSH `-R` 反向混合代理通道（桌面端 `MixedProxy` 自动嗅探 HTTP / `CONNECT`、SOCKS5 与 SOCKS4a，并自动接力本机系统代理；每机按 FNV-1a 默认映射到远端 `127.0.0.1:20000..30000`，端口冲突时自动协商回退端口，失败仅告警且不断开终端）。
- 新建远程终端时自动注入标准代理环境变量：
  - `HTTP_PROXY` / `HTTPS_PROXY`（及小写版本）指向 `http://127.0.0.1:<port>`
  - `ALL_PROXY`（及小写版本）指向 `socks5h://127.0.0.1:<port>`
  - `NO_PROXY` / `no_proxy` 默认旁路 `localhost,127.0.0.1,::1`
- 适用于 `curl`、Git、Go、Python、Node 等代理感知工具与 CLI，且绝不触碰宿主机全局 `iptables`、`/etc/resolv.conf` 或已有 VPN / Tailscale 路由。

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
