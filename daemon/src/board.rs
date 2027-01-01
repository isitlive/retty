//! Workspace-scoped, single-writer Blackboard engine for multi-agent collaboration.
//!
//! Each workspace owns one active board under `<socket>.boards/<board_id>/board.json`
//! plus immutable snapshots under `archives/`. All writes flow through [`BoardStore`]
//! via atomic temp-file + `fsync` + rename + parent-dir `fsync`. Corrupted `board.json`
//! files enter `corrupt_blocked` and refuse mutations without overwriting original bytes.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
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
pub const DEFAULT_MAX_ROUNDS: u32 = 10;
pub const DEFAULT_SHOW_TAIL: usize = 10;
pub const DEFAULT_READ_LIMIT: usize = 20;
pub const MAX_QUERY_LIMIT: usize = 100;
pub const DEFAULT_WAIT_TIMEOUT_SECS: u64 = 60;
pub const MAX_WAIT_TIMEOUT_SECS: u64 = 600;

const BOARD_SCHEMA_VERSION: u32 = 2;
const MAX_BOARD_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_BOARD_SERIALIZED_BYTES: usize = 12 * 1024 * 1024;
const MAX_SYSTEM_AUDIT_HEADROOM: usize = 128;
const MAX_REASON_BYTES: usize = 160;
const MAX_SEARCH_TEXT_BYTES: usize = 512;
const MAX_SEARCH_TERMS: usize = 16;
const MAX_WAIT_BATCH_MESSAGES: usize = 50;
const MAX_WAIT_BATCH_BYTES: usize = 2 * 1024 * 1024;
const SNIPPET_MAX_CHARS: usize = 180;

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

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

    fn record_read(&mut self, reader: Reader<'_>) -> io::Result<Option<String>> {
        if self.read_by_member(reader) {
            return Ok(None);
        }
        let Some(address) = self.addressed_as(reader).map(str::to_owned) else {
            return Ok(None);
        };
        if self.read_by.len() >= MAX_READERS_PER_MESSAGE {
            return Err(io::Error::new(
                io::ErrorKind::ResourceBusy,
                format!("message #{} has reached its read receipt limit", self.seq),
            ));
        }
        if let Some(id) = reader.session {
            self.read_sessions.insert(self.read_by.len(), id);
        }
        self.read_by.push(address.clone());
        Ok(Some(address))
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<BoardMemberStatus>,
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
    pub agent_rounds: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_rounds: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round_warning: Option<String>,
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
    pub active_members: Vec<String>,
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
    pub agent_rounds: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round_warning: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unknown_recipients: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_members: Vec<String>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round_warning: Option<String>,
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
    SetMaxRounds {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_rounds: Option<u32>,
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
    pub max_rounds: Option<u32>,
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
    #[serde(default = "default_max_rounds")]
    max_rounds: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    task: Option<BoardTask>,
    /// Last task update in the same cursor space as posts. Silent edits use
    /// a cursor too, so a listener can catch up after a gap between waits.
    task_seq: u64,
    #[serde(default)]
    messages: Vec<BoardMessage>,
}

fn default_max_rounds() -> Option<u32> {
    Some(DEFAULT_MAX_ROUNDS)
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
            max_rounds: Some(DEFAULT_MAX_ROUNDS),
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
            round_warning: self.round_warning(),
        })
    }

    fn agent_rounds(&self) -> u32 {
        let mut rounds = 0;
        for post in self.messages.iter().rev() {
            if post.to.is_empty() {
                if post
                    .refs
                    .iter()
                    .any(|r| matches!(r.as_str(), "lifecycle:resumed" | "lifecycle:done"))
                {
                    break;
                }
                continue;
            }
            if post.from.eq_ignore_ascii_case("human") {
                break;
            }
            rounds += 1;
        }
        rounds
    }

    fn round_warning(&self) -> Option<String> {
        let limit = self.max_rounds?;
        if limit == 0 {
            return None;
        }
        let rounds = self.agent_rounds();
        if rounds >= limit {
            Some(format!(
                "round guardrail reached ({rounds}/{limit} consecutive posts without human input); consider posting --to human for a check-in"
            ))
        } else {
            None
        }
    }

    fn append_system(&mut self, ev: SystemEvent<'_>) -> io::Result<u64> {
        check_summary(&ev.summary)?;
        let cap = if ev.bypass_cap {
            MAX_MESSAGES_PER_BOARD + MAX_SYSTEM_AUDIT_HEADROOM + 128
        } else {
            MAX_MESSAGES_PER_BOARD + MAX_SYSTEM_AUDIT_HEADROOM
        };
        if self.messages.len() >= cap {
            return Err(io::Error::new(
                io::ErrorKind::ResourceBusy,
                "board reached maximum audit capacity; run 'retty board clear' or 'retty board archive' to start fresh",
            ));
        }
        let seq = self.next_seq;
        self.next_seq += 1;
        self.board_rev += 1;
        self.updated_at = ev.now;
        self.messages.push(BoardMessage {
            seq,
            ts: ev.now,
            from: ev.actor.to_owned(),
            session_id: ev.session_id,
            to: Vec::new(),
            recipient_sessions: BTreeMap::new(),
            reply_to: None,
            refs: ev.refs,
            summary: ev.summary,
            body: String::new(),
            read_by: Vec::new(),
            read_sessions: BTreeMap::new(),
        });
        Ok(seq)
    }
}

