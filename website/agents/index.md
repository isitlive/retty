# 画布 Canvas 与文件传输

把终端里的报告放到右侧阅读，在下方写反馈。使用过旧版「草稿本」（Scratchpad）的用户可以直接打开画布。脚本和 CLI Agent 都能通过同一组命令提交文档，无需注册、配置回调或修改第三方工具的设置。

## 打开画布

右键点击运行中的终端标签，选择「画布」，或按 `⇧ ⌘ E`（macOS）或 `Ctrl Shift E`（Linux、Windows）。也可以选中终端文字，右键发送到画布。窗口太窄时画布会铺满工作区。收起侧栏或加宽窗口即可恢复并排。

| 操作 | macOS | Linux / Windows |
| --- | --- | --- |
| 打开或收起画布 | `⇧ ⌘ E` | `Ctrl Shift E` |
| 在全屏与并排之间切换 | `⌥ ⌘ E` | `Ctrl Alt E` |
| 仅填入，留在终端等待检查 | `⇧ ⌘ Enter` | `Ctrl Shift Enter` |
| 发送并回车 | `⌘ Enter` | `Ctrl Enter` |

草稿中按 `Enter` 换行，`Tab` 缩进。按 `F6` 在编辑区和工具栏之间切换，用 `Tab` 或 `Shift Tab` 选择操作，按 `Enter` 执行。

并排时按一次 `Esc` 或点击左边的终端即可回到终端输入。全屏时 `Esc` 收起画布。打开、收起和布局快捷键可在「设置 → 快捷键」查看或更改。

## 用一份测试报告走完流程

以下示例在 macOS 或 Linux 的 **Retty 托管终端** 中运行。普通 SSH、Windows 本地终端可使用画布编辑与选区功能。远端命令需要目标机器提供相应服务。

### 1. 确认当前会话

```sh
retty context --json
```

检查 `in_retty`、`daemon_connected` 和 `session_id`。前两项应为 `true`，会话标识应与目标标签对应。如果程序找不到 `retty`，可用 `"$RETTY_CLI"` 调用当前环境提供的可执行文件。`retty skill` 会打印本版本的命令说明。

### 2. 生成报告并用 retty view 阅读

```sh
demo=$(mktemp -d)
printf '# Build report\n\n| Check | Result |\n| --- | --- |\n| Unit tests | Passed |\n| Packaging | Pending |\n' > "$demo/report.md"
retty view "$demo/report.md"
```

画布会显示表格。在「阅读」模式引用一段文字，或在「源码」模式修改副本。若正在编辑另一份文档，点击顶部文档数量，再选择 `report.md`。修改过的文档会出现圆点。还原原文后可撤销，关闭有修改的文档需要确认。

也可以使用管道，例如 `printf '# Summary\n\nAll checks passed.\n' | retty view --title Summary`。工具自动从环境取得目标会话。需要指定其他目标时，先运行 `retty sessions` 核对标识，再用 `retty view --session UUID 文件名`。Markdown 中引用的本地图片会一并打包，请先核对内容。

### 3. 检查反馈的去向

**在 Shell 里演练时，请选「仅填入」。** 写下 `echo reviewed` 后仅填入，检查左侧内容，再自行决定是否回车。向正在等待输入的程序反馈时，可选择「发送并回车」。源码栏的「发修改」和「发全文」也会发送回车。操作只作用于当前终端，不会自动覆写原文件。

- 超过 2048 个 UTF-8 字节、主动选择「作为文件」，或程序未启用括号粘贴且内容中含换行时，画布会把文件路径填入终端。末尾换行和附件生成的换行也计入判断。
- 上传期间可以继续写下一稿。切换终端或取消上传会停止待处理的画布投递。文字已填入后若切换标签或在终端输入，待发送的回车会取消，已经填入的内容仍在原终端。
- 未发送的编辑保存在当前桌面会话中。收起画布可以保留编辑，结束会话或退出应用前请另存重要内容。每个标签最多打开 16 份文档。全部占用时，最多另保留 16 份等待中的报告，关闭一份后可继续打开。

### 4. 取回原始报告

```sh
retty send -- "$demo/report.md"
retty outbox --json
```

在机器行点文件夹，选「传输记录」，也可以按 `⇧ ⌘ I`（macOS）或 `Ctrl Shift I`（Linux）。在「已接收」中找到 `report.md` 并另存。需要自动保留一份副本时，可在「设置 → 外观 → 更多偏好设置」选择自动保存目录。

## 从桌面发送文件到终端所在机器

在目标机器行点文件夹，选择「上传」或把文件拖进面板。可以追加文件、选择多台接收机器，确认后发送。点顶栏进度可查看当前任务，在「传输记录 → 已发送」重试失败项或复制远端路径。在接收机器运行 `retty inbox --json` 可列出文件。要撤回尚未送达桌面的文件，先用 `retty outbox --json` 查找标识，再运行 `retty cancel TRANSFER_ID`。

## 显示任务状态

程序可用 OSC 7501 请求用户输入，完成后清除状态。点击标签上的问号可前往需要处理的终端。

```sh
printf '\033]7501;state=blocked:kind=question\007'
printf '\033]7501;state=clear\007'
```

跨机器发件与命令执行见[网络共享与 Mesh](/guide/networking)。连接异常时可查看[常见问题](/faq)。
