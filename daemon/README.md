# retty-daemon（会话、文件与中继守护进程）

`retty-daemon` 是根 workspace 的成员 crate。本机桌面端通过 `retty --daemon` 在后台运行本机守护进程，远端 Linux 服务器通过 SSH 自动部署静态 musl 单文件 `~/.retty/remote/daemon`。关闭桌面窗口或休眠断网不会终止 Shell，重连后按 `state.json` 保存的会话 ID 无缝挂回，并完整保留断开期间的新输出与历史滚回。

---

## 架构与模块地图

原生可执行文件采用**双进程架构**：公开主控进程监听用户私有 `daemon.sock`（管理会话表、文件收发队列、网络配置、Mesh Relay 与 `HostMux`），独立 `pty-holder` 进程监听私有 `.h` socket 承载真实 PTY 与 `retty-vt` 解析状态。因此主控进程可在不杀死活跃终端的前提下执行 `retire` / `--ensure --restart` 替换与 `SCM_RIGHTS` FD 热接管。

| 文件 | 职责 |
| --- | --- |
| `src/lib.rs` | 公开 API、默认 socket 路径（优先 `$XDG_RUNTIME_DIR/retty/daemon.sock`，回退 `$HOME/.retty/daemon.sock`）、`run_service`（双进程）与 `run_blocking`（单进程嵌入）。 |
| `build.rs` | 对 `daemon/` 源码与根 `Cargo.lock` 计算跨架构确定性构建指纹 `RETTY_BUILD_FINGERPRINT`。 |
| `src/main.rs` | 独立进程入口：`--socket PATH`、`--ensure [--restart] PATH`、`--version`、`--help`，以及共享的 CLI 子命令与内部 `--pty-holder`。 |
| `src/protocol.rs` | 控制面协议（当前 `PROTOCOL_VERSION = 24`）、消息编解码、帧长度上限、二进制 `Input`（`0x82`）、二进制脏行帧（`0x83`）、`MuxCredit`（`0x87`）与 `ViewportGrid` `OP_SCROLL v2` 编码。 |
| `src/server.rs` | Tokio Unix socket 服务端：请求分发、会话表、订阅节流、只读 `ListDir`、`DialTcp`、优雅停服与 `retire`。 |
| `src/holder.rs` | `pty-holder` 私有 PTY 进程管理、协议校验、`SCM_RIGHTS` 热接管与零拷贝转发。 |
| `src/mux.rs` | `HostMux` 单连接多路复用客户端（每台主机 1 条连接 + 2 个线程承载所有终端订阅、输入与控制 RPC）。 |
| `src/client.rs` | 仅依赖 `std` 的阻塞式客户端（供桌面端后台线程与 CLI 使用）。 |
| `src/session.rs` | `portable-pty` + `retty-vt` 会话实例，可配置滚回历史（默认 `4,000` 行，支持 `500..=100,000`），`process_cwd` 探测进程目录。 |
| `src/events.rs` | VT 回调：窗口标题（OSC 0/2）、OSC 7 当前目录、OSC 52 剪贴板（1 MiB 上限）、响铃计数与 `OSC 7501` / `OSC 9` 信号捕获。 |
| `src/queries.rs` | 基于真实屏幕状态即时生成设备、光标、Kitty 键盘、调色板与 DEC 2026 同步刷新回复（8 KiB / 16 槽上限）。 |
| `src/hyperlinks.rs` | OSC 8 超链接单元格索引与内存限额。 |
| `src/shell.rs` | OSC 133 命令块边界与退出码提取（最多 128 条）。 |
| `src/graphics.rs` / `kitty.rs` / `iterm.rs` / `sixel.rs` | 内联位图解码与按 serial 复用（单条控制序列 2 MiB，总缓存 32 处 / 4 MiB RGBA）。 |
| `src/program.rs` | `OSC 7501` 程序状态合并与优先级裁决（最多 64 条）。 |
| `src/transfer.rs` / `src/flow_control.rs` | 磁盘待发队列（`.outbox`）、限额（单文件 4 GiB / 队列 8 GiB / 256 项）、SHA-256 校验与接收端自适应额度流控。 |
| `src/board.rs` / `src/board_cli.rs` | Workspace 共享黑板引擎（`.boards/<id>/board.json` 单写者持久化、单张置顶 Task + 扁平公开讨论、全库检索/爬楼/因果链、零轮询事件推送 `wait` 与归档）及 `retty board` CLI。 |
| `src/cache.rs` | 临时粘贴缓存（`~/.retty/cache/`，上限 8 GiB，24 小时过期清理）与桌面入站收件箱（`~/.retty/inbox/`）原子发布。 |
| `src/relay_host.rs` | 守护进程托管的 Blind Relay Hub、出站 Agent、Mesh 策略持久化（`relay.json`）与跨节点 `peers` / `exec` / `send`。 |
| `src/cli.rs` | `retty` 与 `retty-daemon` 共享的无状态 CLI（`context`、`skill`、`board`、`sessions`、`observe`、`send`、`inbox`、`outbox`、`cancel`、`cache put`、`peers`、`exec`、`relay`）。 |
| `src/skill.rs` | 内嵌版本绑定 `SKILL.md`（绑定 `CARGO_PKG_VERSION` 与 `PROTOCOL_VERSION`）。 |
| `src/diag.rs` | 复用 `retty_net::diag` 的脱敏诊断日志与 `RETTY_LOG` 环境控制。 |
| `tests/acceptance.rs` / `tests/contracts.rs` / `tests/fuzz_daemon.rs` | 端到端进程验收、存储与路径安全契约、协议模糊测试。 |

