# Port Forwarding, Sharing & Mesh

Retty's networking stack combines the `#![forbid(unsafe_code)]` pure Rust crate `retty-net` with the optional isolated Linux cgroup v2 eBPF helper `retty-net-helper` (Protocol `2`), making remote service previews, local network sharing, and Blind Relay / Mesh connectivity effortless defaults.

---

## Network Icons & Live Top-Bar Status

Work Mode always displays a passive status chip on the right side of the top bar reflecting the focused terminal's **actual outbound driver and health** (never guessing from a machine preference alone). Control Mode Overview and Settings → Help share the exact same optical-size silhouettes:

| Status | Meaning |
| --- | --- |
| **Direct** | Remote programs access the internet directly through the server's own network |
| **Env proxy** | `HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY` are active for proxy-aware tools |
| **Transparent** | Session-scoped cgroup v2 eBPF redirects traffic transparently without proxy env vars |
| **Proxy stale** | Previously active proxy tunnel or helper became unavailable |
| **Proxy failed** | Network sharing was requested but could not attach (details appear in the top error strip and inspector) |
| **Port forward / Blind relay** | Orthogonal to outbound proxy mode—showing active local port maps and Blind Relay hop topology |

---

## On-Demand & Manual Port Forwarding

When a remote terminal prints `http://localhost:3000`, `http://127.0.0.1:8080`, `http://0.0.0.0:5173`, `http://[::1]:8000`, or an `OSC 8` loopback link:

1. Click the link (or `⌘/Ctrl + Click` when modifier-click is enabled) to identify the loopback target;
2. Retty binds `127.0.0.1` exclusively on the matching local port when free (falling back to an OS-assigned port without probing existing local services);
3. Traffic tunnels via `ssh -W` over a dedicated network ControlMaster (isolated from terminal and file channels) and opens in your browser with the full path, query string, and fragment preserved.

### Manual Forwards (Databases, RPCs, Custom Ports)

Press `⌘ Shift B` (`Ctrl Alt B` on Linux/Windows) or select the remote machine card in Control Mode **Overview** to open the right-side inspector, then click `+` next to **Port forwards**:

- Enter a remote port or `host:port` (e.g. `5432` or `10.0.0.8:6379`) and an optional local port;
- Manually added forwards default to **Pinned** (exempt from idle reaping) and include loopback self-forwarding protection;
- Idle policy: unpinned mappings with zero active connections are reaped after **`15 minutes`** (checked every `5 s`, half-close grace `30 s`); WebSockets, SSE, and HTTP keep-alive stay alive as long as connections remain open;
- New SSH connections request lossless compression by default (disable with `RETTY_SSH_COMPRESSION=0`).

---

## Optional Local Network Sharing (Env & eBPF Transparent Proxy)

In the remote machine inspector, pick a per-host sharing mode: **Direct / Env / Auto (Transparent first)**.

- Retty establishes a reverse mixed SOCKS5 + HTTP CONNECT proxy over SSH `-R` (default port stably mapped per machine in `127.0.0.1:20000..30000`, with automatic fallback negotiation if occupied; failures warn without disconnecting shells).
- The active driver is chosen by `retty-daemon` based on live `retty-net-helper` capability probes:

| Driver | Mechanism | Privilege | Best for |
| --- | --- | --- | --- |
| **`Env` (unprivileged default)** | Injects `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY` (`socks5h://127.0.0.1:<port>`), and `NO_PROXY` | Zero root | Standard Linux/macOS hosts; works with `curl`, Git, Go, Python, Node, and proxy-aware tools |
| **`eBPF` (optional Linux transparent)** | Session-scoped cgroup v2 BPF redirect via `retty-net-helper` (Protocol `2`) + dual-stack Fake-IP DNS (`198.18.0.0/15` & `2001:2:0:7e77::/64`) + binary `LookupOrigDst` (`0xB1`) | Explicit `sudo retty-net-helper install` | Binaries, SDKs, and build tools that ignore proxy env vars—without touching other host processes |

::: warning Why `Auto` never silently falls back to a global TUN
In `Auto` mode, `retty-daemon` uses session-scoped eBPF only when a protocol-compatible `retty-net-helper` is installed and ready; otherwise it degrades gracefully to unprivileged `Env` and **never creates a host-wide TUN interface** that could break `sudo`, host loopback semantics, or existing VPNs like Tailscale.
:::

### Installing, Hot-Reloading & Managing `retty-net-helper`

Desktop installers bundle static musl `retty-net-helper` binaries for Linux `x86_64` and `aarch64`:

