import { defineConfig } from 'vitepress'

export default defineConfig({
  base: '/retty/',
  title: 'Retty',
  cleanUrls: true,
  lastUpdated: true,

  head: [
    ['link', { rel: 'icon', type: 'image/svg+xml', href: '/retty/retty.svg' }],
    ['meta', { name: 'theme-color', content: '#664ce8' }],
  ],

  themeConfig: {
    logo: '/retty.svg',
    siteTitle: 'Retty',

    search: {
      provider: 'local',
      options: {
        locales: {
          root: {
            translations: {
              button: {
                buttonText: '搜索文档',
                buttonAriaLabel: '搜索文档',
              },
              modal: {
                noResultsText: '未找到相关内容',
                resetButtonTitle: '清除查询条件',
                footer: {
                  selectText: '选择',
                  navigateText: '切换',
                  closeText: '关闭',
                },
              },
            },
          },
        },
      },
    },

    socialLinks: [
      { icon: 'github', link: 'https://github.com/isitlive/retty' },
    ],

    editLink: {
      pattern: 'https://github.com/isitlive/retty/edit/main/website/:path',
      text: '在 GitHub 上编辑此页',
    },
  },

  locales: {
    root: {
      label: '简体中文',
      lang: 'zh-CN',
      description: '面向本地与云服务器的原生终端工作区：零配置静态 daemon、持久会话、BSP 多页分屏、工作区黑板、文件收发、反向网络共享与无状态 CLI。',
      themeConfig: {
        nav: [
          { text: '设计理念', link: '/philosophy' },
          { text: '快速开始', link: '/getting-started' },
          { text: '使用指南', link: '/guide/workspace' },
          { text: 'CLI 与文件传输', link: '/agents/' },
          { text: '架构与隐私', link: '/architecture' },
          { text: '下载', link: 'https://github.com/isitlive/retty/releases/latest' },
        ],
        sidebar: [
          {
            text: '入门与理念',
            items: [
              { text: '设计理念与边界取舍', link: '/philosophy' },
              { text: '安装、更新与快速开始', link: '/getting-started' },
            ],
          },
          {
            text: '使用指南',
            items: [
              { text: '工作区、分屏、设置与日志', link: '/guide/workspace' },
              { text: '远端托管、重连与升级', link: '/guide/remote-daemon' },
              { text: '端口转发、网络共享与 Mesh', link: '/guide/networking' },
              { text: '终端协议、内联图片与性能', link: '/guide/terminal-protocols' },
            ],
          },
          {
            text: 'CLI 与工程架构',
            items: [
              { text: 'CLI 伴生命令与文件收发箱', link: '/agents/' },
              { text: '五节点架构、状态护栏与隐私', link: '/architecture' },
              { text: '常见问题与排障（FAQ）', link: '/faq' },
            ],
          },
        ],
        outline: { label: '本页目录', level: [2, 3] },
        docFooter: { prev: '上一页', next: '下一页' },
        lastUpdated: { text: '最后更新' },
        returnToTopLabel: '回到顶部',
        sidebarMenuLabel: '目录',
        darkModeSwitchLabel: '外观',
        langMenuLabel: '切换语言',
        footer: {
          message: '基于 MIT 协议开源 · Rust + Rune 原生 GPU 桌面端 · 单文件静态 musl daemon · 零 Electron、零 WebView',
          copyright: 'Copyright © 2026 Retty Contributors',
        },
      },
    },

    en: {
      label: 'English',
      lang: 'en-US',
      link: '/en/',
      description:
        'Native terminal workspace for local and remote machines: zero-config static daemon, persistent sessions, BSP split panes, workspace blackboard, file transfers, reverse network sharing, and stateless CLI.',
      themeConfig: {
        nav: [
          { text: 'Philosophy', link: '/en/philosophy' },
          { text: 'Get Started', link: '/en/getting-started' },
          { text: 'User Guide', link: '/en/guide/workspace' },
          { text: 'CLI & Files', link: '/en/agents/' },
          { text: 'Architecture', link: '/en/architecture' },
          { text: 'Releases', link: 'https://github.com/isitlive/retty/releases/latest' },
        ],
        sidebar: [
          {
            text: 'Start & Philosophy',
            items: [
              { text: 'Design Philosophy & Non-Goals', link: '/en/philosophy' },
              { text: 'Install, Update & Quick Start', link: '/en/getting-started' },
            ],
          },
          {
            text: 'User Guide',
            items: [
              { text: 'Workspaces, Splits, Settings & Logs', link: '/en/guide/workspace' },
              { text: 'Remote Sessions & Updates', link: '/en/guide/remote-daemon' },
              { text: 'Port Forwarding, Sharing & Mesh', link: '/en/guide/networking' },
              { text: 'Terminal Protocols, Graphics & Perf', link: '/en/guide/terminal-protocols' },
            ],
          },
          {
            text: 'CLI & Internals',
            items: [
              { text: 'CLI Companion & File Transfers', link: '/en/agents/' },
              { text: '5-Node Architecture & Privacy', link: '/en/architecture' },
              { text: 'FAQ & Troubleshooting', link: '/en/faq' },
            ],
          },
        ],
        editLink: {
          pattern: 'https://github.com/isitlive/retty/edit/main/website/:path',
          text: 'Edit this page on GitHub',
        },
        outline: { label: 'On this page', level: [2, 3] },
        docFooter: { prev: 'Previous', next: 'Next' },
        lastUpdated: { text: 'Last updated' },
        footer: {
          message: 'Released under the MIT License · Native Rust + Rune GPU workspace · Static musl daemon · Zero Electron or WebView',
          copyright: 'Copyright © 2026 Retty Contributors',
        },
      },
    },
  },
})
