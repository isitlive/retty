//! CLI subcommands for the workspace-scoped Blackboard (`retty board ...`).
use crate::Client;
use crate::board::{
    BoardActivity, BoardControlAction, BoardControlOp, BoardLifecycle, BoardMember,
    BoardMemberStatus, BoardMessage, BoardMessageView, BoardPostRequest, BoardReadQuery,
    BoardSearchQuery, BoardSearchScope, BoardSnapshot, BoardTask, BoardTaskOp, BoardWaitReason,
    BoardWaitRequest, DEFAULT_WAIT_TIMEOUT_SECS, MAX_BODY_BYTES, MAX_SUMMARY_BYTES,
    WILDCARD_RECIPIENT, check_archive_id, check_board_id, render_board_markdown,
};
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Error, ErrorKind, IsTerminal, Read, Write};
use std::path::Path;

pub(crate) const BOARD_HELP: &str = "Workspace Blackboard (`retty board <subcommand>`):
  retty board status (--agent NAME --task TEXT [--scope PATH] [--state working|blocked|review|done|idle] | --clear)
                     [--board ID] [--json]
                                   report this live terminal's agent, task, and optional scope without posting a message
  retty board show [--board ID] [--archive ID] [--tail N] [--task] [--full] [--json]
                                   show pinned task, online members, and recent message index (live or archived)
  retty board wait [--for NAME] [--after SEQ] [--timeout SECS] [--include-task] [-f|--follow]
                   [--board ID] [--json]
                                   deliver unread posts (for agents) or block until updates arrive; delivered posts are marked read for agents (default 300s, exit 124 on timeout; paused parks until resume, --follow stops on done)
  retty board post [--to NAME[,...]] [--from NAME] [--reply-to SEQ] [--ref PATH:LINE|#SEQ]...
                   [--summary TEXT] [--body TEXT | --file PATH] [--board ID] [--json]
                                   publish a public post, optionally notifying @NAME or @all (all agents; include human to notify human)

Lookup & task:
  retty board read [SEQ|START..END] [--before SEQ | --after SEQ | --chain SEQ | --task]
                   [--archive ID] [--limit N] [--index] [--board ID] [--json]
                                   read specific floors, ranges, pagination windows, reply chains, or pinned task; full reads in a workspace terminal mark addressed posts read for agents
  retty board search [QUERY...] [--from NAME] [--to NAME] [--ref PATH:LINE|#SEQ]
                     [--in all|task|messages] [--archive ID] [--limit N] [--board ID] [--json]
                                   search pinned task and message history (compact hits)
  retty board task [BODY] [--to NAME[,...]] [--from NAME] [--file PATH] [--expect-rev N]
                   [--lock | --unlock] [--force] [--rm] [--board ID] [--json]
                                   set or update the single pinned task (silent without --to; --to dispatches atomically)
  retty board inbox [--unread] [--for NAME] [--before SEQ | --after SEQ] [--limit N] [--index] [--board ID] [--json]
                                   read public posts addressed to this member (and @all for agents; @human only gets explicit mentions); full reads mark delivered posts read for agents

Management & export:
  retty board pause|resume|done|clear [--keep-locked] [--reason TEXT] [--from NAME] [--board ID] [--json]
  retty board delete SEQ [--from NAME] [--board ID] [--json]
  retty board archive [--label NAME] [--keep-locked] [--list | --delete ID] [--from NAME] [--board ID] [--json]
  retty board export [--archive ID] [--format md|json] [-o|--output FILE] [--board ID]
  retty board tail [-f|--follow] [--tail N] [--include-task] [--board ID]
  retty board ack SEQ... [--board ID] [--json]

Defaults: --board uses $RETTY_WORKSPACE_ID (fallback `default`); --from / --for default to this terminal's live handle.";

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

fn member_name(raw: &str) -> io::Result<String> {
    crate::handles::normalize_handle_token(raw).map_err(invalid)
}

fn env_agent_name() -> Option<String> {
    std::env::var("RETTY_HANDLE")
        .ok()
        .or_else(|| std::env::var("RETTY_AGENT_NAME").ok())
        .and_then(|s| member_name(&s).ok())
}

fn live_terminal(client: &mut Client) -> Option<crate::SessionInfo> {
    let id = env_session_id()?.parse::<crate::SessionId>().ok()?;
    client
        .list_cached()
        .ok()?
        .into_iter()
        .find(|s| s.id == id && s.status == crate::Status::Running)
}

fn resolve_live_identity(client: &mut Client) -> Option<String> {
    live_terminal(client)
        .and_then(|s| s.handle)
        .or_else(env_agent_name)
}

/// Follow this PTY across a rename. An explicit different name, a broadcast
/// observer, or a request for another workspace must retain its own address.
fn reader_identity(
    client: &mut Client,
    board: &str,
    requested: Option<String>,
) -> io::Result<(String, Option<crate::SessionId>)> {
    if requested.as_deref() == Some(WILDCARD_RECIPIENT) {
        return Ok((WILDCARD_RECIPIENT.to_owned(), None));
    }
    let terminal = live_terminal(client);
    let name = requested
        .or_else(|| terminal.as_ref()?.handle.clone())
        .or_else(env_agent_name)
        .ok_or_else(|| {
            invalid("missing --for NAME (or run inside a Retty terminal / set RETTY_HANDLE)")
        })?;
    let session = terminal
        .filter(|s| {
            s.workspace_id.as_deref().unwrap_or("default") == board
                && s.handle.as_deref() == Some(&name)
        })
        .map(|s| s.id);
    Ok((name, session))
}

fn env_session_id() -> Option<String> {
    std::env::var("RETTY_SESSION_ID")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn resolve_actor_with_pty_lock(
    client: &mut Client,
    from: Option<String>,
    default_human: bool,
) -> io::Result<String> {
    let live = resolve_live_identity(client);
    if env_session_id().is_some() {
        if let Some(requested) = from {
            match live.as_deref() {
                Some(actual) if actual.eq_ignore_ascii_case(&requested) => {
                    return Ok(actual.to_owned());
                }
                Some(actual) => {
                    return Err(Error::new(
                        ErrorKind::PermissionDenied,
                        format!(
                            "cannot override --from to '@{requested}' inside a Retty terminal (locked to '@{actual}')"
                        ),
                    ));
                }
                None => {
                    return Err(Error::new(
                        ErrorKind::PermissionDenied,
                        format!(
                            "cannot override --from to '@{requested}' when RETTY_SESSION_ID does not match an active terminal"
                        ),
                    ));
                }
            }
        }
    } else if let Some(requested) = from {
        return Ok(requested);
    }
    if let Some(identity) = live {
        return Ok(identity);
    }
    if default_human {
        Ok("human".to_owned())
    } else {
        Err(invalid(
            "missing --from NAME (or run inside a Retty terminal / set RETTY_HANDLE)",
        ))
    }
}

/// Cheaply reads `.git/HEAD` (walking parent directories, supporting worktree `.git` files)
/// without spawning a `git` subprocess.
fn detect_git_branch(start: &Path) -> Option<String> {
    const MAX_ANCESTORS: usize = 32;
    const MAX_HEAD_BYTES: usize = 4096;
    for dir in start.ancestors().take(MAX_ANCESTORS) {
        let dot_git = dir.join(".git");
        let meta = match fs::metadata(&dot_git) {
            Ok(m) => m,
            Err(_) => continue,
        };
        let head_path = if meta.is_dir() {
            dot_git.join("HEAD")
        } else if meta.is_file() {
            if meta.len() > MAX_HEAD_BYTES as u64 {
                return None;
            }
            let content = fs::read_to_string(&dot_git).ok()?;
            let raw_dir = content
                .lines()
                .find_map(|line| line.trim().strip_prefix("gitdir:"))?
                .trim();
            if raw_dir.is_empty() {
                return None;
            }
            let gitdir = Path::new(raw_dir);
            let resolved = if gitdir.is_absolute() {
                gitdir.to_path_buf()
            } else {
                dir.join(gitdir)
            };
            resolved.join("HEAD")
        } else {
            continue;
        };
        let head_meta = fs::metadata(&head_path).ok()?;
        if !head_meta.is_file() || head_meta.len() > MAX_HEAD_BYTES as u64 {
            return None;
        }
        let head = fs::read_to_string(&head_path).ok()?;
        let trimmed = head.trim();
        let branch = if let Some(b) = trimmed.strip_prefix("ref: refs/heads/") {
            b.trim().to_owned()
        } else if let Some(r) = trimmed.strip_prefix("ref: ") {
            r.trim().to_owned()
        } else if trimmed.len() >= 7 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
            trimmed[..trimmed.len().min(8)].to_owned()
        } else {
            return None;
        };
        if !branch.is_empty() && branch.len() <= 128 && !branch.chars().any(char::is_control) {
            return Some(branch);
        }
        return None;
    }
    None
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

fn print_task_block(task: &BoardTask, heading_prefix: &str, collapse: bool) {
    let lock_tag = if task.locked { " · locked" } else { "" };
    println!(
        "{heading_prefix} Task (rev {} · by {}{lock_tag})",
        task.rev, task.updated_by
    );
    if task.body.trim().is_empty() {
        println!("(empty)");
        return;
    }
    if collapse {
        let lines: Vec<&str> = task.body.lines().collect();
        if lines.len() > 10 || task.body.len() > 800 {
            for line in lines.iter().take(8) {
                println!("{line}");
            }
            println!(
                "... ({} bytes total; run `retty board read --task`)",
                task.body.len()
            );
            return;
        }
    }
    println!("{}", task.body);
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
    let receipts = if m.read_by.is_empty() {
        String::new()
    } else {
        format!(" · {} read", m.read_by.len())
    };
    println!(
        "- #{} [{} -> {}]{reply}{refs} — {}{size}{receipts}",
        m.seq,
        m.from,
        format_recipients(&m.to),
        m.summary
    );
}

struct FullMessage<'a> {
    seq: u64,
    from: &'a str,
    to: &'a [String],
    reply_to: Option<u64>,
    refs: &'a [String],
    read_by: &'a [String],
    summary: &'a str,
    body: &'a str,
}

fn print_message_full(msg: FullMessage<'_>) {
    let reply = msg
        .reply_to
        .map(|r| format!(" (re:#{r})"))
        .unwrap_or_default();
    println!(
        "### #{} [{} -> {}]{reply} — {}",
        msg.seq,
        msg.from,
        format_recipients(msg.to),
        msg.summary
    );
    if !msg.refs.is_empty() {
        println!("refs: {}", msg.refs.join(", "));
    }
    if !msg.read_by.is_empty() {
        println!("read by: {}", msg.read_by.join(", "));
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

fn format_member(member: &BoardMember) -> String {
    use std::fmt::Write as _;
    let presence = match (member.online, member.waiting) {
        (true, true) => "online, listening",
        (true, false) => "online",
        (false, true) => "listening",
        (false, false) => "offline",
    };
    let mut line = format!("@{} ({presence})", member.handle);
    if let Some(status) = &member.status {
        let _ = write!(
            line,
            "  {} [{}]  {}",
            status.agent,
            status.state.as_str(),
            status.task
        );
    }
    if let Some(scope) = member.scope.as_deref() {
        let _ = write!(line, "  scope:{scope}");
    } else if let Some(cwd) = member.cwd.as_deref() {
        let _ = write!(line, "  cwd:{cwd}");
    }
    if let Some(branch) = member.branch.as_deref() {
        let _ = write!(line, "  branch:{branch}");
    }
    line
}

fn print_snapshot(snap: &BoardSnapshot, full: bool, task_only: bool) {
    if let Some(archive_id) = snap.archive.as_deref() {
        println!(
            "# Board Archive: {} ({archive_id})  [{} | seq: {} | messages: {}]",
            snap.board_id,
            snap.lifecycle.as_str(),
            snap.latest_seq,
            snap.total_messages
        );
    } else {
        println!(
            "# Board: {}  [{} | seq: {} | messages: {}]",
            snap.board_id,
            snap.lifecycle.as_str(),
            snap.latest_seq,
            snap.total_messages
        );
    }
    if !snap.members.is_empty() {
        println!("members:");
        for member in &snap.members {
            println!("  {}", format_member(member));
        }
    }
    if let Some(task) = &snap.task {
        println!();
        print_task_block(task, "##", !full);
    } else if task_only {
        println!("\n(no task set)");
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
                    reply_to: m.reply_to,
                    refs: &m.refs,
                    read_by: &m.read_by,
                    summary: &m.summary,
                    body,
                });
            } else {
                print_message_index_line(m);
            }
        }
    } else if snap.total_messages == 0 && snap.task.is_none() {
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
            reply_to: m.reply_to,
            refs: &m.refs,
            read_by: &m.read_by,
            summary: &m.summary,
            body: &m.body,
        });
    }
}

