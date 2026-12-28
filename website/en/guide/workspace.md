# Workspaces, splits and alerts

A workspace groups related terminals on one machine. For a quick task, open a tab in the default workspace.

## Workspace overview

Open **Overview** in the sidebar or press `⌘ K` / `Ctrl Shift K`. Machines, workspaces and terminals appear in three columns or in a grouped list in narrow windows. Click a status count to cycle through matches. Use the arrow keys to select an item, Enter to open it, Tab to find tasks requiring attention and Esc to return.

<RettyShot
  src="/images/overview-en.png"
  alt="Workspace overview with two machines and 11 terminals"
  caption="The review terminal is waiting for input while docs is running. Click a terminal to return to its session."
/>

## Machines and SSH import

Click `+` beside Machines to add or find a host. Select its name to open the machine home and choose **New workspace** or **New temporary terminal**. Opening the machine may connect to the server. The shell starts when you explicitly create a terminal.

- **Folder** opens the file browser, uploads, downloads and transfer history on managed hosts.
- **Signal bars and latency** open the latency chart, network sharing, port forwarding and disconnect controls.
- **Edit server** is available by right-clicking a machine name or under **Settings → Servers**. With more than eight servers, press `/` to search names, aliases, addresses, usernames and ports. Use the arrow keys and Enter to select a result.

Importing `~/.ssh/config` reads literal `Host` aliases, `HostName` addresses and optional `IdentityFile` suggestions, including entries from `Include`. Expand the filtered group to opt into entries for services such as GitHub and GitLab.

Set the username, port, jump host and additional routes in Retty. A route key takes precedence over a server key, then the default key. Leave all three blank to let OpenSSH choose. Saving definitions alone never logs in.

## Organize a project

Name the workspace and choose its directory. It can stay empty until you need a terminal for a development server, logs or tests.

- **Inherited defaults**: new terminals inside a workspace inherit its working directory (`cwd`), declarative environment variables, and optional init commands.
- **Preserved layout**: tab ordering, split groupings, pane focus, divider ratios, and zoomed-pane state persist across restarts.
- **Restore vs. rebuild**: reconnecting reattaches live `retty-daemon` sessions without replaying init commands; explicit rebuild actions appear only when a session has actually exited or vanished.

## Split panes and tab order

- Press `⌘ D` / `Ctrl Shift D` to split right or `⇧ ⌘ D` / `Ctrl Alt D` to split down. Drag an existing tab down onto a pane to combine them.
- Hover over a pane heading to move it to a separate tab, zoom it or close it. Moving it to a separate tab keeps its terminal running.
- **Horizontal tab drag-to-reorder**: drag tabs horizontally along the tab strip to reorder them (respecting the pinned/unpinned boundary and moving split groups as a unit), while dragging downward past the tab bar still creates a split.
- Navigate panes with `⌘ Shift Arrows` / `Ctrl Shift Arrows`, resize dividers with `⌘ Shift ⌥ Arrows` / `Ctrl Shift Alt Arrows`, or zoom a single pane temporarily.

---

## Clipboard Images, Drag-and-Drop & Safe Paste

- **Screenshot & file paste (`⌘ V` / `Ctrl Shift V`)**: pasting an image or file into a remote terminal uploads it in the background to `~/.retty/cache/` (8 GiB cap, 24-hour auto-cleanup) and inserts the remote path.
- **Stale-paste guard (`PasteGuard`)**: if you switch tabs, keep typing, or enter IME composition before an upload completes, Retty never injects the path into the wrong cursor position—it queues a deferred insert button in the tab bar instead.
- **Multiline paste.** Ordinary terminal pastes follow your confirmation preference under **Settings → Appearance → More preferences**. When the foreground program has bracketed paste off, [Canvas](/en/agents/) uses a file path for text containing a line break, including when you choose **Fill only**.

## Alerts and task status

Programs can signal their status via `OSC 7501`, `OSC 9;4`, or the terminal bell. Open Alerts with `⇧ ⌘ M` or `Ctrl Shift M`. Press `⇧ ⌘ U` or `Ctrl Shift U` to jump to the next task waiting for input.

Click a tab to switch terminals. Hover over the left edge of the active tab for the menu, or right-click a tab. The close control appears on the right. The bell lists terminal alerts, unread files and transfers requiring a decision. Click the progress indicator to see active transfers.

### Workspace, Tab & Machine Status Badges

Workspace rows and tabs display the highest-priority signal in this order — blocked, error, done, working. Each split pane and each terminal in Overview shows its own status.

| Location | Visual cue | Meaning | Cleared when |
| --- | --- | --- | --- |
| Workspace row / Tab | Blue spinner or a waveform with reduced motion | Running (`Working`) | Status changes or clears |
| Workspace row / Tab | Green check (`✓`) | Background task or agent reply finished (`Done`, unread) | Session is focused |
| Workspace row / Tab | Red warning triangle (`!`) | Program error (`Error`) | Seen or recovered |
| Workspace row / Tab | Pulsing amber dot or a question mark with reduced motion | Program or agent blocked awaiting user input/approval (`Blocked`, highest priority) | User responds, work resumes, or cleared |
| Tab only | Pulsing violet dot | Unfocused tab received terminal `BEL` | Tab is focused |
| Tab only | Disconnected plug | Session exited, disconnected, or missing (not connecting) | Rebuilt or closed |
| Sidebar machine row | Green / Amber / Red / Gray dot | Online (`<200ms`) / Connecting or high RTT (`≥200ms`) / Timeout or unreachable / No live terminals | Updated live by probes |

---

## Settings Organization, Shortcuts & Themes

Settings contains Appearance, Servers, Shortcuts and About. Open **Appearance → More preferences** to change window recovery, automatic downloads, notifications and network options.

- **Custom shortcuts**: rebind any action in **Settings → Shortcuts** with conflict detection and terminal control-key protection.
- **Theme sync**: follows Dark/Light/Forest or System appearance and notifies theme-aware CLI tools (Claude Code, Neovim, Codex) via `OSC 10/11/2031`.
