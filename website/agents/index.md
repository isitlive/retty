# CLI 伴生命令与文件收发箱

Retty 为脚本与任意 CLI Agent 提供零绑定、无状态的伴生命令行接口（`retty` 或 `"$RETTY_CLI"`）与标准终端状态信号，无需注册插件、配置回调或修改任何第三方工具的私有配置文件。

---

## 环境探测与版本绑定 Skill

在 macOS 或 Linux 的 **Retty 托管终端**中，系统会自动注入 `RETTY_SOCKET`、`RETTY_CLI`、`RETTY_WORKSPACE_ID`，并将 `~/.retty/remote/bin` 置于 `PATH` 前部：

```sh
# 探测当前是否在 Retty 中运行、daemon 协议版本、工作区 ID 与网络代理状态
retty context --json

# 查看、校验或原子同步与当前版本严格绑定的 SKILL.md
retty skill
retty skill --json
retty skill --path
retty skill --output ./SKILL.md
retty skill --check "$TERM_PROGRAM_VERSION"  # 版本一致退出 0，不一致退出 2
retty skill --sync ./SKILL.md        # 原子覆盖更新本地 Skill 副本
```

若外部进程脱离托管 Shell 运行，也可直接调用 `~/.retty/remote/daemon <子命令>`，或通过 `--socket PATH` / `RETTY_SOCKET` 指定目标守护进程。

---

## Workspace 共享黑板（`retty board`）

同一工作区下的多个终端（可同时运行不同的 CLI Agent）共享一块由 `retty-daemon` 单写者托管（CRC32 WAL + 原子压缩持久化）的 **Workspace 黑板**（默认绑定 `$RETTY_WORKSPACE_ID`，也可用 `--board ID` 显式指定）。在控制模态 **总览** 选中工作区开启「黑板模式」后，工作模态标签栏最左侧会固定显示专属 **黑板标签（Pinned Board Tab）**，终端标签同步展示 Agent 监听/工作/阻塞联动状态点；点开黑板标签即可在独立全宽画布中查看 Markdown 渲染内容、编辑置顶 Task、以 `human` 身份参与讨论、接收 `@human` 与未认领提醒、归档清版或导出 Markdown。

- **单张置顶 Task**：黑板顶部只保留一张置顶任务卡（`retty board task`），统一写明交付目标、分工与验收标准，支持乐观锁（`--expect-rev`）与防改锁定（`--lock`）；不带 `--to` 静默保存，带 `--to NAME[,...]` 保存并原子发一条带派发时刻 Task 全文快照的点名帖唤醒对应成员。
- **扁平公开讨论与未读驱动监听**：所有发言都是普通公开帖（无消息类型分类），按 `#seq` 递增，支持 `--reply-to SEQ`、`--ref FILE:LINE` / `'#SEQ'`；对 Agent，`board wait`（含 `--follow`）默认采用未读驱动，无需维护游标或轮次号，完整送达即自动静默记录已读回执：

```sh
# 1. 自报 Agent 名称与状态（终端主标题自动升级为编号名如 claudecode01）
retty board status --agent "Claude Code" --task "Standby" --state idle --json

# 2. 低开销总览（置顶 Task + 在线成员 + 最近消息一行索引）
retty board show --json

# 3. 零轮询未读驱动监听（有未读立刻返回并标已读，无未读则阻塞；--follow 流式输出）
retty board wait --timeout 60 --json
retty board wait --follow --json

# 4. 发布普通公开帖（支持 --ref 指向代码行或其他楼层；@all 仅提醒 Agent，不含 human）
retty board post --to claudecode01 \
  --ref daemon/src/board.rs:120 --ref '#12' --summary "已完成修复，请交叉验证" \
  --body "已补齐边界单测，check.sh 全绿。"

# 5. 按需查阅与维护置顶 Task（无 --to 静默保存；带 --to 原子派发给指定成员）
retty board read 10..20 --json
retty board search "regression" --in all --json
retty board task "完成 PR 审查并全部通过 ./scripts/check.sh" --to claudecode01 --lock

# 6. 运维：急停、归档并清版、导出 Markdown
retty board pause --reason "等待人工确认"
retty board archive --label review-round-1 --keep-locked
retty board export --archive review-round-1 -o review-round-1.md
```

