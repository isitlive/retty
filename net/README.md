# retty-net

Retty 的纯 Rust 网络算子库，覆盖终端链接识别、按需 SSH 端口转发、反向混合代理共享、Blind Relay / Mesh 与脱敏诊断日志。全程 `#![forbid(unsafe_code)]`，使用标准库线程与 `socket2`，无异步运行时依赖，天然兼容全平台与 Linux 静态 musl。

---

## 模块地图

### 1. `links` — 终端链接识别与回环重写
- `links_in(line)` / `link_at(line, column)`：识别 `scheme://…`（任意 ≥2 字符 scheme，含 `http`、`https`、`ws`、`file`、`ssh`、`vscode` 等）以及 `mailto:` / `magnet:`，正确剔除 TUI 制表符边框、中文全角标点与不配对尾括号（保留 Wikipedia 风格配对括号）。
- `classify(url)`：将 `localhost`、`127.0.0.0/8`、`0.0.0.0`、`::1`、`::`、`::ffff:127.x` 归类为 `Target::Loopback`（默认端口 80/443），`Target::connect_host()` 将 `0.0.0.0` / `::` 映射为真实回环地址。
- `rewrite(target, local_port)`：改写为 `scheme://127.0.0.1:<local_port><rest>`，完整保留路径、查询参数与 fragment（丢弃 userinfo）。

### 2. `forward` — 按需端口转发与自动回收
- `ForwardManager::ensure(machine_id, connector, host, port)`：按 `(machine_id, host, port)` 幂等复用监听；在 `127.0.0.1` 上优先独占绑定远端同号端口（通过 `socket2` 避免探测本机其他服务），冲突时交由系统分配空闲端口。
- 每条入站 TCP/WebSocket 连接由 `Connector` 打开独立通道（`SshConnector` 走独立网络 ControlMaster 上的 `ssh -W host:port`，`TcpConnector` 用于本机与测试）。
- **回收策略**：同时满足「无活动连接」「未固定（`set_pinned`）」「空闲超过租期」时自动回收：
  | 参数 | 默认值 |
  | --- | --- |
  | 空闲租期 `DEFAULT_IDLE_LEASE` | 15 分钟 |
  | 后台回收间隔 `DEFAULT_REAP_INTERVAL` | 5 秒 |
  | 半关闭宽限 `HALF_CLOSE_GRACE` | 30 秒 |

### 3. `share` — 反向代理通道与环境变量共享
- `default_share_port(machine_id)`：基于 FNV-1a 将每台主机稳定映射到 `20000..30000` 端口段；远端端口被占用时桌面端支持自动协商回退端口。
- `NetworkShare`：生成 OpenSSH 反向转发参数（`-R 127.0.0.1:PORT` + `-o ExitOnForwardFailure=no`，以及热切换 `-O forward` / `-O cancel`），失败仅告警不断开主会话。
- `env()` / `env_for_port(port)`：生成 `HTTP_PROXY` / `HTTPS_PROXY`（`http://127.0.0.1:PORT`）、`ALL_PROXY`（`socks5h://127.0.0.1:PORT`）及大小写等价变量与 `NO_PROXY=localhost,127.0.0.1,::1`。

### 4. `proxy` — 反向混合代理（SOCKS5 + SOCKS4a + HTTP/CONNECT）
- `MixedProxy`：桌面端在本地环回地址提供轻量混合代理（自动嗅探首字节区分 SOCKS5、SOCKS4a 与 HTTP / `CONNECT`，并自动接力本机系统代理），供 SSH `-R` 反向隧道将远端流量回传本机网络出口，并统计实时连接数与收发字节计数。

### 5. `relay` — Blind Relay 与跨机 Mesh 传输
- 纯中继转发协议（端到端加密负载对中继节点不可见），供内网穿透、跳板路由与 `retty peers` / `retty exec` / `retty send --to` 使用。
- 内置独立 CLI（同时挂接在 `retty relay ...` 与 `retty-daemon relay ...`）：
  - `retty relay token`：生成高熵随机共享密钥
  - `retty relay serve --listen ADDR:PORT [--token TOKEN]`：启动独立盲中继节点
  - `retty relay agent --server HOST:PORT --node ID [--target HOST:PORT]`：注册内网出站节点
  - `retty relay connect --server HOST:PORT --node ID`：作为 OpenSSH `ProxyCommand` 透明桥接 stdio

### 6. `diag` — 脱敏诊断日志与滚动文件写者
- 全 workspace 共享的结构化诊断日志基座（`retty`、`retty-daemon`、`retty-net` 统一接入）：
  - `parse_env_level` / `RETTY_LOG`：支持 `error` / `warn` / `info` / `debug` / `trace` / `off`；
  - `redact_text`：自动脱敏 `Authorization: Basic/Bearer`、`Cookie`、`token=`、`password=`、`secret=`、URL `user:pass@host` / `token@host` 等凭据；
  - `RollingFileWriter` & `read_tail_lines`：单行原子追加、大小阈值滚动备份（含跨文件重命名失败回退）及 UTF-8 容错尾部读取。

---

## 限制与注意事项

- **端口转发仅绑定 IPv4 loopback**：本地监听固定在 `127.0.0.1`，`rewrite` 也会将 `localhost` 改写为 `127.0.0.1`；仅签发给 `localhost` 的 TLS 证书或严格校验 `localhost` 的 OAuth/Cookie 回调可能受影响。
- **不识别无 scheme 的裸地址**：如裸文本 `localhost:8080` 不会被 `links_in` 自动识别为链接。
- **环境变量共享适用边界**：反向混合代理通过标准代理环境变量（`HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY` / `NO_PROXY`）驱动，零 root、不修改宿主机网络栈，适用于支持代理变量的 CLI、SDK 与工具。

---

## 测试

```sh
cargo clippy -p retty-net --all-targets --locked -- -D warnings
cargo test -p retty-net --locked
```