---

## 协议（当前版本：`24`）

### 帧格式与兼容性
- 每条帧均采用 **`1 字节帧版本 + 4 字节大端长度 + 载荷`** 封装：
  - 版本 `1`：UTF-8 JSON 控制帧（请求上限 `300 KiB`，响应上限 `16 MiB`）；
  - 版本 `0x82`：二进制 `Input` 帧（`16 字节 SessionId + 最多 64 KiB` 原始输入字节）；
  - 版本 `0x83`：二进制 `MuxDelta` 增量画面帧（支持 `ViewportGrid` `OP_SCROLL v2` 与原始 PNG/JPEG 透传）；
  - 版本 `0x87`：二进制 `MuxCredit` 滑动窗口信用帧；
  - `ViewportGrid` 二进制脏行帧用于 `HostMux` 高频低带宽画面同步。
- 协议版本由 `hello` 返回的 `DaemonInfo.protocol`（当前 `PROTOCOL_VERSION = 24`）声明，与帧格式版本解耦，桌面端向下兼容协议 `20–23` 守护进程。
- `build_id()` 格式为 `"<version>+protocol.<PROTOCOL_VERSION>+<64位源码指纹>"`。任何协议结构调整都必须递增 `PROTOCOL_VERSION`。

### 协议演进要点（近期版本）
- **协议 24**：
  - **高性能二进制数据面**：引入 `0x83` 二进制增量画面帧、`ViewportGrid` `OP_SCROLL v2` 硬件级滚动移位、`0x87` `MuxCredit` 流控信用帧、二进制 `SnapshotGrid` 历史快照以及原始 PNG/JPEG 内联图片透传（免重复解码/Base64 膨胀）；旧协议 `< 24` 自动降级兼容。
  - **Workspace 黑板 WAL 与流式订阅**：引入 CRC32 帧化 WAL 与原子压缩持久化（保留损坏免疫）、合并被动已读回执落盘、`board_watch_stream` 持续流式事件推送与工作区级摘要流（支持未读、`@human` 提醒与未认领帖状态同步），并扩展 `board status` 的 `scope`/`branch`/`cwd` 字段与高速 `mesh exec`。
- **协议 23**：
  - 黑板收敛为**单张置顶 Task（`board_task`，支持 `--to` 保存并原子派发且在通知帖 `body` 快照派发时刻全文）+ 扁平公开讨论**（移除 `goal`/`rules`/自定义多置顶卡、消息类型与按决策导出），引入 `board_status`、`board_watch` 和 `board_ack`，支持成员自报、按工作区编号、实时成员与回执增量更新，以及带 `epoch` 游标的跨轮 `board_wait`（CLI 支持 `--follow` 流式输出）。终端帧携带 `handle_manual` 和 `agent_active`，点名与已读按会话隔离。
  - **升级注意**：黑板客户端与守护进程须同步升级；黑板存储 schema 升至 v2，不会自动迁移旧版 schema 1 的 `board.json`（读到旧格式会进入损坏/版本拒写保护，绝不覆写原字节），升级前请先用旧版 CLI 导出留存。
- **协议 22**：
  - 新增 Workspace 共享黑板 RPC（`board_show`、`board_read`、`board_search`、`board_pin`、`board_post`、`board_wait`、`board_control`），支持 2 个固定锚点（`goal`/`rules`）+ 最多 8 张带 CAS 乐观锁与可选锁定的置顶卡、渐进式爬楼/因果链/全库搜索、零轮询阻塞唤醒与归档封存。
  - `retty skill` 新增 `--check VER`（版本不匹配退出 `2`）与 `--sync FILE`（原子同步本地 Skill 副本）。
- **协议 21**：
  - `Request::Create` 新增可选 `scrollback: Option<usize>`（支持桌面端配置的 `500–100,000` 行滚回；旧协议 `< 21` 客户端/服务端自动省略该字段以兼容 `deny_unknown_fields`）。
