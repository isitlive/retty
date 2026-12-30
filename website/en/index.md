---
layout: home

hero:
  name: Retty
  text: Local and remote terminals in one window
  tagline: Native Rust + Rune GPU workspace.<br>Zero-config static daemon for persistent sessions, separated Work & Control planes.
  image:
    src: /images/workspace-zh.png
    alt: Retty native terminal workspace with multi-pane splits
  actions:
    - theme: brand
      text: Get started
      link: /en/getting-started
    - theme: alt
      text: CLI & File Transfers
      link: /en/agents/

features:
  - title: Survive disconnects and live upgrades
    details: Automatically deploys an embedded static musl daemon (Protocol 21) over SSH on Linux. Dual-process isolation keeps shells, directories, and up to 100k lines of scrollback alive.
    link: /en/guide/remote-daemon
    linkText: Remote sessions
  - title: Dual-plane workspace & BSP splits
    details: Full-width Work Mode with arbitrary recursive BSP splits and 6 visual presets. Press ⌘K to open Control Mode for Overview, Files, Settings, and redacted Debug Logs.
    link: /en/guide/workspace
    linkText: Organize your workspace
  - title: Forwarding, transparent proxy & Mesh
    details: Click remote localhost links to open auto-reaping tunnels; share your local network via Env or optional hot-reloading cgroup v2 eBPF, and connect via Blind Relay.
    link: /en/guide/networking
    linkText: Configure networking
---

<div class="retty-install-strip">
  <div class="retty-install-label">Install on macOS with Homebrew</div>
  <pre><code>brew install --cask isitlive/tap/retty</code></pre>
  <p><a href="./getting-started">Other installation methods and updates</a> · <a href="https://github.com/isitlive/retty/releases/latest">Download a release</a></p>
</div>

<div class="vp-doc retty-home-guide">

## Stateless CLI & bidirectional file transfers

Inside any managed terminal on macOS or Linux, scripts and CLI agents can use Retty's built-in commands without plugins or private config edits:

```sh
# Inspect session environment, daemon protocol, and active network driver
retty context --json

# Queue files to the desktop inbox (offline-safe, SHA-256 verified resume)
retty send ./report.pdf

# Discover peers connected to the same relay hub
retty peers --json
```

See [CLI Companion & File Transfers](/en/agents/) for the full command set, Files browser, and `OSC 7501` status signals.

[Design philosophy](/en/philosophy) · [Terminal protocols & perf](/en/guide/terminal-protocols) · [Architecture & privacy](/en/architecture) · [FAQ](/en/faq)

</div>
