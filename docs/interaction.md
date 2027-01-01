# 切换与提醒

Retty 的主角是正在工作的终端。用户临时离开时，需要知道自己从哪里来、现在选中了什么、下一步会到哪儿。顶栏保留来处，内容区展示当前任务，提醒给出可以抵达的目标。

## 哪些地方让人失去位置

以下数字来自同一份中文工作区、同一组点击和 1000 × 630 点窗口。帧号从 0 开始，每秒采样 30 帧。透明度读取 Rune 元素树，用于解释画面，不能等同于响应耗时。

| 路径 | 修改前的断点 | 现在的行为 |
| --- | --- | --- |
| 终端 → 总览 | 工作区名在左上，返回文字却跑到右侧。第 7 帧控制层只有约 41% 不透明度，两层文字同时可见 | 普通路径下工作区名和返回文字都从 x = 119 开始。控制层先盖住终端，再显示树 |
| 总览 → 设置 | 第 21 帧导航栏还在移入，正文透明，旧树仍可见 | 导航栏与右栏一次排好，只有新内容短距离进入 |
| 设置 → 总览 | 第 36 帧主卡片左边界仍在 x = 170，内容近乎透明 | 主卡片已回到 x = 8。选中项滚入视野，背景终端焦点保持原位 |
| 总览 → 终端 | 第 51 帧旧控制层仍有约 93% 不透明度 | 旧层移除，终端在原位恢复对比度。输入、光标和网格保留 |
| 提醒 → 分屏 → 返回 | 分屏可能同名。连续跳转后直接回到起点，会越过中途被打断的工作 | 有来处时才显示「返回」。悬停高亮目标，点击回到上一个被打断的终端 |

### 切换的规则

- **位置稳定。** 左上角的网格与返回箭头共用位置。窗口变窄时先省略机器名，保留工作区、返回和当前导航。机器详情、选择器和确认框按层退出。只有按一次 `Esc` 确实可以返回时才显示提示。
- **动效有方向。** 初次进入时正文从下方 5 点处移入。平级切换沿水平方向移动 8 点，初始不透明度 62%，使用 Rune 的 0.17 秒平滑弹簧参数。返回时只在原处恢复对比度，时长 120 毫秒。减少动态效果时直接呈现目标内容。
- **返回有目的地。** 从文件传输打开设置，返回保留原筛选。点击通知可到达具体分屏。离开未保存的服务器表单时沿用校验与放弃确认，取消时保留焦点和返回顺序。
- **不抢输入。** 总览中的键盘选中与工作区的真实焦点分开。控制层遮住的终端仍可收到提醒。查看总览和打开溢出列表不会把这些提醒消掉。

### 从通知跳转和返回

点开通知或使用「下一条提醒」跳到另一个终端时，Retty 才记住被打断的终端。收到通知、手动切换标签或分屏、点开当前终端的通知，都不会增加记录。

在 A 写命令，点通知去 B 处理发布确认，又点通知去 C 查看测试结果。顶栏只显示「返回」。悬停时，B 的边框会亮起，键盘输入仍留在 C。点击回到 B，再点回到 A，按钮随即消失。若目标在当前工作区的其他标签里，悬停会点亮对应标签。悬停不会切换工作区。

返回按会话定位，改名、同名、调换分屏位置都不影响。中途关闭 B 就从 C 直接回 A。在工作区关闭当前提醒所在的 C，则自动回到 B。这段记录只保留在当前窗口。「下一条提醒」优先处理待办，处理完后也可用它返回。

## 一件事，一套信号

| 含义 | 首要辨识线索 | 该出现在哪里 |
| --- | --- | --- |
| 等待确认或输入 | 琥珀色圆圈问号 | 终端、分组、总览、通知卡。程序仍在等待时保留 |
| 程序报错 | 红色警示三角 | 同上。实际查看后撤去未读提示 |
| 已完成 | 绿色圆圈对勾 | 终端、分组、总览及按偏好投递的通知卡 |
| 终端响铃 | 强调色铃铛 | 在来源终端和提醒中标明响铃，与等待输入分开 |
| 工作中 | 活动指示，减少动态效果时静止 | 终端和总览。无须用户响应时不在入口叠加告警 |
| 机器在线 | 小圆点 | 只表明连接状态。同一台机器上的程序出错另列图形与数量 |
| 文件未读、待接收或失败 | 收件箱图标与数量 | 失败用红色，待接收用琥珀色，普通未读用强调色。暂停、离线和传输中另行展示 |

