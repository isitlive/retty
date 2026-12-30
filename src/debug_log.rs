//! Desktop in-memory ring-buffer diagnostic logger with opt-in rolling disk persistence
//! and active error tracking.
//!
//! Architecture notes:
//! - Default mode keeps only a bounded 600-entry redacted ring buffer in memory (zero disk I/O).
//! - Enabling `AppConfig::debug_log`, passing `--debug`, or setting `RETTY_LOG`/`RETTY_DEBUG`
//!   activates a single background writer thread appending bounded rolling files under
//!   `<config_dir>/logs/retty.log` (2 MiB + 1 backup).
//! - All messages pass through `retty_net::diag::redact_text` before storage or export.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, mpsc};
use std::thread;
#[cfg(test)]
use std::thread::JoinHandle;

use retty_net::diag::{
    LogLevel, RollingFileWriter, format_timestamp_utc_ms, parse_env_level, read_tail_lines,
    redact_text, set_sink,
};

pub const RING_CAPACITY: usize = 600;
const FILE_MAX_BYTES: u64 = 2 * 1024 * 1024;
const ACTIVE_ERRORS_MAX: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogEntry {
    pub seq: u64,
    pub timestamp: String,
    pub level: LogLevel,
    pub component: &'static str,
    pub message: String,
}

impl LogEntry {
    pub fn format_line(&self) -> String {
        format!(
            "[{}] [{}] [{}] {}",
            self.timestamp,
            self.level.as_str(),
            self.component,
            self.message
        )
    }
}

/// Persistent user-facing error record shown in the unified error strip until dismissed
/// or superseded by recovery.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveError {
    pub id: u64,
    pub source: &'static str,
    pub host: Option<String>,
    pub message: String,
    pub timestamp: String,
    pub count: usize,
}

struct WriterHandle {
    path: PathBuf,
    tx: Option<mpsc::SyncSender<String>>,
    #[cfg(test)]
    thread: Option<JoinHandle<()>>,
}

impl WriterHandle {
    fn stop(mut self) {
        // Dropping `tx` signals the writer thread to drain remaining buffered lines and exit
        // asynchronously without blocking the UI thread.
        self.tx.take();
        #[cfg(test)]
        if let Some(handle) = self.thread.take()
            && std::thread::current().id() != handle.thread().id()
        {
            let _ = handle.join();
        }
    }
}

struct LogState {
    ring: VecDeque<LogEntry>,
    writer: Option<WriterHandle>,
}

struct LogHub {
    state: Mutex<LogState>,
    seq: AtomicU64,
    file_enabled: AtomicBool,
    stderr_enabled: AtomicBool,
    disk_level: std::sync::atomic::AtomicU8,
    log_path: Mutex<Option<PathBuf>>,
}

static HUB: OnceLock<LogHub> = OnceLock::new();

fn hub() -> &'static LogHub {
    HUB.get_or_init(|| {
        set_sink(net_log_sink, LogLevel::Debug);
        LogHub {
            state: Mutex::new(LogState {
                ring: VecDeque::with_capacity(RING_CAPACITY),
                writer: None,
            }),
            seq: AtomicU64::new(1),
            file_enabled: AtomicBool::new(false),
            stderr_enabled: AtomicBool::new(false),
            disk_level: std::sync::atomic::AtomicU8::new(LogLevel::Debug as u8),
            log_path: Mutex::new(None),
        }
    })
}

fn net_log_sink(level: LogLevel, component: &'static str, clean_message: &str) {
    record_clean(level, component, clean_message.to_owned());
}

/// Registers the desktop ring-buffer sink without opening any files. Safe for tests.
pub fn ensure_ring_sink() {
    let _ = hub();
}

pub fn cli_debug_flag() -> bool {
    std::env::args_os().any(|arg| arg == "--debug")
}

pub fn env_debug_active() -> bool {
    cli_debug_flag() || parse_env_level().is_some()
}

