use std::collections::VecDeque;
use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
#[cfg(all(test, unix))]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use rune::Waker;

#[cfg(all(test, unix))]
use crate::render::{Overlay, Palette};

mod frame;

pub const INITIAL_ROWS: u16 = 30;
pub const INITIAL_COLS: u16 = 100;
/// Total PTY bytes one UI pass may parse across every terminal. Keeping this
/// shared prevents a bank of busy background tabs from multiplying frame time.
const FRAME_DRAIN_BYTE_BUDGET: usize = 32 * 1024;
/// No single visible terminal may consume the whole frame's parsing budget.
#[cfg(all(test, unix))]
const VISIBLE_DRAIN_BYTE_BUDGET: usize = 16 * 1024;
/// Background terminals still make progress, but yield most throughput to the foreground.
#[cfg(all(test, unix))]
const HIDDEN_DRAIN_BYTE_BUDGET: usize = 2 * 1024;

/// Remaining terminal parsing work for one UI pass.
pub(crate) struct DrainBudget {
    #[cfg_attr(not(unix), allow(dead_code))]
    remaining: usize,
}

impl Default for DrainBudget {
    fn default() -> Self {
        Self {
            remaining: FRAME_DRAIN_BYTE_BUDGET,
        }
    }
}

pub type SharedWaker = Arc<Mutex<Option<Waker>>>;

pub(crate) fn wake(waker: &SharedWaker) {
    if let Ok(waker) = waker.lock()
        && let Some(waker) = waker.as_ref()
    {
        waker();
    }
}

/// Where a terminal's program runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalTarget {
    Local {
        shell: String,
    },
    Ssh {
        destination: String,
        port: Option<u16>,
        identity_file: Option<PathBuf>,
        control_path: PathBuf,
        /// Extra OpenSSH options. Network shares use the authenticated master separately.
        extra_args: Vec<String>,
        /// Variables exported in the remote shell.
        remote_env: Vec<(String, String)>,
    },
}

/// A program, its arguments and the local directory it starts in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchCommand {
    pub program: String,
    pub args: Vec<String>,
    /// Local working directory. Remote directories are handled inside `args`.
    pub cwd: Option<PathBuf>,
    /// Variables for the local process. Remote variables are exported inside `args`.
    pub env: Vec<(String, String)>,
}

impl LaunchCommand {
    /// Never execute a work page's initialization commands in an unintended
    /// default directory just because the saved directory was moved.
    pub fn checked_cwd(&self) -> Result<Option<&Path>, String> {
        if let Some(dir) = self.cwd.as_deref()
            && !dir.is_dir()
        {
            return Err(tr!("terminal.cwd", path = dir.display()));
        }
        Ok(self.cwd.as_deref())
    }
}

impl TerminalTarget {
    /// The command that starts this target in `cwd` with the page's variables `env`.
    pub fn launch(&self, cwd: &Path, env: &[(String, String)], init: &[String]) -> LaunchCommand {
        match self {
            Self::Local { shell } => LaunchCommand {
                program: shell.clone(),
                args: Vec::new(),
                cwd: Some(cwd.to_path_buf()),
                env: env.to_vec(),
            },
            Self::Ssh {
                destination,
                port,
                identity_file,
                control_path,
                extra_args,
                remote_env,
            } => {
                let mut args = vec!["-tt".to_owned(), retty_net::compression_option().to_owned()];
                // Windows OpenSSH has no Unix control socket. Start a normal
                // interactive session there, preserving the user's SSH config.
                if cfg!(unix) {
                    args.extend([
                        "-o".into(),
                        "ControlMaster=auto".into(),
                        "-o".into(),
                        "ControlPersist=10m".into(),
                        "-o".into(),
                        format!("ControlPath={}", control_path.display()),
                    ]);
                }
                args.extend(["-o".into(), "ServerAliveInterval=30".into()]);
                if let Some(port) = port {
                    args.push("-p".into());
                    args.push(port.to_string());
                }
                if let Some(identity_file) = identity_file {
                    args.push("-i".into());
                    args.push(identity_file.display().to_string());
                }
                args.extend(extra_args.iter().cloned());
                args.push("--".into());
                args.push(destination.clone());
                let exports: String = remote_env
                    .iter()
                    .chain(env)
                    .filter(|(key, _)| is_env_name(key))
                    .map(|(key, value)| format!("export {key}={}; ", shell_quote(value)))
                    .collect();
                let remote = cwd.to_string_lossy();
                let enter = if let Some(rest) = remote.strip_prefix("~/") {
                    format!("cd \"$HOME\"/{} && ", shell_quote(rest))
                } else if !remote.is_empty() && remote != "." && remote != "~" {
                    format!("cd {} && ", shell_quote(&remote))
                } else {
                    String::new()
                };
                // Initialization is part of the authenticated remote command, never
                // keystrokes that might accidentally answer an authentication prompt.
                let setup = if init.is_empty() {
                    String::new()
                } else {
                    format!("{{\n{}\n}}; ", init.join("\n"))
                };
                if !exports.is_empty() || !enter.is_empty() || !setup.is_empty() {
                    args.push(format!(
                        "{exports}{enter}{setup}exec \"${{SHELL:-/bin/sh}}\" -l"
                    ));
                }
                LaunchCommand {
                    program: "ssh".into(),
                    args,
                    cwd: None,
                    env: Vec::new(),
                }
            }
        }
    }

    pub fn display_name(&self) -> String {
        match self {
            Self::Local { shell } => Path::new(shell)
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("shell")
                .to_owned(),
            Self::Ssh {
                destination,
                port: Some(port),
                ..
            } => format!("ssh -p {port} {destination}"),
            Self::Ssh { destination, .. } => format!("ssh {destination}"),
        }
    }

