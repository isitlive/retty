//! Embedded, version-bound Retty Skill document (`retty skill`).
//!
//! Advertises only Retty's stateless terminal companion capabilities:
//! - `retty context` / `skill` / `sessions` / `observe` (discovery & diagnostics)
//! - `retty board` (workspace-scoped Blackboard for multi-agent handoff & cross-verification)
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
protocol: 22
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

Terminals in the same Retty workspace share one daemon-hosted Blackboard (`$RETTY_WORKSPACE_ID`, override with `--board ID`). Every Retty terminal automatically receives a unique short `@handle` (e.g. `otter`, `mochi`, visible in `retty context` and `retty board show`'s `members:` roster); `--from` and `--for` default automatically to the current terminal's live handle (`$RETTY_HANDLE`).

**Structure**:
- **2 reserved anchors** always shown at top: `goal` (what done looks like) and `rules` (verification commands, guardrails, handoff/review conventions).
- **Up to 8 named pins** (`retty board pin <key>`): free Markdown cards (recommended names: `tasks`, `decisions`, `repro`, `hypotheses`). Prefer updating existing pins with `--expect-rev N` over creating duplicates. Never `--force` unlock a locked pin without explicit human instruction.
- **Chronological message stream**: strictly ordered `#seq` entries with structured envelope + Markdown body and optional `--reply-to SEQ` causal reference.

**6 Composable Commands**:
- Overview (anchors + pins + recent 1-line index; low token cost):
  `"${RETTY_CLI:-retty}" board show [--archive ID] [--tail N] [--pin KEY] [--full] [--json]`
- Search entire board (pins + all messages; returns compact hits):
  `"${RETTY_CLI:-retty}" board search [QUERY...] [--from NAME] [--to NAME] [--kind KIND] [--ref PATH] [--in all|pins|messages] [--archive ID] [--json]`
- Crawl / read specific floors, ranges, pagination, or causal reply chains:
  `"${RETTY_CLI:-retty}" board read [SEQ|START..END] [--before SEQ | --after SEQ | --chain SEQ | --pin KEY] [--archive ID] [--limit N] [--index] [--json]`
- Set or update an anchor or named pin (Markdown via stdin, `--file`, or arg):
  `"${RETTY_CLI:-retty}" board pin KEY [BODY] [--from NAME] [--expect-rev N] [--lock|--unlock] [--clear] [--rm] [--json]`
- Post a handoff, review, question, note, or decision (Markdown via stdin or `--body`; `--from` defaults to this terminal's handle):
  `"${RETTY_CLI:-retty}" board post --to TARGET[,...] --kind handoff|review|question|note|decision [--from ME] [--reply-to SEQ] [--ref FILE:LINES]... [--summary "..."] [--json]`
- Block without polling until matching messages, `goal`/`rules` edits, or pause/done arrive (default timeout 60s; `0` = immediate check; `--for` defaults to this terminal's handle):
  `"${RETTY_CLI:-retty}" board wait [--for ME] [--after SEQ] [--timeout SECS] [--include-pins] [--json]`
- Lifecycle, archive & export:
  `"${RETTY_CLI:-retty}" board pause|resume|done|clear [--keep-locked] [--reason "..."]` · `delete SEQ` · `archive [--label NAME] [--keep-locked] [--list|--delete ID]` · `export [--archive ID] [--decisions-only] [--format md|json] [-o FILE]` · `limit N` · `tail [-f]`

**Collaboration Discipline**:
1. **Progressive disclosure**: run `show` first, `search` to locate history, and `read` only the floors or `--chain` you actually need.
2. **Evidence, not bulk diffs**: keep bodies concise; pass `--ref FILE:LINE` and cite exact verification commands/results rather than pasting raw diffs.
3. **No empty chatter**: never post pure acknowledgments ("got it", "starting now"). Act first, then post concrete output or verdict.
4. **Reliable wait loop**: always track `latest_seq` and pass `--after <latest_seq>` on the next `wait` so messages arriving while busy are delivered immediately. If your harness supports background commands with completion wakeups, prefer backgrounding `retty board wait --timeout 600`; otherwise run foreground `--timeout 60` and re-wait with the same `--after` on exit `124` (normal timeout). Stop immediately when `lifecycle` becomes `paused`/`done`, and escalate `--to human` when `round_warning` fires.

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
