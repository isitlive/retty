//! A PTY-backed shell owned by the daemon. Output is parsed continuously, attached or not.
use crate::events::Events;
use crate::protocol::{Frame, SessionId, SessionInfo, SessionSignal, Size, Status};
use nix::sys::signal::{Signal, kill, killpg};
use nix::unistd::Pid;
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};
use tokio::sync::watch;

pub const DEFAULT_SCROLLBACK: usize = 4000;
pub const MIN_SCROLLBACK: usize = 500;
pub const MAX_SCROLLBACK: usize = 100_000;
/// Output is parsed in pieces of at most this size, each its own revision.
const PARSE_CHUNK: usize = 8 * 1024;

/// What to start. `shell` defaults to `$SHELL`, then `/bin/sh`; `cwd` defaults to `$HOME`.
#[derive(Debug, Clone, Default)]
pub struct CreateSpec {
    pub cwd: Option<PathBuf>,
    pub size: Size,
    pub shell: Option<PathBuf>,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub scrollback: Option<usize>,
}

/// Linux can expose the holder's executable briefly while the child is
/// completing exec. Recording that path makes an idle shell look replaced
/// for its entire lifetime. Retry only that transient state on the spawn
/// worker, with a bound even if the requested executable is the holder.
#[cfg(target_os = "linux")]
fn initial_shell_image(pid: u32) -> Option<PathBuf> {
    let path = format!("/proc/{pid}/exe");
    let holder = std::fs::read_link("/proc/self/exe").ok();
    let mut image = std::fs::read_link(&path).ok()?;
    for _ in 0..10 {
        if holder.as_ref() != Some(&image) {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
        image = std::fs::read_link(&path).ok()?;
    }
    Some(image)
}

/// The live working directory of a process, or `None` if it cannot be determined. On macOS this
/// runs `lsof`, which takes tens of milliseconds; call it off latency-sensitive paths.
pub fn process_cwd(pid: u32) -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
    }
    #[cfg(target_os = "macos")]
    {
        // A GUI-launched daemon may have a minimal PATH.
        use std::path::Path;
        let lsof = Path::new("/usr/sbin/lsof");
        let program = if lsof.exists() {
            lsof
        } else {
            Path::new("lsof")
        };
        let output = std::process::Command::new(program)
            .args(["-w", "-a", "-p", &pid.to_string(), "-d", "cwd", "-Fn"])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()?;
        parse_lsof_cwd(&output.stdout)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = pid;
        None
    }
}

/// The first `n` field of `lsof -F` output.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn parse_lsof_cwd(stdout: &[u8]) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    stdout
        .split(|&b| b == b'\n')
        .find_map(|line| line.strip_prefix(b"n"))
        .filter(|path| path.starts_with(b"/"))
        .map(|path| PathBuf::from(std::ffi::OsStr::from_bytes(path)))
}

struct Term {
    parser: retty_vt::Parser<Events>,
    info: SessionInfo,
    /// Last value of [`process_cwd`], refreshed only on demand.
    process_cwd: Option<PathBuf>,
}

impl Term {
    fn info(&self) -> SessionInfo {
        let mut info = self.info.clone();
        info.cwd = (self.parser.callbacks().cwd.clone()).or_else(|| self.process_cwd.clone());
        info
    }
}

pub(crate) struct Session {
    pid: u32,
    term: Mutex<Term>,
    writer: Mutex<Box<dyn Write + Send>>,
    reply: Mutex<Option<std::sync::mpsc::SyncSender<Vec<u8>>>>,
    master: Mutex<Box<dyn MasterPty + Send>>,
    #[cfg(target_os = "linux")]
    shell_image: Option<PathBuf>,
    /// Set as soon as the child has been waited for, so its pid is no longer ours to signal.
    reaped: AtomicBool,
    exited: AtomicBool,
    closed: AtomicBool,
    /// Threads waiting for `term` to read it. The output reader yields to them between chunks,
    /// otherwise a flooding program could starve frames (`Mutex` is not fair).
    readers_waiting: AtomicUsize,
    /// Size of the most recent PTY read, used to coalesce multi-read TUI redraw bursts.
    last_read_bytes: AtomicUsize,
    /// Monotonic timestamp (ms + 1; 0 = never) of the most recent `input()` write, so
    /// `send_frames` skips pacing sleep during a brief interactive echo window.
    last_input_ms: AtomicU64,
    input_epoch: watch::Sender<u64>,
    /// Monotonic baseline shared by interactive echo windows and Linux `/proc` cwd polling.
    spawn_epoch: Instant,
    #[cfg(target_os = "linux")]
    last_cwd_refresh_ms: AtomicU64,
    changed: watch::Sender<()>,
}

fn lock<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn nonzero(size: Size) -> (std::num::NonZeroU16, std::num::NonZeroU16) {
    (size.rows.try_into().unwrap(), size.cols.try_into().unwrap())
}

const PROXY_ENV_KEYS: [&str; 6] = [
    "HTTP_PROXY",
    "http_proxy",
    "HTTPS_PROXY",
    "https_proxy",
    "ALL_PROXY",
    "all_proxy",
];

fn parse_proxy_port_from_env(env: &[(String, String)]) -> Option<u16> {
    for key in ["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"] {
        if let Some((_, val)) = env.iter().rev().find(|(k, _)| k == key) {
            let trimmed = val.trim().trim_end_matches('/');
            let hostport = trimmed.rsplit_once("://").map_or(trimmed, |(_, rest)| rest);
            if let Some((_, port_str)) = hostport.rsplit_once(':')
                && let Ok(port) = port_str.parse::<u16>()
                && port > 0
            {
                return Some(port);
            }
        }
    }
    None
}