    /// Creates the private directory OpenSSH needs for its control socket.
    pub fn prepare(&self) -> Result<(), String> {
        if let Self::Ssh {
            control_path,
            destination,
            ..
        } = self
            && let Some(parent) = control_path.parent()
        {
            let (user, host) = destination
                .split_once('@')
                .map_or((None, destination.as_str()), |(u, h)| (Some(u), h));
            if !crate::import::valid_host(host)
                || user.is_some_and(|u| !crate::import::valid_user(u))
            {
                return Err(tr!("ssh.invalid").into());
            }
            #[cfg(not(unix))]
            let _ = parent;
            #[cfg(unix)]
            {
                use std::os::unix::fs::{DirBuilderExt, MetadataExt};
                std::fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(parent)
                    .map_err(|e| tr!("ssh.controlDirectory", error = e))?;
                let meta = parent.symlink_metadata().map_err(|e| e.to_string())?;
                if !meta.is_dir()
                    || meta.uid() != nix::unistd::Uid::effective().as_raw()
                    || meta.mode() & 0o077 != 0
                {
                    return Err(tr!("ssh.privateDirectory").into());
                }
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
pub fn default_shell() -> String {
    if let Some(shell) = std::env::var("RETTY_SHELL")
        .ok()
        .filter(|shell| !shell.trim().is_empty())
    {
        return shell;
    }
    // Resolve a native shell even when launched from Explorer without SHELL.
    std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .map(|root| root.join(r"System32\WindowsPowerShell\v1.0\powershell.exe"))
        .filter(|path| path.is_file())
        .or_else(|| std::env::var_os("ComSpec").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("cmd.exe"))
        .to_string_lossy()
        .into_owned()
}

#[cfg(not(windows))]
pub fn default_shell() -> String {
    std::env::var("SHELL")
        .ok()
        .filter(|shell| !shell.is_empty())
        .unwrap_or_else(|| "/bin/sh".into())
}

/// Lifecycle of the program in a terminal.
#[cfg_attr(not(unix), allow(dead_code))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionStatus {
    Running,
    Connecting(String),
    Dormant,
    Exited(Option<u32>),
    Lost(String),
    Missing,
}

/// Collects terminal-to-host notifications from the VT stream.
#[derive(Default)]
pub struct Tracker {
    #[cfg(unix)]
    pub(crate) graphics: crate::graphics::Graphics,
    pub(crate) links: crate::hyperlinks::Links,
    pub(crate) replies: crate::queries::Replies,
    title: Option<String>,
    /// Directory reported by the shell with OSC 7.
    cwd: Option<PathBuf>,
    /// Incremented whenever OSC 0/2 title or OSC 7 cwd changes.
    title_revision: u64,
    /// Most recent OSC 52 clipboard write and its sequence number.
    clipboard: Option<(u64, String)>,
    bell: u64,
    shell: crate::shell::Commands,
    #[cfg(unix)]
    reports: retty_daemon::program::Reports,
    #[cfg(unix)]
    program: Option<retty_daemon::program::Signal>,
}

impl retty_vt::Callbacks for Tracker {
    fn set_window_title(&mut self, _: &mut retty_vt::Screen, title: &[u8]) {
        let title = String::from_utf8_lossy(title).trim().to_owned();
        let next = (!title.is_empty()).then_some(title);
        if self.title != next {
            self.title = next;
            self.title_revision = self.title_revision.wrapping_add(1);
        }
    }

    fn unhandled_csi(
        &mut self,
        screen: &mut retty_vt::Screen,
        a: Option<u8>,
        b: Option<u8>,
        params: &[&[u16]],
        op: char,
    ) {
        self.replies.csi(screen, a, b, params, op);
    }

    fn unhandled_dcs(&mut self, screen: &mut retty_vt::Screen, kind: u8, data: &[u8]) {
        self.replies.dcs(screen, kind, data);
    }

    fn on_scroll(&mut self, alternate_screen: bool) {
        self.shell.scroll(alternate_screen);
        #[cfg(unix)]
        self.graphics.scroll(alternate_screen, 1);
    }

    #[cfg(unix)]
    fn clear_display(&mut self, alternate: bool) {
        self.graphics.clear(alternate);
    }

    #[cfg(unix)]
    fn kitty_graphics(&mut self, screen: &mut retty_vt::Screen, data: &[u8]) {
        self.graphics.kitty(screen, data, &mut self.replies);
    }

    #[cfg(unix)]
    fn sixel(&mut self, screen: &mut retty_vt::Screen, params: &[u16], data: &[u8]) {
        self.graphics.sixel(screen, params, data);
    }

    fn osc_cancelled(&mut self, screen: &mut retty_vt::Screen) {
        self.links.cancel(screen);
    }

    fn unhandled_osc(&mut self, screen: &mut retty_vt::Screen, params: &[&[u8]]) {
        #[cfg(unix)]
        self.graphics.osc(screen, params);
        self.links.osc(screen, params);
        self.replies.osc(params);
        self.shell.osc(screen, params);
        #[cfg(unix)]
        {
            self.reports.osc(params);
            if self.reports.take_query() {
                self.replies.status(retty_daemon::program::REPLY);
            }
            self.program = self.reports.current();
        }
        if retty_vt::is_osc_notification(params) {
            self.bell += 1;
        }
        if let [b"7", url, ..] = params
            && let Some(path) = retty_vt::osc7_path(url)
            && self.cwd.as_ref() != Some(&path)
        {
            self.cwd = Some(path);
            self.title_revision = self.title_revision.wrapping_add(1);
        }
    }

    fn copy_to_clipboard(&mut self, _: &mut retty_vt::Screen, _ty: &[u8], data: &[u8]) {
        if let Some(text) = retty_vt::decode_base64(data)
            .filter(|b| !b.is_empty())
            .and_then(|bytes| String::from_utf8(bytes).ok())
        {
            let seq = self.clipboard.as_ref().map_or(1, |(seq, _)| seq + 1);
            self.clipboard = Some((seq, text));
        }
    }

    fn paste_from_clipboard(&mut self, _: &mut retty_vt::Screen, _ty: &[u8]) {
        // Clipboard reads are deliberately never answered.
    }

    fn audible_bell(&mut self, _: &mut retty_vt::Screen) {
        self.bell += 1;
    }
}

fn parser(rows: u16, cols: u16, scrollback: usize) -> retty_vt::Parser<Tracker> {
    retty_vt::Parser::new_with_callbacks(
        NonZeroU16::new(rows.max(1)).expect("rows are positive"),
        NonZeroU16::new(cols.max(1)).expect("cols are positive"),
        scrollback,
        Tracker::default(),
    )
}

#[cfg(all(test, unix))]
enum Event {
    Output(Vec<u8>),
    Frame(Box<retty_daemon::Frame>),
}

/// Maximum buffered raw PTY bytes waiting for the background parser thread before
/// applying backpressure to the PTY reader thread.
const DIRECT_RAW_QUEUE_CAP: usize = 512 * 1024;
/// Maximum parsed bytes buffered in `DirectBg::since_last_swap` waiting for the UI thread
/// to swap parsers. Once reached, `retty-pty-parse` pauses popping `raw_chunks` so
/// `DIRECT_RAW_QUEUE_CAP` applies natural PTY backpressure without OOMing.
const DIRECT_CATCHUP_BYTE_CAP: usize = 4 * 1024 * 1024;

enum CatchupOp {
    Chunk(Vec<u8>),
    Resize(NonZeroU16, NonZeroU16),
    SetScrollback(usize),
    ScrollbackSequence(Vec<usize>),
    ClearHistory,
    SetPalette(crate::queries::Colors),
}

fn apply_direct_op(
    parser: &mut retty_vt::Parser<Tracker>,
    op: &CatchupOp,
    keep_replies: bool,
) -> Vec<u8> {
    match op {
        CatchupOp::Chunk(bytes) => {
            let cur_scroll = parser.screen().scrollback();
            let previous_history = (cur_scroll != 0).then(|| parser.screen().scrollback_len());
            crate::queries::Replies::process(parser, bytes, |e| &mut e.replies);
            let replies = parser.callbacks_mut().replies.take();
            if let Some(previous) = previous_history {
                let added = parser.screen().scrollback_len().saturating_sub(previous);
                if added != 0 {
                    parser.screen_mut().set_scrollback(cur_scroll + added);
                }
            }
            if keep_replies { replies } else { Vec::new() }
        }
        CatchupOp::Resize(rows, cols) => {
            let cols_changed = parser.screen().size().1 != *cols;
            parser.callbacks_mut().replies.release();
            if cols_changed {
                parser.callbacks_mut().shell = Default::default();
            }
            parser.set_size(*rows, *cols);
            Vec::new()
        }
        CatchupOp::SetScrollback(rows) => {
            parser.screen_mut().set_scrollback(*rows);
            Vec::new()
        }
        CatchupOp::ScrollbackSequence(offsets) => {
            for &offset in offsets {
                parser.screen_mut().set_scrollback(offset);
            }
            Vec::new()
        }
        CatchupOp::ClearHistory => {
            let (screen, tracker) = parser.screen_and_callbacks_mut();
            tracker.shell.clear_history(screen);
            #[cfg(unix)]
            tracker
                .graphics
                .scroll(false, screen.scrollback_len() as i32);
            screen.clear_scrollback();
            tracker.links.clear(screen);
            Vec::new()
        }
        CatchupOp::SetPalette(colors) => {
            let (screen, tracker) = parser.screen_and_callbacks_mut();
            tracker.replies.set_colors(screen, *colors);
            let replies = tracker.replies.take();
            if keep_replies { replies } else { Vec::new() }
        }
    }
}

/// Shared state between the UI thread, the PTY reader thread, and the background
/// Direct PTY VT parser thread.
///
/// Maintains a strict 3-state invariant between `TerminalSession::parser` (UI)
/// and `DirectBg::parser` (background): `pending_catchup` and `since_last_swap`
/// are never both non-empty, so swapping parsers on `drain_output_within` is an
/// O(1) pointer swap while keeping full scrollback, OSC state, and row generations
/// 100% identical to synchronous parsing.
struct DirectBg {
    /// Background parser (temporarily `None` only while the parser thread is
    /// processing a single <=16 KiB slice without holding the mutex).
    parser: Option<retty_vt::Parser<Tracker>>,
    /// Ops already applied to the UI parser that must be replayed onto `bg.parser`
    /// before it parses any new `raw_chunks`.
    pending_catchup: VecDeque<CatchupOp>,
    /// Ops applied to `bg.parser` since the last swap, handed to `pending_catchup`
    /// when the UI swaps parsers.
    since_last_swap: VecDeque<CatchupOp>,
    /// Total chunk bytes currently buffered in `since_last_swap` (capped by
    /// `DIRECT_CATCHUP_BYTE_CAP` to prevent unbounded growth if UI stops polling).
    since_last_swap_bytes: usize,
    /// Raw PTY chunks waiting for the background parser thread.
    raw_chunks: VecDeque<Vec<u8>>,
    raw_bytes: usize,
    /// True once `bg.parser` has parsed new PTY output since the last swap.
    ready_to_swap: bool,
    /// Set by the reader thread on EOF/error.
    reader_eof: bool,
    /// Set by the parser thread once `raw_chunks` is drained after `reader_eof`.
    ended_published: bool,
    ended: Option<SessionStatus>,
    /// Set by the UI thread while waiting for `parser.is_some()`.
    ui_waiting: bool,
    /// Non-blocking handoff flag: asks the parser thread to pause before starting
    /// the next `LiveChunk` so the UI's next `sync_direct_pty` swaps immediately
    /// without blocking or starving under a continuous PTY flood.
    ui_wants_swap: bool,
    /// Set on `Drop` so both background threads exit cleanly.
    closed: bool,
}

struct DirectShared {
    bg: Mutex<DirectBg>,
    /// Wakes the background parser thread when catchup ops, raw chunks, EOF, or close arrive.
    parse_cond: Condvar,
    /// Wakes the PTY reader thread when raw queue drains below `DIRECT_RAW_QUEUE_CAP` or closes.
    read_cond: Condvar,
    /// Wakes the UI thread if it arrived during a <=16 KiB background parse slice.
    ui_cond: Condvar,
}

struct DirectPty {
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
    input: mpsc::Sender<(Vec<u8>, Option<Arc<()>>)>,
    reply_slots: Arc<()>,
    shared: Arc<DirectShared>,
    /// Coalesces parser-thread wakeups so bursts of PTY chunks trigger one UI wake.
    wake_pending: Arc<AtomicBool>,
    /// Monotonic counter incremented by the parser thread after each parsed batch or EOF.
    dirty_gen: Arc<AtomicU64>,
    /// Last `dirty_gen` observed by the UI thread.
    synced_gen: u64,
}

impl DirectPty {
    fn lock_with_parser(&self) -> std::sync::MutexGuard<'_, DirectBg> {
        let mut bg = self.shared.bg.lock().unwrap_or_else(|e| e.into_inner());
        while bg.parser.is_none() && !bg.closed {
            bg.ui_waiting = true;
            bg = self
                .shared
                .ui_cond
                .wait(bg)
                .unwrap_or_else(|e| e.into_inner());
        }
        bg.ui_waiting = false;
        bg
    }
}

#[cfg(unix)]
type PendingSession = retty_daemon::SessionId;
// Headless layout fixtures use an inert terminal, including on Windows.
// The desktop build there has neither a daemon nor a pending backend.
#[cfg(all(test, not(unix)))]
type PendingSession = ();

enum Backend {
    Direct(DirectPty),
    #[cfg(unix)]
    Daemon(Box<crate::remote::DaemonSession>),
    #[cfg(any(unix, test))]
    #[cfg_attr(not(unix), allow(dead_code))]
    Pending(Option<PendingSession>),
}

fn next_input_version() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// One terminal: a PTY-backed program plus the parsed screen the UI draws.
pub struct TerminalSession {
    pub id: usize,
    pub page_id: String,
    pub cwd: PathBuf,
    pub shell_name: String,
    parser: retty_vt::Parser<Tracker>,
    backend: Backend,
    #[cfg(all(test, unix))]
    events: mpsc::Receiver<Event>,
    /// A read is split at an arbitrary byte offset when it exceeds a drain budget.
    /// retty_vt is incremental, so this does not align or discard control sequences.
    #[cfg(all(test, unix))]
    pending_output: Option<(Vec<u8>, usize)>,
    #[cfg(all(test, unix))]
    queued_output: Arc<AtomicUsize>,
    input_version: std::cell::Cell<u64>,
    pending_input: std::cell::Cell<usize>,
    /// Changes when recovery replaces the backend, unlike input_version which
    /// changes for every user edit.
    instance: u64,
    status: SessionStatus,
    #[cfg(unix)]
    capabilities: retty_daemon::SessionCapabilities,
    /// Most recent failure, retained without the original sensitive error text.
    #[cfg(unix)]
    diagnostic: Option<crate::diagnostics::ConnectionDiagnostic>,
    last_size: (u16, u16),
    /// Invalidates selected command identities when physical coordinates are rebased.
    command_generation: u64,
    scroll: usize,
    /// Scrollback offset of the frame currently painted in `self.parser`.
    displayed_scroll: usize,
    #[cfg_attr(not(unix), allow(dead_code))]
    pid: Option<u32>,
    remote: bool,
    pub hosted_remote: bool,
    /// Rows of history above the screen (daemon sessions learn it from frames).
    #[cfg_attr(not(unix), allow(dead_code))]
    history: usize,
    /// Live frames and history snapshots travel on separate sockets. An
    /// older response must never repaint over more recent live output.
    #[cfg(unix)]
    live_revision: u64,
    #[cfg(unix)]
    live_diverged: bool,
    /// Highest session revision from which `self.history` was learned.
    #[cfg(unix)]
    history_revision: u64,
    clipboard_seen: u64,
    /// The first daemon frame establishes a baseline instead of replaying an old OSC 52 write.
    #[cfg(unix)]
    clipboard_baseline_pending: bool,
    visible: Option<bool>,
    #[cfg(unix)]
    pictures: crate::pictures::Cache,
    #[cfg(unix)]
    daemon_handle: Option<String>,
    #[cfg(unix)]
    daemon_handle_manual: bool,
    #[cfg(unix)]
    daemon_agent_active: bool,
    last_focus: Option<bool>,
}

/// One cell of text with its column, wide characters taking a single entry.
pub type CellText = (u16, String);

/// Inclusive grid bounds of the grapheme under `col`. DEC 2027 stores a whole
/// cluster in one (possibly wide) cell. Snapping continuation cells gives both
/// modes the same wide-character hit testing and copy behavior.
pub fn grapheme_bounds(screen: &retty_vt::Screen, row: u16, col: u16) -> (u16, u16) {
    let Some(cell) = screen.cell(row, col) else {
        return (col, col);
    };
    let start = if cell.is_wide_continuation() {
        col.saturating_sub(1)
    } else {
        col
    };
    let end = if screen.cell(row, start).is_some_and(|cell| cell.is_wide()) {
        start.saturating_add(1).min(screen.size().1.get() - 1)
    } else {
        start
    };
    (start, end)
}

/// The cells of a screen row, without trailing blanks.
pub fn row_cells(screen: &retty_vt::Screen, row: u16) -> Vec<CellText> {
    let (_, cols) = screen.size();
    let mut cells: Vec<CellText> = (0..cols.get())
        .filter_map(|col| screen.cell(row, col).map(|cell| (col, cell)))
        .filter(|(_, cell)| !cell.is_wide_continuation())
        .map(|(col, cell)| {
            let text = if cell.has_contents() {
                cell.contents().to_owned()
            } else {
                " ".into()
            };
            (col, text)
        })
        .collect();
    while cells.last().is_some_and(|(_, text)| text == " ") {
        cells.pop();
    }
    cells
}

/// Text of the cells whose columns fall in `from..=to`.
pub fn cells_text(cells: &[CellText], from: u16, to: u16) -> String {
    cells
        .iter()
        .filter(|(col, _)| (from..=to).contains(col))
        .map(|(_, text)| text.as_str())
        .collect()
}

impl TerminalSession {
    /// Starts `target` in a PTY owned by this process with the default scrollback capacity.
    #[cfg(all(test, unix))]
    pub fn spawn(
        id: usize,
        page_id: String,
        cwd: PathBuf,
        target: TerminalTarget,
        env: &[(String, String)],
        init: &[String],
        wake_slot: SharedWaker,
    ) -> Result<Self, String> {
        Self::spawn_with_scrollback(
            id,
            page_id,
            cwd,
            target,
            env,
            init,
            wake_slot,
            crate::config::DEFAULT_SCROLLBACK_LINES,
        )
    }

    /// Starts `target` in a PTY owned by this process with an explicit `scrollback` capacity.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_with_scrollback(
        id: usize,
        page_id: String,
        cwd: PathBuf,
        target: TerminalTarget,
        env: &[(String, String)],
        init: &[String],
        wake_slot: SharedWaker,
        scrollback: usize,
    ) -> Result<Self, String> {
        let scrollback = scrollback.clamp(
            crate::config::MIN_SCROLLBACK_LINES,
            crate::config::MAX_SCROLLBACK_LINES,
        );
        target.prepare()?;
        let launch = target.launch(&cwd, env, init);
        let system = native_pty_system();
        let pair = system
            .openpty(PtySize {
                rows: INITIAL_ROWS,
                cols: INITIAL_COLS,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|error| tr!("terminal.open", error = error))?;
        #[cfg(unix)]
        retty_daemon::locale::enable_pty_utf8(&*pair.master);

        let mut command = CommandBuilder::new(&launch.program);
        command.args(&launch.args);
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");
        command.env("TERM_PROGRAM", "Retty");
        command.env("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION"));
        #[cfg(unix)]
        {
            command.env("RETTY_CAPABILITIES", retty_daemon::skill::CAPABILITIES);
            let preferred = rune_i18n::system_languages();
            retty_daemon::locale::apply_to_pty_command(&mut command, &launch.env, &preferred);
        }
        for (key, value) in &launch.env {
            command.env(key, value);
        }
        if let Some(dir) = launch.checked_cwd()? {
            command.cwd(dir);
        }

        let child = pair
            .slave
            .spawn_command(command)
            .map_err(|error| tr!("terminal.launch", program = launch.program, error = error))?;
        drop(pair.slave);

        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|error| tr!("terminal.read", error = error))?;
        let mut writer = pair
            .master
            .take_writer()
            .map_err(|error| tr!("terminal.write", error = error))?;
        #[cfg(all(test, unix))]
        let (_event_tx, events) = mpsc::sync_channel::<Event>(1);
        let (input, input_rx) = mpsc::channel::<(Vec<u8>, Option<Arc<()>>)>();
        #[cfg(all(test, unix))]
        let queued_output = Arc::new(AtomicUsize::new(0));
        let reply_slots = Arc::new(());
        let shared = Arc::new(DirectShared {
            bg: Mutex::new(DirectBg {
                parser: Some(parser(INITIAL_ROWS, INITIAL_COLS, scrollback)),
                pending_catchup: VecDeque::new(),
                since_last_swap: VecDeque::new(),
                since_last_swap_bytes: 0,
                raw_chunks: VecDeque::new(),
                raw_bytes: 0,
                ready_to_swap: false,
                reader_eof: false,
                ended_published: false,
                ended: None,
                ui_waiting: false,
                ui_wants_swap: false,
                closed: false,
            }),
            parse_cond: Condvar::new(),
            read_cond: Condvar::new(),
            ui_cond: Condvar::new(),
        });
        let wake_pending = Arc::new(AtomicBool::new(false));
        let dirty_gen = Arc::new(AtomicU64::new(0));

        let read_shared = Arc::clone(&shared);
        #[cfg(all(test, unix))]
        let read_queued = Arc::clone(&queued_output);
        std::thread::Builder::new()
            .name(format!("retty-pty-read-{id}"))
            .spawn(move || {
                let mut buffer = [0_u8; 16 * 1024];
                loop {
                    match reader.read(&mut buffer) {
                        Ok(0) => break,
                        Ok(count) => {
                            let mut bg = read_shared.bg.lock().unwrap_or_else(|e| e.into_inner());
                            while bg.raw_bytes >= DIRECT_RAW_QUEUE_CAP && !bg.closed {
                                bg = read_shared
                                    .read_cond
                                    .wait(bg)
                                    .unwrap_or_else(|e| e.into_inner());
                            }
                            if bg.closed {
                                return;
                            }
                            bg.raw_bytes += count;
                            bg.raw_chunks.push_back(buffer[..count].to_vec());
                            #[cfg(all(test, unix))]
                            read_queued.fetch_add(count, Ordering::Relaxed);
                            read_shared.parse_cond.notify_one();
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
                let mut bg = read_shared.bg.lock().unwrap_or_else(|e| e.into_inner());
                bg.reader_eof = true;
                read_shared.parse_cond.notify_one();
            })
            .map_err(|error| tr!("terminal.readThread", error = error))?;

        let parse_shared = Arc::clone(&shared);
        let parse_wake = Arc::clone(&wake_slot);
        let parse_wake_pending = Arc::clone(&wake_pending);
        let parse_dirty_gen = Arc::clone(&dirty_gen);
        let parse_reply_slots = Arc::clone(&reply_slots);
        let parse_input = input.clone();
        #[cfg(all(test, unix))]
        let parse_queued = Arc::clone(&queued_output);
        std::thread::Builder::new()
            .name(format!("retty-pty-parse-{id}"))
            .spawn(move || {
                loop {
                    enum Work {
                        Catchup(CatchupOp, retty_vt::Parser<Tracker>),
                        LiveChunk(Vec<u8>, retty_vt::Parser<Tracker>),
                        PublishEof,
                        Exit,
                    }

                    let work = {
                        let mut bg = parse_shared.bg.lock().unwrap_or_else(|e| e.into_inner());
                        loop {
                            if bg.closed {
                                break Work::Exit;
                            }
                            if bg.parser.is_some() {
                                if let Some(op) = bg.pending_catchup.pop_front() {
                                    let p = bg.parser.take().unwrap();
                                    break Work::Catchup(op, p);
                                }
                                if !bg.ui_wants_swap
                                    && bg.since_last_swap_bytes < DIRECT_CATCHUP_BYTE_CAP
                                    && let Some(chunk) = bg.raw_chunks.pop_front()
                                {
                                    bg.raw_bytes = bg.raw_bytes.saturating_sub(chunk.len());
                                    if bg.raw_bytes < DIRECT_RAW_QUEUE_CAP {
                                        parse_shared.read_cond.notify_one();
                                    }
                                    let p = bg.parser.take().unwrap();
                                    break Work::LiveChunk(chunk, p);
                                }
                                if !bg.ui_wants_swap
                                    && bg.raw_chunks.is_empty()
                                    && bg.reader_eof
                                    && !bg.ended_published
                                {
                                    bg.ended_published = true;
                                    bg.ended = Some(SessionStatus::Exited(None));
                                    break Work::PublishEof;
                                }
                            }
                            bg = parse_shared
                                .parse_cond
                                .wait(bg)
                                .unwrap_or_else(|e| e.into_inner());
                        }
                    };

                    match work {
                        Work::Exit => return,
                        Work::Catchup(op, mut p) => {
                            let _ = apply_direct_op(&mut p, &op, false);
                            let mut bg = parse_shared.bg.lock().unwrap_or_else(|e| e.into_inner());
                            bg.parser = Some(p);
                            if bg.ui_waiting {
                                parse_shared.ui_cond.notify_one();
                            }
                        }
                        Work::LiveChunk(chunk, mut p) => {
                            let chunk_len = chunk.len();
                            let op = CatchupOp::Chunk(chunk);
                            let replies = apply_direct_op(&mut p, &op, true);
                            #[cfg(all(test, unix))]
                            parse_queued.fetch_sub(chunk_len, Ordering::Relaxed);
                            let _ = chunk_len;
                            if !replies.is_empty() && Arc::strong_count(&parse_reply_slots) <= 16 {
                                let _ = parse_input
                                    .send((replies, Some(Arc::clone(&parse_reply_slots))));
                            }
                            {
                                let mut bg =
                                    parse_shared.bg.lock().unwrap_or_else(|e| e.into_inner());
                                bg.parser = Some(p);
                                bg.since_last_swap_bytes += chunk_len;
                                bg.since_last_swap.push_back(op);
                                bg.ready_to_swap = true;
                                if bg.ui_waiting {
                                    parse_shared.ui_cond.notify_one();
                                }
                            }
                            // Publish mutation before checking coalesced wake flag (SeqCst)
                            // so UI can never miss a notification.
                            parse_dirty_gen.fetch_add(1, Ordering::SeqCst);
                            if !parse_wake_pending.swap(true, Ordering::SeqCst) {
                                wake(&parse_wake);
                            }
                        }
                        Work::PublishEof => {
                            parse_dirty_gen.fetch_add(1, Ordering::SeqCst);
                            if !parse_wake_pending.swap(true, Ordering::SeqCst) {
                                wake(&parse_wake);
                            }
                        }
                    }
                }
            })
            .map_err(|error| tr!("terminal.readThread", error = error))?;

        std::thread::Builder::new()
            .name(format!("retty-pty-write-{id}"))
            .spawn(move || {
                while let Ok((bytes, _slot)) = input_rx.recv() {
                    if writer.write_all(&bytes).is_err() {
                        break;
                    }
                    let _ = writer.flush();
                }
            })
            .map_err(|error| tr!("terminal.writeThread", error = error))?;

        let pid = child.process_id();
        Ok(Self {
            id,
            page_id,
            cwd,
            shell_name: target.display_name(),
            parser: parser(INITIAL_ROWS, INITIAL_COLS, scrollback),
            backend: Backend::Direct(DirectPty {
                master: pair.master,
                child,
                input,
                reply_slots,
                shared,
                wake_pending,
                dirty_gen,
                synced_gen: 0,
            }),
            #[cfg(all(test, unix))]
            events,
            #[cfg(all(test, unix))]
            pending_output: None,
            #[cfg(all(test, unix))]
            queued_output,
            input_version: std::cell::Cell::new(next_input_version()),
            pending_input: std::cell::Cell::new(0),
            instance: next_input_version(),
            status: SessionStatus::Running,
            #[cfg(unix)]
            capabilities: retty_daemon::SessionCapabilities::CURRENT,
            #[cfg(unix)]
            diagnostic: None,
            last_size: (INITIAL_ROWS, INITIAL_COLS),
            command_generation: 0,
            scroll: 0,
            displayed_scroll: 0,
            pid,
            remote: matches!(target, TerminalTarget::Ssh { .. }),
            hosted_remote: false,
            history: 0,
            #[cfg(unix)]
            live_revision: 0,
            #[cfg(unix)]
            live_diverged: false,
            #[cfg(unix)]
            history_revision: 0,
            clipboard_seen: 0,
            #[cfg(unix)]
            clipboard_baseline_pending: false,
            visible: None,
            #[cfg(unix)]
            pictures: Default::default(),
            #[cfg(unix)]
            daemon_handle: None,
            #[cfg(unix)]
            daemon_handle_manual: false,
            #[cfg(unix)]
            daemon_agent_active: false,
            last_focus: None,
        })
    }

    /// Wraps a session hosted by the Retty daemon (single attach reader thread -> mailbox).
    #[cfg(unix)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn from_daemon(
        id: usize,
        page_id: String,
        cwd: PathBuf,
        shell_name: String,
        size: (u16, u16),
        pid: u32,
        remote: bool,
        connect: impl FnOnce(SharedWaker) -> Result<crate::remote::DaemonSession, String>,
        wake_slot: SharedWaker,
    ) -> Result<Self, String> {
        #[cfg(all(test, unix))]
        let (_event_tx, events) = mpsc::sync_channel::<Event>(1);
        let mut session = connect(wake_slot.clone())?;
        let capabilities = session.capabilities();
        session.waker = wake_slot;
        Ok(Self {
            id,
            page_id,
            cwd,
            shell_name,
            parser: parser(size.0, size.1, 0),
            backend: Backend::Daemon(Box::new(session)),
            #[cfg(all(test, unix))]
            events,
            #[cfg(all(test, unix))]
            pending_output: None,
            #[cfg(all(test, unix))]
            queued_output: Arc::new(AtomicUsize::new(0)),
            input_version: std::cell::Cell::new(next_input_version()),
            pending_input: std::cell::Cell::new(0),
            instance: next_input_version(),
            status: SessionStatus::Running,
            capabilities,
            diagnostic: None,
            last_size: size,
            command_generation: 0,
            scroll: 0,
            displayed_scroll: 0,
            pid: Some(pid),
            remote,
            hosted_remote: false,
            history: 0,
            #[cfg(unix)]
            live_revision: 0,
            #[cfg(unix)]
            live_diverged: false,
            #[cfg(unix)]
            history_revision: 0,
            clipboard_seen: 0,
            #[cfg(unix)]
            clipboard_baseline_pending: true,
            visible: None,
            #[cfg(unix)]
            pictures: Default::default(),
            #[cfg(unix)]
            daemon_handle: None,
            #[cfg(unix)]
            daemon_handle_manual: false,
            #[cfg(unix)]
            daemon_agent_active: false,
            last_focus: None,
        })
    }

    #[cfg(any(unix, test))]
    pub fn pending(
        id: usize,
        page_id: String,
        cwd: PathBuf,
        shell_name: String,
        previous: Option<PendingSession>,
    ) -> Self {
        Self {
            id,
            page_id,
            cwd,
            shell_name,
            backend: Backend::Pending(previous),
            #[cfg(all(test, unix))]
            events: mpsc::channel().1,
            #[cfg(all(test, unix))]
            pending_output: None,
            #[cfg(all(test, unix))]
            queued_output: Arc::new(AtomicUsize::new(0)),
            input_version: std::cell::Cell::new(next_input_version()),
            pending_input: std::cell::Cell::new(0),
            instance: next_input_version(),
            status: SessionStatus::Dormant,
            #[cfg(unix)]
            capabilities: retty_daemon::SessionCapabilities::default(),
            #[cfg(unix)]
            diagnostic: None,
            remote: true,
            hosted_remote: true,
            pid: None,
            parser: parser(INITIAL_ROWS, INITIAL_COLS, 0),
            last_size: (INITIAL_ROWS, INITIAL_COLS),
            command_generation: 0,
            scroll: 0,
            displayed_scroll: 0,
            history: 0,
            #[cfg(unix)]
            live_revision: 0,
            #[cfg(unix)]
            live_diverged: false,
            #[cfg(unix)]
            history_revision: 0,
            clipboard_seen: 0,
            #[cfg(unix)]
            clipboard_baseline_pending: true,
            visible: None,
            #[cfg(unix)]
            pictures: Default::default(),
            #[cfg(unix)]
            daemon_handle: None,
            #[cfg(unix)]
            daemon_handle_manual: false,
            #[cfg(unix)]
            daemon_agent_active: false,
            last_focus: None,
        }
    }

    #[cfg(unix)]
    pub(crate) fn reattach(&mut self, mut fresh: Self) {
        if self.daemon_id() == fresh.daemon_id() {
            fresh.clipboard_seen = self.clipboard_seen;
        }
        fresh.command_generation = self.command_generation.wrapping_add(1);
        *self = fresh;
    }

    /// Render-only fixture. No PTY, network connection or daemon session.
    #[cfg(all(unix, any(test, feature = "tooling")))]
    pub(crate) fn preview(
        id: usize,
        page_id: String,
        title: &str,
        dir: &str,
        output: &[u8],
    ) -> Self {
        let mut session = Self::pending(id, page_id, dir.into(), title.into(), None);
        session.status = SessionStatus::Running;
        session.hosted_remote = false;
        session.parser.process(output);
        session
    }

    #[cfg(all(test, not(unix)))]
    pub fn disconnect(&mut self, status: SessionStatus) {
        self.backend = Backend::Pending(None);
        self.status = status;
    }

    #[cfg(unix)]
    pub fn disconnect(&mut self, status: SessionStatus) {
        use crate::diagnostics::ConnectionStage;

        self.diagnostic =
            crate::diagnostics::ConnectionDiagnostic::for_status(&status, self.remote);
        let status = match (status, self.diagnostic.as_ref()) {
            (SessionStatus::Lost(_), Some(diagnostic))
                if diagnostic.stage() == ConnectionStage::SessionMissing =>
            {
                SessionStatus::Missing
            }
            (SessionStatus::Lost(_), Some(diagnostic)) => SessionStatus::Lost(diagnostic.message()),
            (status, _) => status,
        };
        self.backend = Backend::Pending(self.daemon_id());
        #[cfg(test)]
        {
            self.events = mpsc::channel().1;
        }
        self.status = status;
    }

    #[cfg(unix)]
    pub fn capabilities(&self) -> retty_daemon::SessionCapabilities {
        self.capabilities
    }

    #[cfg(unix)]
    pub fn connection_diagnostic(&self) -> Option<&crate::diagnostics::ConnectionDiagnostic> {
        self.diagnostic.as_ref()
    }

    #[cfg(unix)]
    pub fn daemon(&self) -> Option<&crate::remote::DaemonSession> {
        if let Backend::Daemon(session) = &self.backend {
            Some(session)
        } else {
            None
        }
    }

    /// The daemon's identifier for this session, when it lives there.
    #[cfg(unix)]
    pub fn daemon_id(&self) -> Option<retty_daemon::SessionId> {
        match &self.backend {
            Backend::Daemon(session) => Some(session.id()),
            Backend::Pending(id) => *id,
            Backend::Direct(_) => None,
        }
    }

    #[cfg(not(unix))]
    pub fn daemon_id(&self) -> Option<String> {
        None
    }

    pub(crate) fn input_version(&self) -> u64 {
        self.input_version.get()
    }

    pub(crate) fn instance(&self) -> u64 {
        self.instance
    }

    pub(crate) fn needs_confirmation(&self) -> bool {
        if !self.alive() {
            return false;
        }
        if self.remote || self.screen().alternate_screen() {
            return true;
        }
        #[cfg(unix)]
        if let Backend::Direct(pty) = &self.backend {
            return pty
                .master
                .process_group_leader()
                .is_none_or(|pid| pid <= 0 || Some(pid as u32) != self.pid);
        }
        true
    }

    pub fn send(&self, bytes: impl Into<Vec<u8>>) {
        let bytes = bytes.into();
        if bytes.is_empty() || !matches!(self.status, SessionStatus::Running) {
            return;
        }
        self.pending_input
            .set(pending_after(self.pending_input.get(), &bytes));
        self.input_version.set(next_input_version());
        self.write_input(bytes);
    }

    pub fn report_focus(&mut self, focused: bool) {
        let old = self.last_focus.replace(focused);
        if old.is_some_and(|previous| previous != focused)
            && self.alive()
            && self.parser.screen().report_focus()
        {
            self.write_input(if focused {
                b"\x1b[I".to_vec()
            } else {
                b"\x1b[O".to_vec()
            });
        }
    }

    pub fn sync_delay(&self) -> Option<std::time::Duration> {
        self.parser
            .callbacks()
            .replies
            .deadline()
            .map(|d| d.saturating_duration_since(std::time::Instant::now()))
    }

    fn write_input(&self, bytes: Vec<u8>) {
        match &self.backend {
            Backend::Direct(pty) => {
                let _ = pty.input.send((bytes, None));
            }
            #[cfg(unix)]
            Backend::Daemon(session) => session.input(bytes),
            #[cfg(any(unix, test))]
            Backend::Pending(_) => {}
        }
    }

    /// Sends pasted text, bracketed when the program asked for it.
    pub fn paste(&self, text: &str) {
        self.send(paste_bytes(text, self.screen().bracketed_paste()));
    }

    pub fn resize(&mut self, rows: u16, cols: u16) {
        let rows = rows.clamp(2, 200);
        let cols = cols.clamp(10, 400);
        if self.last_size == (rows, cols) {
            return;
        }
        let resized = match &mut self.backend {
            Backend::Direct(pty) => pty
                .master
                .resize(PtySize {
                    rows,
                    cols,
                    pixel_width: 0,
                    pixel_height: 0,
                })
                .is_ok(),
            #[cfg(any(unix, test))]
            Backend::Pending(_) => true,
            #[cfg(unix)]
            Backend::Daemon(session) => {
                session.resize(rows, cols);
                true
            }
        };
        if resized
            && let (Some(nz_rows), Some(nz_cols)) = (NonZeroU16::new(rows), NonZeroU16::new(cols))
        {
            if self.last_size.1 != cols {
                // retty_vt reflow changes physical row/column coordinates. Old OSC 133 positions
                // cannot be mapped reliably without a marker-aware reflow pass.
                self.command_generation = self.command_generation.wrapping_add(1);
            }
            if matches!(self.backend, Backend::Direct(_)) {
                self.apply_direct_ui_op(CatchupOp::Resize(nz_rows, nz_cols));
                self.scroll = self.parser.screen().scrollback();
                self.displayed_scroll = self.scroll;
            } else {
                self.parser.callbacks_mut().replies.release();
                if self.last_size.1 != cols {
                    self.parser.callbacks_mut().shell = Default::default();
                }
                self.parser.set_size(nz_rows, nz_cols);
            }
            self.last_size = (rows, cols);
        }
    }

    pub fn size(&self) -> (u16, u16) {
        self.last_size
    }

    #[cfg(unix)]
    fn record_ended_diagnostic(&mut self, status: &SessionStatus) {
        let previous = self.diagnostic.take();
        self.diagnostic = crate::diagnostics::ConnectionDiagnostic::for_status(status, self.remote);
        // The final frame carries a signal, while the following EOF only carries
        // the legacy SessionStatus. Do not discard that richer process detail.
        if let SessionStatus::Exited(code) = status
            && previous.as_ref().is_some_and(|diagnostic| {
                diagnostic
                    .exit()
                    .is_some_and(|exit| exit.code == *code && exit.signal.is_some())
            })
        {
            self.diagnostic = previous;
        }
    }

    #[cfg(all(test, unix))]
    pub(crate) fn queued_output_bytes(&self) -> usize {
        self.queued_output.load(Ordering::Relaxed)
    }

    /// Applies queued output within this terminal's share of a frame budget.
    #[cfg(all(test, unix))]
    pub fn drain_output(&mut self) -> (bool, bool) {
        self.drain_output_within(&mut DrainBudget::default(), true)
    }

    /// Applies a UI-originated state mutation (`Resize`, `SetScrollback`, `ClearHistory`,
    /// `SetPalette`) to both the UI parser and the background Direct PTY parser while
    /// preserving the 3-state linearizability invariant.
    fn apply_direct_ui_op(&mut self, op: CatchupOp) -> Vec<u8> {
        #[cfg_attr(not(any(unix, test)), allow(irrefutable_let_patterns))]
        let Backend::Direct(pty) = &mut self.backend else {
            return Vec::new();
        };
        let mut guard = pty.lock_with_parser();
        let bg = &mut *guard;
        // Transition State 2 (bg ahead) -> State 1 (bg catching up) before applying the UI op.
        if bg.ready_to_swap
            && let Some(bg_parser) = bg.parser.as_mut()
        {
            std::mem::swap(&mut self.parser, bg_parser);
            bg.pending_catchup.append(&mut bg.since_last_swap);
            bg.since_last_swap_bytes = 0;
            bg.ready_to_swap = false;
            bg.ui_wants_swap = false;
            self.scroll = self.parser.screen().scrollback();
            self.displayed_scroll = self.scroll;
        }
        let replies = apply_direct_op(&mut self.parser, &op, true);
        if bg.pending_catchup.is_empty() {
            if let Some(bg_parser) = bg.parser.as_mut() {
                let _ = apply_direct_op(bg_parser, &op, false);
            }
        } else {
            bg.pending_catchup.push_back(op);
            pty.shared.parse_cond.notify_one();
        }
        replies
    }

    /// O(1) non-blocking pointer-swap sync of already-parsed output from the background
    /// Direct PTY parser thread onto `self.parser`. Zero VT parsing runs on the UI thread,
    /// and the UI thread never blocks waiting on a mid-slice background parse.
    fn sync_direct_pty(&mut self) -> (bool, bool) {
        #[cfg_attr(not(any(unix, test)), allow(irrefutable_let_patterns))]
        let Backend::Direct(pty) = &mut self.backend else {
            return (false, false);
        };
        // Clear coalesced wake flag BEFORE checking dirty_gen (SeqCst) so a concurrent
        // background parse batch can never lose a wakeup.
        pty.wake_pending.store(false, Ordering::SeqCst);
        let cur_gen = pty.dirty_gen.load(Ordering::SeqCst);
        let mut changed = self.parser.callbacks_mut().replies.expire();
        if cur_gen == pty.synced_gen {
            return (changed, false);
        }

        let (swapped, ended, deferred) = {
            let Ok(mut guard) = pty.shared.bg.try_lock() else {
                // Background thread holds the short lock; re-check without blocking UI.
                return (changed, true);
            };
            let bg = &mut *guard;
            let ended = bg.ended.take();
            if bg.ready_to_swap {
                if let Some(bg_parser) = bg.parser.as_mut() {
                    std::mem::swap(&mut self.parser, bg_parser);
                    bg.pending_catchup.append(&mut bg.since_last_swap);
                    bg.since_last_swap_bytes = 0;
                    bg.ready_to_swap = false;
                    bg.ui_wants_swap = false;
                    pty.shared.parse_cond.notify_one();
                    (true, ended, false)
                } else {
                    // Parser thread is currently mid-slice (<=16 KiB); ask it to yield
                    // before the next live chunk so UI swaps immediately without starving.
                    bg.ui_wants_swap = true;
                    (false, ended, true)
                }
            } else {
                bg.ui_wants_swap = false;
                (false, ended, false)
            }
        };

        if !deferred && let Backend::Direct(pty) = &mut self.backend {
            pty.synced_gen = cur_gen;
        }
        if swapped {
            self.scroll = self.parser.screen().scrollback();
            self.displayed_scroll = self.scroll;
            changed = true;
        }
        if let Some(status) = ended {
            if matches!(self.status, SessionStatus::Running) {
                #[cfg(unix)]
                self.record_ended_diagnostic(&status);
                self.status = status;
            }
            changed = true;
        }
        changed |= self.parser.callbacks_mut().replies.expire();
        (changed, deferred)
    }

    /// Drains output without letting one session, or all sessions together,
    /// monopolize input and rendering. Only terminal bytes are split; every byte
    /// is still passed to the incremental parser in its original order.
    pub(crate) fn drain_output_within(
        &mut self,
        #[cfg_attr(not(unix), allow(unused_variables))] b: &mut DrainBudget,
        exit: bool,
    ) -> (bool, bool) {
        if matches!(self.backend, Backend::Direct(_)) {
            let (mut changed, more) = self.sync_direct_pty();
            if exit
                && let Backend::Direct(pty) = &mut self.backend
                && let Ok(Some(exit)) = pty.child.try_wait()
                && !matches!(self.status, SessionStatus::Exited(Some(_)))
            {
                #[cfg(unix)]
                {
                    self.diagnostic = Some(crate::diagnostics::ConnectionDiagnostic::process_exit(
                        self.remote,
                        Some(exit.exit_code()),
                        exit.signal(),
                    ));
                }
                self.status = SessionStatus::Exited(Some(exit.exit_code()));
                changed = true;
            }
            return (changed, more);
        }

        let mut changed = self.parser.callbacks_mut().replies.expire();
        #[cfg(all(test, unix))]
        let mut more = false;
        #[cfg(not(all(test, unix)))]
        let more = false;
        #[cfg(unix)]
        let mut daemon_frames = Vec::new();
        #[cfg(unix)]
        if let Backend::Daemon(daemon) = &self.backend {
            let ended = daemon.drain_frames(&mut daemon_frames);
            if !daemon_frames.is_empty() {
                changed = true;
                for frame in daemon_frames {
                    self.consume_live_frame(&frame, b);
                }
            }
            if let Some(status) = ended {
                changed = true;
                if matches!(self.status, SessionStatus::Running) {
                    self.record_ended_diagnostic(&status);
                    self.status = status;
                }
            }
        }
        #[cfg(all(test, unix))]
        {
            let per_session = if self.visible == Some(false) {
                HIDDEN_DRAIN_BYTE_BUDGET
            } else {
                VISIBLE_DRAIN_BYTE_BUDGET
            };
            let mut allowance = per_session.min(b.remaining);
            let mut latest_frame: Option<Box<retty_daemon::Frame>> = None;

            loop {
                if allowance == 0 {
                    // An exact-boundary read may have emptied the queue. One cheap
                    // additional pass is preferable to inspecting it destructively.
                    more = true;
                    break;
                }
                if self.pending_output.is_none() {
                    match self.events.try_recv() {
                        Ok(Event::Output(bytes)) => {
                            if bytes.is_empty() {
                                continue;
                            }
                            changed = true;
                            self.pending_output = Some((bytes, 0));
                            continue;
                        }
                        Ok(Event::Frame(frame)) => {
                            changed = true;
                            latest_frame = Some(frame);
                            continue;
                        }
                        Err(_) => break,
                    }
                }

                let (bytes, start) = self.pending_output.take().expect("pending output");
                let end = (start + allowance).min(bytes.len());
                let chunk = &bytes[start..end];
                self.process_output(chunk);
                let accounted = chunk.len().min(self.queued_output.load(Ordering::Relaxed));
                self.queued_output.fetch_sub(accounted, Ordering::Relaxed);
                let count = chunk.len();
                b.remaining = b.remaining.saturating_sub(count);
                allowance -= count;
                if end < bytes.len() {
                    self.pending_output = Some((bytes, end));
                    more = true;
                    break;
                }
            }
            if let Some(frame) = latest_frame {
                self.consume_live_frame(&frame, b);
            }
        }
        #[cfg(unix)]
        if let Some(update) = self
            .daemon()
            .and_then(|d| d.viewport.as_ref())
            .and_then(|v| {
                v.receive(
                    self.displayed_scroll,
                    self.scroll,
                    self.history,
                    self.history_revision,
                )
            })
        {
            if let Some(frame) = update.frame {
                if update.latest {
                    self.scroll = update.offset;
                }
                self.displayed_scroll = update.offset;
                self.apply_frame(&frame);
            } else if update.latest {
                self.scroll = 0;
                self.displayed_scroll = 0;
            }
            changed = true;
        }
        // A long drain can itself cross the deadline; do not leave expired state behind
        // merely because the timeout elapsed after the initial expiry check.
        changed |= self.parser.callbacks_mut().replies.expire();
        (changed, more)
    }

    #[cfg(all(test, unix))]
    fn process_output(&mut self, bytes: &[u8]) {
        // retty_vt's offset is relative to the live bottom. Compensate for newly
        // appended rows so reading retained history does not drift under flood.
        let previous_history = (self.scroll != 0).then(|| self.parser.screen().scrollback_len());
        crate::queries::Replies::process(&mut self.parser, bytes, |e| &mut e.replies);
        let replies = self.parser.callbacks_mut().replies.take();
        if !replies.is_empty()
            && let Backend::Direct(pty) = &self.backend
            && Arc::strong_count(&pty.reply_slots) <= 16
        {
            // Preserve ordering with keystrokes without invalidating a pending paste.
            let _ = pty.input.send((replies, Some(pty.reply_slots.clone())));
        }
        if let Some(previous) = previous_history {
            let added = self
                .parser
                .screen()
                .scrollback_len()
                .saturating_sub(previous);
            if added != 0 {
                self.parser.screen_mut().set_scrollback(self.scroll + added);
                self.scroll = self.parser.screen().scrollback();
                self.displayed_scroll = self.scroll;
            }
        }
    }

    /// Whether the program runs on another machine (an SSH session).
    pub fn is_remote(&self) -> bool {
        self.remote
    }

    /// Zero-syscall directory for the status bar: OSC 7 or daemon-cached cwd, else initial cwd.
    pub fn display_cwd(&self) -> &Path {
        self.parser.callbacks().cwd.as_deref().unwrap_or(&self.cwd)
    }

    /// A clipboard write the program requested (OSC 52) that hasn't been taken yet.
    pub fn take_clipboard(&mut self) -> Option<String> {
        let (seq, text) = self.parser.callbacks().clipboard.as_ref()?;
        if *seq <= self.clipboard_seen {
            return None;
        }
        self.clipboard_seen = *seq;
        Some(text.clone())
    }

    #[cfg(unix)]
    pub fn program_signal(&self) -> Option<retty_daemon::program::Signal> {
        self.parser.callbacks().program.filter(|_| self.alive())
    }

    /// While an inline program reports work via OSC 7501, paint its default
    /// caret with the text grid. Explicit DECSCUSR styles still take precedence.
    pub(crate) fn steady_inline_cursor(&self) -> bool {
        #[cfg(unix)]
        {
            self.program_signal()
                .is_some_and(|(_, state)| state == retty_daemon::program::State::Working)
                && !self.screen().alternate_screen()
                && self.screen().cursor_style() == retty_vt::CursorStyle::Default
        }
        #[cfg(not(unix))]
        false
    }

    /// Recent OSC 133 command boundaries, without any captured command text.
    #[cfg(all(test, unix))]
    pub fn shell_state(&self) -> Option<crate::shell::State> {
        self.parser.callbacks().shell.state()
    }

    /// Marker coordinates are valid only on the primary screen and inside retained history.
    pub fn command_view(&self) -> Option<crate::command_blocks::View> {
        if self.parser.screen().alternate_screen() {
            return None;
        }
        let state = self.parser.callbacks().shell.state()?;
        let rows = self
            .history_len()
            .saturating_add(usize::from(self.parser.screen().size().0.get()));
        Some(crate::command_blocks::View::at_generation(
            state,
            rows,
            self.parser.screen().size().1.get(),
            self.command_generation,
        ))
    }

    /// Extract a validated range from a direct terminal. Daemon viewports are partial and must
    /// use the history request path instead.
    pub fn command_text(&self, range: Option<crate::command_blocks::TextRange>) -> Option<String> {
        #[cfg(unix)]
        if !matches!(self.backend, Backend::Direct(_)) {
            return None;
        }
        Some(self.command_view()?.read(self.parser.screen(), range))
    }

    pub fn bell_count(&self) -> u64 {
        self.parser.callbacks().bell
    }

    /// Rows of history above the screen.
    pub fn history_len(&self) -> usize {
        match &self.backend {
            Backend::Direct(_) => self.parser.screen().scrollback_len(),
            #[cfg(unix)]
            Backend::Daemon(_) => self.history,
            #[cfg(any(unix, test))]
            Backend::Pending(_) => self.history,
        }
    }

    /// Every line of history and screen, oldest first, as cells. Restores the viewport after.
    pub fn all_lines(&mut self) -> Vec<Vec<CellText>> {
        #[cfg_attr(not(any(unix, test)), allow(irrefutable_let_patterns))]
        let Backend::Direct(pty) = &mut self.backend else {
            return Vec::new();
        };
        let mut guard = pty.lock_with_parser();
        let bg = &mut *guard;
        // Keep `self.parser` and `bg.parser` in strict `gen_counter`/`row_gen` lockstep:
        // transition State 2 -> State 1 first, record every `set_scrollback` offset applied
        // during the sweep, and replay the exact same sequence onto `bg.parser`.
        if bg.ready_to_swap
            && let Some(bg_parser) = bg.parser.as_mut()
        {
            std::mem::swap(&mut self.parser, bg_parser);
            bg.pending_catchup.append(&mut bg.since_last_swap);
            bg.since_last_swap_bytes = 0;
            bg.ready_to_swap = false;
            bg.ui_wants_swap = false;
            self.scroll = self.parser.screen().scrollback();
            self.displayed_scroll = self.scroll;
        }
        let rows = usize::from(self.last_size.0);
        let saved = self.scroll;
        let history = self.parser.screen().scrollback_len();
        let mut lines = vec![Vec::new(); history + rows];
        let mut offsets = Vec::new();
        let mut offset = history;
        loop {
            self.parser.screen_mut().set_scrollback(offset);
            offsets.push(offset);
            let actual = self.parser.screen().scrollback();
            let screen = self.parser.screen();
            let vis_rows = screen.size().0.get();
            let top = history.saturating_sub(actual);
            for row in 0..vis_rows {
                if let Some(line) = lines.get_mut(top + usize::from(row)) {
                    *line = row_cells(screen, row);
                }
            }
            if offset == 0 {
                break;
            }
            offset = offset.saturating_sub(rows.max(1));
        }
        self.parser.screen_mut().set_scrollback(saved);
        offsets.push(saved);
        self.scroll = self.parser.screen().scrollback();
        self.displayed_scroll = self.scroll;

        let op = CatchupOp::ScrollbackSequence(offsets);
        if bg.pending_catchup.is_empty() {
            if let Some(bg_parser) = bg.parser.as_mut() {
                let _ = apply_direct_op(bg_parser, &op, false);
            }
        } else {
            bg.pending_catchup.push_back(op);
            pty.shared.parse_cond.notify_one();
        }
        lines
    }

    /// Scrolls so that line `index` of [`Self::all_lines`] is near the middle of the viewport.
    pub fn reveal_line(&mut self, index: usize) {
        let rows = usize::from(self.last_size.0);
        let history = self.history_len();
        let offset = (history + rows / 2).saturating_sub(index).min(history);
        self.scroll_to(offset);
    }

    /// Index in [`Self::all_lines`] of the viewport's first row.
    pub fn top_line(&self) -> usize {
        self.history_len().saturating_sub(self.scroll)
    }

    pub fn status(&self) -> &SessionStatus {
        &self.status
    }

    pub fn alive(&self) -> bool {
        matches!(self.status, SessionStatus::Running)
    }

    /// The title the program set (OSC 0/2), if any.
    pub fn program_title(&self) -> Option<&str> {
        self.parser.callbacks().title.as_deref()
    }

    /// Monotonic counter bumped when OSC 0/2 title, OSC 7 cwd, or daemon agent identity changes.
    pub fn tab_title_revision(&self) -> u64 {
        self.parser.callbacks().title_revision
    }

    /// Latest normalized handle reported by the daemon for this session, if any.
    pub fn daemon_handle(&self) -> Option<&str> {
        #[cfg(unix)]
        {
            self.daemon_handle.as_deref()
        }
        #[cfg(not(unix))]
        {
            None
        }
    }

    /// Whether the daemon considers this session's handle manually pinned.
    pub fn daemon_handle_manual(&self) -> bool {
        #[cfg(unix)]
        {
            self.daemon_handle_manual
        }
        #[cfg(not(unix))]
        {
            false
        }
    }

    /// Whether this terminal currently has an active self-reported agent status.
    pub fn agent_active(&self) -> bool {
        #[cfg(unix)]
        {
            self.daemon_agent_active
        }
        #[cfg(not(unix))]
        {
            false
        }
    }

    /// Seeds daemon-reported handle and agent state upon attach/create before the first live frame.
    #[cfg(unix)]
    pub(crate) fn seed_daemon_identity(
        &mut self,
        handle: Option<String>,
        manual: bool,
        agent_active: bool,
    ) {
        let normalized = handle
            .as_deref()
            .and_then(|h| crate::handles::normalize_handle(h).ok());
        if self.daemon_handle != normalized
            || self.daemon_handle_manual != manual
            || self.daemon_agent_active != agent_active
        {
            self.daemon_handle = normalized;
            self.daemon_handle_manual = manual;
            self.daemon_agent_active = agent_active;
            let tracker = self.parser.callbacks_mut();
            tracker.title_revision = tracker.title_revision.wrapping_add(1);
        }
    }

    /// Applies a test frame through the exact production live-frame path.
    #[cfg(all(test, unix))]
    pub(crate) fn push_test_frame(&mut self, frame: &retty_daemon::Frame) {
        self.apply_frame(frame);
    }

    #[cfg(unix)]
    pub fn display_pictures(
        &self,
        body: rune::El,
        cell: f32,
        height: f32,
        row_shift: u16,
    ) -> rune::El {
        if !self.capabilities.graphics {
            return body;
        }
        let viewport = {
            let (rows, cols) = self.screen().size();
            (rows.get(), cols.get())
        };
        if matches!(self.backend, Backend::Direct(_)) {
            let images = self.parser.callbacks().graphics.visible(self.screen());
            self.pictures
                .draw(body, &images, cell, height, viewport, row_shift)
        } else {
            self.pictures.draw(
                body,
                &self.pictures.remote,
                cell,
                height,
                viewport,
                row_shift,
            )
        }
    }

    pub fn hyperlink(&self, row: u16, col: u16) -> Option<(&str, std::ops::Range<u16>)> {
        #[cfg(unix)]
        if !self.capabilities.hyperlinks {
            return None;
        }
        if self.parser.callbacks().replies.frozen().is_some() {
            return None;
        }
        self.parser.callbacks().links.hit(self.screen(), row, col)
    }

    pub fn set_palette(&mut self, colors: crate::queries::Colors) {
        if matches!(self.backend, Backend::Direct(_)) {
            let replies = self.apply_direct_ui_op(CatchupOp::SetPalette(colors));
            if let Backend::Direct(pty) = &self.backend
                && !replies.is_empty()
                && Arc::strong_count(&pty.reply_slots) <= 16
            {
                let _ = pty.input.send((replies, Some(pty.reply_slots.clone())));
            }
            return;
        }
        match &mut self.backend {
            Backend::Direct(_) => unreachable!(),
            #[cfg(unix)]
            Backend::Daemon(d) => d.set_palette(colors),
            #[cfg(any(unix, test))]
            Backend::Pending(_) => {}
        }
    }

    pub fn screen(&self) -> &retty_vt::Screen {
        self.parser
            .callbacks()
            .replies
            .frozen()
            .unwrap_or_else(|| self.parser.screen())
    }

    /// Plain text of the visible screen, mainly for tests and copying.
    pub fn contents(&self) -> String {
        self.screen().contents()
    }

    pub fn scroll_offset(&self) -> usize {
        self.scroll
    }

    /// Moves the viewport into history by `delta` rows (positive scrolls back).
    pub fn scroll_by(&mut self, delta: isize) {
        let target = self.scroll.saturating_add_signed(delta);
        self.scroll_to(target);
    }

    pub fn scroll_to(&mut self, rows: usize) {
        if matches!(self.backend, Backend::Direct(_)) {
            self.apply_direct_ui_op(CatchupOp::SetScrollback(rows));
            self.scroll = self.parser.screen().scrollback();
            self.displayed_scroll = self.scroll;
            return;
        }
        match &mut self.backend {
            Backend::Direct(_) => unreachable!(),
            #[cfg(any(unix, test))]
            Backend::Pending(_) => {}
            #[cfg(unix)]
            Backend::Daemon(session) => {
                let target = rows.min(self.history);
                if target == self.scroll
                    && (self.displayed_scroll == target
                        || session.viewport_pending_offset() == Some(target))
                {
                    return;
                }
                self.scroll = target;
                session.scroll(self.scroll);
            }
        }
    }

    /// Tells the backend whether the terminal is on screen, so hidden ones sync less often.
    pub fn set_visible(&mut self, visible: bool) {
        if self.visible == Some(visible) {
            return;
        }
        self.visible = Some(visible);
        #[cfg(unix)]
        if let Backend::Daemon(session) = &self.backend {
            session.set_visible(visible);
        }
    }

    /// Clears the owning PTY's history and returns to the live viewport.
    pub fn clear_history(&mut self) {
        #[cfg(unix)]
        if let Some(daemon) = self.daemon() {
            daemon.invalidate_viewport();
            daemon.clear();
        }
        #[allow(irrefutable_let_patterns)]
        if matches!(self.backend, Backend::Direct(_)) {
            self.apply_direct_ui_op(CatchupOp::ClearHistory);
        }
        self.scroll = 0;
        self.displayed_scroll = 0;
    }

    /// Ends the program. For daemon sessions this asks the daemon to close it.
    pub fn terminate(&mut self) {
        match &mut self.backend {
            Backend::Direct(pty) => {
                let _ = pty.child.kill();
            }
            #[cfg(unix)]
            Backend::Daemon(session) => session.close(),
            #[cfg(any(unix, test))]
            Backend::Pending(_) => {}
        }
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        // Direct PTYs die with their window. Daemon sessions outlive it on purpose.
        #[allow(irrefutable_let_patterns)]
        if let Backend::Direct(pty) = &mut self.backend {
            {
                let mut bg = pty.shared.bg.lock().unwrap_or_else(|e| e.into_inner());
                bg.closed = true;
                pty.shared.parse_cond.notify_all();
                pty.shared.read_cond.notify_all();
                pty.shared.ui_cond.notify_all();
            }
            let _ = pty.child.kill();
        }
    }
}

// Track only locally sent edits. Bracketed paste line breaks do not submit a command.
fn pending_after(mut count: usize, input: &[u8]) -> usize {
    if let Some(body) = input
        .strip_prefix(b"\x1b[200~")
        .and_then(|s| s.strip_suffix(b"\x1b[201~"))
    {
        return count.saturating_add(String::from_utf8_lossy(body).chars().count());
    }
    if input.starts_with(b"\x1b") {
        return match input {
            b"\x1b[A" | b"\x1b[B" | b"\x1bOA" | b"\x1bOB" => usize::MAX, // shell history
            _ => count, // mouse, focus and cursor motion
        };
    }
    for ch in String::from_utf8_lossy(input).chars() {
        match ch {
            '\r' | '\n' | '\x03' | '\x15' => count = 0,
            '\x08' | '\x7f' => count = count.saturating_sub(1),
            '\t' => count = usize::MAX,
            c if !c.is_control() => count = count.saturating_add(1),
            _ => {}
        }
    }
    count
}

/// Preserve line breaks for editors that explicitly requested a bracketed
/// paste. Otherwise match the Enter key. Control bytes can never end the
/// bracket early or be interpreted as shortcuts by the receiving PTY.
fn paste_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    let mut out = String::with_capacity(text.len() + 12);
    if bracketed {
        out.push_str("\x1b[200~");
    }
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' | '\n' => {
                if ch == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push(if bracketed { '\n' } else { '\r' });
            }
            '\t' => out.push(ch),
            _ if ch.is_control() => {}
            _ => out.push(ch),
        }
    }
    if bracketed {
        out.push_str("\x1b[201~");
    }
    out.into_bytes()
}