- **Machine Inspector Component Card**: view live `retty-net-helper` status, protocol version, and capabilities (`eBPF`, `IPv6`, `binary_lookup`, `hot_reload`), then stage the binary over SSH and run an explicit, visible `sudo` install, upgrade, or uninstall right in a terminal tab.
- **Zero-downtime in-place hot reload**: upgrading a running `retty-net-helper` deterministically compiles the BPF object and uses the `Reload` RPC to hand off the listening socket FD, reuse pinned BPF maps, and drain in-flight requests **without dropping active terminal connections**. Even after a full service restart, live `pty-holder` sessions auto-reattach.
- **Strict isolation**: never modifies global `iptables`, `nftables`, or `/etc/resolv.conf`; scoped solely to `/sys/fs/cgroup/retty.slice/session-<uid>-<id>`; bypasses loopback, RFC1918 private ranges, link-local, and multicast; enforces kernel `SO_PEERCRED` UID checks on every RPC.

#### Prerequisites

`sudo retty-net-helper install` verifies six Linux prerequisites up front and never invokes a package manager automatically:

| Prerequisite | Path / requirement | Purpose |
| --- | --- | --- |
| **cgroup v2** | `/sys/fs/cgroup/cgroup.controllers` | Unified cgroup v2 hierarchy (default on modern systemd distros) |
| **bpffs** | `/sys/fs/bpf` | Mounted BPF filesystem |
| **`clang`** | `/usr/bin/clang` or `/usr/local/bin/clang` | Deterministic compilation of the embedded cgroup eBPF object |
| **`bpftool`** | `/usr/sbin/bpftool`, `/sbin/bpftool`, `/usr/bin/bpftool`, or `/usr/local/{sbin,bin}/bpftool` | Loads and attaches cgroup BPF programs (`bpftool v5.15+`) |
| **Linux UAPI headers** | `/usr/include/linux/bpf.h` | Kernel BPF structs and constants |
| **systemd** | `/usr/bin/systemctl` or `/bin/systemctl` | Manages `retty-net-helper.service` |

```bash
# Ubuntu (install linux-tools-$(uname -r) as well as linux-tools-common)
sudo apt-get update && sudo apt-get install -y clang linux-libc-dev linux-tools-common "linux-tools-$(uname -r)"

# Debian 12+
sudo apt-get update && sudo apt-get install -y clang linux-libc-dev bpftool

# Fedora / RHEL / Rocky / Alma
sudo dnf install -y clang kernel-headers bpftool

# Arch Linux
sudo pacman -S clang linux-api-headers bpf

# Verify, install, inspect, or uninstall
bpftool --version
sudo retty-net-helper install
retty-net-helper status --json
sudo retty-net-helper uninstall
```

::: tip Custom `bpftool` paths & cloud kernels
- `retty-net-helper` checks only standard system bin directories (never arbitrary `PATH` entries). If `bpftool` lives elsewhere, symlink it: `sudo ln -sf "$(command -v bpftool)" /usr/local/bin/bpftool`.
- On Ubuntu hosts with custom/cloud kernels missing an exact `linux-tools-$(uname -r)`, install `linux-tools-generic`, symlink `/usr/lib/linux-tools/*/bpftool` to `/usr/sbin/bpftool`, and confirm `bpftool --version` works.
:::

---

## Blind Relay, Topology & Cross-Machine Mesh

**Settings → Servers** renders a live topology diagram covering direct routes, parallel fallback routes, multi-hop `ProxyJump`, and **Blind Relay** hubs. Blind relays forward end-to-end encrypted SSH bytes without being able to read session contents.

### Daemon-Hosted or Standalone Blind Relay

```bash
# Generate a high-entropy shared token
retty relay token

# Option 1: Manage the daemon's built-in hub, agents, and mesh permissions
retty relay host --listen 0.0.0.0:7443 --token "$TOKEN"
retty relay join --server hub.example.com:7443 --node gpu-01 --token "$TOKEN" --allow-send --no-exec
retty relay policy --allow-exec --json
retty relay status --json

# Option 2: Run standalone relay server, outbound agent, or OpenSSH ProxyCommand
retty relay serve --listen 0.0.0.0:7443 --token "$TOKEN"
retty relay agent --server hub.example.com:7443 --node gpu-01 --target 127.0.0.1:22 --token "$TOKEN"
retty relay connect --server hub.example.com:7443 --node gpu-01 --token "$TOKEN"
```

### Peer Discovery, Authorized `exec` & Peer-to-Peer `send`

Hosts sharing a relay hub can discover peers, transfer files directly, and run authorized commands without distributing SSH keys between servers (`allow_exec` defaults to `false`; enable explicitly via `retty relay policy --allow-exec`):

```bash
# List online peers
retty peers --json

# Execute on an authorized peer
retty exec gpu-01 --cwd /workspace --timeout 60 --json -- nvidia-smi

# Stream a file directly to another peer
retty send --to gpu-01 -- ./checkpoint.pt
```
