//! CLI subcommands for the workspace-scoped Blackboard (`retty board ...`).
use crate::Client;
use crate::board::{
    BoardControlAction, BoardControlOp, BoardExportMode, BoardLifecycle, BoardMessage,
    BoardMessageView, BoardPin, BoardPinOp, BoardPostRequest, BoardReadQuery, BoardSearchQuery,
    BoardSearchScope, BoardSnapshot, BoardWaitReason, BoardWaitRequest, DEFAULT_WAIT_TIMEOUT_SECS,
    MAX_BODY_BYTES, MAX_SUMMARY_BYTES, MessageKind, WILDCARD_RECIPIENT, check_archive_id,
    check_board_id, check_pin_key, render_board_markdown,
};
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Error, ErrorKind, IsTerminal, Read, Write};
use std::path::Path;

pub(crate) const BOARD_HELP: &str = "Workspace Blackboard (`retty board <subcommand>`):
  retty board show [--board ID] [--archive ID] [--tail N] [--pin KEY] [--full] [--json]
                                   show goal, rules, pins, and recent message index (live or archived)
  retty board search [QUERY...] [--from NAME] [--to NAME] [--kind KIND] [--ref SUBSTR]
                     [--in all|pins|messages] [--archive ID] [--limit N] [--board ID] [--json]
                                   search all pins and message history (compact hits)
  retty board read [SEQ|START..END] [--before SEQ | --after SEQ | --chain SEQ | --pin KEY]
                   [--archive ID] [--limit N] [--index] [--board ID] [--json]
                                   read specific floors, ranges, pagination windows, or reply chains
  retty board pin KEY [BODY] [--from NAME] [--file PATH] [--expect-rev N]
                  [--lock | --unlock] [--clear] [--force] [--rm] [--board ID] [--json]
                                   set or update reserved anchors (`goal`, `rules`) or custom pins
  retty board post --to NAME[,...] [--from NAME] [--kind handoff|review|question|note|decision]
                   [--reply-to SEQ] [--ref PATH]... [--summary TEXT] [--body TEXT | --file PATH]
                   [--board ID] [--json]
                                   append a message with Markdown body (stdin supported)
  retty board wait [--for NAME] [--after SEQ] [--timeout SECS] [--include-pins]
                   [--board ID] [--json]
                                   block without polling until matching updates arrive (exit 124 on timeout)
  retty board pause|resume|done|clear [--keep-locked] [--reason TEXT] [--from NAME] [--board ID] [--json]
  retty board delete SEQ [--from NAME] [--board ID] [--json]
  retty board archive [--label NAME] [--keep-locked] [--list | --delete ID] [--from NAME] [--board ID] [--json]
  retty board export [--archive ID] [--decisions-only] [--format md|json] [-o|--output FILE] [--board ID]
  retty board limit N [--from NAME] [--board ID] [--json]
  retty board tail [-f|--follow] [--tail N] [--include-pins] [--board ID]

Defaults: --board uses $RETTY_WORKSPACE_ID (fallback `default`); --from / --for default to this terminal's handle ($RETTY_HANDLE / $RETTY_AGENT_NAME).";

const WAIT_TIMEOUT_EXIT_CODE: i32 = 124;

fn invalid(msg: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidInput, msg.into())
}

fn next_str(args: &mut impl Iterator<Item = OsString>, flag: &str) -> io::Result<String> {
    args.next()
        .and_then(|v| v.into_string().ok())
        .filter(|v| !v.is_empty())
        .ok_or_else(|| invalid(format!("{flag} requires a value")))
}

/// Expands `--flag=value` into `["--flag", "value"]` (stopping at `--`) so both
/// `--key val` and `--key=val` work uniformly across all `retty board` subcommands.
fn normalize_flag_args(args: impl Iterator<Item = OsString>) -> Vec<OsString> {
    let mut out = Vec::new();
    let mut stop_opts = false;
    for arg in args {
        if !stop_opts {
            if arg == "--" {
                stop_opts = true;
                out.push(arg);
                continue;
            }
            if let Some(s) = arg.to_str()
                && s.starts_with("--")
                && let Some((flag, val)) = s.split_once('=')
                && !flag.is_empty()
            {
                out.push(OsString::from(flag));
                out.push(OsString::from(val));
                continue;
            }
        }
        out.push(arg);
    }
    out
}

fn parse_seq(raw: &str, flag: &str) -> io::Result<u64> {
    let trimmed = raw.trim().strip_prefix('#').unwrap_or(raw.trim());
    trimmed
        .parse::<u64>()
        .map_err(|_| invalid(format!("{flag} expects a message sequence number")))
}

enum PosSelector {
    Seq(u64),
    Range(u64, u64),
}

fn parse_pos_seq_or_range(raw: &str) -> io::Result<PosSelector> {
    let s = raw.trim();
    if let Some((left, right)) = s.split_once("..=").or_else(|| s.split_once("..")) {
        let start = parse_seq(left, "range start")?;
        let end = parse_seq(right, "range end")?;
        if start == 0 || end < start {
            return Err(invalid("range must satisfy 1 <= START <= END"));
        }
        return Ok(PosSelector::Range(start, end));
    }
    let seq = parse_seq(s, "SEQ")?;
    if seq == 0 {
        return Err(invalid("message sequence starts at 1"));
    }
    Ok(PosSelector::Seq(seq))
}