/// Whether `name` is a valid shell variable name.
pub fn is_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

use retty_net::share::shell_quote;

pub fn ssh_control_path(machine_id: &str) -> PathBuf {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    machine_id.hash(&mut hasher);
    #[cfg(unix)]
    let user = nix::unistd::Uid::effective();
    #[cfg(not(unix))]
    let user = "user";
    // Unix socket paths are limited to ~104 bytes, so stay under /tmp with a short name.
    PathBuf::from("/tmp")
        .join(format!("retty-{user}"))
        .join(format!("{:012x}", hasher.finish() & 0xffff_ffff_ffff))
}

/// Terminal modes that change how keys are encoded.
#[derive(Clone, Copy, Debug, Default)]
pub struct KeyModes {
    pub application_cursor: bool,
    pub disambiguate: bool,
    pub report_all_keys: bool,
    pub report_associated_text: bool,
    pub modify_other_keys: u16,
}

impl KeyModes {
    pub fn of(screen: &retty_vt::Screen) -> Self {
        let flags = screen.keyboard_flags();
        Self {
            application_cursor: screen.application_cursor(),
            disambiguate: flags & 1 != 0,
            report_all_keys: flags & 8 != 0,
            report_associated_text: flags & 16 != 0,
            modify_other_keys: screen.modify_other_keys(),
        }
    }
}