pub fn logs_dir() -> PathBuf {
    crate::config::config_dir().join("logs")
}

pub fn active_logs_dir() -> PathBuf {
    current_log_path()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(logs_dir)
}

pub fn current_log_path() -> Option<PathBuf> {
    hub().log_path.lock().ok().and_then(|g| g.clone())
}

pub fn is_file_logging_enabled() -> bool {
    hub().file_enabled.load(Ordering::Acquire)
}

/// Initializes desktop logging at startup. Only creates a writer thread and log files
/// when `config_debug_log`, `--debug`, or `RETTY_LOG`/`RETTY_DEBUG` is enabled.
pub fn init_desktop(log_dir: Option<&Path>, config_debug_log: bool) {
    let h = hub();
    let stderr = cli_debug_flag() || std::env::var_os("RETTY_LOG_STDERR").is_some();
    h.stderr_enabled.store(stderr, Ordering::Release);
    let disk_level = if config_debug_log || cli_debug_flag() {
        LogLevel::Debug
    } else {
        parse_env_level().unwrap_or(LogLevel::Debug)
    };
    h.disk_level.store(disk_level as u8, Ordering::Release);
    let enable_file = config_debug_log || env_debug_active();
    if let Some(dir) = log_dir {
        set_file_logging(dir, enable_file);
    }
    log(
        LogLevel::Info,
        "app",
        format!(
            "retty {} initialized (file_log={}, os={}, arch={})",
            env!("CARGO_PKG_VERSION"),
            is_file_logging_enabled(),
            std::env::consts::OS,
            std::env::consts::ARCH
        ),
    );
}

/// Dynamically turns rolling disk logging on or off. Never blocks the UI thread.
pub fn set_file_logging(log_dir: &Path, enabled: bool) {
    let hub = hub();
    let log_file = log_dir.join("retty.log");
    if let Ok(mut path_guard) = hub.log_path.lock() {
        *path_guard = Some(log_file.clone());
    }
    if !enabled {
        hub.file_enabled.store(false, Ordering::Release);
        let old = hub
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .writer
            .take();
        if let Some(handle) = old {
            handle.stop();
        }
        return;
    }

    let disk_level = if cli_debug_flag() {
        LogLevel::Debug
    } else {
        parse_env_level().unwrap_or(LogLevel::Debug)
    };
    hub.disk_level.store(disk_level as u8, Ordering::Release);

    let mut old_handle = None;
    {
        let mut st = hub.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.writer.as_ref().is_some_and(|h| h.path != log_file) {
            old_handle = st.writer.take();
        }
        if st.writer.is_none() {
            let (tx, rx) = mpsc::sync_channel::<String>(RING_CAPACITY.max(1024));
            let file_path = log_file.clone();
            let spawned = thread::Builder::new()
                .name("retty-log".into())
                .spawn(move || {
                    let mut writer = RollingFileWriter::new(file_path, FILE_MAX_BYTES);
                    while let Ok(line) = rx.recv() {
                        let _ = writer.write_line(&line);
                    }
                });
            if let Ok(handle) = spawned {
                let max_disk = hub.disk_level.load(Ordering::Acquire);
                for entry in st.ring.iter() {
                    if (entry.level as u8) <= max_disk {
                        let _ = tx.try_send(entry.format_line());
                    }
                }
                st.writer = Some(WriterHandle {
                    path: log_file,
                    tx: Some(tx),
                    #[cfg(test)]
                    thread: Some(handle),
                });
                #[cfg(not(test))]
                let _ = handle;
                hub.file_enabled.store(true, Ordering::Release);
            }
        } else {
            hub.file_enabled.store(true, Ordering::Release);
        }
    }
    if let Some(handle) = old_handle {
        handle.stop();
    }
}

pub fn log(level: LogLevel, component: &'static str, message: impl AsRef<str>) {
    record(level, component, message.as_ref());
}