fn resolve_board_id(explicit: Option<String>) -> io::Result<String> {
    let id = explicit
        .or_else(|| {
            std::env::var("RETTY_WORKSPACE_ID")
                .ok()
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or_else(|| "default".to_owned());
    check_board_id(&id)?;
    Ok(id)
}

fn env_agent_name() -> Option<String> {
    std::env::var("RETTY_HANDLE")
        .ok()
        .or_else(|| std::env::var("RETTY_AGENT_NAME").ok())
        .map(|s| s.trim().trim_start_matches('@').to_owned())
        .filter(|s| !s.is_empty())
}

fn resolve_live_identity(client: &mut Client) -> Option<String> {
    if let Some(sid) = env_session_id()
        && let Ok(parsed) = uuid::Uuid::parse_str(&sid)
        && let Ok(sessions) = client.list()
        && let Some(handle) = sessions
            .into_iter()
            .find(|s| s.id == parsed)
            .and_then(|s| s.handle)
            .map(|h| h.trim().trim_start_matches('@').to_owned())
            .filter(|h| !h.is_empty())
    {
        return Some(handle);
    }
    env_agent_name()
}

fn env_session_id() -> Option<String> {
    std::env::var("RETTY_SESSION_ID")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn read_body_from_file(path: &Path) -> io::Result<String> {
    let meta = fs::metadata(path)?;
    if !meta.is_file() {
        return Err(invalid(format!("{} is not a regular file", path.display())));
    }
    if meta.len() > MAX_BODY_BYTES as u64 {
        return Err(invalid(format!(
            "{} exceeds {MAX_BODY_BYTES} byte body limit",
            path.display()
        )));
    }
    fs::read_to_string(path)
}

fn read_body_from_stdin() -> io::Result<String> {
    let mut buf = Vec::new();
    let limit = (MAX_BODY_BYTES as u64) + 1;
    io::stdin().take(limit).read_to_end(&mut buf)?;
    if buf.len() > MAX_BODY_BYTES {
        return Err(invalid(format!(
            "stdin exceeds {MAX_BODY_BYTES} byte body limit"
        )));
    }
    let text = String::from_utf8(buf).map_err(|_| invalid("stdin body must be valid UTF-8"))?;
    Ok(text.trim_end_matches('\n').to_owned())
}

fn derive_summary(body: &str) -> Option<String> {
    let first = body
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())?
        .trim_start_matches(['#', '-', '*', '>', ' '])
        .trim();
    if first.is_empty() {
        return None;
    }
    let clean: String = first
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        return None;
    }
    let max_bytes = MAX_SUMMARY_BYTES.min(140);
    if trimmed.len() <= max_bytes {
        return Some(trimmed.to_owned());
    }
    let mut end = max_bytes.saturating_sub(3);
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    Some(format!("{}...", &trimmed[..end]))
}

fn format_recipients(to: &[String]) -> String {
    if to.is_empty() {
        "-".to_owned()
    } else {
        to.join(",")
    }
}

fn print_pin_block(pin: &BoardPin, heading_prefix: &str, collapse: bool) {
    let lock_tag = if pin.locked { " · locked" } else { "" };
    println!(
        "{heading_prefix} {} (rev {} · by {}{lock_tag})",
        pin.key, pin.rev, pin.updated_by
    );
    if pin.body.trim().is_empty() {
        println!("(empty)");
        return;
    }
    if collapse {
        let lines: Vec<&str> = pin.body.lines().collect();
        if lines.len() > 10 || pin.body.len() > 800 {
            for line in lines.iter().take(8) {
                println!("{line}");
            }
            println!(
                "... ({} bytes total; run `retty board read --pin {}`)",
                pin.body.len(),
                pin.key
            );
            return;
        }
    }
    println!("{}", pin.body);
}

fn print_message_index_line(m: &BoardMessageView) {
    let reply = m
        .reply_to
        .map(|r| format!(" (re:#{r})"))
        .unwrap_or_default();
    let refs = if m.refs.is_empty() {
        String::new()
    } else {
        format!(" [refs: {}]", m.refs.join(", "))
    };
    let size = if m.body_bytes > 0 {
        format!(" ({}B)", m.body_bytes)
    } else {
        String::new()
    };
    println!(
        "- #{} [{} -> {}] {}{reply}{refs} — {}{size}",
        m.seq,
        m.from,
        format_recipients(&m.to),
        m.kind.as_str(),
        m.summary
    );
}

struct FullMessage<'a> {
    seq: u64,
    from: &'a str,
    to: &'a [String],
    kind: MessageKind,
    reply_to: Option<u64>,
    refs: &'a [String],
    summary: &'a str,
    body: &'a str,
}

fn print_message_full(msg: FullMessage<'_>) {
    let reply = msg
        .reply_to
        .map(|r| format!(" (re:#{r})"))
        .unwrap_or_default();
    println!(
        "### #{} [{} -> {}] {}{reply} — {}",
        msg.seq,
        msg.from,
        format_recipients(msg.to),
        msg.kind.as_str(),
        msg.summary
    );
    if !msg.refs.is_empty() {
        println!("refs: {}", msg.refs.join(", "));
    }
    if !msg.body.trim().is_empty() {
        println!();
        println!("{}", msg.body);
    }
    println!();
}

fn write_export_file(target: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("board-export");
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".{name}.{}.{seq}.tmp", std::process::id()));
    let mut file = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
    if let Err(err) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    drop(file);
    if let Err(err) = fs::rename(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    if let Ok(dir) = File::open(parent) {
        let _ = dir.sync_all();
    }
    Ok(())
}

