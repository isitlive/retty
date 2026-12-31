# Install, Update & Quick Start

## Platform Matrix

| Platform | Architectures | Recommended install | Capabilities |
| --- | --- | --- | --- |
| **macOS** | Apple Silicon (`arm64`) / Intel (`x86_64`) | Homebrew Cask / one-line script / DMG | Full suite (local & remote daemons, BSP splits, file transfers, forwarding/sharing/eBPF management, Mesh) |
| **Linux** | `x86_64` / `arm64` | `.deb` package / `.tar.gz` archive | Full suite (`.deb` bundles `retty`, `retty-daemon`, and `retty-net-helper`) |
| **Windows** | `x86_64` | Per-user `.msi` / portable `.zip` | Native ConPTY (PowerShell / `cmd.exe`) + system OpenSSH; hosted daemon, file transfers, and reverse sharing are Unix desktop only |

---

## macOS (Recommended: Homebrew Cask)

### Option 1: Homebrew Cask (Recommended)

Installs `Retty.app` and the `retty` CLI in one step with SHA-256 verification and clean upgrades:

```bash
# Install
brew install --cask isitlive/tap/retty

# Upgrade later
brew upgrade --cask retty

# Uninstall (never deletes ~/.config/retty or running daemons)
brew uninstall --cask retty
```

### Option 2: One-Line Terminal Installer (No Homebrew Required)

