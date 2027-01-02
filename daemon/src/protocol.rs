//! Wire format: one version byte, a 4-byte big-endian length, then a UTF-8 JSON body.
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::io::{self, Read, Write};
use std::path::PathBuf;

pub type SessionId = uuid::Uuid;
/// Inclusive (line, column) pairs. Line zero is the oldest retained row.
pub type TextRange = ((usize, u16), (usize, u16));
/// Framing version byte. Message-level compatibility is tracked by [`PROTOCOL_VERSION`].
const VERSION: u8 = 1;
/// Binary framing version byte for raw PTY input: `[0x82, len_be_u32, id(16), raw_bytes...]`.
pub(crate) const BINARY_INPUT_FRAME: u8 = 0x82;
/// Binary framing version byte for `ViewportGrid` frames:
/// - Protocol 20-23: `[0x83, total_len, meta_len, meta_json, grid_patch]`.
/// - Protocol 24+:   `[0x83, total_len, 0x24, fixed_hdr(30), opt_sections..., grid_patch]`.
pub(crate) const BINARY_VIEWPORT_FRAME: u8 = 0x83;
/// Binary framing version byte for mux control/input ACK: `[0x84, 20, id(16), err_code_u32]`.
pub(crate) const MUX_ACK_FRAME: u8 = 0x84;
/// Binary framing version byte for mux session termination: `[0x85, len, id(16), err_code_u8, msg_utf8]`.
pub(crate) const MUX_ENDED_FRAME: u8 = 0x85;
/// Binary framing version byte for Protocol 24 mux credit: `[0x87, 16, id(16)]` (21 bytes total).
pub(crate) const BINARY_MUX_CREDIT_FRAME: u8 = 0x87;
/// Leading body magic byte distinguishing Protocol 24 binary delta `0x83` frames from Protocol 20-23
/// frames (whose 4-byte `meta_len <= RESPONSE_LIMIT` always starts with `0x00` or `0x01`).
const P24_VIEWPORT_MAGIC: u8 = 0x24;

const P24_FLAG_INCREMENTAL: u16 = 1 << 0;
const P24_FLAG_ALTERNATE_SCREEN: u16 = 1 << 1;
const P24_FLAG_APPLICATION_CURSOR: u16 = 1 << 2;
const P24_FLAG_BRACKETED_PASTE: u16 = 1 << 3;
const P24_FLAG_HAS_OFFSET: u16 = 1 << 4;
const P24_FLAG_HAS_SHELL_FIRST_LINE: u16 = 1 << 5;
const P24_FLAG_HAS_DELTA_META: u16 = 1 << 6;
const P24_FLAG_HAS_PICTURES_BIN: u16 = 1 << 7;
const P24_FLAG_RESET_STATE: u16 = 1 << 8;
const P24_FLAGS_KNOWN: u16 = 0x01FF;

/// Bump on every change to the request/response messages. Daemons that predate `hello` count as 1.
macro_rules! protocol_version {
    () => {
        24
    };
}

/// Message protocol version reported by `hello`. A GUI should restart a daemon that differs.
pub const PROTOCOL_VERSION: u32 = protocol_version!();

/// Version, wire protocol and source fingerprint. The fingerprint distinguishes
/// same-version builds and is identical for every target built from these sources.
pub fn build_id() -> &'static str {
    concat!(
        env!("CARGO_PKG_VERSION"),
        "+protocol.",
        protocol_version!(),
        "+",
        env!("RETTY_BUILD_FINGERPRINT")
    )
}

/// Compact human-readable form of [`build_id`] (e.g. `1.0.0 · p12 · 8f3c2a1b`).
pub fn short_build_id(build: &str) -> String {
    let mut parts = build.split('+');
    let version = parts.next().unwrap_or(build);
    let mut proto = None;
    let mut hash = None;
    for part in parts {
        if let Some(p) = part.strip_prefix("protocol.") {
            proto = Some(p);
        } else if !part.is_empty() {
            hash = Some(&part[..part.len().min(8)]);
        }
    }
    match (proto, hash) {
        (Some(p), Some(h)) => format!("{version} · p{p} · {h}"),
        (Some(p), None) => format!("{version} · p{p}"),
        (None, Some(h)) => format!("{version} · {h}"),
        (None, None) => version.to_owned(),
    }
}

/// Answer to `hello`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DaemonInfo {
    pub protocol: u32,
    pub build: String,
    pub pid: u32,
    /// Sessions in the table, including exited ones that were not closed yet.
    pub sessions: usize,
}

impl DaemonInfo {
    /// Protocol 7 separated the public service from the PTY holder.
    pub fn supports_retire(&self) -> bool {
        (7..=PROTOCOL_VERSION).contains(&self.protocol)
    }

    /// Protocol 4 can still serve an active shell and unpaced file requests.
    pub fn compatible(&self) -> bool {
        (4..=PROTOCOL_VERSION).contains(&self.protocol)
    }
}

/// Bounds for an attachment's minimum time between frames.
pub(crate) const MIN_FRAME_INTERVAL_MS: u64 = 16;
pub(crate) const MAX_FRAME_INTERVAL_MS: u64 = 5000;
/// Largest `Input` payload in one request. [`crate::Client::input`] splits longer input.
pub(crate) const INPUT_LIMIT: usize = 64 * 1024;
/// JSON encodes each input byte as up to 4 characters, so a full input chunk still fits.
pub(crate) const REQUEST_LIMIT: usize = 300 * 1024;
pub(crate) const RESPONSE_LIMIT: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct Size {
    pub rows: u16,
    pub cols: u16,
}

impl Size {
    pub(crate) fn validate(self) -> io::Result<Self> {
        if !(2..=200).contains(&self.rows) || !(10..=400).contains(&self.cols) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "size outside 2..=200 rows or 10..=400 columns",
            ));
        }
        Ok(self)
    }
}

impl Default for Size {
    fn default() -> Self {
        Self {
            rows: 30,
            cols: 100,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SessionSignal {
    SigTerm,
    SigHup,
    SigInt,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Running,
    Exited { code: u32, signal: Option<String> },
    Failed(String),
}

/// Features implemented by the process that owns one PTY. During an upgrade,
/// holders of different versions can serve sessions through the same daemon.
/// Missing fields are deliberately conservative: an old holder must not gain
/// features merely because the public daemon is new.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct SessionCapabilities {
    pub hyperlinks: bool,
    pub logical_history: bool,
    pub graphics: bool,
    pub palette: bool,
}

impl SessionCapabilities {
    /// Features emitted by this version of the PTY holder.
    pub const CURRENT: Self = Self {
        hyperlinks: true,
        logical_history: true,
        graphics: true,
        palette: true,
    };
}

/// Network sharing policy requested when a PTY session was spawned.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RequestedNetMode {
    #[default]
    Off,
    #[serde(alias = "auto", alias = "tun")]
    EnvOnly,
}

/// Actual network driver applied when a PTY session was spawned.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ActualNetDriver {
    None,
    Env,
    #[default]
    #[serde(other)]
    Unknown,
}

/// Health classification of a session's network sharing binding.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SessionNetHealth {
    NotShared,
    Working,
    Degraded,
    StaleUpstream,
    #[default]
    Unknown,
}

/// Address-family capability actively handled for a session's shared network.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SessionNetCapability {
    #[default]
    None,
    Ipv4Only,
    DualStack,
}

/// Authoritative per-session network sharing metadata recorded at PTY spawn time.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct SessionNetworkInfo {
    pub requested: RequestedNetMode,
    pub actual_driver: ActualNetDriver,
    pub health: SessionNetHealth,
    pub capability: SessionNetCapability,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_port: Option<u16>,
    #[serde(default)]
    pub upstream_generation: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionInfo {
    pub id: SessionId,
    pub pid: u32,
    pub shell: PathBuf,
    /// Arguments passed to `shell`.
    pub args: Vec<String>,
    /// Starting directory, not a prediction of the shell's current directory.
    pub initial_cwd: PathBuf,
    pub size: Size,
    pub status: Status,
    /// Bumped on every output batch, resize and status change.
    pub revision: u64,
    /// Last OSC 7 directory if the shell reported one, otherwise the shell process's working
    /// directory as of the last `list`, `snapshot` or attach. `None` if unknown.
    #[serde(default)]
    pub cwd: Option<PathBuf>,
    /// Actual holder-side features, not capabilities inferred from the public daemon version.
    #[serde(default)]
    pub capabilities: SessionCapabilities,
    /// Real network sharing driver and upstream binding recorded when this session started.
    /// `None` when served by an older daemon/holder (desktop treats as `Unknown`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<SessionNetworkInfo>,
    /// Terminal signature handle (e.g. `term01`, `claudecode01`) used as default Blackboard identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handle: Option<String>,
    /// True when the handle was explicitly pinned by the user (or explicit `RETTY_HANDLE`),
    /// preventing automatic reassignment on `retty board status --agent`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub handle_manual: bool,
    /// True while this terminal currently has an active self-reported agent status.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub agent_active: bool,
    /// Retty workspace ID (`RETTY_WORKSPACE_ID`) owning this terminal session, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
}

/// A self-contained viewport. Replacing an older frame never requires replaying shell input.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Frame {
    pub session: SessionInfo,
    /// Scrollback rows above the live screen that this viewport is shifted by.
    pub offset: usize,
    pub history_rows: usize,
    pub alternate_screen: bool,
    /// Last OSC 0/2 window title.
    pub title: String,
    pub application_cursor: bool,
    pub bracketed_paste: bool,
    /// VT escape sequences that reproduce the viewport in a fresh parser of `session.size`.
    /// When `incremental` is `true`, sequences update the client's existing live screen in place.
    pub vt: String,
    /// True when `vt` is a row-level incremental diff from the previous frame on this stream.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub incremental: bool,
    /// Protocol 20 binary dirty-row `ViewportGrid` payload (carried outside JSON in `0x83` frames).
    #[serde(skip)]
    pub grid_patch: Vec<u8>,
    /// OSC 8 destinations omitted by formatted VT text.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<crate::hyperlinks::Hyperlink>,
    /// Images intersecting the viewport. The stream reader resolves cached pixels.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pictures: Vec<crate::graphics::Picture>,
    /// Last directory reported with OSC 7 (`ESC ] 7 ; file://host/path BEL`), percent-decoded.
    #[serde(default)]
    pub cwd: Option<PathBuf>,
    /// Most recent OSC 52 clipboard write as `(sequence, text)`. The sequence starts at 1 and
    /// increases per write, so a viewer copies each request once.
    #[serde(default)]
    pub clipboard: Option<(u64, String)>,
    /// Number of bells (BEL outside escape sequences) since the session started.
    #[serde(default)]
    pub bell: u64,
    /// The highest-priority OSC 7501 signal, if the foreground program sent one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program: Option<crate::program::Signal>,
    /// Recent OSC 133 command boundaries. Command text is deliberately not retained.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<crate::shell::State>,
}