fn print_snapshot(snap: &BoardSnapshot, full: bool) {
    let rounds = match snap.max_rounds {
        Some(limit) => format!("{}/{}", snap.handoff_rounds, limit),
        None => format!("{}", snap.handoff_rounds),
    };
    if let Some(archive_id) = snap.archive.as_deref() {
        println!(
            "# Board Archive: {} ({archive_id})  [{} | seq: {} | messages: {} | rounds: {}]",
            snap.board_id,
            snap.lifecycle.as_str(),
            snap.latest_seq,
            snap.total_messages,
            rounds
        );
    } else {
        println!(
            "# Board: {}  [{} | seq: {} | messages: {} | rounds: {}]",
            snap.board_id,
            snap.lifecycle.as_str(),
            snap.latest_seq,
            snap.total_messages,
            rounds
        );
    }
    if !snap.members.is_empty() {
        let formatted: Vec<String> = snap
            .members
            .iter()
            .map(|m| {
                if m.waiting {
                    format!("@{} (waiting)", m.handle)
                } else if m.online {
                    format!("@{} (online)", m.handle)
                } else {
                    format!("@{}", m.handle)
                }
            })
            .collect();
        println!("members: {}", formatted.join(", "));
    }
    if let Some(warn) = &snap.round_warning {
        println!("\n> WARNING: {warn}");
    }
    if let Some(goal) = &snap.goal {
        println!();
        print_pin_block(goal, "##", false);
    }
    if let Some(rules) = &snap.rules {
        println!();
        print_pin_block(rules, "##", false);
    }
    if !snap.pins.is_empty() {
        println!("\n## Pins");
        for pin in &snap.pins {
            println!();
            print_pin_block(pin, "###", !full);
        }
    }
    if !snap.messages.is_empty() {
        println!(
            "\n## Recent Messages ({} of {})",
            snap.messages.len(),
            snap.total_messages
        );
        for m in &snap.messages {
            if let Some(body) = &m.body {
                println!();
                print_message_full(FullMessage {
                    seq: m.seq,
                    from: &m.from,
                    to: &m.to,
                    kind: m.kind,
                    reply_to: m.reply_to,
                    refs: &m.refs,
                    summary: &m.summary,
                    body,
                });
            } else {
                print_message_index_line(m);
            }
        }
    } else if snap.total_messages == 0
        && snap.goal.is_none()
        && snap.rules.is_none()
        && snap.pins.is_empty()
    {
        println!("\n(empty board)");
    }
    if !snap.archives.is_empty() {
        println!("\nArchives: {}", snap.archives.join(", "));
    }
}

fn print_wait_messages(messages: &[BoardMessage]) {
    for m in messages {
        print_message_full(FullMessage {
            seq: m.seq,
            from: &m.from,
            to: &m.to,
            kind: m.kind,
            reply_to: m.reply_to,
            refs: &m.refs,
            summary: &m.summary,
            body: &m.body,
        });
    }
}