工作模态的总览入口只提示**其他工作区**的终端等待与错误，等待优先。当前工作区的状态留在标签与分屏上。横向和竖向布局都把文件计数放在总览旁边，汇总所有机器，超过 99 显示 `99+`，归零时收起。点击直接进入相应的传输记录。

离开传输记录或切换收发方向时，自动确认本次在聚焦窗口、无搜索过滤且至少一半进入可视区域的收件与失败记录。搜索时用「标为已读」明确确认当前方向与筛选范围内的记录。新到达、未展示的记录保持未读。失败项仍能重试，等待用户接收的文件会保留提醒直到处理。

**桌面通知**的第一行放终端名和状态，第二行放机器与工作区。长机器名从中间省略，给关闭按钮留出 28 点热区。最多同时展示三张，点击「另有未读」后总览优先选中未展示的终端。浮窗不获取键盘焦点。X11 下使用实底，窗口高度随卡片数量变化。

设置中的预览复用真实通知卡。切换主题或语言会更新屏幕上的卡片。连续预览时仅保留最新的样例，最后一次点击 4 秒后恢复真实提醒。预览不会占用通知历史。

**操作反馈**使用三种轻提示。正在发送用上传箭头，一般说明用信息图标，已完成用对勾。持续错误另用诊断卡，标题说明出错的操作和机器，正文保留可复制的原文。「3 次」表示同一问题出现的次数，「查看全部 2 条」表示两条独立错误。相同的日志入口只出现一次。

## 九个可借鉴的取舍

下表的产品行为取自产品文档或团队文章。最右列是 Retty 的设计判断。