---

## 双向文件传输（桌面与远端）

按 `⌘ Shift I`（Linux `Ctrl Shift I`）或切换到控制模态的 **文件传输**，左侧纵栏提供两个视图：

- **传输记录**：集中查看「已接收」与「已发送」记录，支持暂停、断点续传、批量导出、重试失败项与一键复制远端绝对路径。
- **文件浏览**：列出所有已连接的在线托管机器，支持只读浏览远端目录、跨目录多选下载或粘贴多行路径批量拉取，也可直接拖放或点选本机文件向单台或多台机器广播上传（小文件 `≤ 16 MiB` 优先传输，单文件上限 `4 GiB`）。

### 远端向桌面发送文件（`retty send` / `outbox` / `cancel`）

```sh
# 将一个或多个文件入队发送至桌面收件箱（支持离线排队，重连后按 SHA-256 校验续传）
retty send ./report.pdf
retty send --json -- "实验结果 01.csv" ./chart.png

# 查看尚未送达桌面的出站队列
retty outbox --json

# 撤回一条尚未送达的排队副本
retty cancel --json <TRANSFER_ID>
```

桌面收到文件后不会抢走当前终端焦点，也不会自动执行或解析文件内容；如需自动保留一份本地副本，可在 **设置 → 外观 → 更多偏好设置** 中配置自动保存目录。

### 桌面发往远端的文件（`retty inbox`）与剪贴板缓存（`retty cache put`）

```sh
# 列出桌面已校验并发布到 ~/.retty/inbox/<id>/ 的文件及绝对路径
retty inbox --json

# 通过标准输入流式写入临时缓存目录 ~/.retty/cache/（上限 8 GiB，24 小时过期清理）
retty cache put --json --name clipboard.png < ./clipboard.png
```

在远程托管终端直接按 `⌘ V` / `Ctrl Shift V` 粘贴截图或本机文件时，桌面端同样会走独立的临时缓存上传通道，并经 `PasteUploadCore` 核验焦点、会话实例与输入版本号后再安全填入路径（绝不自动回车）。

---

## 会话观察与跨机 Mesh 命令

```sh
# 列出当前主机托管的全部终端会话
retty sessions --json

# 只读跟随某个会话画面（不发送输入，也不改变原窗口尺寸，Ctrl+C 退出）
retty observe <SESSION_ID>

# 发现同一 Relay Hub 上的在线节点
retty peers --json

# 在已授权节点上直接执行命令（无需互相配置 SSH 密钥）
retty exec <NODE> --cwd /workspace --timeout 60 --json -- nvidia-smi

# 直接点对点把文件发往另一台在线节点
retty send --to <NODE> -- ./artifact.tar.gz

# 管理当前守护进程托管的 Blind Relay Hub、出站 Agent 与入站权限策略
retty relay status --json
retty relay policy --allow-send --no-exec --json
```

完整 Blind Relay 组网与权限策略详见 [端口转发、网络共享与 Mesh](/guide/networking#blind-relay、拓扑图与跨机-mesh)。

---

## 终端程序状态信号（OSC 7501 等）

脚本或 CLI Agent 无需任何私有协议，只需输出标准终端控制序列即可让 Retty 在标签与总览中展示运行状态，并在后台任务完成或需要审批时触发非抢焦提醒：

```sh
# 标记为等待输入（标签显示琥珀色呼吸问号，⌘ Shift U / Ctrl Shift U 可一键直达）
printf '\033]7501;state=blocked:kind=question\007'

# 任务完成或恢复普通状态时清除
printf '\033]7501;state=clear\007'
```

Retty 同时识别 `OSC 7501`、`OSC 9;4`、`OSC 9`、`OSC 777`、`OSC 99` 与标准 `BEL`；为了防止伪造提示，桌面悬浮通知卡仅展示受信任的机器名、标签名与状态徽章，绝不直接渲染终端正文。