pub(crate) fn run_board_cli(
    args: impl Iterator<Item = OsString>,
    socket: &Path,
    ensure: impl Fn(&Path) -> io::Result<()>,
) -> io::Result<i32> {
    let mut args = normalize_flag_args(args).into_iter();
    let Some(sub) = args.next() else {
        println!("{BOARD_HELP}");
        return Ok(0);
    };
    let sub_str = sub.to_string_lossy();
    if matches!(sub_str.as_ref(), "-h" | "--help" | "help") {
        println!("{BOARD_HELP}");
        return Ok(0);
    }

    let connect = || -> io::Result<Client> {
        ensure(socket)?;
        let mut client = Client::connect(socket).map_err(|e| {
            Error::new(
                e.kind(),
                format!("cannot reach Retty daemon at {}: {e}", socket.display()),
            )
        })?;
        let info = client.hello().map_err(|e| {
            Error::new(
                e.kind(),
                format!("Retty daemon handshake at {} failed: {e}", socket.display()),
            )
        })?;
        if info.protocol < 22 {
            return Err(Error::new(
                ErrorKind::Unsupported,
                format!(
                    "Retty daemon at {} runs protocol {} (Workspace Blackboard requires protocol 22+); restart daemon with `retty-daemon --ensure --restart {}`",
                    socket.display(),
                    info.protocol,
                    socket.display()
                ),
            ));
        }
        Ok(client)
    };

    match sub_str.as_ref() {
        "show" => {
            let mut board: Option<String> = None;
            let mut archive: Option<String> = None;
            let mut tail: Option<usize> = None;
            let mut pin: Option<String> = None;
            let mut full = false;
            let mut json = false;
            while let Some(arg) = args.next() {
                let s = arg.to_string_lossy();
                match s.as_ref() {
                    "-h" | "--help" => {
                        println!(
                            "usage: retty board show [--board ID] [--archive ID] [--tail N] [--pin KEY] [--full] [--json]"
                        );
                        return Ok(0);
                    }
                    "--board" => board = Some(next_str(&mut args, "--board")?),
                    "--archive" => {
                        let id = next_str(&mut args, "--archive")?;
                        check_archive_id(&id)?;
                        archive = Some(id);
                    }
                    "--tail" => {
                        let raw = next_str(&mut args, "--tail")?;
                        tail = Some(
                            raw.parse::<usize>()
                                .map_err(|_| invalid("--tail requires a non-negative integer"))?,
                        );
                    }
                    "--pin" => {
                        let key = next_str(&mut args, "--pin")?.to_ascii_lowercase();
                        check_pin_key(&key)?;
                        pin = Some(key);
                    }
                    "--full" => full = true,
                    "--json" => json = true,
                    _ => return Err(invalid(format!("unknown option for `board show`: {s}"))),
                }
            }
            let board_id = resolve_board_id(board)?;
            let snap = connect()?.board_show_archive(board_id, tail, pin, full, archive)?;
            if json {
                println!("{}", serde_json::to_string(&snap)?);
            } else {
                print_snapshot(&snap, full);
            }
            Ok(0)
        }
        "read" => {
            let mut board: Option<String> = None;
            let mut query = BoardReadQuery::default();
            let mut json = false;
            while let Some(arg) = args.next() {
                let s = arg.to_string_lossy();
                match s.as_ref() {
                    "-h" | "--help" => {
                        println!(
                            "usage: retty board read [SEQ|START..END] [--before SEQ | --after SEQ | --chain SEQ | --pin KEY] [--archive ID] [--limit N] [--index] [--board ID] [--json]"
                        );
                        return Ok(0);
                    }
                    "--board" => board = Some(next_str(&mut args, "--board")?),
                    "--before" => {
                        query.before =
                            Some(parse_seq(&next_str(&mut args, "--before")?, "--before")?)
                    }
                    "--after" => {
                        query.after = Some(parse_seq(&next_str(&mut args, "--after")?, "--after")?)
                    }
                    "--chain" => {
                        query.chain = Some(parse_seq(&next_str(&mut args, "--chain")?, "--chain")?)
                    }
                    "--pin" => {
                        let key = next_str(&mut args, "--pin")?.to_ascii_lowercase();
                        check_pin_key(&key)?;
                        query.pin = Some(key);
                    }
                    "--archive" => {
                        let id = next_str(&mut args, "--archive")?;
                        check_archive_id(&id)?;
                        query.archive = Some(id);
                    }
                    "--limit" => {
                        let raw = next_str(&mut args, "--limit")?;
                        query.limit = Some(
                            raw.parse::<usize>()
                                .map_err(|_| invalid("--limit requires a positive integer"))?,
                        );
                    }
                    "--index" => query.index_only = true,
                    "--json" => json = true,
                    _ if s.starts_with('-') => {
                        return Err(invalid(format!("unknown option for `board read`: {s}")));
                    }
                    _ => {
                        if query.seq.is_some() || query.range.is_some() {
                            return Err(invalid("expected at most one SEQ or START..END selector"));
                        }
                        match parse_pos_seq_or_range(&s)? {
                            PosSelector::Seq(seq) => query.seq = Some(seq),
                            PosSelector::Range(a, b) => query.range = Some((a, b)),
                        }
                    }
                }
            }
            let board_id = resolve_board_id(board)?;
            let res = connect()?.board_read(board_id, query.clone())?;
            if json {
                println!("{}", serde_json::to_string(&res)?);
            } else if let Some(pin) = &res.pin {
                print_pin_block(pin, "##", false);
            } else if res.messages.is_empty() {
                println!("(no matching messages; latest_seq: {})", res.latest_seq);
            } else {
                for m in &res.messages {
                    if let Some(body) = &m.body {
                        print_message_full(FullMessage {
                            seq: m.seq,
                            from: &m.from,
                            to: &m.to,
                            kind: m.kind,
                            reply_to: m.reply_to,
                            refs: &m.refs,
                            summary: &m.summary,
                            body,
                        });
                    } else {
                        print_message_index_line(m);
                    }
                }
                if res.has_more {
                    if query.before.is_some()
                        && let Some(first) = res.messages.first()
                    {
                        println!(
                            "... more older messages; run: retty board read --before {} --index",
                            first.seq
                        );
                    } else if let Some(last) = res.messages.last() {
                        println!(
                            "... more messages available; run: retty board read --after {} --index",
                            last.seq
                        );
                    }
                }
            }
            Ok(0)
        }
        "search" => {
            let mut board: Option<String> = None;
            let mut query = BoardSearchQuery::default();
            let mut terms: Vec<String> = Vec::new();
            let mut json = false;
            let mut options = true;
            while let Some(arg) = args.next() {
                let s = arg.to_string_lossy();
                if options && s == "--" {
                    options = false;
                    continue;
                }
                if options {
                    match s.as_ref() {
                        "-h" | "--help" => {
                            println!(
                                "usage: retty board search [QUERY...] [--from NAME] [--to NAME] [--kind KIND] [--ref SUBSTR] [--in all|pins|messages] [--archive ID] [--limit N] [--board ID] [--json]"
                            );
                            return Ok(0);
                        }
                        "--board" => {
                            board = Some(next_str(&mut args, "--board")?);
                            continue;
                        }
                        "--from" => {
                            query.from = Some(next_str(&mut args, "--from")?);
                            continue;
                        }
                        "--to" => {
                            query.to = Some(next_str(&mut args, "--to")?);
                            continue;
                        }
                        "--kind" => {
                            let raw = next_str(&mut args, "--kind")?;
                            query.kind = Some(MessageKind::parse_filter_kind(&raw)?);
                            continue;
                        }
                        "--ref" => {
                            query.ref_filter = Some(next_str(&mut args, "--ref")?);
                            continue;
                        }
                        "--in" => {
                            let raw = next_str(&mut args, "--in")?;
                            query.scope = BoardSearchScope::parse(&raw)?;
                            continue;
                        }
                        "--archive" => {
                            let id = next_str(&mut args, "--archive")?;
                            check_archive_id(&id)?;
                            query.archive = Some(id);
                            continue;
                        }
                        "--limit" => {
                            let raw = next_str(&mut args, "--limit")?;
                            query.limit = Some(
                                raw.parse::<usize>()
                                    .map_err(|_| invalid("--limit requires a positive integer"))?,
                            );
                            continue;
                        }
                        "--json" => {
                            json = true;
                            continue;
                        }
                        _ if s.starts_with('-') => {
                            return Err(invalid(format!("unknown option for `board search`: {s}")));
                        }
                        _ => {}
                    }
                }
                terms.push(s.into_owned());
            }
            if !terms.is_empty() {
                query.text = Some(terms.join(" "));
            }
            let board_id = resolve_board_id(board)?;
            let res = connect()?.board_search(board_id, query)?;
            if json {
                println!("{}", serde_json::to_string(&res)?);
            } else if res.total_hits == 0 {
                println!("No matches (latest_seq: {})", res.latest_seq);
            } else {
                println!(
                    "Matches: {} (latest_seq: {})",
                    res.total_hits, res.latest_seq
                );
                for p in &res.pin_hits {
                    let lock = if p.locked { " · locked" } else { "" };
                    println!(
                        "- pin:{} (rev {} · by {}{lock}): {}",
                        p.key, p.rev, p.updated_by, p.snippet
                    );
                }
                for m in &res.message_hits {
                    let reply = m
                        .reply_to
                        .map(|r| format!(" (re:#{r})"))
                        .unwrap_or_default();
                    let refs = if m.refs.is_empty() {
                        String::new()
                    } else {
                        format!(" [refs: {}]", m.refs.join(", "))
                    };
                    println!(
                        "- #{} [{} -> {}] {}{reply}{refs} — {} ({}B)",
                        m.seq,
                        m.from,
                        format_recipients(&m.to),
                        m.kind.as_str(),
                        m.summary,
                        m.body_bytes
                    );
                    if !m.snippet.is_empty() && m.snippet != m.summary {
                        println!("  > {}", m.snippet);
                    }
                }
            }
            Ok(0)
        }
        "pin" => {
            let mut board: Option<String> = None;
            let mut from: Option<String> = None;
            let mut key: Option<String> = None;
            let mut body: Option<String> = None;
            let mut file: Option<String> = None;
            let mut expect_rev: Option<u64> = None;
            let mut lock: Option<bool> = None;
            let mut clear_body = false;
            let mut force = false;
            let mut remove = false;
            let mut json = false;
            let mut options = true;
            while let Some(arg) = args.next() {
                let s = arg.to_string_lossy();
                if options && s == "--" {
                    options = false;
                    continue;
                }
                if options {
                    match s.as_ref() {
                        "-h" | "--help" => {
                            println!(
                                "usage: retty board pin KEY [BODY] [--from NAME] [--file PATH] [--expect-rev N] [--lock | --unlock] [--clear] [--force] [--rm] [--board ID] [--json]"
                            );
                            return Ok(0);
                        }
                        "--board" => {
                            board = Some(next_str(&mut args, "--board")?);
                            continue;
                        }
                        "--from" => {
                            from = Some(next_str(&mut args, "--from")?);
                            continue;
                        }
                        "--file" => {
                            file = Some(next_str(&mut args, "--file")?);
                            continue;
                        }
                        "--expect-rev" => {
                            let raw = next_str(&mut args, "--expect-rev")?;
                            expect_rev = Some(
                                raw.parse::<u64>()
                                    .map_err(|_| invalid("--expect-rev expects an integer"))?,
                            );
                            continue;
                        }
                        "--lock" => {
                            lock = Some(true);
                            continue;
                        }
                        "--unlock" => {
                            lock = Some(false);
                            continue;
                        }
                        "--clear" => {
                            clear_body = true;
                            continue;
                        }
                        "--force" => {
                            force = true;
                            continue;
                        }
                        "--rm" | "--remove" => {
                            remove = true;
                            continue;
                        }
                        "--json" => {
                            json = true;
                            continue;
                        }
                        _ if s.starts_with('-') => {
                            return Err(invalid(format!("unknown option for `board pin`: {s}")));
                        }
                        _ => {}
                    }
                }
                if key.is_none() {
                    let normalized = s.to_ascii_lowercase();
                    check_pin_key(&normalized)?;
                    key = Some(normalized);
                } else if body.is_none() {
                    body = Some(s.into_owned());
                } else {
                    return Err(invalid(
                        "unexpected extra positional argument to `board pin`",
                    ));
                }
            }
            let key =
                key.ok_or_else(|| invalid("missing pin KEY (e.g. `goal`, `rules`, `tasks`)"))?;
            if remove && (body.is_some() || file.is_some() || lock.is_some() || clear_body) {
                return Err(invalid(
                    "--rm cannot be combined with body, --file, --clear, or --lock/--unlock",
                ));
            }
            if usize::from(body.is_some()) + usize::from(file.is_some()) + usize::from(clear_body)
                > 1
            {
                return Err(invalid(
                    "pass at most one of positional BODY, --file, or --clear",
                ));
            }
            let resolved_body = if remove {
                None
            } else if clear_body {
                Some(String::new())
            } else if let Some(path) = file {
                Some(read_body_from_file(Path::new(&path))?)
            } else if let Some(inline) = body {
                Some(inline)
            } else if !io::stdin().is_terminal() {
                let piped = read_body_from_stdin()?;
                if piped.is_empty() {
                    if lock.is_some() {
                        None
                    } else {
                        return Err(invalid(
                            "stdin body is empty; pass BODY, --file PATH, or --clear to clear an anchor",
                        ));
                    }
                } else {
                    Some(piped)
                }
            } else if lock.is_some() {
                None
            } else {
                return Err(invalid(
                    "provide BODY as an argument, via --file PATH, via stdin, or pass --clear",
                ));
            };
            let mut client = connect()?;
            let actor = from
                .or_else(|| resolve_live_identity(&mut client))
                .unwrap_or_else(|| "human".to_owned());
            let board_id = resolve_board_id(board)?;
            let res = client.board_pin(
                board_id,
                BoardPinOp {
                    key,
                    remove,
                    body: resolved_body,
                    actor,
                    session_id: env_session_id(),
                    expect_rev,
                    lock,
                    force,
                },
            )?;
            if json {
                println!("{}", serde_json::to_string(&res)?);
            } else if res.removed {
                println!("unpinned {} (audit #{})", res.key, res.audit_seq);
            } else if let Some(pin) = &res.pin {
                let lock_tag = if pin.locked { " [locked]" } else { "" };
                println!(
                    "pinned {} (rev {}{lock_tag}, audit #{})",
                    pin.key, pin.rev, res.audit_seq
                );
            }
            Ok(0)
        }
        "post" => {
            let mut board: Option<String> = None;
            let mut from: Option<String> = None;
            let mut to: Vec<String> = Vec::new();
            let mut kind = MessageKind::Note;
            let mut reply_to: Option<u64> = None;
            let mut refs: Vec<String> = Vec::new();
            let mut summary: Option<String> = None;
            let mut body: Option<String> = None;
            let mut file: Option<String> = None;
            let mut json = false;
            while let Some(arg) = args.next() {
                let s = arg.to_string_lossy();
                match s.as_ref() {
                    "-h" | "--help" => {
                        println!(
                            "usage: retty board post --to NAME[,...] [--from NAME] [--kind handoff|review|question|note|decision] [--reply-to SEQ] [--ref PATH]... [--summary TEXT] [--body TEXT | --file PATH] [--board ID] [--json]"
                        );
                        return Ok(0);
                    }
                    "--board" => board = Some(next_str(&mut args, "--board")?),
                    "--from" => from = Some(next_str(&mut args, "--from")?),
                    "--to" => {
                        let raw = next_str(&mut args, "--to")?;
                        for part in raw.split(',') {
                            let trimmed = part.trim().trim_start_matches('@');
                            if !trimmed.is_empty() {
                                to.push(trimmed.to_owned());
                            }
                        }
                    }
                    "--kind" => {
                        let raw = next_str(&mut args, "--kind")?;
                        kind = MessageKind::parse_user_kind(&raw)?;
                    }
                    "--reply-to" => {
                        reply_to = Some(parse_seq(
                            &next_str(&mut args, "--reply-to")?,
                            "--reply-to",
                        )?);
                    }
                    "--ref" => refs.push(next_str(&mut args, "--ref")?),
                    "--summary" => summary = Some(next_str(&mut args, "--summary")?),
                    "--body" => body = Some(next_str(&mut args, "--body")?),
                    "--file" => file = Some(next_str(&mut args, "--file")?),
                    "--json" => json = true,
                    _ => return Err(invalid(format!("unknown option for `board post`: {s}"))),
                }
            }
            if body.is_some() && file.is_some() {
                return Err(invalid("pass either --body or --file, not both"));
            }
            let mut client = connect()?;
            let from = from
                .or_else(|| resolve_live_identity(&mut client))
                .ok_or_else(|| {
                    invalid(
                        "missing --from NAME (or run inside a Retty terminal / set RETTY_HANDLE)",
                    )
                })?;
            if to.is_empty() {
                return Err(invalid("missing --to NAME (e.g. --to mochi or --to all)"));
            }
            let resolved_body = if let Some(path) = file {
                read_body_from_file(Path::new(&path))?
            } else if let Some(inline) = body {
                inline
            } else if !io::stdin().is_terminal() {
                read_body_from_stdin()?
            } else {
                String::new()
            };
            let resolved_summary = summary
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .or_else(|| derive_summary(&resolved_body))
                .ok_or_else(|| {
                    invalid("provide --summary TEXT or a non-empty Markdown body via --body/--file/stdin")
                })?;
            let board_id = resolve_board_id(board)?;
            let res = client.board_post(
                board_id,
                BoardPostRequest {
                    from,
                    session_id: env_session_id(),
                    to,
                    kind,
                    reply_to,
                    refs,
                    summary: resolved_summary,
                    body: resolved_body,
                },
            )?;
            if json {
                println!("{}", serde_json::to_string(&res)?);
            } else {
                println!(
                    "#{} posted [{} -> {}] {}: {}",
                    res.message.seq,
                    res.message.from,
                    format_recipients(&res.message.to),
                    res.message.kind.as_str(),
                    res.message.summary
                );
                if res.lifecycle == BoardLifecycle::Paused {
                    println!("note: board is currently paused");
                }
                if !res.unknown_recipients.is_empty() {
                    let active = res
                        .active_members
                        .iter()
                        .map(|h| format!("@{h}"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    println!(
                        "warning: recipient(s) not currently on active roster: {} (active: {})",
                        res.unknown_recipients.join(", "),
                        active
                    );
                }
                if let Some(warn) = &res.round_warning {
                    println!("warning: {warn}");
                }
            }
            Ok(0)
        }
        "wait" => {
            let mut board: Option<String> = None;
            let mut recipient: Option<String> = None;
            let mut after: Option<u64> = None;
            let mut timeout_secs = DEFAULT_WAIT_TIMEOUT_SECS;
            let mut include_pins = false;
            let mut json = false;
            while let Some(arg) = args.next() {
                let s = arg.to_string_lossy();
                match s.as_ref() {
                    "-h" | "--help" => {
                        println!(
                            "usage: retty board wait [--for NAME] [--after SEQ] [--timeout SECS] [--include-pins] [--board ID] [--json]"
                        );
                        return Ok(0);
                    }
                    "--board" => board = Some(next_str(&mut args, "--board")?),
                    "--for" => {
                        let raw = next_str(&mut args, "--for")?;
                        recipient = Some(raw.trim().trim_start_matches('@').to_owned());
                    }
                    "--after" => {
                        after = Some(parse_seq(&next_str(&mut args, "--after")?, "--after")?)
                    }
                    "--timeout" => {
                        let raw = next_str(&mut args, "--timeout")?;
                        timeout_secs = raw
                            .parse::<u64>()
                            .map_err(|_| invalid("--timeout requires a positive integer"))?;
                    }
                    "--include-pins" => include_pins = true,
                    "--json" => json = true,
                    _ => return Err(invalid(format!("unknown option for `board wait`: {s}"))),
                }
            }
            let mut client = connect()?;
            let recipient = recipient
                .or_else(|| resolve_live_identity(&mut client))
                .ok_or_else(|| {
                    invalid(
                        "missing --for NAME (or run inside a Retty terminal / set RETTY_HANDLE)",
                    )
                })?;
            let board_id = resolve_board_id(board)?;
            let res = client.board_wait(
                board_id,
                BoardWaitRequest {
                    recipient: recipient.clone(),
                    after,
                    timeout_secs,
                    include_pins,
                },
            )?;
            if json {
                println!("{}", serde_json::to_string(&res)?);
            } else {
                match res.reason {
                    BoardWaitReason::Messages => {
                        println!(
                            "Woke up for {} ({} message(s), latest_seq: {}, lifecycle: {})",
                            recipient,
                            res.messages.len(),
                            res.latest_seq,
                            res.lifecycle.as_str()
                        );
                        if !res.pins_changed.is_empty() {
                            println!("pins_changed: {}", res.pins_changed.join(", "));
                        }
                        if let Some(warn) = &res.round_warning {
                            println!("warning: {warn}");
                        }
                        println!();
                        print_wait_messages(&res.messages);
                        if res.has_more {
                            println!(
                                "... more unread messages queued; re-run `retty board wait --for {} --after {}`",
                                recipient, res.latest_seq
                            );
                        }
                    }
                    BoardWaitReason::LifecycleChanged => {
                        println!(
                            "Board lifecycle changed: {} (latest_seq: {})",
                            res.lifecycle.as_str(),
                            res.latest_seq
                        );
                        if !res.messages.is_empty() {
                            println!();
                            print_wait_messages(&res.messages);
                        }
                    }
                    BoardWaitReason::Timeout => {
                        println!(
                            "timeout: no new messages for {} (latest_seq: {}, lifecycle: {})",
                            recipient,
                            res.latest_seq,
                            res.lifecycle.as_str()
                        );
                    }
                }
            }
            Ok(if res.reason == BoardWaitReason::Timeout {
                WAIT_TIMEOUT_EXIT_CODE
            } else {
                0
            })
        }
        "archives" => {
            let mut board: Option<String> = None;
            let mut json = false;
            while let Some(arg) = args.next() {
                let s = arg.to_string_lossy();
                match s.as_ref() {
                    "-h" | "--help" => {
                        println!("usage: retty board archives [--board ID] [--json]");
                        return Ok(0);
                    }
                    "--board" => board = Some(next_str(&mut args, "--board")?),
                    "--json" => json = true,
                    _ => return Err(invalid(format!("unknown option for `board archives`: {s}"))),
                }
            }
            let board_id = resolve_board_id(board)?;
            let snap = connect()?.board_show_archive(board_id, Some(0), None, false, None)?;
            if json {
                println!("{}", serde_json::to_string(&snap.archives)?);
            } else if snap.archives.is_empty() {
                println!("(no archives for {})", snap.board_id);
            } else {
                for id in &snap.archives {
                    println!("{id}");
                }
            }
            Ok(0)
        }
        "export" => {
            let mut board: Option<String> = None;
            let mut archive: Option<String> = None;
            let mut decisions_only = false;
            let mut format = "md".to_owned();
            let mut output: Option<String> = None;
            while let Some(arg) = args.next() {
                let s = arg.to_string_lossy();
                match s.as_ref() {
                    "-h" | "--help" => {
                        println!(
                            "usage: retty board export [--archive ID] [--decisions-only] [--format md|json] [-o|--output FILE] [--board ID]"
                        );
                        return Ok(0);
                    }
                    "--board" => board = Some(next_str(&mut args, "--board")?),
                    "--archive" => {
                        let id = next_str(&mut args, "--archive")?;
                        check_archive_id(&id)?;
                        archive = Some(id);
                    }
                    "--decisions-only" => decisions_only = true,
                    "--format" => {
                        let raw = next_str(&mut args, "--format")?.to_ascii_lowercase();
                        match raw.as_str() {
                            "md" | "markdown" => format = "md".to_owned(),
                            "json" => format = "json".to_owned(),
                            _ => {
                                return Err(invalid(format!(
                                    "unsupported --format '{raw}': expected md or json"
                                )));
                            }
                        }
                    }
                    "-o" | "--output" => output = Some(next_str(&mut args, "--output")?),
                    _ => return Err(invalid(format!("unknown option for `board export`: {s}"))),
                }
            }
            let board_id = resolve_board_id(board)?;
            let mut snap = connect()?.board_export_snapshot(board_id.clone(), archive.clone())?;
            let rendered = if format == "json" {
                if decisions_only {
                    snap.messages.retain(|m| m.kind == MessageKind::Decision);
                    snap.total_messages = snap.messages.len();
                }
                format!("{}\n", serde_json::to_string_pretty(&snap)?)
            } else {
                let mode = if decisions_only {
                    BoardExportMode::DecisionsOnly
                } else {
                    BoardExportMode::Full
                };
                render_board_markdown(&snap, mode)
            };
            if let Some(out_path) = output {
                let target = Path::new(&out_path);
                write_export_file(target, rendered.as_bytes())?;
                match archive.as_deref() {
                    Some(arch) => println!(
                        "exported {} ({arch}) to {} ({} bytes)",
                        board_id,
                        target.display(),
                        rendered.len()
                    ),
                    None => println!(
                        "exported {} to {} ({} bytes)",
                        board_id,
                        target.display(),
                        rendered.len()
                    ),
                }
            } else {
                print!("{rendered}");
            }
            Ok(0)
        }
        action @ ("pause" | "resume" | "done" | "clear" | "delete" | "archive" | "limit") => {
            let mut board: Option<String> = None;
            let mut from: Option<String> = None;
            let mut reason: Option<String> = None;
            let mut label: Option<String> = None;
            let mut list_archives = false;
            let mut delete_archive: Option<String> = None;
            let mut keep_locked = false;
            let mut target_seq: Option<u64> = None;
            let mut limit_val: Option<u32> = None;
            let mut json = false;
            while let Some(arg) = args.next() {
                let s = arg.to_string_lossy();
                match s.as_ref() {
                    "-h" | "--help" => {
                        println!(
                            "usage: retty board {action} [--board ID] [--from NAME] [--reason TEXT | --label NAME | --keep-locked | --list | --delete ID | SEQ | N] [--json]"
                        );
                        return Ok(0);
                    }
                    "--board" => board = Some(next_str(&mut args, "--board")?),
                    "--from" => from = Some(next_str(&mut args, "--from")?),
                    "--reason" if matches!(action, "pause" | "resume" | "done") => {
                        reason = Some(next_str(&mut args, "--reason")?);
                    }
                    "--label" if action == "archive" => {
                        label = Some(next_str(&mut args, "--label")?);
                    }
                    "--list" if action == "archive" => {
                        list_archives = true;
                    }
                    "--delete" if action == "archive" => {
                        let id = next_str(&mut args, "--delete")?;
                        check_archive_id(&id)?;
                        delete_archive = Some(id);
                    }
                    "--keep-locked" if matches!(action, "clear" | "archive") => {
                        keep_locked = true;
                    }
                    "--json" => json = true,
                    _ if action == "delete" && target_seq.is_none() && !s.starts_with('-') => {
                        target_seq = Some(parse_seq(&s, "SEQ")?);
                    }
                    _ if action == "limit" && limit_val.is_none() && !s.starts_with('-') => {
                        limit_val = Some(s.parse::<u32>().map_err(|_| {
                            invalid("limit expects a non-negative integer (0 disables)")
                        })?);
                    }
                    _ => return Err(invalid(format!("unknown option for `board {action}`: {s}"))),
                }
            }
            if list_archives {
                if label.is_some() || delete_archive.is_some() || keep_locked {
                    return Err(invalid(
                        "`board archive --list` cannot be combined with --label, --keep-locked, or --delete",
                    ));
                }
                let board_id = resolve_board_id(board)?;
                let snap = connect()?.board_show_archive(board_id, Some(0), None, false, None)?;
                if json {
                    println!("{}", serde_json::to_string(&snap.archives)?);
                } else if snap.archives.is_empty() {
                    println!("(no archives for {})", snap.board_id);
                } else {
                    for id in &snap.archives {
                        println!("{id}");
                    }
                }
                return Ok(0);
            }
            let is_delete_archive = delete_archive.is_some();
            if is_delete_archive && (label.is_some() || keep_locked) {
                return Err(invalid(
                    "`board archive --delete` cannot be combined with --label or --keep-locked",
                ));
            }
            let ctrl_action = match action {
                "pause" => BoardControlAction::Pause,
                "resume" => BoardControlAction::Resume,
                "done" => BoardControlAction::Done,
                "clear" => BoardControlAction::Clear { keep_locked },
                "delete" => BoardControlAction::DeleteMessage {
                    seq: target_seq
                        .ok_or_else(|| invalid("usage: retty board delete SEQ [--board ID]"))?,
                },
                "archive" => {
                    if let Some(archive) = delete_archive {
                        BoardControlAction::DeleteArchive { archive }
                    } else {
                        BoardControlAction::Archive { label, keep_locked }
                    }
                }
                "limit" => BoardControlAction::SetMaxRounds {
                    max_rounds: Some(
                        limit_val
                            .ok_or_else(|| invalid("usage: retty board limit N (0 disables)"))?,
                    ),
                },
                _ => unreachable!(),
            };
            let actor = from
                .or_else(env_agent_name)
                .unwrap_or_else(|| "human".to_owned());
            let board_id = resolve_board_id(board)?;
            let res = connect()?.board_control(
                board_id,
                BoardControlOp {
                    action: ctrl_action,
                    actor,
                    session_id: env_session_id(),
                    reason,
                },
            )?;
            if json {
                println!("{}", serde_json::to_string(&res)?);
            } else if is_delete_archive {
                println!(
                    "deleted archive {} from {}",
                    res.archived_id.as_deref().unwrap_or(""),
                    res.board_id
                );
            } else if let Some(arch) = &res.archived_id {
                println!("archived {} as {} (fresh board active)", res.board_id, arch);
            } else if action == "clear" {
                println!("cleared {} (fresh board active)", res.board_id);
            } else if action == "delete" {
                println!(
                    "deleted message #{} from {}",
                    target_seq.unwrap_or(0),
                    res.board_id
                );
            } else if action == "limit" {
                match res.max_rounds {
                    Some(n) => println!("round guardrail set to {n} (seq #{})", res.latest_seq),
                    None => println!("round guardrail disabled (seq #{})", res.latest_seq),
                }
            } else {
                println!(
                    "board {} is now {} (seq #{})",
                    res.board_id,
                    res.lifecycle.as_str(),
                    res.latest_seq
                );
            }
            Ok(0)
        }
        "tail" => {
            let mut board: Option<String> = None;
            let mut tail: Option<usize> = None;
            let mut follow = false;
            let mut include_pins = false;
            while let Some(arg) = args.next() {
                let s = arg.to_string_lossy();
                match s.as_ref() {
                    "-h" | "--help" => {
                        println!(
                            "usage: retty board tail [-f|--follow] [--tail N] [--include-pins] [--board ID]"
                        );
                        return Ok(0);
                    }
                    "-f" | "--follow" => follow = true,
                    "--include-pins" => include_pins = true,
                    "--board" => board = Some(next_str(&mut args, "--board")?),
                    "--tail" => {
                        let raw = next_str(&mut args, "--tail")?;
                        tail = Some(
                            raw.parse::<usize>()
                                .map_err(|_| invalid("--tail requires a non-negative integer"))?,
                        );
                    }
                    _ => return Err(invalid(format!("unknown option for `board tail`: {s}"))),
                }
            }
            let board_id = resolve_board_id(board)?;
            let mut client = connect()?;
            let snap = client.board_show(board_id.clone(), tail, None, true)?;
            print_snapshot(&snap, true);
            if !follow {
                return Ok(0);
            }
            let mut cursor = snap.latest_seq;
            let mut last_lifecycle = snap.lifecycle;
            loop {
                let res = client.board_wait(
                    board_id.clone(),
                    BoardWaitRequest {
                        recipient: WILDCARD_RECIPIENT.to_owned(),
                        after: Some(cursor),
                        timeout_secs: DEFAULT_WAIT_TIMEOUT_SECS,
                        include_pins,
                    },
                )?;
                if !res.messages.is_empty() {
                    print_wait_messages(&res.messages);
                }
                cursor = res.latest_seq;
                if res.reason == BoardWaitReason::LifecycleChanged {
                    if res.lifecycle != last_lifecycle {
                        println!(
                            "--- board lifecycle: {} (seq: {}) ---",
                            res.lifecycle.as_str(),
                            res.latest_seq
                        );
                        last_lifecycle = res.lifecycle;
                    }
                    if res.lifecycle == BoardLifecycle::Done {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_secs(1));
                }
            }
            Ok(0)
        }
        other => Err(invalid(format!(
            "unknown `retty board` subcommand '{other}' (run `retty board --help`)"
        ))),
    }
}