- **协议 20**：`HostMux` 单连接多路复用、`ViewportGrid` 脏行编码、`SCM_RIGHTS` 热接管、`CachePut` 流式缓存写入、`DialTcp` 与只读 `ListDir`（目录优先，最多扫描 4,096 项后截断为 512 项）。
- **协议 18**：`observe { id, delta: true }` 增量行级差分帧（未变化时省略 OSC 52 剪贴板载荷）、二进制 `Input` 帧（`0x82`）与 `pty-holder` 零拷贝转发。

### 主要控制面请求

| 请求（`op`） | 行为与响应 |
| --- | --- |
| `hello` | 返回 `hello { protocol, build, pid, sessions }` |
| `shutdown { force }` | 优雅或强制停服；`force = false` 且有活跃会话或传输时返回 `busy` |
| `retire` | 仅退役公开主控进程，保留 `pty-holder` 中的活跃终端；传输中或单进程嵌入模式返回 `busy` |
| `list` / `inspect { id }` | 列出托管会话 / 检查会话是否有前台任务 |
| `create { cwd, size, shell, args, env, colors?, scrollback? }` | 创建新 PTY 会话，返回 `created` |
| `attach { id, interval_ms? }` / `interval { ms }` | 建立画面订阅（默认 16 ms，后台可动态放宽至 5 s） |
| `observe { id, delta? }` / `credit` | 只读跟随会话画面（最多 2 帧在途信用窗口） |
| `input { id, bytes }` / `0x82` | 写入终端输入（单块上限 64 KiB，出错不盲目重发） |
| `resize { id, size }` / `palette { id, colors }` | 调整行列尺寸 / 更新主题调色板 |
| `snapshot { id, offset }` / `history { id, range, logical? }` / `clear_history { id }` | 查询历史快照、逻辑行文本或清空滚回 |
| `close { id }` | 结束会话进程组（SIGHUP → 2s 后 SIGKILL）并移除 |
| `offer` / `outbox { watch }` / `fetch { id, offset, paced? }` / `received { id, sha256 }` | 队列化、流控可续传、SHA-256 校验的文件交付通道 |
| `cache_put` | 流式写入 `~/.retty/cache/`（上限 4 GiB/文件、8 GiB 总池、24h 清理） |
| `list_dir { path? }` | 只读浏览远端目录（仅允许在公开 daemon socket 调用） |
| `dial_tcp` | 通过 daemon 发起有界 TCP 拨号（用于端口转发或服务探测） |
| `relay_*` / `mesh_*` | 管理内置 Blind Relay Hub、出站 Agent、在线节点列表、授权远程 `exec` 与跨机 `send` |
| `board_*` | Workspace 黑板读写、全库检索、因果链爬楼、单张置顶 Task 管理与 `--to` 原子派发、成员自报、实时订阅、收件箱与静默已读回执、跨轮零轮询事件等待（含 `--follow` 流式）和归档导出 |

---

## CLI 与远端部署生命周期

### 共享无状态 CLI
托管 PTY 自动注入 `RETTY_SOCKET` 与 `RETTY_CLI`，并将 `~/.retty/remote/bin` 置于 `PATH` 前部：

```sh
retty context --json
retty skill [--json | --path | --output FILE | --check VER | --sync FILE]
retty board <show|status|task|inbox|ack|search|read|post|wait|pause|resume|done|clear|archive|export|limit|tail>
retty sessions [--json]
retty observe <SESSION_ID>
retty send [--to NODE] [--json] [--] FILE...
retty inbox [--json]
retty outbox [--json]
retty cancel [--json] <TRANSFER_ID>
retty cache put [--json] [--name NAME] < FILE
retty peers [--json]
retty exec <NODE> [--cwd DIR] [--timeout SECS] [--json] [--] CMD [ARGS...]
retty relay host|join|leave|policy|status
```

### `--ensure` 与 `--ensure --restart`
- `retty-daemon --ensure /abs/path/daemon.sock`：若同构建已在运行则直接返回；若旧构建空闲则安全停止并拉起新进程；若兼容旧构建（协议 `7..=24`）仍有活跃会话则调用 `retire` 替换主控进程并保留 `pty-holder` 现场。
- `retty-daemon --ensure --restart /abs/path/daemon.sock`：强制执行同构建主控进程重启（用于桌面端「重装 Daemon」操作），同样优先走 `retire` 保持活跃终端不断线。

---

## 运行与测试

```sh
# 独立运行与检查
cargo run -p retty-daemon -- --socket /tmp/retty-test/daemon.sock
cargo clippy -p retty-daemon --all-targets --locked -- -D warnings
cargo test -p retty-daemon --locked

# 静态 musl 交叉检查（Linux 远端载荷）
cargo check -p retty-daemon --locked --target x86_64-unknown-linux-musl

# 验收打包或跨架构二进制（可配合 QEMU）
RETTY_TEST_DAEMON_BIN=/abs/path/retty-daemon \
  cargo test --locked -p retty-daemon --test acceptance -- --test-threads=1

# 真实回环 OpenSSH 端到端集成验证
sh scripts/test-ssh.sh
```