fn session_network_info(env: &[(String, String)]) -> crate::protocol::SessionNetworkInfo {
    use crate::protocol::{
        ActualNetDriver, RequestedNetMode, SessionNetCapability, SessionNetHealth,
        SessionNetworkInfo,
    };
    let get = |name: &str| {
        env.iter()
            .rev()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    };
    let upstream_raw = get("RETTY_NET_UPSTREAM");
    let upstream_generation = get("RETTY_NET_GENERATION")
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);
    let has_proxy_env = env
        .iter()
        .any(|(k, _)| PROXY_ENV_KEYS.contains(&k.as_str()));

    if upstream_raw.is_none() && !has_proxy_env {
        return SessionNetworkInfo {
            requested: RequestedNetMode::Off,
            actual_driver: ActualNetDriver::None,
            health: SessionNetHealth::NotShared,
            capability: SessionNetCapability::None,
            reason: None,
            upstream_port: None,
            upstream_generation: 0,
        };
    }

    let upstream_port = upstream_raw
        .and_then(|s| s.parse::<std::net::SocketAddr>().ok())
        .map(|a| a.port())
        .or_else(|| parse_proxy_port_from_env(env));

    SessionNetworkInfo {
        requested: RequestedNetMode::EnvOnly,
        actual_driver: ActualNetDriver::Env,
        health: SessionNetHealth::Working,
        capability: SessionNetCapability::DualStack,
        reason: None,
        upstream_port,
        upstream_generation,
    }
}

struct ReaperEntry {
    pid: u32,
    session: Weak<Session>,
    child: Box<dyn Child + Send + Sync>,
    output_done: bool,
    exited: Option<(Status, Instant)>,
}

#[derive(Default)]
struct ReaperState {
    entries: Vec<ReaperEntry>,
    epoch: u64,
}

struct Reaper {
    state: Mutex<ReaperState>,
    wake: Condvar,
}

static SIGCHLD_WIRED: AtomicBool = AtomicBool::new(false);
static REAPER: OnceLock<Reaper> = OnceLock::new();

fn reaper() -> &'static Reaper {
    REAPER.get_or_init(|| {
        let r = Reaper {
            state: Mutex::default(),
            wake: Condvar::new(),
        };
        let _ = std::thread::Builder::new()
            .name("retty-pty-reaper".into())
            .spawn(reaper_loop);
        r
    })
}

pub(crate) fn mark_sigchld_wired() {
    SIGCHLD_WIRED.store(true, Ordering::Release);
}

pub(crate) fn notify_sigchld() {
    if let Some(r) = REAPER.get() {
        let mut state = lock(&r.state);
        state.epoch = state.epoch.wrapping_add(1);
        r.wake.notify_all();
    }
}

fn reaper_register(pid: u32, session: Weak<Session>, child: Box<dyn Child + Send + Sync>) {
    let r = reaper();
    let mut state = lock(&r.state);
    state.entries.push(ReaperEntry {
        pid,
        session,
        child,
        output_done: false,
        exited: None,
    });
    state.epoch = state.epoch.wrapping_add(1);
    r.wake.notify_all();
}

fn reaper_output_done(pid: u32) {
    if let Some(r) = REAPER.get() {
        let mut state = lock(&r.state);
        for entry in &mut state.entries {
            if entry.pid == pid {
                entry.output_done = true;
            }
        }
        state.epoch = state.epoch.wrapping_add(1);
        r.wake.notify_all();
    }
}

fn reaper_loop() {
    let r = reaper();
    let mut seen_gen = 0u64;
    loop {
        let mut ready: Vec<(Weak<Session>, Status)> = Vec::new();
        {
            let mut state = lock(&r.state);
            loop {
                if state.entries.is_empty() {
                    let guard = r.wake.wait(state).unwrap_or_else(|e| e.into_inner());
                    state = guard;
                    seen_gen = state.epoch;
                    continue;
                }
                let now = Instant::now();
                let mut earliest_deadline: Option<Instant> = None;
                let mut i = 0;
                while i < state.entries.len() {
                    let entry = &mut state.entries[i];
                    if entry.exited.is_none() {
                        match entry.child.try_wait() {
                            Ok(Some(status)) => {
                                let mapped = Status::Exited {
                                    code: status.exit_code(),
                                    signal: status.signal().map(str::to_owned),
                                };
                                if let Some(s) = entry.session.upgrade() {
                                    s.reaped.store(true, Ordering::SeqCst);
                                    s.exited.store(true, Ordering::SeqCst);
                                }
                                entry.exited = Some((mapped, now + Duration::from_millis(500)));
                            }
                            Ok(None) => {}
                            Err(error) => {
                                let mapped = Status::Failed(error.to_string());
                                if let Some(s) = entry.session.upgrade() {
                                    s.reaped.store(true, Ordering::SeqCst);
                                    s.exited.store(true, Ordering::SeqCst);
                                }
                                entry.exited = Some((mapped, now + Duration::from_millis(500)));
                            }
                        }
                    }
                    if let Some((_, deadline)) = &entry.exited {
                        if entry.output_done || now >= *deadline {
                            let removed = state.entries.swap_remove(i);
                            if let Some((status, _)) = removed.exited {
                                ready.push((removed.session, status));
                            }
                            continue;
                        }
                        earliest_deadline =
                            Some(earliest_deadline.map_or(*deadline, |d| d.min(*deadline)));
                    }
                    i += 1;
                }
                if !ready.is_empty() {
                    seen_gen = state.epoch;
                    break;
                }
                if state.entries.is_empty() {
                    continue;
                }
                let fallback = if SIGCHLD_WIRED.load(Ordering::Acquire) {
                    Duration::from_millis(250)
                } else {
                    Duration::from_millis(50)
                };
                let wait_dur = earliest_deadline
                    .map(|d| d.saturating_duration_since(Instant::now()).min(fallback))
                    .unwrap_or(fallback);
                let (guard, _) = r
                    .wake
                    .wait_timeout_while(state, wait_dur, |st| st.epoch == seen_gen)
                    .unwrap_or_else(|e| e.into_inner());
                seen_gen = guard.epoch;
                break;
            }
        }
        for (weak, status) in ready {
            if let Some(session) = weak.upgrade() {
                session.update(|term| term.info.status = status);
            }
        }
    }
}

impl Session {
    #[cfg(test)]
    fn spawn(spec: CreateSpec) -> io::Result<Arc<Self>> {
        Self::spawn_with_colors(spec, None)
    }

