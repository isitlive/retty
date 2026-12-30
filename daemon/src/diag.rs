//! Bounded, privacy-preserving diagnostic logging for `retty-daemon` and `pty-holder`.
//!
//! Writes `ERROR`/`WARN` unconditionally (capped at 1 MiB + 1 backup file next to the
//! daemon socket) so startup and runtime failures never vanish into `Stdio::null()`.
//! Emits `INFO`/`DEBUG` when `RETTY_LOG` / `RETTY_DEBUG` or `--debug` is set.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};

use retty_net::diag::{
    LogLevel, RollingFileWriter, format_timestamp_utc_ms, parse_env_level, read_tail_lines,
    redact_text, set_sink,
};

const DAEMON_LOG_MAX_BYTES: u64 = 1024 * 1024;

struct DaemonLog {
    role: Mutex<&'static str>,
    verbose_level: AtomicU8,
    stderr_enabled: AtomicBool,
    writer: Mutex<Option<RollingFileWriter>>,
}

static DAEMON_LOG: OnceLock<DaemonLog> = OnceLock::new();

fn state() -> &'static DaemonLog {
    DAEMON_LOG.get_or_init(|| DaemonLog {
        role: Mutex::new("daemon"),
        verbose_level: AtomicU8::new(LogLevel::Warn as u8),
        stderr_enabled: AtomicBool::new(false),
        writer: Mutex::new(None),
    })
}

fn net_sink(level: LogLevel, component: &'static str, clean_message: &str) {
    emit_clean(level, component, clean_message);
}

pub(crate) fn init(socket: &Path, role: &'static str) {
    let max_level = parse_env_level().unwrap_or(LogLevel::Warn);
    let log_path = socket.with_file_name("daemon.log");
    let st = state();
    if let Ok(mut r) = st.role.lock() {
        *r = role;
    }
    st.verbose_level.store(max_level as u8, Ordering::Release);
    st.stderr_enabled.store(
        std::env::var_os("RETTY_LOG_STDERR").is_some(),
        Ordering::Release,
    );
    if let Ok(mut w) = st.writer.lock()
        && w.is_none()
    {
        *w = Some(RollingFileWriter::new(log_path, DAEMON_LOG_MAX_BYTES));
    }
    set_sink(net_sink, max_level);
    emit(
        LogLevel::Info,
        role,
        format!(
            "initialized (build={}, pid={}, level={})",
            crate::build_id(),
            std::process::id(),
            max_level.as_str()
        ),
    );
}

pub(crate) fn emit(level: LogLevel, component: &str, message: impl AsRef<str>) {
    let st = state();
    let max = st.verbose_level.load(Ordering::Acquire);
    if (level as u8) > max {
        return;
    }
    let clean = redact_text(message.as_ref());
    emit_clean(level, component, &clean);
}

fn emit_clean(level: LogLevel, component: &str, clean: &str) {
    let st = state();
    let max = st.verbose_level.load(Ordering::Acquire);
    if (level as u8) > max || clean.is_empty() {
        return;
    }
    let role = st.role.lock().map(|r| *r).unwrap_or("daemon");
    let line = format!(
        "[{}] [{}] [{} pid={}] [{}] {}",
        format_timestamp_utc_ms(),
        level.as_str(),
        role,
        std::process::id(),
        component,
        clean
    );
    if st.stderr_enabled.load(Ordering::Acquire) {
        eprintln!("{line}");
    }
    if let Ok(mut guard) = st.writer.lock()
        && let Some(writer) = guard.as_mut()
    {
        let _ = writer.write_line(&line);
    }
}

pub(crate) fn error(component: &str, message: impl AsRef<str>) {
    emit(LogLevel::Error, component, message);
}

pub(crate) fn warn(component: &str, message: impl AsRef<str>) {
    emit(LogLevel::Warn, component, message);
}

pub(crate) fn info(component: &str, message: impl AsRef<str>) {
    emit(LogLevel::Info, component, message);
}

/// Returns the last error/log line written near `socket` when child startup fails.
pub(crate) fn startup_failure_context(socket: &Path) -> Option<String> {
    let log_path = socket.with_file_name("daemon.log");
    let tail = read_tail_lines(&log_path, 4);
    tail.into_iter()
        .rev()
        .find(|l| l.contains("[ERROR]") || l.contains("[WARN]"))
}
