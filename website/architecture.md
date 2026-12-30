# 五节点架构、状态护栏与隐私

Retty 将重连、粘贴保护、通知、权限引导与主机代际决策集中在纯同步的 `retty-core` 中；桌面 Shell 负责外部 I/O、终端缓冲区与 GPU 渲染，彻底解耦业务控制面与数据面。

---

## 一、Workspace 分层与平台边界

| Crate / 目录 | 职责 | 关键约束与平台 |
| --- | --- | --- |
| `core/`（`retty-core`） | 5 大纯同步控制面状态机（`HostLifecycleCore` / `PasteUploadCore` / `NotifyCore` / `RecoveryCore` / `PermissionsCore`） | 全平台；**零 I/O、零线程、零墙钟（`Instant::now`/`SystemTime::now`）、零 UI/daemon 依赖** |
| `src/`（`retty`） | Rune 双模态桌面客户端、Shell 适配器、BSP 分屏、文件收发箱、统一报错条与脱敏诊断日志、自动更新 | macOS / Linux / Windows（Windows 仅本地 ConPTY + 普通 SSH） |
| `daemon/`（`retty-daemon`） | 协议 `21`（`HostMux` / `ViewportGrid` / `SCM_RIGHTS` 热接管 / 只读 `ListDir` / 可配置滚回）、`pty-holder`、`outbox` / `cache` / `inbox`、Mesh Relay 与 CLI | Unix 主机，内嵌静态 musl 部署至 Linux 服务器 |
| `vt/`（`retty-vt`） | VT100/ANSI/OSC 解析器、软折行重排、DEC 2026/2027 | 全平台；零 UI 依赖 |
| `net/`（`retty-net`） | URL 识别与重写、按需端口转发、反向混合代理、双栈 Fake-IP DNS / 透明桥接、Blind Relay 与脱敏诊断日志 | 全平台；**`#![forbid(unsafe_code)]`** |
| `net-helper/`（`retty-net-helper`） | 可选隔离 Linux cgroup v2 eBPF 透明网络辅助进程（协议 `2`、`SO_PEERCRED` 鉴权、原地热重载） | Linux（显式 `sudo retty-net-helper install`） |

---

## 二、五节点边界与五大零 I/O 状态机

系统划分为 5 个职责单一的逻辑节点，跨节点仅传递不可变消息（Intent / Effect / Fact / Snapshot）：

1. **Rune UI 层（`src/ui/`）**：只做纯投影渲染并发出用户意图，严禁直接写盘、发 RPC、开线程或直写 PTY。
2. **Desktop Core（`retty-core`）**：纯函数 `step(event, now) -> Vec<Effect>`，包含 5 个正交核心状态机：
   - **`HostLifecycleCore`**：`Idle` / `Attached` / `Detached` 三态与单调递增 `HostGeneration`；原地升级 daemon（`--ensure --restart`）或切换路由后强制推进代际重启订阅。
   - **`PasteUploadCore`**：使用不可变 `PasteGuard` 核验终端存活、实例号与输入版本，确保远端图片/文件上传永不插错标签。
   - **`NotifyCore`**：统一汇流 `OSC 7501` / `OSC 9;4` / `OSC 9` / `777` / `99` / `BEL`（含当前聚焦终端响铃路由），静止延迟去噪、共享提示音限频且永不渲染不可信终端文本。
   - **`RecoveryCore`**：指数退避重连（`1/2/5/10/30/60s`）、休眠偏斜探活（`probe_id`）与认证失败熔断。
   - **`PermissionsCore`**：系统受保护目录权限首次引导与后台静默探查。
3. **Desktop Shell（`src/app.rs`、`manage.rs`、`hosts.rs`、`debug_log.rs` 等）**：执行 `Effect`、维护 `retty-vt` 与 `DrainBudget` 数据面、管理顶部统一报错条（`active_errors`）与脱敏诊断日志。
4. **Retty Daemon（`daemon/`）**：`pty-holder` 双进程会话隔离、流控文件队列、Mesh Relay、无特权网络驱动与无状态 CLI。
5. **外部程序**：通过 `retty context` / `skill` / `sessions` / `observe` / `send` / `inbox` / `peers` / `exec` / `relay` 与标准 OSC 控制序列交互，不接触内部存储。

---

## 三、单写者持久化与损坏免疫

全系统所有持久化文件均遵循「唯一写者 + 唯一临时文件 `fsync` → 原子改名 → 父目录 `fsync`」纪律（滚动日志采用后台单写线程脱敏追加）：

| 持久化数据 | 位置 | 唯一写者 | 损坏保护 |
| --- | --- | --- | --- |
| `config.json` / `state.json` | 桌面配置目录 | `src/storage.rs` | 读到损坏文件切入临时工作区并拒绝静默覆写原字节 |
| `inbox/<id>/receipt.json`、`sent.json` | 桌面收发目录 | `src/inbox/disk.rs` / `changes.rs` | SHA-256 校验；`sent.json` 损坏时标阻塞禁止覆盖 |
| `logs/retty.log`（可选） | 桌面配置目录 | `src/debug_log.rs` | 强制 `redact_text` 脱敏，2 MiB 滚动保留 1 份备份 |
| `outbox/`、`cache/`、`inbox/`、`relay.json`、`SKILL.md` | 各机 Daemon 目录 | `daemon/src/{transfer,cache,relay_host,skill}.rs` | 路径穿越拦截、体积限额、`relay.json` 损坏拒绝覆写 |

---

## 四、隐私与安全边界

- **认证不落盘**：SSH 密钥认证、口令与 2FA 始终交给系统 OpenSSH，Retty 不保存密码或私钥内容；请勿在工作区环境变量或初始化命令中写入明文密钥。
- **日志自动脱敏**：内存日志、可选文件日志与 **设置 → 诊断日志 → 复制诊断报告** 统一经过 `retty_net::diag::redact_text`，自动抹除 `Authorization`、`Cookie`、`token=`、`password=`、`secret=` 及 URL 中的凭据字段。
- **最小权限网络隔离**：`retty-daemon` 仅使用用户私有 `0600` Unix socket；可选 `retty-net-helper` 仅由用户显式 `sudo` 安装、通过内核 `SO_PEERCRED` 校验 UID、作用域严格限定在 Retty 会话 cgroup，绝不篡改宿主机全局防火墙或 `/etc/resolv.conf`。
- **机械门禁守护**：零 I/O 边界、单写者、零第三方厂商硬编码与版本/Skill 一致性均由 `core/src/contracts.rs`、`src/tests/contracts.rs`、`daemon/tests/contracts.rs` 与 `./scripts/check.sh` 持续校验。
