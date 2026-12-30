//! Embedded, version-bound Retty Skill document (`retty skill`).
//!
//! Advertises only Retty's stateless terminal companion capabilities:
//! - `retty context` / `skill` / `sessions` / `observe` (discovery & diagnostics)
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
pub const CAPABILITIES: &str = "send,inbox,peers,exec";

/// Embedded runtime `SKILL_MD` kept in strict lockstep with `VERSION` and `PROTOCOL_VERSION`.
pub const SKILL_MD: &str = concat!(
    r#"---
name: retty
description: Retty terminal companion protocol (`TERM_PROGRAM=Retty`, `RETTY_SOCKET`, or `RETTY_CLI` set). Stateless file delivery (`retty send`/`inbox`), cross-machine mesh (`retty peers`/`exec`), session inspection, and in-band OSC status signals. Skip completely outside Retty.
version: "#,
    env!("CARGO_PKG_VERSION"),
    r#"
retty_version: ="#,
    env!("CARGO_PKG_VERSION"),
    r#"
protocol: 21
repository: https://github.com/isitlive/retty
---

# Retty Terminal Companion

Active **only** when `TERM_PROGRAM=Retty`, `RETTY_SOCKET`, or `RETTY_CLI` is set.
Always invoke via `"${RETTY_CLI:-retty}"` (prepend `--socket PATH` to target another daemon).
All commands are stateless—no hooks, registration, or third-party config edits.

## 1. Discovery & Sessions

- Check environment, daemon protocol, inbox count, and proxy driver:
  `"${RETTY_CLI:-retty}" context [--json]`
- Read or export this Skill document:
  `"${RETTY_CLI:-retty}" skill [--json | --path | --output FILE]`
- List hosted PTY sessions (`id`, `pid`, `cwd`, `status`, `network`):
  `"${RETTY_CLI:-retty}" sessions [--json]`
- Follow a terminal screen read-only (`Ctrl+C` to detach):
  `"${RETTY_CLI:-retty}" observe SESSION_ID`

## 2. File Delivery (SHA-256 Verified)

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

## 3. Cross-Machine Mesh (No SSH Required)

- Discover online peer daemons and their policies (`allow_exec`, `allow_send`):
  `"${RETTY_CLI:-retty}" peers [--json]`
- Execute a command on an authorized peer:
  `"${RETTY_CLI:-retty}" exec NODE [--cwd DIR] [--timeout SECS] [--json] -- CMD [ARGS...]`
  *(Defaults: timeout 60s, max 3600s, output cap 4 MiB. Non-JSON mirrors stdout/stderr and exit code; timeout exits `124`, signal exits `128`. Target nodes default to `allow_exec=false`.)*
- Inspect relay hubs or toggle this node's mesh permissions:
  `"${RETTY_CLI:-retty}" relay status [--json]`
  `"${RETTY_CLI:-retty}" relay policy [--allow-exec | --no-exec] [--allow-send | --no-send] [--json]`

## 4. Terminal Status Signals (In-Band OSC, No CLI Needed)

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
    let tmp = parent.join(format!(".{name}.{}.tmp", std::process::id()));
    let mut f = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)?;
    f.write_all(SKILL_MD.as_bytes())?;
    f.sync_all()?;
    drop(f);
    fs::rename(&tmp, target)?;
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