Source: [scripts/install-macos.sh](https://github.com/isitlive/retty/blob/main/scripts/install-macos.sh)

```bash
curl -fsSL https://isitlive.github.io/retty/install-macos.sh | bash
```

The script:
1. Detects `arm64` / `x86_64` and resolves the latest GitHub Release;
2. Downloads `Retty-<version>-macos-<arch>.tar.gz` and its `.sha256` checksum;
3. Verifies integrity with `shasum -a 256` (aborting on mismatch);
4. Atomically installs `/Applications/Retty.app` (falling back to `~/Applications/Retty.app`) and clears browser quarantine;
5. Symlinks `Retty.app/Contents/MacOS/retty` to `/usr/local/bin/retty` (falling back to `~/.local/bin/retty`).

### Useful options

```bash
# Preview version, URLs, and target paths without writing anything
curl -fsSL https://isitlive.github.io/retty/install-macos.sh | bash -s -- --dry-run

# Pin a specific stable tag
curl -fsSL https://isitlive.github.io/retty/install-macos.sh | bash -s -- --version v2.8.0

# Remove Retty.app and CLI symlink (never touches settings or running daemons)
curl -fsSL https://isitlive.github.io/retty/install-macos.sh | bash -s -- --uninstall
```

### Manual DMG install

Download the matching `.dmg` and `.sha256` from [GitHub Releases](https://github.com/isitlive/retty/releases/latest), verify the checksum, copy `Retty.app` to `/Applications`, and clear quarantine if prompted:

```bash
shasum -a 256 -c Retty-*-arm64.dmg.sha256
xattr -dr com.apple.quarantine /Applications/Retty.app
```

---

## Linux (DEB & Portable Archive)

Download from [GitHub Releases](https://github.com/isitlive/retty/releases/latest) (the `.deb` includes `/usr/bin/retty`, `/usr/bin/retty-daemon`, `/usr/bin/retty-net-helper`, and desktop integration):

```bash
# Debian / Ubuntu
sha256sum -c retty_2.8.0_amd64.deb.sha256
sudo apt install ./retty_2.8.0_amd64.deb

# Generic Linux tarball
sha256sum -c retty-linux-x86_64.tar.gz.sha256
tar -xzf retty-linux-x86_64.tar.gz
```

---

## Windows (MSI & Portable ZIP)

Download `Retty-<version>-windows-x86_64.msi` (per-user installer with clean upgrade/uninstall) or `Retty-<version>-windows-x86_64.zip` from [GitHub Releases](https://github.com/isitlive/retty/releases/latest):

```powershell
Get-FileHash .\Retty-2.8.0-windows-x86_64.msi -Algorithm SHA256
```

::: info Built-in updater & debug launch
Retty checks GitHub Releases in the background by default (configurable under **Settings → Appearance → More preferences**) and verifies SHA-256 digests and versions before applying updates. Useful CLI flags:
```bash
retty --check-update     # check GitHub Releases for updates
retty --update           # download, verify, and apply updates
retty --debug            # enable redacted disk logs (logs/retty.log), equivalent to RETTY_LOG=debug
```
:::

---

## First 5 Minutes

1. **Start straight in Work Mode**: launch opens a full-width local terminal immediately.
2. **Connect a remote server**: press `⌘ Shift O` (`Ctrl Shift O` on Linux/Windows) or open Control Mode Overview with `⌘ K` (`Ctrl Shift K`) → **+ Connect machine**, or batch-import aliases from `~/.ssh/config` (including `Include`) under **Settings → Servers**.
3. **Auto-deploy & inspect components**: on first Linux SSH connect, Retty verifies and deploys its embedded static musl `retty-daemon`. Select a remote machine card in Overview to view live latency, port forwards, network sharing, and remote component status in the right-side inspector.
4. **Split panes freely**: press `⌘ D` / `⌘ Shift D` (`Ctrl Shift D` / `Ctrl Alt D`) to split right or down, or open the top-bar Split Composer to apply one of 6 layout presets.
5. **Transfer files & use CLI commands**: press `⌘ Shift I` (`Ctrl Shift I`) to browse remote directories and send/receive files, or run `retty send ./report.pdf` and `retty context --json` right inside any managed terminal.

---

## Essential Shortcuts

All shortcuts can be customized with conflict detection under **Settings → Shortcuts**:

| Action | macOS | Linux / Windows |
| --- | --- | --- |
| Open Overview (Control Mode) | `⌘ K` | `Ctrl Shift K` |
| Connect / pick machine | `⌘ Shift O` | `Ctrl Shift O` |
| Toggle machine inspector | `⌘ Shift B` | `Ctrl Alt B` |
| Open Settings | `⌘ ,` | `Ctrl ,` |
| New workspace | `⌘ N` | `Ctrl Shift N` |
| New / close terminal | `⌘ T` / `⌘ W` | `Ctrl Shift T` / `Ctrl Shift W` |
| Previous / next tab | `⌘ [` / `⌘ ]` | `Ctrl Shift [` / `Ctrl Shift ]` |
| Split right / split down | `⌘ D` / `⌘ Shift D` | `Ctrl Shift D` / `Ctrl Alt D` |
| Focus pane / resize divider | `⌘ Shift Arrows` / `⌘ Shift ⌥ Arrows` | `Ctrl Shift Arrows` / `Ctrl Shift Alt Arrows` |
| Clear terminal history | `⌘ Shift K` | `Ctrl Alt K` |
| Find / next / previous | `⌘ F` / `⌘ G` / `⌘ Shift G` | `Ctrl Shift F` / `Ctrl Shift G` / `Ctrl Alt G` |
| Command block navigation (OSC 133) | `⌘ ↑` / `⌘ ↓` | `Ctrl Alt ↑` / `Ctrl Alt ↓` |
| Copy command / output (OSC 133) | `⇧ ⌥ ⌘ C` / `⇧ ⌥ ⌘ O` | `Ctrl Shift Alt C` / `Ctrl Shift Alt O` |
| Jump to next attention terminal | `⌘ Shift U` | `Ctrl Shift U` |
| Open File Transfers (Unix) | `⌘ Shift I` | `Ctrl Shift I` |
| Paste text, screenshot, or files | `⌘ V` | `Ctrl Shift V` |
| Zoom in / out / reset | `⌘ =` / `⌘ -` / `⌘ 0` | `Ctrl Shift =` / `Ctrl Shift -` / `Ctrl Shift 0` |