/// Rune can report a C0 character instead of the logical key on some platforms.
/// CSI-u uses the printable key's codepoint, not the resulting control byte.
fn kitty_key_code(ch: char, ctrl: bool) -> u32 {
    if ctrl {
        let base = match ch {
            '\0' => Some(' '),
            '\x01'..='\x1a' => char::from_u32(ch as u32 + 96),
            '\x1b' => Some('['),
            '\x1c' => Some('\\'),
            '\x1d' => Some(']'),
            '\x1e' => Some('^'),
            '\x1f' => Some('_'),
            '\x7f' => Some('?'),
            _ => None,
        };
        if let Some(base) = base {
            return u32::from(base);
        }
    }
    // Rune supplies the shifted character for ordinary text. Lowercasing
    // recovers the key code for letters without inventing layout-specific
    // mappings for shifted punctuation.
    let mut lowercase = ch.to_lowercase();
    let first = lowercase.next().unwrap_or(ch);
    if lowercase.next().is_none() {
        u32::from(first)
    } else {
        u32::from(ch)
    }
}

fn encode_kitty_unicode(code: u32, modifier: u8, text: Option<&str>) -> Vec<u8> {
    let mut out = format!("\x1b[{code}");
    if modifier != 1 || text.is_some() {
        out.push(';');
        out.push_str(&modifier.to_string());
    }
    if let Some(text) = text {
        out.push(';');
        for (index, ch) in text.chars().enumerate() {
            if index != 0 {
                out.push(':');
            }
            out.push_str(&u32::from(ch).to_string());
        }
    }
    out.push('u');
    out.into_bytes()
}