impl Frame {
    pub fn screen(&self) -> io::Result<retty_vt::Screen> {
        let size = self.session.size.validate()?;
        let (rows, cols) = (size.rows.try_into().unwrap(), size.cols.try_into().unwrap());
        let mut parser = retty_vt::Parser::new(rows, cols, 0);
        if !self.grid_patch.is_empty() {
            parser
                .screen_mut()
                .apply_viewport_patch(&self.grid_patch)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            return Ok(parser.into_screen());
        }
        if self.alternate_screen {
            parser.process(b"\x1b[?1049h");
        }
        parser.process(self.vt.as_bytes());
        Ok(parser.into_screen())
    }
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Request {
    /// Version handshake; answered with `Hello`.
    Hello,
    /// Ends all sessions and stops the daemon. Refused with `busy` while sessions run, unless forced.
    Shutdown {
        #[serde(default)]
        force: bool,
    },
    /// Upgrade the public core, leaving the private PTY holder running.
    Retire,
    Inspect {
        id: SessionId,
    },
    /// Only two full frames may be outstanding. The stream only accepts
    /// credit and interval updates, never keyboard input or size changes.
    Observe {
        id: SessionId,
        /// When true (protocol 18+), the stream emits row-level incremental VT diffs
        /// and elides repeated OSC 52 clipboard payloads on incremental frames.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        delta: bool,
    },
    Credit,
    /// Roster and identity queries only need the cached metadata. Avoid
    /// probing every child process's current directory for these requests.
    List {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        cached: bool,
    },
    /// Only metadata uses JSON. A successful offer or fetch reserves this
    /// socket for exactly the declared number of binary bytes.
    Offer {
        name: String,
        bytes: u64,
    },
    Fetch {
        id: crate::TransferId,
        offset: u64,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        paced: bool,
    },
    Outbox {
        watch: bool,
    },
    Received {
        id: crate::TransferId,
        sha256: String,
    },
    Palette {
        id: SessionId,
        colors: crate::queries::Colors,
    },
    Create {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        colors: Option<crate::queries::Colors>,
        cwd: Option<PathBuf>,
        size: Size,
        shell: Option<PathBuf>,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: Vec<(String, String)>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scrollback: Option<usize>,
    },
    /// Turns the connection into a frame stream: `Frame` responses until the session ends.
    Attach {
        id: SessionId,
        /// Minimum milliseconds between frames, clamped to 16..=5000. Omitted means 16.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        interval_ms: Option<u64>,
    },
    /// Only valid on an attach connection, after `Attach`: changes the frame interval.
    Interval {
        ms: u64,
    },
    Input {
        id: SessionId,
        bytes: Vec<u8>,
    },
    Resize {
        id: SessionId,
        size: Size,
    },
    /// A single plain-text pass for search and copy, avoiding one round trip per viewport.
    History {
        id: SessionId,
        range: Option<TextRange>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        logical: bool,
    },
    ClearHistory {
        id: SessionId,
    },
    Snapshot {
        id: SessionId,
        offset: usize,
    },
    /// Protocol 24: returns a binary `0x83` `GridWire` viewport snapshot instead of JSON-escaped VT.
    SnapshotGrid {
        id: SessionId,
        offset: usize,
    },
    Close {
        id: SessionId,
    },
    /// Delivers a graceful POSIX signal (`SIGTERM`/`SIGHUP`/`SIGINT`) to a session without forced SIGKILL.
    Signal {
        id: SessionId,
        signal: SessionSignal,
    },
    /// Configures this daemon's built-in jump/relay server listener.
    RelayServer {
        enable: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        listen: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token: Option<String>,
    },
    /// Registers or removes a persisted outbound mirror agent on this daemon.
    RelayAgent {
        server: String,
        node: String,
        #[serde(default)]
        token: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        remove: bool,
    },
    /// Queries built-in relay server & outbound agent status on this daemon.
    RelayStatus,
    /// Updates this daemon's persisted mesh security policy (`allow_exec`, `allow_send`).
    RelayPolicy {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        allow_exec: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        allow_send: Option<bool>,
    },
    /// Discovers online daemon peers across connected relay hubs and any local hub server.
    MeshPeers,
    /// Executes a command on a remote daemon via relay hub (`ROLE_DAEMON`), bypassing SSH.
    MeshExec {
        node: String,
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<PathBuf>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_secs: Option<u64>,
    },
    /// Streams a file directly to a remote daemon via relay hub (`ROLE_DAEMON`).
    /// After `Response::Ack`, the caller streams exact `bytes` over this socket.
    MeshSend {
        node: String,
        name: String,
        bytes: u64,
    },
    /// Streams a file directly into `~/.retty/{cache|inbox}/<uuid>/<name>` over `daemon.sock`.
    /// After `Response::Ack`, the caller streams exact `bytes` followed by a 32-byte raw SHA-256 digest.
    CachePut {
        name: String,
        bytes: u64,
        #[serde(default)]
        inbox: bool,
    },
    /// Opens a bidirectional TCP stream to `host:port` from the daemon host after `Response::Ack`.
    DialTcp {
        host: String,
        port: u16,
    },
    /// Lists regular files and subdirectories on the daemon host (read-only).
    ListDir {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<PathBuf>,
    },
    /// Protocol 20: switches this connection into a multiplexed framed host stream.
    Mux,
    /// Protocol 24: multiplexed framed host stream with binary delta `0x83`, `OP_SCROLL` v2,
    /// binary `0x87` `MuxCredit`, and raw binary PNG/JPEG picture attachments.
    MuxV2,
    /// Protocol 20: subscribes `id` on an active `Mux` connection.
    MuxSubscribe {
        id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        interval_ms: Option<u64>,
    },
    /// Protocol 20: unsubscribes `id` on an active `Mux` connection without closing the PTY.
    MuxUnsubscribe {
        id: SessionId,
    },
    /// Protocol 20: returns one frame credit for `id` on an active `Mux` connection.
    MuxCredit {
        id: SessionId,
    },
    /// Protocol 20: updates minimum frame interval for `id` on an active `Mux` connection.
    MuxInterval {
        id: SessionId,
        ms: u64,
    },
    /// Private holder update, serialized by the public daemon alongside identity allocation.
    SetSessionHandle {
        id: SessionId,
        handle: String,
        manual: bool,
        agent_active: bool,
    },
    /// Returns the workspace task and recent discussion.
    BoardShow {
        board: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tail: Option<usize>,
        #[serde(default)]
        task_only: bool,
        #[serde(default)]
        full: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        archive: Option<String>,
    },
    /// Reads specific posts, pagination windows, causal chains, or the task.
    BoardRead {
        board: String,
        session_id: Option<SessionId>,
        query: crate::board::BoardReadQuery,
    },
    /// Searches the task and post history.
    BoardSearch {
        board: String,
        query: crate::board::BoardSearchQuery,
    },
    /// Edits the task and optionally dispatches it in one write.
    BoardTask {
        board: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expect_epoch: Option<u64>,
        task: crate::board::BoardTaskOp,
    },
    /// Publishes a post with a Markdown body.
    BoardPost {
        board: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expect_epoch: Option<u64>,
        post: crate::board::BoardPostRequest,
    },
    /// Waits for addressed posts, optional task updates, or lifecycle stop.
    BoardWait {
        board: String,
        session_id: Option<SessionId>,
        wait: crate::board::BoardWaitRequest,
    },
    /// Protocol 23+: report activity and allocate a session name on first self-identification.
    BoardStatus {
        board: String,
        session_id: SessionId,
        status: Option<crate::board::BoardMemberStatus>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
    },
    /// A desktop observer never registers as a message recipient.
    BoardWatch {
        board: String,
        revision: u64,
    },
    /// Protocol 24: persistent streaming watch emitting incremental `BoardWatchEvent` deltas.
    BoardWatchStream {
        board: String,
        revision: u64,
    },
    /// Protocol 24: host-wide streaming summary for `@human` unread & unpicked alerts.
    BoardWatchSummary,
    BoardAck {
        board: String,
        session_id: Option<SessionId>,
        reader: String,
        epoch: u64,
        seqs: Vec<u64>,
    },
    /// Protocol 22: pauses, resumes, marks done, deletes, updates handles, or archives a blackboard.
    BoardControl {
        board: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expect_epoch: Option<u64>,
        control: crate::board::BoardControlOp,
    },
}

/// Single directory entry returned by `Request::ListDir`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DirEntryInfo {
    pub name: String,
    pub is_dir: bool,
    pub bytes: u64,
    pub modified: u64,
}

/// Directory listing returned by `Request::ListDir`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DirListing {
    pub path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<PathBuf>,
    pub entries: Vec<DirEntryInfo>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ErrorCode {
    NotFound,
    InvalidInput,
    InvalidData,
    BrokenPipe,
    Busy,
    PermissionDenied,
    TimedOut,
    NotConnected,
    Unsupported,
    Other,
}

impl From<io::ErrorKind> for ErrorCode {
    fn from(kind: io::ErrorKind) -> Self {
        match kind {
            io::ErrorKind::NotFound => Self::NotFound,
            io::ErrorKind::InvalidInput => Self::InvalidInput,
            io::ErrorKind::InvalidData => Self::InvalidData,
            io::ErrorKind::BrokenPipe => Self::BrokenPipe,
            io::ErrorKind::ResourceBusy => Self::Busy,
            io::ErrorKind::PermissionDenied => Self::PermissionDenied,
            io::ErrorKind::TimedOut => Self::TimedOut,
            io::ErrorKind::NotConnected => Self::NotConnected,
            io::ErrorKind::Unsupported => Self::Unsupported,
            _ => Self::Other,
        }
    }
}

impl ErrorCode {
    pub(crate) fn as_u8(self) -> u8 {
        match self {
            Self::NotFound => 1,
            Self::InvalidInput => 2,
            Self::InvalidData => 3,
            Self::BrokenPipe => 4,
            Self::Busy => 5,
            Self::PermissionDenied => 6,
            Self::TimedOut => 7,
            Self::NotConnected => 8,
            Self::Unsupported => 9,
            Self::Other => 10,
        }
    }

    pub(crate) fn from_u8(code: u8) -> Self {
        match code {
            1 => Self::NotFound,
            2 => Self::InvalidInput,
            3 => Self::InvalidData,
            4 => Self::BrokenPipe,
            5 => Self::Busy,
            6 => Self::PermissionDenied,
            7 => Self::TimedOut,
            8 => Self::NotConnected,
            9 => Self::Unsupported,
            _ => Self::Other,
        }
    }
}

