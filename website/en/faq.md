# FAQ & Troubleshooting

## Installation & Platforms

### macOS says the app is "damaged" or from an unidentified developer?

Current macOS releases use ad-hoc signing (not notarized with an Apple Developer ID), so browser-downloaded `.dmg` files carry `com.apple.quarantine`.

The smoothest way to install and update is Homebrew Cask or the one-line terminal installer (both verify SHA-256 and handle quarantine automatically):

```bash
brew install --cask isitlive/tap/retty
# Or without Homebrew:
curl -fsSL https://isitlive.github.io/retty/install-macos.sh | bash
```

If you manually copied `/Applications/Retty.app` from a `.dmg`, verify `.sha256` and run:

```bash
xattr -dr com.apple.quarantine /Applications/Retty.app
```

### How does Windows differ from macOS / Linux?

Windows supports native ConPTY (PowerShell / `cmd.exe`), system OpenSSH, BSP splits, custom shortcuts, modern terminal protocols, Debug Logs, and auto-updates. Because `retty-daemon`, Unix domain sockets, and OpenSSH ControlMaster require Unix semantics, **hosted daemons, bidirectional file transfers, and reverse network sharing are currently Unix desktop only**.

### Will updating Retty kill my running background shells?

No. Closing the desktop window to update `Retty.app` or the Linux `.deb` leaves local `retty --daemon` and remote `~/.retty/remote/daemon` processes running. On reconnect, Protocol `7–23` daemons with active terminals swap the public control core cleanly while keeping existing shells alive inside their `pty-holder` processes.

---

## Remote SSH & Hosted Daemon

### Do remote servers need Rust, root, or systemd?

No. macOS and Linux desktop builds embed static musl `retty-daemon` binaries for Linux `x86_64` and `aarch64`. On first SSH connect, Retty detects the architecture, verifies SHA-256, and installs atomically under `~/.retty/remote/` without touching system directories or shell rc files.

### How do I manually reinstall or uninstall remote `retty-daemon`?

Open Control Mode **Overview** (`⌘ K` / `Ctrl Shift K`), select the remote machine card to open the right-side inspector (or press `⌘ Shift B` / `Ctrl Alt B` directly from Work Mode), and expand **Details** to view the **Remote components** card for `retty-daemon`:
- **Reinstall** verifies and overwrites the binary, then runs `--ensure --restart` to replace the public daemon core in place without killing live terminals;
- **Remove** asks for confirmation, stops the remote daemon, and cleans up `~/.retty/remote` while preserving your local server settings.

### Why did automatic reconnect stop for a server?

`RecoveryCore` retries transient drops with `1 / 2 / 5 / 10 / 30 / 60s` backoff, but intentionally stops retrying when:
1. You explicitly clicked Disconnect;
2. SSH authentication failed (missing key, interactive password, or 2FA);
3. Host key verification failed.

Reconnect manually from the terminal/inspector or run `ssh <host>` in a shell to resolve auth or host-key issues.

### Can I disable SSH compression on fast networks?

Yes. New SSH connections enable lossless compression by default; set `RETTY_SSH_COMPRESSION=0` before launching Retty to disable it.

---

## Port Forwarding & Network Sharing

### Clicking `localhost:8080` didn't trigger port forwarding?

Check two things:
1. The link must include a scheme (e.g. `http://localhost:8080` or `https://127.0.0.1:8443`); bare `localhost:8080` text is not parsed as a URL.
2. A remote service must actually listen on that port; if refused, the error surfaces in the machine inspector and the top-center error strip.

### Why do some tools ignore "Share local network"?

Retty's local network sharing runs an unprivileged SSH `-R` reverse mixed proxy (HTTP / `CONNECT`, SOCKS5, SOCKS4a) and injects `HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY=socks5h://...` and `NO_PROXY` into new terminals (requiring `AllowTcpForwarding` in `sshd_config`).

- Existing terminals opened before sharing was enabled keep their original environment—open a new terminal to pick up the proxy variables;
- Only tools that honor standard proxy environment variables route through the shared proxy (for example, Node.js built-in `fetch` requires `NODE_USE_ENV_PROXY=1`).

---

## File Transfers, Cache & Diagnostics

### Where do files sent via `retty send` go?

Check pending outbound items with `retty outbox --json`, and press `⌘ Shift I` (`Ctrl Shift I` on Linux) to open Control Mode **Files** → **Transfer History** (or switch to **File Browser** to pull/upload files directly). Files pushed from the desktop to a remote host land in `~/.retty/inbox/` and can be listed via `retty inbox --json`.

### Why didn't a pasted screenshot or file insert its path immediately?

Remote clipboard uploads run in the background to `~/.retty/cache/`. If you kept typing, switched tabs, or opened IME composition during the upload, `PasteUploadCore` blocks late insertion to prevent cross-tab corruption and places a one-click deferred-insert pill on the tab bar instead.

### How do I collect logs and report an issue?

1. The floating top-center error strip offers one-click **Copy** and **Logs** actions;
2. Open **Settings → Logs** to review active errors and recent redacted logs, then click **Copy diagnostic report** (automatically scrubs tokens, passwords, `Authorization`, `Cookie`, and URL credentials);
3. For deeper traces, enable file logging in **Settings → Logs** (`<config_dir>/logs/retty.log`) or launch with `retty --debug` / `RETTY_LOG=debug`;
4. Cache & isolated config: `~/.retty/cache/` (8 GiB cap, pruned after 24h) can be cleared safely; desktop config lives in `~/.config/retty` (macOS/Linux) or `%LOCALAPPDATA%\Retty` (Windows) and can be isolated with `RETTY_CONFIG_DIR`. Include `retty --version`, OS details, and the redacted report in [GitHub Issues](https://github.com/isitlive/retty/issues).
