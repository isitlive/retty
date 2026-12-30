# CLI Companion & File Transfers

Retty exposes a zero-binding, stateless CLI (`retty` or `"$RETTY_CLI"`) alongside standard terminal status sequences so scripts and any CLI agent can inspect session state, transfer files, and collaborate across machines without plugins or config-file edits.

---

## Environment Discovery & Version-Bound Skill

Inside any managed terminal on macOS or Linux, Retty sets `RETTY_SOCKET` and `RETTY_CLI`, and prepends `~/.retty/remote/bin` to `PATH`:

```sh
# Inspect session context, daemon protocol version, session_id, and active network driver
retty context --json

# Print or export the version-bound SKILL.md bundled with this build
retty skill
retty skill --json
retty skill --path
retty skill --output ./SKILL.md
```

Processes outside a managed shell can invoke `~/.retty/remote/daemon <subcommand>` directly or target a daemon via `--socket PATH` / `RETTY_SOCKET`.

---

## Bidirectional File Transfers

Press `⌘ Shift I` (`Ctrl Shift I` on Linux) or switch to **Files** in Control Mode. The left rail switches between two focused views:

- **Transfer History**: unified Received and Sent cards with pause, SHA-256 verified resume, batch export, failure retry, and one-click copy of remote paths.
- **File Browser**: lists every connected managed host for read-only directory browsing, multi-directory download, multiline path pull, and drag-and-drop / multi-host upload (small files `≤ 16 MiB` prioritized, up to `4 GiB` per file).

### Sending from Remote to Desktop (`retty send` / `outbox` / `cancel`)

```sh
# Queue one or more files for the desktop inbox (offline-safe, SHA-256 verified resume)
retty send ./report.pdf
retty send --json -- "results 01.csv" ./chart.png

# Inspect queued outbound files not yet acknowledged by the desktop
retty outbox --json

# Withdraw a queued copy from the outbox
retty cancel --json <TRANSFER_ID>
```

Receiving files never steals terminal focus and never executes or parses untrusted content. Configure an optional auto-save directory under **Settings → Appearance → More preferences**.

### Desktop-to-Remote Inbox (`retty inbox`) & Clipboard Cache (`retty cache put`)

```sh
# List verified files delivered by the desktop under ~/.retty/inbox/<id>/
retty inbox --json

# Stream stdin into the temporary cache ~/.retty/cache/ (8 GiB cap, pruned after 24h)
retty cache put --json --name clipboard.png < ./clipboard.png
```

Pasting a screenshot or local file with `⌘ V` / `Ctrl Shift V` inside a remote managed terminal uploads through the isolated cache path and lets `PasteUploadCore` verify focus, session instance, and input version before inserting the path (never submitting Enter automatically).

---

## Session Observation & Cross-Machine Mesh

```sh
# List hosted terminal sessions on the current host
retty sessions --json

# Follow a terminal screen read-only (no input, no resize; Ctrl+C to leave)
retty observe <SESSION_ID>

# Discover online peers on connected relay hubs
retty peers --json

# Run a command on an authorized peer without SSH keys between servers
retty exec <NODE> --cwd /workspace --timeout 60 --json -- nvidia-smi

# Send a file directly to another online peer
retty send --to <NODE> -- ./artifact.tar.gz

# Inspect or update daemon-hosted Blind Relay and mesh permissions
retty relay status --json
retty relay policy --allow-send --no-exec --json
```

See [Port Forwarding, Sharing & Mesh](/en/guide/networking#blind-relay-topology-cross-machine-mesh) for Blind Relay setup and mesh authorization details.

---

## Program Status Signals (`OSC 7501` & Friends)

Any script or CLI agent can surface structured status badges and background alerts using standard terminal sequences:

```sh
# Mark session as waiting for user input (amber breathing question mark; jump via ⌘ Shift U / Ctrl Shift U)
printf '\033]7501;state=blocked:kind=question\007'

# Clear once done or back to normal
printf '\033]7501;state=clear\007'
```

Retty recognizes `OSC 7501`, `OSC 9;4`, `OSC 9`, `OSC 777`, `OSC 99`, and `BEL`. Desktop HUD cards display only trusted machine names, tab titles, and typed status badges—never raw untrusted terminal text.
