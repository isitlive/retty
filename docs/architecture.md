# Retty 架构与状态约束

本文定义 Retty（当前版本 `3.0.1`，Daemon 协议 `24`）的运行时拓扑、节点权限边界、持久化「唯一写者」矩阵、核心状态机与扩展规范。产品概念与交互详见 [产品设计](design.md)，跨平台验收清单见 [实现与验证](progress.md) 与 [终端兼容性](terminal-compatibility.md)。

---

## 1. 设计原则

Retty 桌面端采用纯 Rust + [Rune](https://github.com/anomalyco/rune) 渲染，借鉴 [Crux](https://github.com/redbadger/crux)（Elm/TEA + Sans-IO）的架构纪律将**业务控制面**与**外部 I/O / 渲染数据面**解耦，但不引入额外框架序列化层（高频终端网格与图片直接由渲染数据面零拷贝读取）。

全项目遵循 4 条硬约束：

1. **不可变优先**：能用不可变事实（Fact / Snapshot / Guard）或纯派生视图（Derived View）解释的行为，**绝不存成可变副本**。
2. **单一写者（Single Writer）**：每一份持久化数据在全系统内只允许**唯一一个节点**执行写入，其余节点只能读快照或发写意图。
3. **状态转移与副作用分离**：核心状态机独立在零 UI / 零 I/O / 零墙钟 crate [`retty-core`](../core/src/lib.rs) 中；所有外部动作以显式 `Effect` 返回，由 Shell 统一执行并将结果以不可变 `Event` 回送。
4. **控制面与数据面分离**：PTY 字节流、`retty-vt` 网格、`DrainBudget` 与 GPU 渲染缓存留在 Shell 数据面；Core 只消费不可变的终端控制面快照（存活、实例号、输入版本号、括号粘贴态等）。

### 1.1 核心立意与坚决不做清单（Core Thesis & Non-Goals）

**核心立意**：Retty 是一个**跨机器、持久化、专为「人 + 任意 CLI Agent」协作设计的原生终端工作区**。所有演进必须服务于三根不可替代的支柱：
1. **跨机持久传输与零配置部署**：原生低开销终端渲染 + SSH 自动部署单文件静态 `retty-daemon` + 多路探测、端口转发、反向混合代理共享与 Blind Relay / Mesh。
2. **双模态控制平面、BSP 分屏与双向文件传输**：工作模态下终端独享 100% 宽度，控制模态集中管理总览图、远端组件、只读目录浏览与 SHA-256 校验收发；同工作区支持任意递归 BSP 分屏与可视化预设编排。
3. **无状态程序接入**：脚本或 CLI Agent 可直接调用 `retty context`、`retty skill`（含 `--check`/`--sync` 版本自检与同步）、`retty board`（Workspace 共享黑板）、`retty sessions` / `observe`、`retty send` / `inbox` / `outbox` / `cancel`、`retty peers` / `exec` / `relay`，并通过 `OSC 7501`、`OSC 9;4`、`OSC 9 / 777 / 99` 或 `BEL` 表达状态。

**坚决不做清单（防腐烂红线）**：
- **不做代码编辑器 / Diff Review / PR 审查面板**：不维护第二套 IDE、语法树或行级审阅系统，专注终端本体与高频工作流。
- **不做 Git Worktree 管理器**：分支与工作树隔离交给 Agent 自身或原生 Git 工具，Retty 只忠实承载 PTY 进程与目录上下文。
- **不做重型多 Agent 编排器 CLI**：不演化为带任务队列、调度树或私有代理池的编排框架；Agent 自治编排，Retty 只提供终端与协议基座。
- **不做内置浏览器 / 内嵌 WebView**：保持纯 Rust + Rune 的原生启动速度与极低内存占用。
- **绝不做厂商特定硬编码，绝不修改第三方 Agent 私有配置**：Daemon 与桌面端绝不内置某家 Agent 的私有环境变量名、私有路径或私有 transcript 启发式规则，也不改写第三方配置文件。

---

## 2. 系统拓扑与五节点边界

整个系统划分为 **5 个职责单一的逻辑节点**，跨节点仅传递不可变消息（Intent / Effect / Fact / Snapshot）：

```mermaid
flowchart TB
  UI["1. Rune UI 层 (src/ui/ · 双模态投影渲染 + 统一报错条 + 发出意图)"]

  subgraph Core["2. Desktop Core (core/ · retty-core 独立纯核 crate)"]
    HostLife["HostLifecycleCore (主机连接代际 / 订阅派生)"]
    PasteCore["PasteUploadCore (远端粘贴上传 / 延迟插入守卫)"]
    NotifyCore["NotifyCore (多源状态汇流 / 聚焦响铃 / 边沿去噪)"]
    RecoveryCore["RecoveryCore (退避重连 / 休眠偏斜 / 代际探活)"]
    PermCore["PermissionsCore (OS 权限引导与静默探查)"]
  end

  subgraph Shell["3. Desktop Shell (src/app.rs · manage.rs · hosts.rs · storage.rs · debug_log.rs)"]
    TermRT["TerminalRuntime (terminal.rs · retty-vt · DrainBudget · 渲染数据面)"]
    HostRT["HostTransport (hosts.rs · deploy.rs · OpenSSH · retty-net 转发/共享)"]
    DaemonPort["DaemonClientPort (HostMux / Outbox 订阅与 RPC)"]
    DiskIO["DiskAdapters (storage.rs · inbox/ · debug_log.rs)"]
    TimerRT["Timer & Uploader (剪贴板上传 · 诊断日志落盘)"]
  end

  DeskDB["Desktop 持久化目录 (~/.config/retty 或 %LOCALAPPDATA%\\Retty)"]

  subgraph Remote["本地 / 远端主机 (Unix Socket / SSH 转发隧道 / Blind Relay)"]
    Daemon["4. Retty Daemon (daemon/ · 协议 24 · pty-holder 进程池)"]
    DaemonDB["Daemon 持久化目录 (outbox · boards · cache · inbox · relay.json)"]
  end

  Agent["5. 外部程序 (retty context/skill/board/send/inbox/peers/exec · OSC)"]

  UI -- "UserIntent" --> Core
  Core -- "只读状态 / 派生视图" --> UI
  TermRT -. "只读屏幕句柄 (零拷贝渲染)" .-> UI

  Core -- "Effect 指令 (不可变)" --> Shell
  Shell -- "Fact Event (不可变)" --> Core

  DiskIO -- "唯一写者" --> DeskDB
  HostRT <-- "SSH ControlMaster / 独立 Forward & 反向代理通道" --> Daemon
  DaemonPort <-- "Unix Socket / SSH 转发 Socket (协议 24)" --> Daemon
  TermRT <-- "ViewportGrid 脏行帧 / 二进制 Input" --> Daemon

  Daemon -- "唯一写者" --> DaemonDB
  Agent -- "CLI RPC (目标会话或传输标识)" --> Daemon
```

### 2.1 五节点权限契约

| 节点 | 代码位置 | 允许做的事 | 严格禁止的事 |
| :--- | :--- | :--- | :--- |
| **1. Rune UI** | [`src/ui/`](../src/ui.rs) | 读取只读状态与派生视图；直读 `TerminalRuntime` 屏幕句柄渲染；将用户操作转为意图；维护纯视觉临时态（弹簧、hover 坐标、IME 组合态） | 禁止直接写磁盘、发 RPC、spawn 线程或直接写 PTY；禁止在 UI 闭包里塞业务修补逻辑 |
| **2. Desktop Core** | [`core/src/`](../core/src/lib.rs) (`retty-core`) | 纯同步 `step(event, now) -> Vec<Effect>`；维护主机代际、粘贴守卫、通知与聚焦响铃、断线重连探活与权限引导状态机；提供只读派生查询 | 禁止任何 I/O（`std::fs`、socket、SSH、线程）；禁止调用系统墙钟 `Instant::now()` / `SystemTime::now()`；禁止依赖 `rune`/`tokio`/`portable-pty`/`retty-daemon` |
| **3. Desktop Shell** | [`src/app.rs`](../src/app.rs)、[`src/manage.rs`](../src/manage.rs)、[`src/hosts.rs`](../src/hosts.rs)、[`src/terminal.rs`](../src/terminal.rs) | 执行 Core 下发的 `Effect`（SSH、Daemon RPC/订阅、落盘、上传、定时唤醒、向 PTY 粘贴/发送字节）；管理 `retty-vt`、`DrainBudget`、`active_errors` 与脱敏诊断日志；把结果封装为不可变 `Event` 回传 Core | 禁止绕过 Core 的投递守卫或重试决策；禁止把状态机守卫条件重复散落在 `poll()` 或工作线程里 |
| **4. Retty Daemon** | [`daemon/src/`](../daemon/src/lib.rs) | 管理 PTY 生命周期（`pty-holder`）、Workspace 黑板（`board.json`）、文件队列/缓存/收件箱、Mesh 中继与只读目录浏览 | 禁止修改第三方工具的私有配置或依靠进程名推测程序状态 |
| **5. 外部程序** | 脚本或 CLI Agent | 使用 `retty context`、`retty skill`、`retty board`、`retty sessions` / `observe`、`retty send` / `inbox`、`retty peers` / `exec` 与 OSC 状态信号 | 不直接操作 Retty 的内部存储 |

### 2.2 持久化存储「唯一写者」矩阵

| 持久化文件 / 目录 | 位置 | 唯一写者 | 约束 |
| :--- | :--- | :--- | :--- |
| `config.json` / `state.json` | Desktop 配置目录 | [`src/storage.rs`](../src/storage.rs) | 后台合并写入，同目录唯一临时文件 `fsync` + 原子替换 + 父目录 `fsync`；配置损坏时切临时工作区并拒绝覆写原字节 |
| `inbox/<id>/receipt.json`、`sent.json` | Desktop 收发目录 | [`src/inbox/disk.rs`](../src/inbox/disk.rs) / [`src/inbox/changes.rs`](../src/inbox/changes.rs) | 仅响应收发流程写入；收件后强制校验字节长度与 SHA-256；`sent.json` 损坏时标 `sent_blocked` 拒绝静默覆写 |
| `logs/retty.log`（及 `.1` 备份） | Desktop 配置目录（可选开启） | [`src/debug_log.rs`](../src/debug_log.rs)（经 `retty_net::diag::RollingFileWriter`） | 仅后台单写线程落盘；全量经过 `redact_text` 凭据脱敏；2 MiB 滚动保留 1 份备份 |
| `outbox/`、`boards/<id>/board.json`、`cache/`、`inbox/`、`relay.json`、`SKILL.md` | 各机 Daemon 目录 | [`transfer.rs`](../daemon/src/transfer.rs) / [`board.rs`](../daemon/src/board.rs) / [`cache.rs`](../daemon/src/cache.rs) / [`relay_host.rs`](../daemon/src/relay_host.rs) / [`skill.rs`](../daemon/src/skill.rs) | 校验路径、大小和元数据；`relay.json` 与 `board.json` 损坏时拒绝覆写原字节 |

### 2.3 状态四分类红线

新增任何状态字段前，按优先级从高到低化简：

| 优先级 | 类型 | 定义 | Retty 实例 | 约束 |
| :---: | :--- | :--- | :--- | :--- |
| 1 | **不可变事实（Immutable Fact）** | 外部快照或一次性令牌 | `TerminalSnapshot`、`HostGeneration`、`PasteGuard`、`ResolvedTerminalNetwork` | 创建后永不就地修改，只整体替换或丢弃 |
| 2 | **纯派生视图（Derived View）** | 由权威状态纯函数计算 | `ProxyIcon`、当前筛选范围、期望订阅集、`has_modal_overlay()` | 避免维护冗余可变副本 |
| 3 | **持久化权威状态（Persistent）** | 跨重启保留的业务数据 | `AppConfig`、`RuntimeState`、收发收据、`relay.json` | 仅由唯一写者原子替换落盘 |
| 4 | **局部临时可变状态（Ephemeral）** | 性能/渲染/交互缓冲 | `retty-vt` 网格、`DrainBudget`、光标弹簧、`image_cache`、拖拽坐标、IME 预编辑、内存日志环形缓冲 | 严禁反向驱动业务状态决策 |

---

## 3. 五个零 I/O 核心状态机（`core/src/` · `retty-core`）

主机生命周期、粘贴上传、通知、重连恢复与系统权限引导均由 [`retty-core`](../core/src/lib.rs) 统一管理，各状态机由 [`core/src/contracts.rs`](../core/src/contracts.rs) 守卫边界、版本栅栏、虚拟时钟与兄弟零串扰。

### 3.1 `HostLifecycleCore`（[`core/src/host_lifecycle.rs`](../core/src/host_lifecycle.rs)）

以显式三态（`Idle` / `Attached` / `Detached`）区分 **接入（`Attach`）**、**后台分离（`Detach`）** 与 **终止任务并断开（`Kill`）**，并为每台主机维护单调递增的不可变代际快照 `HostGeneration { host, machine_name, generation, identity: HostIdentity { socket, daemon_pid, daemon_protocol, daemon_build } }`：

- **`Attach`**：从 `Idle` 或 `Detached` 接入主机并启动订阅；从 `Detached → Attached` 恢复时确定性发出 `reseed_notify: true`，由 Shell 静默重建通知基线而不补发离线旧通知。`Attached` 下同 `identity` 与 `machine_name` 保持幂等空转。
- **`DaemonUpgraded` / `RouteSwitched`**：**强制推进代际**并发出 `HostEffect::Watch { force_restart: true, reseed_notify: false }`，彻底消除原地升级 daemon（`--ensure --restart` 复用同一 Unix socket 路径）或无感切换路由后 Outbox/Inbox 订阅静默失联的问题。
- **`Detach`**：仅在 `Attached` 下转移至 `Detached`，停止本地订阅并静默通知，远端 daemon 任务继续在后台运行。
- **`Kill`**：可从 `Attached` 或 `Detached` 转移至 `Idle`，关闭远端/挂起任务、移除本地标签并清空通知（保留服务器配置本身）。

```mermaid
stateDiagram-v2
  [*] --> Idle
  Idle --> Attached: Attach -> Watch(gen+1, force=false, reseed=false)
  Attached --> Attached: Attach(same identity) -> L0 no-op
  Attached --> Attached: Attach(new identity) -> Watch(gen+1, force=true)
  Attached --> Attached: [fault] DaemonUpgraded(same socket) -> Watch(gen+1, force=true)
  Attached --> Attached: [fault] RouteSwitched -> Watch(gen+1, force=true)
  Attached --> Detached: Detach -> stop watchers + silence alerts (remote tasks keep running)
  Detached --> Attached: Attach -> Watch(gen+1, force=false, reseed=true)
  Attached --> Idle: [fault] Kill -> close remote tasks + remove tabs + purge alerts
  Detached --> Idle: [fault] Kill -> clear dormant tasks/tabs + purge alerts
```

### 3.2 `PasteUploadCore`（[`core/src/paste_guard.rs`](../core/src/paste_guard.rs)）

使用不可变 `PasteGuard { terminal, session_instance, input_version, job_id }` 统一管理剪贴板截图/文件拖拽的远端上传与延迟插入：

- 上传完成（`PasteEvent::UploadCompleted`）时严格比对目标终端仍存活且 `session_instance` 一致：若终端当前可接收且 `input_version` 未变化，直接发出 `PasteEffect::PasteText`；若用户期间继续打字、切到后台或正在 IME 组字，则暂存到 `deferred` 等待用户在标签栏手动点击插入；若终端已销毁或会话重置，直接丢弃，绝不串台。

### 3.3 `NotifyCore`（[`core/src/notify.rs`](../core/src/notify.rs)）

汇流多源状态信号（终端标准 `OSC 7501` / `OSC 9;4` 状态序列 + `OSC 9` / `OSC 777` / `OSC 99` / `BEL` 关注信号），以纯零 I/O 状态机执行边沿去噪通知与聚焦终端响铃路由：

- **不信任终端任意文本**：终端序列仅产出类型化状态或计数，绝不将不可信终端文本直接渲染进桌面悬浮窗（HUD 仅展示受信任的机器名、标签名与状态徽章）。
- **前台聚焦响铃统一收口**：当前聚焦终端收到 `BEL` 时不再旁路单独处理，而是同样经 `NotifyCore` 裁决——受 `NotifyPolicy::scope` 与 `focused_bell_sound`（`AppConfig::notify_focused_sound`）统一约束，发出 `NotifyEffect::FlashBell` 与共享限频（`0.8 s`）的 `PlayChime`，不在前台弹多余 HUD 卡片。
- **边沿触发、静止延迟与多源去重**：后台会话发生 `Working → Blocked/Done/Error` 或新增关注信号时进入待定态（`Pending`）：`Done`/`Bell` 默认等待 **5 秒**，`Blocked`/`Error` 使用 **1 秒**防抖；期间恢复 `Working` 或切回该标签即静默取消。同一次空闲周期内最多提醒一次；可选仅保留阻塞与报错（`NotifyScope::ImportantOnly`）；同会话 `2 s` 内已有结构化状态时吞掉伴随 `BEL`；最多叠放 3 张悬浮卡（优先保留 `Blocked`）。
- **影响半径硬上限**：只返回 `SyncHud`、`PlayChime`、`FlashBell`、`FocusSession`、`WakeAfter`，永不触及磁盘或 PTY/网络，由 [`src/notify/`](../src/notify/mod.rs) 薄适配器驱动 Rune 悬浮 Overlay 与提示音。

### 3.4 `RecoveryCore`（[`core/src/recovery.rs`](../core/src/recovery.rs)）

将 [`src/app/recovery.rs`](../src/app/recovery.rs) 中的退避计时（`1/2/5/10/30/60s`）、休眠唤醒单调/墙钟偏斜检测、每主机共享远端退避、单本机串行重挂、认证失败（`needs_login`）熔断与 `probe_id` 代际校验全部收口为零墙钟纯状态机：

```mermaid
stateDiagram-v2
  [*] --> Healthy
  Healthy --> Probing: NetworkChanged / SleepSkew -> StartProbe
  Probing --> Healthy: ProbeFinished(Ok) -> clear backoff
  Probing --> Healthy: [fault] ProbeFinished(stale gen) -> re-probe, never disconnect
  Probing --> BackoffWaiting: [fault] ProbeFinished(Err, current) -> DisconnectHostSessions
  BackoffWaiting --> BackoffWaiting: Tick(now < due_ms) -> WakeAfter only
  BackoffWaiting --> Reattaching: Tick(now >= due_ms) -> RecoverRemote
  BackoffWaiting --> Healthy: CancelHost -> clear backoff
  Reattaching --> Healthy: Session Running -> Healthy
  Reattaching --> BackoffWaiting: Lost(transport) -> next backoff tier
  Reattaching --> AuthBlocked: Lost(needs_login) -> stop retrying
  AuthBlocked --> Healthy: Manual reconnect / CancelHost
```

### 3.5 `PermissionsCore`（[`core/src/permissions.rs`](../core/src/permissions.rs)）

管理 macOS TCC / 受保护目录权限的首次引导与后台静默探查状态流转：记录 `checked_version` 与各项权限探查结果，避免未授权时抢先启动局部失效的 PTY 或反复打断用户。

### 3.6 双模态界面、BSP 分屏、统一报错条与诊断日志

- **双模态与浮层隔离**：工作模态支持顶部横向标签栏（默认）或左侧竖向双卡片侧栏（支持拖宽限位），展示被动式遥测（`ProxyIcon` 实际代理状态芯片 + 单源延迟）；控制模态提供全屏三标签（**总览 / 文件传输 / 设置**）与可拖拽等高右侧控制卡。`AppState::has_modal_overlay()`（与 `has_blocking_overlay()` 等价）直接从实时 `Panel` / 确认态派生。
- **BSP 递归分屏**：[`src/split.rs`](../src/split.rs) 以不可变二叉树维护任意切分与比例，支持拖拽边缘重切/交换与 6 种预设的图形化编排器（`SplitComposer`）。
- **统一报错条与脱敏诊断日志**：所有错误统一汇入 `AppState::active_errors`，在屏幕上方居中以 [`src/ui/error_strip.rs`](../src/ui/error_strip.rs) 渲染（按来源去重、支持单条/全部关闭与一键复制/查看日志）；[`src/debug_log.rs`](../src/debug_log.rs) 维护单锁 600 条脱敏内存环形缓冲与可选后台单线程轮转日志 `<config_dir>/logs/retty.log`（受 `AppConfig::debug_log` / `--debug` / `RETTY_LOG` 控制），并在 **设置 → 诊断日志** 提供筛选与脱敏诊断报告导出。

### 3.7 协议 24、反向混合代理网络共享与无状态 CLI

- **Daemon 协议 24** 在兼容协议 `20–23` 守护进程的基础上，引入 `0x83` 二进制增量画面帧、`ViewportGrid` `OP_SCROLL v2` 硬件级滚动移位、`0x87` `MuxCredit` 流控信用帧、二进制 `SnapshotGrid` 快照与原始 PNG/JPEG 内联图片透传；Workspace 共享黑板控制面（`BoardShow`、`BoardRead`、`BoardSearch`、`BoardTask`、`BoardPost`、`BoardWait`、`BoardControl`、`BoardStatus`、`BoardWatch`、`BoardWatchStream`、`BoardAck`）按 `$RETTY_WORKSPACE_ID` 隔离在 `<socket>.boards/<id>/board.json`（配合 CRC32 帧化 WAL 与原子压缩）单写者持久化，收敛为单张置顶 Task（CAS 版本号、可选 `--lock` 与 `--to` 原子派发）+ 扁平公开消息流（可选 `--reply-to` 因果链与 `--ref`）、成员 `scope`/`branch`/`cwd` 上报、全库检索/爬楼原语及零轮询流式事件推送；`retty skill` 支持 `--check VER` 与 `--sync FILE` 按需自检与原子刷新本地 Skill 副本。延续协议 `21` 的可配置滚回，`retty-daemon --ensure --restart <sock>` 原地替换主控进程并保留 `pty-holder` 现场。
- **成员身份**按工作区分配，终端创建、自报与手动改名在公开守护进程中串行分配编号，再将名称同步到拥有会话的 `pty-holder`。终端帧携带名称、手动标记和 Agent 活跃状态。发帖时把在线收件人的会话 ID 和原始点名一起保存，回执也绑定会话。热重启或复用旧号都不改变已投递帖子的归属。
- **黑板实时更新**使用 `BoardSnapshot.live_revision` 追踪消息、成员和回执变化。公开讨论按 `to` 决定提醒范围，收件箱在分页前筛选。对 Agent，`BoardWait` 默认未读驱动（省略 `after` 时自动投递未读并静默跨过清版/归档，无需维护游标或 `epoch`；显式 `after` 保留给 `tail`、`human` 和历史重放），完整消息经 `BoardWait`、`BoardRead`（非 `--index`、非归档）或 `inbox` 送达时被动静默写入 `read_by`（回执上限已满时不阻塞投递）；对桌面端 `human`，仍由 `BoardAck` 按 `epoch` 和明确编号写入（回复随发帖一起确认原帖）。回执通过同一 `board.json` 单写者持久化，不增加消息序号或唤醒 `BoardWait`。`pause`/`resume`/`done` 仅更新 `lifecycle` 状态并唤醒监听者，不再向公开消息流写入系统消息（历史遗留系统记录仍兼容校验）；`done` 同时禁止发帖与修改 Task。
- **成员和桌面订阅**由 daemon 按工作区与真实运行中的会话关联。`BoardStatus` 存放本轮内存自报，昵称变更保留本轮各段消息对应的旧称。切换工作区、关闭面板或查看归档时释放 `BoardWatch`。连续版本直接推送成员或回执，错过版本时重新读取快照。桌面用工作区和请求代次丢弃迟到事件，重连时重新读取基线。底层保留 `epoch` 并在清版或归档时递增：跨轮回复、桌面编辑、确认和显式游标拼接继续校验轮次，但 Agent 工作流与 CLI 文本输出不暴露 `epoch`。
- **反向混合代理网络共享**：网络共享以桌面端 `#![forbid(unsafe_code)]` 混合代理（[`net/src/proxy.rs`](../net/src/proxy.rs)，自动嗅探 HTTP/CONNECT、SOCKS5 与 SOCKS4a 并接力本机系统代理）+ SSH `-R` 反向隧道为底座，对开启网络共享的主机注入标准代理环境变量（`HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY` / `NO_PROXY`），零 root、零内核插件依赖且不触碰宿主机网络栈。
- **无状态 CLI 与 `retty skill`**（[`daemon/src/skill.rs`](../daemon/src/skill.rs)）：仅提供零绑定无状态命令（`retty context`、`retty skill`、`retty board`、`retty sessions` / `observe`、`retty send` / `inbox` / `outbox` / `cancel`、`retty cache put`、`retty peers` / `exec` / `relay`），配合 `OSC 7501` / `OSC 9;4` / `OSC 9` / `777` / `99` / `BEL` 检测终端状态。

---

## 4. Workspace 模块分层与平台边界

| Crate / 目录 | 职责 | 平台支持 |
| :--- | :--- | :--- |
| 根 crate [`src/`](../src/main.rs) | Rune 桌面客户端、Shell 协调器、终端渲染、BSP 多页分屏、文件收发箱、统一报错条与诊断日志、自动更新 | macOS / Linux / Windows（Windows 仅本地 ConPTY + 普通 SSH，不含托管 daemon / 收发箱 / 反向共享） |
| [`core/`](../core/src/lib.rs) (`retty-core`) | 纯同步、零 I/O、零墙钟、零 UI 依赖的五个控制面状态机 | 全平台 |
| [`vt/`](../vt/src/lib.rs) (`retty-vt`) | 零 UI 依赖的 VT100/ANSI/OSC 解析器、逻辑行软折行重排、DEC 2027 字素簇、DEC 2026 同步刷新 | 全平台 |
| [`net/`](../net/src/lib.rs) (`retty-net`) | `#![forbid(unsafe_code)]`；URL 识别与回环重写、按需 SSH 端口转发、反向混合代理、Blind Relay / Mesh 与脱敏诊断日志 | 全平台 |
| [`daemon/`](../daemon/src/lib.rs) (`retty-daemon`) | 协议 `24` 会话守护进程、`pty-holder` 进程池、`HostMux`、Workspace 黑板、`outbox`/`cache`/`inbox`、Mesh 中继、CLI 与 Skill 入口 | Unix（macOS / Linux，支持静态 musl 嵌入桌面端） |

---

## 5. 契约测试分层

| 测试层 | 文件 / 模块 | 覆盖内容 | 运行命令 |
| :--- | :--- | :--- | :--- |
| **1. Core 边界契约（毫秒级）** | [`core/src/contracts.rs`](../core/src/contracts.rs) | 五个纯核的状态迁移、版本栅栏、聚焦响铃策略、虚拟时钟边界与兄弟零串扰 | `cargo test --locked -p retty-core` |
| **2. Daemon 存储与安全契约** | [`daemon/tests/contracts.rs`](../daemon/tests/contracts.rs) | 待发文件队列路径穿越拦截、SHA-256 完整性校验、兄弟传输隔离，以及 Workspace 黑板路径安全、损坏免疫、跨工作区隔离与零轮询 `wait` 唤醒契约 | `cargo test --locked -p retty-daemon --test contracts` |
| **3. Shell、架构纯度与叠加模态（秒级）** | [`src/tests/contracts.rs`](../src/tests/contracts.rs)、[`src/tests/monkey.rs`](../src/tests/monkey.rs)、[`src/tests/layout_audit.rs`](../src/tests/layout_audit.rs) | `retty-core` 与 UI 纯度、DeskDB/DaemonDB 单写者与零厂商硬编码、损坏 `config.json` 保护、叠加模态零 PTY 泄漏、真实 daemon OSC 隔离与升级代际、全视图布局审计与 `ddmin` 随机操作回归 | `cargo test --locked -p retty --bin retty tests::contracts::` |
| **4. 全量协议、算子模糊与真实接缝端到端** | `vt/`、`net/`、`fuzz/`、`daemon/tests/`、`scripts/test-*.sh\|py\|ps1` | VT/Net/Protocol 24/图形解析 `cargo-fuzz` 与真实尺度测试、Mesh 三节点路由、回环/弱网 OpenSSH、Xvfb 窗口/图形/Win32 接缝回归 | `./scripts/check.sh`、`sh scripts/test-ssh.sh` |

---

## 6. 扩展指南：新功能应该加在哪里？

开发新功能或重构前，先按此表确定唯一落点：

| 变更类型 | 唯一落点 | 禁止事项 | 必补测试 |
| :--- | :--- | :--- | :--- |
| **新用户操作 / 状态流转** | 在 `core/src/` 新增事件与纯 `step()` 分支；UI 层只派发意图并读派生视图 | 禁止在 UI 闭包或 `app.rs::poll()` 写事后修补或直调 I/O | Core 零 I/O 单测（断言状态 + 返回 `Effect`） |
| **新外部 I/O / 定时 / 传输能力** | Core 定义 `Effect` 与回传 `Event`；Shell 实现薄执行器并始终回传成功/失败 `Event` | 禁止在工作线程直接改业务状态，或吞掉错误不回传 | Core 成功/失败/乱序单测 + Shell 最小契约测试 |
| **新增外部程序接口** | 核对 `daemon/src/protocol.rs`、CLI 帮助、Skill 与当前会话能力 | 禁止扫描终端文本或进程名猜测程序身份 | Daemon 验收与桌面接缝测试 |
| **新持久化文件** | 先登记到 **2.2 唯一写者矩阵**；Core 发不可变快照与保存 `Effect`，Shell 唯一写者原子替换 | 禁止多模块直写同一文件；禁止把可派生状态写入磁盘 | 原子写/损坏保护单测 |
| **纯视觉 / 高频终端渲染优化** | 仅改 `src/ui/`、`src/terminal.rs` 或 `vt/` | 禁止把高频像素、滚动偏移或 VT 网格塞入 Core | `vt/` 测试、Rune 无窗口或 `perf_render` 基准 |

### PR 自检红线

1. 是否新增了本可通过只读方法派生的可变字段？
2. 是否破坏了持久化「唯一写者」约束？
3. `core/src/` 是否仍保持零 I/O、零 `Instant::now()`、零线程？
4. 跨异步步骤的目标校验是否封装为不可变 `Guard` / `Generation`？
5. 外部失败、取消与乱序晚到事件是否都能在 Core 单测中零 sleep 复现？
6. 若调整了节点拓扑、持久化表或核心状态机，是否同步更新本文？