struct SystemEvent<'a> {
    now: u64,
    actor: &'a str,
    session_id: Option<String>,
    refs: Vec<String>,
    summary: String,
    bypass_cap: bool,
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

type LiveSender = watch::Sender<(u64, BoardChange)>;

struct BoardSlot {
    data: PersistedBoard,
    corrupt_blocked: bool,
    persisted_on_disk: bool,
    changed: watch::Sender<u64>,
    // Presence never enters the persisted board, audit log or archived snapshots.
    reports: HashMap<crate::SessionId, BoardMemberStatus>,
    live: LiveSender,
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
}

fn live_member_of(session: &crate::SessionInfo, board_id: &str) -> bool {
    session.status == crate::Status::Running
        && session.workspace_id.as_deref().unwrap_or("default") == board_id
}

fn notify_live(live: &LiveSender, change: BoardChange) {
    live.send_modify(|(revision, last)| {
        *revision = revision.wrapping_add(1);
        *last = change;
    });
}

fn notify_members(live: &LiveSender) {
    // The server populates the roster from the current PTYs when delivering.
    notify_live(live, BoardChange::Members(Vec::new()));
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

pub(crate) struct BoardStore {
    root: Option<PathBuf>,
    boards: Mutex<HashMap<String, BoardSlot>>,
    waiters: WaiterCounts,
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
    live: Option<LiveSender>,
}

impl Drop for WaiterGuard {
    fn drop(&mut self) {
        let mut map = self.waiters.lock().unwrap();
        if let Some(sub) = map.get_mut(&self.key) {
            if sub.count <= 1 {
                map.remove(&self.key);
                if let Some(live) = &self.live {
                    notify_members(live);
                }
            } else {
                sub.count -= 1;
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
    let bytes = serde_json::to_vec_pretty(board)?;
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
        return !msg.to.is_empty();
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

impl BoardStore {
    pub(crate) fn disabled() -> Self {
        Self {
            root: None,
            boards: Mutex::new(HashMap::new()),
            waiters: std::sync::Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub(crate) fn open(socket: &Path) -> Self {
        Self {
            root: Some(socket.with_added_extension("boards")),
            boards: Mutex::new(HashMap::new()),
            waiters: std::sync::Arc::new(Mutex::new(HashMap::new())),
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
        let live = if reserved {
            None
        } else {
            self.boards
                .lock()
                .unwrap()
                .get(board_id)
                .map(|slot| slot.live.clone())
        };
        {
            let mut map = self.waiters.lock().unwrap();
            let sub = map.entry(key.clone()).or_default();
            sub.count += 1;
            if sub.count == 1
                && let Some(live) = &live
            {
                notify_members(live);
            }
        }
        WaiterGuard {
            waiters: std::sync::Arc::clone(&self.waiters),
            key,
            live,
        }
    }

    pub(crate) fn subscribe_live(
        &self,
        board_id: &str,
    ) -> io::Result<watch::Receiver<(u64, BoardChange)>> {
        let mut map = self.boards.lock().unwrap();
        let slot = self.ensure_loaded(&mut map, board_id, false)?;
        Self::reject_if_corrupt(board_id, slot)?;
        Ok(slot.live.subscribe())
    }

    /// The holder owns the membership list. Only look up a closing PTY's
    /// workspace when a board has been opened on this core.
    pub(crate) fn has_open_boards(&self) -> bool {
        !self.boards.try_lock().is_ok_and(|boards| boards.is_empty())
    }

    pub(crate) fn terminal_changed(
        &self,
        workspace: Option<&str>,
        closed: Option<crate::SessionId>,
    ) {
        let mut boards = self.boards.lock().unwrap();
        for (board, slot) in boards.iter_mut() {
            let had_report = closed.is_some_and(|id| slot.reports.remove(&id).is_some());
            if had_report || workspace == Some(board.as_str()) {
                notify_members(&slot.live);
            }
        }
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
            let mut map = self.boards.lock().unwrap();
            let slot = self.ensure_loaded(&mut map, board_id, false)?;
            Self::reject_if_corrupt(board_id, slot)?;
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
        let boards = self.boards.lock().unwrap();
        self.redirect_waiters(board_id, id, name);
        if let Some(slot) = boards.get(board_id) {
            notify_members(&slot.live);
        }
    }

    pub(crate) fn report_status(
        &self,
        board_id: &str,
        session_id: crate::SessionId,
        handle: String,
        renamed: bool,
        status: Option<BoardMemberStatus>,
    ) -> io::Result<BoardMember> {
        let mut map = self.boards.lock().unwrap();
        let slot = self.ensure_loaded(&mut map, board_id, false)?;
        Self::reject_if_corrupt(board_id, slot)?;
        if renamed {
            self.redirect_waiters(board_id, session_id, &handle);
        }
        if renamed || slot.reports.get(&session_id) != status.as_ref() {
            match &status {
                Some(report) => {
                    slot.reports.insert(session_id, report.clone());
                }
                None => {
                    slot.reports.remove(&session_id);
                }
            }
            notify_members(&slot.live);
        }
        let waiting = {
            let waiters = self.waiters.lock().unwrap();
            waiters.contains_key(&(board_id.to_owned(), WaitTarget::Session(session_id)))
                || waiters.contains_key(&(board_id.to_owned(), WaitTarget::Address(handle.clone())))
        };
        Ok(BoardMember {
            handle,
            session_id: Some(session_id.to_string()),
            online: true,
            waiting,
            status,
        })
    }

    pub(crate) fn collect_members(
        &self,
        board_id: &str,
        sessions: &[crate::protocol::SessionInfo],
    ) -> Vec<BoardMember> {
        let waiting_set: HashSet<WaitTarget> = {
            let map = self.waiters.lock().unwrap();
            map.iter()
                .filter(|((b, _), sub)| b == board_id && sub.count > 0)
                .map(|((_, h), _)| h.clone())
                .collect()
        };
        let mut map = self.boards.lock().unwrap();
        let reports = map.get_mut(board_id).map(|slot| &mut slot.reports);
        let mut by_handle: BTreeMap<String, BoardMember> = BTreeMap::new();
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
            by_handle.insert(
                key,
                BoardMember {
                    handle: handle.to_owned(),
                    session_id: Some(info.id.to_string()),
                    waiting,
                    online: true,
                    status: reports.as_ref().and_then(|r| r.get(&info.id)).cloned(),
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
        drop(map);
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
        (result.unknown_recipients, result.active_members) =
            self.delivery_roster(board_id, &result.message, sessions);
    }

    fn delivery_roster(
        &self,
        board_id: &str,
        message: &BoardMessage,
        sessions: &[crate::SessionInfo],
    ) -> (Vec<String>, Vec<String>) {
        let active: Vec<_> = self
            .collect_members(board_id, sessions)
            .into_iter()
            .map(|m| m.handle)
            .collect();
        let unknown = message
            .to
            .iter()
            .filter(|target| {
                !matches!(target.as_str(), BROADCAST_RECIPIENT | "human")
                    && !target.eq_ignore_ascii_case(&message.from)
                    && !active.iter().any(|name| name.eq_ignore_ascii_case(target))
            })
            .cloned()
            .collect();
        (unknown, active)
    }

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

    fn archives_dir(&self, board_id: &str) -> io::Result<PathBuf> {
        Ok(self.board_dir(board_id)?.join("archives"))
    }

    fn list_archives(&self, board_id: &str) -> Vec<String> {
        let Ok(dir) = self.archives_dir(board_id) else {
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

    fn ensure_loaded<'a>(
        &self,
        map: &'a mut HashMap<String, BoardSlot>,
        board_id: &str,
        for_write: bool,
    ) -> io::Result<&'a mut BoardSlot> {
        check_board_id(board_id)?;
        if let Some(existing) = map.get_mut(board_id) {
            // Re-check previously corrupted board.json so operator repair recovers without restart.
            if existing.corrupt_blocked {
                let file = self.board_file(board_id)?;
                match fs::symlink_metadata(&file) {
                    Ok(_) => match read_board_file(&file, board_id) {
                        Ok(board) => {
                            existing.data = board;
                            existing.corrupt_blocked = false;
                            existing.persisted_on_disk = true;
                        }
                        Err(e) if e.kind() == io::ErrorKind::Unsupported => return Err(e),
                        Err(_) => {}
                    },
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {
                        existing.data = PersistedBoard::empty(board_id, now_ms());
                        existing.corrupt_blocked = false;
                        existing.persisted_on_disk = false;
                    }
                    Err(_) => {}
                }
            }
            return Ok(map.get_mut(board_id).unwrap());
        }

        if map.len() >= MAX_BOARDS {
            map.retain(|_, slot| {
                !slot.reports.is_empty()
                    || slot.changed.receiver_count() > 0
                    || slot.live.receiver_count() > 0
            });
        }
        let file = self.board_file(board_id)?;
        let (data, corrupt_blocked, persisted_on_disk) = match fs::symlink_metadata(&file) {
            Ok(_) => match read_board_file(&file, board_id) {
                Ok(board) => (board, false, true),
                Err(e) if e.kind() == io::ErrorKind::Unsupported => return Err(e),
                Err(_) => (PersistedBoard::empty(board_id, now_ms()), true, true),
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if for_write && self.count_disk_boards() >= MAX_BOARDS {
                    return Err(io::Error::new(
                        io::ErrorKind::ResourceBusy,
                        format!("maximum of {MAX_BOARDS} boards reached on disk"),
                    ));
                }
                (PersistedBoard::empty(board_id, now_ms()), false, false)
            }
            Err(_) => (PersistedBoard::empty(board_id, now_ms()), true, true),
        };
        let initial_rev = data.board_rev;
        map.insert(
            board_id.to_owned(),
            BoardSlot {
                data,
                corrupt_blocked,
                persisted_on_disk,
                changed: watch::channel(initial_rev).0,
                live: watch::channel((initial_rev, BoardChange::Refresh)).0,
                reports: HashMap::new(),
            },
        );
        Ok(map.get_mut(board_id).unwrap())
    }

    fn commit_board(
        &self,
        board_id: &str,
        slot: &mut BoardSlot,
        next: PersistedBoard,
    ) -> io::Result<()> {
        self.commit_change(board_id, slot, next, BoardChange::Refresh)
    }

    fn commit_change(
        &self,
        board_id: &str,
        slot: &mut BoardSlot,
        next: PersistedBoard,
        change: BoardChange,
    ) -> io::Result<()> {
        let bytes = serialize_bounded_board(&next)?;
        let file = self.board_file(board_id)?;
        write_atomic_bytes(&file, &bytes)?;
        let wake_waiters = next.next_seq != slot.data.next_seq
            || next.lifecycle != slot.data.lifecycle
            || next.epoch != slot.data.epoch;
        if slot.data.epoch != next.epoch {
            slot.reports.clear();
        }
        slot.data = next;
        slot.persisted_on_disk = true;
        if wake_waiters {
            let _ = slot.changed.send(slot.data.board_rev);
        }
        notify_live(&slot.live, change);
        Ok(())
    }

    fn reject_if_corrupt(board_id: &str, slot: &BoardSlot) -> io::Result<()> {
        if slot.corrupt_blocked {
            return Err(invalid_data(format!(
                "board '{board_id}' storage (board.json) is corrupted; refusing to overwrite"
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
        let archived_board;
        let board: &PersistedBoard;
        let live_revision;
        let mut map = self.boards.lock().unwrap();
        if let Some(archive_id) = archive {
            archived_board = self.load_archive(board_id, archive_id)?;
            board = &archived_board;
            live_revision = 0;
        } else {
            let slot = self.ensure_loaded(&mut map, board_id, false)?;
            Self::reject_if_corrupt(board_id, slot)?;
            board = &slot.data;
            live_revision = slot.live.borrow().0;
        }
        let archive_owned = archive.map(str::to_owned);
        let tail = if task_only {
            0
        } else {
            tail.unwrap_or(DEFAULT_SHOW_TAIL).min(MAX_QUERY_LIMIT)
        };
        let start = board.messages.len().saturating_sub(tail);
        let messages = board.messages[start..]
            .iter()
            .map(|m| BoardMessageView::from_message(m, full))
            .collect();
        Ok(BoardSnapshot {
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
            archive: archive_owned,
            lifecycle: board.lifecycle,
            latest_seq: board.latest_seq(),
            total_messages: board.messages.len(),
            agent_rounds: board.agent_rounds(),
            max_rounds: board.max_rounds,
            round_warning: board.round_warning(),
            task: board.task.clone(),
            messages,
            archives: self.list_archives(board_id),
            members: Vec::new(),
        })
    }

    #[cfg(test)]
    fn read(&self, board_id: &str, query: &BoardReadQuery) -> io::Result<BoardReadResult> {
        self.read_for(board_id, query, None)
    }

    pub(crate) fn read_for(
        &self,
        board_id: &str,
        query: &BoardReadQuery,
        session: Option<crate::SessionId>,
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
        let board: &PersistedBoard;
        let mut map = self.boards.lock().unwrap();
        if let Some(archive_id) = query.archive.as_deref() {
            archived_board = self.load_archive(board_id, archive_id)?;
            board = &archived_board;
        } else {
            let slot = self.ensure_loaded(&mut map, board_id, false)?;
            Self::reject_if_corrupt(board_id, slot)?;
            board = &slot.data;
        }

        let limit = query
            .limit
            .unwrap_or(DEFAULT_READ_LIMIT)
            .clamp(1, MAX_QUERY_LIMIT);
        let include_body = !query.index_only;

        if query.unread_only && query.inbox_for.is_none() {
            return Err(invalid_input("--unread requires an inbox"));
        }
        if let Some(reader) = &query.inbox_for {
            check_reader(reader)?;
            if query.seq.is_some() || query.range.is_some() || query.chain.is_some() || query.task {
                return Err(invalid_input(
                    "inbox supports --before or --after pagination only",
                ));
            }
            let identity = Reader {
                name: reader,
                session,
            };
            let matches: Vec<_> = board
                .messages
                .iter()
                .filter(|m| {
                    m.addressed_as(identity).is_some()
                        && (!query.unread_only || !m.read_by_member(identity))
                })
                .collect();
            let total_messages = matches.len();
            let window: Vec<_> = matches
                .into_iter()
                .filter(|m| {
                    query.before.is_none_or(|n| m.seq < n) && query.after.is_none_or(|n| m.seq > n)
                })
                .collect();
            let skip = if query.after.is_some() {
                0
            } else {
                window.len().saturating_sub(limit)
            };
            return Ok(BoardReadResult {
                board_id: board.id.clone(),
                epoch: board.epoch,
                archive: query.archive.clone(),
                lifecycle: board.lifecycle,
                latest_seq: board.latest_seq(),
                total_messages,
                has_more: window.len() > limit,
                task: None,
                messages: window
                    .into_iter()
                    .skip(skip)
                    .take(limit)
                    .map(|m| BoardMessageView::from_message(m, include_body))
                    .collect(),
            });
        }

        if query.task {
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

        let (selected, has_more): (Vec<&BoardMessage>, bool) = if let Some(seq) = query.seq {
            let msg = board
                .messages
                .iter()
                .find(|m| m.seq == seq)
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::NotFound, format!("message #{seq} not found"))
                })?;
            (vec![msg], false)
        } else if let Some((start, end)) = query.range {
            if start == 0 || end < start {
                return Err(invalid_input(
                    "invalid range: expected START..END with 1 <= START <= END",
                ));
            }
            let matching: Vec<&BoardMessage> = board
                .messages
                .iter()
                .filter(|m| m.seq >= start && m.seq <= end)
                .collect();
            let more = matching.len() > limit;
            (matching.into_iter().take(limit).collect(), more)
        } else if let Some(before) = query.before {
            let matching: Vec<&BoardMessage> =
                board.messages.iter().filter(|m| m.seq < before).collect();
            let more = matching.len() > limit;
            let skip = matching.len().saturating_sub(limit);
            (matching.into_iter().skip(skip).collect(), more)
        } else if let Some(after) = query.after {
            let matching: Vec<&BoardMessage> =
                board.messages.iter().filter(|m| m.seq > after).collect();
            let more = matching.len() > limit;
            (matching.into_iter().take(limit).collect(), more)
        } else if let Some(target) = query.chain {
            let seqs = collect_chain_seqs(&board.messages, target)?;
            let matching: Vec<&BoardMessage> = board
                .messages
                .iter()
                .filter(|m| seqs.contains(&m.seq))
                .collect();
            let more = matching.len() > limit;
            (matching.into_iter().take(limit).collect(), more)
        } else {
            let more = board.messages.len() > limit;
            let skip = board.messages.len().saturating_sub(limit);
            (board.messages.iter().skip(skip).collect(), more)
        };

        Ok(BoardReadResult {
            board_id: board.id.clone(),
            epoch: board.epoch,
            archive: query.archive.clone(),
            lifecycle: board.lifecycle,
            latest_seq: board.latest_seq(),
            total_messages: board.messages.len(),
            has_more,
            task: None,
            messages: selected
                .into_iter()
                .map(|m| BoardMessageView::from_message(m, include_body))
                .collect(),
        })
    }

    pub(crate) fn search(
        &self,
        board_id: &str,
        query: &BoardSearchQuery,
    ) -> io::Result<BoardSearchResult> {
        check_search_text(&query.text)?;
        let archived_board;
        let board: &PersistedBoard;
        let mut map = self.boards.lock().unwrap();
        if let Some(archive_id) = query.archive.as_deref() {
            archived_board = self.load_archive(board_id, archive_id)?;
            board = &archived_board;
        } else {
            let slot = self.ensure_loaded(&mut map, board_id, false)?;
            Self::reject_if_corrupt(board_id, slot)?;
            board = &slot.data;
        }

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
        let mut map = self.boards.lock().unwrap();
        let slot = self.ensure_loaded(&mut map, board_id, true)?;
        Self::reject_if_corrupt(board_id, slot)?;
        slot.check_epoch(expect_epoch)?;
        let current = slot.data.task.as_ref();
        let revision = current.map_or(0, |task| task.rev);
        if let Some(expected) = op.expect_rev
            && expected != revision
        {
            return Err(io::Error::new(
                io::ErrorKind::ResourceBusy,
                format!("task revision conflict: expected rev {expected}, current rev {revision}"),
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
        if changed && current.is_some_and(|task| task.locked) && !op.force && op.lock != Some(false)
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("task is locked (rev {revision}); pass --unlock or --force to modify"),
            ));
        }
        let mut dispatch = None;
        if changed || !op.to.is_empty() {
            let now = now_ms();
            let mut next = slot.data.clone();
            if op.remove {
                next.task = None;
            } else if changed {
                // Board revisions survive remove/recreate and avoid accepting a
                // stale draft for a different task with the same display text.
                next.task = Some(BoardTask {
                    body: op
                        .body
                        .or_else(|| current.map(|task| task.body.clone()))
                        .ok_or_else(|| invalid_input("missing task"))?,
                    rev: next.board_rev + 1,
                    updated_by: op.actor.clone(),
                    session_id: op.session_id.clone(),
                    updated_at: now,
                    locked: op
                        .lock
                        .unwrap_or_else(|| current.is_some_and(|task| task.locked)),
                });
            }
            if changed {
                next.task_seq = next.next_seq;
            }
            if op.to.is_empty() {
                next.next_seq += 1;
                next.board_rev += 1;
                next.updated_at = now;
            } else {
                let task = next
                    .task
                    .as_ref()
                    .ok_or_else(|| invalid_input("no task to dispatch"))?;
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
                dispatch = Some(Self::append_post(&mut next, post, sessions, now)?);
            }
            self.commit_board(board_id, slot, next)?;
        }
        let mut result = BoardTaskResult {
            board_id: slot.data.id.clone(),
            removed: op.remove,
            task: slot.data.task.clone(),
            posted_seq: dispatch.as_ref().map(|post| post.seq),
            board_rev: slot.data.board_rev,
            unknown_recipients: Vec::new(),
            active_members: Vec::new(),
        };
        drop(map);
        if let Some(post) = dispatch {
            (result.unknown_recipients, result.active_members) =
                self.delivery_roster(board_id, &post, sessions);
        }
        Ok(result)
    }

    fn append_post(
        next: &mut PersistedBoard,
        mut post: BoardPostRequest,
        sessions: &[crate::SessionInfo],
        now: u64,
    ) -> io::Result<BoardMessage> {
        let board_id = next.id.as_str();
        post.from = crate::handles::normalize_handle_token(&post.from).map_err(invalid_input)?;
        check_reader(&post.from)?;
        check_session_id(&post.session_id)?;
        if post.to.is_empty() || post.to.len() > MAX_TO_RECIPIENTS {
            return Err(invalid_input(format!(
                "expected 1..={MAX_TO_RECIPIENTS} --to recipients"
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

        if next.lifecycle == BoardLifecycle::Done {
            return Err(io::Error::new(
                io::ErrorKind::ResourceBusy,
                "board is marked done; run 'retty board resume' or 'retty board archive' first",
            ));
        }
        if next.messages.len() >= MAX_MESSAGES_PER_BOARD {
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
            if !next.messages.iter().any(|m| m.seq == seq) {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("referenced message #{seq} not found"),
                ));
            }
        }

        if let Some(reply) = post.reply_to {
            let target = next
                .messages
                .iter_mut()
                .find(|m| m.seq == reply)
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        format!("reply target #{reply} not found"),
                    )
                })?;
            target.record_read(Reader {
                name: &post.from,
                session: member_session(sessions, board_id, &post.from),
            })?;
        }
        let seq = next.next_seq;
        next.next_seq += 1;
        next.board_rev += 1;
        next.updated_at = now;
        let msg = BoardMessage {
            seq,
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
        next.messages.push(msg.clone());
        Ok(msg)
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
        let mut map = self.boards.lock().unwrap();
        let slot = self.ensure_loaded(&mut map, board_id, true)?;
        Self::reject_if_corrupt(board_id, slot)?;
        slot.check_epoch(expect_epoch)?;
        let mut next = slot.data.clone();
        let msg = Self::append_post(&mut next, post, sessions, now_ms())?;
        self.commit_board(board_id, slot, next)?;

        Ok(BoardPostedResult {
            board_id: slot.data.id.clone(),
            message: msg,
            lifecycle: slot.data.lifecycle,
            agent_rounds: slot.data.agent_rounds(),
            round_warning: slot.data.round_warning(),
            unknown_recipients: Vec::new(),
            active_members: Vec::new(),
        })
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
        let mut map = self.boards.lock().unwrap();
        let slot = self.ensure_loaded(&mut map, board_id, true)?;
        Self::reject_if_corrupt(board_id, slot)?;
        slot.check_epoch(Some(epoch))?;
        let mut wanted: HashSet<_> = seqs.iter().copied().collect();
        let identity = Reader {
            name: reader,
            session,
        };
        let mut receipts = Vec::new();
        let mut next = slot.data.clone();
        let mut updated = Vec::new();
        for msg in &mut next.messages {
            if wanted.remove(&msg.seq)
                && let Some(address) = msg.record_read(identity)?
            {
                receipts.push((msg.seq, address, msg.read_by.len()));
                updated.push(msg.seq);
            }
        }
        if !wanted.is_empty() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "message not found"));
        }
        if !updated.is_empty() {
            next.board_rev = next.board_rev.saturating_add(1);
            self.commit_change(board_id, slot, next, BoardChange::Receipts(receipts))?;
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
        let reason_suffix = check_reason(&op.reason)?
            .map(|s| format!(": {s}"))
            .unwrap_or_default();

        let mut map = self.boards.lock().unwrap();
        let slot = self.ensure_loaded(&mut map, board_id, true)?;
        Self::reject_if_corrupt(board_id, slot)?;
        slot.check_epoch(expect_epoch)?;

        let now = now_ms();
        let mut archived_id = None;
        match op.action {
            BoardControlAction::Pause => {
                if slot.data.lifecycle == BoardLifecycle::Paused && reason_suffix.is_empty() {
                    return Ok(BoardControlResult {
                        board_id: slot.data.id.clone(),
                        lifecycle: slot.data.lifecycle,
                        latest_seq: slot.data.latest_seq(),
                        max_rounds: slot.data.max_rounds,
                        archived_id: None,
                    });
                }
                let mut next = slot.data.clone();
                next.lifecycle = BoardLifecycle::Paused;
                next.append_system(SystemEvent {
                    now,
                    actor: &op.actor,
                    session_id: op.session_id,
                    refs: vec!["lifecycle:paused".to_owned()],
                    summary: format!("board paused{reason_suffix}"),
                    bypass_cap: true,
                })?;
                self.commit_board(board_id, slot, next)?;
            }
            BoardControlAction::Resume => {
                if slot.data.lifecycle == BoardLifecycle::Active && reason_suffix.is_empty() {
                    return Ok(BoardControlResult {
                        board_id: slot.data.id.clone(),
                        lifecycle: slot.data.lifecycle,
                        latest_seq: slot.data.latest_seq(),
                        max_rounds: slot.data.max_rounds,
                        archived_id: None,
                    });
                }
                let mut next = slot.data.clone();
                next.lifecycle = BoardLifecycle::Active;
                next.append_system(SystemEvent {
                    now,
                    actor: &op.actor,
                    session_id: op.session_id,
                    refs: vec!["lifecycle:resumed".to_owned()],
                    summary: format!("board resumed{reason_suffix}"),
                    bypass_cap: true,
                })?;
                self.commit_board(board_id, slot, next)?;
            }
            BoardControlAction::Done => {
                if slot.data.lifecycle == BoardLifecycle::Done && reason_suffix.is_empty() {
                    return Ok(BoardControlResult {
                        board_id: slot.data.id.clone(),
                        lifecycle: slot.data.lifecycle,
                        latest_seq: slot.data.latest_seq(),
                        max_rounds: slot.data.max_rounds,
                        archived_id: None,
                    });
                }
                let mut next = slot.data.clone();
                next.lifecycle = BoardLifecycle::Done;
                next.append_system(SystemEvent {
                    now,
                    actor: &op.actor,
                    session_id: op.session_id,
                    refs: vec!["lifecycle:done".to_owned()],
                    summary: format!("board marked done{reason_suffix}"),
                    bypass_cap: true,
                })?;
                self.commit_board(board_id, slot, next)?;
            }
            BoardControlAction::Clear { keep_locked } => {
                let mut fresh = PersistedBoard::empty(board_id, now);
                fresh.epoch = slot.data.epoch.saturating_add(1);
                fresh.board_rev = slot.data.board_rev.saturating_add(1);
                fresh.max_rounds = slot.data.max_rounds;
                if keep_locked {
                    copy_locked_task(&slot.data, &mut fresh);
                }
                self.commit_board(board_id, slot, fresh)?;
            }
            BoardControlAction::DeleteMessage { seq } => {
                let Some(pos) = slot.data.messages.iter().position(|m| m.seq == seq) else {
                    return Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        format!("message #{seq} not found"),
                    ));
                };
                let mut next = slot.data.clone();
                next.messages.remove(pos);
                next.board_rev = next.board_rev.saturating_add(1);
                next.updated_at = now;
                self.commit_board(board_id, slot, next)?;
            }
            BoardControlAction::SetMaxRounds { max_rounds } => {
                let mut next = slot.data.clone();
                let normalized = max_rounds.filter(|&n| n > 0);
                next.max_rounds = normalized;
                let desc = match normalized {
                    Some(n) => format!("round guardrail set to {n}"),
                    None => "round guardrail disabled".to_owned(),
                };
                next.append_system(SystemEvent {
                    now,
                    actor: &op.actor,
                    session_id: op.session_id,
                    refs: vec!["config:max_rounds".to_owned()],
                    summary: desc,
                    bypass_cap: false,
                })?;
                self.commit_board(board_id, slot, next)?;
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
                let snapshot_bytes = serialize_bounded_board(&slot.data)?;
                let archives_dir = self.archives_dir(board_id)?;
                let archive_name =
                    write_immutable_archive(&archives_dir, &base_name, &snapshot_bytes)?;

                let mut fresh = PersistedBoard::empty(board_id, now);
                fresh.epoch = slot.data.epoch.saturating_add(1);
                fresh.board_rev = slot.data.board_rev.saturating_add(1);
                fresh.max_rounds = slot.data.max_rounds;
                if keep_locked {
                    copy_locked_task(&slot.data, &mut fresh);
                }
                self.commit_board(board_id, slot, fresh)?;
                archived_id = Some(archive_name);
            }
            BoardControlAction::DeleteArchive { archive } => {
                check_archive_id(&archive)?;
                let archives_dir = self.archives_dir(board_id)?;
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
                notify_live(&slot.live, BoardChange::Refresh);
            }
            BoardControlAction::SetHandle {
                target_session_id,
                handle,
            } => {
                // This operation validates the epoch before the holder changes
                // the PTY. A failed holder request must never change the roster.
                target_session_id
                    .parse::<crate::SessionId>()
                    .map_err(|_| invalid_input("invalid session_id"))?;
                crate::handles::normalize_handle(&handle).map_err(invalid_input)?;
            }
        }

        Ok(BoardControlResult {
            board_id: slot.data.id.clone(),
            lifecycle: slot.data.lifecycle,
            latest_seq: slot.data.latest_seq(),
            max_rounds: slot.data.max_rounds,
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
        let mut map = self.boards.lock().unwrap();
        let slot = self.ensure_loaded(&mut map, board_id, false)?;
        Self::reject_if_corrupt(board_id, slot)?;
        let baseline = req.after.unwrap_or_else(|| slot.data.latest_seq());
        Ok((
            baseline,
            req.epoch.unwrap_or(slot.data.epoch),
            slot.changed.subscribe(),
        ))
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
        let mut map = self.boards.lock().unwrap();
        let slot = self.ensure_loaded(&mut map, board_id, false)?;
        Self::reject_if_corrupt(board_id, slot)?;
        let board = &slot.data;

        let latest_seq = board.latest_seq();
        if let Some(reset) = board.reset_for_wait(baseline, baseline_epoch) {
            return Ok(Some(reset));
        }

        let mut messages: Vec<BoardMessage> = Vec::new();
        let mut batch_bytes = 0usize;
        let mut has_more = false;
        let mut delivered_latest_seq = latest_seq;
        let live_name = session_id.and_then(|id| {
            self.waiters
                .lock()
                .unwrap()
                .get(&(board_id.to_owned(), WaitTarget::Session(id)))
                .and_then(|sub| sub.redirected.clone())
        });
        let identity = Reader {
            name: live_name.as_deref().unwrap_or(&req.recipient),
            session: session_id,
        };
        for msg in board.messages.iter().filter(|m| m.seq > baseline) {
            if message_matches_waiter(msg, identity) {
                let msg_bytes = msg.body.len().saturating_add(msg.summary.len());
                if !messages.is_empty()
                    && (messages.len() >= MAX_WAIT_BATCH_MESSAGES
                        || batch_bytes.saturating_add(msg_bytes) > MAX_WAIT_BATCH_BYTES)
                {
                    has_more = true;
                    delivered_latest_seq = messages.last().map_or(baseline, |m| m.seq);
                    break;
                }
                batch_bytes = batch_bytes.saturating_add(msg_bytes);
                messages.push(msg.clone());
            }
        }

        let task_changed = board.task_seq > baseline && board.task_seq <= delivered_latest_seq;
        if board.lifecycle != BoardLifecycle::Active {
            return Ok(Some(BoardWaitResult {
                board_id: board.id.clone(),
                epoch: board.epoch,
                reason: BoardWaitReason::LifecycleChanged,
                lifecycle: board.lifecycle,
                latest_seq: delivered_latest_seq,
                has_more,
                messages,
                task_changed,
                round_warning: board.round_warning(),
            }));
        }

        if !messages.is_empty() || (req.include_task && task_changed) {
            return Ok(Some(BoardWaitResult {
                board_id: board.id.clone(),
                epoch: board.epoch,
                reason: BoardWaitReason::Messages,
                lifecycle: board.lifecycle,
                latest_seq: delivered_latest_seq,
                has_more,
                messages,
                task_changed,
                round_warning: board.round_warning(),
            }));
        }

        Ok(None)
    }

    pub(crate) fn timeout_wait(
        &self,
        board_id: &str,
        baseline: u64,
        baseline_epoch: u64,
    ) -> io::Result<BoardWaitResult> {
        let mut map = self.boards.lock().unwrap();
        let slot = self.ensure_loaded(&mut map, board_id, false)?;
        Self::reject_if_corrupt(board_id, slot)?;
        let board = &slot.data;
        if let Some(reset) = board.reset_for_wait(baseline, baseline_epoch) {
            return Ok(reset);
        }
        Ok(BoardWaitResult {
            board_id: board.id.clone(),
            epoch: board.epoch,
            reason: if board.lifecycle == BoardLifecycle::Active {
                BoardWaitReason::Timeout
            } else {
                BoardWaitReason::LifecycleChanged
            },
            lifecycle: board.lifecycle,
            // Never advance the caller's cursor past undelivered messages on timeout.
            latest_seq: baseline,
            has_more: false,
            messages: Vec::new(),
            task_changed: false,
            round_warning: board.round_warning(),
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
        let original = fs::read(&file).unwrap();
        for reserved in ["all", "System", "ALL", "*"] {
            assert!(store.acknowledge(board, reserved, epoch, &[2]).is_err());
            assert!(post(reserved, "otter", Some(2), vec![]).is_err());
        }
        assert!(store.acknowledge(board, "jade", epoch, &[1, 999]).is_err());
        assert_eq!(fs::read(&file).unwrap(), original);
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
        let bytes = fs::read(&file).unwrap();
        assert_ne!(bytes, original);
        assert!(
            store
                .acknowledge(board, "JADE", epoch, &[5, 2])
                .unwrap()
                .is_empty()
        );
        assert!(!live.has_changed().unwrap());
        assert_eq!(fs::read(&file).unwrap(), bytes);
        let only = inbox("jade", true, None);
        assert_eq!(only.messages.len(), 1);
        assert_eq!(
            only.messages[0].seq, 1,
            "out-of-order reads must not discard older messages"
        );
        assert_eq!(only.latest_seq, view.latest_seq);
        let reloaded = BoardStore::open(&dir.path().join("daemon.sock"));
        let snap = reloaded.show(board, None, false, false, None).unwrap();
        assert_eq!(snap.messages[1].read_by, ["jade"]);
        assert!(snap.messages[2].read_by.is_empty() && snap.messages[3].read_by.is_empty());
        assert_eq!(snap.agent_rounds, 5);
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
        let bytes = fs::read(&file).unwrap();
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
            assert_eq!(fs::read(&file).unwrap(), bytes);
        }
        assert!(
            store
                .task_at(board, Some(1), unlocked.clone(), &[])
                .is_err()
        );
        assert_eq!(fs::read(&file).unwrap(), bytes);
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
        let snap = read_board_file(&file, board).unwrap();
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
    fn round_guardrail_warns_and_resets_on_human_input() {
        let (_dir, store) = temp_store();
        store
            .control(
                "ws-loop",
                BoardControlOp {
                    action: BoardControlAction::SetMaxRounds {
                        max_rounds: Some(2),
                    },
                    actor: "human".into(),
                    session_id: None,
                    reason: None,
                },
            )
            .unwrap();
        let r1 = store
            .post(
                "ws-loop",
                BoardPostRequest {
                    from: "codex".into(),
                    session_id: None,
                    to: vec!["claude".into()],
                    reply_to: None,
                    refs: Vec::new(),
                    summary: "round 1".into(),
                    body: String::new(),
                },
            )
            .unwrap();
        assert!(r1.round_warning.is_none());
        let r2 = store
            .post(
                "ws-loop",
                BoardPostRequest {
                    from: "claude".into(),
                    session_id: None,
                    to: vec!["codex".into()],
                    reply_to: Some(r1.message.seq),
                    refs: Vec::new(),
                    summary: "round 2".into(),
                    body: String::new(),
                },
            )
            .unwrap();
        assert_eq!(r2.agent_rounds, 2);
        assert!(r2.round_warning.is_some());
        let reset = store
            .post(
                "ws-loop",
                BoardPostRequest {
                    from: "human".into(),
                    session_id: None,
                    to: vec!["all".into()],
                    reply_to: None,
                    refs: Vec::new(),
                    summary: "settled".into(),
                    body: String::new(),
                },
            )
            .unwrap();
        assert_eq!(reset.agent_rounds, 0);
        assert!(reset.round_warning.is_none());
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
        let timed = store.timeout_wait("ws-p1", 0, 0).unwrap();
        assert_eq!(timed.reason, BoardWaitReason::Timeout);
        assert_eq!(timed.latest_seq, 0);

        // Silent task edits never count as posts or reset the agent round guard.
        let p1 = store.task("ws-p1", task_edit("T1")).unwrap();
        let duplicate = store.task("ws-p1", task_edit("T1")).unwrap();
        assert_eq!(p1, duplicate);
        let snap = store.show("ws-p1", None, false, false, None).unwrap();
        assert_eq!(snap.agent_rounds, 1);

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
        assert!(store.waiters.lock().unwrap().is_empty());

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
}