fn kitty_associated_text(key: &rune::Key, mods: rune::Mods) -> Option<&str> {
    let rune::Key::Text(text) = key else {
        return None;
    };
    // Ctrl chords (apart from Ctrl+Alt/AltGr text), Super chords and control
    // characters are key events, not associated text. IME commits bypass key
    // encoding entirely and remain plain UTF-8.
    if text.is_empty()
        || text.chars().any(char::is_control)
        || mods.logo
        || (mods.ctrl && !mods.alt)
    {
        None
    } else {
        Some(text)
    }
}

pub fn encode_key(key: &rune::KeyEvent, modes: KeyModes) -> Option<Vec<u8>> {
    encode_key_with(key, modes, None, true)
}

fn shifted_us_ascii(ch: char) -> char {
    if ch.is_ascii_alphabetic() {
        return ch.to_ascii_uppercase();
    }
    match ch {
        '`' => '~',
        '1' => '!',
        '2' => '@',
        '3' => '#',
        '4' => '$',
        '5' => '%',
        '6' => '^',
        '7' => '&',
        '8' => '*',
        '9' => '(',
        '0' => ')',
        '-' => '_',
        '=' => '+',
        '[' => '{',
        ']' => '}',
        '\\' => '|',
        ';' => ':',
        '\'' => '"',
        ',' => '<',
        '.' => '>',
        '/' => '?',
        _ => ch,
    }
}

pub fn encode_key_with(
    key: &rune::KeyEvent,
    modes: KeyModes,
    key_base: Option<char>,
    alt_as_meta: bool,
) -> Option<Vec<u8>> {
    use rune::Key;

    let mods = key.mods;
    // ⌘ shortcuts belong to the app (copy, paste, new tab); Ctrl is the terminal's on macOS.
    if mods.cmd && !mods.ctrl {
        return None;
    }

    // Disabling Option-as-Meta only stops plain Option+character text from turning into
    // Esc+key so OS layouts can compose symbols (e.g. Option+3 -> '#'); navigation and
    // control keys (Alt+Arrow, Alt+Enter, Alt+Backspace, F-keys) always preserve Alt.
    let suppress_text_alt =
        !alt_as_meta && mods.alt && !mods.ctrl && !mods.logo && matches!(key.key, Key::Text(_));
    let effective_alt = mods.alt && !suppress_text_alt;
    let normalized_alt_text = if alt_as_meta
        && mods.alt
        && !mods.ctrl
        && let Key::Text(text) = &key.key
        && !text.is_ascii()
        && let Some(base) = key_base
    {
        let mapped = if mods.shift {
            shifted_us_ascii(base)
        } else {
            base
        };
        Some(mapped.to_string())
    } else {
        None
    };

    let modifier = 1
        + u8::from(mods.shift)
        + 2 * u8::from(effective_alt)
        + 4 * u8::from(mods.ctrl)
        + 8 * u8::from(mods.logo);

    // Kitty takes precedence when both enhanced keyboard protocols are on.
    // Flag 16 only adds a field to sequences enabled by flags 1 or 8.
    if modes.disambiguate || modes.report_all_keys {
        let modified_text = mods.ctrl || effective_alt || mods.logo;
        let code = match &key.key {
            Key::Enter if modes.report_all_keys || modifier > 1 => Some(13),
            Key::Backspace if modes.report_all_keys || modifier > 1 => Some(127),
            Key::Tab if modes.report_all_keys || modifier > 1 => Some(9),
            Key::Escape => Some(27),
            Key::Command(_) | Key::Text(_)
                if modes.report_all_keys || (modes.disambiguate && modified_text) =>
            {
                let ch = match &key.key {
                    Key::Command(ch) => Some(*ch),
                    Key::Text(text) => normalized_alt_text
                        .as_deref()
                        .unwrap_or(text)
                        .chars()
                        .next(),
                    _ => None,
                };
                ch.map(|ch| kitty_key_code(ch, mods.ctrl))
            }
            _ => None,
        };
        if let Some(code) = code {
            let text = modes
                .report_associated_text
                .then(|| {
                    if let Some(mapped) = normalized_alt_text.as_deref() {
                        Some(mapped)
                    } else {
                        kitty_associated_text(&key.key, mods)
                    }
                })
                .flatten();
            return Some(encode_kitty_unicode(code, modifier, text));
        }
    }

    // Preserve xterm modifyOtherKeys behavior when Kitty disambiguation did
    // not claim the event. In particular, level 1 keeps legacy Ctrl chords.
    if modes.modify_other_keys != 0 {
        let code = match &key.key {
            Key::Enter if modifier > 1 => Some(13),
            Key::Backspace if modifier > 1 => Some(127),
            Key::Tab if modifier > 1 => Some(9),
            Key::Escape if modifier > 1 => Some(27),
            Key::Command(_) | Key::Text(_)
                if (mods.ctrl || effective_alt) && modes.modify_other_keys == 2 =>
            {
                let ch = match &key.key {
                    Key::Command(ch) => Some(*ch),
                    Key::Text(text) => {
                        let source = normalized_alt_text.as_deref().unwrap_or(text);
                        (source.len() == 1).then(|| source.chars().next()).flatten()
                    }
                    _ => None,
                };
                ch.filter(char::is_ascii).map(|c| match c {
                    '\0' => 32,
                    '\x01'..='\x1a' => c as u32 + 96,
                    _ => c.to_ascii_lowercase() as u32,
                })
            }
            _ => None,
        };
        if let Some(code) = code {
            return Some(format!("\x1b[27;{modifier};{code}~").into_bytes());
        }
    }

    if mods.ctrl {
        let ch = match &key.key {
            Key::Text(text) if text.chars().count() == 1 => text.chars().next(),
            Key::Command(ch) => Some(*ch),
            _ => None,
        };
        if let Some(ch) = ch {
            let byte = match ch {
                // Some platforms already deliver the C0 control character.
                '\u{1}'..='\u{1f}' => Some(ch as u8),
                'a'..='z' => Some(ch as u8 - b'a' + 1),
                'A'..='Z' => Some(ch as u8 - b'A' + 1),
                ' ' | '@' | '2' => Some(0),
                '[' | '3' => Some(0x1b),
                '\\' | '4' => Some(0x1c),
                ']' | '5' => Some(0x1d),
                '^' | '6' => Some(0x1e),
                '_' | '-' | '7' => Some(0x1f),
                '?' | '8' => Some(0x7f),
                _ => None,
            };
            if let Some(byte) = byte {
                return Some(with_alt(mods.alt, vec![byte]));
            }
        }
    }

    let cursor = |letter: u8| -> Vec<u8> {
        if modifier > 1 {
            format!("\x1b[1;{modifier}{}", letter as char).into_bytes()
        } else if modes.application_cursor && !modes.report_all_keys {
            vec![0x1b, b'O', letter]
        } else {
            vec![0x1b, b'[', letter]
        }
    };
    let tilde = |code: u8| -> Vec<u8> {
        if modifier > 1 {
            format!("\x1b[{code};{modifier}~").into_bytes()
        } else {
            format!("\x1b[{code}~").into_bytes()
        }
    };

    let bytes = match &key.key {
        Key::Text(text) if !mods.ctrl => {
            if alt_as_meta {
                return Some(with_alt(
                    mods.alt,
                    normalized_alt_text
                        .as_deref()
                        .unwrap_or(text)
                        .as_bytes()
                        .to_vec(),
                ));
            }
            return Some(text.as_bytes().to_vec());
        }
        Key::Enter => with_alt(effective_alt, b"\r".to_vec()),
        Key::Backspace => with_alt(effective_alt, vec![0x7f]),
        Key::Tab if mods.shift => b"\x1b[Z".to_vec(),
        Key::Tab => b"\t".to_vec(),
        Key::Escape => vec![0x1b],
        Key::Up => cursor(b'A'),
        Key::Down => cursor(b'B'),
        Key::Right => cursor(b'C'),
        Key::Left => cursor(b'D'),
        Key::Home => cursor(b'H'),
        Key::End => cursor(b'F'),
        Key::Insert => tilde(2),
        Key::Delete => tilde(3),
        Key::PageUp => tilde(5),
        Key::PageDown => tilde(6),
        Key::Function(n @ 1..=4) => {
            let letter = b"PQRS"[usize::from(n - 1)];
            if modifier > 1 {
                format!("\x1b[1;{modifier}{}", letter as char).into_bytes()
            } else {
                vec![0x1b, b'O', letter]
            }
        }
        Key::Function(n @ 5..=12) => tilde([15, 17, 18, 19, 20, 21, 23, 24][usize::from(n - 5)]),
        _ => return None,
    };
    Some(bytes)
}

/// A pointer event to report to a program that enabled mouse tracking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseKind {
    Press(u8),
    Release(u8),
    Drag(u8),
    /// Motion with no button held, reported only in DECSET 1003 mode.
    Motion,
    WheelUp,
    WheelDown,
}

/// Encodes a mouse event for the program's requested protocol, or `None` when it doesn't want it.
/// `row` and `col` are zero-based cells.
pub fn encode_mouse(
    screen: &retty_vt::Screen,
    kind: MouseKind,
    row: u16,
    col: u16,
    mods: rune::Mods,
) -> Option<Vec<u8>> {
    use retty_vt::{MouseProtocolEncoding as Enc, MouseProtocolMode as Mode};
    let mode = screen.mouse_protocol_mode();
    let wanted = match kind {
        MouseKind::Press(_) | MouseKind::WheelUp | MouseKind::WheelDown => mode != Mode::None,
        MouseKind::Release(_) => matches!(
            mode,
            Mode::PressRelease | Mode::ButtonMotion | Mode::AnyMotion
        ),
        MouseKind::Drag(_) => matches!(mode, Mode::ButtonMotion | Mode::AnyMotion),
        MouseKind::Motion => mode == Mode::AnyMotion,
    };
    if !wanted {
        return None;
    }
    let mut code: u32 = match kind {
        MouseKind::Press(button) | MouseKind::Release(button) => u32::from(button.min(2)),
        MouseKind::Drag(button) => 32 + u32::from(button.min(2)),
        MouseKind::Motion => 35,
        MouseKind::WheelUp => 64,
        MouseKind::WheelDown => 65,
    };
    code += 4 * u32::from(mods.shift) + 8 * u32::from(mods.alt) + 16 * u32::from(mods.ctrl);
    let (x, y) = (u32::from(col) + 1, u32::from(row) + 1);
    match screen.mouse_protocol_encoding() {
        Enc::Sgr => {
            let end = if matches!(kind, MouseKind::Release(_)) {
                'm'
            } else {
                'M'
            };
            Some(format!("\x1b[<{code};{x};{y}{end}").into_bytes())
        }
        encoding => {
            if matches!(kind, MouseKind::Release(_)) {
                code = (code & !3) | 3;
            }
            let mut out = b"\x1b[M".to_vec();
            for value in [code, x, y] {
                let value = value + 32;
                if encoding == Enc::Utf8 {
                    let ch = char::from_u32(value)?;
                    let mut buf = [0; 4];
                    out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                } else {
                    out.push(u8::try_from(value).ok()?);
                }
            }
            Some(out)
        }
    }
}

