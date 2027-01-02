# Install, Update & Quick Start

## Platform Matrix

| Platform | Architectures | Recommended install | Capabilities |
| --- | --- | --- | --- |
| **macOS** | Apple Silicon (`arm64`) / Intel (`x86_64`) | Homebrew Cask / one-line script / DMG | Full suite (local & remote daemons, BSP splits, file transfers, forwarding/network sharing, Mesh) |
| **Linux** | `x86_64` / `arm64` | `.deb` package / `.tar.gz` archive | Full suite (`.deb` bundles `retty` and `retty-daemon`) |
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

The script downloads `Retty-<version>-<arch>.dmg` and its `.dmg.sha256` checksum file from the latest stable release. It selects `arm64` for Apple silicon or `x86_64` for Intel. If the SHA-256 check fails, it stops before mounting the disk image.

After verification, the script installs `Retty.app` in `/Applications`, clears the quarantine attribute and creates a `retty` symlink in `/usr/local/bin`. If either directory is read-only, it uses `~/Applications` or `~/.local/bin`, respectively.

### Useful options

```bash
# Preview version, URLs, and target paths without writing anything
curl -fsSL https://isitlive.github.io/retty/install-macos.sh | bash -s -- --dry-run

# Pin a specific stable tag
curl -fsSL https://isitlive.github.io/retty/install-macos.sh | bash -s -- --version v3.0.1

# Remove Retty.app and CLI symlink (never touches settings or running daemons)
curl -fsSL https://isitlive.github.io/retty/install-macos.sh | bash -s -- --uninstall
```

### Manual DMG install

Download the matching `.dmg` and `.dmg.sha256` files from [GitHub Releases](https://github.com/isitlive/retty/releases/latest). Save them in the same directory and run the command for your Mac from that directory.

| Mac | Verification command |
| --- | --- |
| Apple silicon | `shasum -a 256 -c Retty-3.0.1-arm64.dmg.sha256` |
| Intel | `shasum -a 256 -c Retty-3.0.1-x86_64.dmg.sha256` |

Once the check prints `OK`, open the disk image and drag `Retty.app` into Applications. This build uses an ad hoc signature and has not been notarized by Apple. If macOS prompts you about an unidentified developer, confirm the source and checksum before running the following command.

```bash
xattr -dr com.apple.quarantine /Applications/Retty.app
```

---

## Linux (DEB & Portable Archive)

Download the package and its matching `.sha256` file from [GitHub Releases](https://github.com/isitlive/retty/releases/latest). The `.deb` includes `/usr/bin/retty`, `/usr/bin/retty-daemon` and desktop integration.

The commands below are for x86-64. If `uname -m` prints `aarch64`, replace `amd64` with `arm64` in the DEB filenames or `x86_64` with `aarch64` in the portable archive filenames.

```bash
# Debian / Ubuntu
sha256sum -c retty_3.0.1_amd64.deb.sha256
sudo apt install ./retty_3.0.1_amd64.deb

# Generic Linux tarball
sha256sum -c retty-linux-x86_64.tar.gz.sha256
tar -xzf retty-linux-x86_64.tar.gz
```

---

## Windows (MSI & Portable ZIP)

Download `Retty-<version>-windows-x86_64.msi` (per-user installer) or `Retty-<version>-windows-x86_64.zip` (portable) from [GitHub Releases](https://github.com/isitlive/retty/releases/latest). Before installing, compare the SHA-256 hash from PowerShell with the value in the matching `.sha256` file.

```powershell
Get-FileHash .\Retty-3.0.1-windows-x86_64.msi -Algorithm SHA256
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
3. **Auto-deploy & machine controls**: on first Linux SSH connect, Retty verifies and deploys its embedded static musl `retty-daemon` (Protocol `24`, backwards-compatible with `20–23`). Select a remote machine card in Overview to view live latency, port forwards, and the local network sharing switch (expand **Details** for remote component diagnostics, reinstall, or removal); select a workspace card to configure settings and enable **Board Mode** (pinning a standalone Board Tab in Work Mode).
4. **Split panes & tab layout**: press `⌘ D` / `⌘ Shift D` (`Ctrl Shift D` / `Ctrl Alt D`) to split right or down, or open the Split Composer for 6 presets; switch between horizontal top tabs and a resizable vertical left sidebar card under **Settings → Appearance**.
5. **Transfer files & use CLI commands**: press `⌘ Shift I` (`Ctrl Shift I`) to browse remote directories and send/receive files, or run `retty board show`, `retty send ./report.pdf`, and `retty context --json` right inside any managed terminal.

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
