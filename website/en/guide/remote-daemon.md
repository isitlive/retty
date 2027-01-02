# Remote Sessions & Updates

Persistent sessions in Retty are powered by **`retty-daemon`** (currently **Protocol 24**, backwards-compatible with Protocol `20–23` daemons). Local desktop sessions run `retty --daemon` in the background; remote Linux hosts receive an embedded static musl binary installed atomically at `~/.retty/remote/daemon`.

---

## Zero-Config Remote Deployment

macOS and Linux desktop builds bundle both `x86_64` and `aarch64` Linux static musl `retty-daemon` binaries. On SSH connect:

1. Retty probes the remote architecture and `~/.retty/remote/` status over the existing SSH connection.
2. Upload happens only when the daemon is missing or its cross-arch deterministic `build_id` fingerprint (protocol version + daemon source/lockfile hash) has changed.
3. The binary is verified with SHA-256, atomically installed, and started on a private Unix socket—no root, no `systemd`, no open TCP ports, and no modifications to shell rc files.

---

## Live Upgrade & In-Place Reinstall Matrix

Because `retty-daemon` splits the **public control core** from **`pty-holder` child processes**, upgrades and manual reinstalls apply live without terminating active shells:

| Remote state | Retty behavior |
| --- | --- |
| Missing or stale socket | Upload matching static musl daemon, verify SHA-256, install atomically, and start |
| Current build running | Reuse directly with zero upload |
| Older build idle (no active terminals/transfers) | Atomically replace and switch cleanly |
| Protocol 7–24 build with active terminals, idle transfers | Retire and replace the control core immediately; **new tabs use the new process while existing tabs stay alive on their original `pty-holder`** |
| Manual **Reinstall daemon** action | Verify & overwrite binary, then run `retty-daemon --ensure --restart <sock>` to replace the public core in place while keeping active `pty-holder` sessions running |
| Incompatible protocol with active tasks | Keep the running daemon and warn rather than killing user tasks |

After every upgrade or route switch, `HostLifecycleCore` advances `HostGeneration`, restarts Outbox/Inbox subscriptions, and syncs reverse network-sharing state.

In Control Mode **Overview → Machine Inspector**, expand **Details** to inspect the **Remote components** card for `retty-daemon` with live protocol capabilities, reinstall, and removal controls.

---

## Disconnect Recovery & Sleep Skew Detection

- **Window-close persistence**: closing Retty or sleeping your machine leaves local and remote shells running. Reopening reattaches saved session IDs, restoring current screen state and configurable scrollback (`4,000` lines default, up to `100,000`) without replaying init commands.
- **Backoff & auth circuit breaker (`RecoveryCore`)**:
  - Transport drops retry with `1 / 2 / 5 / 10 / 30 / 60s` backoff;
  - Wake-from-sleep clock skew or network changes trigger generation-guarded probes (`probe_id`) so stale callbacks never tear down healthy connections;
  - Explicit disconnects, SSH auth failures, and host-key mismatches halt retries immediately.

---

## Tiered Post-Reboot Recovery (Tier 1 / Tier 2)

When a local computer or remote server actually reboots, OS processes and PTYs are gone. Retty recovers workspaces safely in two tiers:

- **Tier 1 (safe by default)**:
  - Persists each tab's last working directory (`session_cwds`): local tabs recreate in their exact last directory after a reboot (falling back to the workspace root if deleted).
  - Remote tabs reported as `Missing` after a server reboot rebuild **in place**—preserving tab order, BSP split slot, custom title/pin state, and last directory—via the bottom **Rebuild** button.
- **Tier 2 (explicit, opt-in process resume)**:
  - **Per-tab reboot command**: right-click a tab → **Rename tab** to set an optional single-line **Reboot resume command** (e.g. `tmux attach || tmux`, ≤512 bytes, control characters rejected).
  - Saved restart commands require manual confirmation by default. Power users can opt into automatic rebuild or command execution via `auto_rebuild_missing_remote` / `auto_resume_sessions` in `config.json`.

---

## Read-Only Session Observation

Inspect any running managed session from another terminal or device without injecting input or resizing the active PTY:

```bash
retty sessions --json
retty observe <SESSION_ID>
```

Observation uses credit-paced frame streaming (at most 2 frames in flight), ensuring slow observers never backpressure the active shell.

---

## Protocol 24 Features

Control frames use a `1-byte version + 4-byte big-endian length + payload` envelope (version `1` for UTF-8 JSON with a 300 KiB max request; version `0x82` for binary `Input`; version `0x83` for binary `MuxDelta` frames and `0x87` for `MuxCredit`; 16 MiB max response):

- **High-throughput binary data plane (Protocol 24)**: introduces `0x83` binary delta frames, `ViewportGrid` `OP_SCROLL v2` scroll-shift ops, `0x87` `MuxCredit` flow-control frames, binary `SnapshotGrid` history snapshots, and raw PNG/JPEG inline-picture passthrough while remaining backwards-compatible with Protocol `20–23` daemons.
- **Workspace Blackboard (Protocol 23–24)**: built-in `board_*` RPCs (`show`, `read`, `search`, `task`, `post`, `wait`, `control`, `status`, `watch`, `watch_stream`, `ack`) persisted by a single writer under `.boards/<id>/board.json` (schema v2) with CRC32-framed WAL & atomic compaction, a single pinned Task (atomic `--to` dispatch with full-body snapshots), flat public discussion, live member `scope`/`branch`/`cwd` status and numbered handles, full-board search, unread-driven zero-polling wakeups for agents (`--follow` streaming and coalesced passive read receipts), a standalone pinned Board Tab in Work Mode, immutable archives, and Markdown export. *Upgrade note: schema v1 board files do not auto-migrate (the daemon refuses reads/writes without overwriting original bytes); export existing boards with the previous CLI before upgrading.*
- **Configurable scrollback (Protocol 21+)**: `create` accepts optional `scrollback` (`500–100,000` lines, automatically omitted for older peers).
- **Multiplexing & zero-drop handoff**: `HostMux` keeps 1 socket and 2 threads per remote host, and `SCM_RIGHTS` FD handoff keeps active `pty-holder` sessions alive across daemon restarts and upgrades.
- **Binary dirty-row grid codec & throttling**: initial `attach` sends a full snapshot; subsequent updates coalesce at `16 ms` in foreground and throttle up to `5 s` in background tabs using compact `ViewportGrid` dirty-row frames.
- **Incremental diffs & read-only directory browsing**: supports `observe { id, delta: true }` incremental row-diff frames, read-only `ListDir` browsing RPCs (dirs-first, scanning up to 4,096 entries and truncating to 512), and zero-copy `pty-holder` forwarding.
- **Structured frame metadata & file delivery**: carries screen state, scrollback depth, title, cwd (`OSC 7` / process cwd), `OSC 8` hyperlinks, `OSC 133` command blocks, `OSC 52` clipboard sequence numbers, `OSC 7501` program signals, inline bitmaps, paced file transfers, and Blind Relay / Mesh RPCs (see [CLI Companion & File Transfers](/en/agents/)).
