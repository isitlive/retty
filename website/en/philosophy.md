# Design Philosophy & Non-Goals

Retty has a clear scope: **a cross-machine, persistent, native terminal workspace built for humans collaborating with any CLI agent**. Every feature is judged by whether it removes friction from high-frequency daily terminal work without turning the terminal into a bloated second IDE.

---

## Three Core Pillars

### 1. Persistent cross-machine transport with zero remote setup

The desktop client renders natively on the GPU with Rust and [Rune](https://github.com/anomalyco/rune)—no Electron, no WebView. When connecting over SSH, Retty reuses system OpenSSH and uploads an embedded static musl `retty-daemon` (`x86_64` or `aarch64`):

- **No remote prerequisites**: no Rust toolchain, no `root`, no `systemd` unit, and no edits to `.bashrc` or `.zshrc`.
- **Private attack surface**: the daemon listens only on a private Unix socket under `~/.retty/remote/` and never opens a public TCP port.
- **True session continuity**: closing windows, sleeping your laptop, or switching Wi-Fi leaves remote shells untouched. Reconnecting reattaches the exact PTY, working directory, and 4,000-line scrollback without replaying init commands or uncommitted input.

### 2. Keep the terminal visible

Terminal output works well for logs. Formatted tables, formulas, diagrams, and longer reports are easier to review in [Canvas](/en/agents/). Open it next to the terminal, quote a passage, then check where your feedback will go. **Fill only** lets you review the text or file path before submitting it.

The [workspace overview](/en/guide/workspace) shows which terminal needs input. You can keep working in the current tab until you decide to switch.

### 3. Use the same interface for scripts and CLI agents

A tool can inspect the current session with `retty context --json`, display a document with `retty view`, transfer a file with `retty send`, or report task status through OSC. Retty leaves third-party configuration and private conversation files alone.

---

## Object Model: Exactly Three Layers

```text
Machine A (local or SSH host)     ← shared SSH ControlMaster, daemon, and network settings
  ├─ Ungrouped terminals          ← ready immediately, no setup required
  ├─ Workspace "Backend Dev"           ← shared cwd, env vars, tab order, and split layout
  └─ Workspace "Training"              ← switch, restore, or rebuild as a unit
```

- **Machine**: execution environment, SSH multiplexing, daemon lifecycle, port forwarding, and network sharing.
- **Workspace**: a persistent workspace on one machine sharing root directory, declarative env vars, tab ordering, and split geometry.
- **Terminal**: an independent PTY, shell, and process tree. A top-bar **Tab** represents either one terminal or a dynamically combined split group.

---

## Explicit Non-Goals (Anti-Rot Guardrails)

1. **No code editor, diff viewer, or PR review panel**: Retty does not maintain a second IDE or syntax-tree review surface.
2. **No Git worktree manager**: branch and worktree isolation stay in Git or the agent; Retty carries PTYs and directory context faithfully.
3. **No heavyweight multi-agent orchestrator CLI**: no task queues or scheduling trees—agents orchestrate themselves on top of Retty's terminal and protocol primitives.
4. **No built-in browser or WebView**: pure native Rust + Rune rendering keeps startup instant and RSS bounded.
5. **Zero vendor hardcoding or third-party config mutation**: all agent integrations go through canonical payload fields and open CLI / OSC contracts.
