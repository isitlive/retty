# Workspaces, splits and alerts

A workspace groups related terminals on one machine. For a quick task, open a tab in the default workspace.

## Workspace overview

Press `⌘ K` or `Ctrl Shift K`, or choose **Overview** in the sidebar to open a full-window, borderless pan/zoom canvas of every online machine, workspace, and terminal (with floating zoom and fit controls). Workspaces roll up mixed terminal states via a status pip row and machines show a 3px segmented proportion bar. Move the orthogonal high-contrast selection frame with `↑↓←→` (Left/Right remembers the last visited child), press Enter to jump, or `Esc` to return. Narrow windows fall back to a vertically scrollable grouped list.

<RettyShot
  src="/images/overview-en.png"
  alt="Workspace overview showing a running build and a release terminal waiting for input"
  caption="Select the release terminal marked with a question mark to respond to the waiting task."
/>

## Machines & SSH Import

- **Batch import from `~/.ssh/config` & instant connect**: open **Settings → Servers** to scan `~/.ssh/config` (including `Include` files) or paste multiple SSH lines directly. Add Server provides **Save & Connect**, and Import provides **Import & Connect** alongside the non-connecting **Import (N)** default.
- **Clear interactive login CTA**: when a host requires a password, MFA, or host-key confirmation, the pane status bar surfaces a labeled **Interactive Login** button so you can finish plain-SSH verification and retry immediately.
- **Equal, nameable server routes**: a single machine can define multiple named routes (direct LAN, campus, Tailscale, Mesh relay) with live RTT probing and instant channel switching.
- **Connect and manage hosts.** Click `+` next to Machines. On first use, add a server or import your SSH configuration. Use the same button to find a saved host. Edit connections in **Settings → Servers**.

## Organize a project

Right-click a machine and choose **New workspace**. For example, keep your development server, logs, and tests in three tabs.

- **Inherited defaults**: new terminals inside a workspace inherit its working directory (`cwd`), declarative environment variables, and optional init commands.
- **Preserved layout**: tab ordering, split groupings, pane focus, divider ratios, and zoomed-pane state persist across restarts.
- **Restore vs. rebuild**: reconnecting reattaches live `retty-daemon` sessions without replaying init commands; explicit rebuild actions appear only when a session has actually exited or vanished.

## Split panes and tab order

- **1-key direct splits & custom layouts**: press `⌘ \` / `Ctrl Shift \` to split right, `⇧ ⌘ \` / `Ctrl Alt \` to split down, or `⌘ D` / `Ctrl Shift D` (and vertical tab drop) to arrange multi-pane columns, rows, or grids.
- **Pane-header actions & full right-click menu**: split pane headers include direct **Pop out to tab** and **Close** buttons, and right-clicking terminal text exposes Copy, Paste, Quote to Canvas, Find, Split Right/Down, Clear Scrollback, and OSC 133 command/output copy. Unsplitting or closing one pane never kills sibling shells or drops their scrollback.
- **Horizontal tab drag-to-reorder**: drag tabs horizontally along the tab strip to reorder them (respecting the pinned/unpinned boundary and moving split groups as a unit), while dragging downward past the tab bar still creates a split.
- Navigate panes with `⌘ Shift Arrows` / `Ctrl Shift Arrows`, resize dividers with `⌘ Shift ⌥ Arrows` / `Ctrl Shift Alt Arrows`, or zoom a single pane temporarily.

---

## Clipboard Images, Drag-and-Drop & Safe Paste

- **Screenshot & file paste (`⌘ V` / `Ctrl Shift V`)**: pasting an image or file into a remote terminal uploads it in the background to `~/.retty/cache/` (8 GiB cap, 24-hour auto-cleanup) and inserts the remote path.
- **Stale-paste guard (`PasteGuard`)**: if you switch tabs, keep typing, or enter IME composition before an upload completes, Retty never injects the path into the wrong cursor position—it queues a deferred insert button in the tab bar instead.
- **Multiline paste.** Ordinary terminal pastes follow your confirmation preference under **Settings → Behavior**. When the foreground program has bracketed paste off, [Canvas](/en/agents/) uses a file path for text containing a line break, including when you choose **Fill only**.

## Alerts and task status

Programs can signal their status via `OSC 7501`, `OSC 9;4`, or the terminal bell. Open Alerts with `⇧ ⌘ M` or `Ctrl Shift M`. Press `⇧ ⌘ U` or `Ctrl Shift U` to jump to the next task waiting for input. **Settings → Help** explains the icons and controls.

Click a status indicator on a tab to focus the relevant terminal, including a pane in a split. The indicator stays visible on hover. Use the tab menu to end that session.

### Workspace, Tab & Machine Status Badges

Inactive sidebar pages and top tabs share a 5-level prioritized status cue (`Blocked > Error > Network > Done > Working`; only the highest-priority badge is shown), aligned with Notification Center colors. The `⌘K` Workspace overview expands this with bottom-up status pip rows and 3px proportion bars so mixed states stay visible instead of being swallowed by a single badge:

| Location | Visual cue | Meaning | Cleared when |
| --- | --- | --- | --- |
| Workspace row / Tab | Violet spinner | Background session or agent is running (`Working`) | Focused or finished |
| Workspace row / Tab | Green check (`✓`) | Background task or agent reply finished (`Done`, unread) | Session is focused |
| Workspace row / Tab | Amber unplug icon | Session remote proxy or network channel anomaly (`Network`) | Recovered or terminal recreated |
| Workspace row / Tab | Red warning triangle (`!`) | Program error (`Error`) | Seen or recovered |
| Workspace row / Tab | Amber question circle (`?`) | Program or agent blocked awaiting user input/approval (`Blocked`, highest priority) | User responds, work resumes, or cleared |
| Tab only | Pulsing violet dot | Unfocused tab received terminal `BEL` | Tab is focused |
| Tab only | Solid amber dot | Session exited, disconnected, or missing (not connecting) | Rebuilt or closed |
| Sidebar machine row | Green / Amber / Red / Gray dot | Online (`<200ms`) / Connecting or high RTT (`≥200ms`) / Timeout or unreachable / No live terminals | Updated live by probes |

---

## Settings Organization, Shortcuts & Themes

Settings includes Appearance, Behavior, Servers, Shortcuts, and Help. Under Behavior, you can change paste, window, recovery, notification, and network options.

- **Custom shortcuts**: rebind any action in **Settings → Shortcuts** with conflict detection and terminal control-key protection.
- **Theme sync**: follows Dark/Light/Forest or System appearance and notifies theme-aware CLI tools (Claude Code, Neovim, Codex) via `OSC 10/11/2031`.
