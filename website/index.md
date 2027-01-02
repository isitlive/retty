---
layout: home

hero:
  name: Retty
  text: 一个窗口<br>管理本机和远端终端
  tagline: Rust + Rune 原生 GPU 工作区。<br>零配置静态 daemon 持久化会话，工作模态与控制模态彻底分离。
  image:
    src: /images/workspace-zh.png
    alt: Retty 终端工作区与多窗格分屏界面
  actions:
    - theme: brand
      text: 安装与快速开始
      link: /getting-started
    - theme: alt
      text: CLI 与文件传输
      link: /agents/

features:
  - title: 关窗不掉线，升级不断连
    details: 首次 SSH 连接自动部署内嵌静态 musl daemon（协议 24，兼容 20–23），双进程隔离与二进制差分帧保留活跃 Shell、目录与最高 10 万行滚回历史。
    link: /guide/remote-daemon
    linkText: 了解远端托管
  - title: 双模态工作区、双模式标签与黑板
    details: 工作模态支持横向顶栏或左侧竖向双卡片侧栏、固定工作区黑板标签、任意递归 BSP 分屏与 6 种预设；按 ⌘K 进入控制模态管理总览、文件传输与设置。
    link: /guide/workspace
    linkText: 管理工作区
  - title: 自动转发、网络共享与 Mesh
    details: 点击远端 localhost 链接按需建隧道并空闲回收；支持每机零 root 反向混合代理共享（环境变量注入，自动接力本机系统代理）与 Blind Relay 互联。
    link: /guide/networking
    linkText: 配置网络与转发
---

<div class="retty-install-strip">
  <div class="retty-install-label">在 macOS 上使用 Homebrew 安装</div>
  <pre><code>brew install --cask isitlive/tap/retty</code></pre>
  <p><a href="./getting-started">其他安装方式与更新说明</a> · <a href="https://github.com/isitlive/retty/releases/latest">下载发行包</a></p>
</div>

<div class="vp-doc retty-home-guide">

## 无状态 CLI 与双向文件传输

在 macOS 或 Linux 的托管终端中，脚本与任意 CLI Agent 可直接调用内置命令，无需注册插件或修改第三方配置：

```sh
# 探测当前会话、daemon 协议与网络代理状态
retty context --json

# 同工作区多 Agent 通过共享黑板（置顶 Task + 公开讨论）协作与零轮询监听
retty board show
retty board post --to claudecode01 --summary "完成实现，请评审"

# 远端向桌面发送文件（离线自动排队，重连校验 SHA-256 续传）
retty send ./report.pdf

# 跨机器发现节点并执行授权命令
retty peers --json
```

完整命令、文件收发箱与 `OSC 7501` 状态信号说明见 [CLI 伴生命令与文件收发箱](/agents/)。

[设计理念](/philosophy) · [终端协议与性能](/guide/terminal-protocols) · [架构与隐私](/architecture) · [常见问题](/faq)

</div>