fn record(level: LogLevel, component: &'static str, raw_message: &str) {
    let message = redact_text(raw_message);
    record_clean(level, component, message);
}

fn record_clean(level: LogLevel, component: &'static str, message: String) {
    if message.is_empty() {
        return;
    }
    let hub = hub();
    let mut st = hub.state.lock().unwrap_or_else(|e| e.into_inner());
    let seq = hub.seq.fetch_add(1, Ordering::Relaxed);
    let entry = LogEntry {
        seq,
        timestamp: format_timestamp_utc_ms(),
        level,
        component,
        message,
    };
    let line = entry.format_line();
    let allow_disk = (level as u8) <= hub.disk_level.load(Ordering::Acquire);
    if allow_disk && hub.stderr_enabled.load(Ordering::Acquire) {
        eprintln!("{line}");
    }
    if allow_disk
        && hub.file_enabled.load(Ordering::Acquire)
        && let Some(writer) = st.writer.as_ref()
        && let Some(tx) = writer.tx.as_ref()
    {
        let _ = tx.try_send(line);
    }
    if st.ring.len() >= RING_CAPACITY {
        st.ring.pop_front();
    }
    st.ring.push_back(entry);
}

pub fn snapshot() -> Vec<LogEntry> {
    hub()
        .state
        .lock()
        .map(|st| st.ring.iter().cloned().collect())
        .unwrap_or_default()
}

pub fn clear_ring() {
    if let Ok(mut st) = hub().state.lock() {
        st.ring.clear();
    }
}

/// Inserts or increments a deduplicated active error record in `errors`.
pub fn push_active_error(
    seq: &mut u64,
    errors: &mut Vec<ActiveError>,
    host: Option<String>,
    source: &'static str,
    raw_message: &str,
) {
    let message = raw_message.trim();
    if message.is_empty() {
        return;
    }
    let timestamp = format_timestamp_utc_ms();
    if let Some(pos) = errors
        .iter()
        .position(|e| e.host == host && e.source == source && e.message == message)
    {
        let mut existing = errors.remove(pos);
        existing.count = existing.count.saturating_add(1);
        existing.timestamp = timestamp;
        errors.insert(0, existing);
        return;
    }
    *seq = seq.saturating_add(1);
    errors.insert(
        0,
        ActiveError {
            id: *seq,
            source,
            host,
            message: message.to_owned(),
            timestamp,
            count: 1,
        },
    );
    errors.truncate(ACTIVE_ERRORS_MAX);
}

