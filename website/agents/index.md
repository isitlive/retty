# CLI 伴生命令与文件收发箱

Retty 为脚本与任意 CLI Agent 提供零绑定、无状态的伴生命令行接口（`retty` 或 `"$RETTY_CLI"`）与标准终端状态信号，无需注册插件、配置回调或修改任何第三方工具的私有配置文件。

---

## 环境探测与版本绑定 Skill

在 macOS 或 Linux 的 **Retty 托管终端**中，系统会自动注入 `RETTY_SOCKET`、`RETTY_CLI`，并将 `~/.retty/remote/bin` 置于 `PATH` 前部：

```sh
# 探测当前是否在 Retty 中运行、daemon 协议版本、会话 ID 与网络驱动状态
retty context --json

# 查看或导出与当前版本严格绑定的 SKILL.md
retty skill
retty skill --json
retty skill --path
retty skill --output ./SKILL.md
```

若外部进程脱离托管 Shell 运行，也可直接调用 `~/.retty/remote/daemon <子命令>`，或通过 `--socket PATH` / `RETTY_SOCKET` 指定目标守护进程。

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
