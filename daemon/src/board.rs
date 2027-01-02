//! Workspace-scoped, single-writer Blackboard engine for multi-agent collaboration.
//!
//! Each workspace owns one active board under `<socket>.boards/<board_id>/board.json`
//! (compact JSON base snapshot) plus an append-only CRC32-framed `board.wal` for
//! incremental mutations and immutable snapshots under `archives/`. All writes flow
//! through [`BoardStore`]: snapshots use atomic temp-file + `fsync` + rename +
//! parent-dir `fsync`, and WAL appends use `sync_data()`. Corrupted `board.json` or
//! `board.wal` files enter `corrupt_blocked` and refuse mutations without overwriting
//! original bytes.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::watch;

pub const BROADCAST_RECIPIENT: &str = "all";
pub const WILDCARD_RECIPIENT: &str = "*";

pub const MAX_BODY_BYTES: usize = 32 * 1024;
pub const MAX_SUMMARY_BYTES: usize = 240;
pub const MAX_REFS_PER_MSG: usize = 16;
pub const MAX_REF_BYTES: usize = 256;
pub const MAX_TO_RECIPIENTS: usize = 16;
const MAX_READERS_PER_MESSAGE: usize = 128;
pub const MAX_MESSAGES_PER_BOARD: usize = 2_000;
pub const MAX_BOARDS: usize = 128;
pub const DEFAULT_SHOW_TAIL: usize = 10;
pub const DEFAULT_READ_LIMIT: usize = 20;
pub const MAX_QUERY_LIMIT: usize = 100;
pub const DEFAULT_WAIT_TIMEOUT_SECS: u64 = 300;
pub const MAX_WAIT_TIMEOUT_SECS: u64 = 1800;
pub const DEFAULT_UNPICKED_ESCALATION_SECS: u64 = 60;
const MAX_LIVE_EVENT_BUFFER: usize = 64;

const BOARD_SCHEMA_VERSION: u32 = 2;
const WAL_SCHEMA_VERSION: u32 = 1;
const WAL_MAGIC: [u8; 4] = *b"BWL1";
const WAL_HEADER_LEN: usize = 16;
const MAX_WAL_RECORD_BYTES: usize = 512 * 1024;
const MAX_WAL_FILE_BYTES: u64 = 16 * 1024 * 1024;
const WAL_COMPACT_MAX_BYTES: u64 = 256 * 1024;
const WAL_COMPACT_MAX_RECORDS: usize = 256;
const RECEIPT_FLUSH_DELAY: Duration = Duration::from_millis(25);
const RECEIPT_FLUSH_MAX_PENDING: usize = 128;
const MAX_BOARD_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_BOARD_SERIALIZED_BYTES: usize = 12 * 1024 * 1024;
/// Preserved for validating legacy/archived boards that recorded lifecycle/config audit events.
const MAX_SYSTEM_AUDIT_HEADROOM: usize = 128;
const MAX_REASON_BYTES: usize = 160;
const MAX_SEARCH_TEXT_BYTES: usize = 512;
const MAX_SEARCH_TERMS: usize = 16;
const MAX_WAIT_BATCH_MESSAGES: usize = 50;
const MAX_WAIT_BATCH_BYTES: usize = 2 * 1024 * 1024;
const SNIPPET_MAX_CHARS: usize = 180;

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

const CRC32_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0u32;
    while i < 256 {
        let mut crc = i;
        let mut j = 0;
        while j < 8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
            j += 1;
        }
        table[i as usize] = crc;
        i += 1;
    }
    table
};

fn crc32_update(mut crc: u32, data: &[u8]) -> u32 {
    for &b in data {
        crc = CRC32_TABLE[((crc ^ u32::from(b)) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc
}

fn crc32_header(header_prefix: &[u8; 8]) -> u32 {
    !crc32_update(0xFFFF_FFFF, header_prefix)
}

fn crc32_frame(header_prefix: &[u8; 8], payload: &[u8]) -> u32 {
    let crc = crc32_update(0xFFFF_FFFF, header_prefix);
    !crc32_update(crc, payload)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoardLifecycle {
    #[default]
    Active,
    Paused,
    Done,
}

impl BoardLifecycle {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused => "paused",
            Self::Done => "done",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardTask {
    pub body: String,
    pub rev: u64,
    pub updated_at: u64,
    pub updated_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardMessage {
    pub seq: u64,
    pub ts: u64,
    pub from: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default)]
    pub to: Vec<String>,
    /// Bind direct mentions to the PTY that owned the address at publication.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub recipient_sessions: BTreeMap<String, crate::SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refs: Vec<String>,
    pub summary: String,
    #[serde(default)]
    pub body: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read_by: Vec<String>,
    /// Receipt index to session. Two successive owners of a name can each
    /// acknowledge the same broadcast, while a renamed PTY can do so only once.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    read_sessions: BTreeMap<usize, crate::SessionId>,
}

fn is_human(name: &str) -> bool {
    name.eq_ignore_ascii_case("human")
}

fn target_matches(to: &[String], recipient: &str) -> bool {
    // `@all` broadcasts to agents only; `human` must be mentioned explicitly.
    let broadcast_applies = !is_human(recipient);
    to.iter().any(|t| {
        t.eq_ignore_ascii_case(recipient)
            || (broadcast_applies && t.eq_ignore_ascii_case(BROADCAST_RECIPIENT))
    })
}

fn addressed_to(from: &str, to: &[String], recipient: &str) -> bool {
    !from.eq_ignore_ascii_case(recipient) && target_matches(to, recipient)
}

impl BoardMessage {
    fn in_inbox(&self, recipient: &str) -> bool {
        addressed_to(&self.from, &self.to, recipient)
    }

    fn addressed_as<'a>(&'a self, reader: Reader<'a>) -> Option<&'a str> {
        let Some(id) = reader.session else {
            return addressed_to(&self.from, &self.to, reader.name).then_some(reader.name);
        };
        // A new holder of an author's old name can still read the public
        // broadcasts. A renamed author cannot receive their own broadcasts.
        let own = self
            .session_id
            .as_deref()
            .and_then(|s| s.parse::<crate::SessionId>().ok())
            .map_or_else(
                || self.from.eq_ignore_ascii_case(reader.name),
                |author| author == id,
            );
        if own {
            return None;
        }
        if let Some((name, _)) = self.recipient_sessions.iter().find(|(_, sid)| **sid == id) {
            return Some(name);
        }
        let broadcast_applies = !is_human(reader.name);
        self.to
            .iter()
            .any(|name| {
                (broadcast_applies && name.eq_ignore_ascii_case(BROADCAST_RECIPIENT))
                    || (name.eq_ignore_ascii_case(reader.name)
                        && !self.recipient_sessions.contains_key(name))
            })
            .then_some(reader.name)
    }

    fn read_by_member(&self, reader: Reader<'_>) -> bool {
        self.read_by.iter().enumerate().any(|(i, name)| {
            match (reader.session, self.read_sessions.get(&i)) {
                (Some(id), Some(bound)) => id == *bound,
                _ => name.eq_ignore_ascii_case(reader.name),
            }
        })
    }

    fn check_read_receipt(
        &self,
        reader: Reader<'_>,
        reserved: usize,
    ) -> io::Result<Option<WalReceipt>> {
        if self.read_by_member(reader) {
            return Ok(None);
        }
        let Some(address) = self.addressed_as(reader).map(str::to_owned) else {
            return Ok(None);
        };
        if self.read_by.len().saturating_add(reserved) >= MAX_READERS_PER_MESSAGE {
            return Err(io::Error::new(
                io::ErrorKind::ResourceBusy,
                format!("message #{} has reached its read receipt limit", self.seq),
            ));
        }
        Ok(Some(WalReceipt {
            seq: self.seq,
            address,
            session: reader.session,
        }))
    }

    fn apply_wal_receipt(&mut self, rcpt: &WalReceipt) -> io::Result<bool> {
        let reader = Reader {
            name: &rcpt.address,
            session: rcpt.session,
        };
        if self.read_by_member(reader) {
            return Ok(false);
        }
        if self.read_by.len() >= MAX_READERS_PER_MESSAGE {
            return Err(invalid_data("WAL receipt exceeds reader limit"));
        }
        if let Some(id) = rcpt.session {
            self.read_sessions.insert(self.read_by.len(), id);
        }
        self.read_by.push(rcpt.address.clone());
        Ok(true)
    }

    /// Passively record an agent read receipt on delivery without ever failing
    /// delivery when the receipt list is already at capacity.
    fn record_read_passive_bounded(
        &mut self,
        reader: Reader<'_>,
        reserved: usize,
    ) -> Option<String> {
        if self.read_by_member(reader)
            || self.read_by.len().saturating_add(reserved) >= MAX_READERS_PER_MESSAGE
        {
            return None;
        }
        let address = self.addressed_as(reader)?.to_owned();
        if let Some(id) = reader.session {
            self.read_sessions.insert(self.read_by.len(), id);
        }
        self.read_by.push(address.clone());
        Some(address)
    }
}

/// Compact or full message projection returned by `show` and `read`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardMessageView {
    pub seq: u64,
    pub ts: u64,
    pub from: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default)]
    pub to: Vec<String>,
    /// Bind direct mentions to the PTY that owned the address at publication.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub recipient_sessions: BTreeMap<String, crate::SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refs: Vec<String>,
    pub summary: String,
    pub body_bytes: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read_by: Vec<String>,
}

impl BoardMessageView {
    pub fn is_system_event(&self) -> bool {
        self.to.is_empty()
            && self.body_bytes == 0
            && self.refs.iter().any(|r| {
                matches!(
                    r.as_str(),
                    "lifecycle:paused"
                        | "lifecycle:resumed"
                        | "lifecycle:done"
                        | "config:max_rounds"
                )
            })
    }

    pub fn in_inbox(&self, recipient: &str) -> bool {
        addressed_to(&self.from, &self.to, recipient)
    }

    pub fn unread_for(&self, recipient: &str) -> bool {
        self.in_inbox(recipient)
            && !self
                .read_by
                .iter()
                .any(|s| s.eq_ignore_ascii_case(recipient))
    }

    fn from_message(msg: &BoardMessage, include_body: bool) -> Self {
        Self {
            seq: msg.seq,
            ts: msg.ts,
            from: msg.from.clone(),
            session_id: msg.session_id.clone(),
            to: msg.to.clone(),
            recipient_sessions: msg.recipient_sessions.clone(),
            reply_to: msg.reply_to,
            refs: msg.refs.clone(),
            summary: msg.summary.clone(),
            body_bytes: msg.body.len(),
            body: include_body.then(|| msg.body.clone()),
            read_by: msg.read_by.clone(),
        }
    }
}

/// A terminal reports its own work independently of the transport's wait state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoardActivity {
    #[default]
    Working,
    Blocked,
    Review,
    Done,
    Idle,
}

impl BoardActivity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::Blocked => "blocked",
            Self::Review => "review",
            Self::Done => "done",
            Self::Idle => "idle",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardMemberStatus {
    pub agent: String,
    pub task: String,
    #[serde(default)]
    pub state: BoardActivity,
}

impl BoardMemberStatus {
    pub(crate) fn validate(&self) -> io::Result<()> {
        for (label, text, limit) in [("agent", &self.agent, 80), ("task", &self.task, 512)] {
            if text.trim().is_empty() || text.len() > limit || text.chars().any(char::is_control) {
                return Err(invalid_input(format!(
                    "{label} must be a nonempty single line of at most {limit} bytes"
                )));
            }
        }
        Ok(())
    }
}

/// Live terminal/agent participant visible on a Workspace Blackboard roster.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardMember {
    pub handle: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// True when this handle currently has an active `retty board wait` parked on the daemon.
    #[serde(default)]
    pub waiting: bool,
    /// True when the backing PTY session is running on this daemon.
    #[serde(default)]
    pub online: bool,
    /// Current working directory of the backing PTY session (from `SessionInfo.cwd`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Optional self-reported working scope (from `retty board status --scope`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// Optional git branch detected cheaply from `.git/HEAD` on `retty board status`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<BoardMemberStatus>,
}

