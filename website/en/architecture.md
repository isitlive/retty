# 5-Node Architecture & Privacy

Retty concentrates reconnects, paste guards, alert denoising, permission onboarding, and host generations inside the pure synchronous `retty-core` crate while the desktop Shell handles I/O, terminal buffers, and GPU rendering.

---

## Workspace Crates & Platform Boundaries

| Crate | Responsibility | Constraints & platforms |
| --- | --- | --- |
| `core/` (`retty-core`) | 5 synchronous control-plane state machines (`HostLifecycleCore`, `PasteUploadCore`, `NotifyCore`, `RecoveryCore`, `PermissionsCore`) | All platforms; **zero I/O, zero threads, zero wall clock (`Instant::now`/`SystemTime::now`), zero UI/daemon deps** |
| `src/` (`retty`) | Dual-plane Rune desktop UI, Shell adapters, BSP splits, Files, unified error strip, redacted Debug Logs, updater | macOS / Linux / Windows (Windows: local ConPTY + standard SSH) |
| `daemon/` (`retty-daemon`) | Protocol `21` (`HostMux`, `ViewportGrid`, `SCM_RIGHTS` handoff, read-only `ListDir`, configurable scrollback), `pty-holder`, `outbox` / `cache` / `inbox`, Mesh Relay, CLI | Unix hosts, embedded static musl for Linux servers |
| `vt/` (`retty-vt`) | UI-free VT100/ANSI/OSC parser, soft-wrap reflow, DEC 2026/2027 | All platforms |
| `net/` (`retty-net`) | URL classification, on-demand SSH forwarding, reverse mixed proxy, dual-stack Fake-IP DNS / transparent bridge, Blind Relay, redacted diagnostics | All platforms; **`#![forbid(unsafe_code)]`** |
| `net-helper/` (`retty-net-helper`) | Optional isolated Linux cgroup v2 eBPF transparent network helper (Protocol `2`, `SO_PEERCRED` auth, in-place hot reload) | Linux (opt-in `sudo retty-net-helper install`) |

---

## 5-Node Boundary & Five Zero-I/O State Machines

The runtime is partitioned into five single-responsibility logical nodes exchanging immutable messages (`Intent` / `Effect` / `Fact` / `Snapshot`):

1. **Rune UI (`src/ui/`)**: pure projection rendering and intent emission; never touches disk, sockets, threads, or PTYs directly.
2. **Desktop Core (`retty-core`)**: deterministic `step(event, now) -> Vec<Effect>` across five orthogonal state machines:
   - **`HostLifecycleCore`**: explicit `Idle` / `Attached` / `Detached` states and monotonic `HostGeneration`; advances generation on in-place daemon upgrades (`--ensure --restart`) or route switches to prevent stale watchers.
   - **`PasteUploadCore`**: immutable `PasteGuard` verifying terminal liveness, session instance, and input version so remote image/file uploads never land in the wrong tab.
   - **`NotifyCore`**: merges `OSC 7501` / `OSC 9;4` / `OSC 9` / `777` / `99` / `BEL` (including focused-terminal bell routing), applies settle-delay denoising and shared chime throttling, and never renders untrusted terminal text.
   - **`RecoveryCore`**: exponential backoff (`1/2/5/10/30/60s`), sleep-skew probing with immutable `probe_id`, and auth-failure circuit breaking.
   - **`PermissionsCore`**: OS protected-folder permission onboarding and silent background probes.
3. **Desktop Shell (`src/app.rs`, `manage.rs`, `hosts.rs`, `debug_log.rs`, etc.)**: executes `Effect`s, manages `retty-vt` and `DrainBudget`, drives the top-center error strip (`active_errors`) and redacted debug logs.
4. **Retty Daemon (`daemon/`)**: dual-process `pty-holder` session isolation, paced file transfers, Mesh Relay, unprivileged network driver, and stateless CLI.
5. **External programs**: integrate via `retty context` / `skill` / `sessions` / `observe` / `send` / `inbox` / `peers` / `exec` / `relay` and standard OSC sequences without touching internal storage.

---

## Single-Writer Persistence & Corruption Immunity

Every persistent file has a single writer using `unique temp file -> fsync -> atomic rename -> parent dir fsync` (rolling logs use a single background writer thread with mandatory redaction):

| Persistent data | Location | Single writer | Corruption guard |
| --- | --- | --- | --- |
| `config.json` / `state.json` | Desktop config dir | `src/storage.rs` | Opens temporary workspace on corrupt file and refuses to overwrite original bytes |
| `inbox/<id>/receipt.json`, `sent.json` | Desktop inbox dir | `src/inbox/disk.rs` / `changes.rs` | SHA-256 verification; corrupt `sent.json` blocks writes instead of clobbering |
| `logs/retty.log` (optional) | Desktop config dir | `src/debug_log.rs` | Always filtered through `redact_text`; 2 MiB rotation keeping 1 backup |
| `outbox/`, `cache/`, `inbox/`, `relay.json`, `SKILL.md` | Per-host daemon dir | `daemon/src/{transfer,cache,relay_host,skill}.rs` | Path traversal rejection, size quotas, corrupt `relay.json` overwrite protection |

---

## Privacy & Security Guarantees

- **No stored SSH secrets**: authentication, passphrases, and 2FA stay in system OpenSSH; avoid putting secrets into workspace env vars or init commands.
- **Automatic log redaction**: in-memory logs, optional disk logs, and **Settings → Logs → Copy diagnostic report** pass through `retty_net::diag::redact_text`, scrubbing `Authorization`, `Cookie`, `token=`, `password=`, `secret=`, and URL credentials.
- **Least-privilege network isolation**: `retty-daemon` uses private `0600` Unix sockets; optional `retty-net-helper` requires explicit `sudo` installation, enforces kernel `SO_PEERCRED` UID checks, scopes BPF strictly to Retty session cgroups, and never edits global firewall rules or `/etc/resolv.conf`.
- **Mechanical contract gates**: zero-I/O purity, single-writer invariants, zero vendor hardcoding, and Skill/version parity are enforced continuously by `core/src/contracts.rs`, `src/tests/contracts.rs`, `daemon/tests/contracts.rs`, and `./scripts/check.sh`.