fn with_alt(alt: bool, mut bytes: Vec<u8>) -> Vec<u8> {
    if alt {
        bytes.insert(0, 0x1b);
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Key, KeyEvent, Mods};

    fn event(key: Key, mods: Mods) -> KeyEvent {
        KeyEvent { key, mods }
    }

    fn encode(key: Key, mods: Mods) -> Option<Vec<u8>> {
        encode_key(&event(key, mods), KeyModes::default())
    }

    fn kitty(flags: u16) -> KeyModes {
        KeyModes {
            disambiguate: flags & 1 != 0,
            report_all_keys: flags & 8 != 0,
            report_associated_text: flags & 16 != 0,
            ..Default::default()
        }
    }

    fn assert_keys(modes: KeyModes, cases: Vec<(Key, Mods, &[u8])>) {
        for (key, mods, expected) in cases {
            assert_eq!(
                encode_key(&event(key.clone(), mods), modes),
                Some(expected.to_vec()),
                "unexpected encoding for {key:?} with {mods:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn drain_budget_preserves_fragmented_control_sequences_and_queue_accounting() {
        let corpus = "start \x1b]8;;https://example.invalid/a?q=1\x1b\\链接🙂\x1b]8;;\x1b\\ \x1bPunterminated\x18after\r\n\x1b[38;5;123mcolor\x1b[0m".as_bytes();
        let mut expected = parser(INITIAL_ROWS, INITIAL_COLS, 0);
        expected.process(corpus);
        let mut term = TerminalSession::pending(1, "test".into(), "/".into(), "sh".into(), None);
        let (output, events) = mpsc::channel();
        term.events = events;
        for chunk in corpus.chunks(3) {
            output.send(Event::Output(chunk.to_vec())).unwrap();
        }
        term.queued_output.store(corpus.len(), Ordering::Relaxed);

        let mut zero = DrainBudget { remaining: 0 };
        assert!(term.drain_output_within(&mut zero, true).1);
        let mut fb = DrainBudget { remaining: 11 };
        assert_eq!(term.drain_output_within(&mut fb, true), (true, true));
        assert_eq!(fb.remaining, 0);
        assert_eq!(term.queued_output_bytes(), corpus.len() - 11);
        for _ in 0..corpus.len() {
            if term.queued_output_bytes() == 0 {
                break;
            }
            let changed = term.drain_output_within(&mut DrainBudget { remaining: 13 }, true);
            assert!(changed.0 && changed.1);
        }
        assert_eq!(term.queued_output_bytes(), 0);
        assert!(term.pending_output.is_none());
        assert_eq!(term.screen().contents(), expected.screen().contents());
        assert_eq!(
            term.parser.callbacks().links.at(term.screen(), 0, 6),
            Some("https://example.invalid/a?q=1")
        );
        assert_eq!(term.drain_output(), (false, false));
    }

    #[cfg(unix)]
    #[test]
    fn shared_and_background_budgets_leave_work_for_other_sessions() {
        let mut terminals: Vec<_> = (0..3)
            .map(|id| {
                let mut term =
                    TerminalSession::pending(id, "test".into(), "/".into(), "sh".into(), None);
                let (output, events) = mpsc::channel();
                term.events = events;
                output.send(Event::Output(vec![b'x'; 20 * 1024])).unwrap();
                term.queued_output.store(20 * 1024, Ordering::Relaxed);
                term
            })
            .collect();
        terminals[1].set_visible(false);

        let mut budget = DrainBudget::default();
        let first = terminals[0].drain_output_within(&mut budget, true);
        let second = terminals[1].drain_output_within(&mut budget, true);
        let third = terminals[2].drain_output_within(&mut budget, true);
        assert!(first.1 && second.1);
        assert!(third.1);
        assert_eq!(terminals[0].queued_output_bytes(), 4 * 1024);
        assert_eq!(terminals[1].queued_output_bytes(), 18 * 1024);
        assert_eq!(terminals[2].queued_output_bytes(), 6 * 1024);
        assert_eq!(budget.remaining, 0);
    }

    #[cfg(unix)]
    #[test]
    fn unclosed_synchronized_output_expires_without_more_events() {
        let mut term = TerminalSession::pending(1, "test".into(), "/".into(), "sh".into(), None);
        term.status = SessionStatus::Running;
        let (output, events) = mpsc::sync_channel(1);
        term.events = events;
        output
            .send(Event::Output(
                b"before\x1b[?2026h\x1b[H\x1b[Kafter".to_vec(),
            ))
            .unwrap();

        assert!(term.drain_output().0);
        assert_eq!(term.contents(), "before");
        assert!(term.sync_delay().is_some());
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(term.drain_output().0);
        assert_eq!(term.contents(), "after");
        assert!(term.sync_delay().is_none());
    }

    #[cfg(unix)]
    fn daemon_frame(id: retty_daemon::SessionId, revision: u64) -> retty_daemon::Frame {
        retty_daemon::Frame {
            session: retty_daemon::SessionInfo {
                id,
                pid: 1,
                shell: "sh".into(),
                args: vec![],
                initial_cwd: "/".into(),
                size: retty_daemon::Size::default(),
                status: retty_daemon::Status::Running,
                revision,
                cwd: None,
                capabilities: retty_daemon::SessionCapabilities::CURRENT,
                network: None,
                handle: None,
                handle_manual: false,
                agent_active: false,
                workspace_id: None,
            },
            offset: 0,
            history_rows: 2,
            alternate_screen: false,
            title: "new".into(),
            application_cursor: false,
            bracketed_paste: false,
            grid_patch: Vec::new(),
            vt: String::new(),
            incremental: false,
            links: vec![],
            pictures: vec![],
            cwd: None,
            clipboard: None,
            bell: 2,
            program: None,
            shell: None,
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_delayed_snapshot_cannot_replace_more_recent_live_output() {
        let id = retty_daemon::SessionId::new_v4();
        let mut term =
            TerminalSession::pending(1, "test".into(), "/".into(), "sh".into(), Some(id));
        let mut frame = daemon_frame(id, 42);
        frame.vt = "baseline".into();
        frame.clipboard = Some((1, "before attachment".into()));
        term.apply_frame(&frame);
        assert!(term.take_clipboard().is_none());

        frame.session.revision = 43;
        frame.vt = "latest output".into();
        frame.clipboard = Some((2, "recent".into()));
        term.apply_frame(&frame);
        assert_eq!(term.take_clipboard().as_deref(), Some("recent"));
        frame.session.revision = 42;
        frame.vt = "stale".into();
        frame.clipboard = Some((1, "old".into()));
        term.apply_frame(&frame);
        assert!(term.contents().contains("latest output"));
        assert!(term.take_clipboard().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn daemon_live_history_growth_compensates_scroll_and_rejects_history_regression() {
        let id = retty_daemon::SessionId::new_v4();
        let (event_tx, events) = mpsc::channel();
        let mut term =
            TerminalSession::pending(1, "test".into(), "/".into(), "sh".into(), Some(id));
        term.events = events;

        let mut initial = daemon_frame(id, 10);
        initial.history_rows = 100;
        initial.vt = "live-100".into();
        term.apply_frame(&initial);

        // Simulate user scrolled up 40 lines into history.
        term.scroll = 40;
        term.displayed_scroll = 40;

        // Live output appends 12 rows while the user reads history.
        let mut grew = daemon_frame(id, 11);
        grew.history_rows = 112;
        grew.vt = "live-112".into();
        event_tx.send(Event::Frame(Box::new(grew))).unwrap();
        let mut budget = DrainBudget::default();
        let (changed, _) = term.drain_output_within(&mut budget, true);
        assert!(changed);
        assert_eq!(term.history_len(), 112);
        assert_eq!(term.scroll_offset(), 52);
        assert_eq!(term.displayed_scroll, 52);
        // Live content must not replace the scrolled history screen.
        assert!(term.contents().contains("live-100"));

        // An older in-flight snapshot must not regress `history` backwards.
        let mut older_snapshot = daemon_frame(id, 10);
        older_snapshot.offset = 40;
        older_snapshot.history_rows = 100;
        older_snapshot.vt = "history-40".into();
        term.apply_frame(&older_snapshot);
        assert_eq!(term.history_len(), 112);
        assert!(term.contents().contains("history-40"));
    }

    #[cfg(unix)]
    #[test]
    fn attachment_and_reconnect_do_not_replay_clipboard_writes() {
        use crate::shell::{Command, Position, State};
        let id = retty_daemon::SessionId::new_v4();
        let mut term =
            TerminalSession::pending(1, "test".into(), "/".into(), "sh".into(), Some(id));
        let state = State {
            first_line: 4,
            commands: vec![Command {
                prompt: Position { line: 4, column: 0 },
                input: Some(Position { line: 4, column: 2 }),
                output: Some(Position { line: 5, column: 0 }),
                end: Some(Position { line: 6, column: 0 }),
                exit_code: Some(9),
            }],
        };
        let mut frame = daemon_frame(id, 1);
        frame.clipboard = Some((8, "before attachment".into()));
        frame.shell = Some(state.clone());
        term.apply_frame(&frame);
        assert!(term.take_clipboard().is_none());
        assert_eq!(term.shell_state(), Some(state));

        // Frames from an older daemon omit the optional shell field entirely.
        let mut json = serde_json::to_value(&frame).unwrap();
        json.as_object_mut().unwrap().remove("shell");
        let old: retty_daemon::Frame = serde_json::from_value(json).unwrap();
        assert!(old.shell.is_none());

        frame.session.revision = 2;
        frame.clipboard = Some((9, "new write".into()));
        term.apply_frame(&frame);
        assert_eq!(term.take_clipboard().as_deref(), Some("new write"));

        let fresh = TerminalSession::pending(2, "test".into(), "/".into(), "sh".into(), Some(id));
        term.reattach(fresh);
        frame.session.revision = 3;
        frame.clipboard = Some((10, "while disconnected".into()));
        term.apply_frame(&frame);
        assert!(term.take_clipboard().is_none());
        frame.session.revision = 4;
        frame.clipboard = Some((11, "after reconnect".into()));
        term.apply_frame(&frame);
        assert_eq!(term.take_clipboard().as_deref(), Some("after reconnect"));
    }

    #[cfg(unix)]
    #[test]
    fn mixed_holders_negotiate_per_session_and_reconnect_clears_errors() {
        let old_id = retty_daemon::SessionId::new_v4();
        let new_id = retty_daemon::SessionId::new_v4();
        let mut old =
            TerminalSession::pending(1, "test".into(), "/".into(), "sh".into(), Some(old_id));
        let mut new =
            TerminalSession::pending(2, "test".into(), "/".into(), "sh".into(), Some(new_id));
        let mut old_frame = daemon_frame(old_id, 1);
        old_frame.session.capabilities = retty_daemon::SessionCapabilities::default();
        let mut wire = serde_json::to_value(&old_frame).unwrap();
        let object = wire.as_object_mut().unwrap();
        object["session"]
            .as_object_mut()
            .unwrap()
            .remove("capabilities");
        object["session"]["future_field"] = serde_json::json!({"unknown": true});
        old_frame = serde_json::from_value(wire).unwrap();
        old.apply_frame(&old_frame);
        new.apply_frame(&daemon_frame(new_id, 1));

        assert_eq!(
            old.capabilities(),
            retty_daemon::SessionCapabilities::default()
        );
        assert_eq!(
            new.capabilities(),
            retty_daemon::SessionCapabilities::CURRENT
        );
        assert!(new.capabilities().logical_history && new.capabilities().palette);
        assert!(!old.capabilities().logical_history && !old.capabilities().palette);

        new.disconnect(SessionStatus::Lost(
            "Connection reset; https://example.test/?token=test-token-7f3c".into(),
        ));
        assert!(new.connection_diagnostic().is_some());
        let SessionStatus::Lost(message) = new.status() else {
            panic!("channel loss should remain reconnectable")
        };
        assert!(!message.contains("test-token") && !message.contains("https://"));
        old.disconnect(SessionStatus::Lost(
            "Session no longer available in the daemon".into(),
        ));
        assert_eq!(old.status(), &SessionStatus::Missing);
        let fresh =
            TerminalSession::pending(2, "test".into(), "/".into(), "sh".into(), Some(new_id));
        new.reattach(fresh);
        assert!(new.connection_diagnostic().is_none());
        new.apply_frame(&daemon_frame(new_id, 2));
        assert_eq!(
            new.capabilities(),
            retty_daemon::SessionCapabilities::CURRENT
        );
    }

    #[cfg(unix)]
    #[test]
    fn command_blocks_survive_scrolling_but_not_reflow_or_alternate_screen() {
        let mut term = TerminalSession::pending(1, "test".into(), "/".into(), "sh".into(), None);
        term.parser = parser(6, 20, 10);
        term.last_size = (6, 20);
        term.parser.process(
            b"\x1b]133;A\x07$ \x1b]133;B\x07echo ok\r\n\x1b]133;C\x07ok\r\n\x1b]133;D;0\x07",
        );
        let view = term.command_view().unwrap();
        let command = view.target(None).unwrap();
        let range = view
            .copy_range(&command, crate::command_blocks::CopyKind::Command)
            .unwrap();
        assert_eq!(view.read(term.parser.screen(), range), "echo ok");
        let cursor = term.screen().cursor_position();
        let input = term.input_version();
        term.reveal_line(0);
        assert_eq!(term.screen().cursor_position(), cursor);
        assert_eq!(term.input_version(), input);

        term.parser.process(b"\x1b[?1049h");
        assert!(term.command_view().is_none());
        term.parser.process(b"\x1b[?1049l");
        assert!(term.command_view().is_some());
        term.resize(6, 21);
        assert!(term.command_view().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn process_exit_details_survive_the_legacy_ended_status() {
        let id = retty_daemon::SessionId::new_v4();
        let mut term =
            TerminalSession::pending(1, "test".into(), "/".into(), "sh".into(), Some(id));
        let mut frame = daemon_frame(id, 1);
        frame.session.status = retty_daemon::Status::Exited {
            code: 23,
            signal: Some("SIGTERM".into()),
        };
        term.apply_frame(&frame);
        assert_eq!(term.status(), &SessionStatus::Exited(Some(23)));
        let diagnostic = term.connection_diagnostic().unwrap();
        assert_eq!(diagnostic.exit().unwrap().code, Some(23));
        assert_eq!(
            diagnostic.exit().unwrap().signal.as_deref(),
            Some("SIGTERM")
        );

        term.record_ended_diagnostic(&SessionStatus::Exited(Some(23)));
        assert_eq!(
            term.connection_diagnostic()
                .unwrap()
                .exit()
                .unwrap()
                .signal
                .as_deref(),
            Some("SIGTERM")
        );
    }

    #[cfg(unix)]
    #[test]
    fn managed_command_blocks_revalidate_history_and_reattachment() {
        use crate::command_blocks::CopyKind;
        use crate::shell::{Command, Position, State};
        let id = retty_daemon::SessionId::new_v4();
        let mut term =
            TerminalSession::pending(1, "test".into(), "/".into(), "sh".into(), Some(id));
        let state = State {
            first_line: 4,
            commands: vec![Command {
                prompt: Position { line: 4, column: 0 },
                input: Some(Position { line: 4, column: 2 }),
                output: Some(Position { line: 5, column: 0 }),
                end: Some(Position { line: 6, column: 0 }),
                exit_code: Some(9),
            }],
        };
        let mut frame = daemon_frame(id, 1);
        frame.shell = Some(state.clone());
        term.apply_frame(&frame);
        let view = term.command_view().unwrap();
        let command = view.target(None).unwrap();
        assert_eq!(
            view.copy_range(&command, CopyKind::Output),
            Some(Some(((1, 0), (1, u16::MAX))))
        );

        frame.session.revision = 2;
        frame.alternate_screen = true;
        term.apply_frame(&frame);
        assert!(term.command_view().is_none());
        frame.session.revision = 3;
        frame.alternate_screen = false;
        frame.shell = Some(State {
            first_line: 5,
            ..state.clone()
        });
        term.apply_frame(&frame);
        assert!(term.command_view().unwrap().target(None).is_none());

        let fresh = TerminalSession::pending(2, "test".into(), "/".into(), "sh".into(), Some(id));
        term.reattach(fresh);
        frame.session.revision = 4;
        frame.shell = Some(state);
        term.apply_frame(&frame);
        assert!(term.command_view().unwrap().target(None).is_some());
    }

    #[cfg(unix)]
    #[test]
    fn managed_frame_restores_decscusr_for_rendering() {
        use retty_daemon::SessionId;
        let id = SessionId::new_v4();
        let mut source = parser(10, 40, 0);
        source.process(b"\x1b[3 q");
        let mut frame = daemon_frame(id, 1);
        frame.vt = source.screen().state_formatted();
        assert!(frame.vt.contains("\x1b[3 q"));

        let mut term =
            TerminalSession::pending(1, "test".into(), "/".into(), "sh".into(), Some(id));
        term.apply_frame(&frame);
        term.status = SessionStatus::Running;
        assert_eq!(
            term.screen().cursor_style(),
            retty_vt::CursorStyle::BlinkUnderline
        );
        let mut cache = crate::render::GridRenderCache::default();
        let rendered = crate::render::render_grid(
            term.screen(),
            &Palette::default(),
            rune::TextStyle::new(13.0, 400.0).mono().lh(20.0),
            Overlay {
                cursor: true,
                cursor_style: term.screen().cursor_style(),
                ..Overlay::default()
            },
            &mut cache,
        );
        assert_eq!(
            rendered.cursor.unwrap().style,
            retty_vt::CursorStyle::BlinkUnderline
        );
    }

    #[test]
    fn paste_preserves_unicode_and_cannot_break_out_of_brackets() {
        assert_eq!(
            paste_bytes("写入\r\ntext\tend\n", false),
            "写入\rtext\tend\r".as_bytes()
        );
        let data = paste_bytes("ab\x1b[201~\r\ncd\x00\x03", true);
        assert_eq!(data, b"\x1b[200~ab[201~\ncd\x1b[201~");
    }

    #[test]
    fn osc_sequences_report_directory_clipboard_and_bell() {
        let mut parser = parser(4, 20, 0);
        parser.process(b"\x1b]7;file://host/tmp/a%20b\x07\x1b]52;c;aGVsbG8=\x07\x07");
        let tracker = parser.callbacks();
        assert_eq!(tracker.cwd.as_deref(), Some(Path::new("/tmp/a b")));
        assert_eq!(tracker.clipboard, Some((1, "hello".to_owned())));
        assert_eq!(tracker.bell, 1);
        assert_eq!(
            retty_vt::decode_base64(b"5Lit5paH"),
            Some("中文".as_bytes().to_vec())
        );

        parser.process(b"\x1b]9;4;4\x1b\\");
        assert_eq!(parser.callbacks().bell, 1, "OSC 9;4 is state, not a bell");
        parser.process(b"\x1b]9;Waiting for approval\x07");
        parser.process(b"\x1b]777;notify;Agent;Ready\x1b\\");
        parser.process(b"\x1b]99;i=7:d=0:p=title;Wait\x1b\\");
        parser.process(b"\x1b]99;i=7:d=1:p=body;Body\x1b\\");
        assert_eq!(parser.callbacks().bell, 4);
    }

    #[cfg(unix)]
    #[test]
    fn osc_7501_query_replies_before_da1_and_rate_limits_in_direct_tracker() {
        let mut p = parser(4, 20, 0);
        crate::queries::Replies::process(&mut p, b"\x1b[>0q\x1b[?u\x1b]7501;?\x07\x1b[c", |e| {
            &mut e.replies
        });
        let mut expected =
            format!("\x1bP>|retty {}\x1b\\\x1b[?0u", env!("CARGO_PKG_VERSION")).into_bytes();
        expected.extend_from_slice(retty_daemon::program::REPLY);
        expected.extend_from_slice(b"\x1b[?1;0c");
        assert_eq!(p.callbacks_mut().replies.take(), expected);

        // Duplicate queries in the same chunk obey the 250ms rate limit.
        let mut dup = parser(4, 20, 0);
        crate::queries::Replies::process(
            &mut dup,
            b"\x1b]7501;?\x07\x1b]7501;?\x1b\\\x1b[c",
            |e| &mut e.replies,
        );
        let mut once = retty_daemon::program::REPLY.to_vec();
        once.extend_from_slice(b"\x1b[?1;0c");
        assert_eq!(dup.callbacks_mut().replies.take(), once);

        // Split-chunk BEL and ST probes preserve FIFO order before DA1.
        for (first, second) in [
            (&b"\x1b[>0q\x1b[?u\x1b]7501;"[..], &b"?\x07\x1b[c"[..]),
            (&b"\x1b[>0q\x1b[?u\x1b]7501;?\x1b"[..], &b"\\\x1b[c"[..]),
        ] {
            let mut split = parser(4, 20, 0);
            crate::queries::Replies::process(&mut split, first, |e| &mut e.replies);
            let mut combined = split.callbacks_mut().replies.take();
            crate::queries::Replies::process(&mut split, second, |e| &mut e.replies);
            combined.extend_from_slice(&split.callbacks_mut().replies.take());
            assert_eq!(combined, expected);
        }
    }

    #[test]
    fn direct_parser_records_shell_commands_and_ignores_clipboard_reads() {
        let mut parser = parser(4, 20, 10);
        parser.process(b"\x1b]52;c;?\x07");
        assert!(parser.callbacks_mut().replies.take().is_empty());
        parser.process(
            b"\x1b]133;A\x07prompt$ \x1b]133;B\x07secret\r\n\x1b]133;C\x07ok\r\n\x1b]133;D;17\x07",
        );
        let state = parser.callbacks().shell.state().unwrap();
        assert_eq!(state.commands.len(), 1);
        let command = state.commands[0];
        assert_eq!(
            command.prompt,
            crate::shell::Position { line: 0, column: 0 }
        );
        assert_eq!(
            command.input,
            Some(crate::shell::Position { line: 0, column: 8 })
        );
        assert_eq!(command.exit_code, Some(17));
        assert_eq!(
            command.end,
            Some(crate::shell::Position { line: 2, column: 0 })
        );
        assert!(!serde_json::to_string(&state).unwrap().contains("secret"));
    }

    #[test]
    fn row_cells_keep_columns_of_wide_characters() {
        let mut parser = parser(2, 20, 0);
        parser.process("a你b  ".as_bytes());
        let cells = row_cells(parser.screen(), 0);
        assert_eq!(
            cells,
            vec![(0, "a".into()), (1, "你".into()), (3, "b".into())]
        );
        assert_eq!(cells_text(&cells, 1, 3), "你b");
    }

    #[test]
    fn width_only_resize_preserves_position_after_scrolling_and_clearing() {
        let mut vt = retty_vt::Parser::new(32.try_into().unwrap(), 124.try_into().unwrap(), 80);
        vt.process(b"example\x1b[6S\x1b[2J\x1b[6;9Hanchor");
        for cols in [112, 124] {
            vt.set_size(32.try_into().unwrap(), cols.try_into().unwrap());
            assert_eq!(vt.screen().scrollback_len(), 6);
            assert_eq!(vt.screen().cursor_position(), (5, 14));
            assert_eq!(vt.screen().cell(5, 8).unwrap().contents(), "a");
            assert!(vt.screen().cell(32, 0).is_none());
        }
    }

    #[test]
    fn mixed_graphemes_copy_and_reflow_without_loss_in_both_modes() {
        let sample = "A中e\u{301}🇨🇳❤️👩\u{200d}💻B";
        for clustered in [false, true] {
            let mut parser = parser(6, 12, 100);
            if clustered {
                parser.process(b"\x1b[?2027h");
            }
            parser.process(sample.as_bytes());
            assert_eq!(
                parser.screen().history_text(None, true).join(""),
                sample,
                "initial copy, DEC 2027={clustered}"
            );

            let mut cells = Vec::new();
            for row in 0..parser.screen().size().0.get() {
                cells.extend(
                    row_cells(parser.screen(), row)
                        .into_iter()
                        .map(|(_, text)| text),
                );
            }
            if clustered {
                assert!(cells.iter().any(|cell| cell == "🇨🇳"));
                assert!(cells.iter().any(|cell| cell == "👩\u{200d}💻"));
                assert!(cells.iter().any(|cell| cell == "e\u{301}"));
                assert!(cells.iter().any(|cell| cell == "❤️"));
            } else {
                assert!(!cells.iter().any(|cell| cell == "🇨🇳"));
                assert!(!cells.iter().any(|cell| cell == "👩\u{200d}💻"));
                assert!(cells.iter().any(|cell| cell == "e\u{301}"));
            }

            for cols in [5, 7, 17] {
                parser.set_size(6.try_into().unwrap(), cols.try_into().unwrap());
                assert_eq!(
                    parser.screen().history_text(None, true).join(""),
                    sample,
                    "reflow to {cols}, DEC 2027={clustered}"
                );
            }
        }
    }

    #[test]
    fn overlong_grapheme_is_bounded_and_following_text_survives() {
        let mut parser = parser(3, 20, 0);
        parser.process(b"\x1b[?2027h");
        parser.process(format!("e{}普通B", "\u{301}".repeat(256)).as_bytes());
        let copied = parser.screen().history_text(None, true).join("");
        assert!(copied.starts_with('e'));
        assert!(copied.ends_with("普通B"), "{copied:?}");
        assert!(copied.len() < 64, "cell contents must stay bounded");
    }

    #[test]
    fn grapheme_hit_testing_snaps_both_halves_of_a_wide_cell() {
        let mut parser = parser(2, 20, 0);
        parser.process("A中B".as_bytes());
        assert_eq!(grapheme_bounds(parser.screen(), 0, 1), (1, 2));
        assert_eq!(grapheme_bounds(parser.screen(), 0, 2), (1, 2));
        assert_eq!(grapheme_bounds(parser.screen(), 0, 3), (3, 3));
        assert_eq!(cells_text(&row_cells(parser.screen(), 0), 1, 2), "中");
    }

    #[test]
    fn shell_quote_preserves_path_with_spaces_and_quotes() {
        assert_eq!(shell_quote("a b"), "'a b'");
        assert_eq!(shell_quote("a'b"), "'a'\\''b'");
    }

    #[test]
    fn control_socket_paths_are_short_and_machine_specific() {
        let first = ssh_control_path("machine-a");
        let second = ssh_control_path("machine-b");
        assert_ne!(first, second);
        assert!(first.to_string_lossy().len() < 80);
    }

    #[test]
    fn ssh_target_reuses_the_machine_connection_and_enters_the_directory() {
        let target = TerminalTarget::Ssh {
            destination: "dev@example.test".into(),
            port: Some(2222),
            identity_file: None,
            control_path: PathBuf::from("/tmp/retty-x/abc"),
            extra_args: vec!["-R".into(), "127.0.0.1:20001".into()],
            remote_env: vec![("ALL_PROXY".into(), "socks5h://127.0.0.1:20001".into())],
        };
        let env = vec![("APP_ENV".to_owned(), "dev's".to_owned())];
        let launch = target.launch(Path::new("/srv/my app"), &env, &[]);
        assert_eq!(launch.program, "ssh");
        assert!(
            launch
                .args
                .contains(&retty_net::compression_option().to_string())
        );
        assert_eq!(
            launch.args.contains(&"ControlMaster=auto".to_owned()),
            cfg!(unix)
        );
        assert_eq!(
            launch
                .args
                .contains(&"ControlPath=/tmp/retty-x/abc".to_owned()),
            cfg!(unix)
        );
        assert!(launch.args.windows(2).any(|pair| pair == ["-p", "2222"]));
        assert!(
            launch
                .args
                .windows(2)
                .any(|pair| pair == ["-R", "127.0.0.1:20001"])
        );
        assert_eq!(
            launch.args.last().unwrap(),
            "export ALL_PROXY='socks5h://127.0.0.1:20001'; export APP_ENV='dev'\\''s'; \
             cd '/srv/my app' && exec \"${SHELL:-/bin/sh}\" -l"
        );
        assert!(is_env_name("_A1") && !is_env_name("1A") && !is_env_name("A-B"));
        assert_eq!(launch.cwd, None);
    }

    #[test]
    fn maps_text_and_terminal_navigation_keys() {
        assert_eq!(
            encode(Key::Text("λ".into()), Mods::NONE),
            Some("λ".as_bytes().to_vec())
        );
        assert_eq!(encode(Key::Up, Mods::NONE), Some(b"\x1b[A".to_vec()));
        assert_eq!(encode(Key::Enter, Mods::NONE), Some(b"\r".to_vec()));
        assert_eq!(encode(Key::Tab, Mods::SHIFT), Some(b"\x1b[Z".to_vec()));
        assert_eq!(
            encode(Key::Function(5), Mods::NONE),
            Some(b"\x1b[15~".to_vec())
        );
    }

    #[test]
    fn application_cursor_mode_changes_arrow_keys() {
        let modes = KeyModes {
            application_cursor: true,
            ..Default::default()
        };
        assert_eq!(
            encode_key(&event(Key::Up, Mods::NONE), modes),
            Some(b"\x1bOA".to_vec())
        );
    }

    #[test]
    fn maps_control_c_to_etx_in_either_form() {
        assert_eq!(encode(Key::Text("c".into()), Mods::CTRL), Some(vec![3]));
        assert_eq!(encode(Key::Text("\u{3}".into()), Mods::CTRL), Some(vec![3]));
        assert_eq!(encode(Key::Command('c'), Mods::CTRL), Some(vec![3]));
        assert_eq!(encode(Key::Text("[".into()), Mods::CTRL), Some(vec![0x1b]));
    }

    #[test]
    fn kitty_disambiguation_separates_modified_special_keys_and_ctrl_j() {
        assert_keys(
            kitty(1),
            vec![
                (Key::Enter, Mods::NONE, b"\r"),
                (Key::Enter, Mods::SHIFT, b"\x1b[13;2u"),
                (Key::Enter, Mods::ALT, b"\x1b[13;3u"),
                (Key::Enter, Mods::CTRL, b"\x1b[13;5u"),
                (Key::Tab, Mods::NONE, b"\t"),
                (Key::Tab, Mods::SHIFT, b"\x1b[9;2u"),
                (Key::Backspace, Mods::NONE, b"\x7f"),
                (Key::Backspace, Mods::ALT, b"\x1b[127;3u"),
                (Key::Escape, Mods::NONE, b"\x1b[27u"),
                (Key::Text("a".into()), Mods::NONE, b"a"),
                (Key::Text("A".into()), Mods::SHIFT, b"A"),
                (Key::Text("j".into()), Mods::CTRL, b"\x1b[106;5u"),
                (Key::Text("\n".into()), Mods::CTRL, b"\x1b[106;5u"),
                (Key::Text("[".into()), Mods::CTRL, b"\x1b[91;5u"),
                (Key::Text("\u{1b}".into()), Mods::CTRL, b"\x1b[91;5u"),
                (Key::Text("λ".into()), Mods::ALT, b"\x1b[955;3u"),
                (Key::Text("a".into()), Mods::LOGO, b"\x1b[97;9u"),
            ],
        );
    }

    #[test]
    fn kitty_report_all_covers_plain_text_and_legacy_special_keys() {
        assert_keys(
            kitty(8),
            vec![
                (Key::Text("a".into()), Mods::NONE, b"\x1b[97u"),
                (Key::Text("λ".into()), Mods::NONE, b"\x1b[955u"),
                (Key::Enter, Mods::NONE, b"\x1b[13u"),
                (Key::Enter, Mods::SHIFT, b"\x1b[13;2u"),
                (Key::Tab, Mods::NONE, b"\x1b[9u"),
                (Key::Tab, Mods::SHIFT, b"\x1b[9;2u"),
                (Key::Backspace, Mods::NONE, b"\x1b[127u"),
                (Key::Escape, Mods::NONE, b"\x1b[27u"),
                (Key::Text("j".into()), Mods::CTRL, b"\x1b[106;5u"),
                (Key::Up, Mods::SHIFT, b"\x1b[1;2A"),
                (Key::Function(5), Mods::NONE, b"\x1b[15~"),
            ],
        );
        let modes = KeyModes {
            application_cursor: true,
            ..kitty(8)
        };
        assert_eq!(
            encode_key(&event(Key::Up, Mods::NONE), modes),
            Some(b"\x1b[A".to_vec())
        );
    }

    #[test]
    fn kitty_associated_text_contains_codepoints_not_control_chord_text() {
        assert_keys(
            kitty(25),
            vec![
                (Key::Text("a".into()), Mods::NONE, b"\x1b[97;1;97u"),
                (Key::Text("A".into()), Mods::SHIFT, b"\x1b[97;2;65u"),
                (Key::Text("Λ".into()), Mods::SHIFT, b"\x1b[955;2;923u"),
                (
                    Key::Text("a\u{301}".into()),
                    Mods::NONE,
                    b"\x1b[97;1;97:769u",
                ),
                (Key::Text("j".into()), Mods::CTRL, b"\x1b[106;5u"),
                (Key::Text("\n".into()), Mods::CTRL, b"\x1b[106;5u"),
                (
                    Key::Text("A".into()),
                    Mods::CTRL | Mods::SHIFT,
                    b"\x1b[97;6u",
                ),
                (Key::Enter, Mods::NONE, b"\x1b[13u"),
                (Key::Backspace, Mods::NONE, b"\x1b[127u"),
            ],
        );
    }

    #[test]
    fn legacy_ctrl_and_modify_other_keys_survive_kitty_negotiation() {
        assert_eq!(encode(Key::Text("j".into()), Mods::CTRL), Some(vec![10]));
        assert_eq!(encode(Key::Text("\n".into()), Mods::CTRL), Some(vec![10]));
        assert_eq!(
            encode(
                Key::Command('c'),
                Mods {
                    cmd: true,
                    ctrl: true,
                    ..Mods::NONE
                },
            ),
            Some(vec![3])
        );

        let modify = KeyModes {
            modify_other_keys: 2,
            ..Default::default()
        };
        assert_keys(
            modify,
            vec![
                (Key::Text("c".into()), Mods::CTRL, b"\x1b[27;5;99~"),
                (Key::Enter, Mods::NONE, b"\r"),
                (Key::Enter, Mods::SHIFT, b"\x1b[27;2;13~"),
                (Key::Text("λ".into()), Mods::ALT, b"\x1b\xce\xbb"),
            ],
        );
        let both = KeyModes {
            modify_other_keys: 2,
            ..kitty(1)
        };
        assert_eq!(
            encode_key(&event(Key::Text("c".into()), Mods::CTRL), both),
            Some(b"\x1b[99;5u".to_vec())
        );
    }

    #[test]
    fn report_all_does_not_invent_modifier_key_events() {
        for pressed in [false, true] {
            assert_eq!(
                encode_key(
                    &event(
                        Key::Modifier {
                            modifier: rune::Modifier::ShiftLeft,
                            pressed
                        },
                        Mods::NONE,
                    ),
                    kitty(8),
                ),
                None
            );
        }
    }

    #[test]
    fn mouse_reports_follow_the_requested_mode_and_encoding() {
        let mut parser = parser(10, 40, 0);
        assert_eq!(
            encode_mouse(parser.screen(), MouseKind::Press(0), 0, 0, Mods::NONE),
            None
        );
        parser.process(b"\x1b[?1000h");
        assert_eq!(
            encode_mouse(parser.screen(), MouseKind::Press(0), 2, 4, Mods::NONE),
            Some(b"\x1b[M %#".to_vec())
        );
        assert_eq!(
            encode_mouse(parser.screen(), MouseKind::Drag(0), 2, 4, Mods::NONE),
            None
        );
        parser.process(b"\x1b[?1002h\x1b[?1006h");
        assert_eq!(
            encode_mouse(parser.screen(), MouseKind::Drag(0), 2, 4, Mods::NONE),
            Some(b"\x1b[<32;5;3M".to_vec())
        );
        assert_eq!(
            encode_mouse(parser.screen(), MouseKind::Release(0), 2, 4, Mods::NONE),
            Some(b"\x1b[<0;5;3m".to_vec())
        );
        assert_eq!(
            encode_mouse(parser.screen(), MouseKind::WheelUp, 0, 0, Mods::SHIFT),
            Some(b"\x1b[<68;1;1M".to_vec())
        );
    }

    #[test]
    fn no_button_motion_requires_any_motion_and_keeps_modifiers() {
        let mut parser = parser(10, 40, 0);
        assert_eq!(
            encode_mouse(parser.screen(), MouseKind::Motion, 2, 4, Mods::NONE),
            None
        );
        parser.process(b"\x1b[?1000h");
        assert_eq!(
            encode_mouse(parser.screen(), MouseKind::Motion, 2, 4, Mods::NONE),
            None
        );
        parser.process(b"\x1b[?1002h");
        assert_eq!(
            encode_mouse(parser.screen(), MouseKind::Motion, 2, 4, Mods::NONE),
            None
        );
        parser.process(b"\x1b[?1003h");
        assert_eq!(
            encode_mouse(parser.screen(), MouseKind::Motion, 2, 4, Mods::NONE),
            Some(b"\x1b[MC%#".to_vec())
        );
        parser.process(b"\x1b[?1006h");
        assert_eq!(
            encode_mouse(
                parser.screen(),
                MouseKind::Motion,
                2,
                4,
                Mods::ALT | Mods::CTRL,
            ),
            Some(b"\x1b[<59;5;3M".to_vec())
        );
    }

    #[test]
    fn option_acts_as_meta() {
        assert_eq!(
            encode(Key::Text("b".into()), Mods::ALT),
            Some(b"\x1bb".to_vec())
        );
        assert_eq!(
            encode_key_with(
                &event(Key::Text("∫".into()), Mods::ALT),
                KeyModes::default(),
                Some('b'),
                true
            ),
            Some(b"\x1bb".to_vec())
        );
        assert_eq!(
            encode_key_with(
                &event(Key::Text("∫".into()), Mods::ALT | Mods::SHIFT),
                KeyModes::default(),
                Some('b'),
                true
            ),
            Some(b"\x1bB".to_vec())
        );
        assert_eq!(
            encode_key_with(
                &event(Key::Text("∫".into()), Mods::ALT),
                KeyModes::default(),
                Some('b'),
                false
            ),
            Some("∫".as_bytes().to_vec())
        );
        // Shifted macOS Option+punctuation (e.g. Option+Shift+. -> Alt+'>') preserves shifted ASCII.
        assert_eq!(
            encode_key_with(
                &event(Key::Text("˘".into()), Mods::ALT | Mods::SHIFT),
                KeyModes::default(),
                Some('.'),
                true
            ),
            Some(b"\x1b>".to_vec())
        );
        // Disabling Option-as-Meta must still preserve Alt on non-text keys (Enter/Arrows/Backspace).
        assert_eq!(
            encode_key_with(
                &event(Key::Enter, Mods::ALT),
                KeyModes::default(),
                None,
                false
            ),
            Some(b"\x1b\r".to_vec())
        );
        assert_eq!(
            encode_key_with(
                &event(Key::Left, Mods::ALT),
                KeyModes::default(),
                None,
                false
            ),
            Some(b"\x1b[1;3D".to_vec())
        );
        assert_eq!(
            encode_key_with(
                &event(Key::Backspace, Mods::ALT),
                KeyModes::default(),
                None,
                false
            ),
            Some(vec![0x1b, 0x7f])
        );
    }

    #[test]
    fn does_not_send_command_shortcuts_to_the_shell() {
        assert_eq!(encode(Key::Command('c'), Mods::CMD), None);
        assert_eq!(encode(Key::Text("v".into()), Mods::CMD), None);
    }

    #[cfg(unix)]
    fn wait_until(
        session: &mut TerminalSession,
        timeout: std::time::Duration,
        mut pred: impl FnMut(&TerminalSession) -> bool,
    ) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        while std::time::Instant::now() < deadline {
            let (_, more) = session.drain_output();
            if pred(session) {
                return true;
            }
            if more {
                std::thread::sleep(std::time::Duration::from_millis(1));
            } else {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        let _ = session.drain_output();
        pred(session)
    }

    #[cfg(unix)]
    #[test]
    fn direct_pty_background_parser_parity_osc_dec2026_resize_and_shutdown() {
        let wake_count = Arc::new(AtomicUsize::new(0));
        let wake_counter = Arc::clone(&wake_count);
        let wake_slot: SharedWaker = Arc::new(Mutex::new(Some(Arc::new(move || {
            wake_counter.fetch_add(1, Ordering::Relaxed);
        }))));
        let mut session = TerminalSession::spawn_with_scrollback(
            701,
            "direct-parity".into(),
            PathBuf::from("/tmp"),
            TerminalTarget::Local {
                shell: "/bin/sh".into(),
            },
            &[],
            &[],
            wake_slot,
            500,
        )
        .expect("spawn direct pty");

        // 1. OSC 0 title, OSC 7 cwd, OSC 52 clipboard, BEL, OSC 8 hyperlink, OSC 133 command block.
        let script = concat!(
            "printf '\\033]0;DirectTitle\\007'; ",
            "printf '\\033]7;file://localhost/tmp\\007'; ",
            "printf '\\033]52;c;Y2xpcC1vaw==\\007'; ",
            "printf '\\007'; ",
            "printf '\\033]133;A\\007$ \\033]133;B\\007echo hi\\r\\n\\033]133;C\\007hi\\r\\n\\033]133;D;0\\007'; ",
            "printf '\\033]8;;https://example.test/doc\\033\\\\LINK\\033]8;;\\033\\\\\\r\\n'; ",
            "printf 'OSC_PHASE_OK\\r\\n'\r"
        );
        session.send(script.as_bytes().to_vec());
        assert!(
            wait_until(&mut session, std::time::Duration::from_secs(5), |s| {
                s.contents().contains("OSC_PHASE_OK")
            }),
            "timed out waiting for OSC phase: {:?}",
            session.contents()
        );
        assert!(wake_count.load(Ordering::Relaxed) >= 1);
        assert_eq!(session.program_title(), Some("DirectTitle"));
        assert_eq!(session.display_cwd(), Path::new("/tmp"));
        assert_eq!(session.take_clipboard().as_deref(), Some("clip-ok"));
        assert!(session.bell_count() >= 1);
        assert!(session.command_view().is_some());
        let link_found = (0..session.size().0).any(|r| {
            (0..session.size().1).any(|c| {
                session
                    .hyperlink(r, c)
                    .is_some_and(|(url, _)| url == "https://example.test/doc")
            })
        });
        assert!(link_found, "OSC 8 hyperlink must be restored on UI mirror");

        // 2. DEC 2026 synchronized output: unclosed sync freezes output until 250ms timeout.
        session.send(
            b"printf '\\033[2J\\033[HBEFORE_SYNC\\033[?2026h\\033[2J\\033[HAFTER_SYNC'\r".to_vec(),
        );
        assert!(
            wait_until(&mut session, std::time::Duration::from_secs(5), |s| {
                s.contents().contains("BEFORE_SYNC") && s.sync_delay().is_some()
            }),
            "DEC 2026 must freeze viewport on BEFORE_SYNC: {:?}",
            session.contents()
        );
        assert!(!session.contents().contains("AFTER_SYNC"));
        assert!(
            wait_until(&mut session, std::time::Duration::from_secs(2), |s| {
                s.contents().contains("AFTER_SYNC") && s.sync_delay().is_none()
            }),
            "DEC 2026 must expire and reveal AFTER_SYNC: {:?}",
            session.contents()
        );

        // 3. Resize + scrollback + all_lines + clear_history.
        session.resize(12, 50);
        assert_eq!(session.size(), (12, 50));
        assert_eq!(session.screen().size().0.get(), 12);
        assert_eq!(session.screen().size().1.get(), 50);
        session.send(
            b"i=1; while [ $i -le 30 ]; do printf 'SCROLL_LINE_%02d\\r\\n' $i; i=$((i+1)); done\r"
                .to_vec(),
        );
        assert!(
            wait_until(&mut session, std::time::Duration::from_secs(5), |s| {
                s.contents().contains("SCROLL_LINE_30") && s.history_len() > 0
            }),
            "expected scrollback lines: history={}",
            session.history_len()
        );
        let hist_before = session.history_len();
        session.scroll_to(hist_before);
        assert_eq!(session.scroll_offset(), hist_before);
        let lines = session.all_lines();
        assert!(lines.len() >= hist_before + 12);
        session.clear_history();
        assert_eq!(session.history_len(), 0);
        assert_eq!(session.scroll_offset(), 0);

        // 4. Clean shell exit reports exact exit code.
        session.send(b"exit 7\r".to_vec());
        assert!(
            wait_until(&mut session, std::time::Duration::from_secs(5), |s| {
                s.status() == &SessionStatus::Exited(Some(7))
            }),
            "expected Exited(Some(7)), got {:?}",
            session.status()
        );
    }

    #[cfg(unix)]
    #[test]
    fn direct_pty_coalesces_wakes_and_swaps_in_o1() {
        let wake_count = Arc::new(AtomicUsize::new(0));
        let wake_counter = Arc::clone(&wake_count);
        let wake_slot: SharedWaker = Arc::new(Mutex::new(Some(Arc::new(move || {
            wake_counter.fetch_add(1, Ordering::Relaxed);
        }))));
        let mut session = TerminalSession::spawn_with_scrollback(
            702,
            "direct-coalesce".into(),
            PathBuf::from("/tmp"),
            TerminalTarget::Local {
                shell: "/bin/sh".into(),
            },
            &[],
            &[],
            wake_slot,
            200,
        )
        .expect("spawn direct pty");
        session.set_visible(false);

        // Emit 500 lines without draining in between: coalesced wake must fire only once
        // until the UI drains, and a single O(1) drain swaps the entire parsed history in!
        session.send(
            b"i=1; while [ $i -le 500 ]; do printf 'BURST_%03d\\r\\n' $i; i=$((i+1)); done; printf '\\033]0;BurstDone\\007'\r"
                .to_vec(),
        );
        std::thread::sleep(std::time::Duration::from_millis(250));
        let wakes_before_drain = wake_count.load(Ordering::Relaxed);
        assert!(
            wakes_before_drain <= 2,
            "burst of 500 lines without drain should coalesce wakeups, got {wakes_before_drain}"
        );
        assert!(
            wait_until(&mut session, std::time::Duration::from_secs(5), |s| {
                s.program_title() == Some("BurstDone") && s.contents().contains("BURST_500")
            }),
            "background parser must parse full burst off UI thread"
        );
        assert!(session.screen().scrollback_len() > 0);
    }

    #[cfg(unix)]
    #[test]
    fn direct_pty_since_last_swap_stays_bounded_without_ui_draining() {
        let wake_slot: SharedWaker = Arc::new(Mutex::new(None));
        let mut session = TerminalSession::spawn_with_scrollback(
            703,
            "direct-cap".into(),
            PathBuf::from("/tmp"),
            TerminalTarget::Local {
                shell: "/bin/sh".into(),
            },
            &[],
            &[],
            wake_slot,
            200,
        )
        .expect("spawn direct pty");

        // Flood > 6 MiB of output (well past DIRECT_CATCHUP_BYTE_CAP + DIRECT_RAW_QUEUE_CAP)
        // WITHOUT ever calling drain_output() on the UI thread.
        let cmd = concat!(
            "python3 -c 'import sys; ",
            "b = (b\"0123456789abcdef\" * 8 + b\"\\r\\n\") * 512; ",
            "w = sys.stdout.buffer.write; ",
            "[w(b) for _ in range(100)]; ",
            "w(b\"\\r\\nCAP_\" + b\"TEST_\" + b\"DONE\\r\\n\"); ",
            "sys.stdout.buffer.flush()'\r"
        );
        session.send(cmd.as_bytes().to_vec());

        // Let the flood saturate backpressure for 300ms while UI does not drain.
        for _ in 0..15 {
            std::thread::sleep(std::time::Duration::from_millis(20));
            let (catchup_bytes, raw_bytes) = if let Backend::Direct(pty) = &session.backend {
                let bg = pty.shared.bg.lock().unwrap_or_else(|e| e.into_inner());
                (bg.since_last_swap_bytes, bg.raw_bytes)
            } else {
                unreachable!()
            };
            assert!(
                catchup_bytes <= DIRECT_CATCHUP_BYTE_CAP + 16 * 1024,
                "since_last_swap_bytes exceeded cap: {catchup_bytes} > {DIRECT_CATCHUP_BYTE_CAP}"
            );
            assert!(
                raw_bytes <= DIRECT_RAW_QUEUE_CAP + 16 * 1024,
                "raw_bytes exceeded cap: {raw_bytes} > {DIRECT_RAW_QUEUE_CAP}"
            );
        }

        // Once UI resumes draining, backpressure releases and the full stream finishes cleanly.
        assert!(
            wait_until(&mut session, std::time::Duration::from_secs(20), |s| {
                s.contents().contains("CAP_TEST_DONE")
            }),
            "stream must drain cleanly once UI resumes polling"
        );
    }

    #[cfg(unix)]
    #[test]
    fn direct_pty_all_lines_keeps_render_grid_cache_in_lockstep() {
        let wake_slot: SharedWaker = Arc::new(Mutex::new(None));
        let mut session = TerminalSession::spawn_with_scrollback(
            704,
            "direct-lockstep".into(),
            PathBuf::from("/tmp"),
            TerminalTarget::Local {
                shell: "/bin/sh".into(),
            },
            &[],
            &[],
            wake_slot,
            500,
        )
        .expect("spawn direct pty");

        session.send(
            b"i=1; while [ $i -le 60 ]; do printf 'ROW_%02d\\r\\n' $i; i=$((i+1)); done; printf 'PHASE1_OK\\r\\n'\r"
                .to_vec(),
        );
        assert!(wait_until(
            &mut session,
            std::time::Duration::from_secs(5),
            |s| s.contents().contains("PHASE1_OK") && s.screen().scrollback_len() > 0
        ));

        let palette = Palette::default();
        let font = rune::TextStyle::new(13.0, 400.0).mono().lh(20.0);
        let mut cache = crate::render::GridRenderCache::default();
        let before = crate::render::render_grid(
            session.screen(),
            &palette,
            font,
            Overlay::default(),
            &mut cache,
        );
        let before_text: String = before
            .rows
            .iter()
            .map(|r| r.reading().0)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(before_text.contains("PHASE1_OK"));

        // Sweep scrollback via `all_lines()` (as Ctrl+F does), bumping `gen_counter`/`row_gen`.
        let lines = session.all_lines();
        assert!(lines.len() >= 60);
        let _ = crate::render::render_grid(
            session.screen(),
            &palette,
            font,
            Overlay::default(),
            &mut cache,
        );

        // Emit fresh output after `all_lines()` and verify `render_grid` reflects it with zero
        // stale Level 1 / Level 2 cache hits AND both parsers stay in exact `viewport_generation` lockstep.
        session.send(b"printf '\\033[2J\\033[HAFTER_ALL_LINES_FRESH\\r\\n'\r".to_vec());
        assert!(wait_until(
            &mut session,
            std::time::Duration::from_secs(5),
            |s| s.contents().contains("AFTER_ALL_LINES_FRESH")
        ));
        let after = crate::render::render_grid(
            session.screen(),
            &palette,
            font,
            Overlay::default(),
            &mut cache,
        );
        let after_text: String = after
            .rows
            .iter()
            .map(|r| r.reading().0)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            after_text.contains("AFTER_ALL_LINES_FRESH"),
            "render_grid must not serve stale rows after all_lines(): {after_text:?}"
        );
        assert!(
            !after_text.contains("PHASE1_OK"),
            "cleared screen must not retain stale PHASE1_OK rows: {after_text:?}"
        );

        // Wait for background catchup to finish and assert exact `viewport_generation()` parity.
        let ui_gen = session.screen().viewport_generation();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let mut bg_gen = 0;
        while std::time::Instant::now() < deadline {
            if let Backend::Direct(pty) = &session.backend {
                let bg = pty.shared.bg.lock().unwrap_or_else(|e| e.into_inner());
                if bg.pending_catchup.is_empty()
                    && bg.raw_chunks.is_empty()
                    && !bg.ready_to_swap
                    && let Some(p) = bg.parser.as_ref()
                {
                    bg_gen = p.screen().viewport_generation();
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(
            ui_gen, bg_gen,
            "UI and background parsers must maintain exact viewport_generation() lockstep after all_lines()"
        );
    }

    #[cfg(unix)]
    #[test]
    #[ignore]
    fn perf_direct_pty_50mb_bulk_drain() {
        let wake_slot: SharedWaker = Arc::new(Mutex::new(None));
        let mut session = TerminalSession::spawn_with_scrollback(
            999,
            "bench".into(),
            PathBuf::from("/tmp"),
            TerminalTarget::Local {
                shell: "/bin/sh".into(),
            },
            &[],
            &[],
            wake_slot,
            2000,
        )
        .expect("spawn direct pty");

        // Emit ~50 MiB (52,428,800 bytes) of realistic 114-byte lines + sentinel marker.
        // Split the sentinel literal in Python so the shell's command echo never matches early.
        let cmd = concat!(
            "python3 -c 'import sys; ",
            "b = (b\"0123456789abcdef\" * 7 + b\"\\r\\n\") * 512; ",
            "w = sys.stdout.buffer.write; ",
            "[w(b) for _ in range(850)]; ",
            "w(b\"\\r\\nDONE_\" + b\"50MB_\" + b\"SENTINEL\\r\\n\"); ",
            "sys.stdout.buffer.flush()'; exit\r"
        );
        let total_bytes: f64 = (850 * 512 * 114) as f64; // ~47.3 MiB (~49.6 MB)
        let started = std::time::Instant::now();
        session.send(cmd.as_bytes().to_vec());

        // Simulate realistic 60 Hz UI poll loop (4ms max drain budget per 16ms frame, matching AppState::poll).
        let mut ui_time = std::time::Duration::ZERO;
        let mut frames = 0usize;
        let deadline = started + std::time::Duration::from_secs(30);
        while std::time::Instant::now() < deadline {
            let poll_start = std::time::Instant::now();
            let poll_deadline = poll_start + std::time::Duration::from_millis(4);
            for round in 0..64 {
                let mut budget = DrainBudget::default();
                let (_, more) = session.drain_output_within(&mut budget, round == 0);
                if !more || std::time::Instant::now() >= poll_deadline {
                    break;
                }
            }
            ui_time += poll_start.elapsed();
            frames += 1;
            if session.contents().contains("DONE_50MB_SENTINEL") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(12));
        }
        let wall = started.elapsed();
        assert!(
            session.contents().contains("DONE_50MB_SENTINEL"),
            "timed out waiting for 50MB sentinel"
        );
        let mb_per_sec = (total_bytes / (1024.0 * 1024.0)) / wall.as_secs_f64();
        eprintln!(
            "perf_direct_pty_50mb: wall={:?} throughput={:.1} MiB/s ui_cpu={:?} frames={}",
            wall, mb_per_sec, ui_time, frames
        );
    }
}