fn single_line(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn print_follow_event(res: &crate::BoardWaitResult, json: bool) -> io::Result<()> {
    let mut out = io::stdout().lock();
    if json {
        writeln!(out, "{}", serde_json::to_string(res)?)?;
    } else {
        for m in &res.messages {
            let reply = m
                .reply_to
                .map(|r| format!(" (re:#{r})"))
                .unwrap_or_default();
            let refs = if m.refs.is_empty() {
                String::new()
            } else {
                format!(" [refs: {}]", m.refs.join(", "))
            };
            writeln!(
                out,
                "#{} [{} -> {}]{reply}{refs} — {}",
                m.seq,
                m.from,
                format_recipients(&m.to),
                single_line(&m.summary)
            )?;
        }
        if res.task_changed {
            writeln!(out, "task_changed (seq:{})", res.latest_seq)?;
        }
        if res.reason == BoardWaitReason::LifecycleChanged {
            writeln!(
                out,
                "lifecycle: {} (seq:{})",
                res.lifecycle.as_str(),
                res.latest_seq
            )?;
        }
    }
    out.flush()
}

fn print_unknown_recipients_warning(unknown: &[String], active: &[String]) {
    if unknown.is_empty() {
        return;
    }
    let roster = active
        .iter()
        .map(|h| format!("@{h}"))
        .collect::<Vec<_>>()
        .join(", ");
    println!(
        "warning: recipient(s) not currently on active roster: {} (active: {})",
        unknown.join(", "),
        roster
    );
}

fn print_not_waiting_recipients_warning(not_waiting: &[String], waiting: &[String]) {
    if not_waiting.is_empty() {
        return;
    }
    let targets = not_waiting
        .iter()
        .map(|h| format!("@{h}"))
        .collect::<Vec<_>>()
        .join(", ");
    if waiting.is_empty() {
        println!(
            "warning: recipient(s) currently not listening on `board wait`: {targets} (no members listening)"
        );
    } else {
        let listeners = waiting
            .iter()
            .map(|h| format!("@{h}"))
            .collect::<Vec<_>>()
            .join(", ");
        println!(
            "warning: recipient(s) currently not listening on `board wait`: {targets} (listening: {listeners})"
        );
    }
}

fn print_wait_result(
    recipient: &str,
    res: &crate::BoardWaitResult,
    unread_mode: bool,
    json: bool,
) -> io::Result<()> {
    if json {
        println!("{}", serde_json::to_string(res)?);
    } else {
        match res.reason {
            BoardWaitReason::Messages => {
                if res.messages.is_empty() && res.task_changed {
                    println!(
                        "Woke up for {} (task updated, latest_seq: {}, lifecycle: {})",
                        recipient,
                        res.latest_seq,
                        res.lifecycle.as_str()
                    );
                } else {
                    println!(
                        "Woke up for {} ({} message(s), latest_seq: {}, lifecycle: {})",
                        recipient,
                        res.messages.len(),
                        res.latest_seq,
                        res.lifecycle.as_str()
                    );
                }
                if res.task_changed {
                    println!("task_changed: true (run `retty board read --task` for latest)");
                }
                if !res.messages.is_empty() {
                    println!();
                    print_wait_messages(&res.messages);
                }
                if res.has_more {
                    if unread_mode {
                        println!("... more unread messages queued; re-run `retty board wait`");
                    } else {
                        println!(
                            "... more messages queued; re-run `retty board wait --for {} --after {}`",
                            recipient, res.latest_seq
                        );
                    }
                }
            }
            BoardWaitReason::LifecycleChanged => {
                if res.lifecycle == BoardLifecycle::Active {
                    println!(
                        "Board reset (lifecycle: {}, latest_seq: {})",
                        res.lifecycle.as_str(),
                        res.latest_seq
                    );
                } else {
                    println!(
                        "Board lifecycle changed: {} (latest_seq: {})",
                        res.lifecycle.as_str(),
                        res.latest_seq
                    );
                }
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
    io::stdout().flush()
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
        if info.protocol != crate::PROTOCOL_VERSION {
            return Err(Error::new(
                ErrorKind::Unsupported,
                format!(
                    "Retty daemon at {} runs protocol {} (Workspace Blackboard requires protocol {}); restart daemon with `retty-daemon --ensure --restart {}`",
                    socket.display(),
                    info.protocol,
                    crate::PROTOCOL_VERSION,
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
            let mut task_only = false;
            let mut full = false;
            let mut json = false;
            while let Some(arg) = args.next() {
                let s = arg.to_string_lossy();
                match s.as_ref() {
                    "-h" | "--help" => {
                        println!(
                            "usage: retty board show [--board ID] [--archive ID] [--tail N] [--task] [--full] [--json]"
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
                    "--task" => task_only = true,
                    "--full" => full = true,
                    "--json" => json = true,
                    _ => return Err(invalid(format!("unknown option for `board show`: {s}"))),
                }
            }
            let board_id = resolve_board_id(board)?;
            let snap = connect()?.board_show_archive(board_id, tail, task_only, full, archive)?;
            if json {
                println!("{}", serde_json::to_string(&snap)?);
            } else {
                print_snapshot(&snap, full || task_only, task_only);
            }
            Ok(0)
        }
        "status" => {
            let (mut board, mut agent, mut task, mut scope, mut state) =
                (None, None, None, None, None);
            let (mut clear, mut json) = (false, false);
            while let Some(arg) = args.next() {
                let key = arg.to_string_lossy();
                match key.as_ref() {
                    "-h" | "--help" => {
                        println!(
                            "usage: retty board status (--agent NAME --task TEXT [--scope PATH] [--state working|blocked|review|done|idle] | --clear) [--board ID] [--json]"
                        );
                        return Ok(0);
                    }
                    "--board" => board = Some(next_str(&mut args, "--board")?),
                    "--agent" => agent = Some(next_str(&mut args, "--agent")?),
                    "--task" => task = Some(next_str(&mut args, "--task")?),
                    "--scope" => scope = Some(next_str(&mut args, "--scope")?),
                    "--state" => {
                        state = Some(match next_str(&mut args, "--state")?.as_str() {
                            "working" => BoardActivity::Working,
                            "blocked" => BoardActivity::Blocked,
                            "review" => BoardActivity::Review,
                            "done" => BoardActivity::Done,
                            "idle" => BoardActivity::Idle,
                            _ => {
                                return Err(invalid(
                                    "--state expects working, blocked, review, done or idle",
                                ));
                            }
                        });
                    }
                    "--clear" => clear = true,
                    "--json" => json = true,
                    _ => return Err(invalid(format!("unknown option for `board status`: {key}"))),
                }
            }
            let (status, scope, branch) = if clear {
                if agent.is_some() || task.is_some() || scope.is_some() || state.is_some() {
                    return Err(invalid(
                        "--clear cannot be combined with --agent, --task, --scope or --state",
                    ));
                }
                (None, None, None)
            } else {
                let report = BoardMemberStatus {
                    agent: agent.ok_or_else(|| invalid("missing --agent NAME"))?,
                    task: task.ok_or_else(|| invalid("missing --task TEXT"))?,
                    state: state.unwrap_or_default(),
                };
                report.validate()?;
                let branch = std::env::current_dir()
                    .ok()
                    .and_then(|cwd| detect_git_branch(&cwd));
                crate::board::validate_member_context(scope.as_deref(), branch.as_deref())?;
                (Some(report), scope, branch)
            };
            let id = env_session_id()
                .and_then(|value| uuid::Uuid::parse_str(&value).ok())
                .ok_or_else(|| {
                    invalid("board status requires RETTY_SESSION_ID from a live Retty terminal")
                })?;
            let board = resolve_board_id(board)?;
            let mut client = connect()?;
            let member = client.board_status_with_context(board, id, status, scope, branch)?;
            if json {
                println!("{}", serde_json::to_string(&member)?);
            } else {
                println!("{}", format_member(&member));
            }
            Ok(0)
        }
        "task" => {
            let mut board: Option<String> = None;
            let mut from: Option<String> = None;
            let mut to: Vec<String> = Vec::new();
            let mut body: Option<String> = None;
            let mut file: Option<String> = None;
            let mut expect_rev: Option<u64> = None;
            let mut epoch: Option<u64> = None;
            let mut lock: Option<bool> = None;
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
                                "usage: retty board task [BODY] [--to NAME[,...]] [--from NAME] [--file PATH] [--expect-rev N] [--lock | --unlock] [--force] [--rm] [--board ID] [--json]"
                            );
                            return Ok(0);
                        }
                        "--board" => {
                            board = Some(next_str(&mut args, "--board")?);
                            continue;
                        }
                        "--from" => {
                            from = Some(member_name(&next_str(&mut args, "--from")?)?);
                            continue;
                        }
                        "--to" => {
                            let raw = next_str(&mut args, "--to")?;
                            for part in raw.split(',') {
                                if !part.trim().is_empty() {
                                    to.push(member_name(part)?);
                                }
                            }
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
                        "--epoch" => {
                            epoch = Some(parse_seq(&next_str(&mut args, "--epoch")?, "--epoch")?);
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
                            return Err(invalid(format!("unknown option for `board task`: {s}")));
                        }
                        _ => {}
                    }
                }
                if body.is_none() {
                    body = Some(s.into_owned());
                } else {
                    return Err(invalid(
                        "unexpected extra positional argument to `board task`",
                    ));
                }
            }
            if remove && (body.is_some() || file.is_some() || lock.is_some() || !to.is_empty()) {
                return Err(invalid(
                    "--rm cannot be combined with body, --file, --lock/--unlock, or --to",
                ));
            }
            if body.is_some() && file.is_some() {
                return Err(invalid("pass at most one of positional BODY or --file"));
            }
            let resolved_body = if remove {
                None
            } else if let Some(path) = file {
                Some(read_body_from_file(Path::new(&path))?)
            } else if let Some(inline) = body {
                Some(inline)
            } else if !io::stdin().is_terminal() {
                let piped = read_body_from_stdin()?;
                if piped.is_empty() {
                    if lock.is_some() || !to.is_empty() {
                        None
                    } else {
                        return Err(invalid(
                            "stdin body is empty; pass BODY, --file PATH, or --rm",
                        ));
                    }
                } else {
                    Some(piped)
                }
            } else if lock.is_some() || !to.is_empty() {
                None
            } else {
                return Err(invalid(
                    "provide BODY as an argument, via --file PATH, via stdin, or pass --rm",
                ));
            };
            if force && env_session_id().is_some() {
                return Err(Error::new(
                    ErrorKind::PermissionDenied,
                    "agent terminals cannot use --force on the task; ask the human",
                ));
            }
            let mut client = connect()?;
            let actor = resolve_actor_with_pty_lock(&mut client, from, true)?;
            let board_id = resolve_board_id(board)?;
            let res = client.board_task_at(
                board_id,
                epoch,
                BoardTaskOp {
                    remove,
                    body: resolved_body,
                    actor,
                    session_id: env_session_id(),
                    expect_rev,
                    lock,
                    force,
                    to,
                },
            )?;
            if json {
                println!("{}", serde_json::to_string(&res)?);
            } else if res.removed {
                println!("removed task (board rev {})", res.board_rev);
            } else if let Some(task) = &res.task {
                let lock_tag = if task.locked { " [locked]" } else { "" };
                if let Some(seq) = res.posted_seq {
                    println!("saved task (rev {}{lock_tag}, dispatched #{seq})", task.rev);
                } else {
                    println!("saved task (rev {}{lock_tag})", task.rev);
                }
                print_unknown_recipients_warning(&res.unknown_recipients, &res.active_members);
                print_not_waiting_recipients_warning(
                    &res.not_waiting_recipients,
                    &res.waiting_members,
                );
            }
            Ok(0)
        }
        "ack" => {
            let mut seqs = Vec::new();
            let mut board = None;
            let mut epoch = None;
            let mut json = false;
            while let Some(arg) = args.next() {
                let s = arg.to_string_lossy();
                match s.as_ref() {
                    "-h" | "--help" => {
                        println!("usage: retty board ack SEQ... [--board ID] [--json]");
                        return Ok(0);
                    }
                    "--board" => board = Some(next_str(&mut args, "--board")?),
                    "--epoch" => {
                        epoch = Some(parse_seq(&next_str(&mut args, "--epoch")?, "--epoch")?)
                    }
                    "--json" => json = true,
                    _ if s.starts_with('-') => {
                        return Err(invalid(format!("unknown option for `board ack`: {s}")));
                    }
                    _ => seqs.push(parse_seq(&s, "ack")?),
                }
            }
            if seqs.is_empty() {
                return Err(invalid("board ack requires a list of message numbers"));
            }
            let board = resolve_board_id(board)?;
            let mut client = connect()?;
            let (reader, session_id) = reader_identity(&mut client, &board, None)?;
            crate::handles::normalize_handle(&reader)
                .map_err(|_| invalid("board ack requires this terminal's own handle"))?;
            // Before the first reset the post numbers have never been reused.
            // Afterwards only the caller knows which round they actually read.
            if epoch.is_none()
                && client
                    .board_show(board.clone(), Some(0), false, false)?
                    .epoch
                    != 0
            {
                return Err(invalid(
                    "board was reset or archived; use --epoch N from the inbox or wait result you read",
                ));
            }
            let requested = seqs.len();
            let updated = client.board_ack_for_session(
                board.clone(),
                reader.clone(),
                session_id,
                epoch.unwrap_or(0),
                seqs,
            )?;
            if json {
                println!(
                    "{}",
                    serde_json::json!({"board_id":board,"reader":reader,"epoch":epoch.unwrap_or(0),"updated":updated})
                );
            } else {
                println!("@{reader} marked {} new messages read", updated.len());
                if updated.len() < requested {
                    println!("Only distinct unread posts addressed to @{reader} or @all count.");
                }
            }
            Ok(0)
        }
        "read" | "inbox" => {
            let inbox = sub_str == "inbox";
            let mut board: Option<String> = None;
            let mut query = BoardReadQuery::default();
            let mut json = false;
            while let Some(arg) = args.next() {
                let s = arg.to_string_lossy();
                match s.as_ref() {
                    "-h" | "--help" if inbox => {
                        println!(
                            "usage: retty board inbox [--for NAME] [--unread] [--before SEQ | --after SEQ] [--limit N] [--index] [--board ID] [--json]"
                        );
                        return Ok(0);
                    }
                    "--unread" if inbox => query.unread_only = true,
                    "--for" if inbox => {
                        query.inbox_for = Some(member_name(&next_str(&mut args, "--for")?)?)
                    }
                    "-h" | "--help" => {
                        println!(
                            "usage: retty board read [SEQ|START..END] [--before SEQ | --after SEQ | --chain SEQ | --task] [--archive ID] [--limit N] [--index] [--board ID] [--json]"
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
                    "--chain" if !inbox => {
                        query.chain = Some(parse_seq(&next_str(&mut args, "--chain")?, "--chain")?)
                    }
                    "--task" if !inbox => query.task = true,
                    "--archive" if !inbox => {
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
                    _ if inbox || s.starts_with('-') => {
                        return Err(invalid(format!(
                            "unknown option for `board {sub_str}`: {s}"
                        )));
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
            let mut client = connect()?;
            let session_id = if inbox {
                let (reader, id) = reader_identity(&mut client, &board_id, query.inbox_for.take())?;
                query.inbox_for = Some(reader);
                id
            } else if query.archive.is_none() && !query.task && !query.index_only {
                live_terminal(&mut client)
                    .filter(|s| s.workspace_id.as_deref().unwrap_or("default") == board_id)
                    .map(|s| s.id)
            } else {
                None
            };
            let res = client.board_read_for_session(board_id, query.clone(), session_id)?;
            if json {
                println!("{}", serde_json::to_string(&res)?);
            } else if let Some(task) = &res.task {
                print_task_block(task, "##", false);
            } else if res.messages.is_empty() {
                println!("(no matching messages; latest_seq: {})", res.latest_seq);
            } else {
                for m in &res.messages {
                    if let Some(body) = &m.body {
                        print_message_full(FullMessage {
                            seq: m.seq,
                            from: &m.from,
                            to: &m.to,
                            reply_to: m.reply_to,
                            refs: &m.refs,
                            read_by: &m.read_by,
                            summary: &m.summary,
                            body,
                        });
                    } else {
                        print_message_index_line(m);
                    }
                }
                if res.has_more {
                    if inbox {
                        let cursor = if query.after.is_some() {
                            "--after"
                        } else {
                            "--before"
                        };
                        let item = if query.after.is_some() {
                            res.messages.last()
                        } else {
                            res.messages.first()
                        };
                        if let Some(m) = item {
                            let reader = query.inbox_for.as_deref().unwrap_or_default();
                            let unread = if query.unread_only { " --unread" } else { "" };
                            println!(
                                "... more inbox posts: retty board inbox --for {reader}{unread} {cursor} {} --index",
                                m.seq
                            );
                        }
                    } else if query.before.is_some()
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
                                "usage: retty board search [QUERY...] [--from NAME] [--to NAME] [--ref SUBSTR] [--in all|task|messages] [--archive ID] [--limit N] [--board ID] [--json]"
                            );
                            return Ok(0);
                        }
                        "--board" => {
                            board = Some(next_str(&mut args, "--board")?);
                            continue;
                        }
                        "--from" => {
                            query.from = Some(member_name(&next_str(&mut args, "--from")?)?);
                            continue;
                        }
                        "--to" => {
                            query.to = Some(member_name(&next_str(&mut args, "--to")?)?);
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
                if let Some(t) = &res.task_hit {
                    let lock = if t.locked { " · locked" } else { "" };
                    println!(
                        "- task (rev {} · by {}{lock}): {}",
                        t.rev, t.updated_by, t.snippet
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
                        "- #{} [{} -> {}]{reply}{refs} — {} ({}B)",
                        m.seq,
                        m.from,
                        format_recipients(&m.to),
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
        "post" => {
            let mut board: Option<String> = None;
            let mut from: Option<String> = None;
            let mut to: Vec<String> = Vec::new();
            let mut reply_to: Option<u64> = None;
            let mut epoch = None;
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
                            "usage: retty board post [--to NAME[,...]] [--from NAME] [--reply-to SEQ] [--ref PATH:LINE|#SEQ]... [--summary TEXT] [--body TEXT | --file PATH] [--board ID] [--json]"
                        );
                        return Ok(0);
                    }
                    "--board" => board = Some(next_str(&mut args, "--board")?),
                    "--from" => from = Some(member_name(&next_str(&mut args, "--from")?)?),
                    "--to" => {
                        let raw = next_str(&mut args, "--to")?;
                        for part in raw.split(',') {
                            if !part.trim().is_empty() {
                                to.push(member_name(part)?);
                            }
                        }
                    }
                    "--reply-to" => {
                        reply_to = Some(parse_seq(
                            &next_str(&mut args, "--reply-to")?,
                            "--reply-to",
                        )?);
                    }
                    "--epoch" => {
                        epoch = Some(parse_seq(&next_str(&mut args, "--epoch")?, "--epoch")?)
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
            let from = resolve_actor_with_pty_lock(&mut client, from, false)?;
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
            let res = client.board_post_at(
                board_id,
                epoch,
                BoardPostRequest {
                    from,
                    session_id: env_session_id(),
                    to,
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
                    "#{} posted [{} -> {}]: {}",
                    res.message.seq,
                    res.message.from,
                    format_recipients(&res.message.to),
                    res.message.summary
                );
                if res.lifecycle == BoardLifecycle::Paused {
                    println!("note: board is currently paused");
                }
                print_unknown_recipients_warning(&res.unknown_recipients, &res.active_members);
                print_not_waiting_recipients_warning(
                    &res.not_waiting_recipients,
                    &res.waiting_members,
                );
            }
            Ok(0)
        }
        "wait" => {
            let mut board: Option<String> = None;
            let mut recipient: Option<String> = None;
            let mut after: Option<u64> = None;
            let mut epoch: Option<u64> = None;
            let mut timeout_secs = DEFAULT_WAIT_TIMEOUT_SECS;
            let mut include_task = false;
            let mut follow = false;
            let mut json = false;
            while let Some(arg) = args.next() {
                let s = arg.to_string_lossy();
                match s.as_ref() {
                    "-h" | "--help" => {
                        println!(
                            "usage: retty board wait [--for NAME] [--after SEQ] [--timeout SECS] [--include-task] [-f|--follow] [--board ID] [--json]"
                        );
                        return Ok(0);
                    }
                    "--board" => board = Some(next_str(&mut args, "--board")?),
                    "--for" => {
                        let raw = next_str(&mut args, "--for")?;
                        recipient = Some(if raw.trim() == "*" {
                            "*".to_owned()
                        } else {
                            member_name(&raw)?
                        });
                    }
                    "--after" => {
                        after = Some(parse_seq(&next_str(&mut args, "--after")?, "--after")?)
                    }
                    "--epoch" => {
                        epoch = Some(parse_seq(&next_str(&mut args, "--epoch")?, "--epoch")?)
                    }
                    "--timeout" => {
                        let raw = next_str(&mut args, "--timeout")?;
                        timeout_secs = raw
                            .parse::<u64>()
                            .map_err(|_| invalid("--timeout requires a positive integer"))?;
                    }
                    "--include-task" => include_task = true,
                    "-f" | "--follow" => follow = true,
                    "--json" => json = true,
                    _ => return Err(invalid(format!("unknown option for `board wait`: {s}"))),
                }
            }
            if follow && timeout_secs == 0 {
                return Err(invalid(
                    "--follow requires --timeout >= 1 (blocking wait; polling is disabled)",
                ));
            }
            let mut client = connect()?;
            let board_id = resolve_board_id(board)?;
            let (recipient, session_id) = reader_identity(&mut client, &board_id, recipient)?;
            let unread_mode = after.is_none() && crate::board::is_agent_reader(&recipient);
            if follow {
                let mut cursor = after;
                let mut wait_epoch = epoch;
                let unread_follow = unread_mode && epoch.is_none() && !include_task;
                loop {
                    let res = client.board_wait_for_session(
                        board_id.clone(),
                        BoardWaitRequest {
                            recipient: recipient.clone(),
                            after: cursor,
                            epoch: wait_epoch,
                            timeout_secs,
                            include_task,
                        },
                        session_id,
                    )?;
                    if !unread_follow {
                        wait_epoch = Some(res.epoch);
                        // Re-anchor to 0 on an active epoch reset (clear/archive) so messages
                        // posted immediately after the reset are never skipped.
                        cursor = if res.reason == BoardWaitReason::LifecycleChanged
                            && res.lifecycle == BoardLifecycle::Active
                        {
                            Some(0)
                        } else {
                            Some(res.latest_seq)
                        };
                    }
                    if res.reason == BoardWaitReason::Timeout {
                        if res.lifecycle == BoardLifecycle::Done {
                            return Ok(0);
                        }
                        continue;
                    }
                    if let Err(err) = print_follow_event(&res, json) {
                        if err.kind() == ErrorKind::BrokenPipe {
                            return Ok(0);
                        }
                        return Err(err);
                    }
                    if res.lifecycle == BoardLifecycle::Done {
                        return Ok(0);
                    }
                }
            }
            let res = client.board_wait_for_session(
                board_id,
                BoardWaitRequest {
                    recipient: recipient.clone(),
                    after,
                    epoch,
                    timeout_secs,
                    include_task,
                },
                session_id,
            )?;
            print_wait_result(&recipient, &res, unread_mode, json)?;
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
            let snap = connect()?.board_show_archive(board_id, Some(0), false, false, None)?;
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
            let mut format = "md".to_owned();
            let mut output: Option<String> = None;
            while let Some(arg) = args.next() {
                let s = arg.to_string_lossy();
                match s.as_ref() {
                    "-h" | "--help" => {
                        println!(
                            "usage: retty board export [--archive ID] [--format md|json] [-o|--output FILE] [--board ID]"
                        );
                        return Ok(0);
                    }
                    "--board" => board = Some(next_str(&mut args, "--board")?),
                    "--archive" => {
                        let id = next_str(&mut args, "--archive")?;
                        check_archive_id(&id)?;
                        archive = Some(id);
                    }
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
            let snap = connect()?.board_export_snapshot(board_id.clone(), archive.clone())?;
            let rendered = if format == "json" {
                format!("{}\n", serde_json::to_string_pretty(&snap)?)
            } else {
                render_board_markdown(&snap)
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
        action @ ("pause" | "resume" | "done" | "clear" | "delete" | "archive") => {
            let mut board: Option<String> = None;
            let mut from: Option<String> = None;
            let mut reason: Option<String> = None;
            let mut label: Option<String> = None;
            let mut list_archives = false;
            let mut delete_archive: Option<String> = None;
            let mut keep_locked = false;
            let mut target_seq: Option<u64> = None;
            let mut json = false;
            while let Some(arg) = args.next() {
                let s = arg.to_string_lossy();
                match s.as_ref() {
                    "-h" | "--help" => {
                        println!(
                            "usage: retty board {action} [--board ID] [--from NAME] [--reason TEXT | --label NAME | --keep-locked | --list | --delete ID | SEQ] [--json]"
                        );
                        return Ok(0);
                    }
                    "--board" => board = Some(next_str(&mut args, "--board")?),
                    "--from" => from = Some(member_name(&next_str(&mut args, "--from")?)?),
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
                let snap = connect()?.board_show_archive(board_id, Some(0), false, false, None)?;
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
            if env_session_id().is_some() && matches!(action, "clear" | "delete" | "archive") {
                return Err(Error::new(
                    ErrorKind::PermissionDenied,
                    format!("agent terminals cannot run `retty board {action}`; ask the human"),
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
                _ => unreachable!(),
            };
            let mut client = connect()?;
            let actor = resolve_actor_with_pty_lock(&mut client, from, true)?;
            let board_id = resolve_board_id(board)?;
            let res = client.board_control(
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
            } else {
                println!("board {} is now {}", res.board_id, res.lifecycle.as_str());
            }
            Ok(0)
        }
        "tail" => {
            let mut board: Option<String> = None;
            let mut tail: Option<usize> = None;
            let mut follow = false;
            let mut include_task = false;
            while let Some(arg) = args.next() {
                let s = arg.to_string_lossy();
                match s.as_ref() {
                    "-h" | "--help" => {
                        println!(
                            "usage: retty board tail [-f|--follow] [--tail N] [--include-task] [--board ID]"
                        );
                        return Ok(0);
                    }
                    "-f" | "--follow" => follow = true,
                    "--include-task" => include_task = true,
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
            let snap = client.board_show(board_id.clone(), tail, false, true)?;
            print_snapshot(&snap, true, false);
            io::stdout().flush()?;
            if !follow || snap.lifecycle == BoardLifecycle::Done {
                return Ok(0);
            }
            let mut cursor = snap.latest_seq;
            let mut last_lifecycle = snap.lifecycle;
            let mut last_epoch = snap.epoch;
            loop {
                let res = client.board_wait(
                    board_id.clone(),
                    BoardWaitRequest {
                        recipient: WILDCARD_RECIPIENT.to_owned(),
                        after: Some(cursor),
                        epoch: Some(last_epoch),
                        timeout_secs: DEFAULT_WAIT_TIMEOUT_SECS,
                        include_task,
                    },
                )?;
                if res.reason == BoardWaitReason::Timeout {
                    last_epoch = res.epoch;
                    if res.lifecycle == BoardLifecycle::Done {
                        break;
                    }
                    continue;
                }
                if res.reason == BoardWaitReason::LifecycleChanged
                    && res.lifecycle == BoardLifecycle::Active
                {
                    if res.epoch != last_epoch {
                        println!("--- board reset (seq: {}) ---", res.latest_seq);
                        last_epoch = res.epoch;
                    }
                    cursor = 0;
                    io::stdout().flush()?;
                    continue;
                }
                last_epoch = res.epoch;
                if res.task_changed {
                    println!("--- task updated (seq: {}) ---", res.latest_seq);
                }
                if !res.messages.is_empty() {
                    print_wait_messages(&res.messages);
                }
                cursor = res.latest_seq;
                if res.reason == BoardWaitReason::LifecycleChanged
                    && res.lifecycle != last_lifecycle
                {
                    println!(
                        "--- board lifecycle: {} (seq: {}) ---",
                        res.lifecycle.as_str(),
                        res.latest_seq
                    );
                    last_lifecycle = res.lifecycle;
                }
                io::stdout().flush()?;
                if res.lifecycle == BoardLifecycle::Done {
                    break;
                }
            }
            Ok(0)
        }
        other => Err(invalid(format!(
            "unknown `retty board` subcommand: {other}\n\n{BOARD_HELP}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_git_branch_reads_standard_worktree_and_detached_head() {
        // Standard .git directory
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("a/b/c");
        fs::create_dir_all(&nested).unwrap();
        fs::create_dir_all(dir.path().join(".git")).unwrap();
        fs::write(
            dir.path().join(".git/HEAD"),
            "ref: refs/heads/feat/wave-3a\n",
        )
        .unwrap();
        assert_eq!(detect_git_branch(&nested).as_deref(), Some("feat/wave-3a"));

        // Detached HEAD returns short 8-char SHA
        fs::write(
            dir.path().join(".git/HEAD"),
            "0123456789abcdef0123456789abcdef01234567\n",
        )
        .unwrap();
        assert_eq!(detect_git_branch(&nested).as_deref(), Some("01234567"));

        // Git worktree `.git` file pointing to external gitdir
        let wt = tempfile::tempdir().unwrap();
        let gitdir = tempfile::tempdir().unwrap();
        fs::write(gitdir.path().join("HEAD"), "ref: refs/heads/swarm-branch\n").unwrap();
        fs::write(
            wt.path().join(".git"),
            format!("gitdir: {}\n", gitdir.path().display()),
        )
        .unwrap();
        let sub = wt.path().join("daemon/src");
        fs::create_dir_all(&sub).unwrap();
        assert_eq!(detect_git_branch(&sub).as_deref(), Some("swarm-branch"));
    }
}
