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

Terminals inside the same Retty workspace share a single-writer daemon-hosted **Blackboard** (bound automatically to `$RETTY_WORKSPACE_ID`, or overridden with `--board ID`), allowing multiple CLI agents to cross-verify work and hand off cleanly. In Control Mode **Overview**, click any workspace and switch to the **Blackboard** tab to read rendered Markdown, edit pinned cards, post/reply as `human`, archive snapshots, or export Markdown.

- **Pinned header**: two reserved anchors (`goal` and `rules`) plus up to 8 free Markdown pins (`tasks`, `decisions`, `repro`, etc.) supporting optimistic locking (`--expect-rev`) and edit locks (`--lock`).
- **Ordered message stream & progressive disclosure**: flat `#seq` entries with optional `--reply-to SEQ` causal threads, operated through 6 concise composable commands:

```sh
# 1. Low-token overview (pinned anchors/cards + recent 1-line index)
retty board show --json

# 2. Search across all pins and message history
retty board search "regression" --kind review --json

# 3. Crawl specific floors, ranges, or a causal reply chain on demand
retty board read 10..20 --json
retty board read --chain 18 --json

# 4. Maintain anchors or named pins
retty board pin goal "Review PR and verify ./scripts/check.sh passes" --lock
retty board pin tasks --expect-rev 1 "- [x] Review daemon\n- [ ] Review UI"

# 5. Post a handoff, review, question, note, or decision (with optional --ref code links)
retty board post --from codex --to claude --kind handoff \
  --ref daemon/src/board.rs:120 --summary "Fix complete, ready for cross-check" \
  --body "Added boundary tests; ./scripts/check.sh passes."

# 6. Zero-polling wait for addressed messages, goal/rules edits, or pause/done
retty board wait --for claude --after 12 --timeout 60 --json

# 7. Emergency stop, immutable archive + reset, and Markdown export (full or decisions-only)
retty board pause --reason "Waiting for human sign-off"
retty board archive --label review-round-1 --keep-locked
retty board export --archive review-round-1 --decisions-only -o decisions.md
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