impl From<ErrorCode> for io::ErrorKind {
    fn from(code: ErrorCode) -> Self {
        match code {
            ErrorCode::NotFound => Self::NotFound,
            ErrorCode::InvalidInput => Self::InvalidInput,
            ErrorCode::InvalidData => Self::InvalidData,
            ErrorCode::BrokenPipe => Self::BrokenPipe,
            ErrorCode::Busy => Self::ResourceBusy,
            ErrorCode::PermissionDenied => Self::PermissionDenied,
            ErrorCode::TimedOut => Self::TimedOut,
            ErrorCode::NotConnected => Self::NotConnected,
            ErrorCode::Unsupported => Self::Unsupported,
            ErrorCode::Other => Self::Other,
        }
    }
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Response {
    Hello(DaemonInfo),
    Sessions(Vec<SessionInfo>),
    Busy(bool),
    Lines(Vec<String>),
    Queued(crate::Transfer),
    Files(Vec<crate::Transfer>),
    Created(SessionInfo),
    Frame(Box<Frame>),
    RelayStatus(crate::RelayStatus),
    MeshPeers(Vec<crate::MeshPeer>),
    MeshExec(crate::MeshExecResult),
    MeshSent(crate::MeshSendResult),
    CachePath(PathBuf),
    Dir(DirListing),
    BoardSnapshot(crate::board::BoardSnapshot),
    BoardRead(crate::board::BoardReadResult),
    BoardSearch(crate::board::BoardSearchResult),
    BoardTask(crate::board::BoardTaskResult),
    BoardPosted(crate::board::BoardPostedResult),
    BoardWait(crate::board::BoardWaitResult),
    BoardMember(crate::board::BoardMember),
    BoardAck(Vec<u64>),
    BoardChange(crate::board::BoardChange),
    BoardWatchEvent(crate::board::BoardWatchEvent),
    BoardSummary(Vec<crate::board::BoardSummaryEntry>),
    BoardControl(crate::board::BoardControlResult),
    Ack,
    Error { code: ErrorCode, message: String },
}

impl Response {
    pub(crate) fn error(error: &io::Error) -> Self {
        Self::Error {
            code: error.kind().into(),
            message: error.to_string(),
        }
    }
}

pub(crate) fn invalid(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

pub(crate) fn encode(message: &impl Serialize, limit: usize) -> io::Result<Vec<u8>> {
    let mut buf = vec![VERSION, 0, 0, 0, 0];
    serde_json::to_writer(&mut buf, message)?;
    let len = buf.len() - 5;
    if len > limit {
        return Err(invalid("oversized frame"));
    }
    buf[1..5].copy_from_slice(&(len as u32).to_be_bytes());
    Ok(buf)
}

pub(crate) fn encode_binary_input(id: SessionId, bytes: &[u8]) -> io::Result<Vec<u8>> {
    if bytes.len() > INPUT_LIMIT {
        return Err(invalid("input chunk over 64 KiB"));
    }
    let body_len = 16 + bytes.len();
    let mut buf = Vec::with_capacity(5 + body_len);
    buf.push(BINARY_INPUT_FRAME);
    buf.extend_from_slice(&(body_len as u32).to_be_bytes());
    buf.extend_from_slice(id.as_bytes());
    buf.extend_from_slice(bytes);
    Ok(buf)
}

pub(crate) fn decode_binary_input_body(body: &[u8]) -> io::Result<(SessionId, &[u8])> {
    if body.len() < 16 || body.len() > 16 + INPUT_LIMIT {
        return Err(invalid("invalid binary input frame length"));
    }
    let id_bytes: [u8; 16] = body[..16]
        .try_into()
        .map_err(|_| invalid("invalid session id in binary input"))?;
    Ok((SessionId::from_bytes(id_bytes), &body[16..]))
}

pub(crate) fn encode_binary_viewport_frame(frame: &Frame) -> io::Result<Vec<u8>> {
    let meta = serde_json::to_vec(frame)?;
    let meta_len = u32::try_from(meta.len()).map_err(|_| invalid("viewport metadata overflow"))?;
    let total_len = 4usize
        .checked_add(meta.len())
        .and_then(|n| n.checked_add(frame.grid_patch.len()))
        .ok_or_else(|| invalid("viewport frame overflow"))?;
    if total_len > RESPONSE_LIMIT {
        return Err(invalid("oversized viewport frame"));
    }
    let mut buf = Vec::with_capacity(5 + total_len);
    buf.push(BINARY_VIEWPORT_FRAME);
    buf.extend_from_slice(&(total_len as u32).to_be_bytes());
    buf.extend_from_slice(&meta_len.to_be_bytes());
    buf.extend_from_slice(&meta);
    buf.extend_from_slice(&frame.grid_patch);
    Ok(buf)
}

pub(crate) fn decode_binary_viewport_frame(body: &[u8]) -> io::Result<Frame> {
    if body.first() == Some(&P24_VIEWPORT_MAGIC) {
        return decode_binary_viewport_frame_p24_into(body, None, false);
    }
    if body.len() < 4 || body.len() > RESPONSE_LIMIT {
        return Err(invalid("invalid binary viewport frame length"));
    }
    let meta_len = u32::from_be_bytes([body[0], body[1], body[2], body[3]]) as usize;
    let patch_start = 4usize
        .checked_add(meta_len)
        .filter(|&end| end <= body.len())
        .ok_or_else(|| invalid("truncated binary viewport metadata"))?;
    let mut frame: Frame = decode(&body[4..patch_start])?;
    frame.grid_patch = body[patch_start..].to_vec();
    Ok(frame)
}

mod double_option {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<T: Serialize, S: Serializer>(
        value: &Option<Option<T>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match value {
            Some(inner) => inner.serialize(serializer),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Option<T>>, D::Error> {
        Option::<T>::deserialize(deserializer).map(Some)
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct DeltaMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session: Option<SessionInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    size: Option<Size>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    links: Option<Vec<crate::hyperlinks::Hyperlink>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "double_option"
    )]
    cwd: Option<Option<PathBuf>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "double_option"
    )]
    clipboard: Option<Option<(u64, String)>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bell: Option<u64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "double_option"
    )]
    program: Option<Option<crate::program::Signal>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "double_option"
    )]
    shell: Option<Option<crate::shell::State>>,
}

impl DeltaMeta {
    fn is_empty(&self) -> bool {
        self.session.is_none()
            && self.size.is_none()
            && self.title.is_none()
            && self.links.is_none()
            && self.cwd.is_none()
            && self.clipboard.is_none()
            && self.bell.is_none()
            && self.program.is_none()
            && self.shell.is_none()
    }
}

fn session_info_eq_ignoring_rev_and_size(a: &SessionInfo, b: &SessionInfo) -> bool {
    a.id == b.id
        && a.pid == b.pid
        && a.shell == b.shell
        && a.args == b.args
        && a.initial_cwd == b.initial_cwd
        && a.status == b.status
        && a.cwd == b.cwd
        && a.capabilities == b.capabilities
        && a.network == b.network
        && a.handle == b.handle
        && a.handle_manual == b.handle_manual
        && a.agent_active == b.agent_active
        && a.workspace_id == b.workspace_id
}

/// Per-subscriber Protocol 24 metadata delta encoder.
///
/// Steady-state dirty-row frames emit ONLY a 31-byte fixed binary header (+ 5-byte frame header)
/// and `grid_patch` — 0 bytes of JSON when metadata is unchanged.
#[derive(Default)]
pub(crate) struct MuxDeltaEncoder {
    initialized: bool,
    session: Option<SessionInfo>,
    title: String,
    links: Vec<crate::hyperlinks::Hyperlink>,
    pictures: Vec<crate::graphics::Picture>,
    cwd: Option<PathBuf>,
    clipboard_seq: Option<u64>,
    bell: u64,
    program: Option<crate::program::Signal>,
    shell: Option<crate::shell::State>,
}

impl MuxDeltaEncoder {
    pub(crate) fn encode_frame(&mut self, frame: &Frame) -> io::Result<Vec<u8>> {
        let mut flags = 0u16;
        if frame.incremental {
            flags |= P24_FLAG_INCREMENTAL;
        }
        if frame.alternate_screen {
            flags |= P24_FLAG_ALTERNATE_SCREEN;
        }
        if frame.application_cursor {
            flags |= P24_FLAG_APPLICATION_CURSOR;
        }
        if frame.bracketed_paste {
            flags |= P24_FLAG_BRACKETED_PASTE;
        }
        let offset_u32 =
            u32::try_from(frame.offset).map_err(|_| invalid("viewport offset overflow"))?;
        if offset_u32 != 0 {
            flags |= P24_FLAG_HAS_OFFSET;
        }
        let history_u32 = u32::try_from(frame.history_rows)
            .map_err(|_| invalid("viewport history_rows overflow"))?;

        let mut delta = DeltaMeta::default();
        let mut shell_first_line: Option<u64> = None;
        let mut pictures_bin: Option<Vec<u8>> = None;

        if !self.initialized {
            flags |= P24_FLAG_RESET_STATE;
            delta.session = Some(frame.session.clone());
            if !frame.title.is_empty() {
                delta.title = Some(frame.title.clone());
            }
            if !frame.links.is_empty() {
                delta.links = Some(frame.links.clone());
            }
            if frame.cwd.is_some() {
                delta.cwd = Some(frame.cwd.clone());
            }
            if frame.clipboard.is_some() {
                delta.clipboard = Some(frame.clipboard.clone());
            }
            if frame.bell != 0 {
                delta.bell = Some(frame.bell);
            }
            if frame.program.is_some() {
                delta.program = Some(frame.program);
            }
            if frame.shell.is_some() {
                delta.shell = Some(frame.shell.clone());
            }
            if !frame.pictures.is_empty() {
                let mut bin = Vec::new();
                crate::graphics::encode_pictures_binary(&frame.pictures, &[], &mut bin)?;
                pictures_bin = Some(bin);
            }

            self.initialized = true;
            self.session = Some(frame.session.clone());
            self.title.clone_from(&frame.title);
            self.links.clone_from(&frame.links);
            self.pictures.clone_from(&frame.pictures);
            self.cwd.clone_from(&frame.cwd);
            self.clipboard_seq = frame.clipboard.as_ref().map(|(seq, _)| *seq);
            self.bell = frame.bell;
            self.program = frame.program;
            self.shell.clone_from(&frame.shell);
        } else {
            if let Some(prev_session) = &mut self.session {
                if !session_info_eq_ignoring_rev_and_size(prev_session, &frame.session) {
                    delta.session = Some(frame.session.clone());
                    *prev_session = frame.session.clone();
                } else if prev_session.size != frame.session.size {
                    delta.size = Some(frame.session.size);
                    prev_session.size = frame.session.size;
                }
            }
            if self.title != frame.title {
                delta.title = Some(frame.title.clone());
                self.title.clone_from(&frame.title);
            }
            if self.links != frame.links {
                delta.links = Some(frame.links.clone());
                self.links.clone_from(&frame.links);
            }
            if self.cwd != frame.cwd {
                delta.cwd = Some(frame.cwd.clone());
                self.cwd.clone_from(&frame.cwd);
            }
            let cur_clip_seq = frame.clipboard.as_ref().map(|(seq, _)| *seq);
            if self.clipboard_seq != cur_clip_seq {
                delta.clipboard = Some(frame.clipboard.clone());
                self.clipboard_seq = cur_clip_seq;
            }
            if self.bell != frame.bell {
                delta.bell = Some(frame.bell);
                self.bell = frame.bell;
            }
            if self.program != frame.program {
                delta.program = Some(frame.program);
                self.program = frame.program;
            }
            if self.shell != frame.shell {
                match (&self.shell, &frame.shell) {
                    (Some(prev), Some(cur)) if prev.commands == cur.commands => {
                        shell_first_line = Some(cur.first_line);
                        if let Some(prev_mut) = &mut self.shell {
                            prev_mut.first_line = cur.first_line;
                        }
                    }
                    _ => {
                        delta.shell = Some(frame.shell.clone());
                        self.shell.clone_from(&frame.shell);
                    }
                }
            }
            if !crate::graphics::pictures_meta_eq(&self.pictures, &frame.pictures) {
                let known: Vec<u64> = self.pictures.iter().map(|p| p.serial).collect();
                let mut bin = Vec::new();
                crate::graphics::encode_pictures_binary(&frame.pictures, &known, &mut bin)?;
                pictures_bin = Some(bin);
                self.pictures.clone_from(&frame.pictures);
            }
        }

        if shell_first_line.is_some() {
            flags |= P24_FLAG_HAS_SHELL_FIRST_LINE;
        }
        let delta_bytes = if delta.is_empty() {
            None
        } else {
            flags |= P24_FLAG_HAS_DELTA_META;
            Some(serde_json::to_vec(&delta)?)
        };
        if pictures_bin.is_some() {
            flags |= P24_FLAG_HAS_PICTURES_BIN;
        }

        let mut total_len = 31usize;
        if offset_u32 != 0 {
            total_len += 4;
        }
        if shell_first_line.is_some() {
            total_len += 8;
        }
        if let Some(ref meta) = delta_bytes {
            total_len = total_len
                .checked_add(4)
                .and_then(|n| n.checked_add(meta.len()))
                .ok_or_else(|| invalid("viewport delta overflow"))?;
        }
        if let Some(ref pics) = pictures_bin {
            total_len = total_len
                .checked_add(4)
                .and_then(|n| n.checked_add(pics.len()))
                .ok_or_else(|| invalid("viewport pictures overflow"))?;
        }
        total_len = total_len
            .checked_add(frame.grid_patch.len())
            .ok_or_else(|| invalid("viewport frame overflow"))?;
        if total_len > RESPONSE_LIMIT {
            return Err(invalid("oversized viewport frame"));
        }

        let mut buf = Vec::with_capacity(5 + total_len);
        buf.push(BINARY_VIEWPORT_FRAME);
        buf.extend_from_slice(&(total_len as u32).to_be_bytes());
        buf.push(P24_VIEWPORT_MAGIC);
        buf.extend_from_slice(frame.session.id.as_bytes());
        buf.extend_from_slice(&frame.session.revision.to_be_bytes());
        buf.extend_from_slice(&history_u32.to_be_bytes());
        buf.extend_from_slice(&flags.to_be_bytes());
        if offset_u32 != 0 {
            buf.extend_from_slice(&offset_u32.to_be_bytes());
        }
        if let Some(fl) = shell_first_line {
            buf.extend_from_slice(&fl.to_be_bytes());
        }
        if let Some(ref meta) = delta_bytes {
            buf.extend_from_slice(&(meta.len() as u32).to_be_bytes());
            buf.extend_from_slice(meta);
        }
        if let Some(ref pics) = pictures_bin {
            buf.extend_from_slice(&(pics.len() as u32).to_be_bytes());
            buf.extend_from_slice(pics);
        }
        buf.extend_from_slice(&frame.grid_patch);
        Ok(buf)
    }
}

