# Workspaces, Splits, Settings & Logs

## Dual-Plane Design: Work Mode vs Control Mode

Retty strictly separates terminal use from cross-machine management so there is no permanent sidebar eating horizontal space and no accidental focus steal:

- **Work Mode (Use Plane)**: terminals occupy 100% of the window width. The 44 pt top bar holds a compact Control Mode breadcrumb `[⊞ Machine · Workspace]` (with an attention indicator dot), the current workspace's tab strip + Split Composer button, and passive right-side telemetry showing the focused terminal's **actual outbound proxy status** (`Direct` / `Env` / `Transparent` / `Stale` / `Failed` / `Unknown`) and **live RTT latency**.
- **Control Mode (Control Plane)**: press `⌘ K` (`Ctrl Shift K` on Linux/Windows) or click the top-left breadcrumb to open a full-screen surface with three equal top tabs: **Overview · Files · Settings**. Pressing `Esc` unwinds layers cleanly back to the exact terminal you left.

---

## Overview Graph & Unified Machine Inspector

Control Mode **Overview** displays online machines, workspaces, and terminals as a clean 3-tier tree:

- The active Work Mode path (`Machine ↔ Workspace ↔ Focused Terminal`) is highlighted end-to-end;
- Hovering a node reveals a `+` action to grow a workspace or terminal in place, while `+ Connect machine` and a collapsible **Offline** list sit neatly at the bottom of column 1;
- Clicking any remote machine card (or pressing `⌘ Shift B` / `Ctrl Alt B` from Work Mode) opens a full-height, resizable **right-side machine inspector** with:
  - Live latency chart and 3-tier coloring (`< 50 ms` green / `50–120 ms` amber / `≥ 120 ms` red);
  - 3-state local network sharing switch (**Direct / Env / Auto**) and per-terminal active driver breakdown;
  - Port forwarding list and manual `+` forward creation;
  - Multi-route / Blind Relay switching;
  - **Remote components card**: live status and protocol capabilities for `retty-daemon` and `retty-net-helper`, with one-click daemon reinstall (`--ensure --restart`) and visible-terminal `sudo` install/upgrade/uninstall for `retty-net-helper`.

---

## Recursive BSP Splits & Split Composer

A workspace supports arbitrarily nested Binary Space Partitioning (BSP) split trees:

- **Direct splits**: press `⌘ D` / `⌘ Shift D` (`Ctrl Shift D` / `Ctrl Alt D`) to split right or down, or use a tab's context menu;
- **Split Composer**: open the top-bar split button to apply 6 visual presets (`Left + 2 Right`, `2 Left + Right`, `Top + 2 Bottom`, `2 Top + Bottom`, `Columns`, `2×2 Grid`), reorder panes, equalize proportions, or ungroup;
- **Drag to split or swap**: drag any tab onto a pane's edges or center to re-slice or swap without interrupting running shells;
- **Responsive fallback**: drag dividers to resize, double-click to equalize, or zoom a single pane; narrow windows temporarily focus the active pane and restore the full split tree once widened.

---

## Program Status Badges, Focused Bell & Non-Intrusive Alerts

Retty reads `OSC 7501`, `OSC 9;4`, `OSC 9 / 777 / 99`, and `BEL`, routing all signals through zero-I/O `NotifyCore`:

| State | Visual cue | Behavior |
| --- | --- | --- |
| **Working** | Accent spinner | Task is actively running |
| **Blocked** | Amber breathing question-mark circle | Program needs user input or approval (highest priority; press `⌘ Shift U` / `Ctrl Shift U` to jump directly) |
| **Error** | Danger alert icon | Program reported a failure |
| **Done** | Green checkmark | Background task finished; clears automatically when you return |
| **BEL** | Accent breathing bell icon | Terminal bell; **focused-terminal bells also route through `NotifyCore`** (visual pulse + optional chime, no redundant HUD card) |

- **Settle-delay denoising**: background completions wait `5 s` by default (`1 s` debounce for `Blocked` / `Error`) and cancel silently if the session resumes working or you switch to it.
- **Security**: desktop HUD cards render only trusted machine names, tab titles, and typed status badges—never raw untrusted terminal text. Optional webhook and local command hooks are supported.

### Return after opening a notification

When you open a notification or use **Next alert** to switch terminals, **Back** appears in the top bar. Hover over it to highlight the destination pane or tab in the current workspace. You can keep typing in the active terminal until you click. Receiving a notification or switching tabs or panes yourself adds no return step.

Suppose you pause halfway through a command to open a deployment prompt, then open a test failure. Click **Back** once to resume the deployment prompt and again to finish the command. Retty tracks each session even if several panes share a name and skips terminals you've closed.

---

## Paste Protection & Clipboard Upload

- **Multiline paste confirmation**: when a program has not enabled bracketed paste and clipboard text contains newlines, a non-focus-stealing preview prevents accidental immediate execution (toggleable under **Settings → Appearance**).
- **Screenshot & file paste**: pressing `⌘ V` / `Ctrl Shift V` in a managed remote terminal uploads clipboard images or local files to `~/.retty/cache/` and lets `PasteUploadCore` verify focus, session instance, and input version before inserting the remote path (never pressing Enter automatically).
- **No middle-click paste**: intentionally omitted to prevent accidental command injection into remote shells.

---

## Unified Top-Center Error Strip & Debug Logs

- **Floating top-center error strip**: all host, proxy, port-forward, and component errors aggregate into a single top-center banner deduplicated by source, with per-item dismiss, dismiss-all, one-click Copy, and direct jump to **Settings → Logs**.
- **Settings → Logs**:
  - Inspect active errors and the latest 600 redacted in-memory log entries (with an **Errors only** filter);
  - Toggle persistent rolling file logging to `<config_dir>/logs/retty.log` (2 MiB + 1 backup), or start with `retty --debug` / `RETTY_LOG=debug`;
  - Click **Copy diagnostic report** to export environment metadata, machine status, active errors, and recent logs with tokens, passwords, `Authorization`, `Cookie`, and URL credentials automatically redacted.

---

## Settings Overview

Control Mode **Settings** organizes six tabs in a left rail:

1. **Appearance**: Dark / Light / Forest / System themes, accent color, bundled Manrope & JetBrainsMonoNL Nerd Font Mono, font size, **line height (`1.00–2.00`, re-measuring PTY rows immediately)**, **cursor shape & blink**, multiline paste confirmation, and a live preview. **More preferences** exposes:
   - **Notifications**: HUD, chime, scope (All / Important only), focused-terminal bell sound, webhook / local command hooks;
   - **Input**: OSC 52 writes, copy-on-select, **scroll speed (`1–20` lines)**, auto-save inbox directory;
   - **Terminal**: **scrollback depth (`500–100,000` lines, default `4,000`)**, `scroll_on_input`, `Option as Meta`, modifier-click for links, double-click `word_chars`;
   - **Window**: system tray, automatic update checks, and OS permissions check.
2. **Servers**: network topology diagram (direct, multi-route, multi-hop `ProxyJump`, Blind Relay hubs), server directory, and `~/.ssh/config` import.
3. **Shortcuts**: full keybinding customization across Terminal / Navigation / Search / View groups with conflict checks.
4. **Help**: dual-plane concepts, latency tiers, notification rules, and live icon legend rendered with real UI primitives.
5. **Logs**: active errors, redacted log stream, file logging toggle, and diagnostic report export.
6. **About**: brand mark, version, and repository details.
