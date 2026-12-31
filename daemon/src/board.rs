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

pub const ANCHOR_GOAL: &str = "goal";
pub const ANCHOR_RULES: &str = "rules";
pub const BROADCAST_RECIPIENT: &str = "all";
pub const WILDCARD_RECIPIENT: &str = "*";

pub const MAX_BODY_BYTES: usize = 32 * 1024;
pub const MAX_SUMMARY_BYTES: usize = 240;
pub const MAX_REFS_PER_MSG: usize = 16;
pub const MAX_REF_BYTES: usize = 256;
pub const MAX_TO_RECIPIENTS: usize = 16;
pub const MAX_EXTRA_PINS: usize = 8;
pub const MAX_MESSAGES_PER_BOARD: usize = 2_000;
pub const MAX_BOARDS: usize = 128;
pub const DEFAULT_MAX_ROUNDS: u32 = 10;
pub const DEFAULT_SHOW_TAIL: usize = 10;
pub const DEFAULT_READ_LIMIT: usize = 20;
pub const MAX_QUERY_LIMIT: usize = 100;
pub const DEFAULT_WAIT_TIMEOUT_SECS: u64 = 60;
pub const MAX_WAIT_TIMEOUT_SECS: u64 = 600;

const BOARD_SCHEMA_VERSION: u32 = 1;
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageKind {
    Handoff,
    Review,
    Question,
    Note,
    Decision,
    System,
}

impl MessageKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Handoff => "handoff",
            Self::Review => "review",
            Self::Question => "question",
            Self::Note => "note",
            Self::Decision => "decision",
            Self::System => "system",
        }
    }

    pub fn parse_user_kind(raw: &str) -> io::Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "handoff" => Ok(Self::Handoff),
            "review" => Ok(Self::Review),
            "question" => Ok(Self::Question),
            "note" => Ok(Self::Note),
            "decision" => Ok(Self::Decision),
            _ => Err(invalid_input(
                "invalid kind: expected one of handoff, review, question, note, decision",
            )),
        }
    }

    pub fn parse_filter_kind(raw: &str) -> io::Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "system" => Ok(Self::System),
            _ => Self::parse_user_kind(raw),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardPin {
    pub key: String,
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
    pub kind: MessageKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refs: Vec<String>,
    pub summary: String,
    #[serde(default)]
    pub body: String,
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
    pub kind: MessageKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refs: Vec<String>,
    pub summary: String,
    pub body_bytes: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
}

