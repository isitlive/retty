# Design Philosophy & Non-Goals

Retty has one clear focus: **a native, cross-machine, persistent terminal workspace built for humans and any CLI agent working side by side**. Every design decision follows the 80/20 rule—making the paths you repeat dozens of times a day fast, reliable, and low-overhead rather than turning a terminal into a second IDE.

---

## Three Core Pillars

### 1. Persistent cross-machine sessions with zero remote setup

The desktop app is built with Rust and [Rune](https://github.com/anomalyco/rune) for native GPU rendering—no Electron and no WebView. When connecting to a Linux host over SSH, Retty reuses your system OpenSSH and uploads an embedded static musl `retty-daemon` (`x86_64` / `aarch64`, Protocol `24`):

- **Zero remote prerequisites**: no Rust toolchain, no `root`, no `systemd` service, and no edits to `.bashrc` or `.zshrc`;
- Listens only on a private Unix socket under `~/.retty/remote/` with no public TCP ports;
- Closing the window, sleeping your laptop, or switching networks never kills remote shells—reconnecting restores the live session, working directory, and configurable scrollback (`4,000` lines default, up to `100,000`) without replaying init commands or uncommitted input.

### 2. Dual-plane clarity, BSP splits, and bidirectional file delivery

Stay focused when typing and manage everything cleanly when switching context:

- **Work Mode (Use Plane)** defaults to a full-width top tab bar (or an optional resizable vertical left sidebar card) with an opt-in pinned Workspace Blackboard tab, arbitrary recursive BSP splits, and a visual 6-preset split composer;
- **Control Mode (Control Plane)** consolidates the Overview graph, read-only remote file browsing, SHA-256 verified file transfers, Settings, and redacted Debug Logs into one full-screen surface that never disturbs background terminal focus.

### 3. One stateless interface for scripts and CLI agents

Programs inspect their environment via `retty context --json`, check or sync version-bound docs via `retty skill --check`/`--sync`, collaborate inside a shared workspace via `retty board`, transfer files via `retty send` / `inbox`, collaborate across hosts via `retty peers` / `exec`, and report progress via standard `OSC 7501` / `OSC 9;4` / `BEL`. Retty never parses third-party private transcripts or mutates agent config files.

---

## Why Only Three Object Layers

Both the UI and configuration stay strictly on three levels:

```text
Machine A (local or SSH host)     ← Shared SSH ControlMaster, daemon, routes & network settings
  ├─ Default workspace            ← Quick terminals with zero upfront organization
  ├─ Workspace "App Dev"          ← Shared root dir, env vars, tab order & BSP split layout
  └─ Workspace "Training"         ← Switch, resume, or rebuild as a unit
```

- **Machine** owns connection identity, SSH / multi-route / Blind Relay settings, `retty-daemon` lifecycle, port forwards, and network sharing.
- **Workspace** owns a group of terminals sharing a directory and environment, a daemon-hosted Workspace Blackboard, plus tab order and BSP split proportions.
- **Terminal** is an independent PTY, shell, and process tree; a top-bar **Tab** represents either a single terminal or a composed split group.

---

## Explicit Non-Goals

To keep native startup latency, low memory usage, and clean architecture boundaries, Retty commits to five non-goals:

1. **No code editor / diff review / PR review panel**: leave syntax trees and code review to dedicated editors and review tools.
2. **No Git worktree manager**: branch and worktree isolation belong to Git or the agent; Retty faithfully hosts PTYs and working directories.
3. **No heavyweight multi-agent orchestrator CLI**: Retty stays a lean terminal, stateless protocol, and shared Workspace Blackboard foundation while agents remain autonomous.
4. **No embedded browser or WebView**: keep full-stack native GPU rendering and bounded memory.
5. **No vendor hardcoding and no edits to third-party agent configs**: every integration uses open CLI and OSC protocols.
