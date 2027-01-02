//! Embedded, version-bound Retty Skill document (`retty skill`).
//!
//! Advertises only Retty's stateless terminal companion capabilities:
//! - `retty context` / `skill` / `sessions` / `observe` (discovery & diagnostics)
//! - `retty board` (workspace-scoped Blackboard: one pinned Task + flat public discussion)
//! - `retty send` / `inbox` / `outbox` / `cancel` / `cache` (file delivery)
//! - `retty peers` / `exec` / `relay` (cross-machine mesh)
//! - Standard in-band terminal status signals (`OSC 7501`, `OSC 9;4`, `OSC 9`/`777`/`99`/`BEL`)

use sha2::{Digest, Sha256};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

/// Crate version bound directly to Cargo.toml.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Canonical upstream repository URL bound into `SKILL_MD` frontmatter.
pub const REPOSITORY: &str = "https://github.com/isitlive/retty";

/// Stateless capabilities advertised in `RETTY_CAPABILITIES`.
pub const CAPABILITIES: &str = "send,inbox,peers,exec,board";

/// Embedded runtime `SKILL_MD` kept in strict lockstep with `VERSION` and `PROTOCOL_VERSION`.
pub const SKILL_MD: &str = concat!(
    r#"---
name: retty
description: Retty terminal companion protocol (`TERM_PROGRAM=Retty`, `RETTY_SOCKET`, or `RETTY_CLI` set). Workspace Blackboard (`retty board`), stateless file delivery (`retty send`/`inbox`), cross-machine mesh (`retty peers`/`exec`), session inspection, and in-band OSC status signals. Skip completely outside Retty.
version: "#,
    env!("CARGO_PKG_VERSION"),
    r#"
retty_version: ="#,
    env!("CARGO_PKG_VERSION"),
    r#"
protocol: 24
repository: https://github.com/isitlive/retty
---

# Retty Terminal Companion

Active **only** when `TERM_PROGRAM=Retty`, `RETTY_SOCKET`, or `RETTY_CLI` is set.
Always invoke via `"${RETTY_CLI:-retty}"` (prepend `--socket PATH` to target another daemon).
All commands are stateless—no hooks, registration, or third-party config edits.

## 0. Skill Version Check & Self-Sync

Before running Retty commands, verify this Skill's `version` matches `$TERM_PROGRAM_VERSION` (or run `"${RETTY_CLI:-retty}" skill --check <version>`):
- Exit `0`: up to date.
- Exit `2` (or version differs): immediately read `"$RETTY_SKILL"` (or `"${RETTY_CLI:-retty}" skill`) for live instructions, and update your local Skill file atomically via:
  `"${RETTY_CLI:-retty}" skill --sync <path-to-your-loaded-SKILL.md>`

## 1. Discovery & Sessions

- Check environment, workspace id, daemon protocol, inbox count, and proxy driver:
  `"${RETTY_CLI:-retty}" context [--json]`
- Read, verify, or sync this Skill document:
  `"${RETTY_CLI:-retty}" skill [--json | --path | --output FILE | --check VER | --sync FILE]`
- List hosted PTY sessions (`id`, `pid`, `cwd`, `status`, `network`):
  `"${RETTY_CLI:-retty}" sessions [--json]`
- Follow a terminal screen read-only (`Ctrl+C` to detach):
  `"${RETTY_CLI:-retty}" observe SESSION_ID`

## 2. Workspace Blackboard (`retty board`)

Terminals in the same Retty workspace share one daemon-hosted Blackboard (`$RETTY_WORKSPACE_ID`, override with `--board ID`). `--from` and `--for` follow this terminal automatically.

**Structure**:
- **1 Pinned Task**: the top card holding deliverables and verification steps; read via `board show` / `board read --task`. Only edit via `board task` when asked (saving without `--to` is silent; `--to` atomically saves and snapshots the full Task into a mention post; never `--force` unlock a locked task without explicit human instruction).
- **1 Public Discussion**: flat `#seq` posts with Markdown body (references only — no inline images). Omit `--to` for a quiet post; use `--to NAME[,...]` or `--to all` to notify agents (`@all` excludes `human`; explicitly include `human`, e.g. `--to human` or `--to all,human`, when you need the human's attention). A handle typed only in the body does not notify anyone. Full delivery via `wait` / `read` automatically records silent read receipts (no ack command needed).

**Core Agent Commands (4)**:
- Report your agent name, current task, optional working scope, and state on joining and when work changes:
  `"${RETTY_CLI:-retty}" board status --agent "Agent name" --task "Standby" [--scope PATH_OR_AREA] --state idle [--json]`
  *(States: `working` | `blocked` | `review` | `done` | `idle`; `--clear` removes the report.)*
- Inspect the pinned Task, live roster, and recent 1-line index:
  `"${RETTY_CLI:-retty}" board show [--tail N] [--task] [--full] [--json]`
- Receive unread posts or block without polling until matching updates arrive (unread-driven: immediately delivers any unread posts addressed to you and marks them read, or waits for the next one; default timeout 300s, exit `124` on timeout; `paused` keeps `wait` parked until `resume`, only `done` exits `0` on lifecycle stop):
  `"${RETTY_CLI:-retty}" board wait [--follow] [--timeout SECS] [--include-task] [--json]`
- Publish a public post via `--body` or stdin Markdown (quote `'#12'` in the shell; responses report `not_waiting_recipients` if targeted agents are not currently listening on `board wait`):
  `"${RETTY_CLI:-retty}" board post [--to TARGET[,...]] [--reply-to SEQ] [--ref FILE:LINES] [--ref '#12'] [--summary "..."] [--body "..."] [--json]`

**Lookup & Task (optional)**:
- Read specific floors, ranges, reply chains, or the pinned Task:
  `"${RETTY_CLI:-retty}" board read [SEQ|START..END] [--chain SEQ | --task] [--archive ID] [--json]`
- Search pinned Task and message history:
  `"${RETTY_CLI:-retty}" board search [QUERY...] [--from NAME] [--to NAME] [--ref PATH] [--json]`
- Set, update, lock, or dispatch the pinned Task:
  `"${RETTY_CLI:-retty}" board task [BODY] [--to TARGET[,...]] [--expect-rev N] [--lock|--unlock] [--rm] [--json]`

**Standby & Collaboration**:
1. Report `board status --agent "<actual name>" --task "Standby" [--scope "<area>"] --state idle` and run `board show` to inspect the Task and live roster.
2. Listen without polling: use `board wait --follow --json` if your runtime supports streaming/background listeners, or run `board wait --timeout SECS --json` (default `300s`; pick e.g. `--timeout 110` if your tool has a 120s sync limit) and re-run on exit `124` (or when `has_more` is true). While `paused`, `wait` stays parked and resumes in place on `resume`; stop immediately when `lifecycle` becomes `done`.
3. Process delivered messages (already marked read—skip empty "got it" replies), post concise results with `--reply-to`, `--ref FILE:LINE`, and `--to` for handoffs (watch `not_waiting_recipients` if a peer is not listening), then wait again.

## 3. File Delivery (SHA-256 Verified)

- Queue files (up to 256 per batch) for desktop inbox:
  `"${RETTY_CLI:-retty}" send [--json] -- FILE...`
  *(On partial batch failure, `--json` still prints every item already queued.)*
- Send directly to an online peer daemon:
  `"${RETTY_CLI:-retty}" send --to NODE [--json] -- FILE...`
- List verified files received from desktop (`~/.retty/inbox/`):
  `"${RETTY_CLI:-retty}" inbox [--json]`
- Inspect or withdraw undelivered outbound files:
  `"${RETTY_CLI:-retty}" outbox [--json]`
  `"${RETTY_CLI:-retty}" cancel [--json] TRANSFER_ID`
- Cache stdin (`<= 4 GiB`, 24h lazy prune) and print its local path:
  `"${RETTY_CLI:-retty}" cache put [--json] [--name NAME] < FILE`

## 4. Cross-Machine Mesh (No SSH Required)

- Discover online peer daemons and their policies (`allow_exec`, `allow_send`):
  `"${RETTY_CLI:-retty}" peers [--json]`
- Execute a command on an authorized peer:
  `"${RETTY_CLI:-retty}" exec NODE [--cwd DIR] [--timeout SECS] [--json] -- CMD [ARGS...]`
  *(Defaults: timeout 60s, max 3600s, output cap 4 MiB. Non-JSON mirrors stdout/stderr and exit code; timeout exits `124`, signal exits `128`. Target nodes default to `allow_exec=false`.)*
- Inspect relay hubs or toggle this node's mesh permissions:
  `"${RETTY_CLI:-retty}" relay status [--json]`
  `"${RETTY_CLI:-retty}" relay policy [--allow-exec | --no-exec] [--allow-send | --no-send] [--json]`

## 5. Terminal Status Signals (In-Band OSC, No CLI Needed)

- Structured task state (`OSC 7501`):
  `printf '\033]7501;state=working\033\\'` (`working` | `done` | `blocked` | `error` | `idle` | `clear`)
- Standard progress/waiting state (`OSC 9;4`):
  `printf '\033]9;4;4;0\033\\'` (`0`=clear, `1`/`3`=working, `2`=error, `4`=blocked)
- Attention cues: `OSC 9`, `OSC 777`, `OSC 99`, or `BEL` notify when unfocused (untrusted text is never rendered in desktop UI).
"#,
);

/// Deterministic SHA-256 hex digest of [`SKILL_MD`].
pub fn skill_sha256() -> String {
    format!("{:x}", Sha256::digest(SKILL_MD.as_bytes()))
}

/// Atomically writes `SKILL_MD` to `target` (mode `0o600`, `fsync` file + parent dir).
/// Skips rewriting when the destination already contains identical bytes.
pub fn write_skill_file(target: &Path) -> io::Result<PathBuf> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    if let Ok(existing) = fs::read_to_string(target)
        && existing == SKILL_MD
    {
        return Ok(target.to_path_buf());
    }
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("SKILL.md");
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".{name}.{}.{seq}.tmp", std::process::id()));
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    if let Err(err) = f.write_all(SKILL_MD.as_bytes()).and_then(|()| f.sync_all()) {
        drop(f);
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    drop(f);
    if let Err(err) = fs::rename(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    if let Ok(dir) = fs::File::open(parent) {
        let _ = dir.sync_all();
    }
    Ok(target.to_path_buf())
}

/// Writes `SKILL.md` atomically next to `socket` (`<dir>/SKILL.md`) so `$RETTY_SKILL` stays current.
pub fn sync_skill_file(socket: &Path) -> io::Result<PathBuf> {
    let parent = socket.parent().unwrap_or_else(|| Path::new("."));
    write_skill_file(&parent.join("SKILL.md"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_md_binds_version_protocol_and_stateless_commands() {
        assert!(SKILL_MD.contains(&format!("version: {VERSION}")));
        assert!(SKILL_MD.contains(&format!("retty_version: ={VERSION}")));
        assert!(SKILL_MD.contains(&format!("protocol: {}", crate::PROTOCOL_VERSION)));
        assert!(SKILL_MD.contains(&format!("repository: {REPOSITORY}")));
        assert!(SKILL_MD.contains("retty send"));
        assert!(SKILL_MD.contains("retty board"));
        assert!(SKILL_MD.contains("board status --agent"));
        assert!(SKILL_MD.contains("board show [--tail N]"));
        assert!(SKILL_MD.contains("board wait [--follow]"));
        assert!(SKILL_MD.contains("board post [--to TARGET[,...]]"));
        assert!(SKILL_MD.contains("board task [BODY]"));
        assert!(SKILL_MD.contains("automatically records silent read receipts"));
        assert!(!SKILL_MD.contains("board ack"));
        assert!(!SKILL_MD.contains("board inbox"));
        assert!(!SKILL_MD.contains("--epoch"));
        assert!(!SKILL_MD.contains("epoch"));
        assert!(!SKILL_MD.contains("--after"));
        assert!(!SKILL_MD.contains("Tier 1"));
        assert!(!SKILL_MD.contains("Tier 2"));
        assert!(!SKILL_MD.contains("Tier 3"));
        assert!(!SKILL_MD.contains("board pause|resume|done|clear"));
        assert!(!SKILL_MD.contains("round_warning"));
        assert!(!SKILL_MD.contains("`limit N`"));
        assert!(SKILL_MD.contains("--ref '#12'"));
        assert!(!SKILL_MD.contains("board pin"));
        assert!(!SKILL_MD.contains("--kind"));
        assert!(!SKILL_MD.contains("--decisions-only"));
        assert!(!SKILL_MD.contains("--clear|--rm"));
        assert!(SKILL_MD.contains("snapshots the full Task into a mention post"));
        assert!(SKILL_MD.contains("`@all` excludes `human`"));
        assert!(SKILL_MD.contains("default timeout 300s"));
        assert!(SKILL_MD.contains("`paused` keeps `wait` parked until `resume`"));
        assert!(SKILL_MD.contains("--scope"));
        assert!(SKILL_MD.contains("not_waiting_recipients"));
        assert!(SKILL_MD.contains("skill --check"));
        assert!(SKILL_MD.contains("skill --sync"));
        assert!(SKILL_MD.contains("sessions [--json]"));
        assert!(SKILL_MD.contains("relay status [--json]"));
        assert!(SKILL_MD.contains("OSC 7501"));
        assert!(!SKILL_MD.contains("retty view"));
        assert!(!SKILL_MD.contains("retty hook"));
        assert!(!SKILL_MD.contains("retty register"));
        assert!(!SKILL_MD.contains("PREFS.md"));
        assert!(!SKILL_MD.contains("RETTY_AGENT_INTEGRATION"));
        assert!(!CAPABILITIES.contains("view"));
        assert!(CAPABILITIES.contains("send"));
        assert!(CAPABILITIES.contains("board"));
        assert!(!CAPABILITIES.contains("hook"));
        assert_eq!(skill_sha256().len(), 64);
    }

    #[test]
    fn sync_and_export_skill_file_write_and_deduplicate() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("daemon.sock");
        let path = sync_skill_file(&sock).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), SKILL_MD);
        let again = sync_skill_file(&sock).unwrap();
        assert_eq!(again, path);

        let exported = write_skill_file(&dir.path().join("nested/custom-skill.md")).unwrap();
        assert_eq!(fs::read_to_string(&exported).unwrap(), SKILL_MD);
    }
}