impl BoardMessageView {
    fn from_message(msg: &BoardMessage, include_body: bool) -> Self {
        Self {
            seq: msg.seq,
            ts: msg.ts,
            from: msg.from.clone(),
            session_id: msg.session_id.clone(),
            to: msg.to.clone(),
            kind: msg.kind,
            reply_to: msg.reply_to,
            refs: msg.refs.clone(),
            summary: msg.summary.clone(),
            body_bytes: msg.body.len(),
            body: include_body.then(|| msg.body.clone()),
        }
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
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardSnapshot {
    pub board_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive: Option<String>,
    pub lifecycle: BoardLifecycle,
    pub latest_seq: u64,
    pub total_messages: usize,
    pub handoff_rounds: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_rounds: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round_warning: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<BoardPin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rules: Option<BoardPin>,
    #[serde(default)]
    pub pins: Vec<BoardPin>,
    #[serde(default)]
    pub messages: Vec<BoardMessageView>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub archives: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<BoardMember>,
}

/// Export formatting mode for [`render_board_markdown`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BoardExportMode {
    /// Includes anchors, pins, a distilled Decisions section (when present), and full timeline.
    #[default]
    Full,
    /// Includes only anchors, pins, and `decision` messages.
    DecisionsOnly,
}

fn push_pin_markdown(out: &mut String, heading: &str, pin: &BoardPin) {
    use std::fmt::Write as _;
    let lock_tag = if pin.locked { " · locked" } else { "" };
    let _ = writeln!(
        out,
        "{heading} {} (rev {} · by {}{lock_tag})\n",
        pin.key, pin.rev, pin.updated_by
    );
    let trimmed = pin.body.trim();
    if trimmed.is_empty() {
        out.push_str("_(empty)_\n\n");
    } else {
        out.push_str(trimmed);
        out.push_str("\n\n");
    }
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
        "### #{} [{} -> {}] {}{reply} — {}\n",
        msg.seq,
        msg.from,
        recipients,
        msg.kind.as_str(),
        msg.summary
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
pub fn render_board_markdown(snapshot: &BoardSnapshot, mode: BoardExportMode) -> String {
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

    if let Some(goal) = &snapshot.goal {
        push_pin_markdown(&mut out, "##", goal);
    }
    if let Some(rules) = &snapshot.rules {
        push_pin_markdown(&mut out, "##", rules);
    }
    if !snapshot.pins.is_empty() {
        out.push_str("## Pinned Notes\n\n");
        for pin in &snapshot.pins {
            push_pin_markdown(&mut out, "###", pin);
        }
    }

    let decisions: Vec<&BoardMessageView> = snapshot
        .messages
        .iter()
        .filter(|m| m.kind == MessageKind::Decision)
        .collect();
    if !decisions.is_empty() {
        out.push_str("## Decisions\n\n");
        for msg in &decisions {
            push_message_markdown(&mut out, msg);
        }
    } else if mode == BoardExportMode::DecisionsOnly {
        out.push_str("## Decisions\n\n_No decision messages recorded._\n\n");
    }

    if mode == BoardExportMode::Full {
        out.push_str("## Timeline\n\n");
        if snapshot.messages.is_empty() {
            out.push_str("_No messages recorded._\n");
        } else {
            for msg in &snapshot.messages {
                if msg.kind == MessageKind::System {
                    let _ = writeln!(
                        out,
                        "- #{} [system · {}] {}",
                        msg.seq, msg.from, msg.summary
                    );
                } else {
                    if out.ends_with('\n') && !out.ends_with("\n\n") {
                        out.push('\n');
                    }
                    push_message_markdown(&mut out, msg);
                }
            }
        }
    }

    out.trim_end().to_owned() + "\n"
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    #[serde(default)]
    pub index_only: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardReadResult {
    pub board_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive: Option<String>,
    pub lifecycle: BoardLifecycle,
    pub latest_seq: u64,
    pub total_messages: usize,
    pub has_more: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<BoardPin>,
    #[serde(default)]
    pub messages: Vec<BoardMessageView>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoardSearchScope {
    #[default]
    All,
    Pins,
    Messages,
}

impl BoardSearchScope {
    pub fn parse(raw: &str) -> io::Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "all" => Ok(Self::All),
            "pins" | "pin" => Ok(Self::Pins),
            "messages" | "message" | "stream" => Ok(Self::Messages),
            _ => Err(invalid_input(
                "invalid --in scope: expected all, pins, or messages",
            )),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardSearchQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<MessageKind>,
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
pub struct BoardPinHit {
    pub key: String,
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
    pub kind: MessageKind,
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
    #[serde(default)]
    pub pin_hits: Vec<BoardPinHit>,
    #[serde(default)]
    pub message_hits: Vec<BoardMessageHit>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardPinOp {
    pub key: String,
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
pub struct BoardPinResult {
    pub board_id: String,
    pub key: String,
    pub removed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<BoardPin>,
    pub audit_seq: u64,
    pub board_rev: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardPostRequest {
    pub from: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub to: Vec<String>,
    pub kind: MessageKind,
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
    pub handoff_rounds: u32,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<u64>,
    #[serde(default = "default_wait_timeout_secs")]
    pub timeout_secs: u64,
    #[serde(default)]
    pub include_pins: bool,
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
    pub reason: BoardWaitReason,
    pub lifecycle: BoardLifecycle,
    pub latest_seq: u64,
    #[serde(default)]
    pub has_more: bool,
    #[serde(default)]
    pub messages: Vec<BoardMessage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pins_changed: Vec<String>,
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
    #[serde(default = "default_schema_version")]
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
    goal: Option<BoardPin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rules: Option<BoardPin>,
    #[serde(default)]
    pins: BTreeMap<String, BoardPin>,
    #[serde(default)]
    messages: Vec<BoardMessage>,
}

fn default_schema_version() -> u32 {
    BOARD_SCHEMA_VERSION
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
            goal: None,
            rules: None,
            pins: BTreeMap::new(),
            messages: Vec::new(),
        }
    }

    fn latest_seq(&self) -> u64 {
        self.messages.last().map_or(0, |m| m.seq)
    }

    fn validate(&self, expected_id: &str) -> io::Result<()> {
        if self.version != BOARD_SCHEMA_VERSION {
            return Err(invalid_data("unsupported board schema version"));
        }
        if self.id != expected_id {
            return Err(invalid_data("board id mismatch in board.json"));
        }
        if self.next_seq == 0 {
            return Err(invalid_data("invalid next_seq=0 in board.json"));
        }
        if self.pins.len() > MAX_EXTRA_PINS
            || self.messages.len() > MAX_MESSAGES_PER_BOARD + MAX_SYSTEM_AUDIT_HEADROOM + 128
        {
            return Err(invalid_data("board exceeds capacity limits"));
        }
        if let Some(goal) = &self.goal {
            if goal.key != ANCHOR_GOAL {
                return Err(invalid_data("invalid goal anchor key"));
            }
            check_body(&goal.body).map_err(|_| invalid_data("goal pin body exceeds limit"))?;
        }
        if let Some(rules) = &self.rules {
            if rules.key != ANCHOR_RULES {
                return Err(invalid_data("invalid rules anchor key"));
            }
            check_body(&rules.body).map_err(|_| invalid_data("rules pin body exceeds limit"))?;
        }
        for (k, pin) in &self.pins {
            check_pin_key(k)?;
            if k != &pin.key || is_reserved_anchor(k) {
                return Err(invalid_data("invalid custom pin entry"));
            }
            check_body(&pin.body).map_err(|_| invalid_data("custom pin body exceeds limit"))?;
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
            prev_seq = msg.seq;
        }
        Ok(())
    }

    fn handoff_rounds(&self) -> u32 {
        let mut rounds = 0u32;
        for msg in self.messages.iter().rev() {
            if msg.kind == MessageKind::Decision {
                break;
            }
            if msg.kind != MessageKind::System && msg.from.eq_ignore_ascii_case("human") {
                break;
            }
            if msg.kind == MessageKind::System
                && msg
                    .refs
                    .iter()
                    .any(|r| r == "lifecycle:resumed" || r == "lifecycle:done")
            {
                break;
            }
            if matches!(msg.kind, MessageKind::Handoff | MessageKind::Review) {
                rounds = rounds.saturating_add(1);
            }
        }
        rounds
    }

    fn round_warning(&self) -> Option<String> {
        let limit = self.max_rounds?;
        if limit == 0 {
            return None;
        }
        let rounds = self.handoff_rounds();
        if rounds >= limit {
            Some(format!(
                "round guardrail reached ({rounds}/{limit} consecutive handoff/review turns without human/decision); consider posting --to human for a check-in"
            ))
        } else {
            None
        }
    }

    fn all_pins(&self) -> Vec<&BoardPin> {
        let mut out = Vec::with_capacity(2 + self.pins.len());
        if let Some(goal) = &self.goal {
            out.push(goal);
        }
        if let Some(rules) = &self.rules {
            out.push(rules);
        }
        out.extend(self.pins.values());
        out
    }

    fn get_pin(&self, key: &str) -> Option<&BoardPin> {
        if key == ANCHOR_GOAL {
            self.goal.as_ref()
        } else if key == ANCHOR_RULES {
            self.rules.as_ref()
        } else {
            self.pins.get(key)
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
            to: ev.to,
            kind: MessageKind::System,
            reply_to: None,
            refs: ev.refs,
            summary: ev.summary,
            body: String::new(),
        });
        Ok(seq)
    }
}

struct SystemEvent<'a> {
    now: u64,
    actor: &'a str,
    session_id: Option<String>,
    to: Vec<String>,
    refs: Vec<String>,
    summary: String,
    bypass_cap: bool,
}

struct BoardSlot {
    data: PersistedBoard,
    corrupt_blocked: bool,
    persisted_on_disk: bool,
    changed: watch::Sender<u64>,
}

pub(crate) struct BoardStore {
    root: Option<PathBuf>,
    boards: Mutex<HashMap<String, BoardSlot>>,
    /// Live handle overrides keyed by `SessionId::to_string()` (for live renames across holders).
    handle_overrides: Mutex<HashMap<String, String>>,
    /// Active `board wait` listeners keyed by `(board_id, handle_lowercase) -> count`.
    waiters: std::sync::Arc<Mutex<HashMap<(String, String), usize>>>,
}

pub(crate) struct WaiterGuard {
    waiters: std::sync::Arc<Mutex<HashMap<(String, String), usize>>>,
    key: (String, String),
}

impl Drop for WaiterGuard {
    fn drop(&mut self) {
        let mut map = self.waiters.lock().unwrap();
        if let Some(count) = map.get_mut(&self.key) {
            if *count <= 1 {
                map.remove(&self.key);
            } else {
                *count -= 1;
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

pub fn is_reserved_anchor(key: &str) -> bool {
    key == ANCHOR_GOAL || key == ANCHOR_RULES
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

pub fn check_pin_key(key: &str) -> io::Result<()> {
    if key.is_empty()
        || key.len() > 48
        || key.starts_with('-')
        || !key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
    {
        return Err(invalid_input(
            "invalid pin key: expected 1..=48 lowercase ASCII [a-z0-9_-] not starting with '-'",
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

fn copy_locked_pins(src: &PersistedBoard, dst: &mut PersistedBoard) {
    if let Some(goal) = &src.goal
        && goal.locked
    {
        dst.goal = Some(goal.clone());
    }
    if let Some(rules) = &src.rules
        && rules.locked
    {
        dst.rules = Some(rules.clone());
    }
    for (k, pin) in &src.pins {
        if pin.locked {
            dst.pins.insert(k.clone(), pin.clone());
        }
    }
}

fn read_board_file(path: &Path, expected_id: &str) -> io::Result<PersistedBoard> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.len() > MAX_BOARD_FILE_BYTES {
        return Err(invalid_data("board file is not a regular bounded file"));
    }
    let bytes = fs::read(path)?;
    let board: PersistedBoard =
        serde_json::from_slice(&bytes).map_err(|e| invalid_data(format!("corrupt board: {e}")))?;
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

fn pin_ref_key(msg: &BoardMessage) -> Option<&str> {
    if msg.kind != MessageKind::System {
        return None;
    }
    msg.refs.iter().find_map(|r| r.strip_prefix("pin:"))
}

fn message_matches_waiter(msg: &BoardMessage, recipient: &str, include_pins: bool) -> bool {
    if recipient == WILDCARD_RECIPIENT {
        if msg.kind == MessageKind::System && !include_pins {
            // Wildcard observer gets all normal messages plus anchor/lifecycle system broadcasts.
            return !msg.to.is_empty();
        }
        return true;
    }
    if msg.from.eq_ignore_ascii_case(recipient) {
        return false;
    }
    if msg
        .to
        .iter()
        .any(|t| t.eq_ignore_ascii_case(recipient) || t.eq_ignore_ascii_case(BROADCAST_RECIPIENT))
    {
        return true;
    }
    include_pins && pin_ref_key(msg).is_some()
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
            handle_overrides: Mutex::new(HashMap::new()),
            waiters: std::sync::Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub(crate) fn open(socket: &Path) -> Self {
        Self {
            root: Some(socket.with_added_extension("boards")),
            boards: Mutex::new(HashMap::new()),
            handle_overrides: Mutex::new(HashMap::new()),
            waiters: std::sync::Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub(crate) fn enter_waiter(&self, board_id: &str, recipient: &str) -> WaiterGuard {
        let key = (
            board_id.to_owned(),
            recipient
                .trim()
                .trim_start_matches('@')
                .to_ascii_lowercase(),
        );
        {
            let mut map = self.waiters.lock().unwrap();
            *map.entry(key.clone()).or_insert(0) += 1;
        }
        WaiterGuard {
            waiters: std::sync::Arc::clone(&self.waiters),
            key,
        }
    }

    pub(crate) fn set_handle_override(&self, session_id: &str, handle: &str) -> io::Result<String> {
        let normalized = crate::handles::normalize_handle(handle).map_err(invalid_input)?;
        let sid = session_id.trim();
        if sid.is_empty() || sid.len() > 64 {
            return Err(invalid_input("invalid session_id"));
        }
        self.handle_overrides
            .lock()
            .unwrap()
            .insert(sid.to_owned(), normalized.clone());
        Ok(normalized)
    }

    pub(crate) fn has_handle_overrides(&self) -> bool {
        !self.handle_overrides.lock().unwrap().is_empty()
    }

    pub(crate) fn apply_handle_overrides(&self, sessions: &mut [crate::protocol::SessionInfo]) {
        let overrides = self.handle_overrides.lock().unwrap();
        if overrides.is_empty() {
            return;
        }
        for info in sessions {
            if let Some(handle) = overrides.get(&info.id.to_string()) {
                info.handle = Some(handle.clone());
            }
        }
    }

    pub(crate) fn collect_members(
        &self,
        board_id: &str,
        sessions: &[crate::protocol::SessionInfo],
    ) -> Vec<BoardMember> {
        let waiting_set: HashSet<String> = {
            let map = self.waiters.lock().unwrap();
            map.iter()
                .filter(|((b, _), count)| b == board_id && **count > 0)
                .map(|((_, h), _)| h.clone())
                .collect()
        };
        let mut by_handle: BTreeMap<String, BoardMember> = BTreeMap::new();
        for info in sessions {
            if info.status != crate::protocol::Status::Running {
                continue;
            }
            let belongs = match info.workspace_id.as_deref() {
                Some(ws) => ws == board_id,
                None => board_id == "default",
            };
            if !belongs {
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
            let waiting = waiting_set.contains(&key);
            by_handle.insert(
                key,
                BoardMember {
                    handle: handle.to_owned(),
                    session_id: Some(info.id.to_string()),
                    waiting,
                    online: true,
                },
            );
        }
        for waiter in waiting_set {
            if !waiter.is_empty() && !matches!(waiter.as_str(), "all" | "human" | "system") {
                by_handle.entry(waiter.clone()).or_insert(BoardMember {
                    handle: waiter,
                    session_id: None,
                    waiting: true,
                    online: false,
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
        let members = self.collect_members(board_id, sessions);
        if members.is_empty() {
            return;
        }
        let known: HashSet<String> = members
            .iter()
            .map(|m| m.handle.to_ascii_lowercase())
            .collect();
        let mut unknown = Vec::new();
        for target in &result.message.to {
            let lower = target.to_ascii_lowercase();
            if lower == BROADCAST_RECIPIENT
                || lower == "human"
                || lower == result.message.from.to_ascii_lowercase()
            {
                continue;
            }
            if !known.contains(&lower) {
                unknown.push(target.clone());
            }
        }
        result.active_members = members.into_iter().map(|m| m.handle).collect();
        result.unknown_recipients = unknown;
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
                    Ok(_) => {
                        if let Ok(board) = read_board_file(&file, board_id) {
                            existing.data = board;
                            existing.corrupt_blocked = false;
                            existing.persisted_on_disk = true;
                        }
                    }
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
            map.retain(|_, slot| slot.changed.receiver_count() > 0);
        }
        let file = self.board_file(board_id)?;
        let (data, corrupt_blocked, persisted_on_disk) = match fs::symlink_metadata(&file) {
            Ok(_) => match read_board_file(&file, board_id) {
                Ok(board) => (board, false, true),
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
        let bytes = serialize_bounded_board(&next)?;
        let file = self.board_file(board_id)?;
        write_atomic_bytes(&file, &bytes)?;
        slot.data = next;
        slot.persisted_on_disk = true;
        let _ = slot.changed.send(slot.data.board_rev);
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
        pin_key: Option<&str>,
        full: bool,
        archive: Option<&str>,
    ) -> io::Result<BoardSnapshot> {
        let archived_board;
        let board: &PersistedBoard;
        let mut map = self.boards.lock().unwrap();
        if let Some(archive_id) = archive {
            archived_board = self.load_archive(board_id, archive_id)?;
            board = &archived_board;
        } else {
            let slot = self.ensure_loaded(&mut map, board_id, false)?;
            Self::reject_if_corrupt(board_id, slot)?;
            board = &slot.data;
        }
        let archive_owned = archive.map(str::to_owned);
        if let Some(key) = pin_key {
            check_pin_key(key)?;
            let found = board.get_pin(key).cloned().ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, format!("pin '{key}' not found"))
            })?;
            return Ok(BoardSnapshot {
                board_id: board.id.clone(),
                archive: archive_owned,
                lifecycle: board.lifecycle,
                latest_seq: board.latest_seq(),
                total_messages: board.messages.len(),
                handoff_rounds: board.handoff_rounds(),
                max_rounds: board.max_rounds,
                round_warning: board.round_warning(),
                goal: (key == ANCHOR_GOAL).then(|| found.clone()),
                rules: (key == ANCHOR_RULES).then(|| found.clone()),
                pins: (!is_reserved_anchor(key))
                    .then_some(found)
                    .into_iter()
                    .collect(),
                messages: Vec::new(),
                archives: self.list_archives(board_id),
                members: Vec::new(),
            });
        }
        let tail = tail.unwrap_or(DEFAULT_SHOW_TAIL).min(MAX_QUERY_LIMIT);
        let start = board.messages.len().saturating_sub(tail);
        let messages = board.messages[start..]
            .iter()
            .map(|m| BoardMessageView::from_message(m, full))
            .collect();
        Ok(BoardSnapshot {
            board_id: board.id.clone(),
            archive: archive_owned,
            lifecycle: board.lifecycle,
            latest_seq: board.latest_seq(),
            total_messages: board.messages.len(),
            handoff_rounds: board.handoff_rounds(),
            max_rounds: board.max_rounds,
            round_warning: board.round_warning(),
            goal: board.goal.clone(),
            rules: board.rules.clone(),
            pins: board.pins.values().cloned().collect(),
            messages,
            archives: self.list_archives(board_id),
            members: Vec::new(),
        })
    }

    pub(crate) fn read(
        &self,
        board_id: &str,
        query: &BoardReadQuery,
    ) -> io::Result<BoardReadResult> {
        let selectors = usize::from(query.seq.is_some())
            + usize::from(query.range.is_some())
            + usize::from(query.before.is_some())
            + usize::from(query.after.is_some())
            + usize::from(query.chain.is_some())
            + usize::from(query.pin.is_some());
        if selectors > 1 {
            return Err(invalid_input(
                "specify at most one selector among seq, range, --before, --after, --chain, or --pin",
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

        if let Some(pin_key) = query.pin.as_deref() {
            check_pin_key(pin_key)?;
            let pin = board.get_pin(pin_key).cloned().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("pin '{pin_key}' not found"),
                )
            })?;
            return Ok(BoardReadResult {
                board_id: board.id.clone(),
                archive: query.archive.clone(),
                lifecycle: board.lifecycle,
                latest_seq: board.latest_seq(),
                total_messages: board.messages.len(),
                has_more: false,
                pin: Some(pin),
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
            archive: query.archive.clone(),
            lifecycle: board.lifecycle,
            latest_seq: board.latest_seq(),
            total_messages: board.messages.len(),
            has_more,
            pin: None,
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

        let mut pin_hits = Vec::new();
        let mut message_hits = Vec::new();
        let mut total_hits = 0usize;

        let search_pins = matches!(query.scope, BoardSearchScope::All | BoardSearchScope::Pins)
            && query.to.is_none()
            && query.kind.is_none()
            && ref_needle.is_none();
        if search_pins {
            for pin in board.all_pins() {
                if let Some(from) = query.from.as_deref()
                    && !pin.updated_by.eq_ignore_ascii_case(from)
                {
                    continue;
                }
                let combined = format!("{}\n{}", pin.key, pin.body);
                if !contains_all_terms(&combined, &terms) {
                    continue;
                }
                total_hits += 1;
                if pin_hits.len() < limit {
                    pin_hits.push(BoardPinHit {
                        key: pin.key.clone(),
                        rev: pin.rev,
                        updated_by: pin.updated_by.clone(),
                        locked: pin.locked,
                        snippet: make_snippet(&pin.body, &terms),
                    });
                }
            }
        }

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
                    && !msg.to.iter().any(|r| {
                        r.eq_ignore_ascii_case(to) || r.eq_ignore_ascii_case(BROADCAST_RECIPIENT)
                    })
                {
                    continue;
                }
                if let Some(kind) = query.kind
                    && msg.kind != kind
                {
                    continue;
                }
                if let Some(ref_sub) = ref_needle.as_deref()
                    && !msg
                        .refs
                        .iter()
                        .any(|r| r.to_ascii_lowercase().contains(ref_sub))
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
                        kind: msg.kind,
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
            pin_hits,
            message_hits,
        })
    }

    pub(crate) fn pin(&self, board_id: &str, op: BoardPinOp) -> io::Result<BoardPinResult> {
        check_pin_key(&op.key)?;
        check_actor(&op.actor)?;
        check_session_id(&op.session_id)?;
        if let Some(body) = &op.body {
            check_body(body)?;
        }
        let is_anchor = is_reserved_anchor(&op.key);
        if op.remove && is_anchor {
            return Err(invalid_input(format!(
                "reserved anchor '{}' cannot be removed; write an empty body to clear it",
                op.key
            )));
        }
        if !op.remove && op.body.is_none() && op.lock.is_none() {
            return Err(invalid_input(
                "pin update requires a body, --lock/--unlock, or --rm",
            ));
        }

        let mut map = self.boards.lock().unwrap();
        let slot = self.ensure_loaded(&mut map, board_id, true)?;
        Self::reject_if_corrupt(board_id, slot)?;

        let existing = slot.data.get_pin(&op.key).cloned();
        if let Some(cur) = &existing {
            if cur.locked && !op.force && op.lock != Some(false) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!(
                        "pin '{}' is locked (rev {}); pass --unlock or --force to modify",
                        op.key, cur.rev
                    ),
                ));
            }
            if let Some(expected) = op.expect_rev
                && cur.rev != expected
            {
                return Err(io::Error::new(
                    io::ErrorKind::ResourceBusy,
                    format!(
                        "pin '{}' revision conflict: expected rev {}, current rev {}",
                        op.key, expected, cur.rev
                    ),
                ));
            }
        } else {
            if let Some(expected) = op.expect_rev
                && expected != 0
            {
                return Err(io::Error::new(
                    io::ErrorKind::ResourceBusy,
                    format!(
                        "pin '{}' revision conflict: expected rev {}, pin does not exist (rev 0)",
                        op.key, expected
                    ),
                ));
            }
            if op.remove {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("pin '{}' not found", op.key),
                ));
            }
            if op.body.is_none() {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("pin '{}' does not exist; supply body to create it", op.key),
                ));
            }
            if !is_anchor && slot.data.pins.len() >= MAX_EXTRA_PINS {
                return Err(io::Error::new(
                    io::ErrorKind::ResourceBusy,
                    format!(
                        "pin limit reached ({MAX_EXTRA_PINS} custom pins); update or --rm an existing pin first"
                    ),
                ));
            }
        }

        let now = now_ms();
        // Early no-op when body and lock state are identical (avoids spurious rev bumps and audit spam).
        if !op.remove
            && let Some(cur) = &existing
        {
            let target_body = op.body.as_deref().unwrap_or(&cur.body);
            let target_locked = op.lock.unwrap_or(cur.locked);
            if target_body == cur.body && target_locked == cur.locked {
                return Ok(BoardPinResult {
                    board_id: slot.data.id.clone(),
                    key: op.key,
                    removed: false,
                    pin: Some(cur.clone()),
                    audit_seq: slot.data.latest_seq(),
                    board_rev: slot.data.board_rev,
                });
            }
        }

        let mut next = slot.data.clone();
        let (removed, new_pin, summary) = if op.remove {
            next.pins.remove(&op.key);
            (true, None, format!("unpinned {}", op.key))
        } else {
            let prev_rev = existing.as_ref().map_or(0, |p| p.rev);
            let next_rev = prev_rev + 1;
            let body = op.body.unwrap_or_else(|| {
                existing
                    .as_ref()
                    .map_or_else(String::new, |p| p.body.clone())
            });
            let locked = op
                .lock
                .unwrap_or_else(|| existing.as_ref().is_some_and(|p| p.locked));
            let pin = BoardPin {
                key: op.key.clone(),
                body,
                rev: next_rev,
                updated_at: now,
                updated_by: op.actor.clone(),
                session_id: op.session_id.clone(),
                locked,
            };
            let lock_note = match op.lock {
                Some(true) => " [locked]",
                Some(false) => " [unlocked]",
                None => "",
            };
            let summary = format!("updated pin:{} (rev {next_rev}){lock_note}", op.key);
            if op.key == ANCHOR_GOAL {
                next.goal = Some(pin.clone());
            } else if op.key == ANCHOR_RULES {
                next.rules = Some(pin.clone());
            } else {
                next.pins.insert(op.key.clone(), pin.clone());
            }
            (false, Some(pin), summary)
        };

        let to = if is_anchor {
            vec![BROADCAST_RECIPIENT.to_owned()]
        } else {
            Vec::new()
        };
        let audit_seq = next.append_system(SystemEvent {
            now,
            actor: &op.actor,
            session_id: op.session_id,
            to,
            refs: vec![format!("pin:{}", op.key)],
            summary,
            bypass_cap: false,
        })?;
        self.commit_board(board_id, slot, next)?;
        Ok(BoardPinResult {
            board_id: slot.data.id.clone(),
            key: op.key,
            removed,
            pin: new_pin,
            audit_seq,
            board_rev: slot.data.board_rev,
        })
    }

    pub(crate) fn post(
        &self,
        board_id: &str,
        post: BoardPostRequest,
    ) -> io::Result<BoardPostedResult> {
        check_actor(&post.from)?;
        check_session_id(&post.session_id)?;
        if post.kind == MessageKind::System {
            return Err(invalid_input(
                "external callers cannot post system messages",
            ));
        }
        if post.to.is_empty() || post.to.len() > MAX_TO_RECIPIENTS {
            return Err(invalid_input(format!(
                "expected 1..={MAX_TO_RECIPIENTS} --to recipients"
            )));
        }
        let mut recipients = Vec::with_capacity(post.to.len());
        let mut seen = HashSet::new();
        for raw in post.to {
            let trimmed = raw.trim();
            check_actor(trimmed)?;
            let lower = trimmed.to_ascii_lowercase();
            if seen.insert(lower) {
                recipients.push(trimmed.to_owned());
            }
        }
        check_refs(&post.refs)?;
        check_summary(&post.summary)?;
        check_body(&post.body)?;

        let mut map = self.boards.lock().unwrap();
        let slot = self.ensure_loaded(&mut map, board_id, true)?;
        Self::reject_if_corrupt(board_id, slot)?;

        if slot.data.lifecycle == BoardLifecycle::Done {
            return Err(io::Error::new(
                io::ErrorKind::ResourceBusy,
                "board is marked done; run 'retty board resume' or 'retty board archive' first",
            ));
        }
        if slot.data.messages.len() >= MAX_MESSAGES_PER_BOARD {
            return Err(io::Error::new(
                io::ErrorKind::ResourceBusy,
                format!(
                    "board reached {MAX_MESSAGES_PER_BOARD} message limit; run 'retty board archive' to start fresh"
                ),
            ));
        }
        if let Some(reply) = post.reply_to
            && !slot.data.messages.iter().any(|m| m.seq == reply)
        {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("reply target #{reply} not found"),
            ));
        }

        let now = now_ms();
        let mut next = slot.data.clone();
        let seq = next.next_seq;
        next.next_seq += 1;
        next.board_rev += 1;
        next.updated_at = now;
        let msg = BoardMessage {
            seq,
            ts: now,
            from: post.from,
            session_id: post.session_id,
            to: recipients,
            kind: post.kind,
            reply_to: post.reply_to,
            refs: post.refs,
            summary: post.summary.trim().to_owned(),
            body: post.body,
        };
        next.messages.push(msg.clone());
        self.commit_board(board_id, slot, next)?;

        Ok(BoardPostedResult {
            board_id: slot.data.id.clone(),
            message: msg,
            lifecycle: slot.data.lifecycle,
            handoff_rounds: slot.data.handoff_rounds(),
            round_warning: slot.data.round_warning(),
            unknown_recipients: Vec::new(),
            active_members: Vec::new(),
        })
    }

    pub(crate) fn control(
        &self,
        board_id: &str,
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
                    to: vec![BROADCAST_RECIPIENT.to_owned()],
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
                    to: vec![BROADCAST_RECIPIENT.to_owned()],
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
                    to: vec![BROADCAST_RECIPIENT.to_owned()],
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
                    copy_locked_pins(&slot.data, &mut fresh);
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
                    to: Vec::new(),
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
                    copy_locked_pins(&slot.data, &mut fresh);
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
            }
            BoardControlAction::SetHandle {
                target_session_id,
                handle,
            } => {
                self.set_handle_override(&target_session_id, &handle)?;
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
        Ok((baseline, slot.data.epoch, slot.changed.subscribe()))
    }

    /// Evaluates whether a blocked waiter can return immediately (bounded to avoid RESPONSE_LIMIT overflow).
    pub(crate) fn poll_wait(
        &self,
        board_id: &str,
        req: &BoardWaitRequest,
        baseline: u64,
        baseline_epoch: u64,
    ) -> io::Result<Option<BoardWaitResult>> {
        let mut map = self.boards.lock().unwrap();
        let slot = self.ensure_loaded(&mut map, board_id, false)?;
        Self::reject_if_corrupt(board_id, slot)?;
        let board = &slot.data;

        let latest_seq = board.latest_seq();
        // If the board was archived/reset while waiting (even when baseline == 0), wake immediately.
        if board.epoch != baseline_epoch || latest_seq < baseline {
            return Ok(Some(BoardWaitResult {
                board_id: board.id.clone(),
                reason: BoardWaitReason::LifecycleChanged,
                lifecycle: board.lifecycle,
                latest_seq,
                has_more: false,
                messages: Vec::new(),
                pins_changed: Vec::new(),
                round_warning: board.round_warning(),
            }));
        }

        let mut messages: Vec<BoardMessage> = Vec::new();
        let mut batch_bytes = 0usize;
        let mut has_more = false;
        let mut delivered_latest_seq = latest_seq;
        let mut pins_changed = Vec::new();
        let mut seen_pins = HashSet::new();
        for msg in board.messages.iter().filter(|m| m.seq > baseline) {
            if let Some(pin_key) = pin_ref_key(msg)
                && seen_pins.insert(pin_key.to_owned())
            {
                pins_changed.push(pin_key.to_owned());
            }
            if message_matches_waiter(msg, &req.recipient, req.include_pins) {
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

        if board.lifecycle != BoardLifecycle::Active {
            return Ok(Some(BoardWaitResult {
                board_id: board.id.clone(),
                reason: BoardWaitReason::LifecycleChanged,
                lifecycle: board.lifecycle,
                latest_seq: delivered_latest_seq,
                has_more,
                messages,
                pins_changed,
                round_warning: board.round_warning(),
            }));
        }

        if !messages.is_empty() {
            return Ok(Some(BoardWaitResult {
                board_id: board.id.clone(),
                reason: BoardWaitReason::Messages,
                lifecycle: board.lifecycle,
                latest_seq: delivered_latest_seq,
                has_more,
                messages,
                pins_changed,
                round_warning: board.round_warning(),
            }));
        }

        Ok(None)
    }

    pub(crate) fn timeout_wait(
        &self,
        board_id: &str,
        baseline: u64,
    ) -> io::Result<BoardWaitResult> {
        let mut map = self.boards.lock().unwrap();
        let slot = self.ensure_loaded(&mut map, board_id, false)?;
        Self::reject_if_corrupt(board_id, slot)?;
        let board = &slot.data;
        let mut pins_changed = Vec::new();
        let mut seen = HashSet::new();
        for msg in board.messages.iter().filter(|m| m.seq > baseline) {
            if let Some(pin_key) = pin_ref_key(msg)
                && seen.insert(pin_key.to_owned())
            {
                pins_changed.push(pin_key.to_owned());
            }
        }
        Ok(BoardWaitResult {
            board_id: board.id.clone(),
            reason: BoardWaitReason::Timeout,
            lifecycle: board.lifecycle,
            // Never advance the caller's cursor past undelivered messages on timeout.
            latest_seq: baseline,
            has_more: false,
            messages: Vec::new(),
            pins_changed,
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
    fn anchors_custom_pins_cas_locks_and_limits() {
        let (_dir, store) = temp_store();

        // Set goal and rules anchors.
        let g = store
            .pin(
                "ws-1",
                BoardPinOp {
                    key: "goal".into(),
                    remove: false,
                    body: Some("Ship zero-copy parser".into()),
                    actor: "human".into(),
                    session_id: None,
                    expect_rev: Some(0),
                    lock: Some(true),
                    force: false,
                },
            )
            .unwrap();
        assert_eq!(g.pin.as_ref().unwrap().rev, 1);
        assert!(g.pin.as_ref().unwrap().locked);

        // Locked anchor rejects non-force updates.
        let locked_err = store
            .pin(
                "ws-1",
                BoardPinOp {
                    key: "goal".into(),
                    remove: false,
                    body: Some("hijack".into()),
                    actor: "codex".into(),
                    session_id: None,
                    expect_rev: Some(1),
                    lock: None,
                    force: false,
                },
            )
            .unwrap_err();
        assert_eq!(locked_err.kind(), io::ErrorKind::PermissionDenied);

        // Reserved anchor cannot be removed.
        let rm_err = store
            .pin(
                "ws-1",
                BoardPinOp {
                    key: "goal".into(),
                    remove: true,
                    body: None,
                    actor: "human".into(),
                    session_id: None,
                    expect_rev: None,
                    lock: None,
                    force: true,
                },
            )
            .unwrap_err();
        assert_eq!(rm_err.kind(), io::ErrorKind::InvalidInput);

        // Custom pin CAS works and rejects stale revisions.
        store
            .pin(
                "ws-1",
                BoardPinOp {
                    key: "tasks".into(),
                    remove: false,
                    body: Some("- [ ] T1".into()),
                    actor: "codex".into(),
                    session_id: Some("sess-1".into()),
                    expect_rev: Some(0),
                    lock: None,
                    force: false,
                },
            )
            .unwrap();
        let conflict = store
            .pin(
                "ws-1",
                BoardPinOp {
                    key: "tasks".into(),
                    remove: false,
                    body: Some("- [x] T1".into()),
                    actor: "claude".into(),
                    session_id: None,
                    expect_rev: Some(0),
                    lock: None,
                    force: false,
                },
            )
            .unwrap_err();
        assert_eq!(conflict.kind(), io::ErrorKind::ResourceBusy);

        // Enforce MAX_EXTRA_PINS cap.
        for i in 1..MAX_EXTRA_PINS {
            store
                .pin(
                    "ws-1",
                    BoardPinOp {
                        key: format!("pin-{i}"),
                        remove: false,
                        body: Some("ok".into()),
                        actor: "codex".into(),
                        session_id: None,
                        expect_rev: None,
                        lock: None,
                        force: false,
                    },
                )
                .unwrap();
        }
        let overflow = store
            .pin(
                "ws-1",
                BoardPinOp {
                    key: "pin-overflow".into(),
                    remove: false,
                    body: Some("nope".into()),
                    actor: "codex".into(),
                    session_id: None,
                    expect_rev: None,
                    lock: None,
                    force: false,
                },
            )
            .unwrap_err();
        assert_eq!(overflow.kind(), io::ErrorKind::ResourceBusy);
    }

    #[test]
    fn post_crawl_chain_search_and_archive() {
        let (_dir, store) = temp_store();
        store
            .pin(
                "ws-1",
                BoardPinOp {
                    key: "rules".into(),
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
                    kind: MessageKind::Handoff,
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
                    kind: MessageKind::Review,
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
                    kind: MessageKind::Note,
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
                    kind: MessageKind::Handoff,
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

        // Search filters by text + ref + kind cleanly.
        let hits = store
            .search(
                "ws-1",
                &BoardSearchQuery {
                    text: Some("lock".into()),
                    ref_filter: Some("src/auth.rs".into()),
                    kind: Some(MessageKind::Review),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(hits.total_hits, 1);
        assert_eq!(hits.message_hits[0].seq, p2.message.seq);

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
    fn corrupt_board_json_is_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("daemon.sock");
        let board_dir = sock.with_added_extension("boards").join("ws-corrupt");
        fs::create_dir_all(&board_dir).unwrap();
        let corrupt_bytes = b"{ intentionally broken board json";
        let path = board_dir.join("board.json");
        fs::write(&path, corrupt_bytes).unwrap();

        let store = BoardStore::open(&sock);
        assert!(store.show("ws-corrupt", None, None, false, None).is_err());
        assert!(
            store
                .post(
                    "ws-corrupt",
                    BoardPostRequest {
                        from: "codex".into(),
                        session_id: None,
                        to: vec!["claude".into()],
                        kind: MessageKind::Note,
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
    fn round_guardrail_warns_and_resets_on_human_or_decision() {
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
                    kind: MessageKind::Handoff,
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
                    kind: MessageKind::Review,
                    reply_to: Some(r1.message.seq),
                    refs: Vec::new(),
                    summary: "round 2".into(),
                    body: String::new(),
                },
            )
            .unwrap();
        assert!(r2.round_warning.is_some());
        let dec = store
            .post(
                "ws-loop",
                BoardPostRequest {
                    from: "claude".into(),
                    session_id: None,
                    to: vec!["all".into()],
                    kind: MessageKind::Decision,
                    reply_to: None,
                    refs: Vec::new(),
                    summary: "settled".into(),
                    body: String::new(),
                },
            )
            .unwrap();
        assert_eq!(dec.handoff_rounds, 0);
        assert!(dec.round_warning.is_none());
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
                    after: Some(0),
                    timeout_secs: 5,
                    include_pins: false,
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
                    after: Some(0),
                    timeout_secs: 5,
                    include_pins: false,
                },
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
                        kind: MessageKind::Note,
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
            after: Some(0),
            timeout_secs: 5,
            include_pins: false,
        };
        let (b, e, _rx) = store.subscribe_wait("ws-batch", &req).unwrap();
        let page1 = store.poll_wait("ws-batch", &req, b, e).unwrap().unwrap();
        assert_eq!(page1.messages.len(), MAX_WAIT_BATCH_MESSAGES);
        assert!(page1.has_more);
        let page2 = store
            .poll_wait("ws-batch", &req, page1.latest_seq, e)
            .unwrap()
            .unwrap();
        assert_eq!(page2.messages.len(), 5);
        assert!(!page2.has_more);
    }

    #[test]
    fn timeout_cursor_stays_at_baseline_system_pin_preserves_rounds_and_clear_delete_work() {
        let (_dir, store) = temp_store();
        let m1 = store
            .post(
                "ws-p1",
                BoardPostRequest {
                    from: "codex".into(),
                    session_id: None,
                    to: vec!["claude".into()],
                    kind: MessageKind::Handoff,
                    reply_to: None,
                    refs: Vec::new(),
                    summary: "round 1".into(),
                    body: "hello".into(),
                },
            )
            .unwrap();

        // Timeout for an unrelated agent MUST keep latest_seq at baseline (0), never skipping ahead.
        let timed = store.timeout_wait("ws-p1", 0).unwrap();
        assert_eq!(timed.reason, BoardWaitReason::Timeout);
        assert_eq!(timed.latest_seq, 0);

        // Pin authored by "human" (System row) must NOT reset consecutive handoff_rounds.
        let p1 = store
            .pin(
                "ws-p1",
                BoardPinOp {
                    key: "tasks".into(),
                    remove: false,
                    body: Some("T1".into()),
                    actor: "human".into(),
                    session_id: None,
                    expect_rev: None,
                    lock: None,
                    force: false,
                },
            )
            .unwrap();
        // Repeating the identical pin is a no-op (no rev bump).
        let p1_dup = store
            .pin(
                "ws-p1",
                BoardPinOp {
                    key: "tasks".into(),
                    remove: false,
                    body: Some("T1".into()),
                    actor: "human".into(),
                    session_id: None,
                    expect_rev: None,
                    lock: None,
                    force: false,
                },
            )
            .unwrap();
        assert_eq!(
            p1_dup.pin.as_ref().unwrap().rev,
            p1.pin.as_ref().unwrap().rev
        );

        let snap = store.show("ws-p1", None, None, false, None).unwrap();
        assert_eq!(snap.handoff_rounds, 1);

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

        // Lock one custom pin and leave another unlocked; Clear { keep_locked: true } keeps only the locked one.
        store
            .pin(
                "ws-p1",
                BoardPinOp {
                    key: "spec".into(),
                    remove: false,
                    body: Some("locked spec".into()),
                    actor: "human".into(),
                    session_id: None,
                    expect_rev: None,
                    lock: Some(true),
                    force: false,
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
        let after_keep = store.show("ws-p1", None, None, false, None).unwrap();
        assert_eq!(after_keep.total_messages, 0);
        assert_eq!(after_keep.pins.len(), 1);
        assert_eq!(after_keep.pins[0].key, "spec");
        assert!(after_keep.pins[0].locked);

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
        let empty = store.show("ws-p1", None, None, false, None).unwrap();
        assert_eq!(empty.total_messages, 0);
        assert!(empty.pins.is_empty());
    }

    #[test]
    fn archive_keep_locked_show_delete_and_markdown_export() {
        let (_dir, store) = temp_store();
        store
            .pin(
                "ws-exp",
                BoardPinOp {
                    key: "rules".into(),
                    remove: false,
                    body: Some("Always run ./scripts/check.sh".into()),
                    actor: "human".into(),
                    session_id: None,
                    expect_rev: None,
                    lock: Some(true),
                    force: false,
                },
            )
            .unwrap();
        store
            .pin(
                "ws-exp",
                BoardPinOp {
                    key: "tasks".into(),
                    remove: false,
                    body: Some("- [x] Archive\n- [x] Export".into()),
                    actor: "codex".into(),
                    session_id: None,
                    expect_rev: None,
                    lock: Some(false),
                    force: false,
                },
            )
            .unwrap();
        store
            .post(
                "ws-exp",
                BoardPostRequest {
                    from: "codex".into(),
                    session_id: None,
                    to: vec!["claude".into()],
                    kind: MessageKind::Handoff,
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
                    kind: MessageKind::Decision,
                    reply_to: Some(3),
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

        // Active board reset, but locked `rules` survived while unlocked `tasks` cleared.
        let live = store.show("ws-exp", None, None, true, None).unwrap();
        assert_eq!(live.total_messages, 0);
        assert!(live.rules.as_ref().is_some_and(|p| p.locked));
        assert!(live.pins.is_empty());
        assert_eq!(live.archives, vec![arch_id.clone()]);

        // Archived snapshot retains full anchors, pins, and messages.
        let snap = store
            .show("ws-exp", Some(50), None, true, Some(&arch_id))
            .unwrap();
        assert_eq!(snap.archive.as_deref(), Some(arch_id.as_str()));
        assert_eq!(snap.pins.len(), 1);
        assert_eq!(snap.pins[0].key, "tasks");

        let full_md = render_board_markdown(&snap, BoardExportMode::Full);
        assert!(full_md.contains("# Blackboard Archive: ws-exp"));
        assert!(full_md.contains("## rules"));
        assert!(full_md.contains("### tasks"));
        assert!(full_md.contains("## Decisions"));
        assert!(full_md.contains("Ship archive + Markdown export"));
        assert!(full_md.contains("## Timeline"));
        assert!(full_md.contains("Please verify edge cases."));

        let dec_md = render_board_markdown(&snap, BoardExportMode::DecisionsOnly);
        assert!(dec_md.contains("## Decisions"));
        assert!(dec_md.contains("Ship archive + Markdown export"));
        assert!(!dec_md.contains("## Timeline"));
        assert!(!dec_md.contains("Please verify edge cases."));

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
        let live_after = store.show("ws-exp", None, None, false, None).unwrap();
        assert!(live_after.archives.is_empty());
        assert!(
            store
                .show("ws-exp", None, None, false, Some(&arch_id))
                .is_err()
        );
    }

    #[test]
    fn roster_waiters_live_handle_overrides_and_unknown_recipient_warnings() {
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
            workspace_id: Some(ws.into()),
        };

        let mut sessions = vec![
            make_session(s1, "ws-team", "otter", Status::Running),
            make_session(s2, "ws-team", "mochi", Status::Running),
            make_session(s_other_ws, "ws-other", "cactus", Status::Running),
        ];

        // Live waiter guard marks @mochi as waiting while held, then clears on drop.
        {
            let _guard = store.enter_waiter("ws-team", "@Mochi");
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

        // Live handle override updates session info and workspace roster without restarting PTY.
        let renamed = store
            .set_handle_override(&s1.to_string(), " @Nebula ")
            .unwrap();
        assert_eq!(renamed, "nebula");
        assert!(store.has_handle_overrides());
        store.apply_handle_overrides(&mut sessions);
        assert_eq!(sessions[0].handle.as_deref(), Some("nebula"));

        // Posting to a valid handle produces no warnings; unknown recipients are flagged.
        let mut posted_ok = store
            .post(
                "ws-team",
                BoardPostRequest {
                    from: "nebula".into(),
                    session_id: Some(s1.to_string()),
                    to: vec!["MOCHI".into(), "all".into()],
                    kind: MessageKind::Handoff,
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
                    kind: MessageKind::Question,
                    reply_to: None,
                    refs: Vec::new(),
                    summary: "Anyone there?".into(),
                    body: "Ping.".into(),
                },
            )
            .unwrap();
        store.annotate_post_roster("ws-team", &mut posted_typo, &sessions);
        assert_eq!(posted_typo.unknown_recipients, vec!["ghost".to_owned()]);
    }
}
