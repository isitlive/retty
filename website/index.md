---
layout: home

hero:
  name: Retty
  text: 一个窗口<br>管理本机和远端终端
  tagline: 关窗后，托管任务继续运行。<br>左边运行命令，右边用画布读报告、写反馈。
  image:
    src: /images/canvas-zh.png
    alt: Retty 左侧终端显示测试输出，右侧画布展示报告表格和待发送的反馈
  actions:
    - theme: brand
      text: 安装与快速开始
      link: /getting-started
    - theme: alt
      text: 试用画布
      link: /agents/

features:
  - title: 继续上次的工作
    details: 首次连接时，Retty 可以通过 SSH 为受支持的 Linux 主机安装托管服务。关闭窗口后，远端程序继续运行。
    link: /guide/remote-daemon
    linkText: 了解会话恢复
  - title: 找到正在等你的终端
    details: 用工作区总览按机器和工作区切换终端。点击标签上的问号，直接回到需要你回答的程序。
    link: /guide/workspace
    linkText: 管理工作区
  - title: 预览远端服务
    details: 点击远端终端输出的 localhost 链接，在本机浏览器中打开服务。Retty 会按需建立并回收端口转发。
    link: /guide/networking
    linkText: 设置网络与转发
---

<div class="retty-install-strip">
  <div class="retty-install-label">在 macOS 上使用 Homebrew 安装</div>
  <pre><code>brew install --cask isitlive/tap/retty</code></pre>
  <p><a href="./getting-started">其他安装方式与更新说明</a> · <a href="https://github.com/isitlive/retty/releases/latest">下载发行包</a></p>
</div>

<div class="vp-doc retty-home-guide">

## 在终端旁边读报告

在 macOS 或 Linux 的托管终端里，用下面的命令打开一份示例报告。

```sh
printf '# Build report\n\n8 tests passed.\n' | retty view --title report.md
```

在画布下方写好反馈，选「仅填入」可以在终端里再检查一遍。「发送并回车」会把内容提交给当前程序。完整示例见[画布与文件收发箱](/agents/)。

[设计理念](/philosophy) · [终端能力](/guide/terminal-protocols) · [架构与隐私](/architecture) · [常见问题](/faq)

</div>