| 参照 | 对方如何取舍 | Retty 的选择 |
| --- | --- | --- |
| [cmux · 通知](https://cmux.com/next/docs/notifications) | 分屏显示提示环，标签显示点，工作区显示未读数 | 沿层级保留来源，复用顶部入口和总览，保持终端全宽 |
| [Warp · 代理提醒](https://docs.warp.dev/agents/capabilities/agent-notifications/) | 将请求、报错与完成分开，点击卡片回到对应会话，同时展示至多两张 | 保留状态区分和直接到达。沿用 Retty 的三张上限，溢出优先定位隐藏项 |
| [iTerm2 · 分屏](https://iterm2.com/features.html) | 略微降低非活动分屏的亮度，突出输入位置 | 通过焦点边界和返回落点强调当前分屏，保留其他终端的可读性 |
| [Zed · 面板与焦点](https://zed.dev/blog/new-panel-system) | 焦点快捷键可以直接唤起所需面板 | 切换管理界面时保留工作现场。离开管理页后继续输入 |
| [Windows Terminal · 标签切换](https://learn.microsoft.com/en-us/windows/terminal/customize-settings/interaction) | 支持最近使用顺序和标签排列顺序 | 平级页面按可见顺序切换。独立的「下一条」才根据提醒优先级排序 |
| [Ghostty · 进度](https://ghostty.org/docs/install/release-notes/1-2-0) | 把 OSC 9;4 进度信号呈现在终端界面 | 前台使用局部状态，避免让普通工作进度持续占用全局提醒 |
| [WezTerm · 视觉响铃](https://wezterm.org/config/lua/config/visual_bell.html) | 独立配置响铃视觉反馈的淡入和淡出 | 用铃铛记录来源，避免整屏闪动。响铃与等待输入有不同含义 |
| [VS Code · 通知](https://code.visualstudio.com/api/ux-guidelines/notifications/) | 建议优先在相关视图内显示进度，谨慎使用全局通知 | 普通进度留在来源处。错误卡只保留诊断和能立即执行的动作 |
| [Windows · 页面过渡](https://learn.microsoft.com/en-us/windows/apps/develop/motion/page-transitions) | 用水平位移说明同级页面之间的关系 | 顶栏不动，短距离移动内容，返回时直接恢复原位置 |

## 怎样复核

1. 在分屏里输入半条命令，打开总览，进入设置后马上返回。检查工作区名称的位置、旧文字残影、侧栏是否挤压内容和光标位置。以正常动效及减少动态效果各做一次。
2. 在 A 输入半条命令，点提醒去 B 输入半个回答，再点提醒去 C。悬停「返回」时继续在 C 打字，然后点击返回，先补完 B 的回答，再返回补完 A 的命令。用三个同名分屏重试，调换位置后应高亮 B，关闭 B 后应高亮 A。
3. 收到四条提醒后点「另有未读」。确认未显示的终端被选中，进入前仍未读。离开未保存的服务器表单时，取消放弃应保留表单和未读状态。
4. 在 520 × 408 点窄窗与常规宽度，分别检查中英文、长名称、浅色和深色主题。只看轮廓也应能分辨等待、报错、完成和响铃。

用 [连续切换测试](../src/tests/continuity.rs) 与 [通知卡测试](../src/notify/hud.rs) 检查状态和实际控件矩形。下面的命令在 Unix 下渲染示例数据，输出位于新建的临时目录。

```sh
cargo test --locked -p retty continuity
cargo test --locked -p retty notify::hud
cargo test --locked --bin retty -- tests::board:: tests::workspace::workspace_blackboard
cargo build --locked -p retty --features tooling --bin retty
out="$(mktemp -d)"
cat > "$out/navigation.json" <<'JSON'
[
  {"t":0.10,"key":"quick-switch"},
  {"t":0.60,"key":"control-tab-settings"},
  {"t":1.10,"key":"control-tab-graph"},
  {"t":1.60,"key":"close-panel"}
]
JSON
target/debug/retty --scene desktop-zh --scale 1 --size 1000x630 \
  --script "$out/navigation.json" --fps 30 --frames 64 --out "$out/frames"
target/debug/retty --scene overview-zh --scale 1 --size 520x408 --snap "$out/narrow.png"
target/debug/retty --scene notice-zh --size 1000x630 --scale 2 --crop notice --snap "$out/error.png"
for scene in vertical-zh history-zh board-zh board-en task-zh assign-zh setup-zh members-zh reply-zh
do
  target/debug/retty --scene "$scene" --size 1100x740 --scale 1 --snap "$out/$scene.png"
done
target/debug/retty --scene board-zh --size 520x408 --scale 1 --snap "$out/board-narrow.png"
target/debug/retty --scene assign-zh --size 520x408 --scale 1 --snap "$out/assign-narrow.png"
for scene in hud-zh hud-en hud-forest
do
  target/debug/retty --scene "$scene" --size 360x304 --scale 2 --snap "$out/$scene.png"
done
printf '%s\n' "$out"
```

原生浮窗的焦点和窗口尺寸由 [Linux 桌面接缝测试](../scripts/test-desktop.py) 复核。它使用独立的 Xvfb、配置目录和本地守护进程，检查半条命令经控制页和提醒跳转后仍能接着输入。真实桌面的合成效果与多显示器定位还要分别确认。

```sh
python3 -I scripts/test-desktop.py
python3 -I scripts/test-board-desktop.py
RETTY_TEST_NATIVE_SSH=1 sh scripts/test-ssh.sh
RETTY_TEST_NATIVE_SSH=1 RETTY_TEST_SLOW_LINK=1 sh scripts/test-ssh.sh
```

以上命令默认构建并测试当前工作树。[黑板桌面测试](../scripts/test-board-desktop.py) 会实际复制待命说明、粘贴到任务编辑框、静默保存，再点名派发并核对收件人。SSH 用例会把本次构建的 daemon 嵌入桌面程序，从独立目录启动，再核对隔离主机上实际部署的构建指纹。要验证现成的安装包，可将 `RETTY_TEST_BUILD_DIR` 指向含有 `retty` 和 `retty-daemon` 的目录。