/// Formats a complete, redacted diagnostic bundle ready for clipboard copy or issue reports.
pub fn format_diagnostic_report(state: &crate::app::AppState) -> String {
    let mut out = String::with_capacity(4096);
    let _ = writeln!(
        out,
        "Retty Diagnostics v{} ({}/{})",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    #[cfg(unix)]
    let _ = writeln!(out, "Daemon build: {}", retty_daemon::build_id());
    let _ = writeln!(
        out,
        "File logging: {} (config={}, path={})",
        is_file_logging_enabled(),
        state.config.debug_log,
        current_log_path()
            .unwrap_or_else(|| logs_dir().join("retty.log"))
            .display()
    );

    if !state.active_errors.is_empty() {
        let _ = writeln!(out, "\n== Active Errors ({}) ==", state.active_errors.len());
        for err in &state.active_errors {
            let host_label = err.host.as_deref().unwrap_or("-");
            let _ = writeln!(
                out,
                "[{}] [{}] [host={}] (x{}) {}",
                err.timestamp,
                err.source,
                host_label,
                err.count,
                redact_text(&err.message)
            );
        }
    }

    let _ = writeln!(out, "\n== Machines ==");
    for m in &state.config.machines {
        let online = state.machine_active(&m.id);
        let shared_port = state.shared_port(&m.id);
        let helper = state.helper_status(&m.id);
        #[cfg(unix)]
        let phase = format!("{:?}", state.host_phase(&m.id));
        #[cfg(not(unix))]
        let phase = if online { "Active" } else { "Local" }.to_owned();
        let _ = writeln!(
            out,
            "- {} (id={}, local={}, online={}, phase={}, daemon={}, share={}, mode={:?}, shared_port={:?}, helper={:?})",
            redact_text(&m.name),
            m.id,
            m.is_local(),
            online,
            phase,
            m.remote_daemon,
            m.share_network,
            m.network_share_mode,
            shared_port,
            helper
        );
    }

    let mappings = state.forwards.list();
    if !mappings.is_empty() {
        let _ = writeln!(out, "\n== Port Forwards ({}) ==", mappings.len());
        for map in mappings {
            let _ = writeln!(
                out,
                "- {} 127.0.0.1:{} -> {}:{} (active={}, total={}, failed={}, last_error={:?})",
                map.machine_id,
                map.local_port,
                map.remote_host,
                map.remote_port,
                map.active_connections,
                map.total_connections,
                map.failed_connections,
                map.last_error.as_deref().map(redact_text)
            );
        }
    }

    let entries = snapshot();
    let shown: Vec<&LogEntry> = entries.iter().rev().take(250).rev().collect();
    let _ = writeln!(
        out,
        "\n== Recent Log ({} of {} entries) ==",
        shown.len(),
        entries.len()
    );
    for entry in shown {
        let _ = writeln!(out, "{}", entry.format_line());
    }

    #[cfg(unix)]
    if let Ok(sock) = retty_daemon::socket_path() {
        let daemon_log = sock.with_file_name("daemon.log");
        let tail = read_tail_lines(&daemon_log, 40);
        if !tail.is_empty() {
            let _ = writeln!(
                out,
                "\n== Local Daemon Log Tail ({}) ==",
                daemon_log.display()
            );
            for line in tail {
                let _ = writeln!(out, "{}", redact_text(&line));
            }
        }
    }

    out
}

#[cfg(test)]
static TEST_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
pub(crate) fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_buffer_caps_capacity_and_redacts_entries() {
        let _guard = test_lock();
        ensure_ring_sink();
        clear_ring();
        for i in 0..(RING_CAPACITY + 25) {
            log(
                LogLevel::Info,
                "test.ring",
                format!("entry-{i} token=secret-{i}"),
            );
        }
        let entries = snapshot();
        assert_eq!(entries.len(), RING_CAPACITY);
        assert!(entries.iter().all(|e| !e.message.contains("secret-")));
        assert!(entries.iter().any(|e| e.message.contains("token=••••••")));
    }

    #[test]
    fn active_errors_deduplicate_and_increment_count() {
        let mut seq = 0;
        let mut errors = Vec::new();
        push_active_error(&mut seq, &mut errors, Some("h1".into()), "share", "refused");
        push_active_error(&mut seq, &mut errors, Some("h1".into()), "share", "refused");
        push_active_error(&mut seq, &mut errors, Some("h2".into()), "share", "refused");
        assert_eq!(errors.len(), 2);
        assert_eq!(errors[0].host.as_deref(), Some("h2"));
        assert_eq!(errors[0].count, 1);
        assert_eq!(errors[1].host.as_deref(), Some("h1"));
        assert_eq!(errors[1].count, 2);
    }

    #[test]
    fn enable_and_disable_file_logging_flushes_ring_entries() {
        let _guard = test_lock();
        ensure_ring_sink();
        clear_ring();
        let dir = tempfile::tempdir().unwrap();
        log(LogLevel::Warn, "test.flush", "pre-enable-warning");
        set_file_logging(dir.path(), true);
        log(LogLevel::Error, "test.flush", "post-enable-error");
        // Drop background writer so all buffered messages finish writing deterministically.
        set_file_logging(dir.path(), false);
        let text = std::fs::read_to_string(dir.path().join("retty.log")).unwrap();
        assert!(text.contains("pre-enable-warning"));
        assert!(text.contains("post-enable-error"));
    }
}
