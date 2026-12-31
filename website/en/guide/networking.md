# Port Forwarding, Sharing & Mesh

Retty's networking stack is built on the `#![forbid(unsafe_code)]` pure Rust crate `retty-net`, making remote service previews, zero-root local network sharing, and Blind Relay / Mesh connectivity effortless defaults.

---

## Network Icons & Live Top-Bar Status

Work Mode always displays a passive status chip on the right side of the top bar reflecting the focused terminal's **actual outbound driver and health** (never guessing from a machine preference alone). Control Mode Overview and Settings → Help share the exact same optical-size silhouettes:

| Status | Meaning |
| --- | --- |
| **Direct** | Remote programs access the internet directly through the server's own network |
| **Env proxy** | `HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY` are active for proxy-aware tools |
| **Proxy lost** | Previously active proxy tunnel became unavailable (reconnect or open a new terminal) |
| **Port forward / Blind relay** | Orthogonal to outbound proxy mode—showing active local port maps and Blind Relay hop topology |

If shared network setup fails, the concrete error surfaces in the top-center error strip and machine inspector.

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

## Optional Local Network Sharing (Reverse Mixed Proxy)

In the remote machine inspector, toggle **Share local network** per host with zero root privileges and zero host-wide network changes:

- Retty establishes a reverse mixed proxy over SSH `-R` (the desktop `MixedProxy` sniffs HTTP / `CONNECT`, SOCKS5, and SOCKS4a automatically and chains through any active local system proxy; default ports map stably per machine in `127.0.0.1:20000..30000`, negotiating a fallback port if occupied, and failures warn without disconnecting shells).
- New remote terminals automatically receive standard proxy environment variables:
  - `HTTP_PROXY` / `HTTPS_PROXY` (and lowercase equivalents) pointing to `http://127.0.0.1:<port>`
  - `ALL_PROXY` (and lowercase equivalent) pointing to `socks5h://127.0.0.1:<port>`
  - `NO_PROXY` / `no_proxy` bypassing `localhost,127.0.0.1,::1`
- Works seamlessly with `curl`, Git, Go, Python, Node, and proxy-aware CLIs without touching host `iptables`, `/etc/resolv.conf`, or existing VPN / Tailscale routes.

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