    pub(crate) fn spawn_with_colors(
        spec: CreateSpec,
        colors: Option<crate::queries::Colors>,
    ) -> io::Result<Arc<Self>> {
        let mut events = Events::default();
        events.replies.colors = colors;
        let size = spec.size.validate()?;
        let shell = spec
            .shell
            .or_else(|| {
                std::env::var_os("SHELL")
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from)
            })
            .unwrap_or_else(|| "/bin/sh".into());
        let cwd = match spec.cwd {
            Some(cwd) => cwd,
            None => std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| "/".into()),
        };
        if !cwd.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("no such directory: {}", cwd.display()),
            ));
        }
        let pair = native_pty_system()
            .openpty(PtySize {
                rows: size.rows,
                cols: size.cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(io::Error::other)?;
        crate::locale::enable_pty_utf8(&*pair.master);
        let id = SessionId::new_v4();
        let network_info = session_network_info(&spec.env);
        let workspace_id = spec
            .env
            .iter()
            .rev()
            .find(|(k, _)| k == "RETTY_WORKSPACE_ID")
            .map(|(_, v)| v.trim().to_owned())
            .filter(|v| !v.is_empty());
        let explicit_manual = spec
            .env
            .iter()
            .rev()
            .find(|(k, _)| k == "RETTY_HANDLE_MANUAL")
            .is_some_and(|(_, v)| v.trim() == "1");
        let explicit_handle = spec
            .env
            .iter()
            .rev()
            .find(|(k, _)| k == "RETTY_HANDLE")
            .or_else(|| spec.env.iter().rev().find(|(k, _)| k == "RETTY_AGENT_NAME"))
            .and_then(|(_, v)| crate::handles::normalize_handle(v).ok());
        let (handle, handle_manual) = match explicit_handle {
            Some(h) => (h, explicit_manual),
            None => (
                crate::handles::allocate_handle(None, std::iter::empty()),
                false,
            ),
        };
        let has_agent_name = spec
            .env
            .iter()
            .any(|(k, v)| k == "RETTY_AGENT_NAME" && !v.trim().is_empty());
        let mut command = CommandBuilder::new(&shell);
        command.args(&spec.args);
        command.cwd(&cwd);
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");
        command.env("TERM_PROGRAM", "Retty");
        command.env("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION"));
        command.env("RETTY_CAPABILITIES", crate::skill::CAPABILITIES);
        crate::locale::apply_to_pty_command(&mut command, &spec.env, &[]);
        for (key, value) in &spec.env {
            if key != "RETTY_HANDLE_MANUAL" {
                command.env(key, value);
            }
        }
        if network_info.actual_driver == crate::protocol::ActualNetDriver::Env {
            command.env("RETTY_NET_DRIVER", "env");
        }
        command.env("RETTY_HANDLE", &handle);
        if !has_agent_name {
            command.env("RETTY_AGENT_NAME", &handle);
        }
        // Ignore any inherited or forwarded identity from the launching shell.
        command.env("RETTY_SESSION_ID", id.to_string());
        let mut child = pair
            .slave
            .spawn_command(command)
            .map_err(io::Error::other)?;
        drop(pair.slave);
        let reader = pair.master.try_clone_reader().map_err(io::Error::other)?;
        let writer = pair.master.take_writer().map_err(io::Error::other)?;
        let Some(pid) = child.process_id() else {
            let _ = child.kill();
            return Err(io::Error::other("shell has no pid"));
        };
        let (rows, cols) = nonzero(size);
        let info = SessionInfo {
            id,
            pid,
            shell,
            args: spec.args,
            initial_cwd: cwd.clone(),
            size,
            status: Status::Running,
            revision: 0,
            cwd: None,
            capabilities: crate::protocol::SessionCapabilities::CURRENT,
            network: Some(network_info),
            handle: Some(handle),
            handle_manual,
            agent_active: false,
            workspace_id,
        };
        let scrollback = spec
            .scrollback
            .unwrap_or(DEFAULT_SCROLLBACK)
            .clamp(MIN_SCROLLBACK, MAX_SCROLLBACK);
        let session = Arc::new(Self {
            pid,
            term: Mutex::new(Term {
                parser: retty_vt::Parser::new_with_callbacks(rows, cols, scrollback, events),
                info,
                process_cwd: Some(cwd),
            }),
            writer: Mutex::new(writer),
            reply: Mutex::new(None),
            master: Mutex::new(pair.master),
            #[cfg(target_os = "linux")]
            shell_image: initial_shell_image(pid),
            reaped: AtomicBool::new(false),
            exited: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            readers_waiting: AtomicUsize::new(0),
            last_read_bytes: AtomicUsize::new(0),
            last_input_ms: AtomicU64::new(0),
            input_epoch: watch::Sender::new(0),
            spawn_epoch: Instant::now(),
            #[cfg(target_os = "linux")]
            last_cwd_refresh_ms: AtomicU64::new(0),
            changed: watch::Sender::new(()),
        });
        let output = Arc::clone(&session);
        std::thread::Builder::new()
            .name(format!("retty-pty-read-{pid}"))
            .spawn(move || output.read_output(reader))?;
        reaper_register(pid, Arc::downgrade(&session), child);
        Ok(session)
    }

    fn queue_replies(self: &Arc<Self>, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        // Only allocate a worker for a shell that actually queries us or asks
        // for theme notifications. Slow consumers fill a bounded queue, never
        // block the reader or a daemon request.
        let mut reply = lock(&self.reply);
        let sender = reply.get_or_insert_with(|| {
            let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(16);
            let session = Arc::downgrade(self);
            let _ = std::thread::Builder::new()
                .name("retty-tty-replies".into())
                .spawn(move || {
                    while let Ok(data) = rx.recv() {
                        let Some(pty) = session.upgrade() else { break };
                        if pty.input(&data).is_err() {
                            break;
                        }
                    }
                });
            tx
        });
        let _ = sender.try_send(bytes);
    }

    fn read_output(self: &Arc<Self>, mut reader: Box<dyn Read + Send>) {
        let mut buf = vec![0; 64 * 1024];
        // EOF or EIO once every holder of the slave side is gone.
        while let Ok(n @ 1..) = reader.read(&mut buf) {
            // Short critical sections, so frames and requests get in between during a flood.
            // Notify frame subscribers once the whole read buffer has been parsed so an 8 KiB
            // internal chunk boundary never splits a single TUI redraw in half.
            for chunk in buf[..n].chunks(PARSE_CHUNK) {
                let mut bytes = Vec::new();
                self.update_quiet(|term| {
                    crate::queries::Replies::process(&mut term.parser, chunk, |e| &mut e.replies);
                    bytes = term.parser.callbacks_mut().replies.take();
                });
                self.queue_replies(bytes);
            }
            self.last_read_bytes.store(n, Ordering::Release);
            self.changed.send_replace(());
        }
        reaper_output_done(self.pid);
    }

    /// Locks the terminal for reading; [`Session::update`] lets such callers go first.
    fn term(&self) -> MutexGuard<'_, Term> {
        self.readers_waiting.fetch_add(1, Ordering::SeqCst);
        let term = lock(&self.term);
        self.readers_waiting.fetch_sub(1, Ordering::SeqCst);
        term
    }

    fn update_quiet(&self, change: impl FnOnce(&mut Term)) {
        let deadline = Instant::now() + Duration::from_millis(5);
        while self.readers_waiting.load(Ordering::SeqCst) > 0 && Instant::now() < deadline {
            std::thread::yield_now();
        }
        let mut term = lock(&self.term);
        change(&mut term);
        term.info.revision += 1;
    }

    fn update(&self, change: impl FnOnce(&mut Term)) {
        self.update_quiet(change);
        self.last_read_bytes.store(0, Ordering::Release);
        self.changed.send_replace(());
    }

    /// True when the latest PTY read filled a typical kernel TTY buffer chunk
    /// (>= 1 KiB on macOS / 4 KiB on Linux), indicating a multi-read redraw burst.
    pub(crate) fn output_burst_saturated(&self) -> bool {
        self.last_read_bytes.load(Ordering::Acquire) >= 1024
    }

    fn monotonic_ms(&self) -> u64 {
        self.spawn_epoch
            .elapsed()
            .as_millis()
            .min((u64::MAX - 1) as u128) as u64
    }

    pub(crate) fn subscribe_input(&self) -> watch::Receiver<u64> {
        self.input_epoch.subscribe()
    }

    pub(crate) fn in_input_window(&self, window: Duration) -> bool {
        let last = self.last_input_ms.load(Ordering::Acquire);
        if last == 0 {
            return false;
        }
        self.monotonic_ms().saturating_sub(last - 1) < window.as_millis() as u64
    }

    fn is_running(&self) -> bool {
        !self.exited.load(Ordering::Acquire)
    }

    pub(crate) fn info(&self) -> SessionInfo {
        self.term().info()
    }

    /// Updates this live session's handle and agent flags without restarting the PTY.
    /// `handle_manual` is monotonic (`|= manual`) within a session's lifetime; bumps revision
    /// and notifies subscribers only when at least one field actually changed.
    pub(crate) fn set_handle(&self, handle: String, manual: bool, agent_active: bool) {
        let mut changed = false;
        let mut term = lock(&self.term);
        if term.info.handle.as_deref() != Some(handle.as_str()) {
            term.info.handle = Some(handle);
            changed = true;
        }
        let next_manual = term.info.handle_manual || manual;
        if term.info.handle_manual != next_manual {
            term.info.handle_manual = next_manual;
            changed = true;
        }
        if term.info.agent_active != agent_active {
            term.info.agent_active = agent_active;
            changed = true;
        }
        if changed {
            term.info.revision += 1;
            drop(term);
            self.last_read_bytes.store(0, Ordering::Release);
            self.changed.send_replace(());
        }
    }

    /// Re-reads the shell's working directory unless OSC 7 already reported one or the shell
    /// has exited. Blocking (may run `lsof`); the terminal stays unlocked meanwhile.
    pub(crate) fn refresh_cwd(&self) {
        let pid = {
            let term = self.term();
            if term.parser.callbacks().cwd.is_some() || term.info.status != Status::Running {
                return;
            }
            term.info.pid
        };
        if let Some(cwd) = process_cwd(pid) {
            self.term().process_cwd = Some(cwd);
        }
        #[cfg(target_os = "linux")]
        {
            let ms = self.monotonic_ms();
            self.last_cwd_refresh_ms
                .store(ms.saturating_add(1), Ordering::Release);
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn refresh_cwd_throttled(&self, min_interval: Duration) {
        let last = self.last_cwd_refresh_ms.load(Ordering::Acquire);
        if last != 0
            && self.monotonic_ms().saturating_sub(last - 1) < min_interval.as_millis() as u64
        {
            return;
        }
        self.refresh_cwd();
    }

    pub(crate) fn is_reaped(&self) -> bool {
        self.reaped.load(Ordering::SeqCst)
    }

    /// SIGKILL for a shell that ignored the hangup from [`Session::close`].
    pub(crate) fn kill_now(&self) {
        if !self.is_reaped() {
            let _ = kill(Pid::from_raw(self.pid as i32), Signal::SIGKILL);
        }
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<()> {
        self.changed.subscribe()
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    pub(crate) fn clear_history(&self) {
        self.update(|term| {
            let (screen, events) = term.parser.screen_and_callbacks_mut();
            events.shell.clear_history(screen);
            events
                .graphics
                .scroll(false, screen.scrollback_len() as i32);
            screen.clear_scrollback();
            events.links.clear(screen);
        });
    }

    pub(crate) fn history(&self, range: Option<crate::TextRange>, logical: bool) -> Vec<String> {
        self.term().parser.screen().history_text(range, logical)
    }

    pub(crate) fn set_palette(self: &Arc<Self>, colors: crate::queries::Colors) {
        let replies = {
            let mut term = self.term();
            let (screen, events) = term.parser.screen_and_callbacks_mut();
            events.replies.set_colors(screen, colors);
            events.replies.take()
        };
        self.queue_replies(replies);
    }

    pub(crate) fn sync_deadline(&self) -> Option<Instant> {
        self.term().parser.callbacks().replies.deadline()
    }

    pub(crate) fn frame(&self, offset: usize) -> Frame {
        let mut term = self.term();
        term.parser.callbacks_mut().replies.expire();
        Self::build_frame(&mut term, offset, None)
    }

    /// Only the live viewport has a frozen copy. Streams and scrolled snapshots
    /// must check and serialize under the same lock, even after a timer wakes.
    pub(crate) fn ready_frame(&self, offset: usize, now: Instant) -> Result<Frame, Instant> {
        let mut term = self.term();
        let replies = &mut term.parser.callbacks_mut().replies;
        replies.expire_at(now);
        if let Some(until) = replies.deadline()
            && term.info.status == Status::Running
        {
            return Err(until);
        }
        Ok(Self::build_frame(&mut term, offset, None))
    }

    pub(crate) fn ready_frame_incremental(
        &self,
        offset: usize,
        now: Instant,
        inc: &mut retty_vt::IncrementalState,
    ) -> Result<Frame, Instant> {
        let mut term = self.term();
        let replies = &mut term.parser.callbacks_mut().replies;
        replies.expire_at(now);
        if let Some(until) = replies.deadline()
            && term.info.status == Status::Running
        {
            return Err(until);
        }
        Ok(Self::build_frame(&mut term, offset, Some(inc)))
    }

    pub(crate) fn ready_frame_grid(
        &self,
        offset: usize,
        now: Instant,
        grid: &mut retty_vt::GridWireState,
    ) -> Result<Frame, Instant> {
        self.ready_frame_grid_with_options(offset, now, Some(grid), false)
    }

    pub(crate) fn ready_frame_grid_v2(
        &self,
        offset: usize,
        now: Instant,
        grid: &mut retty_vt::GridWireState,
    ) -> Result<Frame, Instant> {
        self.ready_frame_grid_with_options(offset, now, Some(grid), true)
    }

    pub(crate) fn ready_snapshot_grid(
        &self,
        offset: usize,
        now: Instant,
    ) -> Result<Frame, Instant> {
        self.ready_frame_grid_with_options(offset, now, None, false)
    }

    pub(crate) fn snapshot_grid(&self, offset: usize) -> Frame {
        let mut term = self.term();
        term.parser.callbacks_mut().replies.expire();
        Self::build_frame_grid(&mut term, offset, None, false)
    }

    fn ready_frame_grid_with_options(
        &self,
        offset: usize,
        now: Instant,
        grid: Option<&mut retty_vt::GridWireState>,
        allow_scroll: bool,
    ) -> Result<Frame, Instant> {
        let mut term = self.term();
        let replies = &mut term.parser.callbacks_mut().replies;
        replies.expire_at(now);
        if let Some(until) = replies.deadline()
            && term.info.status == Status::Running
        {
            return Err(until);
        }
        Ok(Self::build_frame_grid(
            &mut term,
            offset,
            grid,
            allow_scroll,
        ))
    }

    fn build_frame_grid(
        term: &mut Term,
        offset: usize,
        grid: Option<&mut retty_vt::GridWireState>,
        allow_scroll: bool,
    ) -> Frame {
        let session = term.info();
        let parser = &mut term.parser;
        let history_rows = parser.screen().scrollback_len();
        parser.screen_mut().set_scrollback(offset);
        let events = parser.callbacks();
        let frozen = events
            .replies
            .frozen()
            .filter(|_| offset == 0 && session.status == Status::Running);
        let screen = frozen.unwrap_or_else(|| parser.screen());
        let is_snapshot = grid.is_none();
        let (grid_patch, incremental) = match grid {
            Some(state) if offset == 0 && frozen.is_none() => {
                screen.encode_viewport_patch_with_options(Some(state), allow_scroll)
            }
            Some(state) => {
                state.reset();
                screen.encode_viewport_patch_with_options(None, false)
            }
            None => screen.encode_viewport_patch_with_options(None, false),
        };
        let frame = Frame {
            session,
            offset: screen.scrollback(),
            history_rows,
            alternate_screen: screen.alternate_screen(),
            title: events.title.clone(),
            application_cursor: screen.application_cursor(),
            bracketed_paste: screen.bracketed_paste(),
            vt: String::new(),
            incremental,
            grid_patch,
            pictures: if frozen.is_some() {
                Vec::new()
            } else {
                events.graphics.visible(screen)
            },
            links: if frozen.is_some() {
                Vec::new()
            } else {
                events.links.visible(screen)
            },
            cwd: events.cwd.clone(),
            clipboard: events.clipboard.clone(),
            bell: events.bell,
            program: events.program.current(),
            // Scrollback snapshots omit redundant OSC 133 command history (desktop retains
            // the live stream's command boundaries across scrollback navigation).
            shell: if is_snapshot && offset > 0 {
                None
            } else {
                events.shell.state()
            },
        };
        parser.screen_mut().set_scrollback(0);
        frame
    }

    fn build_frame(
        term: &mut Term,
        offset: usize,
        inc: Option<&mut retty_vt::IncrementalState>,
    ) -> Frame {
        let session = term.info();
        let parser = &mut term.parser;
        let history_rows = parser.screen().scrollback_len();
        parser.screen_mut().set_scrollback(offset);
        let events = parser.callbacks();
        let frozen = events
            .replies
            .frozen()
            .filter(|_| offset == 0 && session.status == Status::Running);
        let screen = frozen.unwrap_or_else(|| parser.screen());
        let (vt, incremental) = match inc {
            Some(state) if offset == 0 && frozen.is_none() => {
                screen.state_formatted_incremental(state)
            }
            Some(state) => {
                state.reset();
                (screen.state_formatted(), false)
            }
            None => (screen.state_formatted(), false),
        };
        let frame = Frame {
            session,
            offset: screen.scrollback(),
            history_rows,
            alternate_screen: screen.alternate_screen(),
            title: events.title.clone(),
            application_cursor: screen.application_cursor(),
            bracketed_paste: screen.bracketed_paste(),
            vt,
            incremental,
            grid_patch: Vec::new(),
            pictures: if frozen.is_some() {
                Vec::new()
            } else {
                events.graphics.visible(screen)
            },
            links: if frozen.is_some() {
                Vec::new()
            } else {
                events.links.visible(screen)
            },
            cwd: events.cwd.clone(),
            clipboard: events.clipboard.clone(),
            bell: events.bell,
            program: events.program.current(),
            shell: events.shell.state(),
        };
        parser.screen_mut().set_scrollback(0);
        frame
    }

    pub(crate) fn busy(&self) -> bool {
        if !self.is_running() {
            return false;
        }
        // A shell replaced via exec keeps its pid and foreground group.
        #[cfg(target_os = "linux")]
        if let Some(image) = &self.shell_image
            && std::fs::read_link(format!("/proc/{}/exe", self.pid))
                .as_ref()
                .ok()
                != Some(image)
        {
            return true;
        }
        let leader = lock(&self.master).process_group_leader();
        leader.is_none_or(|p| p <= 0 || p as u32 != self.pid)
            || self.term().parser.screen().alternate_screen()
    }

    pub(crate) fn input(&self, bytes: &[u8]) -> io::Result<()> {
        if !self.is_running() {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "session has exited",
            ));
        }
        let mut writer = lock(&self.writer);
        writer.write_all(bytes)?;
        writer.flush()?;
        let stamp = self.monotonic_ms().saturating_add(1);
        self.last_input_ms.store(stamp, Ordering::Release);
        self.input_epoch.send_modify(|v| *v = v.wrapping_add(1));
        Ok(())
    }

    pub(crate) fn resize(&self, size: Size) -> io::Result<()> {
        let size = size.validate()?;
        lock(&self.master)
            .resize(PtySize {
                rows: size.rows,
                cols: size.cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(io::Error::other)?;
        self.update(|term| {
            let (rows, cols) = nonzero(size);
            term.parser.callbacks_mut().replies.release();
            if term.info.size.cols != size.cols {
                // Reflow invalidates the physical coordinates in old OSC 133 markers.
                term.parser.callbacks_mut().shell = Default::default();
            }
            term.parser.set_size(rows, cols);
            term.info.size = size;
        });
        Ok(())
    }

    /// Delivers a graceful POSIX signal to the session without ever scheduling a forced `SIGKILL`.
    pub(crate) fn signal(&self, sig: SessionSignal) {
        if self.reaped.load(Ordering::SeqCst) || !self.is_running() {
            return;
        }
        let posix = match sig {
            SessionSignal::SigTerm => Signal::SIGTERM,
            SessionSignal::SigHup => Signal::SIGHUP,
            SessionSignal::SigInt => Signal::SIGINT,
        };
        let shell_pid = Pid::from_raw(self.pid as i32);
        if matches!(sig, SessionSignal::SigTerm | SessionSignal::SigInt)
            && let Some(pgid) = lock(&self.master).process_group_leader().filter(|&p| p > 0)
        {
            let target = Pid::from_raw(pgid);
            if target != shell_pid {
                let _ = killpg(target, posix);
                let _ = kill(shell_pid, Signal::SIGHUP);
                return;
            }
            // Interactive shells ignore SIGTERM per POSIX; deliver SIGHUP so an idle shell
            // flushes history and exits cleanly when no foreground child is running.
            if sig == SessionSignal::SigTerm {
                let _ = killpg(shell_pid, Signal::SIGHUP);
                let _ = kill(shell_pid, Signal::SIGHUP);
                return;
            }
        }
        let _ = killpg(shell_pid, posix);
        let _ = kill(shell_pid, posix);
    }

    /// Hangs up the shell's process group, then kills the shell if it is still alive after a grace period.
    pub(crate) fn close(self: &Arc<Self>) {
        self.closed.store(true, Ordering::SeqCst);
        self.changed.send_replace(());
        if self.reaped.load(Ordering::SeqCst) {
            return;
        }
        let pid = Pid::from_raw(self.pid as i32);
        let _ = killpg(pid, Signal::SIGHUP);
        let _ = kill(pid, Signal::SIGHUP);
        let weak = Arc::downgrade(self);
        let _ = std::thread::Builder::new()
            .name("retty-pty-kill".into())
            .spawn(move || {
                std::thread::sleep(Duration::from_secs(2));
                if let Some(session) = weak.upgrade()
                    && !session.reaped.load(Ordering::SeqCst)
                {
                    let _ = kill(pid, Signal::SIGKILL);
                }
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::time::Instant;

    #[test]
    fn frame_reproduces_screen_and_modes() {
        let script = r"printf '\033]2;Build log\007\033[31mRED\033[0m plain\033[?2004h\033[?1h\033[?25l'; sleep 30";
        let session = Session::spawn(CreateSpec {
            shell: Some("/bin/sh".into()),
            args: vec!["-c".into(), script.into()],
            size: Size { rows: 10, cols: 40 },
            ..CreateSpec::default()
        })
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let frame = loop {
            let frame = session.frame(0);
            if frame.screen().unwrap().hide_cursor() {
                break frame;
            }
            assert!(Instant::now() < deadline, "no output: {:?}", frame.vt);
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(frame.title, "Build log");
        assert_eq!(
            frame.session.capabilities,
            crate::protocol::SessionCapabilities::CURRENT
        );
        assert!(frame.bracketed_paste && frame.application_cursor && !frame.alternate_screen);
        assert_eq!(frame.session.args, ["-c", script]);
        let screen = frame.screen().unwrap();
        assert!(screen.contents().starts_with("RED plain"));
        assert_eq!(
            screen.cell(0, 0).unwrap().fgcolor(),
            retty_vt::Color::Idx(1)
        );
        assert_eq!(
            screen.cell(0, 4).unwrap().fgcolor(),
            retty_vt::Color::Default
        );
        assert_eq!(screen.cursor_position(), (0, 9));

        session.close();
        while !matches!(session.info().status, Status::Exited { .. }) {
            assert!(Instant::now() < deadline, "close did not end the shell");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(session.input(b"x").is_err());
    }

    fn wait(session: &Session, what: &str, done: impl Fn(&Frame) -> bool) -> Frame {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let frame = session.frame(0);
            if done(&frame) {
                return frame;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn stream_waits_for_the_column_restore_across_a_five_ms_gap() {
        let session = Session::spawn(CreateSpec {
            shell: Some("/bin/sh".into()),
            args: vec!["-c".into(), "sleep 30".into()],
            size: Size { rows: 8, cols: 48 },
            ..CreateSpec::default()
        })
        .unwrap();
        let write = |bytes: &[u8]| {
            session.update(|term| {
                crate::queries::Replies::process(&mut term.parser, bytes, |e| &mut e.replies);
            });
        };
        write(b"\x1b[?5W\x1b[?2027h\x1b[6;1H> /usage");
        let status = "\r\x1b[3A⣾  3/4 steps · \x1b[90mRunning command...\x1b[m\n\n\n";
        // Use the same time source for the two probes, without depending
        // on a sub-frame sleep actually waking on time on the CI host.
        let start = Instant::now();
        write(status.as_bytes());
        assert_eq!(session.term().parser.screen().cursor_position(), (5, 33));
        let gap = start + Duration::from_millis(5);
        let until = session.ready_frame(0, gap).unwrap_err();
        assert!(until > gap);
        write(b"\x1b[4Z");
        let screen = session.ready_frame(0, gap).unwrap().screen().unwrap();
        assert!(screen.contents().contains("3/4 steps"));
        assert_eq!(screen.cursor_position(), (5, 8));
        assert!(!screen.hide_cursor());

        // An incomplete redraw must publish even with no further PTY wake.
        write(status.as_bytes());
        let until = session.ready_frame(0, start).unwrap_err();
        let frame = session.ready_frame(0, until).unwrap();
        assert_eq!(frame.screen().unwrap().cursor_position(), (5, 33));
        session.close();
    }

    #[test]
    fn scrolled_frame_rechecks_a_redraw_started_after_the_request() {
        let session = Session::spawn(CreateSpec {
            shell: Some("/bin/sh".into()),
            args: vec!["-c".into(), "sleep 30".into()],
            size: Size { rows: 4, cols: 24 },
            ..CreateSpec::default()
        })
        .unwrap();
        let write = |bytes: &[u8]| {
            session.update(|term| {
                crate::queries::Replies::process(&mut term.parser, bytes, |e| &mut e.replies);
            })
        };
        write(b"1\r\n2\r\n3\r\n4\r\n5\r\n6");
        let request = Instant::now();
        assert!(session.sync_deadline().is_none());
        write(b"\x1b[?2026h\x1b[A\rpartial");
        assert!(session.ready_frame(1, request).unwrap_err() > request);
        write(b"\rcomplete\x1b[?2026l");
        let frame = session.ready_frame(1, request).unwrap();
        assert_eq!(frame.offset, 1);
        assert!(frame.screen().unwrap().contents().contains("complete"));
        session.close();
    }

    #[test]
    fn snapshot_reveals_unclosed_synchronized_update_after_idle_timeout() {
        let session = Session::spawn(CreateSpec {
            shell: Some("/bin/sh".into()),
            args: vec!["-c".into(), "sleep 30".into()],
            size: Size { rows: 5, cols: 20 },
            ..CreateSpec::default()
        })
        .unwrap();
        session.update(|term| {
            crate::queries::Replies::process(
                &mut term.parser,
                b"before\x1b[?2026h\x1b[H\x1b[Kafter",
                |e| &mut e.replies,
            );
        });
        let frozen = session.frame(0);
        assert_eq!(frozen.screen().unwrap().contents(), "before");
        assert!(session.sync_deadline().is_some());

        // No more PTY output arrives: the snapshot itself must observe the deadline.
        std::thread::sleep(Duration::from_millis(300));
        let frame = session.frame(0);
        assert_eq!(frame.screen().unwrap().contents(), "after");
        assert!(session.sync_deadline().is_none());
        session.close();
    }

    #[test]
    fn frames_carry_cwd_clipboard_and_bell() {
        let dir = tempfile::tempdir().unwrap();
        let script = r"printf '\033]52;c;Zmlyc3Q=\007\033]52;c;c2Vjb25k\007\a\a'; sleep 1; printf '\033]7;file://host/tmp/a%%20b\007'; sleep 30";
        let session = Session::spawn(CreateSpec {
            shell: Some("/bin/sh".into()),
            args: vec!["-c".into(), script.into()],
            cwd: Some(dir.path().to_owned()),
            ..CreateSpec::default()
        })
        .unwrap();
        // Before any OSC 7 the session reports the process directory.
        let frame = wait(&session, "bell", |f| f.bell == 2);
        assert_eq!(frame.clipboard, Some((2, "second".into())));
        assert_eq!(frame.cwd, None);
        session.refresh_cwd();
        let canonical = |p: &Path| p.canonicalize().unwrap();
        assert_eq!(
            canonical(session.info().cwd.as_deref().unwrap()),
            canonical(dir.path())
        );
        let frame = wait(&session, "OSC 7", |f| f.cwd.is_some());
        assert_eq!(frame.cwd.as_deref(), Some(Path::new("/tmp/a b")));
        assert_eq!(frame.session.cwd, frame.cwd);
        assert_eq!(frame.clipboard, Some((2, "second".into())));
        session.close();
    }

    #[test]
    fn status_capability_reply_and_reports_survive_snapshotting() {
        use crate::program::{REPLY, State};
        // Simulate a TUI that enables reporting only after the terminal
        // confirms support. Read the fixed reply in raw mode without echo.
        let script = format!(
            r#"stty raw -echo
printf '\033]7501;?\033\\'
reply=$(dd bs=1 count={} 2>/dev/null)
case "$reply" in
  *'7501;?:states=idle,working,done,blocked,error'*) printf '\033]7501;state=blocked:app=test\033\\';;
esac
dd bs=1 count=1 >/dev/null 2>&1
printf '\033]7501;state=done\007'
sleep 30"#,
            REPLY.len()
        );
        let session = Session::spawn(CreateSpec {
            shell: Some("/bin/sh".into()),
            args: vec!["-c".into(), script],
            ..Default::default()
        })
        .unwrap();
        let frame = wait(&session, "waiting for input", |f| {
            f.program == Some((1, State::Blocked))
        });
        assert!(!frame.vt.contains("7501"));
        session.input(b"x").unwrap();
        let done = wait(&session, "done", |f| f.program == Some((2, State::Done)));
        assert_eq!(done.bell, 0);
        assert_eq!(session.frame(0).program, done.program);
        session.close();
    }

    #[test]
    fn status_capability_reply_precedes_da1_sentinel_in_single_burst() {
        use crate::program::State;
        // Mirror modern TUIs (such as Claude Code) that send XTVERSION + CSI ? u +
        // OSC 7501;? + DA1 in one coalesced burst and stop reading at the DA1 reply.
        let script = r#"stty raw -echo
printf '\033[>0q\033[?u\033]7501;?\007\033[c'
buf=""
while ch=$(dd bs=1 count=1 2>/dev/null); do
  buf="${buf}${ch}"
  case "$buf" in
    *'1;0c') break;;
  esac
done
case "$buf" in
  *'7501;?:states=idle,working,done,blocked,error'*) printf '\033]7501;state=working:app=test\007';;
esac
sleep 30"#;
        let session = Session::spawn(CreateSpec {
            shell: Some("/bin/sh".into()),
            args: vec!["-c".into(), script.into()],
            ..Default::default()
        })
        .unwrap();
        let frame = wait(&session, "working after DA1-fenced probe", |f| {
            f.program == Some((1, State::Working))
        });
        assert!(!frame.vt.contains("7501"));
        session.close();
    }

    #[test]
    fn handle_manual_flag_and_set_handle_revision_bumping() {
        let auto = Session::spawn(CreateSpec {
            shell: Some("/bin/sh".into()),
            args: vec!["-c".into(), "sleep 30".into()],
            env: vec![
                ("RETTY_HANDLE".into(), "term01".into()),
                ("RETTY_HANDLE_MANUAL".into(), "0".into()),
            ],
            ..Default::default()
        })
        .unwrap();
        let info = auto.info();
        assert_eq!(info.handle.as_deref(), Some("term01"));
        assert!(!info.handle_manual);
        assert!(!info.agent_active);

        let rev0 = auto.info().revision;
        // Identical no-op must not bump revision.
        auto.set_handle("term01".into(), false, false);
        assert_eq!(auto.info().revision, rev0);

        // Agent promotion bumps revision and publishes agent_active.
        auto.set_handle("claudecode01".into(), false, true);
        let after_agent = auto.info();
        assert_eq!(after_agent.handle.as_deref(), Some("claudecode01"));
        assert!(!after_agent.handle_manual);
        assert!(after_agent.agent_active);
        assert!(after_agent.revision > rev0);

        // Explicit RETTY_HANDLE without RETTY_HANDLE_MANUAL defaults to auto (manual=false).
        let default_auto = Session::spawn(CreateSpec {
            shell: Some("/bin/sh".into()),
            args: vec!["-c".into(), "sleep 30".into()],
            env: vec![("RETTY_HANDLE".into(), "Claude 01".into())],
            ..Default::default()
        })
        .unwrap();
        let d_info = default_auto.info();
        assert_eq!(d_info.handle.as_deref(), Some("claude01"));
        assert!(!d_info.handle_manual);
        assert!(!d_info.agent_active);

        // Only RETTY_HANDLE_MANUAL=1 locks a handle as manual, and set_handle keeps manual monotonic.
        let manual = Session::spawn(CreateSpec {
            shell: Some("/bin/sh".into()),
            args: vec!["-c".into(), "sleep 30".into()],
            env: vec![
                ("RETTY_HANDLE".into(), "Lead 01".into()),
                ("RETTY_HANDLE_MANUAL".into(), "1".into()),
            ],
            ..Default::default()
        })
        .unwrap();
        let m_info = manual.info();
        assert_eq!(m_info.handle.as_deref(), Some("lead01"));
        assert!(m_info.handle_manual);
        assert!(!m_info.agent_active);

        // Passing manual=false later must never clear handle_manual, while agent_active can toggle.
        manual.set_handle("lead01".into(), false, true);
        assert!(manual.info().handle_manual);
        assert!(manual.info().agent_active);
        manual.set_handle("lead01".into(), false, false);
        assert!(manual.info().handle_manual);
        assert!(!manual.info().agent_active);

        auto.close();
        default_auto.close();
        manual.close();
    }

    #[test]
    fn frames_carry_shell_commands_without_changing_process_status() {
        let script = r"printf '\033]133;A\007prompt$ \033]133;B\007secret\r\n\033]133;C\007ok\r\n\033]133;D;23\007'; exit 7";
        let session = Session::spawn(CreateSpec {
            shell: Some("/bin/sh".into()),
            args: vec!["-c".into(), script.into()],
            ..CreateSpec::default()
        })
        .unwrap();
        let frame = wait(&session, "OSC 133", |f| {
            f.shell.as_ref().is_some_and(|state| {
                state
                    .commands
                    .last()
                    .is_some_and(|c| c.exit_code == Some(23))
            })
        });
        let state = frame.shell.unwrap();
        assert_eq!(state.commands.len(), 1);
        assert_eq!(state.commands[0].exit_code, Some(23));
        assert!(!serde_json::to_string(&state).unwrap().contains("secret"));

        let exited = wait(&session, "process exit", |f| {
            matches!(f.session.status, Status::Exited { .. })
        });
        assert_eq!(
            exited.session.status,
            Status::Exited {
                code: 7,
                signal: None
            }
        );
        assert_eq!(
            exited.shell.unwrap().commands[0].exit_code,
            Some(23),
            "shell integration must not replace the child exit status"
        );
    }

    #[test]
    fn create_spec_supports_configured_scrollback_above_legacy_4000() {
        let session = Session::spawn(CreateSpec {
            shell: Some("/bin/sh".into()),
            args: vec![
                "-c".into(),
                "i=1; while [ $i -le 4500 ]; do echo \"row-$i\"; i=$((i+1)); done".into(),
            ],
            scrollback: Some(6000),
            ..CreateSpec::default()
        })
        .unwrap();
        let exited = wait(&session, "process exit", |f| {
            matches!(f.session.status, Status::Exited { .. })
        });
        assert!(
            exited.history_rows > 4000,
            "expected >4000 scrollback rows when configured for 6000, got {}",
            exited.history_rows
        );
        session.close();
    }

    #[test]
    fn lsof_output_parsing() {
        let out = b"p123\nfcwd\nn/private/tmp/a b\n";
        assert_eq!(
            parse_lsof_cwd(out).unwrap(),
            PathBuf::from("/private/tmp/a b")
        );
        assert_eq!(parse_lsof_cwd(b"p1\n"), None);
        assert_eq!(process_cwd(u32::MAX >> 2), None);
        let here = std::env::current_dir().unwrap().canonicalize().unwrap();
        let me = process_cwd(std::process::id()).map(|p| p.canonicalize().unwrap());
        assert_eq!(me, Some(here));
    }
}
