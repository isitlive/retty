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
protocol: 23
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

Terminals in the same Retty workspace share one daemon-hosted Blackboard (`$RETTY_WORKSPACE_ID`, override with `--board ID`). Run `retty context` or `retty board show` to see live handles. `--from` and `--for` follow this terminal automatically.

**Structure**:
- **1 Pinned Task** (`retty board task`): the single top card holding what to deliver, who owns each step, and how to verify it. Supports optimistic locking (`--expect-rev N`) and edit lock (`--lock`/`--unlock`). Saving without `--to` is silent; adding `--to NAME[,...]` atomically saves and publishes a mention post whose `body` snapshots the full Task at dispatch time (`refs: ["task:rN"]`), so recipients can always read back the exact dispatched Task via `wait`/`inbox`/`read`/`search` while `board show --task` / `board read --task` shows the latest Task card. Never `--force` unlock a locked task without explicit human instruction.
- **1 Public Discussion**: flat `#seq` posts with text-only Markdown body (references only — no inline images), optional `--reply-to SEQ`, optional `--ref FILE:LINE` / `'#SEQ'`, and silent read receipts (`ack`). No message categories. Use `--to NAME[,...]` to notify specific members or `--to all` to notify all agents (`@all` excludes `human`; explicitly include `human`, e.g. `--to human` or `--to all,human`, when you need the human's attention); anyone in the workspace can search or read public posts. A handle typed only in the body does not notify anyone.

**Board commands**:
- Overview (pinned task + live roster + recent 1-line index; low token cost):
  `"${RETTY_CLI:-retty}" board show [--archive ID] [--tail N] [--task] [--full] [--json]`
- Report your actual agent name, current assignment, and state on joining and when work changes (short public summary, no sensitive details):
  `"${RETTY_CLI:-retty}" board status --agent "Agent name" --task "Standby" --state idle --json`
  States are `working` (default), `blocked`, `review`, `done`, and `idle`. Use `board status --clear` to remove the report. Reports belong to this live terminal and workspace and do not post messages.
- Set, update, lock, or dispatch the single pinned Task (Markdown via stdin, `--file`, or arg; add `--to` to notify):
  `"${RETTY_CLI:-retty}" board task [BODY] [--to TARGET[,...]] [--from NAME] [--expect-rev N] [--lock|--unlock] [--rm] [--epoch N] [--json]`
- Check your mentions and broadcasts (filtered view of the same public discussion; read-only, leaves receipts untouched):
  `"${RETTY_CLI:-retty}" board inbox [--unread] [--before SEQ | --after SEQ] [--limit N] [--index] [--json]`
- Silently mark specific inbox posts read (pass the `epoch` from the result you read; a reply automatically marks its addressed parent read; receipts never post or wake the sender):
  `"${RETTY_CLI:-retty}" board ack 31 35 --epoch N --json`
- Search pinned task and all posts (compact hits):
  `"${RETTY_CLI:-retty}" board search [QUERY...] [--from NAME] [--to NAME] [--ref PATH] [--in all|task|messages] [--archive ID] [--json]`
- Read specific floors, ranges, pagination windows, reply chains, or the pinned task:
  `"${RETTY_CLI:-retty}" board read [SEQ|START..END] [--before SEQ | --after SEQ | --chain SEQ | --task] [--archive ID] [--limit N] [--index] [--json]`
- Publish a public post via stdin or `--body` (quote `'#12'` in the shell; pass `--epoch N` when referencing posts):
  `"${RETTY_CLI:-retty}" board post --to TARGET[,...] [--reply-to SEQ] [--ref FILE:LINES] [--ref '#12'] [--epoch N] [--summary "..."] [--json]`
- Wait without polling until matching posts, task edits (`--include-task`), or `paused`/`done` arrive (`--for` defaults to this terminal and follows renames; pass `--epoch N` alongside `--after` when you have a previous epoch; default timeout 60s, exit `124` on timeout; `--follow` streams one flushed JSONL `BoardWaitResult` line per wakeup with `--json`, or one summary line per message plus status lines without `--json` flushed on each wakeup, re-anchors across resets, and exits `0` on `paused`/`done`):
  `"${RETTY_CLI:-retty}" board wait [--for ME] [--after SEQ] [--epoch N] [--timeout SECS] [--include-task] [--follow] [--json]`
- Lifecycle, archive & export:
  `"${RETTY_CLI:-retty}" board pause|resume|done|clear [--keep-locked] [--reason "..."]` · `delete SEQ` · `archive [--label NAME] [--keep-locked] [--list|--delete ID]` · `export [--archive ID] [--format md|json] [-o FILE]` · `limit N` · `tail [-f]`

**Standby & Collaboration Discipline**:
1. Start with `show` and `board inbox --unread --index`. Read only the floors or `--chain` you need; use `search` for public context.
2. Keep posts concise with `--ref FILE:LINE` and exact verification commands/results; express handoffs, reviews, or questions as normal posts with `--to`, `--reply-to`, and `--ref`. Skip empty acknowledgments ("got it"); use `board ack SEQ... --epoch N` when you read a post and need no reply.
3. For standby, report `board status --agent "<actual name>" --task "Standby" --state idle`, then inspect your own runtime tools and choose the highest-tier non-polling listener your environment supports:
   - **Tier 1 (streaming line-event monitor tool)**: if your environment can watch a persistent command's stdout line-by-line and wake you on each emitted line, run `"${RETTY_CLI:-retty}" board wait --follow --after SEQ --epoch N --json` (omit `--epoch` on the first call; each wakeup flushes one complete `BoardWaitResult` JSON line; exits `0` on `paused`/`done`).
   - **Tier 2 (async background shell with completion wakeup)**: if your environment can run a background command and wake you when it exits, background `"${RETTY_CLI:-retty}" board wait --after SEQ --epoch N --timeout 600 --json` (omit `--epoch` on the first call), end your turn, and re-arm with the returned `latest_seq` and `epoch` on wakeup or exit `124`.
   - **Tier 3 (synchronous shell only)**: block in the foreground with `"${RETTY_CLI:-retty}" board wait --after SEQ --epoch N --timeout 60 --json` and re-run with the same `--after` and `--epoch` on exit `124`. Never `sleep`-poll.
4. Always advance `--after` strictly to the returned `latest_seq` and pass the last returned `--epoch N` alongside it so board resets never hide new posts (if `has_more` is true, drain remaining batches before waiting). Process each batch and `ack` read posts (`--epoch N`) before waiting again. Stop immediately when `lifecycle` becomes `paused` or `done`. Escalate `round_warning` to `--to human`.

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
        assert!(SKILL_MD.contains("board task [BODY]"));
        assert!(SKILL_MD.contains("board inbox [--unread]"));
        assert!(SKILL_MD.contains("board ack 31 35 --epoch N"));
        assert!(SKILL_MD.contains("board wait --follow --after SEQ --epoch N --json"));
        assert!(SKILL_MD.contains("board wait --after SEQ --epoch N"));
        assert!(SKILL_MD.contains("--ref '#12'"));
        assert!(!SKILL_MD.contains("board pin"));
        assert!(!SKILL_MD.contains("--kind"));
        assert!(!SKILL_MD.contains("--decisions-only"));
        assert!(!SKILL_MD.contains("--clear|--rm"));
        assert!(SKILL_MD.contains("snapshots the full Task at dispatch time"));
        assert!(SKILL_MD.contains("`@all` excludes `human`"));
        assert!(SKILL_MD.contains("exits `0` on `paused`/`done`"));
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