pub(crate) fn encode_binary_snapshot_p24(frame: &Frame) -> io::Result<Vec<u8>> {
    MuxDeltaEncoder::default().encode_frame(frame)
}

fn decode_binary_viewport_frame_p24_into(
    body: &[u8],
    mut cache: Option<&mut std::collections::HashMap<SessionId, Frame>>,
    elide_unchanged_shell: bool,
) -> io::Result<Frame> {
    if body.len() < 31 || body.len() > RESPONSE_LIMIT || body[0] != P24_VIEWPORT_MAGIC {
        return Err(invalid("invalid protocol 24 binary viewport frame"));
    }
    let session_id = SessionId::from_bytes(body[1..17].try_into().unwrap());
    let revision = u64::from_be_bytes(body[17..25].try_into().unwrap());
    let history_rows = u32::from_be_bytes(body[25..29].try_into().unwrap()) as usize;
    let flags = u16::from_be_bytes([body[29], body[30]]);
    if flags & !P24_FLAGS_KNOWN != 0 {
        return Err(invalid("unknown protocol 24 viewport flags"));
    }
    if history_rows > crate::session::MAX_SCROLLBACK {
        return Err(invalid(
            "invalid history_rows in protocol 24 viewport frame",
        ));
    }
    let mut pos = 31usize;
    let offset = if flags & P24_FLAG_HAS_OFFSET != 0 {
        if body.len().saturating_sub(pos) < 4 {
            return Err(invalid("truncated protocol 24 offset"));
        }
        let v = u32::from_be_bytes(body[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4;
        v
    } else {
        0
    };
    if offset > history_rows {
        return Err(invalid("invalid history offset"));
    }
    let shell_first_line = if flags & P24_FLAG_HAS_SHELL_FIRST_LINE != 0 {
        if body.len().saturating_sub(pos) < 8 {
            return Err(invalid("truncated protocol 24 shell_first_line"));
        }
        let v = u64::from_be_bytes(body[pos..pos + 8].try_into().unwrap());
        pos += 8;
        Some(v)
    } else {
        None
    };
    let delta = if flags & P24_FLAG_HAS_DELTA_META != 0 {
        if body.len().saturating_sub(pos) < 4 {
            return Err(invalid("truncated protocol 24 delta_meta length"));
        }
        let meta_len = u32::from_be_bytes(body[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4;
        let end = pos
            .checked_add(meta_len)
            .filter(|&e| e <= body.len())
            .ok_or_else(|| invalid("truncated protocol 24 delta_meta"))?;
        let d: DeltaMeta = decode(&body[pos..end])?;
        pos = end;
        d
    } else {
        DeltaMeta::default()
    };
    let pictures_bin = if flags & P24_FLAG_HAS_PICTURES_BIN != 0 {
        if body.len().saturating_sub(pos) < 4 {
            return Err(invalid("truncated protocol 24 pictures length"));
        }
        let pic_len = u32::from_be_bytes(body[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4;
        let end = pos
            .checked_add(pic_len)
            .filter(|&e| e <= body.len())
            .ok_or_else(|| invalid("truncated protocol 24 pictures"))?;
        let pics = crate::graphics::decode_pictures_binary(&body[pos..end])?;
        pos = end;
        Some(pics)
    } else {
        None
    };
    let grid_patch = body[pos..].to_vec();

    let incremental = flags & P24_FLAG_INCREMENTAL != 0;
    let alternate_screen = flags & P24_FLAG_ALTERNATE_SCREEN != 0;
    let application_cursor = flags & P24_FLAG_APPLICATION_CURSOR != 0;
    let bracketed_paste = flags & P24_FLAG_BRACKETED_PASTE != 0;
    let reset_state = flags & P24_FLAG_RESET_STATE != 0;

    // Fast path: update cached subscriber frame in place without cloning unchanged 128-command `shell`.
    if !reset_state
        && let Some(map) = cache.as_deref_mut()
        && let Some(cached) = map.get_mut(&session_id)
    {
        if let Some(mut s) = delta.session {
            if s.id != session_id {
                return Err(invalid("mismatched session id in protocol 24 delta"));
            }
            s.size.validate()?;
            s.revision = revision;
            cached.session = s;
        } else {
            cached.session.revision = revision;
            if let Some(sz) = delta.size {
                sz.validate()?;
                cached.session.size = sz;
            }
        }
        cached.offset = offset;
        cached.history_rows = history_rows;
        cached.alternate_screen = alternate_screen;
        cached.application_cursor = application_cursor;
        cached.bracketed_paste = bracketed_paste;
        cached.incremental = incremental;
        if let Some(t) = delta.title {
            cached.title = t;
        }
        if let Some(l) = delta.links {
            cached.links = l;
        }
        if let Some(c) = delta.cwd {
            cached.cwd = c;
        }
        if let Some(b) = delta.bell {
            cached.bell = b;
        }
        if let Some(p) = delta.program {
            cached.program = p;
        }
        let emitted_clipboard = if let Some(c) = delta.clipboard {
            cached.clipboard.clone_from(&c);
            c
        } else if incremental {
            None
        } else {
            cached.clipboard.clone()
        };
        if let Some(mut pics) = pictures_bin {
            crate::graphics::hydrate(&mut pics, &cached.pictures)?;
            cached.pictures = pics;
        }
        let mut shell_changed = false;
        if let Some(mut opt) = delta.shell {
            if let (Some(fl), Some(st)) = (shell_first_line, &mut opt) {
                st.first_line = fl;
            }
            cached.shell = opt;
            shell_changed = true;
        } else if let Some(fl) = shell_first_line
            && let Some(st) = &mut cached.shell
        {
            st.first_line = fl;
            shell_changed = true;
        }
        let emitted_shell = if elide_unchanged_shell && incremental {
            if !shell_changed {
                None
            } else if cached.shell.is_none() {
                Some(crate::shell::State::default())
            } else {
                cached.shell.clone()
            }
        } else {
            cached.shell.clone()
        };
        return Ok(Frame {
            session: cached.session.clone(),
            offset,
            history_rows,
            alternate_screen,
            title: cached.title.clone(),
            application_cursor,
            bracketed_paste,
            vt: String::new(),
            incremental,
            grid_patch,
            links: cached.links.clone(),
            pictures: cached.pictures.clone(),
            cwd: cached.cwd.clone(),
            clipboard: emitted_clipboard,
            bell: cached.bell,
            program: cached.program,
            shell: emitted_shell,
        });
    }

    // Baseline / reset path (first frame of subscription or standalone binary snapshot).
    let mut session = delta
        .session
        .ok_or_else(|| invalid("missing baseline session metadata"))?;
    if session.id != session_id {
        return Err(invalid("mismatched session id in protocol 24 baseline"));
    }
    session.size.validate()?;
    session.revision = revision;

    let mut pictures = pictures_bin.unwrap_or_default();
    if !pictures.is_empty() {
        crate::graphics::hydrate(&mut pictures, &[])?;
    }
    let mut shell = delta.shell.flatten();
    if let (Some(fl), Some(st)) = (shell_first_line, &mut shell) {
        st.first_line = fl;
    }
    let frame = Frame {
        session,
        offset,
        history_rows,
        alternate_screen,
        title: delta.title.unwrap_or_default(),
        application_cursor,
        bracketed_paste,
        vt: String::new(),
        incremental,
        grid_patch,
        links: delta.links.unwrap_or_default(),
        pictures,
        cwd: delta.cwd.flatten(),
        clipboard: delta.clipboard.flatten(),
        bell: delta.bell.unwrap_or(0),
        program: delta.program.flatten(),
        shell,
    };
    if let Some(map) = cache {
        let mut stored = frame.clone();
        stored.grid_patch = Vec::new();
        map.insert(session_id, stored);
    }
    Ok(frame)
}

pub(crate) fn encode_mux_credit(id: SessionId) -> [u8; 21] {
    let mut buf = [0u8; 21];
    buf[0] = BINARY_MUX_CREDIT_FRAME;
    buf[1..5].copy_from_slice(&16u32.to_be_bytes());
    buf[5..21].copy_from_slice(id.as_bytes());
    buf
}

pub(crate) fn decode_mux_credit(body: &[u8]) -> io::Result<SessionId> {
    if body.len() != 16 {
        return Err(invalid("invalid binary mux credit frame length"));
    }
    Ok(SessionId::from_bytes(body.try_into().unwrap()))
}

impl Frame {
    /// Opens a multiplexed host connection, negotiating Protocol 24 (`MuxV2`) with automatic
    /// fallback to Protocol 20-23 (`Mux`) on older daemons or legacy holders.
    /// Returns `(writer_stream, reader_stream, is_protocol_24)`.
    pub fn open_mux_v24(
        path: &std::path::Path,
    ) -> io::Result<(
        std::os::unix::net::UnixStream,
        std::os::unix::net::UnixStream,
        bool,
    )> {
        use std::os::unix::net::UnixStream;
        use std::time::Duration;
        let connect = || -> io::Result<UnixStream> {
            let s = UnixStream::connect(path)?;
            s.set_read_timeout(Some(Duration::from_secs(15)))?;
            s.set_write_timeout(Some(Duration::from_secs(15)))?;
            Ok(s)
        };
        let mut stream = connect()?;
        write_message(&mut stream, &Request::MuxV2, REQUEST_LIMIT)?;
        let p24 = match read_message::<Response>(&mut stream, RESPONSE_LIMIT) {
            Ok(Response::Ack) => true,
            Ok(Response::Error {
                code: ErrorCode::InvalidData | ErrorCode::Unsupported,
                ..
            }) => {
                write_message(&mut stream, &Request::Mux, REQUEST_LIMIT)?;
                match read_message::<Response>(&mut stream, RESPONSE_LIMIT)? {
                    Response::Ack => false,
                    Response::Error { code, message } => {
                        return Err(io::Error::new(code.into(), message));
                    }
                    _ => return Err(invalid("unexpected mux handshake response")),
                }
            }
            Ok(Response::Error { code, message }) => {
                return Err(io::Error::new(code.into(), message));
            }
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::UnexpectedEof | io::ErrorKind::BrokenPipe
                ) =>
            {
                stream = connect()?;
                write_message(&mut stream, &Request::Mux, REQUEST_LIMIT)?;
                match read_message::<Response>(&mut stream, RESPONSE_LIMIT)? {
                    Response::Ack => false,
                    Response::Error { code, message } => {
                        return Err(io::Error::new(code.into(), message));
                    }
                    _ => return Err(invalid("unexpected mux handshake response")),
                }
            }
            Err(err) => return Err(err),
            Ok(_) => return Err(invalid("unexpected mux handshake response")),
        };
        stream.set_read_timeout(None)?;
        stream.set_write_timeout(None)?;
        let reader = stream.try_clone()?;
        Ok((stream, reader, p24))
    }

    pub fn write_mux_subscribe(
        writer: &mut impl Write,
        id: SessionId,
        interval_ms: Option<u64>,
    ) -> io::Result<()> {
        write_message(
            writer,
            &Request::MuxSubscribe { id, interval_ms },
            REQUEST_LIMIT,
        )
    }

    pub fn write_mux_unsubscribe(writer: &mut impl Write, id: SessionId) -> io::Result<()> {
        write_message(writer, &Request::MuxUnsubscribe { id }, REQUEST_LIMIT)
    }

    /// Sends one frame credit: 21-byte binary `0x87` on Protocol 24, or JSON fallback on `< 24`.
    pub fn write_mux_credit(
        writer: &mut impl Write,
        id: SessionId,
        binary_v24: bool,
    ) -> io::Result<()> {
        if binary_v24 {
            writer.write_all(&encode_mux_credit(id))
        } else {
            write_message(writer, &Request::MuxCredit { id }, REQUEST_LIMIT)
        }
    }

    pub fn write_mux_interval(writer: &mut impl Write, id: SessionId, ms: u64) -> io::Result<()> {
        write_message(writer, &Request::MuxInterval { id, ms }, REQUEST_LIMIT)
    }

    pub fn write_mux_input(writer: &mut impl Write, id: SessionId, bytes: &[u8]) -> io::Result<()> {
        bytes.chunks(INPUT_LIMIT).try_for_each(|chunk| {
            let frame = encode_binary_input(id, chunk)?;
            writer.write_all(&frame)
        })
    }

    pub fn write_mux_resize(writer: &mut impl Write, id: SessionId, size: Size) -> io::Result<()> {
        write_message(writer, &Request::Resize { id, size }, REQUEST_LIMIT)
    }

    pub fn write_mux_palette(
        writer: &mut impl Write,
        id: SessionId,
        colors: crate::queries::Colors,
    ) -> io::Result<()> {
        write_message(writer, &Request::Palette { id, colors }, REQUEST_LIMIT)
    }

    pub fn write_mux_clear_history(writer: &mut impl Write, id: SessionId) -> io::Result<()> {
        write_message(writer, &Request::ClearHistory { id }, REQUEST_LIMIT)
    }

    pub fn write_mux_close(writer: &mut impl Write, id: SessionId) -> io::Result<()> {
        write_message(writer, &Request::Close { id }, REQUEST_LIMIT)
    }

    /// Reads one event from a Protocol 20-23 or Protocol 24 multiplexed stream.
    ///
    /// Maintains per-session delta and picture caches in `cache`. When `elide_unchanged_shell`
    /// is true, steady-state Protocol 24 incremental frames omit unchanged `shell` command arrays
    /// (`frame.shell = None`) while retaining them in `cache`.
    pub fn read_mux_event(
        reader: &mut impl Read,
        cache: &mut std::collections::HashMap<SessionId, Frame>,
        elide_unchanged_shell: bool,
    ) -> io::Result<crate::MuxEvent> {
        let mut header = [0u8; 5];
        reader.read_exact(&mut header)?;
        let (tag, len) = raw_frame_length(header, RESPONSE_LIMIT)?;
        let mut body = vec![0u8; len];
        reader.read_exact(&mut body)?;
        match tag {
            BINARY_VIEWPORT_FRAME => {
                if body.first() == Some(&P24_VIEWPORT_MAGIC) {
                    let frame = decode_binary_viewport_frame_p24_into(
                        &body,
                        Some(cache),
                        elide_unchanged_shell,
                    )?;
                    Ok(crate::MuxEvent::Frame(Box::new(frame)))
                } else {
                    let mut frame = decode_binary_viewport_frame(&body)?;
                    frame.session.size.validate()?;
                    if frame.history_rows > crate::session::MAX_SCROLLBACK
                        || frame.offset > frame.history_rows
                    {
                        return Err(invalid("invalid history offset"));
                    }
                    let prev_pics = cache
                        .get(&frame.session.id)
                        .map_or(&[][..], |f| f.pictures.as_slice());
                    crate::graphics::hydrate(&mut frame.pictures, prev_pics)?;
                    let mut stored = frame.clone();
                    stored.grid_patch = Vec::new();
                    cache.insert(frame.session.id, stored);
                    Ok(crate::MuxEvent::Frame(Box::new(frame)))
                }
            }
            MUX_ACK_FRAME => {
                let (id, error) = decode_mux_ack(&body)?;
                Ok(crate::MuxEvent::Ack { id, error })
            }
            MUX_ENDED_FRAME => {
                let (id, error) = decode_mux_ended(&body)?;
                cache.remove(&id);
                Ok(crate::MuxEvent::Ended { id, error })
            }
            _ => Err(invalid("unexpected mux frame tag")),
        }
    }

    /// Requests a Protocol 24 binary `GridWire` viewport snapshot (`SnapshotGrid`).
    /// Returns `Err(Unsupported | InvalidData)` when the peer predates Protocol 24 so callers
    /// can fall back cleanly to legacy `Client::snapshot`.
    pub fn request_snapshot_grid(
        stream: &mut std::os::unix::net::UnixStream,
        id: SessionId,
        offset: usize,
    ) -> io::Result<Frame> {
        write_message(stream, &Request::SnapshotGrid { id, offset }, REQUEST_LIMIT)?;
        let mut header = [0u8; 5];
        stream.read_exact(&mut header)?;
        let (tag, len) = raw_frame_length(header, RESPONSE_LIMIT)?;
        let mut body = vec![0u8; len];
        stream.read_exact(&mut body)?;
        match tag {
            BINARY_VIEWPORT_FRAME => {
                let frame = decode_binary_viewport_frame_p24_into(&body, None, false)?;
                if frame.session.id != id {
                    return Err(invalid("wrong session in binary snapshot"));
                }
                Ok(frame)
            }
            VERSION => match decode::<Response>(&body)? {
                Response::Frame(mut frame) => {
                    frame.session.size.validate()?;
                    if frame.session.id != id {
                        return Err(invalid("wrong session in snapshot"));
                    }
                    if frame.history_rows > crate::session::MAX_SCROLLBACK
                        || frame.offset > frame.history_rows
                    {
                        return Err(invalid("invalid history offset"));
                    }
                    crate::graphics::hydrate(&mut frame.pictures, &[])?;
                    Ok(*frame)
                }
                Response::Error { code, message } => Err(io::Error::new(code.into(), message)),
                _ => Err(invalid("unexpected snapshot response")),
            },
            _ => Err(invalid("unexpected snapshot frame tag")),
        }
    }
}

pub(crate) fn encode_mux_ack(id: SessionId, error: Option<&io::Error>) -> Vec<u8> {
    let code = error.map_or(0u32, |e| u32::from(ErrorCode::from(e.kind()).as_u8()));
    let mut buf = Vec::with_capacity(25);
    buf.push(MUX_ACK_FRAME);
    buf.extend_from_slice(&20u32.to_be_bytes());
    buf.extend_from_slice(id.as_bytes());
    buf.extend_from_slice(&code.to_be_bytes());
    buf
}

pub(crate) fn decode_mux_ack(body: &[u8]) -> io::Result<(SessionId, Option<io::Error>)> {
    if body.len() != 20 {
        return Err(invalid("invalid mux ack frame length"));
    }
    let id = SessionId::from_bytes(body[..16].try_into().unwrap());
    let code = u32::from_be_bytes([body[16], body[17], body[18], body[19]]);
    let err = if code == 0 {
        None
    } else {
        let kind: io::ErrorKind = ErrorCode::from_u8(code as u8).into();
        Some(io::Error::new(kind, "mux request failed"))
    };
    Ok((id, err))
}

pub(crate) fn encode_mux_ended(id: SessionId, code: ErrorCode, message: &str) -> Vec<u8> {
    let mut end = message.len().min(4096);
    while end > 0 && !message.is_char_boundary(end) {
        end -= 1;
    }
    let msg = &message.as_bytes()[..end];
    let body_len = 17 + msg.len();
    let mut buf = Vec::with_capacity(5 + body_len);
    buf.push(MUX_ENDED_FRAME);
    buf.extend_from_slice(&(body_len as u32).to_be_bytes());
    buf.extend_from_slice(id.as_bytes());
    buf.push(code.as_u8());
    buf.extend_from_slice(msg);
    buf
}

pub(crate) fn decode_mux_ended(body: &[u8]) -> io::Result<(SessionId, io::Error)> {
    if body.len() < 17 || body.len() > 4096 + 17 {
        return Err(invalid("invalid mux ended frame length"));
    }
    let id = SessionId::from_bytes(body[..16].try_into().unwrap());
    let kind: io::ErrorKind = ErrorCode::from_u8(body[16]).into();
    let msg = std::str::from_utf8(&body[17..])
        .map_err(|_| invalid("invalid mux ended utf-8"))?
        .to_owned();
    Ok((id, io::Error::new(kind, msg)))
}

pub(crate) fn raw_frame_length(header: [u8; 5], json_limit: usize) -> io::Result<(u8, usize)> {
    let [version, a, b, c, d] = header;
    let len = u32::from_be_bytes([a, b, c, d]) as usize;
    match version {
        VERSION => {
            if !(1..=json_limit).contains(&len) {
                return Err(invalid("invalid frame length"));
            }
            Ok((version, len))
        }
        BINARY_INPUT_FRAME => {
            if !(16..=16 + INPUT_LIMIT).contains(&len) {
                return Err(invalid("invalid binary input frame length"));
            }
            Ok((version, len))
        }
        BINARY_VIEWPORT_FRAME => {
            if !(4..=RESPONSE_LIMIT).contains(&len) {
                return Err(invalid("invalid binary viewport frame length"));
            }
            Ok((version, len))
        }
        MUX_ACK_FRAME => {
            if len != 20 {
                return Err(invalid("invalid mux ack frame length"));
            }
            Ok((version, len))
        }
        MUX_ENDED_FRAME => {
            if !(17..=4096 + 17).contains(&len) {
                return Err(invalid("invalid mux ended frame length"));
            }
            Ok((version, len))
        }
        BINARY_MUX_CREDIT_FRAME => {
            if len != 16 {
                return Err(invalid("invalid binary mux credit frame length"));
            }
            Ok((version, len))
        }
        crate::fd_pass::HANDOFF_FRAME => {
            if !(1..=REQUEST_LIMIT).contains(&len) {
                return Err(invalid("invalid handoff frame length"));
            }
            Ok((version, len))
        }
        _ => Err(invalid("unsupported IPC version")),
    }
}

pub(crate) fn length(header: [u8; 5], limit: usize) -> io::Result<usize> {
    let [version, a, b, c, d] = header;
    if version != VERSION {
        return Err(invalid("unsupported IPC version"));
    }
    let len = u32::from_be_bytes([a, b, c, d]) as usize;
    if !(1..=limit).contains(&len) {
        return Err(invalid("invalid frame length"));
    }
    Ok(len)
}

pub(crate) fn decode<T: DeserializeOwned>(bytes: &[u8]) -> io::Result<T> {
    serde_json::from_slice(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// Blocking read of one message. A closed stream yields `UnexpectedEof`.
pub(crate) fn read_message<T: DeserializeOwned>(
    reader: &mut impl Read,
    limit: usize,
) -> io::Result<T> {
    let mut header = [0; 5];
    reader.read_exact(&mut header)?;
    let mut body = vec![0; length(header, limit)?];
    reader.read_exact(&mut body)?;
    decode(&body)
}

pub(crate) fn write_message(
    writer: &mut impl Write,
    message: &impl Serialize,
    limit: usize,
) -> io::Result<()> {
    writer.write_all(&encode(message, limit)?)
}

/// Public fuzz/operator entry point decoding arbitrary wire bytes as Protocol 20-24 frames.
pub fn fuzz_wire_frame(data: &[u8]) {
    if let Some(&tag) = data.first()
        && data.len() >= 5
        && let Ok(header) = data[..5].try_into()
        && let Ok((_, len)) = raw_frame_length(header, RESPONSE_LIMIT)
        && data.len() >= 5 + len
    {
        let body = &data[5..5 + len];
        match tag {
            BINARY_INPUT_FRAME => {
                let _ = decode_binary_input_body(body);
                return;
            }
            BINARY_VIEWPORT_FRAME => {
                if body.first() == Some(&P24_VIEWPORT_MAGIC) {
                    if let Ok(frame) = decode_binary_viewport_frame_p24_into(body, None, false) {
                        let _ = frame.screen();
                    }
                    if body.len() >= 17 {
                        let sid = SessionId::from_bytes(body[1..17].try_into().unwrap());
                        let mut cache = std::collections::HashMap::new();
                        cache.insert(
                            sid,
                            Frame {
                                session: SessionInfo {
                                    id: sid,
                                    pid: 1,
                                    shell: PathBuf::from("/bin/sh"),
                                    args: Vec::new(),
                                    initial_cwd: PathBuf::from("/"),
                                    size: Size { rows: 4, cols: 10 },
                                    status: Status::Running,
                                    revision: 0,
                                    cwd: None,
                                    capabilities: SessionCapabilities::CURRENT,
                                    network: None,
                                    handle: None,
                                    handle_manual: false,
                                    agent_active: false,
                                    workspace_id: None,
                                },
                                offset: 0,
                                history_rows: 0,
                                alternate_screen: false,
                                title: String::new(),
                                application_cursor: false,
                                bracketed_paste: false,
                                vt: String::new(),
                                incremental: false,
                                grid_patch: Vec::new(),
                                links: Vec::new(),
                                pictures: Vec::new(),
                                cwd: None,
                                clipboard: None,
                                bell: 0,
                                program: None,
                                shell: None,
                            },
                        );
                        if let Ok(frame) =
                            decode_binary_viewport_frame_p24_into(body, Some(&mut cache), true)
                        {
                            let _ = frame.screen();
                        }
                    }
                } else if let Ok(frame) = decode_binary_viewport_frame(body) {
                    let _ = frame.screen();
                }
                return;
            }
            MUX_ACK_FRAME => {
                let _ = decode_mux_ack(body);
                return;
            }
            MUX_ENDED_FRAME => {
                let _ = decode_mux_ended(body);
                return;
            }
            BINARY_MUX_CREDIT_FRAME => {
                let _ = decode_mux_credit(body);
                return;
            }
            _ => {}
        }
    }
    let _ = crate::graphics::validate_png_header(data);
    let _ = crate::graphics::validate_jpeg_header(data);
    let _ = crate::graphics::decode_pictures_binary(data);
    let mut parser = retty_vt::Parser::new(
        std::num::NonZeroU16::new(4).unwrap(),
        std::num::NonZeroU16::new(10).unwrap(),
        0,
    );
    let _ = parser.screen_mut().apply_viewport_patch(data);
    let mut cursor = io::Cursor::new(data);
    let _ = read_message::<Request>(&mut cursor, REQUEST_LIMIT);
    let mut cursor = io::Cursor::new(data);
    let _ = read_message::<Response>(&mut cursor, RESPONSE_LIMIT);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let request = Request::Input {
            id: SessionId::new_v4(),
            bytes: b"echo hi\r".to_vec(),
        };
        let bytes = encode(&request, REQUEST_LIMIT).unwrap();
        assert_eq!(bytes[0], VERSION);
        assert_eq!(
            length(bytes[..5].try_into().unwrap(), REQUEST_LIMIT).unwrap(),
            bytes.len() - 5
        );
        let decoded: Request = read_message(&mut &bytes[..], REQUEST_LIMIT).unwrap();
        assert_eq!(decoded, request);
    }

    #[test]
    fn limits_and_versions() {
        let full = Request::Input {
            id: SessionId::nil(),
            bytes: vec![255; INPUT_LIMIT],
        };
        assert!(
            encode(&full, REQUEST_LIMIT).is_ok(),
            "a full input chunk must fit in a request"
        );
        let over = Request::Input {
            id: SessionId::nil(),
            bytes: vec![255; REQUEST_LIMIT],
        };
        assert_eq!(
            encode(&over, REQUEST_LIMIT).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );

        let header = |v: u8, len: u32| {
            let mut h = [v, 0, 0, 0, 0];
            h[1..].copy_from_slice(&len.to_be_bytes());
            h
        };
        assert!(length(header(VERSION, 10), 10).is_ok());
        assert!(length(header(VERSION, 11), 10).is_err());
        assert!(length(header(VERSION, 0), 10).is_err());
        assert!(length(header(2, 5), 10).is_err());
        // An oversized header is rejected before the body is read.
        let mut stream = &header(VERSION, u32::MAX)[..];
        assert!(read_message::<Request>(&mut stream, REQUEST_LIMIT).is_err());
    }

    #[test]
    fn truncated_and_malformed() {
        let bytes = encode(&Request::List { cached: false }, REQUEST_LIMIT).unwrap();
        let err =
            read_message::<Request>(&mut &bytes[..bytes.len() - 1], REQUEST_LIMIT).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
        let bad = encode(
            &serde_json::json!({"op": "resize", "id": SessionId::nil()}),
            REQUEST_LIMIT,
        )
        .unwrap();
        let err = read_message::<Request>(&mut &bad[..], REQUEST_LIMIT).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn build_id_tracks_protocol_and_source() {
        let mut parts = build_id().split('+');
        assert_eq!(parts.next(), Some(env!("CARGO_PKG_VERSION")));
        assert_eq!(
            parts.next(),
            Some(format!("protocol.{PROTOCOL_VERSION}").as_str())
        );
        let fingerprint = parts.next().unwrap();
        assert_eq!(fingerprint.len(), 64);
        assert!(fingerprint.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(parts.next(), None);
        const { assert!(PROTOCOL_VERSION >= 2) };
    }

    #[test]
    fn new_requests_stay_compatible() {
        // Default attaches look exactly like protocol 1, so older daemons still accept them.
        let attach = Request::Attach {
            id: SessionId::nil(),
            interval_ms: None,
        };
        assert_eq!(
            serde_json::to_value(&attach).unwrap(),
            serde_json::json!({"op": "attach", "id": SessionId::nil()})
        );
        let old: Request =
            serde_json::from_value(serde_json::json!({"op": "attach", "id": SessionId::nil()}))
                .unwrap();
        assert_eq!(old, attach);
        let shutdown: Request = serde_json::from_str(r#"{"op":"shutdown"}"#).unwrap();
        assert_eq!(shutdown, Request::Shutdown { force: false });
        let interval: Request = serde_json::from_str(r#"{"op":"interval","ms":500}"#).unwrap();
        assert_eq!(interval, Request::Interval { ms: 500 });
        let hello = serde_json::to_value(Response::Hello(DaemonInfo {
            protocol: 2,
            build: "b".into(),
            pid: 7,
            sessions: 1,
        }))
        .unwrap();
        assert_eq!(
            hello,
            serde_json::json!({"hello": {"protocol": 2, "build": "b", "pid": 7, "sessions": 1}})
        );
    }

    #[test]
    fn session_capabilities_default_conservatively_and_ignore_future_fields() {
        let legacy = serde_json::json!({
            "id": SessionId::nil(),
            "pid": 42,
            "shell": "/bin/sh",
            "args": [],
            "initial_cwd": "/",
            "size": {"rows": 30, "cols": 100},
            "status": "running",
            "revision": 7,
            "future_holder_field": {"anything": true}
        });
        let old: SessionInfo = serde_json::from_value(legacy).unwrap();
        assert_eq!(old.capabilities, SessionCapabilities::default());
        assert!(!old.capabilities.hyperlinks);
        assert!(!old.capabilities.logical_history);
        assert!(!old.capabilities.graphics);
        assert!(!old.capabilities.palette);
        assert!(old.network.is_none());

        let mut current = serde_json::to_value(SessionInfo {
            capabilities: SessionCapabilities::CURRENT,
            network: Some(SessionNetworkInfo {
                requested: RequestedNetMode::EnvOnly,
                actual_driver: ActualNetDriver::Env,
                health: SessionNetHealth::Working,
                capability: SessionNetCapability::DualStack,
                reason: None,
                upstream_port: Some(21000),
                upstream_generation: 3,
            }),
            ..old
        })
        .unwrap();
        current["capabilities"]["future_feature"] = serde_json::json!(true);
        current["network"]["future_net_field"] = serde_json::json!("ignored");
        let decoded: SessionInfo = serde_json::from_value(current).unwrap();
        assert_eq!(decoded.capabilities, SessionCapabilities::CURRENT);
        assert_eq!(
            decoded.network.as_ref().map(|n| (
                n.requested,
                n.actual_driver,
                n.health,
                n.capability,
                n.upstream_port,
                n.upstream_generation,
            )),
            Some((
                RequestedNetMode::EnvOnly,
                ActualNetDriver::Env,
                SessionNetHealth::Working,
                SessionNetCapability::DualStack,
                Some(21000),
                3,
            ))
        );

        // Legacy holder payload containing removed `auto` / `ebpf` / `cgroup_id` decodes safely.
        let legacy_ebpf = serde_json::json!({
            "requested": "auto",
            "actual_driver": "ebpf",
            "health": "working",
            "capability": "dual_stack",
            "upstream_port": 21000,
            "upstream_generation": 1,
            "cgroup_id": 42
        });
        let legacy_net: SessionNetworkInfo = serde_json::from_value(legacy_ebpf).unwrap();
        assert_eq!(legacy_net.requested, RequestedNetMode::EnvOnly);
        assert_eq!(legacy_net.actual_driver, ActualNetDriver::Unknown);
        assert_eq!(legacy_net.upstream_port, Some(21000));
    }

    #[test]
    fn binary_input_round_trips_and_observe_omits_false_delta() {
        let id = SessionId::new_v4();
        let payload = b"echo binary\x00\xff\r";
        let frame = encode_binary_input(id, payload).unwrap();
        assert_eq!(frame[0], BINARY_INPUT_FRAME);
        let (ver, len) = raw_frame_length(frame[..5].try_into().unwrap(), REQUEST_LIMIT).unwrap();
        assert_eq!(ver, BINARY_INPUT_FRAME);
        assert_eq!(len, frame.len() - 5);
        let (decoded_id, decoded_bytes) = decode_binary_input_body(&frame[5..]).unwrap();
        assert_eq!(decoded_id, id);
        assert_eq!(decoded_bytes, payload);

        // Oversized binary input is rejected cleanly.
        assert!(encode_binary_input(id, &vec![0u8; INPUT_LIMIT + 1]).is_err());
        assert!(decode_binary_input_body(&[0u8; 15]).is_err());

        // Non-delta Observe omits "delta" for Protocol 7..17 compatibility.
        let observe = Request::Observe { id, delta: false };
        assert_eq!(
            serde_json::to_value(&observe).unwrap(),
            serde_json::json!({"op": "observe", "id": id})
        );
        let old: Request =
            serde_json::from_value(serde_json::json!({"op": "observe", "id": id})).unwrap();
        assert_eq!(old, observe);
        let delta = Request::Observe { id, delta: true };
        assert_eq!(
            serde_json::to_value(&delta).unwrap(),
            serde_json::json!({"op": "observe", "id": id, "delta": true})
        );

        let wave2_reqs = [
            Request::CachePut {
                name: "report.pdf".into(),
                bytes: 128,
                inbox: true,
            },
            Request::DialTcp {
                host: "127.0.0.1".into(),
                port: 8080,
            },
        ];
        for req in wave2_reqs {
            let wire = encode(&req, REQUEST_LIMIT).unwrap();
            let decoded: Request = read_message(&mut &wire[..], REQUEST_LIMIT).unwrap();
            assert_eq!(decoded, req);
        }
    }

    #[test]
    fn error_codes_map_to_kinds() {
        let busy = Response::error(&io::Error::new(io::ErrorKind::ResourceBusy, "running"));
        let Response::Error { code, .. } = busy else {
            panic!()
        };
        assert_eq!(code, ErrorCode::Busy);
        assert_eq!(io::ErrorKind::from(code), io::ErrorKind::ResourceBusy);
        let response = Response::error(&io::Error::new(io::ErrorKind::NotFound, "session lost"));
        let Response::Error { code, .. } = response else {
            panic!()
        };
        assert_eq!(io::ErrorKind::from(code), io::ErrorKind::NotFound);
        assert_eq!(
            ErrorCode::from(io::ErrorKind::TimedOut),
            ErrorCode::TimedOut
        );
        assert_eq!(
            ErrorCode::from(io::ErrorKind::PermissionDenied),
            ErrorCode::PermissionDenied
        );
        assert_eq!(
            ErrorCode::from(io::ErrorKind::NotConnected),
            ErrorCode::NotConnected
        );
        assert_eq!(
            ErrorCode::from(io::ErrorKind::Unsupported),
            ErrorCode::Unsupported
        );
        assert_eq!(ErrorCode::from(io::ErrorKind::WouldBlock), ErrorCode::Other);
        assert_eq!(
            Size { rows: 1, cols: 80 }.validate().unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }

    fn make_128_commands(first_line: u64) -> crate::shell::State {
        let commands = (0..128u64)
            .map(|i| crate::shell::Command {
                prompt: crate::shell::Position {
                    line: first_line + i * 3,
                    column: 0,
                },
                input: Some(crate::shell::Position {
                    line: first_line + i * 3,
                    column: 12,
                }),
                output: Some(crate::shell::Position {
                    line: first_line + i * 3 + 1,
                    column: 0,
                }),
                end: Some(crate::shell::Position {
                    line: first_line + i * 3 + 2,
                    column: 0,
                }),
                exit_code: Some((i % 2) as u32),
            })
            .collect();
        crate::shell::State {
            first_line,
            commands,
        }
    }

    fn test_session_info(id: SessionId, rows: u16, cols: u16, revision: u64) -> SessionInfo {
        SessionInfo {
            id,
            pid: 4242,
            shell: PathBuf::from("/bin/zsh"),
            args: vec!["-l".into()],
            initial_cwd: PathBuf::from("/home/dev/workspace"),
            size: Size { rows, cols },
            status: Status::Running,
            revision,
            cwd: Some(PathBuf::from("/home/dev/workspace/project")),
            capabilities: SessionCapabilities::CURRENT,
            network: Some(SessionNetworkInfo {
                requested: RequestedNetMode::EnvOnly,
                actual_driver: ActualNetDriver::Env,
                health: SessionNetHealth::Working,
                capability: SessionNetCapability::DualStack,
                reason: None,
                upstream_port: Some(21000),
                upstream_generation: 1,
            }),
            handle: Some("term01".into()),
            handle_manual: false,
            agent_active: false,
            workspace_id: Some("ws-main".into()),
        }
    }

    #[test]
    fn binary_mux_credit_0x87_round_trips_and_rejects_malformed() {
        let id = SessionId::new_v4();
        let bin = encode_mux_credit(id);
        assert_eq!(bin.len(), 21);
        assert_eq!(bin[0], BINARY_MUX_CREDIT_FRAME);
        let (tag, len) = raw_frame_length(bin[..5].try_into().unwrap(), REQUEST_LIMIT).unwrap();
        assert_eq!(tag, BINARY_MUX_CREDIT_FRAME);
        assert_eq!(len, 16);
        assert_eq!(decode_mux_credit(&bin[5..]).unwrap(), id);

        let json_credit = encode(&Request::MuxCredit { id }, REQUEST_LIMIT).unwrap();
        assert!(json_credit.len() >= 65);
        assert!(bin.len() * 3 < json_credit.len());

        // Malformed lengths are rejected cleanly.
        let mut bad_hdr = [BINARY_MUX_CREDIT_FRAME, 0, 0, 0, 15];
        assert!(raw_frame_length(bad_hdr, REQUEST_LIMIT).is_err());
        bad_hdr[4] = 17;
        assert!(raw_frame_length(bad_hdr, REQUEST_LIMIT).is_err());
        assert!(decode_mux_credit(&[0u8; 15]).is_err());
        assert!(decode_mux_credit(&[0u8; 17]).is_err());
    }

    #[test]
    fn protocol_24_steady_state_echo_spinner_scroll_and_delta_transitions() {
        use std::collections::HashMap;
        use std::num::NonZeroU16;

        let id = SessionId::new_v4();
        let mut parser = retty_vt::Parser::new(
            NonZeroU16::new(40).unwrap(),
            NonZeroU16::new(120).unwrap(),
            4000,
        );
        parser.process(b"user@host:~/project$ ");

        let mut grid_v1 = retty_vt::GridWireState::default();
        let mut grid_v2 = retty_vt::GridWireState::default();
        let mut delta_enc = MuxDeltaEncoder::default();
        let mut dec_cache: HashMap<SessionId, Frame> = HashMap::new();

        let base_shell = make_128_commands(100);
        let make_frame = |rev: u64,
                          patch: Vec<u8>,
                          inc: bool,
                          history_rows: usize,
                          shell: Option<crate::shell::State>| Frame {
            session: test_session_info(id, 40, 120, rev),
            offset: 0,
            history_rows,
            alternate_screen: false,
            title: "dev@host: ~/project".into(),
            application_cursor: false,
            bracketed_paste: true,
            vt: String::new(),
            incremental: inc,
            grid_patch: patch,
            links: Vec::new(),
            pictures: Vec::new(),
            cwd: Some(PathBuf::from("/home/dev/workspace/project")),
            clipboard: Some((1, "copied-text".into())),
            bell: 2,
            program: Some((1, crate::program::State::Working)),
            shell,
        };

        // Initial baseline frame (rev 1).
        let (p1_v1, inc1_v1) = parser.screen().encode_viewport_patch(Some(&mut grid_v1));
        let (p1_v2, inc1_v2) = parser.screen().encode_viewport_patch_v2(Some(&mut grid_v2));
        let f1_v1 = make_frame(1, p1_v1, inc1_v1, 500, Some(base_shell.clone()));
        let f1_v2 = make_frame(1, p1_v2, inc1_v2, 500, Some(base_shell.clone()));
        let wire1_v1 = encode_binary_viewport_frame(&f1_v1).unwrap();
        let wire1_v2 = delta_enc.encode_frame(&f1_v2).unwrap();
        let d1 = decode_binary_viewport_frame_p24_into(&wire1_v2[5..], Some(&mut dec_cache), true)
            .unwrap();
        assert_eq!(d1.session, f1_v2.session);
        assert_eq!(d1.shell, Some(base_shell.clone()));
        assert_eq!(d1.title, "dev@host: ~/project");
        assert!(wire1_v1.len() > 10_000);

        // (a1) Steady-state 1-char echo with 128 OSC 133 commands.
        parser.process(b"a");
        let (pe_v1, ince_v1) = parser.screen().encode_viewport_patch(Some(&mut grid_v1));
        let (pe_v2, ince_v2) = parser.screen().encode_viewport_patch_v2(Some(&mut grid_v2));
        let fe_v1 = make_frame(2, pe_v1, ince_v1, 500, Some(base_shell.clone()));
        let fe_v2 = make_frame(2, pe_v2, ince_v2, 500, Some(base_shell.clone()));
        let wire_echo_v1 = encode_binary_viewport_frame(&fe_v1).unwrap();
        let wire_echo_v2 = delta_enc.encode_frame(&fe_v2).unwrap();
        assert!(
            wire_echo_v2.len() <= 100,
            "P24 1-char echo must be <= 100 B (got {} B vs P23 {} B)",
            wire_echo_v2.len(),
            wire_echo_v1.len()
        );
        // Zero JSON metadata on steady-state frame.
        let echo_flags = u16::from_be_bytes([wire_echo_v2[34], wire_echo_v2[35]]);
        assert_eq!(echo_flags & P24_FLAG_HAS_DELTA_META, 0);
        assert_eq!(echo_flags & P24_FLAG_HAS_PICTURES_BIN, 0);
        let de =
            decode_binary_viewport_frame_p24_into(&wire_echo_v2[5..], Some(&mut dec_cache), true)
                .unwrap();
        assert_eq!(de.session.revision, 2);
        assert!(de.incremental);
        assert!(
            de.shell.is_none(),
            "unchanged shell should be elided on desktop"
        );
        assert!(
            de.clipboard.is_none(),
            "unchanged clipboard should be elided"
        );
        assert_eq!(de.title, "dev@host: ~/project");
        assert_eq!(de.bell, 2);

        // (a2) 100-frame 60Hz spinner stream.
        let spinner = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
        let mut spinner_v1_total = 0usize;
        let mut spinner_v2_total = 0usize;
        for i in 0..100usize {
            parser.process(format!("\r{} Building step {i:02}/99...", spinner[i % 10]).as_bytes());
            let (pv1, iv1) = parser.screen().encode_viewport_patch(Some(&mut grid_v1));
            let (pv2, iv2) = parser.screen().encode_viewport_patch_v2(Some(&mut grid_v2));
            let fv1 = make_frame(3 + i as u64, pv1, iv1, 500, Some(base_shell.clone()));
            let fv2 = make_frame(3 + i as u64, pv2, iv2, 500, Some(base_shell.clone()));
            spinner_v1_total += encode_binary_viewport_frame(&fv1).unwrap().len();
            let w2 = delta_enc.encode_frame(&fv2).unwrap();
            spinner_v2_total += w2.len();
            let _ = decode_binary_viewport_frame_p24_into(&w2[5..], Some(&mut dec_cache), true)
                .unwrap();
        }
        assert!(
            spinner_v2_total * 100 < spinner_v1_total,
            "100-frame spinner must be >100x smaller (P24={spinner_v2_total} B vs P23={spinner_v1_total} B)"
        );

        // Delta transitions: title clear, cwd clear, program clear, bell bump, shell.first_line bump.
        let mut f_change = fe_v2.clone();
        f_change.session.revision = 200;
        f_change.title = String::new();
        f_change.cwd = None;
        f_change.program = None;
        f_change.bell = 5;
        let mut bumped_shell = base_shell.clone();
        bumped_shell.first_line = 101;
        f_change.shell = Some(bumped_shell.clone());
        let w_change = delta_enc.encode_frame(&f_change).unwrap();
        let change_flags = u16::from_be_bytes([w_change[34], w_change[35]]);
        assert_ne!(change_flags & P24_FLAG_HAS_SHELL_FIRST_LINE, 0);
        // `shell` commands array must NOT be serialized when only `first_line` changed.
        assert!(w_change.len() < 300, "delta was {} B", w_change.len());
        let d_change =
            decode_binary_viewport_frame_p24_into(&w_change[5..], Some(&mut dec_cache), true)
                .unwrap();
        assert_eq!(d_change.title, "");
        assert_eq!(d_change.cwd, None);
        assert_eq!(d_change.program, None);
        assert_eq!(d_change.bell, 5);
        assert_eq!(d_change.shell, Some(bumped_shell));

        // Clearing `shell` from `Some -> None` on an incremental frame emits an explicit empty
        // `State` under `elide_unchanged_shell = true` so `Commands::restore` clears desktop state;
        // a following unchanged incremental frame elides `shell` back to `None`.
        let mut f_clear_shell = f_change.clone();
        f_clear_shell.session.revision = 201;
        f_clear_shell.shell = None;
        let w_clear_shell = delta_enc.encode_frame(&f_clear_shell).unwrap();
        let d_clear_shell =
            decode_binary_viewport_frame_p24_into(&w_clear_shell[5..], Some(&mut dec_cache), true)
                .unwrap();
        assert_eq!(d_clear_shell.shell, Some(crate::shell::State::default()));
        assert_eq!(
            crate::shell::Commands::restore(d_clear_shell.shell).state(),
            None
        );

        let mut f_after_clear = f_clear_shell;
        f_after_clear.session.revision = 202;
        let w_after_clear = delta_enc.encode_frame(&f_after_clear).unwrap();
        let d_after_clear =
            decode_binary_viewport_frame_p24_into(&w_after_clear[5..], Some(&mut dec_cache), true)
                .unwrap();
        assert_eq!(d_after_clear.shell, None);

        // (b) 240x80 1-line scroll with OP_SCROLL v2 and 128 OSC 133 commands.
        let id2 = SessionId::new_v4();
        let mut big = retty_vt::Parser::new(
            NonZeroU16::new(80).unwrap(),
            NonZeroU16::new(240).unwrap(),
            4000,
        );
        for row in 0..80 {
            big.process(format!("row-{row:03} {}\r\n", "x".repeat(180)).as_bytes());
        }
        let mut g2_v1 = retty_vt::GridWireState::default();
        let mut g2_v2 = retty_vt::GridWireState::default();
        let mut enc2 = MuxDeltaEncoder::default();
        let mut mirror2 = retty_vt::Parser::new(
            NonZeroU16::new(80).unwrap(),
            NonZeroU16::new(240).unwrap(),
            0,
        );
        let (bf1, binc1) = big.screen().encode_viewport_patch(Some(&mut g2_v1));
        let (bf2, binc2) = big.screen().encode_viewport_patch_v2(Some(&mut g2_v2));
        let big_shell = make_128_commands(50);
        let mut big_frame = Frame {
            session: test_session_info(id2, 80, 240, 1),
            offset: 0,
            history_rows: 1000,
            alternate_screen: false,
            title: "big".into(),
            application_cursor: false,
            bracketed_paste: false,
            vt: String::new(),
            incremental: binc2,
            grid_patch: bf2,
            links: Vec::new(),
            pictures: Vec::new(),
            cwd: None,
            clipboard: None,
            bell: 0,
            program: None,
            shell: Some(big_shell.clone()),
        };
        let w_big0 = enc2.encode_frame(&big_frame).unwrap();
        let d_big0 =
            decode_binary_viewport_frame_p24_into(&w_big0[5..], Some(&mut dec_cache), true)
                .unwrap();
        mirror2
            .screen_mut()
            .apply_viewport_patch(&d_big0.grid_patch)
            .unwrap();
        let _ = (bf1, binc1);

        // Scroll 1 line on 240x80 with shell.first_line incrementing (absolute command coords unchanged).
        big.process(b"new-bottom-line-080\r\n");
        let (sp_v1, sinc_v1) = big.screen().encode_viewport_patch(Some(&mut g2_v1));
        let (sp_v2, sinc_v2) = big.screen().encode_viewport_patch_v2(Some(&mut g2_v2));
        let mut scrolled_shell = big_shell;
        scrolled_shell.first_line = 51;
        let mut big_v1 = big_frame.clone();
        big_v1.session.revision = 2;
        big_v1.history_rows = 1001;
        big_v1.incremental = sinc_v1;
        big_v1.grid_patch = sp_v1;
        big_v1.shell = Some(scrolled_shell.clone());
        let wire_scroll_v1 = encode_binary_viewport_frame(&big_v1).unwrap();

        big_frame.session.revision = 2;
        big_frame.history_rows = 1001;
        big_frame.incremental = sinc_v2;
        big_frame.grid_patch = sp_v2;
        big_frame.shell = Some(scrolled_shell);
        let wire_scroll_v2 = enc2.encode_frame(&big_frame).unwrap();
        assert!(
            wire_scroll_v2.len() <= 200,
            "P24 240x80 1-line scroll must be <= 200 B (got {} B vs P23 {} B)",
            wire_scroll_v2.len(),
            wire_scroll_v1.len()
        );
        let d_scroll =
            decode_binary_viewport_frame_p24_into(&wire_scroll_v2[5..], Some(&mut dec_cache), true)
                .unwrap();
        mirror2
            .screen_mut()
            .apply_viewport_patch(&d_scroll.grid_patch)
            .unwrap();
        assert_eq!(mirror2.screen().contents(), big.screen().contents());
        assert_eq!(d_scroll.shell.as_ref().unwrap().first_line, 51);
        assert_eq!(d_scroll.shell.as_ref().unwrap().commands.len(), 128);
        eprintln!(
            "[BENCH-WIRE] 40x120_128cmd_echo: p23={} B -> p24={} B ({:.1}x) | 100f_spinner: p23={} B -> p24={} B ({:.1}x) | 240x80_1line_scroll: p23={} B -> p24={} B ({:.1}x)",
            wire_echo_v1.len(),
            wire_echo_v2.len(),
            wire_echo_v1.len() as f64 / wire_echo_v2.len() as f64,
            spinner_v1_total,
            spinner_v2_total,
            spinner_v1_total as f64 / spinner_v2_total as f64,
            wire_scroll_v1.len(),
            wire_scroll_v2.len(),
            wire_scroll_v1.len() as f64 / wire_scroll_v2.len() as f64,
        );
    }

    #[test]
    fn fuzz_wire_frame_handles_protocol_24_frames_and_mutations() {
        use std::num::NonZeroU16;
        let id = SessionId::new_v4();
        let credit = encode_mux_credit(id);
        for len in 0..=credit.len() {
            fuzz_wire_frame(&credit[..len]);
        }

        let mut parser =
            retty_vt::Parser::new(NonZeroU16::new(4).unwrap(), NonZeroU16::new(10).unwrap(), 0);
        parser.process(b"hello");
        let mut grid = retty_vt::GridWireState::default();
        let (patch1, inc1) = parser.screen().encode_viewport_patch_v2(Some(&mut grid));
        let mut enc = MuxDeltaEncoder::default();
        let frame1 = Frame {
            session: test_session_info(id, 4, 10, 1),
            offset: 0,
            history_rows: 0,
            alternate_screen: false,
            title: "t".into(),
            application_cursor: false,
            bracketed_paste: false,
            vt: String::new(),
            incremental: inc1,
            grid_patch: patch1,
            links: Vec::new(),
            pictures: Vec::new(),
            cwd: None,
            clipboard: None,
            bell: 0,
            program: None,
            shell: None,
        };
        let wire1 = enc.encode_frame(&frame1).unwrap();
        for len in 0..=wire1.len() {
            fuzz_wire_frame(&wire1[..len]);
        }

        parser.process(b"!");
        let (patch2, inc2) = parser.screen().encode_viewport_patch_v2(Some(&mut grid));
        let mut frame2 = frame1;
        frame2.session.revision = 2;
        frame2.incremental = inc2;
        frame2.grid_patch = patch2;
        let wire2 = enc.encode_frame(&frame2).unwrap();
        for len in 0..=wire2.len() {
            fuzz_wire_frame(&wire2[..len]);
        }
        // Flip reserved flag bits and verify graceful error without panic.
        let mut mutated = wire2.clone();
        mutated[34] |= 0x80;
        fuzz_wire_frame(&mutated);
    }
}
