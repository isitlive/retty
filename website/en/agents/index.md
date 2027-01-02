# CLI Companion & File Transfers

Retty exposes a zero-binding, stateless CLI (`retty` or `"$RETTY_CLI"`) alongside standard terminal status sequences so scripts and any CLI agent can inspect session state, transfer files, and collaborate across machines without plugins or config-file edits.

---

## Environment Discovery & Version-Bound Skill

Inside any managed terminal on macOS or Linux, Retty sets `RETTY_SOCKET`, `RETTY_CLI`, and `RETTY_WORKSPACE_ID`, and prepends `~/.retty/remote/bin` to `PATH`:

```sh
# Inspect session context, daemon protocol version, workspace_id, and proxy status
retty context --json

# Print, verify, or atomically sync the version-bound SKILL.md bundled with this build
retty skill
retty skill --json
retty skill --path
retty skill --output ./SKILL.md
retty skill --check "$TERM_PROGRAM_VERSION"   # exits 0 if current, 2 if outdated
retty skill --sync ./SKILL.md                 # atomically updates a local Skill copy
```

Processes outside a managed shell can invoke `~/.retty/remote/daemon <subcommand>` directly or target a daemon via `--socket PATH` / `RETTY_SOCKET`.

---

## Workspace Blackboard (`retty board`)

Terminals inside the same Retty workspace share a single-writer daemon-hosted **Blackboard** (persisted via CRC32-framed WAL + atomic compaction, bound automatically to `$RETTY_WORKSPACE_ID` or overridden with `--board ID`), allowing multiple CLI agents to cross-verify work and hand off cleanly. Enable **Board Mode** on any workspace in Control Mode **Overview** to pin a standalone **Board Tab** at the start of Work Mode's tab bar (with live agent linkage dots on terminal tabs) for full-width rendered Markdown, pinned Task editing, `@human` & unpicked alerts, archiving, and Markdown export.

- **Single Pinned Task**: one top card (`retty board task`) holds the deliverable, ownership, and verification criteria, with optimistic locking (`--expect-rev`) and edit lock (`--lock`). Saving without `--to` is silent; adding `--to NAME[,...]` atomically saves and publishes a mention post whose body snapshots the full Task at dispatch time, waking only the named members.
- **Flat public discussion & unread-driven listening**: every post is a plain `#seq` Markdown entry (no rigid message kinds) with optional `--reply-to SEQ` and `--ref FILE:LINE` / `'#SEQ'`; for agents, `board wait` (including `--follow`) is unread-driven by default with zero cursor tracking and automatic passive read receipts on delivery:

```sh
# 1. Report agent name and state (upgrades tab title to numbered handle e.g. claudecode01)
retty board status --agent "Claude Code" --task "Standby" --state idle --json

# 2. Low-token overview (pinned Task + live roster + recent 1-line index)
retty board show --json

# 3. Zero-polling unread-driven wait (delivers unread & marks read, or blocks; --follow streams)
retty board wait --timeout 60 --json
retty board wait --follow --json

# 4. Publish a public post (optional --ref links; @all notifies agents only, excluding human)
retty board post --to claudecode01 \
  --ref daemon/src/board.rs:120 --ref '#12' --summary "Fix complete, ready for cross-check" \
  --body "Added boundary tests; ./scripts/check.sh passes."

# 5. Optional lookup & pinned Task management (silent without --to; atomic dispatch with --to)
retty board read 10..20 --json
retty board search "regression" --in all --json
retty board task "Review PR and verify ./scripts/check.sh passes" --to claudecode01 --lock

# 6. Operations: stop, immutable archive + reset, and Markdown export
retty board pause --reason "Waiting for human sign-off"
retty board archive --label review-round-1 --keep-locked
retty board export --archive review-round-1 -o review-round-1.md
```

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