pub(crate) fn validate_member_context(scope: Option<&str>, branch: Option<&str>) -> io::Result<()> {
    for (label, value, limit) in [("scope", scope, 256), ("branch", branch, 128)] {
        if let Some(text) = value
            && (text.trim().is_empty() || text.len() > limit || text.chars().any(char::is_control))
        {
            return Err(invalid_input(format!(
                "{label} must be a nonempty single line of at most {limit} bytes"
            )));
        }
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardSnapshot {
    pub board_id: String,
    /// Cursor for the live board. Immutable archives use zero and have no observers.
    pub live_revision: u64,
    /// Derived over the entire round, even when the inspector requested a short tail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub human_unread: Option<usize>,
    /// Changes on reset/archive, when old message numbers can be reused.
    pub epoch: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive: Option<String>,
    pub lifecycle: BoardLifecycle,
    pub latest_seq: u64,
    pub total_messages: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<BoardTask>,
    #[serde(default)]
    pub messages: Vec<BoardMessageView>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub archives: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<BoardMember>,
}

fn push_message_markdown(out: &mut String, msg: &BoardMessageView) {
    use std::fmt::Write as _;
    let recipients = if msg.to.is_empty() {
        "-".to_owned()
    } else {
        msg.to.join(", ")
    };
    let reply = msg
        .reply_to
        .map(|r| format!(" (re:#{r})"))
        .unwrap_or_default();
    let _ = writeln!(
        out,
        "### #{} [{} -> {}]{reply} — {}\n",
        msg.seq, msg.from, recipients, msg.summary
    );
    if !msg.refs.is_empty() {
        let _ = writeln!(out, "- Refs: `{}`\n", msg.refs.join("`, `"));
    }
    if let Some(body) = msg.body.as_deref().map(str::trim).filter(|b| !b.is_empty()) {
        out.push_str(body);
        out.push_str("\n\n");
    }
}

/// Renders a live or archived [`BoardSnapshot`] into clean, portable Markdown.
pub fn render_board_markdown(snapshot: &BoardSnapshot) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    match snapshot.archive.as_deref() {
        Some(archive_id) => {
            let _ = writeln!(
                out,
                "# Blackboard Archive: {} ({archive_id})\n",
                snapshot.board_id
            );
        }
        None => {
            let _ = writeln!(out, "# Blackboard: {}\n", snapshot.board_id);
        }
    }
    let _ = writeln!(
        out,
        "> Status: `{}` | Messages: {} | Latest seq: #{}\n",
        snapshot.lifecycle.as_str(),
        snapshot.total_messages,
        snapshot.latest_seq
    );

    if let Some(task) = &snapshot.task {
        let lock = if task.locked { " · locked" } else { "" };
        let _ = writeln!(
            out,
            "## Task (rev {} · by {}{lock})\n\n{}\n",
            task.rev,
            task.updated_by,
            task.body.trim()
        );
    }
    out.push_str("## Timeline\n\n");
    if snapshot.messages.is_empty() {
        out.push_str("_No messages recorded._\n");
    } else {
        for msg in &snapshot.messages {
            push_message_markdown(&mut out, msg);
        }
    }
    out.trim_end().to_owned() + "\n"
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoardReadQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<(u64, u64)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chain: Option<u64>,
    #[serde(default)]
    pub task: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    #[serde(default)]
    pub index_only: bool,
    /// Select direct mentions (plus `@all` broadcasts for agents) before applying pagination.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inbox_for: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unread_only: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardReadResult {
    pub board_id: String,
    #[serde(default)]
    pub epoch: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive: Option<String>,
    pub lifecycle: BoardLifecycle,
    pub latest_seq: u64,
    pub total_messages: usize,
    pub has_more: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<BoardTask>,
    #[serde(default)]
    pub messages: Vec<BoardMessageView>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoardSearchScope {
    #[default]
    All,
    Task,
    Messages,
}

impl BoardSearchScope {
    pub fn parse(raw: &str) -> io::Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "all" => Ok(Self::All),
            "task" => Ok(Self::Task),
            "messages" | "message" | "stream" => Ok(Self::Messages),
            _ => Err(invalid_input(
                "invalid --in scope: expected all, task, or messages",
            )),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoardSearchQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ref_filter: Option<String>,
    #[serde(default)]
    pub scope: BoardSearchScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardTaskHit {
    pub rev: u64,
    pub updated_by: String,
    pub locked: bool,
    pub snippet: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardMessageHit {
    pub seq: u64,
    pub ts: u64,
    pub from: String,
    #[serde(default)]
    pub to: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refs: Vec<String>,
    pub summary: String,
    pub snippet: String,
    pub body_bytes: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardSearchResult {
    pub board_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive: Option<String>,
    pub latest_seq: u64,
    pub total_hits: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_hit: Option<BoardTaskHit>,
    #[serde(default)]
    pub message_hits: Vec<BoardMessageHit>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoardTaskOp {
    /// Empty saves silently. Otherwise the same transaction posts to these addresses.
    #[serde(default)]
    pub to: Vec<String>,
    #[serde(default)]
    pub remove: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    pub actor: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect_rev: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock: Option<bool>,
    #[serde(default)]
    pub force: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardTaskResult {
    pub board_id: String,
    pub removed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<BoardTask>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub posted_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unknown_recipients: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_waiting_recipients: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_members: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waiting_members: Vec<String>,
    pub board_rev: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoardPostRequest {
    pub from: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub to: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<u64>,
    #[serde(default)]
    pub refs: Vec<String>,
    pub summary: String,
    #[serde(default)]
    pub body: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardPostedResult {
    pub board_id: String,
    pub message: BoardMessage,
    pub lifecycle: BoardLifecycle,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unknown_recipients: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_waiting_recipients: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_members: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waiting_members: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardWaitRequest {
    pub recipient: String,
    /// Pair this with the previous latest_seq. A reset between calls may
    /// already have reused the same sequence number in a different round.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epoch: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<u64>,
    #[serde(default = "default_wait_timeout_secs")]
    pub timeout_secs: u64,
    #[serde(default)]
    pub include_task: bool,
}

fn default_wait_timeout_secs() -> u64 {
    DEFAULT_WAIT_TIMEOUT_SECS
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoardWaitReason {
    Messages,
    LifecycleChanged,
    Timeout,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardWaitResult {
    pub board_id: String,
    #[serde(default)]
    pub epoch: u64,
    pub reason: BoardWaitReason,
    pub lifecycle: BoardLifecycle,
    pub latest_seq: u64,
    #[serde(default)]
    pub has_more: bool,
    #[serde(default)]
    pub messages: Vec<BoardMessage>,
    pub task_changed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum BoardControlAction {
    Pause,
    Resume,
    Done,
    Clear {
        #[serde(default)]
        keep_locked: bool,
    },
    DeleteMessage {
        seq: u64,
    },
    Archive {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default)]
        keep_locked: bool,
    },
    DeleteArchive {
        archive: String,
    },
    /// Updates a live terminal session's handle without restarting its shell.
    SetHandle {
        target_session_id: String,
        handle: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardControlOp {
    #[serde(flatten)]
    pub action: BoardControlAction,
    pub actor: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardControlResult {
    pub board_id: String,
    pub lifecycle: BoardLifecycle,
    pub latest_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct PersistedBoard {
    version: u32,
    id: String,
    #[serde(default)]
    epoch: u64,
    #[serde(default)]
    lifecycle: BoardLifecycle,
    created_at: u64,
    updated_at: u64,
    next_seq: u64,
    board_rev: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    task: Option<BoardTask>,
    /// Last task update in the same cursor space as posts. Silent edits use
    /// a cursor too, so a listener can catch up after a gap between waits.
    task_seq: u64,
    #[serde(default)]
    messages: Vec<BoardMessage>,
}

impl PersistedBoard {
    fn empty(id: &str, now: u64) -> Self {
        Self {
            version: BOARD_SCHEMA_VERSION,
            id: id.to_owned(),
            epoch: 0,
            lifecycle: BoardLifecycle::Active,
            created_at: now,
            updated_at: now,
            next_seq: 1,
            board_rev: 0,
            task: None,
            task_seq: 0,
            messages: Vec::new(),
        }
    }

    fn latest_seq(&self) -> u64 {
        self.next_seq.saturating_sub(1)
    }

    fn validate(&self, expected_id: &str) -> io::Result<()> {
        check_board_version(self.version)?;
        if self.id != expected_id {
            return Err(invalid_data("board id mismatch in board.json"));
        }
        if self.next_seq == 0 || self.next_seq == u64::MAX || self.task_seq >= self.next_seq {
            return Err(invalid_data("invalid board cursor"));
        }
        if self.messages.len() > MAX_MESSAGES_PER_BOARD + MAX_SYSTEM_AUDIT_HEADROOM + 128 {
            return Err(invalid_data("board exceeds capacity limits"));
        }
        if let Some(task) = &self.task {
            if task.rev == 0 || task.rev > self.board_rev || task.body.trim().is_empty() {
                return Err(invalid_data("invalid task revision or body"));
            }
            check_reader(&task.updated_by).map_err(|_| invalid_data("invalid task author"))?;
            check_session_id(&task.session_id).map_err(|_| invalid_data("invalid task session"))?;
            check_body(&task.body).map_err(|_| invalid_data("task body exceeds limit"))?;
        }
        let mut prev_seq = 0u64;
        for msg in &self.messages {
            if msg.seq <= prev_seq || msg.seq >= self.next_seq {
                return Err(invalid_data("non-monotonic message sequence"));
            }
            check_summary(&msg.summary)
                .map_err(|_| invalid_data("invalid message summary in board.json"))?;
            check_body(&msg.body)
                .map_err(|_| invalid_data("message body exceeds limit in board.json"))?;
            let mut targets = HashSet::new();
            if msg.recipient_sessions.iter().any(|(name, id)| {
                !msg.to.contains(name)
                    || crate::handles::normalize_handle(name).as_ref() != Ok(name)
                    || !targets.insert(id)
            }) {
                return Err(invalid_data("invalid recipient bindings in board.json"));
            }
            let mut readers = HashSet::new();
            let mut sessions = HashSet::new();
            if msg.read_by.len() > MAX_READERS_PER_MESSAGE
                || msg
                    .read_sessions
                    .keys()
                    .any(|&idx| idx >= msg.read_by.len())
                || msg.read_by.iter().enumerate().any(|(idx, name)| {
                    let session = msg.read_sessions.get(&idx).copied();
                    // Boards persisted before `@all` became agent-only may still hold a
                    // `human` receipt on an older broadcast post. Keep them readable.
                    let legacy_human_broadcast = session.is_none()
                        && is_human(name)
                        && !is_human(&msg.from)
                        && msg
                            .to
                            .iter()
                            .any(|t| t.eq_ignore_ascii_case(BROADCAST_RECIPIENT));
                    check_reader(name).is_err()
                        || (!legacy_human_broadcast
                            && msg.addressed_as(Reader { name, session }) != Some(name.as_str()))
                        || match session {
                            Some(id) => is_human(name) || !sessions.insert(id),
                            None => !readers.insert(name.to_ascii_lowercase()),
                        }
                })
            {
                return Err(invalid_data("invalid read receipts in board.json"));
            }
            prev_seq = msg.seq;
        }
        Ok(())
    }

    /// Resuming a wait after reset must begin at zero even if a new task
    /// is already present. Returning the newest cursor would skip that post.
    fn reset_for_wait(&self, after: u64, epoch: u64) -> Option<BoardWaitResult> {
        (self.epoch != epoch || self.latest_seq() < after).then(|| BoardWaitResult {
            board_id: self.id.clone(),
            epoch: self.epoch,
            reason: BoardWaitReason::LifecycleChanged,
            lifecycle: self.lifecycle,
            latest_seq: 0,
            has_more: self.latest_seq() > 0,
            messages: Vec::new(),
            task_changed: false,
        })
    }
}

/// Only an immediately consecutive live event can be applied incrementally.
/// A slow observer always gets a fresh snapshot instead of a partial delta.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoardChange {
    Refresh,
    Members(Vec<BoardMember>),
    /// (post number, name at delivery, committed receipt count). The count
    /// distinguishes a repeated address from a delta already in a paged read.
    Receipts(Vec<(u64, String, usize)>),
}

/// Incremental delta pushed over a persistent Protocol 24 `BoardWatchStream`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoardStreamEvent {
    Refresh,
    Members(Vec<BoardMember>),
    Receipts(Vec<(u64, String, usize)>),
    MessageAppended(BoardMessageView),
    TaskUpdated {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task: Option<BoardTask>,
        latest_seq: u64,
    },
    LifecycleChanged(BoardLifecycle),
    MessageDeleted(u64),
}

/// Revision-stamped frame pushed over a persistent Protocol 24 `BoardWatchStream`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardWatchEvent {
    pub revision: u64,
    pub event: BoardStreamEvent,
}

/// Host-wide summary entry pushed over a persistent Protocol 24 `BoardWatchSummary` stream.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardSummaryEntry {
    pub board_id: String,
    pub human_unread: usize,
    pub latest_human_seq: u64,
    pub unpicked_count: usize,
    pub epoch: u64,
    pub lifecycle: BoardLifecycle,
    pub active_members: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct BoardSummaryDigest {
    human_unread: usize,
    latest_human_seq: u64,
    unpicked_count: usize,
    epoch: u64,
    lifecycle: BoardLifecycle,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MemberReport {
    status: BoardMemberStatus,
    scope: Option<String>,
    branch: Option<String>,
}

type LiveSender = watch::Sender<(u64, BoardChange)>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct WalReceipt {
    seq: u64,
    address: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session: Option<crate::SessionId>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "task_change", rename_all = "snake_case")]
enum WalTaskChange {
    Unchanged,
    Set { task: BoardTask },
    Remove,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum WalOp {
    Post {
        message: BoardMessage,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_receipt: Option<WalReceipt>,
    },
    Task {
        #[serde(flatten)]
        task_change: WalTaskChange,
        task_seq: u64,
        next_seq: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<BoardMessage>,
    },
    Receipts {
        receipts: Vec<WalReceipt>,
    },
    Lifecycle {
        lifecycle: BoardLifecycle,
    },
    DeleteMessage {
        seq: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct WalRecord {
    version: u32,
    board_id: String,
    epoch: u64,
    board_rev: u64,
    updated_at: u64,
    #[serde(flatten)]
    op: WalOp,
}

#[derive(Default)]
struct WalLoadMeta {
    bytes: u64,
    records: usize,
    has_torn_tail: bool,
    has_superseded: bool,
}

/// Per-board disk I/O serializer (single-writer per board). Never acquired while holding
/// `BoardStoreInner::boards`, and `BoardEntry::state` is never held across disk I/O.
struct BoardIo {
    wal_file: Option<File>,
    wal_bytes: u64,
    wal_records: usize,
    wal_has_torn_tail: bool,
    wal_has_superseded: bool,
}

impl BoardIo {
    fn should_compact(&self, add_bytes: usize, add_records: usize) -> bool {
        self.wal_has_torn_tail
            || self.wal_has_superseded
            || self.wal_bytes.saturating_add(add_bytes as u64) >= WAL_COMPACT_MAX_BYTES
            || self.wal_records.saturating_add(add_records) >= WAL_COMPACT_MAX_RECORDS
    }
}

struct BoardSlot {
    loaded: bool,
    data: PersistedBoard,
    corrupt_blocked: bool,
    persisted_on_disk: bool,
    approx_serialized_bytes: usize,
    pending_receipts: Vec<WalReceipt>,
    reserved_receipts: HashMap<u64, usize>,
    changed: watch::Sender<u64>,
    wildcard_changed: watch::Sender<u64>,
    // Presence never enters the persisted board, audit log or archived snapshots.
    reports: HashMap<crate::SessionId, MemberReport>,
    live: LiveSender,
    live_events: VecDeque<(u64, BoardStreamEvent)>,
    unpicked_targets: HashMap<u64, Vec<String>>,
    last_summary_digest: BoardSummaryDigest,
}

impl BoardSlot {
    fn check_epoch(&self, expected: Option<u64>) -> io::Result<()> {
        if expected.is_some_and(|epoch| epoch != self.data.epoch) {
            return Err(invalid_input(
                "board round changed, read the current board before continuing",
            ));
        }
        Ok(())
    }

    fn reserved_receipt_count(&self, seq: u64) -> usize {
        self.reserved_receipts.get(&seq).copied().unwrap_or(0)
    }

    fn reserve_receipt(&mut self, seq: u64) {
        *self.reserved_receipts.entry(seq).or_insert(0) += 1;
    }

    fn release_receipt(&mut self, seq: u64) {
        if let Some(count) = self.reserved_receipts.get_mut(&seq) {
            if *count <= 1 {
                self.reserved_receipts.remove(&seq);
            } else {
                *count -= 1;
            }
        }
    }

    fn restore_pending_receipts(&mut self, mut taken: Vec<WalReceipt>) {
        if !taken.is_empty() {
            taken.append(&mut self.pending_receipts);
            self.pending_receipts = taken;
        }
    }

    fn prune_pending_receipt(&mut self, rcpt: &WalReceipt) {
        self.pending_receipts.retain(|p| {
            !(p.seq == rcpt.seq
                && match (p.session, rcpt.session) {
                    (Some(a), Some(b)) => a == b,
                    _ => p.address.eq_ignore_ascii_case(&rcpt.address),
                })
        });
    }

    fn push_live_event(&mut self, event: BoardStreamEvent) {
        let legacy = to_legacy_change(&event);
        let mut new_rev = 0u64;
        self.live.send_modify(|(revision, last)| {
            *revision = revision.wrapping_add(1);
            new_rev = *revision;
            *last = legacy;
        });
        if self.live_events.len() >= MAX_LIVE_EVENT_BUFFER {
            self.live_events.pop_front();
        }
        self.live_events.push_back((new_rev, event));
    }

    fn notify_members(&mut self) {
        self.push_live_event(BoardStreamEvent::Members(Vec::new()));
    }

    fn wake_all_waiters(&self, rev: u64) {
        let _ = self.changed.send(rev);
        let _ = self.wildcard_changed.send(rev);
    }

    fn wake_wildcard_waiters(&self, rev: u64) {
        let _ = self.wildcard_changed.send(rev);
    }

    fn summary_digest(&self) -> BoardSummaryDigest {
        let mut human_unread = 0usize;
        let mut latest_human_seq = 0u64;
        for msg in &self.data.messages {
            if msg.in_inbox("human") {
                latest_human_seq = latest_human_seq.max(msg.seq);
                if !msg.read_by.iter().any(|r| r.eq_ignore_ascii_case("human")) {
                    human_unread += 1;
                }
            }
        }
        BoardSummaryDigest {
            human_unread,
            latest_human_seq,
            unpicked_count: self.unpicked_targets.len(),
            epoch: self.data.epoch,
            lifecycle: self.data.lifecycle,
        }
    }

    fn sync_summary_digest(&mut self) -> bool {
        let next = self.summary_digest();
        if next != self.last_summary_digest {
            self.last_summary_digest = next;
            true
        } else {
            false
        }
    }

    fn prune_unpicked_for_seqs(&mut self, seqs: &[u64]) {
        if self.unpicked_targets.is_empty() {
            return;
        }
        for &seq in seqs {
            let Some(targets) = self.unpicked_targets.get_mut(&seq) else {
                continue;
            };
            let Some(msg) = self.data.messages.iter().find(|m| m.seq == seq) else {
                self.unpicked_targets.remove(&seq);
                continue;
            };
            targets.retain(|target| {
                !msg.read_by
                    .iter()
                    .any(|reader| reader.eq_ignore_ascii_case(target))
            });
            if targets.is_empty() {
                self.unpicked_targets.remove(&seq);
            }
        }
    }
}

struct BoardEntry {
    io: Mutex<BoardIo>,
    state: Mutex<BoardSlot>,
}

impl BoardEntry {
    fn unloaded(board_id: &str) -> Self {
        Self {
            io: Mutex::new(BoardIo {
                wal_file: None,
                wal_bytes: 0,
                wal_records: 0,
                wal_has_torn_tail: false,
                wal_has_superseded: false,
            }),
            state: Mutex::new(BoardSlot {
                loaded: false,
                data: PersistedBoard::empty(board_id, now_ms()),
                corrupt_blocked: false,
                persisted_on_disk: false,
                approx_serialized_bytes: 0,
                pending_receipts: Vec::new(),
                reserved_receipts: HashMap::new(),
                changed: watch::channel(0).0,
                wildcard_changed: watch::channel(0).0,
                reports: HashMap::new(),
                live: watch::channel((0, BoardChange::Refresh)).0,
                live_events: VecDeque::new(),
                unpicked_targets: HashMap::new(),
                last_summary_digest: BoardSummaryDigest::default(),
            }),
        }
    }
}

fn live_member_of(session: &crate::SessionInfo, board_id: &str) -> bool {
    session.status == crate::Status::Running
        && session.workspace_id.as_deref().unwrap_or("default") == board_id
}

fn to_legacy_change(event: &BoardStreamEvent) -> BoardChange {
    match event {
        BoardStreamEvent::Refresh => BoardChange::Refresh,
        BoardStreamEvent::Members(members) => BoardChange::Members(members.clone()),
        BoardStreamEvent::Receipts(receipts) => BoardChange::Receipts(receipts.clone()),
        BoardStreamEvent::MessageAppended(_)
        | BoardStreamEvent::TaskUpdated { .. }
        | BoardStreamEvent::LifecycleChanged(_)
        | BoardStreamEvent::MessageDeleted(_) => BoardChange::Refresh,
    }
}

#[derive(Clone, Copy)]
struct Reader<'a> {
    name: &'a str,
    session: Option<crate::SessionId>,
}

pub(crate) fn member_session(
    sessions: &[crate::SessionInfo],
    board_id: &str,
    handle: &str,
) -> Option<crate::SessionId> {
    sessions
        .iter()
        .find(|s| {
            live_member_of(s, board_id)
                && s.handle
                    .as_deref()
                    .is_some_and(|h| h.eq_ignore_ascii_case(handle))
        })
        .map(|s| s.id)
}

struct FlusherState {
    dirty: HashMap<String, Instant>,
    urgent: bool,
    shutdown: bool,
}

struct BoardStoreInner {
    root: Option<PathBuf>,
    boards: Mutex<HashMap<String, Arc<BoardEntry>>>,
    waiters: WaiterCounts,
    summary_changed: watch::Sender<u64>,
    unpicked_delay: Duration,
    flusher_state: Arc<(Mutex<FlusherState>, Condvar)>,
}

impl BoardStoreInner {
    fn notify_summary_changed(&self) {
        self.summary_changed.send_modify(|v| *v = v.wrapping_add(1));
    }
}

pub(crate) struct BoardStore {
    inner: Arc<BoardStoreInner>,
    flusher_started: AtomicBool,
    flusher_thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Drop for BoardStore {
    fn drop(&mut self) {
        {
            let (lock, cvar) = &*self.inner.flusher_state;
            let mut st = lock.lock().unwrap();
            st.shutdown = true;
            cvar.notify_all();
        }
        if let Some(handle) = self.flusher_thread.get_mut().unwrap().take() {
            let _ = handle.join();
        }
        self.inner.flush_all_pending_receipts();
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum WaitTarget {
    Session(crate::SessionId),
    Address(String),
}

#[derive(Default)]
struct Subscription {
    count: usize,
    /// Only kept while a matching wait is parked across a confirmed rename.
    redirected: Option<String>,
}

type WaiterCounts = std::sync::Arc<Mutex<HashMap<(String, WaitTarget), Subscription>>>;

pub(crate) struct WaiterGuard {
    waiters: WaiterCounts,
    key: (String, WaitTarget),
    entry: Option<Arc<BoardEntry>>,
    notify_summary: Option<watch::Sender<u64>>,
}

impl Drop for WaiterGuard {
    fn drop(&mut self) {
        let removed_last = {
            let mut map = self.waiters.lock().unwrap();
            if let Some(sub) = map.get_mut(&self.key) {
                if sub.count <= 1 {
                    map.remove(&self.key);
                    true
                } else {
                    sub.count -= 1;
                    false
                }
            } else {
                false
            }
        };
        if removed_last {
            if let Some(entry) = &self.entry {
                let mut slot = entry.state.lock().unwrap();
                slot.notify_members();
            }
            if let Some(summary) = &self.notify_summary {
                summary.send_modify(|v| *v = v.wrapping_add(1));
            }
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn invalid_input(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg.into())
}

fn invalid_data(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

pub fn check_board_id(id: &str) -> io::Result<()> {
    if id.is_empty()
        || id.len() > 64
        || id.starts_with('.')
        || matches!(id, "." | "..")
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(invalid_input(
            "invalid board id: expected 1..=64 ASCII [A-Za-z0-9._-] not starting with '.'",
        ));
    }
    Ok(())
}

pub fn check_actor(name: &str) -> io::Result<()> {
    if name.is_empty()
        || name.len() > 48
        || name.starts_with('.')
        || matches!(name, "." | ".." | "*")
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(invalid_input(
            "invalid agent/actor name: expected 1..=48 ASCII [A-Za-z0-9._-]",
        ));
    }
    Ok(())
}

pub fn check_wait_recipient(name: &str) -> io::Result<()> {
    if name == WILDCARD_RECIPIENT {
        return Ok(());
    }
    check_actor(name)
}

pub(crate) fn is_agent_reader(name: &str) -> bool {
    name != WILDCARD_RECIPIENT && !is_human(name) && check_reader(name).is_ok()
}

fn wait_uses_unread_mode(req: &BoardWaitRequest) -> bool {
    req.after.is_none() && is_agent_reader(&req.recipient)
}

fn check_reader(name: &str) -> io::Result<()> {
    check_actor(name)?;
    if name.eq_ignore_ascii_case(BROADCAST_RECIPIENT) || name.eq_ignore_ascii_case("system") {
        return Err(invalid_input("expected a member handle or human"));
    }
    Ok(())
}

pub fn check_archive_id(id: &str) -> io::Result<()> {
    check_board_id(id)
}

fn check_body(body: &str) -> io::Result<()> {
    if body.len() > MAX_BODY_BYTES {
        return Err(invalid_input(format!(
            "body exceeds {MAX_BODY_BYTES} byte limit ({} bytes)",
            body.len()
        )));
    }
    Ok(())
}

fn check_summary(summary: &str) -> io::Result<()> {
    let trimmed = summary.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_SUMMARY_BYTES {
        return Err(invalid_input(format!(
            "summary must be 1..={MAX_SUMMARY_BYTES} bytes"
        )));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err(invalid_input(
            "summary must be single-line without control characters",
        ));
    }
    Ok(())
}

fn check_refs(refs: &[String]) -> io::Result<()> {
    if refs.len() > MAX_REFS_PER_MSG {
        return Err(invalid_input(format!(
            "at most {MAX_REFS_PER_MSG} --ref entries allowed per post"
        )));
    }
    for r in refs {
        if r.trim().is_empty() || r.len() > MAX_REF_BYTES || r.chars().any(|c| c.is_control()) {
            return Err(invalid_input(
                "invalid --ref value: expected 1..=256 printable bytes",
            ));
        }
    }
    Ok(())
}

fn check_session_id(session_id: &Option<String>) -> io::Result<()> {
    if let Some(id) = session_id
        && (id.is_empty() || id.len() > 64 || id.chars().any(|c| c.is_control()))
    {
        return Err(invalid_input("invalid session_id"));
    }
    Ok(())
}

fn check_reason(reason: &Option<String>) -> io::Result<Option<String>> {
    let Some(raw) = reason.as_deref() else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > MAX_REASON_BYTES || trimmed.chars().any(char::is_control) {
        return Err(invalid_input(format!(
            "reason must be 1..={MAX_REASON_BYTES} single-line printable bytes"
        )));
    }
    Ok(Some(trimmed.to_owned()))
}

fn check_search_text(text: &Option<String>) -> io::Result<()> {
    if let Some(t) = text
        && t.len() > MAX_SEARCH_TEXT_BYTES
    {
        return Err(invalid_input(format!(
            "search query exceeds {MAX_SEARCH_TEXT_BYTES} byte limit"
        )));
    }
    Ok(())
}

fn serialize_bounded_board(board: &PersistedBoard) -> io::Result<Vec<u8>> {
    let bytes = serde_json::to_vec(board)?;
    if bytes.len() > MAX_BOARD_SERIALIZED_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::ResourceBusy,
            format!(
                "board size limit ({} MiB) reached; run 'retty board archive' to start fresh",
                MAX_BOARD_SERIALIZED_BYTES / (1024 * 1024)
            ),
        ));
    }
    Ok(bytes)
}

fn encode_wal_record(record: &WalRecord, out: &mut Vec<u8>) -> io::Result<()> {
    let payload = serde_json::to_vec(record)?;
    if payload.is_empty() || payload.len() > MAX_WAL_RECORD_BYTES {
        return Err(invalid_data("WAL record exceeds maximum frame size"));
    }
    let len_u32 =
        u32::try_from(payload.len()).map_err(|_| invalid_data("WAL record length overflow"))?;
    let mut prefix = [0u8; 8];
    prefix[0..4].copy_from_slice(&WAL_MAGIC);
    prefix[4..8].copy_from_slice(&len_u32.to_le_bytes());
    let hdr_crc = crc32_header(&prefix);
    let body_crc = crc32_frame(&prefix, &payload);
    out.reserve(WAL_HEADER_LEN + payload.len());
    out.extend_from_slice(&prefix);
    out.extend_from_slice(&hdr_crc.to_le_bytes());
    out.extend_from_slice(&body_crc.to_le_bytes());
    out.extend_from_slice(&payload);
    Ok(())
}

fn apply_wal_record(
    board: &mut PersistedBoard,
    expected_id: &str,
    record: WalRecord,
) -> io::Result<bool> {
    if record.version != WAL_SCHEMA_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "unsupported board WAL schema {} (expected {WAL_SCHEMA_VERSION}); refusing to overwrite",
                record.version
            ),
        ));
    }
    if record.board_id != expected_id {
        return Err(invalid_data("board id mismatch in board.wal"));
    }
    if record.epoch < board.epoch
        || (record.epoch == board.epoch && record.board_rev <= board.board_rev)
    {
        return Ok(false);
    }
    if record.epoch != board.epoch {
        return Err(invalid_data("board epoch mismatch in board.wal"));
    }
    if record.board_rev != board.board_rev.saturating_add(1) {
        return Err(invalid_data("non-contiguous board_rev in board.wal"));
    }
    match record.op {
        WalOp::Post {
            message,
            reply_receipt,
        } => {
            if let Some(rcpt) = reply_receipt {
                let target = board
                    .messages
                    .iter_mut()
                    .find(|m| m.seq == rcpt.seq)
                    .ok_or_else(|| invalid_data("WAL reply receipt target missing"))?;
                target.apply_wal_receipt(&rcpt)?;
            }
            if message.seq != board.next_seq || board.messages.len() >= MAX_MESSAGES_PER_BOARD {
                return Err(invalid_data("invalid WAL post sequence or capacity"));
            }
            board.next_seq = board
                .next_seq
                .checked_add(1)
                .ok_or_else(|| invalid_data("board next_seq overflow in board.wal"))?;
            board.board_rev = record.board_rev;
            board.updated_at = record.updated_at;
            board.messages.push(message);
        }
        WalOp::Task {
            task_change,
            task_seq,
            next_seq,
            message,
        } => {
            if next_seq != board.next_seq.saturating_add(1) || task_seq >= next_seq {
                return Err(invalid_data("invalid WAL task cursor"));
            }
            match task_change {
                WalTaskChange::Unchanged => {}
                WalTaskChange::Set { task } => board.task = Some(task),
                WalTaskChange::Remove => board.task = None,
            }
            board.task_seq = task_seq;
            board.next_seq = next_seq;
            board.board_rev = record.board_rev;
            board.updated_at = record.updated_at;
            if let Some(msg) = message {
                if msg.seq != next_seq - 1 || board.messages.len() >= MAX_MESSAGES_PER_BOARD {
                    return Err(invalid_data("invalid WAL task dispatch message"));
                }
                board.messages.push(msg);
            }
        }
        WalOp::Receipts { receipts } => {
            for rcpt in receipts {
                let target = board
                    .messages
                    .iter_mut()
                    .find(|m| m.seq == rcpt.seq)
                    .ok_or_else(|| invalid_data("WAL receipt target missing"))?;
                target.apply_wal_receipt(&rcpt)?;
            }
            board.board_rev = record.board_rev;
        }
        WalOp::Lifecycle { lifecycle } => {
            board.lifecycle = lifecycle;
            board.board_rev = record.board_rev;
            board.updated_at = record.updated_at;
        }
        WalOp::DeleteMessage { seq } => {
            let pos = board
                .messages
                .iter()
                .position(|m| m.seq == seq)
                .ok_or_else(|| invalid_data("WAL delete target missing"))?;
            board.messages.remove(pos);
            board.board_rev = record.board_rev;
            board.updated_at = record.updated_at;
        }
    }
    Ok(true)
}

fn replay_wal_file(
    wal_path: &Path,
    expected_id: &str,
    board: &mut PersistedBoard,
) -> io::Result<WalLoadMeta> {
    let file_meta = match fs::symlink_metadata(wal_path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(WalLoadMeta::default()),
        Err(e) => return Err(e),
    };
    if !file_meta.is_file() || file_meta.len() > MAX_WAL_FILE_BYTES {
        return Err(invalid_data("board WAL is not a regular bounded file"));
    }
    let raw = fs::read(wal_path)?;
    let mut meta = WalLoadMeta {
        bytes: raw.len() as u64,
        ..WalLoadMeta::default()
    };
    let mut offset = 0usize;
    while offset < raw.len() {
        let rem = raw.len() - offset;
        if rem < WAL_HEADER_LEN {
            let magic_check = rem.min(WAL_MAGIC.len());
            if raw[offset..offset + magic_check] != WAL_MAGIC[..magic_check] {
                return Err(invalid_data("corrupt WAL frame header"));
            }
            if rem >= 8 {
                let len =
                    u32::from_le_bytes(raw[offset + 4..offset + 8].try_into().unwrap()) as usize;
                if len == 0 || len > MAX_WAL_RECORD_BYTES {
                    return Err(invalid_data("corrupt WAL frame length"));
                }
            }
            if rem >= 12 {
                let prefix: [u8; 8] = raw[offset..offset + 8].try_into().unwrap();
                let expected_hdr_crc =
                    u32::from_le_bytes(raw[offset + 8..offset + 12].try_into().unwrap());
                if crc32_header(&prefix) != expected_hdr_crc {
                    return Err(invalid_data("corrupt WAL header CRC mismatch"));
                }
            }
            meta.has_torn_tail = true;
            break;
        }
        let prefix: [u8; 8] = raw[offset..offset + 8].try_into().unwrap();
        if prefix[0..4] != WAL_MAGIC {
            return Err(invalid_data("corrupt WAL magic"));
        }
        let expected_hdr_crc = u32::from_le_bytes(raw[offset + 8..offset + 12].try_into().unwrap());
        if crc32_header(&prefix) != expected_hdr_crc {
            return Err(invalid_data("corrupt WAL header CRC mismatch"));
        }
        let len = u32::from_le_bytes(prefix[4..8].try_into().unwrap()) as usize;
        if len == 0 || len > MAX_WAL_RECORD_BYTES {
            return Err(invalid_data("corrupt WAL record length"));
        }
        let Some(frame_end) = offset
            .checked_add(WAL_HEADER_LEN)
            .and_then(|v| v.checked_add(len))
        else {
            return Err(invalid_data("WAL frame length overflow"));
        };
        if frame_end > raw.len() {
            meta.has_torn_tail = true;
            break;
        }
        let expected_crc = u32::from_le_bytes(raw[offset + 12..offset + 16].try_into().unwrap());
        let payload = &raw[offset + WAL_HEADER_LEN..frame_end];
        let actual_crc = crc32_frame(&prefix, payload);
        if actual_crc != expected_crc {
            return Err(invalid_data("corrupt WAL record CRC mismatch"));
        }
        let record: WalRecord = serde_json::from_slice(payload)
            .map_err(|e| invalid_data(format!("corrupt WAL JSON record: {e}")))?;
        if !apply_wal_record(board, expected_id, record)? {
            meta.has_superseded = true;
        }
        meta.records += 1;
        offset = frame_end;
    }
    board.validate(expected_id)?;
    Ok(meta)
}

fn append_wal_bytes(
    wal_path: &Path,
    io: &mut BoardIo,
    frame_bytes: &[u8],
    record_count: usize,
) -> io::Result<()> {
    let mut created_new = false;
    if io.wal_file.is_none() {
        let parent = wal_path
            .parent()
            .ok_or_else(|| invalid_data("missing parent directory"))?;
        crate::ensure_private_dir(parent)?;
        let existed = fs::symlink_metadata(wal_path).is_ok();
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(wal_path)?;
        created_new = !existed;
        io.wal_file = Some(file);
    }
    let prev_len = io.wal_bytes;
    let file = io.wal_file.as_mut().unwrap();
    if let Err(err) = file.write_all(frame_bytes).and_then(|()| file.sync_data()) {
        let _ = file.set_len(prev_len);
        io.wal_file = None;
        io.wal_has_torn_tail = true;
        return Err(err);
    }
    if created_new
        && let Some(parent) = wal_path.parent()
        && let Ok(dir) = File::open(parent)
    {
        let _ = dir.sync_all();
    }
    io.wal_bytes = io.wal_bytes.saturating_add(frame_bytes.len() as u64);
    io.wal_records = io.wal_records.saturating_add(record_count);
    Ok(())
}

fn compact_to_disk(
    board_path: &Path,
    wal_path: &Path,
    io: &mut BoardIo,
    snapshot: &PersistedBoard,
) -> io::Result<usize> {
    let bytes = serialize_bounded_board(snapshot)?;
    let written = bytes.len();
    write_atomic_bytes(board_path, &bytes)?;
    io.wal_file = None;
    match fs::remove_file(wal_path) {
        Ok(()) => {
            if let Some(parent) = wal_path.parent()
                && let Ok(dir) = File::open(parent)
            {
                let _ = dir.sync_all();
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    io.wal_bytes = 0;
    io.wal_records = 0;
    io.wal_has_torn_tail = false;
    io.wal_has_superseded = false;
    Ok(written)
}

fn write_atomic_bytes(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| invalid_data("missing parent directory"))?;
    crate::ensure_private_dir(parent)?;
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("board.json");
    let tmp = parent.join(format!(".{name}.{}.{seq}.tmp", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    if let Err(err) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    drop(file);
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    if let Ok(dir) = File::open(parent) {
        let _ = dir.sync_all();
    }
    Ok(())
}

/// Atomically writes a new immutable archive file without ever clobbering an existing archive:
/// writes + fsyncs a unique sibling temp file, then publishes via no-clobber `hard_link` + parent fsync.
fn write_immutable_archive(dir: &Path, base_name: &str, bytes: &[u8]) -> io::Result<String> {
    crate::ensure_private_dir(dir)?;
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(".archive.{}.{seq}.tmp", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    if let Err(err) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    drop(file);
    for attempt in 0u32..1000 {
        let candidate = if attempt == 0 {
            base_name.to_owned()
        } else {
            format!("{base_name}-{}", attempt + 1)
        };
        if let Err(err) = check_archive_id(&candidate) {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }
        let target = dir.join(format!("{candidate}.json"));
        match fs::hard_link(&tmp, &target) {
            Ok(()) => {
                let _ = fs::remove_file(&tmp);
                if let Ok(d) = File::open(dir) {
                    let _ = d.sync_all();
                }
                return Ok(candidate);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                let _ = fs::remove_file(&tmp);
                return Err(e);
            }
        }
    }
    let _ = fs::remove_file(&tmp);
    Err(io::Error::new(
        io::ErrorKind::ResourceBusy,
        "could not allocate unique archive filename",
    ))
}

fn copy_locked_task(src: &PersistedBoard, dst: &mut PersistedBoard) {
    dst.task = src.task.clone().filter(|task| task.locked);
}

fn check_board_version(version: u32) -> io::Result<()> {
    if version == BOARD_SCHEMA_VERSION {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        format!(
            "unsupported board schema {version} (expected {BOARD_SCHEMA_VERSION}); refusing to overwrite. Export the board with a matching Retty version"
        ),
    ))
}

fn read_board_file(path: &Path, expected_id: &str) -> io::Result<PersistedBoard> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.len() > MAX_BOARD_FILE_BYTES {
        return Err(invalid_data("board file is not a regular bounded file"));
    }
    let bytes = fs::read(path)?;
    let board: PersistedBoard = match serde_json::from_slice(&bytes) {
        Ok(board) => board,
        Err(e) => {
            // An older board can lack required fields. Distinguish an
            // incompatible file from damage without loading legacy content.
            #[derive(Deserialize)]
            struct Header {
                version: u32,
            }
            if let Ok(header) = serde_json::from_slice::<Header>(&bytes) {
                check_board_version(header.version)?;
            }
            return Err(invalid_data(format!("corrupt board: {e}")));
        }
    };
    board.validate(expected_id)?;
    Ok(board)
}

fn split_search_terms(text: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut terms = Vec::new();
    for raw in text.split_whitespace() {
        let term = raw.to_ascii_lowercase();
        if !term.is_empty() && seen.insert(term.clone()) {
            terms.push(term);
            if terms.len() >= MAX_SEARCH_TERMS {
                break;
            }
        }
    }
    terms
}

fn contains_all_terms(haystack: &str, terms: &[String]) -> bool {
    if terms.is_empty() {
        return true;
    }
    let lower = haystack.to_ascii_lowercase();
    terms.iter().all(|t| lower.contains(t))
}

fn make_snippet(text: &str, terms: &[String]) -> String {
    let collapsed: String = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" / ");
    if collapsed.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = collapsed.chars().collect();
    if chars.len() <= SNIPPET_MAX_CHARS {
        return collapsed;
    }
    let lower = collapsed.to_ascii_lowercase();
    let match_char_idx = terms
        .iter()
        .filter_map(|t| lower.find(t))
        .min()
        .map(|byte_idx| collapsed[..byte_idx].chars().count())
        .unwrap_or(0);
    let start = match_char_idx.saturating_sub(40);
    let end = (start + SNIPPET_MAX_CHARS).min(chars.len());
    let mut out = String::new();
    if start > 0 {
        out.push_str("...");
    }
    for &ch in &chars[start..end] {
        out.push(ch);
    }
    if end < chars.len() {
        out.push_str("...");
    }
    out
}

fn message_matches_waiter(msg: &BoardMessage, recipient: Reader<'_>) -> bool {
    if recipient.name == WILDCARD_RECIPIENT {
        return true;
    }
    msg.addressed_as(recipient).is_some()
}

fn collect_chain_seqs(messages: &[BoardMessage], target: u64) -> io::Result<BTreeSet<u64>> {
    let by_seq: HashMap<u64, &BoardMessage> = messages.iter().map(|m| (m.seq, m)).collect();
    if !by_seq.contains_key(&target) {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("message #{target} not found"),
        ));
    }
    let mut children: HashMap<u64, Vec<u64>> = HashMap::new();
    for msg in messages {
        if let Some(parent) = msg.reply_to {
            children.entry(parent).or_default().push(msg.seq);
        }
    }
    // Walk up reply_to links to find the root of this causal thread.
    let mut root = target;
    let mut visited_up = HashSet::new();
    visited_up.insert(root);
    while let Some(parent) = by_seq.get(&root).and_then(|m| m.reply_to) {
        if !by_seq.contains_key(&parent) || !visited_up.insert(parent) {
            break;
        }
        root = parent;
    }
    // BFS downward from root so the full causal conversation is returned in seq order.
    let mut result = BTreeSet::new();
    let mut queue = vec![root];
    while let Some(seq) = queue.pop() {
        if !result.insert(seq) {
            continue;
        }
        if let Some(kids) = children.get(&seq) {
            queue.extend_from_slice(kids);
        }
    }
    Ok(result)
}

enum LoadedDiskBoard {
    Missing,
    Corrupt,
    Loaded {
        board: Box<PersistedBoard>,
        approx_bytes: usize,
        wal_meta: WalLoadMeta,
    },
}

enum WritePlan {
    Compact {
        snapshot: PersistedBoard,
    },
    Wal {
        frames: Vec<u8>,
        record_count: usize,
    },
}

fn execute_write_plan(
    board_path: &Path,
    wal_path: &Path,
    io: &mut BoardIo,
    plan: WritePlan,
) -> io::Result<Option<usize>> {
    match plan {
        WritePlan::Compact { snapshot } => {
            let compacted_len = compact_to_disk(board_path, wal_path, io, &snapshot)?;
            Ok(Some(compacted_len))
        }
        WritePlan::Wal {
            frames,
            record_count,
        } => {
            append_wal_bytes(wal_path, io, &frames, record_count)?;
            Ok(None)
        }
    }
}

fn flusher_loop(inner: Arc<BoardStoreInner>) {
    let (lock, cvar) = &*inner.flusher_state;
    loop {
        let due_boards: Vec<String> = {
            let mut st = lock.lock().unwrap();
            loop {
                if st.shutdown {
                    return;
                }
                if st.dirty.is_empty() {
                    st = cvar.wait(st).unwrap();
                    continue;
                }
                let now = Instant::now();
                if st.urgent {
                    st.urgent = false;
                    break st.dirty.drain().map(|(id, _)| id).collect();
                }
                let earliest = st.dirty.values().copied().min().unwrap();
                let elapsed = now.saturating_duration_since(earliest);
                if elapsed >= RECEIPT_FLUSH_DELAY {
                    let due: Vec<String> = st
                        .dirty
                        .iter()
                        .filter(|(_, ts)| {
                            now.saturating_duration_since(**ts) >= RECEIPT_FLUSH_DELAY
                        })
                        .map(|(id, _)| id.clone())
                        .collect();
                    for id in &due {
                        st.dirty.remove(id);
                    }
                    break due;
                }
                let wait = RECEIPT_FLUSH_DELAY - elapsed;
                let (guard, _) = cvar.wait_timeout(st, wait).unwrap();
                st = guard;
            }
        };
        for board_id in due_boards {
            if let Err(err) = inner.flush_board_receipts(&board_id) {
                crate::diag::error(
                    "board",
                    format!("failed to flush passive receipts for '{board_id}': {err}"),
                );
            }
        }
    }
}

impl BoardStoreInner {
    fn require_root(&self) -> io::Result<&Path> {
        self.root
            .as_deref()
            .ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "blackboard disabled"))
    }

    fn board_dir(&self, board_id: &str) -> io::Result<PathBuf> {
        Ok(self.require_root()?.join(board_id))
    }

    fn board_file(&self, board_id: &str) -> io::Result<PathBuf> {
        Ok(self.board_dir(board_id)?.join("board.json"))
    }

    fn wal_file(&self, board_id: &str) -> io::Result<PathBuf> {
        Ok(self.board_dir(board_id)?.join("board.wal"))
    }

    fn archives_dir(&self, board_id: &str) -> io::Result<PathBuf> {
        Ok(self.board_dir(board_id)?.join("archives"))
    }

    fn count_disk_boards(&self) -> usize {
        let Ok(root) = self.require_root() else {
            return 0;
        };
        let Ok(entries) = fs::read_dir(root) else {
            return 0;
        };
        entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|ft| ft.is_dir()))
            .filter(|e| e.path().join("board.json").symlink_metadata().is_ok())
            .count()
    }

    fn get_or_create_entry(&self, board_id: &str) -> io::Result<Arc<BoardEntry>> {
        check_board_id(board_id)?;
        let mut map = self.boards.lock().unwrap();
        if let Some(entry) = map.get(board_id) {
            return Ok(Arc::clone(entry));
        }
        if map.len() >= MAX_BOARDS {
            map.retain(|_, entry| {
                if Arc::strong_count(entry) > 1 {
                    return true;
                }
                match entry.state.try_lock() {
                    Ok(slot) => {
                        !slot.reports.is_empty()
                            || slot.changed.receiver_count() > 0
                            || slot.wildcard_changed.receiver_count() > 0
                            || slot.live.receiver_count() > 0
                            || !slot.pending_receipts.is_empty()
                            || !slot.unpicked_targets.is_empty()
                    }
                    Err(_) => true,
                }
            });
        }
        let entry = Arc::new(BoardEntry::unloaded(board_id));
        map.insert(board_id.to_owned(), Arc::clone(&entry));
        Ok(entry)
    }

    fn load_board_from_disk(&self, board_id: &str, for_write: bool) -> io::Result<LoadedDiskBoard> {
        let file = self.board_file(board_id)?;
        let wal = self.wal_file(board_id)?;
        match fs::symlink_metadata(&file) {
            Ok(meta) => match read_board_file(&file, board_id) {
                Ok(mut board) => match replay_wal_file(&wal, board_id, &mut board) {
                    Ok(wal_meta) => {
                        let approx_bytes =
                            (meta.len() as usize).saturating_add(wal_meta.bytes as usize);
                        Ok(LoadedDiskBoard::Loaded {
                            board: Box::new(board),
                            approx_bytes,
                            wal_meta,
                        })
                    }
                    Err(e) if e.kind() == io::ErrorKind::Unsupported => Err(e),
                    Err(_) => Ok(LoadedDiskBoard::Corrupt),
                },
                Err(e) if e.kind() == io::ErrorKind::Unsupported => Err(e),
                Err(_) => Ok(LoadedDiskBoard::Corrupt),
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => match fs::symlink_metadata(&wal) {
                Err(we) if we.kind() == io::ErrorKind::NotFound => {
                    if for_write && self.count_disk_boards() >= MAX_BOARDS {
                        return Err(io::Error::new(
                            io::ErrorKind::ResourceBusy,
                            format!("maximum of {MAX_BOARDS} boards reached on disk"),
                        ));
                    }
                    Ok(LoadedDiskBoard::Missing)
                }
                // Orphaned WAL without base board.json: refuse to overwrite.
                _ => Ok(LoadedDiskBoard::Corrupt),
            },
            Err(_) => Ok(LoadedDiskBoard::Corrupt),
        }
    }

    fn ensure_loaded_with_io(
        &self,
        entry: &BoardEntry,
        io: &mut BoardIo,
        board_id: &str,
        for_write: bool,
    ) -> io::Result<()> {
        {
            let slot = entry.state.lock().unwrap();
            if slot.loaded && !slot.corrupt_blocked {
                return Ok(());
            }
        }
        let loaded = self.load_board_from_disk(board_id, for_write)?;
        let mut slot = entry.state.lock().unwrap();
        match loaded {
            LoadedDiskBoard::Loaded {
                board,
                approx_bytes,
                wal_meta,
            } => {
                let rev = board.board_rev;
                slot.data = *board;
                slot.corrupt_blocked = false;
                slot.persisted_on_disk = true;
                slot.approx_serialized_bytes = approx_bytes;
                io.wal_file = None;
                io.wal_bytes = wal_meta.bytes;
                io.wal_records = wal_meta.records;
                io.wal_has_torn_tail = wal_meta.has_torn_tail;
                io.wal_has_superseded = wal_meta.has_superseded;
                if !slot.loaded {
                    slot.changed = watch::channel(rev).0;
                    slot.wildcard_changed = watch::channel(rev).0;
                    slot.live = watch::channel((rev, BoardChange::Refresh)).0;
                }
                slot.last_summary_digest = slot.summary_digest();
                slot.loaded = true;
            }
            LoadedDiskBoard::Missing => {
                slot.data = PersistedBoard::empty(board_id, now_ms());
                slot.corrupt_blocked = false;
                slot.persisted_on_disk = false;
                slot.approx_serialized_bytes = 0;
                io.wal_file = None;
                io.wal_bytes = 0;
                io.wal_records = 0;
                io.wal_has_torn_tail = false;
                io.wal_has_superseded = false;
                slot.last_summary_digest = slot.summary_digest();
                slot.loaded = true;
            }
            LoadedDiskBoard::Corrupt => {
                slot.corrupt_blocked = true;
                slot.persisted_on_disk = true;
                io.wal_file = None;
                slot.loaded = true;
            }
        }
        Ok(())
    }

    fn ensure_loaded(&self, entry: &BoardEntry, board_id: &str, for_write: bool) -> io::Result<()> {
        {
            let slot = entry.state.lock().unwrap();
            if slot.loaded && !slot.corrupt_blocked {
                return Ok(());
            }
        }
        let mut io = entry.io.lock().unwrap();
        self.ensure_loaded_with_io(entry, &mut io, board_id, for_write)
    }

    fn flush_board_receipts(&self, board_id: &str) -> io::Result<()> {
        let entry = {
            let map = self.boards.lock().unwrap();
            map.get(board_id).cloned()
        };
        let Some(entry) = entry else {
            return Ok(());
        };
        let board_path = self.board_file(board_id)?;
        let wal_path = self.wal_file(board_id)?;
        let mut io = entry.io.lock().unwrap();
        let (taken, epoch, new_rev, plan) = {
            let mut slot = entry.state.lock().unwrap();
            if !slot.loaded || slot.corrupt_blocked || slot.pending_receipts.is_empty() {
                return Ok(());
            }
            let taken = std::mem::take(&mut slot.pending_receipts);
            let epoch = slot.data.epoch;
            let new_rev = slot.data.board_rev.saturating_add(1);
            let record = WalRecord {
                version: WAL_SCHEMA_VERSION,
                board_id: board_id.to_owned(),
                epoch,
                board_rev: new_rev,
                updated_at: slot.data.updated_at,
                op: WalOp::Receipts {
                    receipts: taken.clone(),
                },
            };
            let mut frames = Vec::new();
            let encode_res = encode_wal_record(&record, &mut frames);
            let plan = match encode_res {
                Ok(()) if slot.persisted_on_disk && !io.should_compact(frames.len(), 1) => {
                    WritePlan::Wal {
                        frames,
                        record_count: 1,
                    }
                }
                Ok(()) => {
                    let mut snapshot = slot.data.clone();
                    snapshot.board_rev = new_rev;
                    WritePlan::Compact { snapshot }
                }
                Err(_) => {
                    let mut snapshot = slot.data.clone();
                    snapshot.board_rev = new_rev;
                    WritePlan::Compact { snapshot }
                }
            };
            (taken, epoch, new_rev, plan)
        };

        let delta_est = taken.len().saturating_mul(64);
        match execute_write_plan(&board_path, &wal_path, &mut io, plan) {
            Ok(compacted_len) => {
                let mut slot = entry.state.lock().unwrap();
                if slot.data.epoch == epoch {
                    slot.data.board_rev = new_rev;
                    slot.persisted_on_disk = true;
                    if let Some(len) = compacted_len {
                        slot.approx_serialized_bytes = len;
                    } else {
                        slot.approx_serialized_bytes =
                            slot.approx_serialized_bytes.saturating_add(delta_est);
                    }
                }
                Ok(())
            }
            Err(err) => {
                let mut slot = entry.state.lock().unwrap();
                if slot.data.epoch == epoch {
                    slot.restore_pending_receipts(taken);
                }
                Err(err)
            }
        }
    }

    fn flush_all_pending_receipts(&self) {
        if self.root.is_none() {
            return;
        }
        let board_ids: Vec<String> = {
            let map = self.boards.lock().unwrap();
            map.keys().cloned().collect()
        };
        for board_id in board_ids {
            let _ = self.flush_board_receipts(&board_id);
        }
    }
}

struct DeliveryRoster {
    unknown_recipients: Vec<String>,
    not_waiting_recipients: Vec<String>,
    active_members: Vec<String>,
    waiting_members: Vec<String>,
}

pub(crate) struct BoardStatusReport {
    pub cwd: Option<String>,
    pub status: Option<BoardMemberStatus>,
    pub scope: Option<String>,
    pub branch: Option<String>,
}

impl BoardStore {
    pub(crate) fn disabled() -> Self {
        Self::new(None)
    }

    pub(crate) fn open(socket: &Path) -> Self {
        Self::new(Some(socket.with_added_extension("boards")))
    }

    fn new(root: Option<PathBuf>) -> Self {
        let unpicked_delay = std::env::var("RETTY_BOARD_UNPICKED_MS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|&ms| ms > 0)
            .map(Duration::from_millis)
            .unwrap_or_else(|| Duration::from_secs(DEFAULT_UNPICKED_ESCALATION_SECS));
        Self {
            inner: Arc::new(BoardStoreInner {
                root,
                boards: Mutex::new(HashMap::new()),
                waiters: Arc::new(Mutex::new(HashMap::new())),
                summary_changed: watch::channel(0).0,
                unpicked_delay,
                flusher_state: Arc::new((
                    Mutex::new(FlusherState {
                        dirty: HashMap::new(),
                        urgent: false,
                        shutdown: false,
                    }),
                    Condvar::new(),
                )),
            }),
            flusher_started: AtomicBool::new(false),
            flusher_thread: Mutex::new(None),
        }
    }

    pub(crate) fn unpicked_delay(&self) -> Duration {
        self.inner.unpicked_delay
    }

    pub(crate) fn subscribe_summary(&self) -> watch::Receiver<u64> {
        self.inner.summary_changed.subscribe()
    }

    pub(crate) fn board_epoch(&self, board_id: &str) -> u64 {
        let entry = self.inner.boards.lock().unwrap().get(board_id).cloned();
        entry.map_or(0, |e| e.state.lock().unwrap().data.epoch)
    }

    pub(crate) fn check_unpicked_escalation(
        &self,
        board_id: &str,
        epoch: u64,
        seq: u64,
        targets: &[String],
    ) -> bool {
        let entry = self.inner.boards.lock().unwrap().get(board_id).cloned();
        let Some(entry) = entry else {
            return false;
        };
        let dirty = {
            let mut slot = entry.state.lock().unwrap();
            if !slot.loaded
                || slot.corrupt_blocked
                || slot.data.epoch != epoch
                || slot.data.lifecycle != BoardLifecycle::Active
            {
                return false;
            }
            let Some(msg) = slot.data.messages.iter().find(|m| m.seq == seq) else {
                return false;
            };
            let still_unread: Vec<String> = targets
                .iter()
                .filter(|target| {
                    !msg.read_by
                        .iter()
                        .any(|reader| reader.eq_ignore_ascii_case(target))
                })
                .cloned()
                .collect();
            if still_unread.is_empty() {
                return false;
            }
            slot.unpicked_targets.insert(seq, still_unread);
            slot.sync_summary_digest()
        };
        if dirty {
            self.inner.notify_summary_changed();
        }
        true
    }

    pub(crate) fn collect_summaries(
        &self,
        sessions: &[crate::protocol::SessionInfo],
    ) -> Vec<BoardSummaryEntry> {
        if let Ok(root) = self.inner.require_root()
            && let Ok(entries) = fs::read_dir(root)
        {
            for dir_entry in entries.flatten() {
                if !dir_entry.file_type().is_ok_and(|ft| ft.is_dir()) {
                    continue;
                }
                let Ok(board_id) = dir_entry.file_name().into_string() else {
                    continue;
                };
                if check_board_id(&board_id).is_err() {
                    continue;
                }
                if dir_entry
                    .path()
                    .join("board.json")
                    .symlink_metadata()
                    .is_err()
                {
                    continue;
                }
                if let Ok(entry) = self.inner.get_or_create_entry(&board_id) {
                    let _ = self.inner.ensure_loaded(&entry, &board_id, false);
                }
            }
        }
        let mut board_ids: BTreeSet<String> = {
            let map = self.inner.boards.lock().unwrap();
            map.keys().cloned().collect()
        };
        for info in sessions {
            if info.status == crate::Status::Running {
                let ws = info.workspace_id.as_deref().unwrap_or("default");
                if check_board_id(ws).is_ok() {
                    board_ids.insert(ws.to_owned());
                }
            }
        }
        let mut out = Vec::new();
        for board_id in board_ids {
            let entry = self.inner.boards.lock().unwrap().get(&board_id).cloned();
            let digest = if let Some(entry) = entry {
                let slot = entry.state.lock().unwrap();
                if slot.corrupt_blocked {
                    continue;
                }
                slot.summary_digest()
            } else {
                BoardSummaryDigest::default()
            };
            let active_members = self.collect_members(&board_id, sessions).len();
            if digest.human_unread == 0
                && digest.latest_human_seq == 0
                && digest.unpicked_count == 0
                && digest.epoch == 0
                && digest.lifecycle == BoardLifecycle::Active
                && active_members == 0
            {
                continue;
            }
            out.push(BoardSummaryEntry {
                board_id,
                human_unread: digest.human_unread,
                latest_human_seq: digest.latest_human_seq,
                unpicked_count: digest.unpicked_count,
                epoch: digest.epoch,
                lifecycle: digest.lifecycle,
                active_members,
            });
        }
        out
    }

    fn schedule_receipt_flush(&self, board_id: &str, pending_len: usize) {
        if self.inner.root.is_none() {
            return;
        }
        {
            let (lock, cvar) = &*self.inner.flusher_state;
            let mut st = lock.lock().unwrap();
            if st.shutdown {
                return;
            }
            st.dirty
                .entry(board_id.to_owned())
                .or_insert_with(Instant::now);
            if pending_len >= RECEIPT_FLUSH_MAX_PENDING {
                st.urgent = true;
            }
            cvar.notify_one();
        }
        if !self.flusher_started.load(Ordering::Acquire) {
            let mut thread_slot = self.flusher_thread.lock().unwrap();
            if thread_slot.is_none() {
                let inner = Arc::clone(&self.inner);
                if let Ok(handle) = std::thread::Builder::new()
                    .name("retty-board-wal".into())
                    .spawn(move || flusher_loop(inner))
                {
                    *thread_slot = Some(handle);
                    self.flusher_started.store(true, Ordering::Release);
                }
            }
        }
    }

    #[cfg(test)]
    fn flush_pending_receipts(&self) {
        self.inner.flush_all_pending_receipts();
    }

    #[cfg(test)]
    fn compact_board(&self, board_id: &str) -> io::Result<()> {
        let entry = self.inner.get_or_create_entry(board_id)?;
        let board_path = self.inner.board_file(board_id)?;
        let wal_path = self.inner.wal_file(board_id)?;
        let mut io = entry.io.lock().unwrap();
        self.inner
            .ensure_loaded_with_io(&entry, &mut io, board_id, true)?;
        let (taken, epoch, new_rev, snapshot) = {
            let mut slot = entry.state.lock().unwrap();
            Self::reject_if_corrupt(board_id, &slot)?;
            let taken = std::mem::take(&mut slot.pending_receipts);
            let new_rev = if taken.is_empty() {
                slot.data.board_rev
            } else {
                slot.data.board_rev.saturating_add(1)
            };
            let mut snap = slot.data.clone();
            snap.board_rev = new_rev;
            (taken, slot.data.epoch, new_rev, snap)
        };
        match compact_to_disk(&board_path, &wal_path, &mut io, &snapshot) {
            Ok(len) => {
                let mut slot = entry.state.lock().unwrap();
                if slot.data.epoch == epoch {
                    slot.data.board_rev = new_rev;
                    slot.persisted_on_disk = true;
                    slot.approx_serialized_bytes = len;
                }
                Ok(())
            }
            Err(err) => {
                let mut slot = entry.state.lock().unwrap();
                if slot.data.epoch == epoch {
                    slot.restore_pending_receipts(taken);
                }
                Err(err)
            }
        }
    }

    pub(crate) fn enter_waiter(
        &self,
        board_id: &str,
        recipient: &str,
        session_id: Option<crate::SessionId>,
    ) -> WaiterGuard {
        let name = recipient
            .trim()
            .trim_start_matches('@')
            .to_ascii_lowercase();
        let reserved = matches!(
            name.as_str(),
            WILDCARD_RECIPIENT | "all" | "human" | "system"
        );
        let key = (
            board_id.to_owned(),
            match session_id {
                Some(id) if !reserved => WaitTarget::Session(id),
                _ => WaitTarget::Address(name),
            },
        );
        let entry = if reserved {
            None
        } else {
            self.inner.boards.lock().unwrap().get(board_id).cloned()
        };
        let is_external = !reserved && session_id.is_none();
        let became_active = {
            let mut map = self.inner.waiters.lock().unwrap();
            let sub = map.entry(key.clone()).or_default();
            sub.count += 1;
            sub.count == 1
        };
        if became_active {
            if let Some(entry) = &entry {
                let mut slot = entry.state.lock().unwrap();
                slot.notify_members();
            }
            if is_external {
                self.inner.notify_summary_changed();
            }
        }
        WaiterGuard {
            waiters: Arc::clone(&self.inner.waiters),
            key,
            entry,
            notify_summary: is_external.then(|| self.inner.summary_changed.clone()),
        }
    }

    pub(crate) fn subscribe_live(
        &self,
        board_id: &str,
    ) -> io::Result<watch::Receiver<(u64, BoardChange)>> {
        let entry = self.inner.get_or_create_entry(board_id)?;
        self.inner.ensure_loaded(&entry, board_id, false)?;
        let slot = entry.state.lock().unwrap();
        Self::reject_if_corrupt(board_id, &slot)?;
        Ok(slot.live.subscribe())
    }

    pub(crate) fn drain_live_events(
        &self,
        board_id: &str,
        after_revision: u64,
    ) -> io::Result<Vec<BoardWatchEvent>> {
        let entry = self.inner.get_or_create_entry(board_id)?;
        self.inner.ensure_loaded(&entry, board_id, false)?;
        let slot = entry.state.lock().unwrap();
        Self::reject_if_corrupt(board_id, &slot)?;
        let current_rev = slot.live.borrow().0;
        if current_rev == after_revision {
            return Ok(Vec::new());
        }
        let expected_first = after_revision.wrapping_add(1);
        if let Some(start_idx) = slot
            .live_events
            .iter()
            .position(|(rev, _)| *rev == expected_first)
        {
            let mut out = Vec::with_capacity(slot.live_events.len() - start_idx);
            let mut expect = expected_first;
            let mut contiguous = true;
            for (rev, ev) in slot.live_events.iter().skip(start_idx) {
                if *rev != expect {
                    contiguous = false;
                    break;
                }
                out.push(BoardWatchEvent {
                    revision: *rev,
                    event: ev.clone(),
                });
                expect = expect.wrapping_add(1);
            }
            if contiguous && out.last().is_some_and(|e| e.revision == current_rev) {
                return Ok(out);
            }
        }
        Ok(vec![BoardWatchEvent {
            revision: current_rev,
            event: BoardStreamEvent::Refresh,
        }])
    }

    /// The holder owns the membership list. Only look up a closing PTY's
    /// workspace when a board has been opened on this core.
    pub(crate) fn has_open_boards(&self) -> bool {
        self.inner.summary_changed.receiver_count() > 0
            || !self
                .inner
                .boards
                .try_lock()
                .is_ok_and(|boards| boards.is_empty())
    }

    pub(crate) fn terminal_changed(
        &self,
        workspace: Option<&str>,
        closed: Option<crate::SessionId>,
    ) {
        let entries: Vec<(String, Arc<BoardEntry>)> = {
            let boards = self.inner.boards.lock().unwrap();
            boards
                .iter()
                .map(|(k, v)| (k.clone(), Arc::clone(v)))
                .collect()
        };
        for (board, entry) in entries {
            let mut slot = entry.state.lock().unwrap();
            let had_report = closed.is_some_and(|id| slot.reports.remove(&id).is_some());
            if had_report || workspace == Some(board.as_str()) {
                slot.notify_members();
            }
        }
        self.inner.notify_summary_changed();
    }

    /// Validate without publishing any changes. The caller serializes this
    /// choice with PTY creation and release of the same workspace address.
    pub(crate) fn status_handle(
        &self,
        board_id: &str,
        session_id: crate::SessionId,
        status: Option<&BoardMemberStatus>,
        sessions: &[crate::SessionInfo],
    ) -> io::Result<String> {
        check_board_id(board_id)?;
        if let Some(status) = status {
            status.validate()?;
        }
        let session = sessions
            .iter()
            .find(|s| s.id == session_id && live_member_of(s, board_id))
            .ok_or_else(|| invalid_input("status requires a running terminal in this workspace"))?;
        let handle = session
            .handle
            .as_deref()
            .filter(|h| !h.is_empty())
            .ok_or_else(|| invalid_input("status requires a terminal handle"))?;
        {
            let entry = self.inner.get_or_create_entry(board_id)?;
            self.inner.ensure_loaded(&entry, board_id, false)?;
            let slot = entry.state.lock().unwrap();
            Self::reject_if_corrupt(board_id, &slot)?;
        }
        // Preserve an existing number even if a lower slot has been released.
        if let Some(report) = status
            && !session.handle_manual
            && !crate::handles::handle_matches_preferred(handle, &report.agent)
        {
            let used = sessions
                .iter()
                .filter(|s| s.id != session_id && live_member_of(s, board_id))
                .filter_map(|s| s.handle.as_deref());
            return Ok(crate::handles::allocate_handle(Some(&report.agent), used));
        }
        Ok(handle.to_owned())
    }

    fn redirect_waiters(&self, board_id: &str, id: crate::SessionId, name: &str) {
        if let Some(sub) = self
            .inner
            .waiters
            .lock()
            .unwrap()
            .get_mut(&(board_id.to_owned(), WaitTarget::Session(id)))
        {
            sub.redirected = Some(name.to_owned());
        }
    }

    /// Only the holder owns the active name. Publish member updates after
    /// its acknowledgement, never mirror an unconfirmed name in the core.
    pub(crate) fn handle_changed(&self, board_id: &str, id: crate::SessionId, name: &str) {
        self.redirect_waiters(board_id, id, name);
        let entry = self.inner.boards.lock().unwrap().get(board_id).cloned();
        if let Some(entry) = entry {
            let mut slot = entry.state.lock().unwrap();
            slot.notify_members();
        }
    }

    pub(crate) fn report_status(
        &self,
        board_id: &str,
        session_id: crate::SessionId,
        handle: String,
        renamed: bool,
        report: BoardStatusReport,
    ) -> io::Result<BoardMember> {
        let scope = report
            .scope
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let branch = report
            .branch
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        validate_member_context(scope.as_deref(), branch.as_deref())?;
        let new_report = report.status.as_ref().map(|st| MemberReport {
            status: st.clone(),
            scope: scope.clone(),
            branch: branch.clone(),
        });
        let entry = self.inner.get_or_create_entry(board_id)?;
        self.inner.ensure_loaded(&entry, board_id, false)?;
        {
            let mut slot = entry.state.lock().unwrap();
            Self::reject_if_corrupt(board_id, &slot)?;
            if renamed {
                self.redirect_waiters(board_id, session_id, &handle);
            }
            if renamed || slot.reports.get(&session_id) != new_report.as_ref() {
                match &new_report {
                    Some(report) => {
                        slot.reports.insert(session_id, report.clone());
                    }
                    None => {
                        slot.reports.remove(&session_id);
                    }
                }
                slot.notify_members();
            }
        }
        let waiting = {
            let waiters = self.inner.waiters.lock().unwrap();
            waiters.contains_key(&(board_id.to_owned(), WaitTarget::Session(session_id)))
                || waiters.contains_key(&(board_id.to_owned(), WaitTarget::Address(handle.clone())))
        };
        let (rep_scope, rep_branch, rep_status) = match new_report {
            Some(rep) => (rep.scope, rep.branch, Some(rep.status)),
            None => (None, None, None),
        };
        Ok(BoardMember {
            handle,
            session_id: Some(session_id.to_string()),
            online: true,
            waiting,
            cwd: report.cwd,
            scope: rep_scope,
            branch: rep_branch,
            status: rep_status,
        })
    }

    pub(crate) fn collect_members(
        &self,
        board_id: &str,
        sessions: &[crate::protocol::SessionInfo],
    ) -> Vec<BoardMember> {
        let waiting_set: HashSet<WaitTarget> = {
            let map = self.inner.waiters.lock().unwrap();
            map.iter()
                .filter(|((b, _), sub)| b == board_id && sub.count > 0)
                .map(|((_, h), _)| h.clone())
                .collect()
        };
        let entry = self.inner.boards.lock().unwrap().get(board_id).cloned();
        let mut by_handle: BTreeMap<String, BoardMember> = BTreeMap::new();
        {
            let mut slot_guard = entry.as_ref().map(|e| e.state.lock().unwrap());
            let reports = slot_guard.as_mut().map(|slot| &mut slot.reports);
            for info in sessions {
                if !live_member_of(info, board_id) {
                    continue;
                }
                let Some(handle) = info
                    .handle
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let key = handle.to_ascii_lowercase();
                let waiting = waiting_set.contains(&WaitTarget::Session(info.id))
                    || waiting_set.contains(&WaitTarget::Address(key.clone()));
                let report = reports.as_ref().and_then(|r| r.get(&info.id));
                let cwd = info
                    .cwd
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned())
                    .filter(|s| !s.is_empty());
                by_handle.insert(
                    key,
                    BoardMember {
                        handle: handle.to_owned(),
                        session_id: Some(info.id.to_string()),
                        waiting,
                        online: true,
                        cwd,
                        scope: report.and_then(|r| r.scope.clone()),
                        branch: report.and_then(|r| r.branch.clone()),
                        status: report.map(|r| r.status.clone()),
                    },
                );
            }
            if let Some(reports) = reports {
                // A holder can be temporarily unreachable. Only discard reported
                // sessions known to have exited, never infer exit from a partial list.
                for info in sessions
                    .iter()
                    .filter(|s| s.status != crate::Status::Running)
                {
                    reports.remove(&info.id);
                }
            }
        }
        for target in waiting_set {
            let WaitTarget::Address(waiter) = target else {
                continue;
            };
            if !waiter.is_empty()
                && !matches!(
                    waiter.as_str(),
                    WILDCARD_RECIPIENT | "all" | "human" | "system"
                )
            {
                by_handle.entry(waiter.clone()).or_insert(BoardMember {
                    handle: waiter,
                    session_id: None,
                    waiting: true,
                    online: false,
                    cwd: None,
                    scope: None,
                    branch: None,
                    status: None,
                });
            }
        }
        let mut members: Vec<BoardMember> = by_handle.into_values().collect();
        members.sort_by(|a, b| {
            b.waiting
                .cmp(&a.waiting)
                .then_with(|| b.online.cmp(&a.online))
                .then_with(|| a.handle.cmp(&b.handle))
        });
        members
    }

    pub(crate) fn annotate_post_roster(
        &self,
        board_id: &str,
        result: &mut BoardPostedResult,
        sessions: &[crate::protocol::SessionInfo],
    ) {
        let roster = self.delivery_roster(board_id, &result.message, sessions);
        result.unknown_recipients = roster.unknown_recipients;
        result.not_waiting_recipients = roster.not_waiting_recipients;
        result.active_members = roster.active_members;
        result.waiting_members = roster.waiting_members;
    }

    fn delivery_roster(
        &self,
        board_id: &str,
        message: &BoardMessage,
        sessions: &[crate::SessionInfo],
    ) -> DeliveryRoster {
        let members = self.collect_members(board_id, sessions);
        let active_members: Vec<String> = members.iter().map(|m| m.handle.clone()).collect();
        let waiting_members: Vec<String> = members
            .iter()
            .filter(|m| m.waiting)
            .map(|m| m.handle.clone())
            .collect();
        let mut unknown_recipients = Vec::new();
        let mut not_waiting_recipients = Vec::new();
        let mut seen_not_waiting = HashSet::new();
        for target in &message.to {
            if is_human(target) || target.eq_ignore_ascii_case(&message.from) {
                continue;
            }
            if target.eq_ignore_ascii_case(BROADCAST_RECIPIENT) {
                let any_other_waiting = members
                    .iter()
                    .any(|m| m.waiting && !m.handle.eq_ignore_ascii_case(&message.from));
                if !any_other_waiting {
                    for m in &members {
                        if m.online
                            && !m.handle.eq_ignore_ascii_case(&message.from)
                            && seen_not_waiting.insert(m.handle.to_ascii_lowercase())
                        {
                            not_waiting_recipients.push(m.handle.clone());
                        }
                    }
                }
                continue;
            }
            if let Some(member) = members
                .iter()
                .find(|m| m.handle.eq_ignore_ascii_case(target))
            {
                if member.online
                    && !member.waiting
                    && seen_not_waiting.insert(member.handle.to_ascii_lowercase())
                {
                    not_waiting_recipients.push(member.handle.clone());
                }
            } else {
                unknown_recipients.push(target.clone());
            }
        }
        DeliveryRoster {
            unknown_recipients,
            not_waiting_recipients,
            active_members,
            waiting_members,
        }
    }

    #[cfg(test)]
    fn board_file(&self, board_id: &str) -> io::Result<PathBuf> {
        self.inner.board_file(board_id)
    }

    #[cfg(test)]
    fn wal_file(&self, board_id: &str) -> io::Result<PathBuf> {
        self.inner.wal_file(board_id)
    }

    fn list_archives(&self, board_id: &str) -> Vec<String> {
        let Ok(dir) = self.inner.archives_dir(board_id) else {
            return Vec::new();
        };
        let Ok(entries) = fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut names: Vec<String> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                let stem = name.strip_suffix(".json")?;
                check_archive_id(stem).ok()?;
                Some(stem.to_owned())
            })
            .collect();
        names.sort();
        names.reverse();
        names
    }

    fn load_archive(&self, board_id: &str, archive_id: &str) -> io::Result<PersistedBoard> {
        check_board_id(board_id)?;
        check_archive_id(archive_id)?;
        let path = self
            .inner
            .archives_dir(board_id)?
            .join(format!("{archive_id}.json"));
        match read_board_file(&path, board_id) {
            Ok(board) => Ok(board),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("archive '{archive_id}' not found"),
            )),
            Err(e) => Err(e),
        }
    }

    fn reject_if_corrupt(board_id: &str, slot: &BoardSlot) -> io::Result<()> {
        if slot.corrupt_blocked {
            return Err(invalid_data(format!(
                "board '{board_id}' storage (board.json / board.wal) is corrupted; refusing to overwrite"
            )));
        }
        Ok(())
    }

    pub(crate) fn show(
        &self,
        board_id: &str,
        tail: Option<usize>,
        task_only: bool,
        full: bool,
        archive: Option<&str>,
    ) -> io::Result<BoardSnapshot> {
        let archives = self.list_archives(board_id);
        let tail = if task_only {
            0
        } else {
            tail.unwrap_or(DEFAULT_SHOW_TAIL).min(MAX_QUERY_LIMIT)
        };
        let build_snapshot = |board: &PersistedBoard, live_revision: u64| {
            let start = board.messages.len().saturating_sub(tail);
            let messages = board.messages[start..]
                .iter()
                .map(|m| BoardMessageView::from_message(m, full))
                .collect();
            BoardSnapshot {
                board_id: board.id.clone(),
                epoch: board.epoch,
                live_revision,
                human_unread: (archive.is_none() && !task_only).then(|| {
                    board
                        .messages
                        .iter()
                        .filter(|m| {
                            m.in_inbox("human")
                                && !m.read_by.iter().any(|r| r.eq_ignore_ascii_case("human"))
                        })
                        .count()
                }),
                archive: archive.map(str::to_owned),
                lifecycle: board.lifecycle,
                latest_seq: board.latest_seq(),
                total_messages: board.messages.len(),
                task: board.task.clone(),
                messages,
                archives,
                members: Vec::new(),
            }
        };
        if let Some(archive_id) = archive {
            let archived_board = self.load_archive(board_id, archive_id)?;
            Ok(build_snapshot(&archived_board, 0))
        } else {
            let entry = self.inner.get_or_create_entry(board_id)?;
            self.inner.ensure_loaded(&entry, board_id, false)?;
            let slot = entry.state.lock().unwrap();
            Self::reject_if_corrupt(board_id, &slot)?;
            let live_revision = slot.live.borrow().0;
            Ok(build_snapshot(&slot.data, live_revision))
        }
    }

    /// Updates in-memory receipts immediately and queues them for coalesced WAL flush.
    /// Returns `(pending_len, summary_dirty)` for post-unlock scheduling and summary notification.
    fn record_passive_receipts_in_memory(
        slot: &mut BoardSlot,
        indices: &[usize],
        reader: Reader<'_>,
    ) -> (Option<usize>, bool) {
        if indices.is_empty() || !is_agent_reader(reader.name) {
            return (None, false);
        }
        let mut live_receipts = Vec::new();
        let mut touched_seqs = Vec::new();
        for &idx in indices {
            let seq = slot.data.messages[idx].seq;
            let reserved = slot.reserved_receipt_count(seq);
            let msg = &mut slot.data.messages[idx];
            if let Some(address) = msg.record_read_passive_bounded(reader, reserved) {
                let count = msg.read_by.len();
                live_receipts.push((seq, address.clone(), count));
                touched_seqs.push(seq);
                slot.pending_receipts.push(WalReceipt {
                    seq,
                    address,
                    session: reader.session,
                });
            }
        }
        if live_receipts.is_empty() {
            return (None, false);
        }
        slot.prune_unpicked_for_seqs(&touched_seqs);
        let summary_dirty = slot.sync_summary_digest();
        slot.push_live_event(BoardStreamEvent::Receipts(live_receipts));
        (Some(slot.pending_receipts.len()), summary_dirty)
    }

    #[cfg(test)]
    fn read(&self, board_id: &str, query: &BoardReadQuery) -> io::Result<BoardReadResult> {
        let reader = query.inbox_for.as_deref().map(|n| (n, None));
        self.read_for(board_id, query, reader)
    }

    pub(crate) fn read_for(
        &self,
        board_id: &str,
        query: &BoardReadQuery,
        reader: Option<(&str, Option<crate::SessionId>)>,
    ) -> io::Result<BoardReadResult> {
        let selectors = usize::from(query.seq.is_some())
            + usize::from(query.range.is_some())
            + usize::from(query.before.is_some())
            + usize::from(query.after.is_some())
            + usize::from(query.chain.is_some())
            + usize::from(query.task);
        if selectors > 1 {
            return Err(invalid_input(
                "specify at most one selector among seq, range, --before, --after, --chain, or --task",
            ));
        }

        let archived_board;
        let entry;
        let mut slot_guard;
        if let Some(archive_id) = query.archive.as_deref() {
            archived_board = Some(self.load_archive(board_id, archive_id)?);
            slot_guard = None;
        } else {
            entry = self.inner.get_or_create_entry(board_id)?;
            self.inner.ensure_loaded(&entry, board_id, false)?;
            let guard = entry.state.lock().unwrap();
            Self::reject_if_corrupt(board_id, &guard)?;
            archived_board = None;
            slot_guard = Some(guard);
        }

        let limit = query
            .limit
            .unwrap_or(DEFAULT_READ_LIMIT)
            .clamp(1, MAX_QUERY_LIMIT);
        let include_body = !query.index_only;

        if query.unread_only && query.inbox_for.is_none() {
            return Err(invalid_input("--unread requires an inbox"));
        }
        if let Some(inbox_name) = &query.inbox_for {
            check_reader(inbox_name)?;
            if query.seq.is_some() || query.range.is_some() || query.chain.is_some() || query.task {
                return Err(invalid_input(
                    "inbox supports --before or --after pagination only",
                ));
            }
            let session = reader.and_then(|(_, sid)| sid);
            let identity = Reader {
                name: inbox_name,
                session,
            };
            let (total_messages, has_more, delivered_indices) = {
                let board = match slot_guard.as_deref() {
                    Some(slot) => &slot.data,
                    None => archived_board.as_ref().unwrap(),
                };
                let matches: Vec<usize> = board
                    .messages
                    .iter()
                    .enumerate()
                    .filter(|(_, m)| {
                        m.addressed_as(identity).is_some()
                            && (!query.unread_only || !m.read_by_member(identity))
                    })
                    .map(|(idx, _)| idx)
                    .collect();
                let total_messages = matches.len();
                let window: Vec<usize> = matches
                    .into_iter()
                    .filter(|&idx| {
                        let seq = board.messages[idx].seq;
                        query.before.is_none_or(|n| seq < n) && query.after.is_none_or(|n| seq > n)
                    })
                    .collect();
                let skip = if query.after.is_some() {
                    0
                } else {
                    window.len().saturating_sub(limit)
                };
                let has_more = window.len() > limit;
                let delivered: Vec<usize> = window.into_iter().skip(skip).take(limit).collect();
                (total_messages, has_more, delivered)
            };
            let (pending_flush, summary_dirty) =
                if include_body && let Some(slot) = slot_guard.as_deref_mut() {
                    Self::record_passive_receipts_in_memory(slot, &delivered_indices, identity)
                } else {
                    (None, false)
                };
            let result = {
                let board = match slot_guard.as_deref() {
                    Some(slot) => &slot.data,
                    None => archived_board.as_ref().unwrap(),
                };
                BoardReadResult {
                    board_id: board.id.clone(),
                    epoch: board.epoch,
                    archive: query.archive.clone(),
                    lifecycle: board.lifecycle,
                    latest_seq: board.latest_seq(),
                    total_messages,
                    has_more,
                    task: None,
                    messages: delivered_indices
                        .into_iter()
                        .map(|idx| {
                            BoardMessageView::from_message(&board.messages[idx], include_body)
                        })
                        .collect(),
                }
            };
            drop(slot_guard);
            if summary_dirty {
                self.inner.notify_summary_changed();
            }
            if let Some(pending_len) = pending_flush {
                self.schedule_receipt_flush(board_id, pending_len);
            }
            return Ok(result);
        }

        if query.task {
            let board = match slot_guard.as_deref() {
                Some(slot) => &slot.data,
                None => archived_board.as_ref().unwrap(),
            };
            let task = board
                .task
                .clone()
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no task set"))?;
            return Ok(BoardReadResult {
                board_id: board.id.clone(),
                epoch: board.epoch,
                archive: query.archive.clone(),
                lifecycle: board.lifecycle,
                latest_seq: board.latest_seq(),
                total_messages: board.messages.len(),
                has_more: false,
                task: Some(task),
                messages: Vec::new(),
            });
        }

        let (selected_indices, has_more): (Vec<usize>, bool) = {
            let board = match slot_guard.as_deref() {
                Some(slot) => &slot.data,
                None => archived_board.as_ref().unwrap(),
            };
            if let Some(seq) = query.seq {
                let idx = board
                    .messages
                    .iter()
                    .position(|m| m.seq == seq)
                    .ok_or_else(|| {
                        io::Error::new(io::ErrorKind::NotFound, format!("message #{seq} not found"))
                    })?;
                (vec![idx], false)
            } else if let Some((start, end)) = query.range {
                if start == 0 || end < start {
                    return Err(invalid_input(
                        "invalid range: expected START..END with 1 <= START <= END",
                    ));
                }
                let matching: Vec<usize> = board
                    .messages
                    .iter()
                    .enumerate()
                    .filter(|(_, m)| m.seq >= start && m.seq <= end)
                    .map(|(idx, _)| idx)
                    .collect();
                let more = matching.len() > limit;
                (matching.into_iter().take(limit).collect(), more)
            } else if let Some(before) = query.before {
                let matching: Vec<usize> = board
                    .messages
                    .iter()
                    .enumerate()
                    .filter(|(_, m)| m.seq < before)
                    .map(|(idx, _)| idx)
                    .collect();
                let more = matching.len() > limit;
                let skip = matching.len().saturating_sub(limit);
                (matching.into_iter().skip(skip).collect(), more)
            } else if let Some(after) = query.after {
                let matching: Vec<usize> = board
                    .messages
                    .iter()
                    .enumerate()
                    .filter(|(_, m)| m.seq > after)
                    .map(|(idx, _)| idx)
                    .collect();
                let more = matching.len() > limit;
                (matching.into_iter().take(limit).collect(), more)
            } else if let Some(target) = query.chain {
                let seqs = collect_chain_seqs(&board.messages, target)?;
                let matching: Vec<usize> = board
                    .messages
                    .iter()
                    .enumerate()
                    .filter(|(_, m)| seqs.contains(&m.seq))
                    .map(|(idx, _)| idx)
                    .collect();
                let more = matching.len() > limit;
                (matching.into_iter().take(limit).collect(), more)
            } else {
                let len = board.messages.len();
                let more = len > limit;
                let skip = len.saturating_sub(limit);
                ((skip..len).collect(), more)
            }
        };

        let (pending_flush, summary_dirty) = if include_body
            && let Some(slot) = slot_guard.as_deref_mut()
            && let Some((name, session)) = reader
        {
            Self::record_passive_receipts_in_memory(
                slot,
                &selected_indices,
                Reader { name, session },
            )
        } else {
            (None, false)
        };

        let result = {
            let board = match slot_guard.as_deref() {
                Some(slot) => &slot.data,
                None => archived_board.as_ref().unwrap(),
            };
            BoardReadResult {
                board_id: board.id.clone(),
                epoch: board.epoch,
                archive: query.archive.clone(),
                lifecycle: board.lifecycle,
                latest_seq: board.latest_seq(),
                total_messages: board.messages.len(),
                has_more,
                task: None,
                messages: selected_indices
                    .into_iter()
                    .map(|idx| BoardMessageView::from_message(&board.messages[idx], include_body))
                    .collect(),
            }
        };
        drop(slot_guard);
        if summary_dirty {
            self.inner.notify_summary_changed();
        }
        if let Some(pending_len) = pending_flush {
            self.schedule_receipt_flush(board_id, pending_len);
        }
        Ok(result)
    }

    pub(crate) fn search(
        &self,
        board_id: &str,
        query: &BoardSearchQuery,
    ) -> io::Result<BoardSearchResult> {
        check_search_text(&query.text)?;
        let archived_board;
        let entry;
        let slot_guard;
        let board: &PersistedBoard = if let Some(archive_id) = query.archive.as_deref() {
            archived_board = self.load_archive(board_id, archive_id)?;
            &archived_board
        } else {
            entry = self.inner.get_or_create_entry(board_id)?;
            self.inner.ensure_loaded(&entry, board_id, false)?;
            slot_guard = entry.state.lock().unwrap();
            Self::reject_if_corrupt(board_id, &slot_guard)?;
            &slot_guard.data
        };

        let terms = query
            .text
            .as_deref()
            .map(split_search_terms)
            .unwrap_or_default();
        let ref_needle = query
            .ref_filter
            .as_deref()
            .map(|r| r.trim().to_ascii_lowercase())
            .filter(|r| !r.is_empty());
        let limit = query
            .limit
            .unwrap_or(DEFAULT_READ_LIMIT)
            .clamp(1, MAX_QUERY_LIMIT);

        let task_hit = board
            .task
            .as_ref()
            .filter(|_| {
                query.scope != BoardSearchScope::Messages
                    && query.to.is_none()
                    && ref_needle.is_none()
            })
            .filter(|task| {
                query
                    .from
                    .as_deref()
                    .is_none_or(|from| task.updated_by.eq_ignore_ascii_case(from))
                    && contains_all_terms(&task.body, &terms)
            })
            .map(|task| BoardTaskHit {
                rev: task.rev,
                updated_by: task.updated_by.clone(),
                locked: task.locked,
                snippet: make_snippet(&task.body, &terms),
            });
        let mut message_hits = Vec::new();
        let mut total_hits = usize::from(task_hit.is_some());

        let search_messages = matches!(
            query.scope,
            BoardSearchScope::All | BoardSearchScope::Messages
        );
        if search_messages {
            for msg in board.messages.iter().rev() {
                if let Some(from) = query.from.as_deref()
                    && !msg.from.eq_ignore_ascii_case(from)
                {
                    continue;
                }
                if let Some(to) = query.to.as_deref()
                    && !target_matches(&msg.to, to)
                {
                    continue;
                }
                if let Some(ref_sub) = ref_needle.as_deref()
                    && !msg.refs.iter().any(|r| {
                        if ref_sub.starts_with('#') {
                            r == ref_sub
                        } else {
                            r.to_ascii_lowercase().contains(ref_sub)
                        }
                    })
                {
                    continue;
                }
                let combined = format!("{}\n{}\n{}", msg.summary, msg.refs.join(" "), msg.body);
                if !contains_all_terms(&combined, &terms) {
                    continue;
                }
                total_hits += 1;
                if message_hits.len() < limit {
                    let snippet_source = if !msg.body.is_empty()
                        && (terms.is_empty() || contains_all_terms(&msg.body, &terms))
                    {
                        &msg.body
                    } else {
                        &msg.summary
                    };
                    message_hits.push(BoardMessageHit {
                        seq: msg.seq,
                        ts: msg.ts,
                        from: msg.from.clone(),
                        to: msg.to.clone(),
                        reply_to: msg.reply_to,
                        refs: msg.refs.clone(),
                        summary: msg.summary.clone(),
                        snippet: make_snippet(snippet_source, &terms),
                        body_bytes: msg.body.len(),
                    });
                }
            }
            message_hits.reverse();
        }

        Ok(BoardSearchResult {
            board_id: board.id.clone(),
            archive: query.archive.clone(),
            latest_seq: board.latest_seq(),
            total_hits,
            task_hit,
            message_hits,
        })
    }

    fn prepare_post(
        board: &PersistedBoard,
        reserved_receipts: &HashMap<u64, usize>,
        mut post: BoardPostRequest,
        sessions: &[crate::SessionInfo],
        now: u64,
    ) -> io::Result<(BoardMessage, Option<WalReceipt>)> {
        let board_id = board.id.as_str();
        post.from = crate::handles::normalize_handle_token(&post.from).map_err(invalid_input)?;
        check_reader(&post.from)?;
        check_session_id(&post.session_id)?;
        if post.to.len() > MAX_TO_RECIPIENTS {
            return Err(invalid_input(format!(
                "expected at most {MAX_TO_RECIPIENTS} --to recipients"
            )));
        }
        let mut recipients = Vec::with_capacity(post.to.len());
        let mut seen = HashSet::new();
        for raw in post.to {
            let name = crate::handles::normalize_handle_token(&raw).map_err(invalid_input)?;
            check_actor(&name)?;
            if seen.insert(name.clone()) {
                recipients.push(name);
            }
        }
        check_refs(&post.refs)?;
        check_summary(&post.summary)?;
        check_body(&post.body)?;

        if board.lifecycle == BoardLifecycle::Done {
            return Err(io::Error::new(
                io::ErrorKind::ResourceBusy,
                "board is marked done; run 'retty board resume' or 'retty board archive' first",
            ));
        }
        if board.messages.len() >= MAX_MESSAGES_PER_BOARD {
            return Err(io::Error::new(
                io::ErrorKind::ResourceBusy,
                format!(
                    "board reached {MAX_MESSAGES_PER_BOARD} message limit; run 'retty board archive' to start fresh"
                ),
            ));
        }
        for reference in post.refs.iter().filter_map(|r| r.strip_prefix('#')) {
            let seq = reference
                .parse::<u64>()
                .map_err(|_| invalid_input("post references use #SEQ"))?;
            if !board.messages.iter().any(|m| m.seq == seq) {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("referenced message #{seq} not found"),
                ));
            }
        }

        let reply_receipt = if let Some(reply) = post.reply_to {
            let target = board
                .messages
                .iter()
                .find(|m| m.seq == reply)
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        format!("reply target #{reply} not found"),
                    )
                })?;
            let reserved = reserved_receipts.get(&reply).copied().unwrap_or(0);
            target.check_read_receipt(
                Reader {
                    name: &post.from,
                    session: member_session(sessions, board_id, &post.from),
                },
                reserved,
            )?
        } else {
            None
        };

        let msg = BoardMessage {
            seq: board.next_seq,
            ts: now,
            from: post.from,
            session_id: post.session_id,
            recipient_sessions: recipients
                .iter()
                .filter_map(|name| {
                    member_session(sessions, board_id, name).map(|id| (name.clone(), id))
                })
                .collect(),
            to: recipients,
            reply_to: post.reply_to,
            refs: post.refs,
            summary: post.summary.trim().to_owned(),
            body: post.body,
            read_by: Vec::new(),
            read_sessions: BTreeMap::new(),
        };
        Ok((msg, reply_receipt))
    }

    #[cfg(test)]
    fn task(&self, board_id: &str, op: BoardTaskOp) -> io::Result<BoardTaskResult> {
        self.task_at(board_id, None, op, &[])
    }

    /// Task edits and an optional addressed post share a single commit. Rejecting
    /// a stale draft, invalid recipient or full board cannot partly dispatch it.
    pub(crate) fn task_at(
        &self,
        board_id: &str,
        expect_epoch: Option<u64>,
        mut op: BoardTaskOp,
        sessions: &[crate::SessionInfo],
    ) -> io::Result<BoardTaskResult> {
        op.actor = crate::handles::normalize_handle_token(&op.actor).map_err(invalid_input)?;
        check_reader(&op.actor)?;
        check_session_id(&op.session_id)?;
        if op.session_id.is_some() && op.force {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "agent terminals cannot use --force on the task; ask the human",
            ));
        }
        if let Some(body) = &op.body {
            check_body(body)?;
            if body.trim().is_empty() {
                return Err(invalid_input("empty task; use --rm to remove it"));
            }
        }
        if op.remove && (op.body.is_some() || !op.to.is_empty() || op.lock.is_some()) {
            return Err(invalid_input(
                "cannot combine --rm with content, --to, or a lock change",
            ));
        }
        if !op.remove && op.body.is_none() && op.lock.is_none() && op.to.is_empty() {
            return Err(invalid_input(
                "provide a task, recipients, a lock change, or --rm",
            ));
        }
        let entry = self.inner.get_or_create_entry(board_id)?;
        let board_path = self.inner.board_file(board_id)?;
        let wal_path = self.inner.wal_file(board_id)?;
        let mut io = entry.io.lock().unwrap();
        self.inner
            .ensure_loaded_with_io(&entry, &mut io, board_id, true)?;

        let now = now_ms();
        let prepared = {
            let mut slot = entry.state.lock().unwrap();
            Self::reject_if_corrupt(board_id, &slot)?;
            slot.check_epoch(expect_epoch)?;
            if slot.data.lifecycle == BoardLifecycle::Done {
                return Err(io::Error::new(
                    io::ErrorKind::ResourceBusy,
                    "board is marked done; run 'retty board resume' or 'retty board archive' first",
                ));
            }
            let current = slot.data.task.as_ref();
            let revision = current.map_or(0, |task| task.rev);
            if let Some(expected) = op.expect_rev
                && expected != revision
            {
                return Err(io::Error::new(
                    io::ErrorKind::ResourceBusy,
                    format!(
                        "task revision conflict: expected rev {expected}, current rev {revision}"
                    ),
                ));
            }
            if current.is_none() && op.body.is_none() {
                return Err(io::Error::new(io::ErrorKind::NotFound, "no task set"));
            }
            let changed = current.is_none_or(|task| {
                op.remove
                    || op.body.as_ref().is_some_and(|body| body != &task.body)
                    || op.lock.is_some_and(|locked| locked != task.locked)
            });
            if changed && current.is_some_and(|task| task.locked) {
                if op.session_id.is_some() {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        format!(
                            "task is locked (rev {revision}); agent terminals cannot unlock, remove, or modify a locked task"
                        ),
                    ));
                }
                if !op.force && op.lock != Some(false) {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        format!(
                            "task is locked (rev {revision}); pass --unlock or --force to modify"
                        ),
                    ));
                }
            }
            if !changed && op.to.is_empty() {
                return Ok(BoardTaskResult {
                    board_id: slot.data.id.clone(),
                    removed: op.remove,
                    task: slot.data.task.clone(),
                    posted_seq: None,
                    board_rev: slot.data.board_rev,
                    unknown_recipients: Vec::new(),
                    not_waiting_recipients: Vec::new(),
                    active_members: Vec::new(),
                    waiting_members: Vec::new(),
                });
            }

            let pending_empty = slot.pending_receipts.is_empty();
            let base_rev = slot.data.board_rev;
            let receipts_rev = (!pending_empty).then_some(base_rev.saturating_add(1));
            let task_rev = if pending_empty {
                base_rev.saturating_add(1)
            } else {
                base_rev.saturating_add(2)
            };

            let task_change = if op.remove {
                WalTaskChange::Remove
            } else if changed {
                WalTaskChange::Set {
                    task: BoardTask {
                        body: op
                            .body
                            .or_else(|| current.map(|task| task.body.clone()))
                            .ok_or_else(|| invalid_input("missing task"))?,
                        rev: task_rev,
                        updated_by: op.actor.clone(),
                        session_id: op.session_id.clone(),
                        updated_at: now,
                        locked: op
                            .lock
                            .unwrap_or_else(|| current.is_some_and(|task| task.locked)),
                    },
                }
            } else {
                WalTaskChange::Unchanged
            };

            let effective_task = match &task_change {
                WalTaskChange::Set { task } => Some(task),
                WalTaskChange::Remove => None,
                WalTaskChange::Unchanged => current,
            };
            let new_task_seq = if changed {
                slot.data.next_seq
            } else {
                slot.data.task_seq
            };
            let new_next_seq = slot.data.next_seq.saturating_add(1);

            let dispatch = if op.to.is_empty() {
                None
            } else {
                let task = effective_task.ok_or_else(|| invalid_input("no task to dispatch"))?;
                let title = task
                    .body
                    .trim()
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .trim_start_matches('#')
                    .trim();
                let mut summary = String::from("Task");
                if !title.is_empty() {
                    summary.push_str(" · ");
                    for ch in title.chars().filter(|c| !c.is_control()) {
                        if summary.len() + ch.len_utf8() > MAX_SUMMARY_BYTES {
                            break;
                        }
                        summary.push(ch);
                    }
                }
                let post = BoardPostRequest {
                    from: op.actor,
                    session_id: op.session_id,
                    to: op.to,
                    reply_to: None,
                    refs: vec![format!("task:r{}", task.rev)],
                    summary,
                    // A subsequent edit may replace the task before the recipient wakes.
                    body: task.body.clone(),
                };
                let (msg, _) =
                    Self::prepare_post(&slot.data, &slot.reserved_receipts, post, sessions, now)?;
                Some(msg)
            };

            let taken_pending = std::mem::take(&mut slot.pending_receipts);
            let mut frames = Vec::new();
            let mut record_count = 0usize;
            let mut encode_ok = true;
            if let Some(r_rev) = receipts_rev {
                let rcpt_rec = WalRecord {
                    version: WAL_SCHEMA_VERSION,
                    board_id: board_id.to_owned(),
                    epoch: slot.data.epoch,
                    board_rev: r_rev,
                    updated_at: slot.data.updated_at,
                    op: WalOp::Receipts {
                        receipts: taken_pending.clone(),
                    },
                };
                if encode_wal_record(&rcpt_rec, &mut frames).is_ok() {
                    record_count += 1;
                } else {
                    encode_ok = false;
                }
            }
            if encode_ok {
                let task_rec = WalRecord {
                    version: WAL_SCHEMA_VERSION,
                    board_id: board_id.to_owned(),
                    epoch: slot.data.epoch,
                    board_rev: task_rev,
                    updated_at: now,
                    op: WalOp::Task {
                        task_change: task_change.clone(),
                        task_seq: new_task_seq,
                        next_seq: new_next_seq,
                        message: dispatch.clone(),
                    },
                };
                if encode_wal_record(&task_rec, &mut frames).is_ok() {
                    record_count += 1;
                } else {
                    encode_ok = false;
                }
            }

            let near_limit = slot.approx_serialized_bytes.saturating_add(frames.len())
                > MAX_BOARD_SERIALIZED_BYTES.saturating_sub(512 * 1024);
            let must_compact = !encode_ok
                || !slot.persisted_on_disk
                || io.should_compact(frames.len(), record_count)
                || near_limit;

            let plan = if must_compact {
                let mut snap = slot.data.clone();
                match &task_change {
                    WalTaskChange::Unchanged => {}
                    WalTaskChange::Set { task } => snap.task = Some(task.clone()),
                    WalTaskChange::Remove => snap.task = None,
                }
                snap.task_seq = new_task_seq;
                snap.next_seq = new_next_seq;
                snap.board_rev = task_rev;
                snap.updated_at = now;
                if let Some(msg) = &dispatch {
                    snap.messages.push(msg.clone());
                }
                if near_limit && let Err(err) = serialize_bounded_board(&snap) {
                    slot.restore_pending_receipts(taken_pending);
                    return Err(err);
                }
                WritePlan::Compact { snapshot: snap }
            } else {
                WritePlan::Wal {
                    frames,
                    record_count,
                }
            };
            let delta_bytes = dispatch.as_ref().map_or(256, |m| m.body.len() + 256);
            (
                taken_pending,
                task_change,
                new_task_seq,
                new_next_seq,
                task_rev,
                dispatch,
                delta_bytes,
                plan,
            )
        };

        let (
            taken_pending,
            task_change,
            new_task_seq,
            new_next_seq,
            task_rev,
            dispatch,
            delta_bytes,
            plan,
        ) = prepared;
        let write_res = execute_write_plan(&board_path, &wal_path, &mut io, plan);
        let (result, summary_dirty) = {
            let mut slot = entry.state.lock().unwrap();
            let compacted_len = match write_res {
                Ok(len) => len,
                Err(err) => {
                    slot.restore_pending_receipts(taken_pending);
                    return Err(err);
                }
            };
            let old_task_seq = slot.data.task_seq;
            let task_mutated = !matches!(task_change, WalTaskChange::Unchanged);
            match task_change {
                WalTaskChange::Unchanged => {}
                WalTaskChange::Set { task } => slot.data.task = Some(task),
                WalTaskChange::Remove => slot.data.task = None,
            }
            slot.data.task_seq = new_task_seq;
            slot.data.next_seq = new_next_seq;
            slot.data.board_rev = task_rev;
            slot.data.updated_at = now;
            if let Some(msg) = &dispatch {
                slot.data.messages.push(msg.clone());
            }
            slot.persisted_on_disk = true;
            if let Some(len) = compacted_len {
                slot.approx_serialized_bytes = len;
            } else {
                slot.approx_serialized_bytes =
                    slot.approx_serialized_bytes.saturating_add(delta_bytes);
            }
            let wake_waiters =
                new_task_seq != old_task_seq || dispatch.as_ref().is_some_and(|m| !m.to.is_empty());
            if wake_waiters {
                slot.wake_all_waiters(slot.data.board_rev);
            }
            if task_mutated {
                let latest_seq = slot.data.latest_seq();
                let task_snap = slot.data.task.clone();
                slot.push_live_event(BoardStreamEvent::TaskUpdated {
                    task: task_snap,
                    latest_seq,
                });
            }
            if let Some(msg) = &dispatch {
                slot.push_live_event(BoardStreamEvent::MessageAppended(
                    BoardMessageView::from_message(msg, true),
                ));
            }
            let summary_dirty = slot.sync_summary_digest();
            (
                BoardTaskResult {
                    board_id: slot.data.id.clone(),
                    removed: op.remove,
                    task: slot.data.task.clone(),
                    posted_seq: dispatch.as_ref().map(|post| post.seq),
                    board_rev: slot.data.board_rev,
                    unknown_recipients: Vec::new(),
                    not_waiting_recipients: Vec::new(),
                    active_members: Vec::new(),
                    waiting_members: Vec::new(),
                },
                summary_dirty,
            )
        };
        drop(io);
        if summary_dirty {
            self.inner.notify_summary_changed();
        }
        let mut result = result;
        if let Some(post) = dispatch {
            let roster = self.delivery_roster(board_id, &post, sessions);
            result.unknown_recipients = roster.unknown_recipients;
            result.not_waiting_recipients = roster.not_waiting_recipients;
            result.active_members = roster.active_members;
            result.waiting_members = roster.waiting_members;
        }
        Ok(result)
    }

    #[cfg(test)]
    fn post(&self, board_id: &str, post: BoardPostRequest) -> io::Result<BoardPostedResult> {
        self.post_at(board_id, None, post, &[])
    }

    pub(crate) fn post_at(
        &self,
        board_id: &str,
        expect_epoch: Option<u64>,
        post: BoardPostRequest,
        sessions: &[crate::SessionInfo],
    ) -> io::Result<BoardPostedResult> {
        let entry = self.inner.get_or_create_entry(board_id)?;
        let board_path = self.inner.board_file(board_id)?;
        let wal_path = self.inner.wal_file(board_id)?;
        let mut io = entry.io.lock().unwrap();
        self.inner
            .ensure_loaded_with_io(&entry, &mut io, board_id, true)?;

        let now = now_ms();
        let (taken_pending, msg, reply_receipt, post_rev, delta_bytes, plan) = {
            let mut slot = entry.state.lock().unwrap();
            Self::reject_if_corrupt(board_id, &slot)?;
            slot.check_epoch(expect_epoch)?;
            let (msg, reply_receipt) =
                Self::prepare_post(&slot.data, &slot.reserved_receipts, post, sessions, now)?;

            let pending_empty = slot.pending_receipts.is_empty();
            let base_rev = slot.data.board_rev;
            let receipts_rev = (!pending_empty).then_some(base_rev.saturating_add(1));
            let post_rev = if pending_empty {
                base_rev.saturating_add(1)
            } else {
                base_rev.saturating_add(2)
            };

            let taken_pending = std::mem::take(&mut slot.pending_receipts);
            let mut frames = Vec::new();
            let mut record_count = 0usize;
            let mut encode_ok = true;
            if let Some(r_rev) = receipts_rev {
                let rcpt_rec = WalRecord {
                    version: WAL_SCHEMA_VERSION,
                    board_id: board_id.to_owned(),
                    epoch: slot.data.epoch,
                    board_rev: r_rev,
                    updated_at: slot.data.updated_at,
                    op: WalOp::Receipts {
                        receipts: taken_pending.clone(),
                    },
                };
                if encode_wal_record(&rcpt_rec, &mut frames).is_ok() {
                    record_count += 1;
                } else {
                    encode_ok = false;
                }
            }
            if encode_ok {
                let post_rec = WalRecord {
                    version: WAL_SCHEMA_VERSION,
                    board_id: board_id.to_owned(),
                    epoch: slot.data.epoch,
                    board_rev: post_rev,
                    updated_at: now,
                    op: WalOp::Post {
                        message: msg.clone(),
                        reply_receipt: reply_receipt.clone(),
                    },
                };
                if encode_wal_record(&post_rec, &mut frames).is_ok() {
                    record_count += 1;
                } else {
                    encode_ok = false;
                }
            }

            let delta_bytes = frames.len().max(msg.body.len() + 256);
            let near_limit = slot.approx_serialized_bytes.saturating_add(delta_bytes)
                > MAX_BOARD_SERIALIZED_BYTES.saturating_sub(512 * 1024);
            let must_compact = !encode_ok
                || !slot.persisted_on_disk
                || io.should_compact(frames.len(), record_count)
                || near_limit;

            let plan = if must_compact {
                let mut snap = slot.data.clone();
                if let Some(rcpt) = &reply_receipt
                    && let Some(target) = snap.messages.iter_mut().find(|m| m.seq == rcpt.seq)
                {
                    let _ = target.apply_wal_receipt(rcpt);
                }
                snap.next_seq = snap.next_seq.saturating_add(1);
                snap.board_rev = post_rev;
                snap.updated_at = now;
                snap.messages.push(msg.clone());
                if near_limit && let Err(err) = serialize_bounded_board(&snap) {
                    slot.restore_pending_receipts(taken_pending);
                    return Err(err);
                }
                WritePlan::Compact { snapshot: snap }
            } else {
                WritePlan::Wal {
                    frames,
                    record_count,
                }
            };
            if let Some(rcpt) = &reply_receipt {
                slot.reserve_receipt(rcpt.seq);
            }
            (
                taken_pending,
                msg,
                reply_receipt,
                post_rev,
                delta_bytes,
                plan,
            )
        };

        let write_res = execute_write_plan(&board_path, &wal_path, &mut io, plan);
        let (result, summary_dirty) = {
            let mut slot = entry.state.lock().unwrap();
            if let Some(rcpt) = &reply_receipt {
                slot.release_receipt(rcpt.seq);
            }
            let compacted_len = match write_res {
                Ok(len) => len,
                Err(err) => {
                    slot.restore_pending_receipts(taken_pending);
                    return Err(err);
                }
            };
            let mut reply_live_receipt = None;
            if let Some(rcpt) = &reply_receipt {
                if let Some(target) = slot.data.messages.iter_mut().find(|m| m.seq == rcpt.seq)
                    && target.apply_wal_receipt(rcpt).unwrap_or(false)
                {
                    reply_live_receipt =
                        Some((rcpt.seq, rcpt.address.clone(), target.read_by.len()));
                }
                slot.prune_pending_receipt(rcpt);
                slot.prune_unpicked_for_seqs(&[rcpt.seq]);
            }
            slot.data.next_seq = slot.data.next_seq.saturating_add(1);
            slot.data.board_rev = post_rev;
            slot.data.updated_at = now;
            slot.data.messages.push(msg.clone());
            slot.persisted_on_disk = true;
            if let Some(len) = compacted_len {
                slot.approx_serialized_bytes = len;
            } else {
                slot.approx_serialized_bytes =
                    slot.approx_serialized_bytes.saturating_add(delta_bytes);
            }
            if !msg.to.is_empty() {
                slot.wake_all_waiters(slot.data.board_rev);
            } else {
                slot.wake_wildcard_waiters(slot.data.board_rev);
            }
            if let Some(rcpt_delta) = reply_live_receipt {
                slot.push_live_event(BoardStreamEvent::Receipts(vec![rcpt_delta]));
            }
            slot.push_live_event(BoardStreamEvent::MessageAppended(
                BoardMessageView::from_message(&msg, true),
            ));
            let summary_dirty = slot.sync_summary_digest();
            (
                BoardPostedResult {
                    board_id: slot.data.id.clone(),
                    message: msg,
                    lifecycle: slot.data.lifecycle,
                    unknown_recipients: Vec::new(),
                    not_waiting_recipients: Vec::new(),
                    active_members: Vec::new(),
                    waiting_members: Vec::new(),
                },
                summary_dirty,
            )
        };
        drop(io);
        if summary_dirty {
            self.inner.notify_summary_changed();
        }
        Ok(result)
    }

    /// A receipt updates only the addressed posts, never the wait cursor or handoff count.
    #[cfg(test)]
    fn acknowledge(
        &self,
        board_id: &str,
        reader: &str,
        epoch: u64,
        seqs: &[u64],
    ) -> io::Result<Vec<u64>> {
        self.acknowledge_for(board_id, reader, None, epoch, seqs)
    }

    pub(crate) fn acknowledge_for(
        &self,
        board_id: &str,
        reader: &str,
        session: Option<crate::SessionId>,
        epoch: u64,
        seqs: &[u64],
    ) -> io::Result<Vec<u64>> {
        check_reader(reader)?;
        if seqs.is_empty() || seqs.len() > MAX_QUERY_LIMIT {
            return Err(invalid_input(format!(
                "expected 1..={MAX_QUERY_LIMIT} message numbers"
            )));
        }
        let entry = self.inner.get_or_create_entry(board_id)?;
        let board_path = self.inner.board_file(board_id)?;
        let wal_path = self.inner.wal_file(board_id)?;
        let mut io = entry.io.lock().unwrap();
        self.inner
            .ensure_loaded_with_io(&entry, &mut io, board_id, true)?;

        let (taken_pending, ack_receipts, updated, new_rev, delta_bytes, plan) = {
            let mut slot = entry.state.lock().unwrap();
            Self::reject_if_corrupt(board_id, &slot)?;
            slot.check_epoch(Some(epoch))?;
            let mut wanted: HashSet<_> = seqs.iter().copied().collect();
            let identity = Reader {
                name: reader,
                session,
            };
            let mut ack_receipts = Vec::new();
            let mut updated = Vec::new();
            for msg in &slot.data.messages {
                if wanted.remove(&msg.seq) {
                    let reserved = slot.reserved_receipt_count(msg.seq);
                    if let Some(rcpt) = msg.check_read_receipt(identity, reserved)? {
                        updated.push(msg.seq);
                        ack_receipts.push(rcpt);
                    }
                }
            }
            if !wanted.is_empty() {
                return Err(io::Error::new(io::ErrorKind::NotFound, "message not found"));
            }
            if updated.is_empty() {
                return Ok(Vec::new());
            }

            let taken_pending = std::mem::take(&mut slot.pending_receipts);
            let new_rev = slot.data.board_rev.saturating_add(1);
            let mut combined = taken_pending.clone();
            combined.extend(ack_receipts.iter().cloned());
            let record = WalRecord {
                version: WAL_SCHEMA_VERSION,
                board_id: board_id.to_owned(),
                epoch: slot.data.epoch,
                board_rev: new_rev,
                updated_at: slot.data.updated_at,
                op: WalOp::Receipts { receipts: combined },
            };
            let mut frames = Vec::new();
            let delta_bytes;
            let must_compact = match encode_wal_record(&record, &mut frames) {
                Ok(()) => {
                    delta_bytes = frames.len();
                    !slot.persisted_on_disk || io.should_compact(frames.len(), 1)
                }
                Err(_) => {
                    delta_bytes = ack_receipts.len().saturating_mul(64);
                    true
                }
            };
            let plan = if must_compact {
                let mut snap = slot.data.clone();
                for rcpt in &ack_receipts {
                    if let Some(target) = snap.messages.iter_mut().find(|m| m.seq == rcpt.seq) {
                        let _ = target.apply_wal_receipt(rcpt);
                    }
                }
                snap.board_rev = new_rev;
                WritePlan::Compact { snapshot: snap }
            } else {
                WritePlan::Wal {
                    frames,
                    record_count: 1,
                }
            };
            for rcpt in &ack_receipts {
                slot.reserve_receipt(rcpt.seq);
            }
            (
                taken_pending,
                ack_receipts,
                updated,
                new_rev,
                delta_bytes,
                plan,
            )
        };

        let write_res = execute_write_plan(&board_path, &wal_path, &mut io, plan);
        let summary_dirty = {
            let mut slot = entry.state.lock().unwrap();
            for rcpt in &ack_receipts {
                slot.release_receipt(rcpt.seq);
            }
            let compacted_len = match write_res {
                Ok(len) => len,
                Err(err) => {
                    slot.restore_pending_receipts(taken_pending);
                    return Err(err);
                }
            };
            let mut live_receipts = Vec::with_capacity(ack_receipts.len());
            let mut touched_seqs = Vec::with_capacity(ack_receipts.len());
            for rcpt in &ack_receipts {
                if let Some(target) = slot.data.messages.iter_mut().find(|m| m.seq == rcpt.seq)
                    && target.apply_wal_receipt(rcpt).unwrap_or(false)
                {
                    live_receipts.push((rcpt.seq, rcpt.address.clone(), target.read_by.len()));
                    touched_seqs.push(rcpt.seq);
                }
                slot.prune_pending_receipt(rcpt);
            }
            slot.prune_unpicked_for_seqs(&touched_seqs);
            slot.data.board_rev = new_rev;
            slot.persisted_on_disk = true;
            if let Some(len) = compacted_len {
                slot.approx_serialized_bytes = len;
            } else {
                slot.approx_serialized_bytes =
                    slot.approx_serialized_bytes.saturating_add(delta_bytes);
            }
            if !live_receipts.is_empty() {
                slot.push_live_event(BoardStreamEvent::Receipts(live_receipts));
            }
            slot.sync_summary_digest()
        };
        drop(io);
        if summary_dirty {
            self.inner.notify_summary_changed();
        }
        Ok(updated)
    }

    #[cfg(test)]
    fn control(&self, board_id: &str, op: BoardControlOp) -> io::Result<BoardControlResult> {
        self.control_at(board_id, None, op)
    }

    pub(crate) fn control_at(
        &self,
        board_id: &str,
        expect_epoch: Option<u64>,
        op: BoardControlOp,
    ) -> io::Result<BoardControlResult> {
        check_actor(&op.actor)?;
        check_session_id(&op.session_id)?;
        check_reason(&op.reason)?;
        if op.session_id.is_some()
            && matches!(
                op.action,
                BoardControlAction::Clear { .. }
                    | BoardControlAction::DeleteMessage { .. }
                    | BoardControlAction::Archive { .. }
                    | BoardControlAction::DeleteArchive { .. }
            )
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "agent terminals cannot run destructive board operations (clear, delete, archive); ask the human",
            ));
        }

        let entry = self.inner.get_or_create_entry(board_id)?;
        let board_path = self.inner.board_file(board_id)?;
        let wal_path = self.inner.wal_file(board_id)?;
        let mut io = entry.io.lock().unwrap();
        self.inner
            .ensure_loaded_with_io(&entry, &mut io, board_id, true)?;

        let now = now_ms();
        let mut archived_id = None;
        match op.action {
            BoardControlAction::Pause | BoardControlAction::Resume | BoardControlAction::Done => {
                let target = match op.action {
                    BoardControlAction::Pause => BoardLifecycle::Paused,
                    BoardControlAction::Resume => BoardLifecycle::Active,
                    BoardControlAction::Done => BoardLifecycle::Done,
                    _ => unreachable!(),
                };
                let (taken_pending, new_rev, plan) = {
                    let mut slot = entry.state.lock().unwrap();
                    Self::reject_if_corrupt(board_id, &slot)?;
                    slot.check_epoch(expect_epoch)?;
                    if slot.data.lifecycle == target {
                        return Ok(BoardControlResult {
                            board_id: slot.data.id.clone(),
                            lifecycle: slot.data.lifecycle,
                            latest_seq: slot.data.latest_seq(),
                            archived_id: None,
                        });
                    }
                    let pending_empty = slot.pending_receipts.is_empty();
                    let base_rev = slot.data.board_rev;
                    let receipts_rev = (!pending_empty).then_some(base_rev.saturating_add(1));
                    let new_rev = if pending_empty {
                        base_rev.saturating_add(1)
                    } else {
                        base_rev.saturating_add(2)
                    };
                    let taken_pending = std::mem::take(&mut slot.pending_receipts);
                    let mut frames = Vec::new();
                    let mut record_count = 0usize;
                    let mut encode_ok = true;
                    if let Some(r_rev) = receipts_rev {
                        let rcpt_rec = WalRecord {
                            version: WAL_SCHEMA_VERSION,
                            board_id: board_id.to_owned(),
                            epoch: slot.data.epoch,
                            board_rev: r_rev,
                            updated_at: slot.data.updated_at,
                            op: WalOp::Receipts {
                                receipts: taken_pending.clone(),
                            },
                        };
                        if encode_wal_record(&rcpt_rec, &mut frames).is_ok() {
                            record_count += 1;
                        } else {
                            encode_ok = false;
                        }
                    }
                    if encode_ok {
                        let life_rec = WalRecord {
                            version: WAL_SCHEMA_VERSION,
                            board_id: board_id.to_owned(),
                            epoch: slot.data.epoch,
                            board_rev: new_rev,
                            updated_at: now,
                            op: WalOp::Lifecycle { lifecycle: target },
                        };
                        if encode_wal_record(&life_rec, &mut frames).is_ok() {
                            record_count += 1;
                        } else {
                            encode_ok = false;
                        }
                    }
                    let plan = if !encode_ok
                        || !slot.persisted_on_disk
                        || io.should_compact(frames.len(), record_count)
                    {
                        let mut snap = slot.data.clone();
                        snap.lifecycle = target;
                        snap.board_rev = new_rev;
                        snap.updated_at = now;
                        WritePlan::Compact { snapshot: snap }
                    } else {
                        WritePlan::Wal {
                            frames,
                            record_count,
                        }
                    };
                    (taken_pending, new_rev, plan)
                };
                let write_res = execute_write_plan(&board_path, &wal_path, &mut io, plan);
                let summary_dirty = {
                    let mut slot = entry.state.lock().unwrap();
                    let compacted_len = match write_res {
                        Ok(len) => len,
                        Err(err) => {
                            slot.restore_pending_receipts(taken_pending);
                            return Err(err);
                        }
                    };
                    slot.data.lifecycle = target;
                    slot.data.board_rev = new_rev;
                    slot.data.updated_at = now;
                    slot.persisted_on_disk = true;
                    if target == BoardLifecycle::Done {
                        slot.unpicked_targets.clear();
                    }
                    if let Some(len) = compacted_len {
                        slot.approx_serialized_bytes = len;
                    }
                    slot.wake_all_waiters(slot.data.board_rev);
                    slot.push_live_event(BoardStreamEvent::LifecycleChanged(target));
                    slot.sync_summary_digest()
                };
                if summary_dirty {
                    self.inner.notify_summary_changed();
                }
            }
            BoardControlAction::Clear { keep_locked } => {
                let fresh = {
                    let slot = entry.state.lock().unwrap();
                    Self::reject_if_corrupt(board_id, &slot)?;
                    slot.check_epoch(expect_epoch)?;
                    let mut fresh = PersistedBoard::empty(board_id, now);
                    fresh.epoch = slot.data.epoch.saturating_add(1);
                    fresh.board_rev = slot.data.board_rev.saturating_add(1);
                    if keep_locked {
                        copy_locked_task(&slot.data, &mut fresh);
                    }
                    fresh
                };
                let compacted_len = compact_to_disk(&board_path, &wal_path, &mut io, &fresh)?;
                let summary_dirty = {
                    let mut slot = entry.state.lock().unwrap();
                    slot.reports.clear();
                    slot.pending_receipts.clear();
                    slot.unpicked_targets.clear();
                    slot.data = fresh;
                    slot.persisted_on_disk = true;
                    slot.approx_serialized_bytes = compacted_len;
                    slot.wake_all_waiters(slot.data.board_rev);
                    slot.push_live_event(BoardStreamEvent::Refresh);
                    slot.sync_summary_digest()
                };
                if summary_dirty {
                    self.inner.notify_summary_changed();
                }
            }
            BoardControlAction::DeleteMessage { seq } => {
                let (taken_pending, new_rev, plan) = {
                    let mut slot = entry.state.lock().unwrap();
                    Self::reject_if_corrupt(board_id, &slot)?;
                    slot.check_epoch(expect_epoch)?;
                    let Some(pos) = slot.data.messages.iter().position(|m| m.seq == seq) else {
                        return Err(io::Error::new(
                            io::ErrorKind::NotFound,
                            format!("message #{seq} not found"),
                        ));
                    };
                    let pending_empty = slot.pending_receipts.is_empty();
                    let base_rev = slot.data.board_rev;
                    let receipts_rev = (!pending_empty).then_some(base_rev.saturating_add(1));
                    let new_rev = if pending_empty {
                        base_rev.saturating_add(1)
                    } else {
                        base_rev.saturating_add(2)
                    };
                    let taken_pending = std::mem::take(&mut slot.pending_receipts);
                    let mut frames = Vec::new();
                    let mut record_count = 0usize;
                    let mut encode_ok = true;
                    if let Some(r_rev) = receipts_rev {
                        let rcpt_rec = WalRecord {
                            version: WAL_SCHEMA_VERSION,
                            board_id: board_id.to_owned(),
                            epoch: slot.data.epoch,
                            board_rev: r_rev,
                            updated_at: slot.data.updated_at,
                            op: WalOp::Receipts {
                                receipts: taken_pending.clone(),
                            },
                        };
                        if encode_wal_record(&rcpt_rec, &mut frames).is_ok() {
                            record_count += 1;
                        } else {
                            encode_ok = false;
                        }
                    }
                    if encode_ok {
                        let del_rec = WalRecord {
                            version: WAL_SCHEMA_VERSION,
                            board_id: board_id.to_owned(),
                            epoch: slot.data.epoch,
                            board_rev: new_rev,
                            updated_at: now,
                            op: WalOp::DeleteMessage { seq },
                        };
                        if encode_wal_record(&del_rec, &mut frames).is_ok() {
                            record_count += 1;
                        } else {
                            encode_ok = false;
                        }
                    }
                    let plan = if !encode_ok
                        || !slot.persisted_on_disk
                        || io.should_compact(frames.len(), record_count)
                    {
                        let mut snap = slot.data.clone();
                        snap.messages.remove(pos);
                        snap.board_rev = new_rev;
                        snap.updated_at = now;
                        WritePlan::Compact { snapshot: snap }
                    } else {
                        WritePlan::Wal {
                            frames,
                            record_count,
                        }
                    };
                    (taken_pending, new_rev, plan)
                };
                let write_res = execute_write_plan(&board_path, &wal_path, &mut io, plan);
                let summary_dirty = {
                    let mut slot = entry.state.lock().unwrap();
                    let compacted_len = match write_res {
                        Ok(len) => len,
                        Err(err) => {
                            slot.restore_pending_receipts(taken_pending);
                            return Err(err);
                        }
                    };
                    if let Some(pos) = slot.data.messages.iter().position(|m| m.seq == seq) {
                        slot.data.messages.remove(pos);
                    }
                    slot.pending_receipts.retain(|r| r.seq != seq);
                    slot.unpicked_targets.remove(&seq);
                    slot.data.board_rev = new_rev;
                    slot.data.updated_at = now;
                    slot.persisted_on_disk = true;
                    if let Some(len) = compacted_len {
                        slot.approx_serialized_bytes = len;
                    }
                    slot.push_live_event(BoardStreamEvent::MessageDeleted(seq));
                    slot.sync_summary_digest()
                };
                if summary_dirty {
                    self.inner.notify_summary_changed();
                }
            }
            BoardControlAction::Archive { label, keep_locked } => {
                let mut base_name = format!("{now}");
                if let Some(raw_label) = label.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    let sanitized: String = raw_label
                        .chars()
                        .map(|c| {
                            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                                c
                            } else {
                                '-'
                            }
                        })
                        .take(32)
                        .collect();
                    let trimmed = sanitized.trim_matches(['.', '-']);
                    if !trimmed.is_empty() {
                        base_name = format!("{now}-{trimmed}");
                    }
                }
                check_archive_id(&base_name)?;
                let (snapshot_bytes, fresh) = {
                    let slot = entry.state.lock().unwrap();
                    Self::reject_if_corrupt(board_id, &slot)?;
                    slot.check_epoch(expect_epoch)?;
                    let snapshot_bytes = serialize_bounded_board(&slot.data)?;
                    let mut fresh = PersistedBoard::empty(board_id, now);
                    fresh.epoch = slot.data.epoch.saturating_add(1);
                    fresh.board_rev = slot.data.board_rev.saturating_add(1);
                    if keep_locked {
                        copy_locked_task(&slot.data, &mut fresh);
                    }
                    (snapshot_bytes, fresh)
                };
                let archives_dir = self.inner.archives_dir(board_id)?;
                let archive_name =
                    write_immutable_archive(&archives_dir, &base_name, &snapshot_bytes)?;
                let compacted_len = compact_to_disk(&board_path, &wal_path, &mut io, &fresh)?;
                let summary_dirty = {
                    let mut slot = entry.state.lock().unwrap();
                    slot.reports.clear();
                    slot.pending_receipts.clear();
                    slot.unpicked_targets.clear();
                    slot.data = fresh;
                    slot.persisted_on_disk = true;
                    slot.approx_serialized_bytes = compacted_len;
                    slot.wake_all_waiters(slot.data.board_rev);
                    slot.push_live_event(BoardStreamEvent::Refresh);
                    slot.sync_summary_digest()
                };
                if summary_dirty {
                    self.inner.notify_summary_changed();
                }
                archived_id = Some(archive_name);
            }
            BoardControlAction::DeleteArchive { archive } => {
                check_archive_id(&archive)?;
                {
                    let slot = entry.state.lock().unwrap();
                    Self::reject_if_corrupt(board_id, &slot)?;
                    slot.check_epoch(expect_epoch)?;
                }
                let archives_dir = self.inner.archives_dir(board_id)?;
                let path = archives_dir.join(format!("{archive}.json"));
                let meta = match fs::symlink_metadata(&path) {
                    Ok(m) => m,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {
                        return Err(io::Error::new(
                            io::ErrorKind::NotFound,
                            format!("archive '{archive}' not found"),
                        ));
                    }
                    Err(e) => return Err(e),
                };
                if !meta.is_file() {
                    return Err(invalid_data(format!(
                        "archive '{archive}' is not a regular file"
                    )));
                }
                fs::remove_file(&path)?;
                if let Ok(d) = File::open(&archives_dir) {
                    let _ = d.sync_all();
                }
                archived_id = Some(archive);
                let mut slot = entry.state.lock().unwrap();
                slot.push_live_event(BoardStreamEvent::Refresh);
            }
            BoardControlAction::SetHandle {
                target_session_id,
                handle,
            } => {
                // This operation validates the epoch before the holder changes
                // the PTY. A failed holder request must never change the roster.
                let slot = entry.state.lock().unwrap();
                Self::reject_if_corrupt(board_id, &slot)?;
                slot.check_epoch(expect_epoch)?;
                target_session_id
                    .parse::<crate::SessionId>()
                    .map_err(|_| invalid_input("invalid session_id"))?;
                crate::handles::normalize_handle(&handle).map_err(invalid_input)?;
            }
        }

        let slot = entry.state.lock().unwrap();
        Ok(BoardControlResult {
            board_id: slot.data.id.clone(),
            lifecycle: slot.data.lifecycle,
            latest_seq: slot.data.latest_seq(),
            archived_id,
        })
    }

    /// Initializes a wait subscription: returns `(baseline_seq, baseline_epoch, watch::Receiver<u64>)`.
    pub(crate) fn subscribe_wait(
        &self,
        board_id: &str,
        req: &BoardWaitRequest,
    ) -> io::Result<(u64, u64, watch::Receiver<u64>)> {
        check_wait_recipient(&req.recipient)?;
        let entry = self.inner.get_or_create_entry(board_id)?;
        self.inner.ensure_loaded(&entry, board_id, false)?;
        let slot = entry.state.lock().unwrap();
        Self::reject_if_corrupt(board_id, &slot)?;
        let baseline = req.after.unwrap_or_else(|| slot.data.latest_seq());
        let rx = if req.recipient == WILDCARD_RECIPIENT {
            slot.wildcard_changed.subscribe()
        } else {
            slot.changed.subscribe()
        };
        Ok((baseline, req.epoch.unwrap_or(slot.data.epoch), rx))
    }

    /// Evaluates whether a blocked waiter can return immediately (bounded to avoid RESPONSE_LIMIT overflow).
    pub(crate) fn poll_wait(
        &self,
        board_id: &str,
        req: &BoardWaitRequest,
        session_id: Option<crate::SessionId>,
        baseline: u64,
        baseline_epoch: u64,
    ) -> io::Result<Option<BoardWaitResult>> {
        let entry = self.inner.get_or_create_entry(board_id)?;
        self.inner.ensure_loaded(&entry, board_id, false)?;
        let live_name = session_id.and_then(|id| {
            self.inner
                .waiters
                .lock()
                .unwrap()
                .get(&(board_id.to_owned(), WaitTarget::Session(id)))
                .and_then(|sub| sub.redirected.clone())
        });
        let identity = Reader {
            name: live_name.as_deref().unwrap_or(&req.recipient),
            session: session_id,
        };
        let (result, pending_flush, summary_dirty) = {
            let mut slot = entry.state.lock().unwrap();
            Self::reject_if_corrupt(board_id, &slot)?;
            let latest_seq = slot.data.latest_seq();
            let unread_mode = wait_uses_unread_mode(req);
            let bypass_reset = unread_mode && req.epoch.is_none();
            if !bypass_reset && let Some(reset) = slot.data.reset_for_wait(baseline, baseline_epoch)
            {
                return Ok(Some(reset));
            }
            let effective_baseline = if bypass_reset && slot.data.epoch != baseline_epoch {
                0
            } else {
                baseline
            };

            let mut matched_indices: Vec<usize> = Vec::new();
            let mut batch_bytes = 0usize;
            let mut has_more = false;
            let mut delivered_latest_seq = latest_seq;
            for (idx, msg) in slot.data.messages.iter().enumerate() {
                if unread_mode {
                    if !message_matches_waiter(msg, identity)
                        || msg.read_by_member(identity)
                        || (msg.read_by.len() >= MAX_READERS_PER_MESSAGE
                            && msg.seq <= effective_baseline)
                    {
                        continue;
                    }
                } else if msg.seq <= baseline || !message_matches_waiter(msg, identity) {
                    continue;
                }
                let msg_bytes = msg.body.len().saturating_add(msg.summary.len());
                if let Some(&last_idx) = matched_indices.last()
                    && (matched_indices.len() >= MAX_WAIT_BATCH_MESSAGES
                        || batch_bytes.saturating_add(msg_bytes) > MAX_WAIT_BATCH_BYTES)
                {
                    has_more = true;
                    delivered_latest_seq = slot.data.messages[last_idx].seq;
                    break;
                }
                batch_bytes = batch_bytes.saturating_add(msg_bytes);
                matched_indices.push(idx);
            }

            let task_changed = slot.data.task_seq > effective_baseline
                && slot.data.task_seq <= delivered_latest_seq;
            let reason = match slot.data.lifecycle {
                BoardLifecycle::Done => Some(BoardWaitReason::LifecycleChanged),
                BoardLifecycle::Paused => None,
                BoardLifecycle::Active => {
                    if !matched_indices.is_empty() || (req.include_task && task_changed) {
                        Some(BoardWaitReason::Messages)
                    } else {
                        None
                    }
                }
            };
            let Some(reason) = reason else {
                return Ok(None);
            };
            let (pending_flush, summary_dirty) = if !matched_indices.is_empty() {
                Self::record_passive_receipts_in_memory(&mut slot, &matched_indices, identity)
            } else {
                (None, false)
            };
            let board = &slot.data;
            let messages = matched_indices
                .into_iter()
                .map(|idx| board.messages[idx].clone())
                .collect();
            let res = BoardWaitResult {
                board_id: board.id.clone(),
                epoch: board.epoch,
                reason,
                lifecycle: board.lifecycle,
                latest_seq: delivered_latest_seq,
                has_more,
                messages,
                task_changed,
            };
            (res, pending_flush, summary_dirty)
        };
        if summary_dirty {
            self.inner.notify_summary_changed();
        }
        if let Some(pending_len) = pending_flush {
            self.schedule_receipt_flush(board_id, pending_len);
        }
        Ok(Some(result))
    }

    pub(crate) fn timeout_wait(
        &self,
        board_id: &str,
        req: &BoardWaitRequest,
        baseline: u64,
        baseline_epoch: u64,
    ) -> io::Result<BoardWaitResult> {
        let entry = self.inner.get_or_create_entry(board_id)?;
        self.inner.ensure_loaded(&entry, board_id, false)?;
        let slot = entry.state.lock().unwrap();
        Self::reject_if_corrupt(board_id, &slot)?;
        let board = &slot.data;
        let unread_mode = wait_uses_unread_mode(req);
        let bypass_reset = unread_mode && req.epoch.is_none();
        if !bypass_reset && let Some(reset) = board.reset_for_wait(baseline, baseline_epoch) {
            return Ok(reset);
        }
        let latest_seq = if bypass_reset && board.epoch != baseline_epoch {
            board.latest_seq()
        } else {
            baseline
        };
        Ok(BoardWaitResult {
            board_id: board.id.clone(),
            epoch: board.epoch,
            reason: if board.lifecycle == BoardLifecycle::Done {
                BoardWaitReason::LifecycleChanged
            } else {
                BoardWaitReason::Timeout
            },
            lifecycle: board.lifecycle,
            // Never advance the caller's cursor past undelivered messages on timeout.
            latest_seq,
            has_more: false,
            messages: Vec::new(),
            task_changed: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_store() -> (tempfile::TempDir, BoardStore) {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("daemon.sock");
        let store = BoardStore::open(&sock);
        (dir, store)
    }

    #[test]
    fn receipts_are_targeted_idempotent_and_silent_across_rounds() {
        let (dir, store) = temp_store();
        let board = "ws-notes";
        let post = |from: &str, to: &str, reply_to: Option<u64>, refs: Vec<String>| {
            store.post(
                board,
                BoardPostRequest {
                    from: from.into(),
                    session_id: None,
                    to: vec![to.into()],
                    reply_to,
                    refs,
                    summary: "Direction".into(),
                    body: "Review these changes".into(),
                },
            )
        };
        let inbox = |name: &str, unread_only: bool, before: Option<u64>| {
            store
                .read(
                    board,
                    &BoardReadQuery {
                        inbox_for: Some(name.into()),
                        unread_only,
                        before,
                        limit: Some(2),
                        index_only: true,
                        ..Default::default()
                    },
                )
                .unwrap()
        };
        post("otter", "jade", None, vec![]).unwrap();
        post("otter", "all", None, vec!["src/ui/board.rs:42".into()]).unwrap();
        post("otter", "fern", None, vec!["#2".into()]).unwrap();
        post("jade", "all", None, vec![]).unwrap();
        assert!(post("jade", "all", None, vec!["#42".into()]).is_err());
        post("otter", "JADE", None, vec![]).unwrap();
        let view = inbox("jade", false, None);
        assert!(view.has_more);
        assert_eq!(view.total_messages, 3);
        assert_eq!(
            view.messages.iter().map(|m| m.seq).collect::<Vec<_>>(),
            [2, 5]
        );
        assert_eq!(inbox("jade", false, Some(2)).messages[0].seq, 1);
        let req = BoardWaitRequest {
            recipient: "jade".into(),
            epoch: None,
            after: Some(view.latest_seq),
            timeout_secs: 1,
            include_task: true,
        };
        let (base, epoch, waiter) = store.subscribe_wait(board, &req).unwrap();
        let mut live = store.subscribe_live(board).unwrap();
        let other = store.subscribe_live("other").unwrap();
        let file = store.board_file(board).unwrap();
        let wal = store.wal_file(board).unwrap();
        let disk_state = || (fs::read(&file).unwrap(), fs::read(&wal).ok());
        let original = disk_state();
        for reserved in ["all", "System", "ALL", "*"] {
            assert!(store.acknowledge(board, reserved, epoch, &[2]).is_err());
            assert!(post(reserved, "otter", Some(2), vec![]).is_err());
        }
        assert!(store.acknowledge(board, "jade", epoch, &[1, 999]).is_err());
        assert_eq!(disk_state(), original);
        assert_eq!(
            store
                .acknowledge(board, "jade", epoch, &[2, 2, 3, 4, 5])
                .unwrap(),
            [2, 5]
        );
        assert!(
            !waiter.has_changed().unwrap(),
            "receipts cannot even wake the underlying waiter"
        );
        assert!(!other.has_changed().unwrap());
        assert!(live.has_changed().unwrap());
        live.borrow_and_update();
        assert!(
            store
                .poll_wait(board, &req, None, base, epoch)
                .unwrap()
                .is_none()
        );
        let after_ack = disk_state();
        assert_ne!(after_ack, original);
        assert!(
            store
                .acknowledge(board, "JADE", epoch, &[5, 2])
                .unwrap()
                .is_empty()
        );
        assert!(!live.has_changed().unwrap());
        assert_eq!(disk_state(), after_ack);
        let only = inbox("jade", true, None);
        assert_eq!(only.messages.len(), 1);
        assert_eq!(
            only.messages[0].seq, 1,
            "out-of-order reads must not discard older messages"
        );
        assert_eq!(only.latest_seq, view.latest_seq);
        let reloaded = BoardStore::open(&dir.path().join("daemon.sock"));
        let snap = reloaded
            .show(
                board,
                Some(MAX_WAIT_BATCH_MESSAGES + 10),
                false,
                false,
                None,
            )
            .unwrap();
        assert_eq!(snap.messages[1].read_by, ["jade"]);
        assert!(snap.messages[2].read_by.is_empty() && snap.messages[3].read_by.is_empty());
        assert_eq!(snap.human_unread, Some(0));
        assert!(inbox("human", false, None).messages.is_empty());
        assert!(
            store
                .acknowledge(board, "human", epoch, &[2, 4])
                .unwrap()
                .is_empty()
        );
        assert!(!waiter.has_changed().unwrap());

        post("jade", "otter", Some(1), vec![]).unwrap();
        assert!(inbox("jade", true, None).messages.is_empty());
        let snap = store.show(board, None, false, false, None).unwrap();
        assert_eq!(snap.latest_seq, view.latest_seq + 1);
        assert_eq!(snap.messages[0].read_by, ["jade"]);
        assert!(!snap.messages[0].unread_for("jade"));
        assert!(snap.messages[1].unread_for("fern"));
        assert!(waiter.has_changed().unwrap());
        store
            .control(
                board,
                BoardControlOp {
                    action: BoardControlAction::Clear { keep_locked: false },
                    actor: "human".into(),
                    session_id: None,
                    reason: None,
                },
            )
            .unwrap();
        post("otter", "jade", None, vec![]).unwrap();
        assert!(store.acknowledge(board, "jade", epoch, &[1]).is_err());
        assert_eq!(inbox("jade", true, None).messages.len(), 1);
    }

    #[test]
    fn agent_delivery_passively_records_read_receipts_while_index_and_human_stay_unread() {
        let (dir, store) = temp_store();
        let board = "ws-passive";
        let post = |from: &str, to: &[&str]| {
            store
                .post(
                    board,
                    BoardPostRequest {
                        from: from.into(),
                        session_id: None,
                        to: to.iter().map(|s| (*s).to_owned()).collect(),
                        reply_to: None,
                        refs: Vec::new(),
                        summary: format!("{from} -> {}", to.join(",")),
                        body: "payload".into(),
                    },
                )
                .unwrap()
                .message
                .seq
        };

        // 1. poll_wait marks ONLY the delivered batch read (never subsequent paginated batches),
        //    emits BoardChange::Receipts on live, never wakes slot.changed, and persists on disk.
        for _ in 0..(MAX_WAIT_BATCH_MESSAGES + 2) {
            post("otter", &["jade"]);
        }
        let mut live = store.subscribe_live(board).unwrap();
        let req_jade = BoardWaitRequest {
            recipient: "jade".into(),
            epoch: None,
            after: Some(0),
            timeout_secs: 1,
            include_task: false,
        };
        let (base, epoch, waiter) = store.subscribe_wait(board, &req_jade).unwrap();
        let wildcard = BoardWaitRequest {
            recipient: WILDCARD_RECIPIENT.into(),
            epoch: None,
            after: Some(0),
            timeout_secs: 1,
            include_task: false,
        };
        // Wildcard observer never records read receipts.
        let wc_res = store
            .poll_wait(board, &wildcard, None, 0, epoch)
            .unwrap()
            .unwrap();
        assert!(wc_res.messages.iter().all(|m| m.read_by.is_empty()));
        assert!(!live.has_changed().unwrap());

        let page1 = store
            .poll_wait(board, &req_jade, None, base, epoch)
            .unwrap()
            .unwrap();
        assert_eq!(page1.messages.len(), MAX_WAIT_BATCH_MESSAGES);
        assert!(page1.has_more);
        assert!(page1.messages.iter().all(|m| m.read_by == ["jade"]));
        assert!(!waiter.has_changed().unwrap());
        assert!(live.has_changed().unwrap());
        assert!(matches!(
            live.borrow_and_update().1,
            BoardChange::Receipts(ref items) if items.len() == MAX_WAIT_BATCH_MESSAGES
        ));

        drop(store);
        let reloaded = BoardStore::open(&dir.path().join("daemon.sock"));
        let snap = reloaded
            .show(
                board,
                Some(MAX_WAIT_BATCH_MESSAGES + 10),
                false,
                false,
                None,
            )
            .unwrap();
        assert!(
            snap.messages[..MAX_WAIT_BATCH_MESSAGES]
                .iter()
                .all(|m| m.read_by == ["jade"])
        );
        assert!(
            snap.messages[MAX_WAIT_BATCH_MESSAGES..]
                .iter()
                .all(|m| m.read_by.is_empty())
        );

        // Fetching the remaining batch marks those remaining posts read.
        let page2 = reloaded
            .poll_wait(board, &req_jade, None, page1.latest_seq, epoch)
            .unwrap()
            .unwrap();
        assert_eq!(page2.messages.len(), 2);
        assert!(!page2.has_more);
        assert!(page2.messages.iter().all(|m| m.read_by == ["jade"]));

        // 2. inbox_for: --index stays unread; full inbox marks only returned page read for agent
        //    and leaves human unread.
        let board2 = "ws-passive-inbox";
        let post2 = |from: &str, to: &[&str]| {
            reloaded
                .post(
                    board2,
                    BoardPostRequest {
                        from: from.into(),
                        session_id: None,
                        to: to.iter().map(|s| (*s).to_owned()).collect(),
                        reply_to: None,
                        refs: Vec::new(),
                        summary: "note".into(),
                        body: "details".into(),
                    },
                )
                .unwrap()
                .message
                .seq
        };
        let a = post2("otter", &["jade"]);
        let b = post2("otter", &["jade"]);
        let h = post2("otter", &["human"]);
        assert_eq!(
            reloaded
                .read(
                    board2,
                    &BoardReadQuery {
                        inbox_for: Some("jade".into()),
                        unread_only: true,
                        index_only: true,
                        ..Default::default()
                    },
                )
                .unwrap()
                .total_messages,
            2
        );
        assert!(
            reloaded
                .show(board2, None, false, false, None)
                .unwrap()
                .messages[0]
                .read_by
                .is_empty()
        );
        let page = reloaded
            .read(
                board2,
                &BoardReadQuery {
                    inbox_for: Some("jade".into()),
                    unread_only: true,
                    limit: Some(1),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(page.messages.iter().map(|m| m.seq).collect::<Vec<_>>(), [b]);
        assert_eq!(page.messages[0].read_by, ["jade"]);
        // Unreturned older page `a` stays unread.
        let rem = reloaded
            .read(
                board2,
                &BoardReadQuery {
                    inbox_for: Some("jade".into()),
                    unread_only: true,
                    index_only: true,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(rem.messages.iter().map(|m| m.seq).collect::<Vec<_>>(), [a]);
        // Human full inbox read stays unread.
        let human_inbox = reloaded
            .read(
                board2,
                &BoardReadQuery {
                    inbox_for: Some("human".into()),
                    unread_only: true,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(
            human_inbox
                .messages
                .iter()
                .map(|m| m.seq)
                .collect::<Vec<_>>(),
            [h]
        );
        assert!(human_inbox.messages[0].read_by.is_empty());
        assert_eq!(
            reloaded
                .show(board2, None, false, false, None)
                .unwrap()
                .human_unread,
            Some(1)
        );
        // Full read of `a` clears jade's inbox completely.
        let page_a = reloaded
            .read(
                board2,
                &BoardReadQuery {
                    inbox_for: Some("jade".into()),
                    unread_only: true,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(
            page_a.messages.iter().map(|m| m.seq).collect::<Vec<_>>(),
            [a]
        );
        assert_eq!(page_a.messages[0].read_by, ["jade"]);
        assert!(
            reloaded
                .read(
                    board2,
                    &BoardReadQuery {
                        inbox_for: Some("jade".into()),
                        unread_only: true,
                        ..Default::default()
                    },
                )
                .unwrap()
                .messages
                .is_empty()
        );

        // 3. General read_for marks addressed posts read, ignores bystander posts, --index, and --archive.
        let board3 = "ws-passive-read";
        let other_seq = reloaded
            .post(
                board3,
                BoardPostRequest {
                    from: "otter".into(),
                    session_id: None,
                    to: vec!["fern".into()],
                    reply_to: None,
                    refs: Vec::new(),
                    summary: "for fern".into(),
                    body: "hello fern".into(),
                },
            )
            .unwrap()
            .message
            .seq;
        let mine_seq = reloaded
            .post(
                board3,
                BoardPostRequest {
                    from: "otter".into(),
                    session_id: None,
                    to: vec!["jade".into()],
                    reply_to: None,
                    refs: Vec::new(),
                    summary: "for jade".into(),
                    body: "hello jade".into(),
                },
            )
            .unwrap()
            .message
            .seq;
        let _ = reloaded
            .read_for(
                board3,
                &BoardReadQuery {
                    seq: Some(other_seq),
                    ..Default::default()
                },
                Some(("jade", None)),
            )
            .unwrap();
        let _ = reloaded
            .read_for(
                board3,
                &BoardReadQuery {
                    seq: Some(mine_seq),
                    index_only: true,
                    ..Default::default()
                },
                Some(("jade", None)),
            )
            .unwrap();
        let snap3 = reloaded.show(board3, None, false, false, None).unwrap();
        assert!(snap3.messages[0].read_by.is_empty());
        assert!(snap3.messages[1].read_by.is_empty());
        let read_mine = reloaded
            .read_for(
                board3,
                &BoardReadQuery {
                    seq: Some(mine_seq),
                    ..Default::default()
                },
                Some(("jade", None)),
            )
            .unwrap();
        assert_eq!(read_mine.messages[0].read_by, ["jade"]);
        assert!(
            reloaded
                .show(board3, None, false, false, None)
                .unwrap()
                .messages[0]
                .read_by
                .is_empty()
        );

        // Archive read does not mutate or record receipts.
        let arch_seq = reloaded
            .post(
                board3,
                BoardPostRequest {
                    from: "otter".into(),
                    session_id: None,
                    to: vec!["jade".into()],
                    reply_to: None,
                    refs: Vec::new(),
                    summary: "archived".into(),
                    body: "body".into(),
                },
            )
            .unwrap()
            .message
            .seq;
        let arch_id = reloaded
            .control(
                board3,
                BoardControlOp {
                    action: BoardControlAction::Archive {
                        label: Some("r1".into()),
                        keep_locked: false,
                    },
                    actor: "human".into(),
                    session_id: None,
                    reason: None,
                },
            )
            .unwrap()
            .archived_id
            .unwrap();
        let arch_read = reloaded
            .read_for(
                board3,
                &BoardReadQuery {
                    seq: Some(arch_seq),
                    archive: Some(arch_id),
                    ..Default::default()
                },
                Some(("jade", None)),
            )
            .unwrap();
        assert!(arch_read.messages[0].read_by.is_empty());

        // 4. Renamed session-bound agent records receipt under original addressed handle,
        //    and hitting MAX_READERS_PER_MESSAGE does not fail passive delivery.
        let sid = crate::SessionId::new_v4();
        let sessions = [crate::SessionInfo {
            id: sid,
            pid: 1000,
            shell: std::path::PathBuf::from("/bin/sh"),
            args: Vec::new(),
            initial_cwd: std::path::PathBuf::from("/tmp"),
            size: crate::Size { rows: 24, cols: 80 },
            status: crate::Status::Running,
            revision: 1,
            cwd: None,
            capabilities: crate::SessionCapabilities::CURRENT,
            network: None,
            handle: Some("jade".into()),
            handle_manual: false,
            agent_active: true,
            workspace_id: Some("ws-passive-rename".into()),
        }];
        let renamed_seq = reloaded
            .post_at(
                "ws-passive-rename",
                None,
                BoardPostRequest {
                    from: "otter".into(),
                    session_id: None,
                    to: vec!["jade".into()],
                    reply_to: None,
                    refs: Vec::new(),
                    summary: "bound".into(),
                    body: "for original handle".into(),
                },
                &sessions,
            )
            .unwrap()
            .message
            .seq;
        let got_renamed = reloaded
            .read_for(
                "ws-passive-rename",
                &BoardReadQuery {
                    seq: Some(renamed_seq),
                    ..Default::default()
                },
                Some(("nebula", Some(sid))),
            )
            .unwrap();
        assert_eq!(got_renamed.messages[0].read_by, ["jade"]);

        let full_seq = reloaded
            .post(
                "ws-passive-cap",
                BoardPostRequest {
                    from: "otter".into(),
                    session_id: None,
                    to: vec!["all".into()],
                    reply_to: None,
                    refs: Vec::new(),
                    summary: "cap".into(),
                    body: "full receipt list".into(),
                },
            )
            .unwrap()
            .message
            .seq;
        for i in 0..MAX_READERS_PER_MESSAGE {
            reloaded
                .acknowledge("ws-passive-cap", &format!("reader-{i}"), 0, &[full_seq])
                .unwrap();
        }
        let delivered = reloaded
            .read_for(
                "ws-passive-cap",
                &BoardReadQuery {
                    seq: Some(full_seq),
                    ..Default::default()
                },
                Some(("late-agent", None)),
            )
            .unwrap();
        assert_eq!(delivered.messages.len(), 1);
        assert_eq!(delivered.messages[0].read_by.len(), MAX_READERS_PER_MESSAGE);
    }

    #[test]
    fn broadcast_all_targets_agents_only_and_requires_explicit_human_mention() {
        let (dir, store) = temp_store();
        let board = "ws-human-signal";
        let post = |from: &str, to: &[&str]| {
            store
                .post(
                    board,
                    BoardPostRequest {
                        from: from.into(),
                        session_id: None,
                        to: to.iter().map(|s| (*s).to_owned()).collect(),
                        reply_to: None,
                        refs: Vec::new(),
                        summary: format!("{from} -> {}", to.join(",")),
                        body: "details".into(),
                    },
                )
                .unwrap()
                .message
                .seq
        };
        let inbox = |name: &str, unread_only: bool| {
            store
                .read(
                    board,
                    &BoardReadQuery {
                        inbox_for: Some(name.into()),
                        unread_only,
                        ..Default::default()
                    },
                )
                .unwrap()
        };
        let wait_for = |name: &str, after: u64| {
            store
                .poll_wait(
                    board,
                    &BoardWaitRequest {
                        recipient: name.into(),
                        epoch: None,
                        after: Some(after),
                        timeout_secs: 1,
                        include_task: false,
                    },
                    None,
                    after,
                    0,
                )
                .unwrap()
        };
        let search_to = |to: &str| {
            store
                .search(
                    board,
                    &BoardSearchQuery {
                        to: Some(to.into()),
                        ..Default::default()
                    },
                )
                .unwrap()
                .message_hits
                .into_iter()
                .map(|h| h.seq)
                .collect::<Vec<_>>()
        };

        // 1. `@all` wakes agents only and never reaches `human`.
        let s1 = post("otter", &["all"]);
        assert_eq!(s1, 1);
        let snap = store.show(board, None, false, false, None).unwrap();
        assert_eq!(snap.human_unread, Some(0));
        assert!(!snap.messages[0].in_inbox("human"));
        assert!(!snap.messages[0].unread_for("human"));
        assert!(snap.messages[0].in_inbox("jade"));
        assert!(snap.messages[0].unread_for("jade"));
        assert!(inbox("human", false).messages.is_empty());
        assert_eq!(inbox("jade", true).messages.len(), 1);
        assert!(wait_for("human", 0).is_none());
        assert_eq!(wait_for("jade", 0).unwrap().messages[0].seq, 1);
        assert!(
            store
                .acknowledge(board, "human", 0, &[1])
                .unwrap()
                .is_empty()
        );
        assert_eq!(search_to("human"), Vec::<u64>::new());
        assert_eq!(search_to("jade"), vec![1]);
        assert_eq!(search_to("all"), vec![1]);

        // 2. Explicit `@human` reaches `human` only, not unrelated agents.
        let s2 = post("otter", &["human"]);
        assert_eq!(s2, 2);
        assert_eq!(
            store
                .show(board, None, false, false, None)
                .unwrap()
                .human_unread,
            Some(1)
        );
        assert_eq!(
            inbox("human", true)
                .messages
                .iter()
                .map(|m| m.seq)
                .collect::<Vec<_>>(),
            vec![2]
        );
        assert_eq!(wait_for("human", 0).unwrap().messages[0].seq, 2);
        assert!(wait_for("jade", 1).is_none());

        // 3. `@all,@human` reaches both agents and `human`.
        let s3 = post("otter", &["all", "human"]);
        assert_eq!(s3, 3);
        let snap = store.show(board, None, false, false, None).unwrap();
        assert_eq!(snap.human_unread, Some(2));
        assert!(snap.messages[2].in_inbox("human"));
        assert!(snap.messages[2].in_inbox("jade"));
        assert_eq!(wait_for("human", 2).unwrap().messages[0].seq, 3);
        assert_eq!(wait_for("jade", 2).unwrap().messages[0].seq, 3);
        assert_eq!(search_to("human"), vec![2, 3]);
        assert_eq!(search_to("jade"), vec![1, 3]);

        // Human ack only records receipts on posts explicitly mentioning `human`.
        assert_eq!(
            store.acknowledge(board, "human", 0, &[1, 2, 3]).unwrap(),
            vec![2, 3]
        );
        assert_eq!(
            store
                .show(board, None, false, false, None)
                .unwrap()
                .human_unread,
            Some(0)
        );

        // 4. Human posting `@all` notifies agents and does not notify human.
        let s4 = post("human", &["all"]);
        assert_eq!(s4, 4);
        assert_eq!(
            store
                .show(board, None, false, false, None)
                .unwrap()
                .human_unread,
            Some(0)
        );
        assert!(wait_for("human", 3).is_none());
        assert_eq!(wait_for("jade", 3).unwrap().messages[0].seq, 4);

        // 5. Legacy persisted schema-v2 boards with `human` in `read_by` on an `@all` post
        //    must still load cleanly without entering `corrupt_blocked`.
        let path = store.board_file(board).unwrap();
        store.compact_board(board).unwrap();
        drop(store);
        let mut persisted: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        persisted["messages"][0]["read_by"] = serde_json::json!(["human"]);
        fs::write(&path, serde_json::to_vec_pretty(&persisted).unwrap()).unwrap();
        let reopened = BoardStore::open(&dir.path().join("daemon.sock"));
        let snap = reopened.show(board, None, false, false, None).unwrap();
        assert_eq!(snap.human_unread, Some(0));
        assert_eq!(snap.messages[0].read_by, ["human"]);
        assert!(
            reopened
                .acknowledge(board, "human", 0, &[1])
                .unwrap()
                .is_empty()
        );

        // Self-receipt by human on a human-authored `@all` post remains invalid data.
        persisted["messages"][3]["read_by"] = serde_json::json!(["human"]);
        fs::write(&path, serde_json::to_vec_pretty(&persisted).unwrap()).unwrap();
        let damaged = BoardStore::open(&dir.path().join("daemon.sock"));
        assert_eq!(
            damaged
                .show(board, None, false, false, None)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn quiet_public_posts_are_persisted_without_notifying_or_waking_members() {
        let (dir, store) = temp_store();
        let board = "ws-quiet-post";
        let wildcard_req = BoardWaitRequest {
            recipient: WILDCARD_RECIPIENT.to_owned(),
            epoch: None,
            after: Some(0),
            timeout_secs: 1,
            include_task: false,
        };
        let agent_req = BoardWaitRequest {
            recipient: "jade".to_owned(),
            epoch: None,
            after: Some(0),
            timeout_secs: 1,
            include_task: false,
        };
        let (w_base, w_epoch, wildcard_waiter) =
            store.subscribe_wait(board, &wildcard_req).unwrap();
        let (a_base, a_epoch, agent_waiter) = store.subscribe_wait(board, &agent_req).unwrap();
        let posted = store
            .post(
                board,
                BoardPostRequest {
                    from: "human".into(),
                    session_id: None,
                    to: Vec::new(),
                    reply_to: None,
                    refs: Vec::new(),
                    summary: "Public note".into(),
                    body: "This remains visible without a mention.".into(),
                },
            )
            .unwrap();
        assert_eq!(posted.message.seq, 1);
        assert!(posted.message.to.is_empty());
        // Quiet posts must NOT spuriously wake named agent waiters.
        assert!(!agent_waiter.has_changed().unwrap());
        assert!(
            store
                .poll_wait(board, &agent_req, None, a_base, a_epoch)
                .unwrap()
                .is_none()
        );
        // Quiet posts MUST wake wildcard ("*" / `tail -f`) observers.
        assert!(wildcard_waiter.has_changed().unwrap());
        let delivered = store
            .poll_wait(board, &wildcard_req, None, w_base, w_epoch)
            .unwrap()
            .expect("wildcard waiter must receive quiet post");
        assert_eq!(delivered.reason, BoardWaitReason::Messages);
        assert_eq!(delivered.messages.len(), 1);
        assert_eq!(delivered.messages[0].seq, posted.message.seq);
        for recipient in ["human", "jade"] {
            let inbox = store
                .read(
                    board,
                    &BoardReadQuery {
                        inbox_for: Some(recipient.to_owned()),
                        ..Default::default()
                    },
                )
                .unwrap();
            assert!(
                inbox.messages.is_empty(),
                "unexpected notification for {recipient}"
            );
        }
        assert!(
            store
                .acknowledge(board, "jade", w_epoch, &[posted.message.seq])
                .unwrap()
                .is_empty()
        );
        drop(store);
        let store = BoardStore::open(&dir.path().join("daemon.sock"));
        let snapshot = store.show(board, None, false, true, None).unwrap();
        assert_eq!(
            snapshot.messages[0].body.as_deref(),
            Some("This remains visible without a mention.")
        );
        assert_eq!(snapshot.human_unread, Some(0));
    }

    #[test]
    fn post_refs_match_whole_numbers_while_file_refs_allow_substrings() {
        let (_dir, store) = temp_store();
        for seq in 1..=22 {
            let refs = match seq {
                21 => vec!["#2".into(), "src/ui/board.rs:34".into()],
                22 => vec!["#20".into()],
                _ => Vec::new(),
            };
            store
                .post(
                    "refs",
                    BoardPostRequest {
                        from: "otter".into(),
                        session_id: None,
                        to: vec!["all".into()],
                        reply_to: None,
                        refs,
                        summary: format!("note {seq}"),
                        body: String::new(),
                    },
                )
                .unwrap();
        }
        for needle in ["#2", "ui/BOARD.rs"] {
            let hits = store
                .search(
                    "refs",
                    &BoardSearchQuery {
                        ref_filter: Some(needle.to_owned()),
                        ..Default::default()
                    },
                )
                .unwrap();
            assert_eq!(hits.total_hits, 1);
            assert_eq!(hits.message_hits[0].seq, 21);
        }
    }

    fn task_edit(body: &str) -> BoardTaskOp {
        BoardTaskOp {
            to: Vec::new(),
            remove: false,
            body: Some(body.to_owned()),
            actor: "human".into(),
            session_id: None,
            expect_rev: None,
            lock: None,
            force: false,
        }
    }

    #[test]
    fn task_cas_locks_limits_and_dispatch_are_atomic() {
        let (_dir, store) = temp_store();
        let board = "assign";
        let first = store
            .task(
                board,
                BoardTaskOp {
                    expect_rev: Some(0),
                    lock: Some(true),
                    ..task_edit("Ship parser")
                },
            )
            .unwrap();
        let task = first.task.unwrap();
        assert_eq!(task.rev, 1);
        assert!(task.locked);
        assert!(first.posted_seq.is_none());
        let file = store.board_file(board).unwrap();
        let wal = store.wal_file(board).unwrap();
        let disk_state = || (fs::read(&file).unwrap(), fs::read(&wal).ok());
        let bytes = disk_state();
        let edit = BoardTaskOp {
            actor: "worker01".into(),
            expect_rev: Some(1),
            to: vec!["worker02".into()],
            ..task_edit("Amend parser")
        };
        assert_eq!(
            store.task(board, edit.clone()).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        let unlocked = BoardTaskOp {
            lock: Some(false),
            ..edit
        };
        for denied in [
            BoardTaskOp {
                expect_rev: Some(0),
                ..unlocked.clone()
            },
            BoardTaskOp {
                to: vec!["valid".into(), "../invalid".into()],
                ..unlocked.clone()
            },
            BoardTaskOp {
                to: vec!["valid".into(); MAX_TO_RECIPIENTS + 1],
                ..unlocked.clone()
            },
            BoardTaskOp {
                body: Some("x".repeat(MAX_BODY_BYTES + 1)),
                ..unlocked.clone()
            },
            BoardTaskOp {
                body: Some(" \n".into()),
                ..unlocked.clone()
            },
            BoardTaskOp {
                remove: true,
                body: None,
                lock: None,
                ..unlocked.clone()
            },
        ] {
            assert!(store.task(board, denied).is_err());
            assert_eq!(disk_state(), bytes);
        }
        assert!(
            store
                .task_at(board, Some(1), unlocked.clone(), &[])
                .is_err()
        );
        assert_eq!(disk_state(), bytes);
        let dispatch = store.task(board, unlocked.clone()).unwrap();
        let edited = dispatch.task.unwrap();
        assert!(!edited.locked);
        assert_eq!(edited.rev, 2);
        assert_eq!(dispatch.board_rev, 2);
        assert_eq!(dispatch.posted_seq, Some(2));
        let sent = store
            .task(
                board,
                BoardTaskOp {
                    expect_rev: Some(edited.rev),
                    ..unlocked
                },
            )
            .unwrap();
        assert_eq!(sent.task.as_ref(), Some(&edited));
        assert_eq!(sent.posted_seq, Some(3));
        let mut snap = read_board_file(&file, board).unwrap();
        replay_wal_file(&wal, board, &mut snap).unwrap();
        assert_eq!(snap.messages.len(), 2);
        for post in &snap.messages {
            assert_eq!(post.from, "worker01");
            assert_eq!(post.to, ["worker02"]);
            assert_eq!(post.refs, ["task:r2"]);
        }
        let remove = BoardTaskOp {
            body: None,
            remove: true,
            expect_rev: Some(edited.rev),
            ..task_edit("")
        };
        assert!(store.task(board, remove.clone()).unwrap().removed);
        let recreated = store
            .task(board, task_edit("Ship parser"))
            .unwrap()
            .task
            .unwrap();
        assert!(recreated.rev > edited.rev);
        assert!(
            store.task(board, remove).is_err(),
            "stale remove must not delete a new task"
        );
    }

    #[test]
    fn dispatch_keeps_the_assigned_text_while_current_task_changes() {
        let (_dir, store) = temp_store();
        let body = format!("# {}\n\nCheck the first workspace only.", "核实".repeat(64));
        let first = store
            .task(
                "work",
                BoardTaskOp {
                    to: vec!["agent01".into()],
                    ..task_edit(&body)
                },
            )
            .unwrap();
        assert_eq!(first.unknown_recipients, ["agent01"]);
        store
            .task(
                "work",
                BoardTaskOp {
                    to: vec!["agent02".into()],
                    ..task_edit("Check the second workspace")
                },
            )
            .unwrap();
        let wait = BoardWaitRequest {
            recipient: "agent01".into(),
            epoch: None,
            after: Some(0),
            timeout_secs: 1,
            include_task: false,
        };
        let event = store.poll_wait("work", &wait, None, 0, 0).unwrap().unwrap();
        assert_eq!(event.messages.len(), 1);
        assert_eq!(event.messages[0].body, body);
        assert!(event.messages[0].summary.len() <= MAX_SUMMARY_BYTES);
        assert_eq!(event.messages[0].refs, ["task:r1"]);
        let current = store
            .read(
                "work",
                &BoardReadQuery {
                    task: true,
                    ..Default::default()
                },
            )
            .unwrap()
            .task
            .unwrap();
        assert_eq!(current.body, "Check the second workspace");
        assert!(current.rev > first.task.unwrap().rev);
    }

    #[test]
    fn task_wait_advances_once_across_silent_edits_dispatch_and_removal() {
        let (dir, store) = temp_store();
        let board = "standby";
        let req = BoardWaitRequest {
            recipient: "worker01".into(),
            epoch: None,
            after: Some(0),
            timeout_secs: 1,
            include_task: true,
        };
        let (base, epoch, watcher) = store.subscribe_wait(board, &req).unwrap();
        let direct = BoardWaitRequest {
            include_task: false,
            ..req.clone()
        };
        store.task(board, task_edit("Check files")).unwrap();
        assert!(watcher.has_changed().unwrap());
        assert!(
            store
                .poll_wait(board, &direct, None, base, epoch)
                .unwrap()
                .is_none()
        );
        let event = store
            .poll_wait(board, &req, None, base, epoch)
            .unwrap()
            .unwrap();
        assert!(event.task_changed && event.messages.is_empty());
        assert!(event.latest_seq > base);
        assert!(
            store
                .poll_wait(board, &req, None, event.latest_seq, epoch)
                .unwrap()
                .is_none()
        );
        drop(store);
        let store = BoardStore::open(&dir.path().join("daemon.sock"));
        let edit = BoardTaskOp {
            to: vec!["worker01".into()],
            ..task_edit("Check more files")
        };
        let dispatched = store.task(board, edit).unwrap();
        let targeted = store
            .poll_wait(board, &direct, None, event.latest_seq, epoch)
            .unwrap()
            .unwrap();
        assert!(targeted.task_changed);
        assert_eq!(targeted.messages.len(), 1);
        assert_eq!(dispatched.posted_seq, Some(targeted.messages[0].seq));
        let peer = BoardWaitRequest {
            recipient: "worker02".into(),
            ..direct
        };
        assert!(
            store
                .poll_wait(board, &peer, None, event.latest_seq, epoch)
                .unwrap()
                .is_none()
        );
        let changed = BoardWaitRequest {
            include_task: true,
            ..peer
        };
        let peer_event = store
            .poll_wait(board, &changed, None, event.latest_seq, epoch)
            .unwrap()
            .unwrap();
        assert!(peer_event.messages.is_empty() && peer_event.task_changed);
        assert_eq!(targeted.latest_seq, peer_event.latest_seq);
        store
            .task(
                board,
                BoardTaskOp {
                    body: None,
                    remove: true,
                    ..task_edit("")
                },
            )
            .unwrap();
        let removed = store
            .poll_wait(board, &req, None, targeted.latest_seq, epoch)
            .unwrap()
            .unwrap();
        assert!(removed.messages.is_empty() && removed.task_changed);
        assert!(removed.latest_seq > targeted.latest_seq);
        assert!(
            store
                .poll_wait(board, &req, None, removed.latest_seq, epoch)
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .show(board, None, true, false, None)
                .unwrap()
                .task
                .is_none()
        );
    }

    #[test]
    fn post_crawl_chain_search_and_archive() {
        let (_dir, store) = temp_store();
        store
            .task(
                "ws-1",
                BoardTaskOp {
                    to: Vec::new(),
                    remove: false,
                    body: Some("Run cargo test before handoff".into()),
                    actor: "human".into(),
                    session_id: None,
                    expect_rev: None,
                    lock: None,
                    force: false,
                },
            )
            .unwrap();

        let p1 = store
            .post(
                "ws-1",
                BoardPostRequest {
                    from: "codex".into(),
                    session_id: Some("s1".into()),
                    to: vec!["claude".into()],
                    reply_to: None,
                    refs: vec!["src/auth.rs:42-88".into()],
                    summary: "Implemented token refresh".into(),
                    body: "Details about refresh_token concurrency".into(),
                },
            )
            .unwrap();
        let p2 = store
            .post(
                "ws-1",
                BoardPostRequest {
                    from: "claude".into(),
                    session_id: Some("s2".into()),
                    to: vec!["codex".into()],
                    reply_to: Some(p1.message.seq),
                    refs: vec!["src/auth.rs:70".into()],
                    summary: "Found lock race".into(),
                    body: "Lock is dropped before retry".into(),
                },
            )
            .unwrap();
        let _unrelated = store
            .post(
                "ws-1",
                BoardPostRequest {
                    from: "kimi".into(),
                    session_id: None,
                    to: vec!["all".into()],
                    reply_to: None,
                    refs: vec!["README.md".into()],
                    summary: "Docs typo".into(),
                    body: "Unrelated note".into(),
                },
            )
            .unwrap();
        let p3 = store
            .post(
                "ws-1",
                BoardPostRequest {
                    from: "codex".into(),
                    session_id: Some("s1".into()),
                    to: vec!["claude".into()],
                    reply_to: Some(p2.message.seq),
                    refs: vec!["src/auth.rs:70".into()],
                    summary: "Fixed lock race".into(),
                    body: "Kept lock across retry".into(),
                },
            )
            .unwrap();

        // Chain from middle or leaf pulls entire causal thread without unrelated posts.
        let chain = store
            .read(
                "ws-1",
                &BoardReadQuery {
                    chain: Some(p3.message.seq),
                    ..Default::default()
                },
            )
            .unwrap();
        let seqs: Vec<u64> = chain.messages.iter().map(|m| m.seq).collect();
        assert_eq!(seqs, vec![p1.message.seq, p2.message.seq, p3.message.seq]);

        // Search filters by text + ref + author cleanly.
        let hits = store
            .search(
                "ws-1",
                &BoardSearchQuery {
                    text: Some("lock".into()),
                    ref_filter: Some("src/auth.rs".into()),
                    from: Some("claude".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(hits.total_hits, 1);
        assert_eq!(hits.message_hits[0].seq, p2.message.seq);

        let task_hits = store
            .search(
                "ws-1",
                &BoardSearchQuery {
                    text: Some("cargo test".into()),
                    scope: BoardSearchScope::Task,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(task_hits.total_hits, 1);
        assert_eq!(task_hits.task_hit.unwrap().updated_by, "human");
        assert!(task_hits.message_hits.is_empty());

        // Pagination (--before / --after / --index) omits bodies when index_only.
        let page = store
            .read(
                "ws-1",
                &BoardReadQuery {
                    before: Some(p3.message.seq),
                    limit: Some(2),
                    index_only: true,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(page.messages.len(), 2);
        assert!(page.has_more);
        assert!(page.messages.iter().all(|m| m.body.is_none()));

        // Archive freezes snapshot and starts clean active board.
        let archived = store
            .control(
                "ws-1",
                BoardControlOp {
                    action: BoardControlAction::Archive {
                        label: Some("sprint 1".into()),
                        keep_locked: false,
                    },
                    actor: "human".into(),
                    session_id: None,
                    reason: None,
                },
            )
            .unwrap();
        let arch_id = archived.archived_id.unwrap();
        assert_eq!(archived.latest_seq, 0);
        let old = store
            .read(
                "ws-1",
                &BoardReadQuery {
                    archive: Some(arch_id),
                    seq: Some(p2.message.seq),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(old.messages[0].summary, "Found lock race");
    }

    #[test]
    fn corrupt_session_bindings_block_reads_and_writes_without_repair() {
        let (dir, store) = temp_store();
        let board = "bound";
        let socket = dir.path().join("daemon.sock");
        let path = store.board_file(board).unwrap();
        store
            .post(
                board,
                BoardPostRequest {
                    from: "human".into(),
                    session_id: None,
                    to: vec!["agent01".into(), "agent02".into()],
                    reply_to: None,
                    refs: Vec::new(),
                    summary: "Assignment".into(),
                    body: String::new(),
                },
            )
            .unwrap();
        let first = crate::SessionId::from_u128(1);
        let second = crate::SessionId::from_u128(2);
        store
            .acknowledge_for(board, "agent01", Some(first), 0, &[1])
            .unwrap();
        store.compact_board(board).unwrap();
        drop(store);

        let mut valid = read_board_file(&path, board).unwrap();
        let message = &mut valid.messages[0];
        message.recipient_sessions =
            BTreeMap::from([("agent01".into(), first), ("agent02".into(), second)]);
        valid.validate(board).unwrap();

        // Each variant is valid JSON with valid UUIDs but an inconsistent
        // association. A restart must not turn it into a fresh writable board.
        use serde_json::json;
        for (key, value) in [
            ("recipient_sessions", json!({"other": first})),
            (
                "recipient_sessions",
                json!({"agent01": first, "agent02": first}),
            ),
            ("read_sessions", json!({"0": second})),
            ("read_sessions", json!({"1": second})),
        ] {
            let mut damaged = json!(valid);
            damaged["messages"][0][key] = value;
            let bytes = serde_json::to_vec(&damaged).unwrap();
            fs::write(&path, &bytes).unwrap();
            let reopened = BoardStore::open(&socket);
            assert_eq!(
                reopened
                    .show(board, None, false, false, None)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidData
            );
            assert!(
                reopened
                    .acknowledge_for(board, "agent02", Some(second), 0, &[1])
                    .is_err()
            );
            assert_eq!(fs::read(&path).unwrap(), bytes);
            fs::write(&path, serde_json::to_vec(&valid).unwrap()).unwrap();
            assert_eq!(
                reopened
                    .show(board, None, false, false, None)
                    .unwrap()
                    .messages[0]
                    .read_by,
                ["agent01"]
            );
        }
    }

    #[test]
    fn incompatible_schema_reports_export_path_and_preserves_the_original() {
        let (_dir, store) = temp_store();
        let board = "ws-old";
        let path = store.board_file(board).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let legacy = br#"{"version":1,"id":"ws-old","created_at":0,"updated_at":0,
            "next_seq":1,"board_rev":1,"pins":{},"messages":[],
            "goal":{"key":"goal","body":"keep this","rev":1,"updated_by":"human","updated_at":0}}"#;
        fs::write(&path, legacy).unwrap();
        let err = store.show(board, None, false, false, None).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Unsupported);
        assert!(err.to_string().contains("schema 1"));
        assert!(err.to_string().contains("Export"));
        assert!(store.task(board, task_edit("do not replace")).is_err());
        assert!(
            store
                .control(
                    board,
                    BoardControlOp {
                        actor: "human".into(),
                        session_id: None,
                        reason: None,
                        action: BoardControlAction::Clear { keep_locked: false }
                    }
                )
                .is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), legacy);
        assert!(store.task("ws-new", task_edit("independent")).is_ok());
    }

    #[test]
    fn corrupt_board_json_is_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("daemon.sock");
        let board_dir = sock.with_added_extension("boards").join("ws-corrupt");
        fs::create_dir_all(&board_dir).unwrap();
        let corrupt_bytes = b"{ intentionally broken board json";
        let path = board_dir.join("board.json");
        fs::write(&path, corrupt_bytes).unwrap();

        let store = BoardStore::open(&sock);
        assert!(store.show("ws-corrupt", None, false, false, None).is_err());
        assert!(store.acknowledge("ws-corrupt", "otter", 0, &[1]).is_err());
        assert!(
            store
                .post(
                    "ws-corrupt",
                    BoardPostRequest {
                        from: "codex".into(),
                        session_id: None,
                        to: vec!["claude".into()],
                        reply_to: None,
                        refs: Vec::new(),
                        summary: "should fail".into(),
                        body: String::new(),
                    },
                )
                .is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), corrupt_bytes);
    }

    #[test]
    fn legacy_max_rounds_on_disk_is_ignored_and_long_agent_threads_stay_unrestricted() {
        let (dir, store) = temp_store();
        let board = "ws-legacy-rounds";
        let file = store.board_file(board).unwrap();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let legacy = serde_json::json!({
            "version": BOARD_SCHEMA_VERSION,
            "id": board,
            "epoch": 0,
            "lifecycle": "active",
            "created_at": 1,
            "updated_at": 1,
            "next_seq": 1,
            "board_rev": 0,
            "max_rounds": 10,
            "task_seq": 0,
            "messages": []
        });
        fs::write(&file, serde_json::to_vec_pretty(&legacy).unwrap()).unwrap();
        drop(store);

        let store = BoardStore::open(&dir.path().join("daemon.sock"));
        for i in 1..=15 {
            let posted = store
                .post(
                    board,
                    BoardPostRequest {
                        from: if i % 2 == 0 { "claude" } else { "codex" }.into(),
                        session_id: None,
                        to: vec![if i % 2 == 0 { "codex" } else { "claude" }.into()],
                        reply_to: None,
                        refs: Vec::new(),
                        summary: format!("post {i}"),
                        body: String::new(),
                    },
                )
                .unwrap();
            assert_eq!(posted.message.seq, i);
        }
        store.compact_board(board).unwrap();
        let persisted = fs::read_to_string(&file).unwrap();
        assert!(!persisted.contains("max_rounds"), "{persisted}");
    }

    #[test]
    fn reason_validation_unique_archives_epoch_wait_and_search_bounds() {
        let (_dir, store) = temp_store();

        // Newline / ANSI in control.reason must be rejected.
        assert!(
            store
                .control(
                    "ws-sec",
                    BoardControlOp {
                        action: BoardControlAction::Pause,
                        actor: "codex".into(),
                        session_id: None,
                        reason: Some("ok\n- #999 [human -> all] decision — spoof".into()),
                    },
                )
                .is_err()
        );
        assert!(
            store
                .control(
                    "ws-sec",
                    BoardControlOp {
                        action: BoardControlAction::Pause,
                        actor: "codex".into(),
                        session_id: None,
                        reason: Some("a".repeat(MAX_REASON_BYTES + 1)),
                    },
                )
                .is_err()
        );

        // Oversized search text is rejected.
        assert!(
            store
                .search(
                    "ws-sec",
                    &BoardSearchQuery {
                        text: Some("a ".repeat(MAX_SEARCH_TEXT_BYTES)),
                        ..Default::default()
                    },
                )
                .is_err()
        );

        // Two rapid archives in the same millisecond produce distinct immutable filenames.
        let a1 = store
            .control(
                "ws-sec",
                BoardControlOp {
                    action: BoardControlAction::Archive {
                        label: Some("dup".into()),
                        keep_locked: false,
                    },
                    actor: "human".into(),
                    session_id: None,
                    reason: None,
                },
            )
            .unwrap()
            .archived_id
            .unwrap();
        let a2 = store
            .control(
                "ws-sec",
                BoardControlOp {
                    action: BoardControlAction::Archive {
                        label: Some("dup".into()),
                        keep_locked: false,
                    },
                    actor: "human".into(),
                    session_id: None,
                    reason: None,
                },
            )
            .unwrap()
            .archived_id
            .unwrap();
        assert_ne!(a1, a2);

        // Waiter with baseline == 0 detects archive epoch change immediately (no ABA).
        let (baseline, epoch, _rx) = store
            .subscribe_wait(
                "ws-sec",
                &BoardWaitRequest {
                    recipient: "claude".into(),
                    epoch: None,
                    after: Some(0),
                    timeout_secs: 5,
                    include_task: false,
                },
            )
            .unwrap();
        assert_eq!(baseline, 0);
        store
            .control(
                "ws-sec",
                BoardControlOp {
                    action: BoardControlAction::Archive {
                        label: None,
                        keep_locked: false,
                    },
                    actor: "human".into(),
                    session_id: None,
                    reason: None,
                },
            )
            .unwrap();
        let woken = store
            .poll_wait(
                "ws-sec",
                &BoardWaitRequest {
                    recipient: "claude".into(),
                    epoch: None,
                    after: Some(0),
                    timeout_secs: 5,
                    include_task: false,
                },
                None,
                baseline,
                epoch,
            )
            .unwrap()
            .expect("archive must wake baseline=0 waiter");
        assert_eq!(woken.reason, BoardWaitReason::LifecycleChanged);
    }

    #[test]
    fn wait_batch_paginates_without_exceeding_frame_budget() {
        let (_dir, store) = temp_store();
        for i in 1..=(MAX_WAIT_BATCH_MESSAGES + 5) {
            store
                .post(
                    "ws-batch",
                    BoardPostRequest {
                        from: "codex".into(),
                        session_id: None,
                        to: vec!["claude".into()],
                        reply_to: None,
                        refs: Vec::new(),
                        summary: format!("msg {i}"),
                        body: "payload".into(),
                    },
                )
                .unwrap();
        }
        let req = BoardWaitRequest {
            recipient: "claude".into(),
            epoch: None,
            after: Some(0),
            timeout_secs: 5,
            include_task: false,
        };
        let (b, e, _rx) = store.subscribe_wait("ws-batch", &req).unwrap();
        let page1 = store
            .poll_wait("ws-batch", &req, None, b, e)
            .unwrap()
            .unwrap();
        assert_eq!(page1.messages.len(), MAX_WAIT_BATCH_MESSAGES);
        assert!(page1.has_more);
        let page2 = store
            .poll_wait("ws-batch", &req, None, page1.latest_seq, e)
            .unwrap()
            .unwrap();
        assert_eq!(page2.messages.len(), 5);
        assert!(!page2.has_more);
    }

    #[test]
    fn timeout_keeps_baseline_silent_task_preserves_rounds_and_clear_delete_work() {
        let (_dir, store) = temp_store();
        let m1 = store
            .post(
                "ws-p1",
                BoardPostRequest {
                    from: "codex".into(),
                    session_id: None,
                    to: vec!["claude".into()],
                    reply_to: None,
                    refs: Vec::new(),
                    summary: "round 1".into(),
                    body: "hello".into(),
                },
            )
            .unwrap();

        // Timeout for an unrelated agent MUST keep latest_seq at baseline (0), never skipping ahead.
        let req = BoardWaitRequest {
            recipient: "kimi".into(),
            epoch: None,
            after: Some(0),
            timeout_secs: 0,
            include_task: false,
        };
        let timed = store.timeout_wait("ws-p1", &req, 0, 0).unwrap();
        assert_eq!(timed.reason, BoardWaitReason::Timeout);
        assert_eq!(timed.latest_seq, 0);

        // Silent task edits never count as posts.
        let p1 = store.task("ws-p1", task_edit("T1")).unwrap();
        let duplicate = store.task("ws-p1", task_edit("T1")).unwrap();
        assert_eq!(p1, duplicate);
        let snap = store.show("ws-p1", None, false, false, None).unwrap();
        assert_eq!(snap.total_messages, 1);

        // DeleteMessage removes only the targeted message without shifting other seqs.
        store
            .control(
                "ws-p1",
                BoardControlOp {
                    action: BoardControlAction::DeleteMessage {
                        seq: m1.message.seq,
                    },
                    actor: "human".into(),
                    session_id: None,
                    reason: None,
                },
            )
            .unwrap();
        assert!(
            store
                .read(
                    "ws-p1",
                    &BoardReadQuery {
                        seq: Some(m1.message.seq),
                        ..Default::default()
                    },
                )
                .is_err()
        );

        store
            .task(
                "ws-p1",
                BoardTaskOp {
                    lock: Some(true),
                    ..task_edit("locked spec")
                },
            )
            .unwrap();
        let kept = store
            .control(
                "ws-p1",
                BoardControlOp {
                    action: BoardControlAction::Clear { keep_locked: true },
                    actor: "human".into(),
                    session_id: None,
                    reason: None,
                },
            )
            .unwrap();
        assert_eq!(kept.latest_seq, 0);
        let after_keep = store.show("ws-p1", None, false, false, None).unwrap();
        assert_eq!(after_keep.total_messages, 0);
        let kept_task = after_keep.task.unwrap();
        assert_eq!(kept_task.body, "locked spec");
        assert!(kept_task.locked);

        // Clear { keep_locked: false } resets everything cleanly and bumps epoch.
        let cleared = store
            .control(
                "ws-p1",
                BoardControlOp {
                    action: BoardControlAction::Clear { keep_locked: false },
                    actor: "human".into(),
                    session_id: None,
                    reason: None,
                },
            )
            .unwrap();
        assert_eq!(cleared.latest_seq, 0);
        let empty = store.show("ws-p1", None, false, false, None).unwrap();
        assert_eq!(empty.total_messages, 0);
        assert!(empty.task.is_none());
    }

    #[test]
    fn archive_keep_locked_show_delete_and_markdown_export() {
        let (_dir, store) = temp_store();
        store
            .task(
                "ws-exp",
                BoardTaskOp {
                    lock: Some(true),
                    ..task_edit("Always run ./scripts/check.sh\n- [x] Archive\n- [x] Export")
                },
            )
            .unwrap();
        let first = store
            .post(
                "ws-exp",
                BoardPostRequest {
                    from: "codex".into(),
                    session_id: None,
                    to: vec!["claude".into()],
                    reply_to: None,
                    refs: vec!["daemon/src/board.rs:1".into()],
                    summary: "Implemented export".into(),
                    body: "Please verify edge cases.".into(),
                },
            )
            .unwrap();
        store
            .post(
                "ws-exp",
                BoardPostRequest {
                    from: "claude".into(),
                    session_id: None,
                    to: vec!["all".into()],
                    reply_to: Some(first.message.seq),
                    refs: vec!["daemon/src/board.rs:200".into()],
                    summary: "Ship archive + Markdown export".into(),
                    body: "Approved after verifying atomic writes.".into(),
                },
            )
            .unwrap();

        let archived = store
            .control(
                "ws-exp",
                BoardControlOp {
                    action: BoardControlAction::Archive {
                        label: Some("release-v1".into()),
                        keep_locked: true,
                    },
                    actor: "human".into(),
                    session_id: None,
                    reason: None,
                },
            )
            .unwrap();
        let arch_id = archived.archived_id.unwrap();
        assert!(arch_id.contains("release-v1"));

        // A locked task can carry into the next round.
        let live = store.show("ws-exp", None, false, true, None).unwrap();
        assert_eq!(live.total_messages, 0);
        assert!(live.task.as_ref().is_some_and(|task| task.locked));
        assert_eq!(live.archives, vec![arch_id.clone()]);

        // Archived snapshot retains the task and posts.
        let snap = store
            .show("ws-exp", Some(50), false, true, Some(&arch_id))
            .unwrap();
        assert_eq!(snap.archive.as_deref(), Some(arch_id.as_str()));
        assert_eq!(snap.task, live.task);
        assert_eq!(snap.messages.len(), 2);
        let full_md = render_board_markdown(&snap);
        assert!(full_md.contains("# Blackboard Archive: ws-exp"));
        assert!(full_md.contains("## Task"));
        assert!(full_md.contains("Always run ./scripts/check.sh"));
        assert!(full_md.contains("- [x] Archive"));
        assert!(!full_md.contains("## Decisions"));
        assert_eq!(full_md.matches("Ship archive + Markdown export").count(), 1);
        assert!(full_md.contains("## Timeline"));
        assert!(full_md.contains("Please verify edge cases."));
        assert!(
            full_md.find("Please verify edge cases.")
                < full_md.find("Ship archive + Markdown export")
        );

        // DeleteArchive removes the snapshot cleanly and rejects path traversal.
        assert!(
            store
                .control(
                    "ws-exp",
                    BoardControlOp {
                        action: BoardControlAction::DeleteArchive {
                            archive: "../escape".into(),
                        },
                        actor: "human".into(),
                        session_id: None,
                        reason: None,
                    },
                )
                .is_err()
        );
        store
            .control(
                "ws-exp",
                BoardControlOp {
                    action: BoardControlAction::DeleteArchive {
                        archive: arch_id.clone(),
                    },
                    actor: "human".into(),
                    session_id: None,
                    reason: None,
                },
            )
            .unwrap();
        let live_after = store.show("ws-exp", None, false, false, None).unwrap();
        assert!(live_after.archives.is_empty());
        assert!(
            store
                .show("ws-exp", None, false, false, Some(&arch_id))
                .is_err()
        );
    }

    #[test]
    fn roster_waiters_confirmed_renames_and_unknown_recipient_warnings() {
        use crate::protocol::{SessionCapabilities, SessionInfo, Size, Status};

        let dir = tempfile::tempdir().unwrap();
        let store = BoardStore::open(&dir.path().join("daemon.sock"));

        let s1 = uuid::Uuid::new_v4();
        let s2 = uuid::Uuid::new_v4();
        let s_other_ws = uuid::Uuid::new_v4();
        let make_session = |id, ws: &str, handle: &str, status| SessionInfo {
            id,
            pid: 1000,
            shell: std::path::PathBuf::from("/bin/zsh"),
            args: Vec::new(),
            initial_cwd: std::path::PathBuf::from("/tmp"),
            size: Size { rows: 24, cols: 80 },
            status,
            revision: 1,
            cwd: None,
            capabilities: SessionCapabilities::CURRENT,
            network: None,
            handle: Some(handle.into()),
            handle_manual: false,
            agent_active: false,
            workspace_id: Some(ws.into()),
        };

        let mut sessions = vec![
            make_session(s1, "ws-team", "otter", Status::Running),
            make_session(s2, "ws-team", "mochi", Status::Running),
            make_session(s_other_ws, "ws-other", "cactus", Status::Running),
        ];

        // Live waiter guard marks @mochi as waiting while held, then clears on drop.
        {
            let _guard = store.enter_waiter("ws-team", "@Mochi", None);
            let members = store.collect_members("ws-team", &sessions);
            assert_eq!(members.len(), 2);
            assert!(
                members
                    .iter()
                    .any(|m| m.handle == "otter" && m.online && !m.waiting)
            );
            assert!(
                members
                    .iter()
                    .any(|m| m.handle == "mochi" && m.online && m.waiting)
            );
            assert!(!members.iter().any(|m| m.handle == "cactus"));
        }
        let members_after = store.collect_members("ws-team", &sessions);
        assert!(members_after.iter().all(|m| !m.waiting));

        // A proposed rename is not visible until the holder confirms it.
        let _watch = store.subscribe_live("ws-team").unwrap();
        let parked = store.enter_waiter("ws-team", "otter", Some(s1));
        let renamed = crate::handles::normalize_handle(" @Nebula ").unwrap();
        assert_eq!(renamed, "nebula");
        let before = store.collect_members("ws-team", &sessions);
        assert!(before.iter().any(|m| m.handle == "otter" && m.waiting));
        sessions[0].handle = Some(renamed.clone());
        store.handle_changed("ws-team", s1, &renamed);
        assert_eq!(sessions[0].handle.as_deref(), Some("nebula"));
        let after = store.collect_members("ws-team", &sessions);
        assert!(after.iter().any(|m| m.handle == "nebula" && m.waiting));
        assert!(!after.iter().any(|m| m.handle == "otter"));
        drop(parked);
        assert!(store.inner.waiters.lock().unwrap().is_empty());

        // Posting to a valid handle produces no warnings; unknown recipients are flagged.
        let mut posted_ok = store
            .post(
                "ws-team",
                BoardPostRequest {
                    from: "nebula".into(),
                    session_id: Some(s1.to_string()),
                    to: vec!["MOCHI".into(), "all".into()],
                    reply_to: None,
                    refs: Vec::new(),
                    summary: "Ready for review".into(),
                    body: "Please check.".into(),
                },
            )
            .unwrap();
        store.annotate_post_roster("ws-team", &mut posted_ok, &sessions);
        assert!(posted_ok.unknown_recipients.is_empty());
        assert!(posted_ok.active_members.contains(&"nebula".to_owned()));
        assert!(posted_ok.active_members.contains(&"mochi".to_owned()));

        let mut posted_typo = store
            .post(
                "ws-team",
                BoardPostRequest {
                    from: "nebula".into(),
                    session_id: Some(s1.to_string()),
                    to: vec!["ghost".into(), "human".into()],
                    reply_to: None,
                    refs: Vec::new(),
                    summary: "Anyone there?".into(),
                    body: "Ping.".into(),
                },
            )
            .unwrap();
        store.annotate_post_roster("ws-team", &mut posted_typo, &sessions);
        assert_eq!(posted_typo.unknown_recipients, vec!["ghost".to_owned()]);
        let dispatched = store
            .task_at(
                "ws-team",
                None,
                BoardTaskOp {
                    to: vec!["mochi".into(), "ghost".into(), "human".into()],
                    ..task_edit("Check the roster")
                },
                &sessions,
            )
            .unwrap();
        assert_eq!(dispatched.unknown_recipients, ["ghost"]);
        assert_eq!(dispatched.active_members, posted_ok.active_members);
    }

    #[test]
    fn unread_wait_delivers_pending_drains_batches_and_rides_resets_without_cursor() {
        let (_dir, store) = temp_store();
        let board = "ws-unread-wait";
        let post = |from: &str, to: &[&str]| {
            store
                .post(
                    board,
                    BoardPostRequest {
                        from: from.into(),
                        session_id: None,
                        to: to.iter().map(|s| (*s).to_owned()).collect(),
                        reply_to: None,
                        refs: Vec::new(),
                        summary: format!("{from} -> {}", to.join(",")),
                        body: "payload".into(),
                    },
                )
                .unwrap()
                .message
                .seq
        };

        // Pending unread post created before wait is delivered immediately and marked read.
        let s1 = post("otter", &["jade"]);
        let s2 = post("otter", &["jade"]);
        // Already read via full read_for must NOT be redelivered by unread wait.
        store
            .read_for(
                board,
                &BoardReadQuery {
                    seq: Some(s1),
                    ..Default::default()
                },
                Some(("jade", None)),
            )
            .unwrap();
        let req_unread = BoardWaitRequest {
            recipient: "jade".into(),
            epoch: None,
            after: None,
            timeout_secs: 1,
            include_task: false,
        };
        let (base, epoch, _rx) = store.subscribe_wait(board, &req_unread).unwrap();
        let first = store
            .poll_wait(board, &req_unread, None, base, epoch)
            .unwrap()
            .unwrap();
        assert_eq!(first.messages.len(), 1);
        assert_eq!(first.messages[0].seq, s2);
        assert_eq!(first.messages[0].read_by, ["jade"]);
        assert!(!first.has_more);
        assert!(
            store
                .poll_wait(board, &req_unread, None, base, epoch)
                .unwrap()
                .is_none()
        );

        // Human and wildcard remain cursor-based when after is omitted.
        post("otter", &["human"]);
        let req_human = BoardWaitRequest {
            recipient: "human".into(),
            ..req_unread.clone()
        };
        let (h_base, h_epoch, _) = store.subscribe_wait(board, &req_human).unwrap();
        assert!(
            store
                .poll_wait(board, &req_human, None, h_base, h_epoch)
                .unwrap()
                .is_none()
        );
        let req_wild = BoardWaitRequest {
            recipient: WILDCARD_RECIPIENT.into(),
            ..req_unread.clone()
        };
        let (w_base, w_epoch, _) = store.subscribe_wait(board, &req_wild).unwrap();
        assert!(
            store
                .poll_wait(board, &req_wild, None, w_base, w_epoch)
                .unwrap()
                .is_none()
        );

        // Oversized unread queue drains cleanly across repeated cursorless wait calls.
        for _ in 0..(MAX_WAIT_BATCH_MESSAGES + 2) {
            post("otter", &["jade"]);
        }
        let (b2, e2, _) = store.subscribe_wait(board, &req_unread).unwrap();
        let batch1 = store
            .poll_wait(board, &req_unread, None, b2, e2)
            .unwrap()
            .unwrap();
        assert_eq!(batch1.messages.len(), MAX_WAIT_BATCH_MESSAGES);
        assert!(batch1.has_more);
        assert!(batch1.messages.iter().all(|m| m.read_by == ["jade"]));

        let (b3, e3, _) = store.subscribe_wait(board, &req_unread).unwrap();
        let batch2 = store
            .poll_wait(board, &req_unread, None, b3, e3)
            .unwrap()
            .unwrap();
        assert_eq!(batch2.messages.len(), 2);
        assert!(!batch2.has_more);
        assert!(batch2.messages.iter().all(|m| m.read_by == ["jade"]));
        let (b4, e4, _) = store.subscribe_wait(board, &req_unread).unwrap();
        assert!(
            store
                .poll_wait(board, &req_unread, None, b4, e4)
                .unwrap()
                .is_none()
        );
        let idle = store.timeout_wait(board, &req_unread, b4, e4).unwrap();
        assert_eq!(idle.reason, BoardWaitReason::Timeout);

        // Clear/Archive while parked does NOT emit a spurious reset in unread mode;
        // new-round posts wake normally and timeout reports the new epoch & latest_seq.
        let (parked_base, parked_epoch, _parked_rx) =
            store.subscribe_wait(board, &req_unread).unwrap();
        store
            .control(
                board,
                BoardControlOp {
                    action: BoardControlAction::Clear { keep_locked: false },
                    actor: "human".into(),
                    session_id: None,
                    reason: None,
                },
            )
            .unwrap();
        assert!(
            store
                .poll_wait(board, &req_unread, None, parked_base, parked_epoch)
                .unwrap()
                .is_none()
        );
        let after_clear_timeout = store
            .timeout_wait(board, &req_unread, parked_base, parked_epoch)
            .unwrap();
        assert_eq!(after_clear_timeout.reason, BoardWaitReason::Timeout);
        assert_eq!(after_clear_timeout.epoch, parked_epoch + 1);
        assert_eq!(after_clear_timeout.latest_seq, 0);

        let new_seq = post("otter", &["jade"]);
        let woken = store
            .poll_wait(board, &req_unread, None, parked_base, parked_epoch)
            .unwrap()
            .unwrap();
        assert_eq!(woken.reason, BoardWaitReason::Messages);
        assert_eq!(woken.epoch, parked_epoch + 1);
        assert_eq!(woken.messages.len(), 1);
        assert_eq!(woken.messages[0].seq, new_seq);
        assert_eq!(woken.messages[0].read_by, ["jade"]);

        // A post already at MAX_READERS_PER_MESSAGE before subscribe_wait must not loop forever.
        let capped_seq = post("otter", &["all"]);
        {
            let entry = store
                .inner
                .boards
                .lock()
                .unwrap()
                .get(board)
                .unwrap()
                .clone();
            let mut slot = entry.state.lock().unwrap();
            let msg = slot
                .data
                .messages
                .iter_mut()
                .find(|m| m.seq == capped_seq)
                .unwrap();
            for i in 0..MAX_READERS_PER_MESSAGE {
                msg.read_by.push(format!("reader{i}"));
            }
        }
        let (cb, ce, _) = store.subscribe_wait(board, &req_unread).unwrap();
        assert!(
            store
                .poll_wait(board, &req_unread, None, cb, ce)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn lifecycle_transitions_do_not_append_messages_and_done_blocks_task_edits() {
        let (_dir, store) = temp_store();
        let board = "ws-lifecycle-clean";
        store.task(board, task_edit("Initial task")).unwrap();
        store
            .post(
                board,
                BoardPostRequest {
                    from: "human".into(),
                    session_id: None,
                    to: vec!["otter".into()],
                    reply_to: None,
                    refs: Vec::new(),
                    summary: "Kickoff".into(),
                    body: "Start work".into(),
                },
            )
            .unwrap();
        let before = store.show(board, None, false, false, None).unwrap();
        let req = BoardWaitRequest {
            recipient: "otter".into(),
            epoch: None,
            after: None,
            timeout_secs: 1,
            include_task: false,
        };
        let (_, _, rx) = store.subscribe_wait(board, &req).unwrap();

        let ctrl = |action| BoardControlOp {
            action,
            actor: "human".into(),
            session_id: None,
            reason: Some("note".into()),
        };
        for (action, expected) in [
            (BoardControlAction::Pause, BoardLifecycle::Paused),
            (BoardControlAction::Pause, BoardLifecycle::Paused),
            (BoardControlAction::Resume, BoardLifecycle::Active),
            (BoardControlAction::Done, BoardLifecycle::Done),
            (BoardControlAction::Done, BoardLifecycle::Done),
        ] {
            let res = store.control(board, ctrl(action)).unwrap();
            assert_eq!(res.lifecycle, expected);
            assert_eq!(res.latest_seq, before.latest_seq);
        }
        assert!(rx.has_changed().unwrap());
        let after = store.show(board, None, false, false, None).unwrap();
        assert_eq!(after.total_messages, before.total_messages);
        assert_eq!(after.latest_seq, before.latest_seq);
        assert_eq!(after.lifecycle, BoardLifecycle::Done);

        // Done blocks both silent task edits and task removal.
        let edit_err = store.task(board, task_edit("Changed")).unwrap_err();
        assert_eq!(edit_err.kind(), io::ErrorKind::ResourceBusy);
        let rm_err = store
            .task(
                board,
                BoardTaskOp {
                    body: None,
                    remove: true,
                    ..task_edit("")
                },
            )
            .unwrap_err();
        assert_eq!(rm_err.kind(), io::ErrorKind::ResourceBusy);

        // Resume restores task editing.
        store
            .control(board, ctrl(BoardControlAction::Resume))
            .unwrap();
        let updated = store.task(board, task_edit("Changed")).unwrap();
        assert_eq!(updated.task.unwrap().body, "Changed");
    }

    #[test]
    fn wal_crc32_ieee_matches_standard_check_vector() {
        let crc = !crc32_update(0xFFFF_FFFF, b"123456789");
        assert_eq!(crc, 0xCBF4_3926);
    }

    #[test]
    fn wal_replay_across_restart_for_all_mutations_and_compact_json_snapshot() {
        let (dir, store) = temp_store();
        let board = "ws-wal-replay";
        let board_file = store.board_file(board).unwrap();
        let wal_file = store.wal_file(board).unwrap();

        // First write creates compact JSON board.json (no pretty indentation) and no WAL yet.
        let p1 = store
            .post(
                board,
                BoardPostRequest {
                    from: "otter".into(),
                    session_id: None,
                    to: vec!["jade".into(), "fern".into()],
                    reply_to: None,
                    refs: vec!["daemon/src/board.rs:1".into()],
                    summary: "First post".into(),
                    body: "Initial body".into(),
                },
            )
            .unwrap();
        assert!(board_file.exists());
        assert!(!wal_file.exists());
        let base_json = fs::read_to_string(&board_file).unwrap();
        assert!(
            !base_json.contains("\n  "),
            "snapshot must use compact JSON, not pretty-printed JSON"
        );

        // Subsequent mutations go to board.wal without rewriting board.json.
        let base_bytes = fs::read(&board_file).unwrap();
        let p2 = store
            .post(
                board,
                BoardPostRequest {
                    from: "jade".into(),
                    session_id: None,
                    to: vec!["all".into()],
                    reply_to: Some(p1.message.seq),
                    refs: vec![format!("#{}", p1.message.seq)],
                    summary: "Reply post".into(),
                    body: "Acknowledged and replied".into(),
                },
            )
            .unwrap();
        let p3 = store
            .post(
                board,
                BoardPostRequest {
                    from: "otter".into(),
                    session_id: None,
                    to: vec!["all".into()],
                    reply_to: None,
                    refs: Vec::new(),
                    summary: "To be deleted".into(),
                    body: "Temporary".into(),
                },
            )
            .unwrap();
        let task_res = store
            .task(
                board,
                BoardTaskOp {
                    to: vec!["fern".into()],
                    lock: Some(true),
                    ..task_edit("Ship WAL cleanly")
                },
            )
            .unwrap();
        store
            .acknowledge(board, "fern", 0, &[p1.message.seq, p2.message.seq])
            .unwrap();
        store
            .control(
                board,
                BoardControlOp {
                    action: BoardControlAction::DeleteMessage {
                        seq: p3.message.seq,
                    },
                    actor: "human".into(),
                    session_id: None,
                    reason: None,
                },
            )
            .unwrap();
        store
            .control(
                board,
                BoardControlOp {
                    action: BoardControlAction::Pause,
                    actor: "human".into(),
                    session_id: None,
                    reason: Some("review".into()),
                },
            )
            .unwrap();

        assert!(
            wal_file.exists(),
            "incremental mutations must use board.wal"
        );
        assert_eq!(
            fs::read(&board_file).unwrap(),
            base_bytes,
            "board.json must not be rewritten on incremental WAL commits"
        );
        let expected_before_restart = store.show(board, Some(50), false, true, None).unwrap();
        drop(store);

        let reopened = BoardStore::open(&dir.path().join("daemon.sock"));
        let actual_after_restart = reopened.show(board, Some(50), false, true, None).unwrap();
        assert_eq!(actual_after_restart.lifecycle, BoardLifecycle::Paused);
        assert_eq!(actual_after_restart.task, task_res.task);
        assert_eq!(
            actual_after_restart.latest_seq,
            expected_before_restart.latest_seq
        );
        assert_eq!(
            actual_after_restart.messages,
            expected_before_restart.messages
        );
        assert_eq!(actual_after_restart.messages.len(), 3);
        assert_eq!(actual_after_restart.messages[0].read_by, ["jade", "fern"]);
        assert_eq!(actual_after_restart.messages[1].read_by, ["fern"]);
    }

    #[test]
    fn wal_compaction_triggers_at_record_and_byte_thresholds_and_resets_wal() {
        // 1. Record-count threshold (WAL_COMPACT_MAX_RECORDS = 256).
        let (dir, store) = temp_store();
        let board = "ws-compact-records";
        let wal_file = store.wal_file(board).unwrap();

        // Post #1 creates base board.json; posts #2..=#256 append 255 WAL records.
        for i in 1..=WAL_COMPACT_MAX_RECORDS {
            store
                .post(
                    board,
                    BoardPostRequest {
                        from: "otter".into(),
                        session_id: None,
                        to: vec!["jade".into()],
                        reply_to: None,
                        refs: Vec::new(),
                        summary: format!("msg {i}"),
                        body: "short".into(),
                    },
                )
                .unwrap();
        }
        assert!(
            wal_file.exists(),
            "WAL should exist before reaching record threshold"
        );

        // Next post hits WAL_COMPACT_MAX_RECORDS (255 + 1 >= 256) and triggers atomic compaction.
        store
            .post(
                board,
                BoardPostRequest {
                    from: "otter".into(),
                    session_id: None,
                    to: vec!["jade".into()],
                    reply_to: None,
                    refs: Vec::new(),
                    summary: "trigger compaction".into(),
                    body: "short".into(),
                },
            )
            .unwrap();
        assert!(
            !wal_file.exists(),
            "WAL must be removed cleanly after atomic compaction"
        );
        let total = WAL_COMPACT_MAX_RECORDS + 1;
        drop(store);
        let reopened = BoardStore::open(&dir.path().join("daemon.sock"));
        let snap = reopened.show(board, Some(5), false, false, None).unwrap();
        assert_eq!(snap.total_messages, total);
        assert_eq!(snap.latest_seq, total as u64);

        // 2. Byte-size threshold (WAL_COMPACT_MAX_BYTES = 256 KiB).
        let board2 = "ws-compact-bytes";
        let wal_file2 = reopened.wal_file(board2).unwrap();
        let big_body = "a".repeat(24 * 1024);
        let mut saw_wal = false;
        let mut compacted_at = None;
        for i in 1..=20 {
            reopened
                .post(
                    board2,
                    BoardPostRequest {
                        from: "otter".into(),
                        session_id: None,
                        to: vec!["jade".into()],
                        reply_to: None,
                        refs: Vec::new(),
                        summary: format!("big {i}"),
                        body: big_body.clone(),
                    },
                )
                .unwrap();
            if wal_file2.exists() {
                saw_wal = true;
            } else if saw_wal {
                compacted_at = Some(i);
                break;
            }
        }
        assert!(saw_wal, "expected WAL growth before byte-size compaction");
        let count = compacted_at.expect("byte-size compaction must trigger below 20 * 24 KiB");
        assert!(count < 20);
        drop(reopened);

        let reopened2 = BoardStore::open(&dir.path().join("daemon.sock"));
        let snap2 = reopened2.show(board2, Some(5), false, false, None).unwrap();
        assert_eq!(snap2.total_messages, count);
        assert_eq!(snap2.latest_seq, count as u64);

        // 3. Clear and Archive cleanly remove any active board.wal.
        reopened2
            .post(
                board2,
                BoardPostRequest {
                    from: "otter".into(),
                    session_id: None,
                    to: vec!["jade".into()],
                    reply_to: None,
                    refs: Vec::new(),
                    summary: "post-compact wal".into(),
                    body: "hi".into(),
                },
            )
            .unwrap();
        assert!(wal_file2.exists());
        reopened2
            .control(
                board2,
                BoardControlOp {
                    action: BoardControlAction::Archive {
                        label: Some("r1".into()),
                        keep_locked: false,
                    },
                    actor: "human".into(),
                    session_id: None,
                    reason: None,
                },
            )
            .unwrap();
        assert!(!wal_file2.exists());
    }

    #[test]
    fn wal_mid_file_bitflip_and_orphan_wal_block_without_overwriting() {
        let (dir, store) = temp_store();
        let socket = dir.path().join("daemon.sock");
        let board = "ws-wal-corrupt";
        for i in 1..=5 {
            store
                .post(
                    board,
                    BoardPostRequest {
                        from: "otter".into(),
                        session_id: None,
                        to: vec!["jade".into()],
                        reply_to: None,
                        refs: Vec::new(),
                        summary: format!("msg {i}"),
                        body: format!("payload body number {i}"),
                    },
                )
                .unwrap();
        }
        let board_file = store.board_file(board).unwrap();
        let wal_file = store.wal_file(board).unwrap();
        drop(store);

        let orig_json = fs::read(&board_file).unwrap();
        let orig_wal = fs::read(&wal_file).unwrap();
        assert!(orig_wal.len() > WAL_HEADER_LEN * 4);

        // Locate offset of record #2 (middle of WAL) and test bitflips in magic, CRC, and payload.
        let rec1_len = u32::from_le_bytes(orig_wal[4..8].try_into().unwrap()) as usize;
        let rec2_offset = WAL_HEADER_LEN + rec1_len;
        let rec2_len = u32::from_le_bytes(
            orig_wal[rec2_offset + 4..rec2_offset + 8]
                .try_into()
                .unwrap(),
        ) as usize;
        assert!(rec2_offset + WAL_HEADER_LEN + rec2_len < orig_wal.len());

        for flip_pos in [
            rec2_offset + 1,                  // magic byte
            rec2_offset + 6, // length byte (even if inflated past EOF, hdr_crc catches it!)
            rec2_offset + 9, // header CRC byte
            rec2_offset + 13, // body CRC byte
            rec2_offset + WAL_HEADER_LEN + 5, // payload byte
        ] {
            let mut damaged_wal = orig_wal.clone();
            damaged_wal[flip_pos] ^= 0x01;
            fs::write(&wal_file, &damaged_wal).unwrap();

            let reopened = BoardStore::open(&socket);
            assert_eq!(
                reopened
                    .show(board, None, false, false, None)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidData,
                "bitflip at {flip_pos} must enter corrupt_blocked"
            );
            assert!(
                reopened
                    .post(
                        board,
                        BoardPostRequest {
                            from: "otter".into(),
                            session_id: None,
                            to: vec!["jade".into()],
                            reply_to: None,
                            refs: Vec::new(),
                            summary: "must fail".into(),
                            body: String::new(),
                        },
                    )
                    .is_err()
            );
            assert!(
                reopened
                    .control(
                        board,
                        BoardControlOp {
                            action: BoardControlAction::Clear { keep_locked: false },
                            actor: "human".into(),
                            session_id: None,
                            reason: None,
                        },
                    )
                    .is_err()
            );
            // Both board.json and board.wal bytes must stay completely untouched!
            assert_eq!(fs::read(&board_file).unwrap(), orig_json);
            assert_eq!(fs::read(&wal_file).unwrap(), damaged_wal);
        }

        // Restoring valid WAL recovers without restarting daemon.
        fs::write(&wal_file, &orig_wal).unwrap();
        let recovered = BoardStore::open(&socket);
        assert_eq!(
            recovered
                .show(board, None, false, false, None)
                .unwrap()
                .total_messages,
            5
        );

        // Orphaned board.wal with missing board.json must also enter corrupt_blocked untouched.
        let orphan_dir = socket.with_added_extension("boards").join("ws-orphan");
        fs::create_dir_all(&orphan_dir).unwrap();
        let orphan_wal = orphan_dir.join("board.wal");
        fs::write(&orphan_wal, &orig_wal).unwrap();
        assert_eq!(
            recovered
                .show("ws-orphan", None, false, false, None)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(fs::read(&orphan_wal).unwrap(), orig_wal);
    }

    #[test]
    fn wal_truncated_tail_recovers_committed_prefix_and_compacts_on_next_write() {
        let (dir, store) = temp_store();
        let socket = dir.path().join("daemon.sock");
        let board = "ws-wal-trunc";
        for i in 1..=4 {
            store
                .post(
                    board,
                    BoardPostRequest {
                        from: "otter".into(),
                        session_id: None,
                        to: vec!["jade".into()],
                        reply_to: None,
                        refs: Vec::new(),
                        summary: format!("msg {i}"),
                        body: format!("body {i}"),
                    },
                )
                .unwrap();
        }
        let wal_file = store.wal_file(board).unwrap();
        drop(store);

        let full_wal = fs::read(&wal_file).unwrap();
        // Record 1 (seq 2), Record 2 (seq 3), Record 3 (seq 4).
        // 1. Truncate mid-payload of the last WAL record (seq 4).
        let trunc_payload = &full_wal[..full_wal.len() - 10];
        fs::write(&wal_file, trunc_payload).unwrap();

        let reopened = BoardStore::open(&socket);
        let snap = reopened.show(board, Some(10), false, false, None).unwrap();
        assert_eq!(snap.total_messages, 3);
        assert_eq!(snap.latest_seq, 3);
        // Read-only show must not rewrite board.wal.
        assert_eq!(fs::read(&wal_file).unwrap(), trunc_payload);

        // Next mutation compacts cleanly (replacing torn WAL) and persists across restart.
        let p4 = reopened
            .post(
                board,
                BoardPostRequest {
                    from: "jade".into(),
                    session_id: None,
                    to: vec!["otter".into()],
                    reply_to: None,
                    refs: Vec::new(),
                    summary: "recovered post 4".into(),
                    body: "clean".into(),
                },
            )
            .unwrap();
        assert_eq!(p4.message.seq, 4);
        assert!(!wal_file.exists());
        drop(reopened);

        let reopened2 = BoardStore::open(&socket);
        let snap2 = reopened2.show(board, Some(10), false, false, None).unwrap();
        assert_eq!(snap2.total_messages, 4);
        assert_eq!(snap2.messages[3].summary, "recovered post 4");

        // 2. Truncate mid-header (only 6 bytes of a new frame) at EOF.
        let mut partial_hdr_wal = Vec::new();
        partial_hdr_wal.extend_from_slice(&WAL_MAGIC);
        partial_hdr_wal.extend_from_slice(&[0x40, 0x00]); // partial u32 length
        fs::write(&wal_file, &partial_hdr_wal).unwrap();
        let reopened3 = BoardStore::open(&socket);
        let snap3 = reopened3.show(board, Some(10), false, false, None).unwrap();
        assert_eq!(snap3.total_messages, 4);

        // 3. Random non-magic garbage at EOF must be rejected as corrupt_blocked, not ignored.
        let garbage = b"NOT_A_WAL_FRAME";
        fs::write(&wal_file, garbage).unwrap();
        let reopened4 = BoardStore::open(&socket);
        assert_eq!(
            reopened4
                .show(board, Some(10), false, false, None)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(fs::read(&wal_file).unwrap(), garbage);
    }

    #[test]
    fn wal_backwards_compat_with_legacy_pretty_board_json_and_superseded_wal() {
        let (dir, store) = temp_store();
        let socket = dir.path().join("daemon.sock");
        let board = "ws-legacy-pretty";
        let board_file = store.board_file(board).unwrap();
        let wal_file = store.wal_file(board).unwrap();
        drop(store);

        fs::create_dir_all(board_file.parent().unwrap()).unwrap();
        let legacy_pretty = serde_json::to_vec_pretty(&serde_json::json!({
            "version": BOARD_SCHEMA_VERSION,
            "id": board,
            "epoch": 0,
            "lifecycle": "active",
            "created_at": 1000,
            "updated_at": 1000,
            "next_seq": 2,
            "board_rev": 1,
            "task_seq": 0,
            "messages": [{
                "seq": 1,
                "ts": 1000,
                "from": "otter",
                "to": ["jade"],
                "summary": "Legacy pretty post",
                "body": "Written before WAL existed"
            }]
        }))
        .unwrap();
        fs::write(&board_file, &legacy_pretty).unwrap();

        let store = BoardStore::open(&socket);
        let before = store.show(board, Some(10), false, true, None).unwrap();
        assert_eq!(before.total_messages, 1);
        assert_eq!(before.messages[0].summary, "Legacy pretty post");

        // Post incrementally to WAL on top of legacy pretty board.json.
        store
            .post(
                board,
                BoardPostRequest {
                    from: "jade".into(),
                    session_id: None,
                    to: vec!["otter".into()],
                    reply_to: Some(1),
                    refs: Vec::new(),
                    summary: "New WAL post".into(),
                    body: "Appended cleanly".into(),
                },
            )
            .unwrap();
        assert!(wal_file.exists());
        let saved_wal = fs::read(&wal_file).unwrap();

        // Simulate crash right after compact snapshot rename before board.wal removal:
        // compact board.json to rev=2, then put back the old rev=2 board.wal.
        store.compact_board(board).unwrap();
        assert!(!wal_file.exists());
        fs::write(&wal_file, &saved_wal).unwrap();
        drop(store);

        let reopened = BoardStore::open(&socket);
        let snap = reopened.show(board, Some(10), false, true, None).unwrap();
        assert_eq!(snap.total_messages, 2);
        assert_eq!(snap.messages[0].read_by, ["jade"]);
        assert_eq!(snap.messages[1].summary, "New WAL post");

        // Next write cleans up the superseded WAL via compaction.
        reopened
            .post(
                board,
                BoardPostRequest {
                    from: "otter".into(),
                    session_id: None,
                    to: vec!["jade".into()],
                    reply_to: None,
                    refs: Vec::new(),
                    summary: "Post after superseded recovery".into(),
                    body: String::new(),
                },
            )
            .unwrap();
        assert!(!wal_file.exists());
    }

    #[test]
    fn passive_receipts_coalesce_across_8_concurrent_waiters_and_flush_durably() {
        use std::sync::{Arc, Barrier};

        let (dir, store) = temp_store();
        let socket = dir.path().join("daemon.sock");
        let store = Arc::new(store);
        let board = "ws-coalesce";

        // Seed base snapshot (post #1) then post #2 (@all) to WAL.
        store
            .post(
                board,
                BoardPostRequest {
                    from: "coordinator".into(),
                    session_id: None,
                    to: vec!["all".into()],
                    reply_to: None,
                    refs: Vec::new(),
                    summary: "seed".into(),
                    body: "seed".into(),
                },
            )
            .unwrap();
        let posted = store
            .post(
                board,
                BoardPostRequest {
                    from: "coordinator".into(),
                    session_id: None,
                    to: vec!["all".into()],
                    reply_to: None,
                    refs: Vec::new(),
                    summary: "broadcast".into(),
                    body: "wake all 8".into(),
                },
            )
            .unwrap();
        let seq = posted.message.seq;

        let barrier = Arc::new(Barrier::new(8));
        let mut handles = Vec::new();
        for idx in 0..8 {
            let st = Arc::clone(&store);
            let b = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                let req = BoardWaitRequest {
                    recipient: format!("agent{idx}"),
                    epoch: None,
                    after: Some(seq - 1),
                    timeout_secs: 5,
                    include_task: false,
                };
                b.wait();
                let res = st
                    .poll_wait(board, &req, None, seq - 1, 0)
                    .unwrap()
                    .expect("agent must receive broadcast");
                assert_eq!(res.messages.len(), 1);
                assert_eq!(res.messages[0].seq, seq);
                assert!(
                    res.messages[0]
                        .read_by
                        .iter()
                        .any(|r| r == &format!("agent{idx}"))
                );
            }));
        }
        for h in handles {
            h.join().unwrap();
        }

        // Wait for the short background flush window to commit the coalesced batch
        // (poll with a generous deadline so heavy CI load cannot make this flaky).
        let board_file = store.board_file(board).unwrap();
        let wal_file = store.wal_file(board).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let (replayed, wal_meta) = loop {
            let mut candidate = read_board_file(&board_file, board).unwrap();
            let meta = replay_wal_file(&wal_file, board, &mut candidate).unwrap();
            if candidate.messages[1].read_by.len() == 8 || Instant::now() >= deadline {
                break (candidate, meta);
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(replayed.messages[1].read_by.len(), 8);
        assert!(
            wal_meta.records <= 3,
            "expected 8 passive receipts to coalesce (post #2 + 1..2 receipt frames), got {} WAL records",
            wal_meta.records
        );

        // Also verify pending receipts flush synchronously with the next authoritative write.
        let p3 = store
            .post(
                board,
                BoardPostRequest {
                    from: "coordinator".into(),
                    session_id: None,
                    to: vec!["all".into()],
                    reply_to: None,
                    refs: Vec::new(),
                    summary: "round 2".into(),
                    body: "test piggyback flush".into(),
                },
            )
            .unwrap();
        let _ = store
            .poll_wait(
                board,
                &BoardWaitRequest {
                    recipient: "agent0".into(),
                    epoch: None,
                    after: Some(p3.message.seq - 1),
                    timeout_secs: 5,
                    include_task: false,
                },
                None,
                p3.message.seq - 1,
                0,
            )
            .unwrap()
            .unwrap();
        // Immediately post without sleeping; passive receipt for agent0 must flush durably.
        store
            .post(
                board,
                BoardPostRequest {
                    from: "coordinator".into(),
                    session_id: None,
                    to: vec!["all".into()],
                    reply_to: None,
                    refs: Vec::new(),
                    summary: "round 3".into(),
                    body: "flushes pending receipts".into(),
                },
            )
            .unwrap();
        // Drop store cleanly (flushing any remaining receipts) and verify replay.
        drop(store);
        let reopened = BoardStore::open(&socket);
        let snap = reopened.show(board, Some(10), false, false, None).unwrap();
        assert_eq!(snap.messages[1].read_by.len(), 8);
        assert_eq!(snap.messages[2].read_by, ["agent0"]);
    }

    #[test]
    fn in_flight_board_entry_is_never_evicted_at_max_boards() {
        let (_dir, store) = temp_store();
        let active = store.inner.get_or_create_entry("ws-active").unwrap();
        // Hold `active` (simulating an in-flight writer/flusher whose `state` lock is unlocked
        // during disk I/O) while saturating `boards` to MAX_BOARDS + 1.
        for i in 0..MAX_BOARDS {
            let _ = store
                .inner
                .get_or_create_entry(&format!("ws-idle-{i}"))
                .unwrap();
        }
        let again = store.inner.get_or_create_entry("ws-active").unwrap();
        assert!(
            Arc::ptr_eq(&active, &again),
            "in-flight BoardEntry must never be evicted while referenced"
        );
    }

    #[test]
    #[ignore]
    fn bench_fanout_all_post_and_8_concurrent_waiters() {
        use std::sync::{Arc, Barrier};
        use std::time::Instant;

        fn read_proc_io() -> (u64, u64) {
            let text = fs::read_to_string("/proc/self/io").unwrap_or_default();
            let mut wchar = 0u64;
            let mut syscw = 0u64;
            for line in text.lines() {
                if let Some(v) = line.strip_prefix("wchar: ") {
                    wchar = v.trim().parse().unwrap_or(0);
                } else if let Some(v) = line.strip_prefix("syscw: ") {
                    syscw = v.trim().parse().unwrap_or(0);
                }
            }
            (wchar, syscw)
        }

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();

        for msg_count in [100usize, 1_000usize] {
            let (_dir, store) = temp_store();
            let store = Arc::new(store);
            let board = "bench-board";
            let body = "x".repeat(512);
            for i in 1..=msg_count {
                store
                    .post(
                        board,
                        BoardPostRequest {
                            from: format!("agent{}", i % 8),
                            session_id: None,
                            to: vec!["all".into()],
                            reply_to: None,
                            refs: vec![format!("daemon/src/board.rs:{i}")],
                            summary: format!("status update #{i}"),
                            body: body.clone(),
                        },
                    )
                    .unwrap();
            }
            // Start each benchmark steady-state from a compacted board so WAL isn't mid-compaction.
            store.compact_board(board).unwrap();

            let runs = 5usize;
            let mut total_fanout_us = 0u128;
            let mut total_durable_us = 0u128;
            let mut total_fanout_wchar = 0u64;
            let mut total_durable_wchar = 0u64;
            let mut total_durable_syscw = 0u64;

            for run in 0..runs {
                let reqs: Vec<BoardWaitRequest> = (0..8)
                    .map(|idx| BoardWaitRequest {
                        recipient: format!("waiter{idx}"),
                        epoch: None,
                        after: None,
                        timeout_secs: 10,
                        include_task: false,
                    })
                    .collect();
                let latest = store
                    .show(board, Some(0), false, false, None)
                    .unwrap()
                    .latest_seq;
                let barrier = Arc::new(Barrier::new(9));
                let mut handles = Vec::new();
                for req in reqs {
                    let mut req = req;
                    req.after = Some(latest);
                    let (base, epoch, mut rx) = store.subscribe_wait(board, &req).unwrap();
                    let st = Arc::clone(&store);
                    let b = Arc::clone(&barrier);
                    let handle_rt = rt.handle().clone();
                    handles.push(std::thread::spawn(move || {
                        b.wait();
                        handle_rt.block_on(async {
                            let _ = rx.changed().await;
                        });
                        let res = st
                            .poll_wait(board, &req, None, base, epoch)
                            .unwrap()
                            .expect("waiter must receive @all post");
                        assert_eq!(res.messages.len(), 1);
                    }));
                }

                barrier.wait();
                let (w0, s0) = read_proc_io();
                let t0 = Instant::now();
                store
                    .post(
                        board,
                        BoardPostRequest {
                            from: "coordinator".into(),
                            session_id: None,
                            to: vec!["all".into()],
                            reply_to: None,
                            refs: vec!["daemon/src/board.rs:1".into()],
                            summary: format!("fanout round {run}"),
                            body: body.clone(),
                        },
                    )
                    .unwrap();
                for h in handles {
                    h.join().unwrap();
                }
                let fanout_elapsed = t0.elapsed();
                let (w_mid, _) = read_proc_io();
                store.flush_pending_receipts();
                let durable_elapsed = t0.elapsed();
                let (w1, s1) = read_proc_io();

                total_fanout_us += fanout_elapsed.as_micros();
                total_durable_us += durable_elapsed.as_micros();
                total_fanout_wchar += w_mid.saturating_sub(w0);
                total_durable_wchar += w1.saturating_sub(w0);
                total_durable_syscw += s1.saturating_sub(s0);
            }

            eprintln!(
                "BENCH msg_count={msg_count}: fanout_wall_ms={:.3} (with_receipt_flush_ms={:.3}) fanout_bytes={} durable_bytes={} durable_write_syscalls={}",
                (total_fanout_us as f64) / (runs as f64) / 1000.0,
                (total_durable_us as f64) / (runs as f64) / 1000.0,
                total_fanout_wchar / runs as u64,
                total_durable_wchar / runs as u64,
                total_durable_syscw / runs as u64
            );
        }
    }

    #[test]
    fn wait_timeout_constants_and_not_waiting_roster_and_unpicked_lifecycle() {
        assert_eq!(DEFAULT_WAIT_TIMEOUT_SECS, 300);
        assert_eq!(MAX_WAIT_TIMEOUT_SECS, 1800);
        let parsed: BoardWaitRequest = serde_json::from_str(r#"{"recipient":"codex"}"#).unwrap();
        assert_eq!(parsed.timeout_secs, 300);

        let (_dir, store) = temp_store();
        let board = "ws-roster-unpicked";
        let s1 = crate::SessionId::new_v4();
        let s2 = crate::SessionId::new_v4();
        let make_session = |id: crate::SessionId, handle: &str, cwd: &str| crate::SessionInfo {
            id,
            pid: 100,
            shell: PathBuf::from("/bin/sh"),
            args: Vec::new(),
            initial_cwd: PathBuf::from(cwd),
            size: crate::Size::default(),
            status: crate::Status::Running,
            revision: 1,
            cwd: Some(PathBuf::from(cwd)),
            capabilities: crate::SessionCapabilities::CURRENT,
            network: None,
            handle: Some(handle.into()),
            handle_manual: false,
            agent_active: false,
            workspace_id: Some(board.into()),
        };
        let sessions = vec![
            make_session(s1, "codex", "/repo/daemon"),
            make_session(s2, "claude", "/repo/core"),
        ];

        // `collect_members` populates `cwd` from SessionInfo without extra syscalls.
        let members = store.collect_members(board, &sessions);
        assert_eq!(members.len(), 2);
        assert_eq!(
            members
                .iter()
                .find(|m| m.handle == "codex")
                .unwrap()
                .cwd
                .as_deref(),
            Some("/repo/daemon")
        );

        // Neither codex nor claude is waiting: direct @claude + @ghost classifies both cleanly.
        let mut p1 = store
            .post_at(
                board,
                None,
                BoardPostRequest {
                    from: "codex".into(),
                    session_id: Some(s1.to_string()),
                    to: vec!["claude".into(), "ghost".into()],
                    reply_to: None,
                    refs: Vec::new(),
                    summary: "Check this".into(),
                    body: "Details".into(),
                },
                &sessions,
            )
            .unwrap();
        store.annotate_post_roster(board, &mut p1, &sessions);
        assert_eq!(p1.unknown_recipients, vec!["ghost"]);
        assert_eq!(p1.not_waiting_recipients, vec!["claude"]);
        assert!(p1.waiting_members.is_empty());

        // `@all` with zero waiting peers lists online non-author handles in not_waiting_recipients.
        let mut p_all = store
            .post_at(
                board,
                None,
                BoardPostRequest {
                    from: "codex".into(),
                    session_id: Some(s1.to_string()),
                    to: vec!["all".into()],
                    reply_to: None,
                    refs: Vec::new(),
                    summary: "Broadcast".into(),
                    body: String::new(),
                },
                &sessions,
            )
            .unwrap();
        store.annotate_post_roster(board, &mut p_all, &sessions);
        assert_eq!(p_all.not_waiting_recipients, vec!["claude"]);

        // Once claude parks on wait, neither @claude nor @all flags claude as not_waiting.
        let _guard = store.enter_waiter(board, "claude", Some(s2));
        let mut p2 = store
            .post_at(
                board,
                None,
                BoardPostRequest {
                    from: "codex".into(),
                    session_id: Some(s1.to_string()),
                    to: vec!["all".into()],
                    reply_to: None,
                    refs: Vec::new(),
                    summary: "Broadcast while listening".into(),
                    body: String::new(),
                },
                &sessions,
            )
            .unwrap();
        store.annotate_post_roster(board, &mut p2, &sessions);
        assert!(p2.not_waiting_recipients.is_empty());
        assert_eq!(p2.waiting_members, vec!["claude"]);

        // Unpicked escalation bumps summary `unpicked_count`, then clears when claude reads #1.
        let summary_rx = store.subscribe_summary();
        let epoch = store.board_epoch(board);
        assert!(store.check_unpicked_escalation(board, epoch, p1.message.seq, &["claude".into()]));
        assert!(summary_rx.has_changed().unwrap());
        let sums = store.collect_summaries(&sessions);
        let entry = sums.iter().find(|e| e.board_id == board).unwrap();
        assert_eq!(entry.unpicked_count, 1);

        // Reading #1 as claude clears unpicked_count back to 0.
        store
            .read_for(
                board,
                &BoardReadQuery {
                    seq: Some(p1.message.seq),
                    ..Default::default()
                },
                Some(("claude", Some(s2))),
            )
            .unwrap();
        let sums_after = store.collect_summaries(&sessions);
        let entry_after = sums_after.iter().find(|e| e.board_id == board).unwrap();
        assert_eq!(entry_after.unpicked_count, 0);
    }

    #[test]
    fn agent_session_id_is_rejected_on_destructive_ops_and_locked_task_mutations() {
        let (_dir, store) = temp_store();
        let board = "ws-guard";
        // Human sets a locked task and posts a message.
        store
            .task(
                board,
                BoardTaskOp {
                    to: Vec::new(),
                    remove: false,
                    body: Some("Protected task".into()),
                    actor: "human".into(),
                    session_id: None,
                    expect_rev: None,
                    lock: Some(true),
                    force: false,
                },
            )
            .unwrap();
        let msg = store
            .post(
                board,
                BoardPostRequest {
                    from: "human".into(),
                    session_id: None,
                    to: vec!["codex".into()],
                    reply_to: None,
                    refs: Vec::new(),
                    summary: "Keep me".into(),
                    body: "Important".into(),
                },
            )
            .unwrap()
            .message;

        let agent_sid = Some(crate::SessionId::new_v4().to_string());
        for action in [
            BoardControlAction::Clear { keep_locked: false },
            BoardControlAction::DeleteMessage { seq: msg.seq },
            BoardControlAction::Archive {
                label: None,
                keep_locked: false,
            },
            BoardControlAction::DeleteArchive {
                archive: "nonexistent".into(),
            },
        ] {
            let err = store
                .control(
                    board,
                    BoardControlOp {
                        action,
                        actor: "codex".into(),
                        session_id: agent_sid.clone(),
                        reason: None,
                    },
                )
                .unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        }

        // Agent PTY cannot --force, --unlock, or --rm a locked task.
        for op in [
            BoardTaskOp {
                to: Vec::new(),
                remove: false,
                body: Some("override".into()),
                actor: "codex".into(),
                session_id: agent_sid.clone(),
                expect_rev: None,
                lock: None,
                force: true,
            },
            BoardTaskOp {
                to: Vec::new(),
                remove: false,
                body: None,
                actor: "codex".into(),
                session_id: agent_sid.clone(),
                expect_rev: None,
                lock: Some(false),
                force: false,
            },
            BoardTaskOp {
                to: Vec::new(),
                remove: true,
                body: None,
                actor: "codex".into(),
                session_id: agent_sid,
                expect_rev: None,
                lock: None,
                force: false,
            },
        ] {
            let err = store.task(board, op).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        }
    }
}
