# 5-Node Architecture & Privacy

Retty keeps decisions about reconnects, paste delivery, and recovery in `retty-core`. The desktop application handles I/O, terminal buffers, and GPU rendering.

---

## Workspace Crates & Platform Boundaries

| Crate | Responsibility | Constraints & platforms |
| --- | --- | --- |
| `core/` (`retty-core`) | 7 synchronous control-plane state machines + declarative graph walker & `ddmin` reducer | All platforms; **zero I/O, zero threads, zero wall clock (`Instant::now`/`SystemTime::now`), zero UI/daemon deps** |
| `src/` (`retty`) | Rune desktop UI, Shell adapters executing `Effect`s, Canvas, Inbox, updater | macOS / Linux / Windows (Windows: local ConPTY + standard SSH) |
| `daemon/` (`retty-daemon`) | Protocol 19, `pty-holder`, Canvas documents, file transfers, cache and CLI | Unix hosts, including supported Linux hosts reached over SSH |
| `vt/` (`retty-vt`) | UI-free VT100/ANSI/OSC parser, soft-wrap reflow, DEC 2026/2027 | All platforms |
| `net/` (`retty-net`) | URL classification, on-demand SSH forwarding, reverse mixed proxy, Fake-IP DNS / transparent bridge, Mesh Relay | All platforms; **`#![forbid(unsafe_code)]`** |
| `net-helper/` (`retty-net-helper`) | Optional isolated Linux cgroup v2 eBPF transparent network helper | Linux (opt-in `sudo retty-net-helper install`, `SO_PEERCRED` auth) |

---

## 5-Node Boundary & Seven Zero-I/O State Machines

The runtime is partitioned into 5 single-responsibility logical nodes exchanging immutable messages (`Intent` / `Effect` / `Fact` / `Snapshot`):

1. **Rune UI (`src/ui/`)**: pure projection rendering and intent emission; never touches disk, sockets, threads, or PTYs directly.
2. **Desktop Core (`retty-core`)**: deterministic `step(event, now) -> Vec<Effect>` across 7 orthogonal state machines:
   - `FreezeCore` coordinates preparation, stopping sessions, and restoring from snapshots.
   - `HostLifecycleCore` — monotonic `HostGeneration` tracking and forced subscription restarts on daemon upgrade or route switch;
   - `PasteUploadCore` — `PasteGuard` version-fenced remote screenshot/file upload and deferred insertion;
   - `NotifyCore` — multi-source state fusion, edge deduplication, `BEL` suppression, and untrusted text quarantine;
   - `RecoveryCore` — `1/2/5/10/30/60s` backoff, sleep-skew detection, auth circuit breaker, and `probe_id` fencing;
   - `OverlayCore` — 8-layer modal precedence with zero-keystroke PTY leakage guarantees;
   - `NetworkModeCore` — `Auto → eBPF / Env` driver probing and safe degradation.
3. **Desktop Shell (`src/app.rs`, `manage.rs`, `hosts.rs`, `terminal.rs`)**: executes Core `Effect`s, owns `retty-vt` and GPU data plane, feeds immutable `Event`s back to Core.
4. **Daemon** (`daemon/`) owns the host PTY pool and stores submitted documents and transfers.
5. **External programs** use `retty view`, `retty send`, and OSC status signals. See [Canvas and file transfers](/en/agents/).

---

## Single-Writer Persistence & Corruption Immunity

Every persisted file has **exactly one writer** using `unique temp file → fsync → atomic rename → parent dir fsync`. Corrupted files transition to `Blocked` and preserve original bytes verbatim—never silently overwritten with empty defaults:

| Artifact | Location | Single writer | Corruption handling |
| --- | --- | --- | --- |
| `config.json` / `state.json` | Desktop config dir | `src/storage.rs` | Isolates to fallback workspace with warning; original file untouched |
| `freeze.json` | Desktop config directory | `src/storage.rs` | Preserves an unreadable snapshot for inspection |
| `inbox/<id>/receipt.json`, `sent.json` | Desktop inbox dir | `src/inbox/disk.rs` / `changes.rs` | Verifies byte count & SHA-256; marks `sent_blocked` on corruption |
| Documents, outbox, cache | Daemon storage | `daemon/src/{notes,transfer,cache}.rs` | Validates metadata and file bounds |

Canvas edits remain in memory in the desktop application. A report submitted with `retty view` is a separate copy. Save edits you need before leaving the application.

---

## Mechanical Guardrails & Verification

Retty applies a three-tier `graph-harness` verification regime enforced in CI:

- **Core graph walks & contracts**: 7 declarative state graphs verified for Tarjan `SCC=1`, node-level store permissions, zero-drift Mermaid sync with `docs/architecture.md`, coverage-guided random walks (90% legal/fault + 10% illegal edges, virtual-clock boundaries), and 1-minimal `ddmin` shrinking.
- **Operator fuzzing**: continuous `cargo-fuzz` targets under `fuzz/` for VT parsing, proxy/relay, protocol frame decoding, and inline graphics.
- **Purity & monotonic ratchets**: `topology_contracts.rs` mechanically enforces core purity, UI purity, single-writer whitelists, and zero vendor hardcoding; CI enforces monotonic core coverage (`coverage-ratchet.py`) and large-file line-count ratchets (`file-lines-ratchet.py`).
- **Real platform seams**: isolated Linux loopback OpenSSH + Xvfb UI/graphics/TUI suites, native macOS AppKit regression, and native Windows Win32 `SendInput` + ConPTY tests.

---

## Config Directory, Security & Privacy

Configuration defaults to `$XDG_CONFIG_HOME/retty` (Linux/macOS, fallback `~/.config/retty`) or `%LOCALAPPDATA%\Retty` (Windows), overridable via `RETTY_CONFIG_DIR`:

- **Zero credential storage**: SSH authentication stays entirely with system OpenSSH; Retty never stores passwords or key passphrases.
- **Plaintext config notice**: page env vars and init commands are stored as plaintext in `config.json`; do not store secrets or tokens there.
- **Minimal network footprint**: `retty-daemon` binds only private Unix sockets; port forwards listen only on `127.0.0.1`; received files are never auto-opened or executed.
- **No telemetry**: aside from optional GitHub Releases update checks, Retty sends no usage telemetry anywhere.
