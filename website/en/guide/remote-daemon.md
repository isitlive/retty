# Remote sessions and updates

Persistent sessions in Retty are powered by **`retty-daemon`** (currently **Protocol 19**). Local desktop sessions run `retty --daemon` in the background; remote Linux hosts receive an embedded static musl binary installed atomically at `~/.retty/remote/daemon`.

---

## Zero-Config Remote Deployment

macOS and Linux desktop builds bundle both `x86_64` and `aarch64` Linux static musl `retty-daemon` binaries. On SSH connect:

1. Retty probes the remote architecture and `~/.retty/remote/` status over the existing SSH connection.
2. Upload happens only when the daemon is missing or its cross-arch `build_id` fingerprint (protocol version + daemon source/lockfile hash) has changed.
3. The binary is verified with SHA-256, atomically installed, and started on a private Unix socket—no root, no `systemd`, no open TCP ports, and no modifications to shell rc files.

---

## Live Upgrade State Matrix

Because `retty-daemon` splits the **control core** from **`pty-holder` child processes**, most upgrades apply live without terminating active shells:

| Remote state | Retty behavior |
| --- | --- |
| Missing or stale socket | Upload matching static musl daemon, verify SHA-256, install atomically, and start |
| Current build running | Reuse directly with zero upload |
| Older build idle (no active terminals/transfers) | Atomically replace and switch cleanly |
| Protocol 7–19 build with active terminals, idle transfers | Retire and replace the control core immediately; **new tabs use the new PTY holder while existing tabs stay alive on their original `pty-holder`** |
| Incompatible protocol with active tasks | Keep the running daemon and warn rather than killing user tasks |

After every upgrade or route switch, `HostLifecycleCore` advances `HostGeneration` and forces a clean subscription restart for Inbox and Canvas watchers.

---

## Disconnect Recovery & Sleep Skew Detection

- **Window-close persistence**: closing Retty or sleeping your machine leaves local and remote shells running. Reopening reattaches saved session IDs, restoring current screen state and 4,000-line scrollback without replaying init commands.
- **Backoff & auth circuit breaker (`RecoveryCore`)**:
  - Transport drops retry with `1 / 2 / 5 / 10 / 30 / 60s` backoff;
  - Wake-from-sleep clock skew or network changes trigger generation-guarded probes (`probe_id`) so stale callbacks never tear down healthy connections;
  - Explicit disconnects, SSH auth failures, and host-key mismatches halt retries immediately.

---

## Tiered Post-Reboot Recovery (Tier 1 / Tier 2)

When a local computer or remote server actually reboots, OS processes and PTYs are gone. Retty recovers workspaces safely in two tiers without blindly replaying arbitrary shell history:

- **Tier 1 (safe by default)**:
  - Persists each tab's last working directory (`session_cwds`): local tabs recreate in their exact last directory after a reboot (falling back to the page root if deleted).
  - Remote tabs reported as `Missing` after a server reboot rebuild **in place**—preserving tab order, split group slot, custom title/pin state, and last directory—via the bottom **Rebuild** button (or automatically when you opt into **Auto-rebuild remote sessions after reboot** in **Settings → Behavior**).
- **Tier 2 (explicit, opt-in process resume)**:
  - **Per-tab reboot command**: right-click a tab → **Rename tab** to set an optional single-line **Reboot resume command** (e.g. `tmux attach || tmux`, ≤512 bytes, control characters rejected).
  - Review any saved restart command before running it. Automatic execution is optional under **Settings → Behavior**.

### Prepare for maintenance

Save files and any feedback still in Canvas. In the sidebar, right-click the machine and choose the freeze action. Check the selected sessions carefully. Confirming can stop running programs.

The host CLI also supports `retty freeze` and `retty thaw`. By default, freeze records working directories and terminal sizes for running sessions on that daemon and requests that they exit. Use `--no-stop` to record a snapshot without stopping programs. Thaw creates new sessions. Application memory and unsaved work cannot be recovered from this snapshot. A separate terminal running `retty sessions` can help you check the scope.

---

## Read-Only Session Observation

Inspect any running managed session from another terminal or device without injecting input or resizing the active PTY:

```bash
retty sessions
retty observe <SESSION_ID>
```

Observation uses credit-paced frame streaming (at most 2 frames in flight), ensuring slow observers never backpressure the active shell.

---

## Protocol 19 features

Control frames use a `1-byte version + 4-byte big-endian length + payload` envelope (version `1` for UTF-8 JSON with a 300 KiB max request; version `0x82` for binary `Input` frames carrying a 16-byte `SessionId` plus up to 64 KiB of raw bytes; 16 MiB max response):

- **Adaptive frame coalescing**: initial `attach` sends a full snapshot; subsequent updates coalesce at `16 ms` in foreground and throttle up to `5 s` in background tabs.
- **Incremental diffs & zero-copy passthrough**: Retty supports `observe { id, delta: true }` incremental row-diff VT frames (eliding unchanged OSC 52 `clipboard` payloads), binary `Input` frames (`0x82`), and zero-copy `pty-holder` forwarding while remaining backward-compatible with older protocol peers.
- **Structured frame metadata**: carries formatted VT state, scrollback depth, title, cwd (`OSC 7` / process cwd), `OSC 8` hyperlinks, `OSC 133` command blocks, `OSC 52` clipboard sequence numbers, `OSC 7501` program signals, and inline bitmaps deduplicated by serial.
- **Canvas**. The `retty view` command sends a document and its bundled images to a session. See [Canvas and file transfers](/en/agents/).
